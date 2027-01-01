"""A machine on a network without internet gets its downloads through Nexus, checked as before.

Used by halos.py. It needs skopeo, which pulls containers with the same library as the podman and
bootc of a machine, and a container registry ("docker-registry") to stand for the public ones. It
runs no container: the machine's settings, as it wrote them, are given to skopeo.
"""
import functools
import glob
import hashlib
import http.server
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import threading

from api_test import Failed, check, free_port, step, wait  # from halOS's dev/

IMAGE = "ghcr.io/n4berius/halos"


def images_of(halos):
    """Every container halOS may download, but those of what needs the internet anyway."""
    files = glob.glob(os.path.join(halos, "engines", "**", "*.json"), recursive=True)
    files += [f for f in glob.glob(os.path.join(halos, "crates", "halos", "src", "*.json")) if os.path.basename(f) not in ("searxng.json", "folding.json")]
    found = set()
    for file in files:
        with open(file) as f:
            found |= set(re.findall(r'"image"\s*:\s*"([^"@]+)@', f.read()))
    with open(os.path.join(halos, "crates", "halosd", "src", "engine", "bench.rs")) as f:
        found |= set(re.findall(r'_IMAGE: &str = "([^"@:]+)', f.read()))
    return found


def ready():
    return shutil.which("skopeo") and shutil.which("docker-registry")


def run(*args, **more):
    return subprocess.run(args, capture_output=True, text=True, **more)


def must(*args, **more):
    r = run(*args, **more)
    check(r.returncode == 0, f"{args}: {r.stderr}")
    return r.stdout


def keys(folder, names):
    os.makedirs(folder, exist_ok=True)
    for name in names:
        secret = os.path.join(folder, name + ".secret")
        must("openssl", "ecparam", "-genkey", "-name", "prime256v1", "-noout", "-out", secret)
        must("openssl", "ec", "-in", secret, "-pubout", "-out", os.path.join(folder, name + ".pem"))


class Closed:
    """What stands for the internet: engine files, and a registry with versions of halOS."""

    def __init__(self, tmp, halos):
        self.tmp, self.halos = os.path.join(tmp, "closed"), halos
        self.port, self.machines, self.door = free_port(), free_port(), free_port()
        self.keys = os.path.join(self.tmp, "keys")
        keys(self.keys, ["main", "spare", "stranger"])
        self.feed = os.path.join(self.tmp, "engines")
        shutil.copytree(os.path.join(halos, "engines"), self.feed)
        # A newer Halogen that halOS's maker approved, and a newer llama.cpp that a stranger did.
        self.newer("halogen", "main")
        self.newer("llama", "stranger")
        quiet = functools.partial(http.server.SimpleHTTPRequestHandler, directory=self.feed)
        quiet.log_message = lambda *a: None
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), quiet)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.machine_env = {"HALOS_LISTEN_NEXUS": f"127.0.0.1:{self.door}", "HALOS_KEYS_DIR": self.keys}
        self.nexus_env = {
            "HALOS_NEXUS_MACHINES": f"127.0.0.1:{self.machines}",
            "HALOS_NEXUS_GHCR": f"http://127.0.0.1:{self.port}",
            "HALOS_NEXUS_FEED": f"http://127.0.0.1:{server.server_address[1]}",
        }
        self.registry = None

    def newer(self, engine, who):
        file = os.path.join(self.feed, engine + ".json")
        with open(file) as f:
            new = json.load(f)
        new["version"] = "99.0"
        with open(file, "w") as f:
            json.dump(new, f, indent=2)
        approval = os.path.join(self.halos, "signing", "approval.py")
        # The digest of exactly this file, signed by one of the test's keys.
        with open(file, "rb") as f:
            text = json.dumps({"type": "halOS engine file", "id": new["id"], "version": new["version"], "sha256": hashlib.sha256(f.read()).hexdigest()}, separators=(",", ":"))
        signed = subprocess.run(["openssl", "dgst", "-sha256", "-sign", os.path.join(self.keys, who + ".secret")], input=text.encode(), capture_output=True, check=True).stdout
        with open(file + ".sig", "w") as f:
            json.dump({"text": text, "signature": signed.hex()}, f)
        check(os.path.exists(approval), "halOS's signing tool moved")

    # ---- The registry -----------------------------------------------------------------------------

    def start_registry(self):
        conf = os.path.join(self.tmp, "registry.yml")
        with open(conf, "w") as f:
            f.write(f"version: 0.1\nlog:\n  level: error\nstorage:\n  filesystem:\n    rootdirectory: {self.tmp}/registry\nhttp:\n  addr: 127.0.0.1:{self.port}\n")
        self.registry = subprocess.Popen(["docker-registry", "serve", conf], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        wait("the registry", lambda: run("curl", "-fs", f"http://127.0.0.1:{self.port}/v2/").returncode == 0, 30)

    def stop(self):
        if self.registry:
            self.registry.terminate()
            self.registry.wait(10)

    def image(self, name):
        """A very small image in a folder."""
        layer = io.BytesIO()
        with tarfile.open(fileobj=layer, mode="w") as t:
            info = tarfile.TarInfo("halos")
            info.size = len(name)
            t.addfile(info, io.BytesIO(name.encode()))
        folder = os.path.join(self.tmp, "images", name)
        blobs = os.path.join(folder, "blobs", "sha256")
        os.makedirs(blobs)

        def put(data, kind):
            digest = hashlib.sha256(data).hexdigest()
            with open(os.path.join(blobs, digest), "wb") as f:
                f.write(data)
            return {"mediaType": kind, "digest": "sha256:" + digest, "size": len(data)}

        inside = put(layer.getvalue(), "application/vnd.oci.image.layer.v1.tar")
        config = put(json.dumps({"architecture": "amd64", "os": "linux", "rootfs": {"type": "layers", "diff_ids": [inside["digest"]]}}).encode(), "application/vnd.oci.image.config.v1+json")
        manifest = put(json.dumps({"schemaVersion": 2, "mediaType": "application/vnd.oci.image.manifest.v1+json", "config": config, "layers": [inside]}).encode(), "application/vnd.oci.image.manifest.v1+json")
        with open(os.path.join(folder, "index.json"), "w") as f:
            json.dump({"schemaVersion": 2, "manifests": [manifest]}, f)
        with open(os.path.join(folder, "oci-layout"), "w") as f:
            f.write('{"imageLayoutVersion":"1.0.0"}')
        return "oci:" + folder

    def publish(self, tag, key=None, passphrase=None):
        """Puts a version of halOS in the registry, approved by `key`, or by nobody."""
        d = os.path.join(self.tmp, "push.d")
        os.makedirs(d, exist_ok=True)
        with open(os.path.join(d, "push.yaml"), "w") as f:
            f.write(f"docker:\n  127.0.0.1:{self.port}:\n    use-sigstore-attachments: true\n")
        sign = [] if not key else ["--sign-by-sigstore-private-key", key, "--sign-passphrase-file", passphrase, "--sign-identity", f"{IMAGE}:{tag}"]
        must("skopeo", "--insecure-policy", "--registries.d", d, "copy", "--dest-tls-verify=false", *sign, self.image(tag), f"docker://127.0.0.1:{self.port}/n4berius/halos:{tag}")

    def sigstore_keys(self, name):
        empty = os.path.join(self.tmp, "no-passphrase")
        with open(empty, "w") as f:
            f.write("\n")
        prefix = os.path.join(self.tmp, name)
        must("skopeo", "generate-sigstore-key", "--output-prefix", prefix, "--passphrase-file", empty)
        return prefix + ".private", prefix + ".pub", empty

    def pull(self, settings, public, what):
        """As a machine with these settings files pulls, and with the rule its image has."""
        policy = os.path.join(self.tmp, "policy.json")
        with open(policy, "w") as f:
            json.dump({"default": [{"type": "insecureAcceptAnything"}], "transports": {"docker": {IMAGE: [{"type": "sigstoreSigned", "keyPath": public, "signedIdentity": {"type": "matchRepository"}}]}}}, f)
        d = os.path.join(self.tmp, "pull.d")
        shutil.rmtree(d, ignore_errors=True)
        os.makedirs(d)
        for f in glob.glob(os.path.join(settings, "registries.d", "*.yaml")):
            shutil.copy(f, d)
        shutil.copy(os.path.join(self.halos, "image/files/etc/containers/registries.d/halos.yaml"), d)
        places = os.path.join(settings, "registries.conf.d", "50-halos-nexus.conf")
        to = os.path.join(self.tmp, "pulled")
        shutil.rmtree(to, ignore_errors=True)
        return run("skopeo", "--registries-conf", places, "--policy", policy, "--registries.d", d, "copy", "--remove-signatures", f"docker://{what}", "oci:" + to)


def check_closed(net, nexus, box, id_, machine_dir, nexus_dir):
    """`net` is a Closed. The machine is connected to Nexus."""
    settings = os.path.join(machine_dir, "state", "containers")
    places = os.path.join(settings, "registries.conf.d", "50-halos-nexus.conf")
    on = f"/machines/{id_}/do/"

    step("Nexus passes on every container halOS may ask for")
    with open(os.path.join(os.path.dirname(os.path.dirname(os.path.realpath(__file__))), "src", "mirror.rs")) as f:
        passed = set(re.findall(r'^    "((?:ghcr|docker)\.io/[^"]+)",$', f.read(), re.M))
    missing = images_of(net.halos) - passed
    check(not missing, f"add these to IMAGES in src/mirror.rs: {sorted(missing)}")

    step("A machine is set to a network without internet")
    check(not os.path.exists(places), "it has the settings before it was told")
    shown = nexus.api("PUT", f"/machines/{id_}/closed", {"on": True})
    check(shown[0]["closed"] and shown[0]["status"]["closed"], f"{shown}")
    check(box.api("GET", "/pool")["closed"], "the machine doesn't say so")
    check(os.path.exists(places), f"no settings for containers in {settings}")
    box.api("POST", "/models/download", {"catalog": "anything"}, expect=409)

    step("Engine files come through Nexus, and only approved ones are offered")
    nexus.api("POST", on + "updates/check")
    items = {u["id"]: u for u in nexus.api("GET", on + "updates")["items"]}
    check(items["halogen"]["available"] == "99.0", f"the approved one isn't offered: {items['halogen']}")
    check(items["llama"]["available"] is None, f"a stranger's is offered: {items['llama']}")

    step("halOS comes through Nexus, and needs its approval as before")
    net.start_registry()
    private, public, passphrase = net.sigstore_keys("halos")
    stranger, _, _ = net.sigstore_keys("other")
    net.publish("good", private, passphrase)
    net.publish("strange", stranger, passphrase)
    net.publish("nobodys")
    good = net.pull(settings, public, f"{IMAGE}:good")
    check(good.returncode == 0, f"the approved version didn't come: {good.stderr}")
    for tag in ("strange", "nobodys"):
        r = net.pull(settings, public, f"{IMAGE}:{tag}")
        check(r.returncode != 0, f"{tag} was taken")
        check("ignature" in r.stderr, f"{tag} failed for another reason: {r.stderr}")
    r = net.pull(settings, public, "ghcr.io/someone/else:latest")
    check(r.returncode != 0, "Nexus passed on what isn't halOS's")
    check(nexus.api("GET", "/library")["kept_for_machines"] > 0, "nothing was kept")

    step("Only a machine that was set so is answered")
    r = run("curl", "-sk", "-o", os.devnull, "-w", "%{http_code}", f"https://127.0.0.1:{net.machines}/v2/")
    check(r.stdout == "000", f"a stranger got an answer: {r.stdout}")

    step("Without Nexus there is no other way, and turning it off takes the settings away")
    saved = os.path.join(net.tmp, "saved-settings")
    shutil.copytree(settings, saved)
    shown = nexus.api("PUT", f"/machines/{id_}/closed", {"on": False})
    check(not shown[0]["closed"] and not os.path.exists(places), f"{shown}")
    r = net.pull(saved, public, f"{IMAGE}:good")
    check(r.returncode != 0, "it got a version although Nexus passes nothing on")
    nexus.api("DELETE", "/mirror")
    check(nexus.api("GET", "/library")["kept_for_machines"] == 0, "the kept downloads stayed")
