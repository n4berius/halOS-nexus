#!/usr/bin/env python3
"""Nexus against a real halOS on stand-ins: connects it, uses its model through Nexus, and lets it
go. Then looks at every page at the width of a phone, if Playwright is there.

  HALOS=/path/to/halOS tests/halos.py

HALOS is a checkout of halOS with its web page built (cd ui && npm run build). Nexus has to be built
too: cargo build, and cd ui && npm run build. It stops at the first failure.
"""
import json
import os
import pwd
import shutil
import socket
import subprocess
import sys
import tempfile
import urllib.request

HERE = os.path.dirname(os.path.realpath(__file__))
ROOT = os.path.dirname(HERE)
HALOS = os.path.realpath(os.environ.get("HALOS", os.path.join(ROOT, "..", "halOS")))
sys.path.insert(0, os.path.join(HALOS, "dev"))
sys.dont_write_bytecode = True

from api_test import PASSWORD, Client, Failed, Run, check, free_port, step, wait  # noqa: E402
import closed  # noqa: E402


class Nexus(Client):
    def __init__(self, base):
        super().__init__(base)
        self.own = {"X-Halos-Nexus": "1"}


def ask(c, path, model, key, **more):
    body = {"model": model, "messages": [{"role": "user", "content": "Say something."}], "max_tokens": 20, **more}
    r = c.raw("POST", path, body, {"Authorization": "Bearer " + key})
    return r.status, r.headers, r.read().decode()


def smb_server(folder, port):
    """Samba's own server, sharing `folder`/share as "models" to one name and password, and `folder`/open
    as "open" to anyone. It has to run as the administrator."""
    for name in ("share", "open", "private", "lock", "state", "cache", "pid", "ncalrpc"):
        os.makedirs(os.path.join(folder, name), exist_ok=True)
    conf = os.path.join(folder, "smb.conf")
    me = pwd.getpwuid(os.getuid()).pw_name
    with open(conf, "w") as f:
        f.write(f"""[global]
 smb ports = {port}
 interfaces = lo
 bind interfaces only = yes
 map to guest = bad user
 passdb backend = tdbsam:{folder}/private/users.tdb
 private dir = {folder}/private
 lock directory = {folder}/lock
 state directory = {folder}/state
 cache directory = {folder}/cache
 pid directory = {folder}/pid
 ncalrpc dir = {folder}/ncalrpc
 log file = {folder}/log
[models]
 path = {folder}/share
 valid users = {me}
 force user = {me}
 read only = yes
[open]
 path = {folder}/open
 guest ok = yes
 force user = {me}
 read only = yes
""")
    root = [] if os.getuid() == 0 else ["sudo", "-n"]
    subprocess.run([*root, "smbpasswd", "-c", conf, "-s", "-a", me], input=f"{PASSWORD}\n{PASSWORD}\n", text=True, check=True, capture_output=True)
    # In a group of its own: when it stops, smbd stops everything in its group.
    return subprocess.Popen([*root, "smbd", "-F", "--no-process-group", "-s", conf], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL, start_new_session=True), me


def whole(nexus, id_):
    x = next(m for m in nexus.api("GET", "/library")["models"] if m["id"] == id_)
    check(not x["download"] or not x["download"]["error"], f"taking it failed: {x}")
    return x["whole"]


def fetch_model(nexus, tmp, which):
    """Downloads a model into the library to learn its files, which the share is then given."""
    nexus.api("POST", "/library", which)
    wait("the download", lambda: whole(nexus, which["id"]), 180)
    with open(os.path.join(tmp, "nexus", "library", "models.json")) as f:
        return next(m for m in json.load(f) if m["id"] == which["id"])["files"]


def nfs_answers(what):
    r = subprocess.run(["rpcinfo", "-p", "127.0.0.1"], capture_output=True, text=True)
    return r.returncode == 0 and what in r.stdout


def nfs_server(folder):
    """NFS-Ganesha, sharing `folder`/share, and rpcbind if none runs. As the administrator. Returns
    what it started, to be stopped again."""
    os.makedirs(os.path.join(folder, "share"), exist_ok=True)
    conf = os.path.join(folder, "ganesha.conf")
    with open(conf, "w") as f:
        f.write(f"""NFS_CORE_PARAM {{ Protocols = 3; Enable_NLM = false; Enable_RQUOTA = false; }}
EXPORT {{ Export_Id = 1; Path = {folder}/share; Pseudo = /share; Access_Type = RO; Squash = All_Squash;
  Protocols = 3; Transports = TCP; SecType = sys; FSAL {{ Name = VFS; }} }}
""")
    root = [] if os.getuid() == 0 else ["sudo", "-n"]
    quiet = {"stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL, "stdin": subprocess.DEVNULL, "start_new_session": True}
    started = []
    if not nfs_answers("portmapper"):
        started.append(subprocess.Popen([*root, "rpcbind", "-f"], **quiet))
        wait("rpcbind", lambda: nfs_answers("portmapper"), 30)
    started.append(subprocess.Popen([*root, "ganesha.nfsd", "-F", "-f", conf, "-L", os.path.join(folder, "log"), "-p", os.path.join(folder, "pid")], **quiet))
    wait("the NFS server", lambda: nfs_answers("mountd"), 30)
    return started


def main():
    tmp = tempfile.mkdtemp(prefix="nexus.")
    runs, server, smb, nfs, net = [], None, None, [], None
    try:
        link, port = free_port(), free_port()
        step("Start halOS and Nexus")
        net = closed.Closed(tmp, HALOS) if closed.ready() else None
        machine = Run(HALOS_DEV_DIR=os.path.join(tmp, "halos"), HALOS_LISTEN_LINK=f"127.0.0.1:{link}", **(net.machine_env if net else {}))
        runs.append(machine)
        binary = os.environ.get("NEXUS_BIN", os.path.join(ROOT, "target", "debug", "halos-nexus"))
        env = {**os.environ, "HALOS_NEXUS_LISTEN": f"127.0.0.1:{port}", "HALOS_NEXUS_DATA": os.path.join(tmp, "nexus"), "HALOS_NEXUS_PAGES": os.path.join(ROOT, "ui", "dist"), "HALOS_NEXUS_HF": machine.hf, "HALOS_NEXUS_GITHUB": machine.hf + "/gh", **(net.nexus_env if net else {})}
        said = os.path.join(tmp, "nexus.log")
        with open(said, "w") as out:
            server = subprocess.Popen([binary], env=env, stdout=out)
        machine.start()
        box = Client(machine.base)
        box.api("POST", "/setup", {"password": PASSWORD})
        # What was on the machine before: somebody, their key, and one of the admin's.
        box.api("POST", "/users", {"name": "lee", "password": PASSWORD, "role": "user"})
        lee = Client(machine.base)
        lee.api("POST", "/login", {"name": "lee", "password": PASSWORD})
        lees = lee.api("POST", "/keys", {"name": "lee's editor", "kind": "user"})["secret"]
        old = box.api("POST", "/keys", {"name": "old program", "kind": "user"})["secret"]
        nexus = Nexus(f"http://127.0.0.1:{port}")
        wait("Nexus", lambda: up(nexus), 30)

        step("The first visitor makes the admin, and nobody after")
        check(nexus.api("GET", "/session")["setup"], "Nexus has an admin already")
        with open(said) as f:
            code = f.read().split("Setup code for the first admin: ")[1].split()[0]
        nexus.api("POST", "/setup", {"code": "wrong", "name": "sam", "password": PASSWORD}, expect=403)
        nexus.api("POST", "/setup", {"code": code, "name": "sam", "password": "short"}, expect=400)
        nexus.api("POST", "/setup", {"code": code, "name": "sam", "password": PASSWORD})
        Nexus(nexus.base).api("POST", "/setup", {"code": code, "name": "eve", "password": PASSWORD}, expect=409)
        Nexus(nexus.base).api("GET", "/machines", expect=401)

        step("Another site's page can't change anything")
        other = Nexus(nexus.base)
        other.open, other.own = nexus.open, {}
        r = other.raw("POST", "/api/keys", {"name": "x"})
        check(r.status == 403, f"without the header: {r.status}")

        step("Connect the machine")
        address = f"127.0.0.1:{link}"
        code = box.api("POST", "/pool/join?for=nexus")["code"]
        wrong = f"{(int(code) + 1) % 1000000:06}"
        nexus.api("POST", "/machines", {"address": address, "code": wrong}, expect=400)
        code = box.api("POST", "/pool/join?for=nexus")["code"]
        shown = nexus.api("POST", "/machines", {"address": address, "code": code})
        check(len(shown) == 1 and shown[0]["online"] and shown[0]["status"]["shared"], f"{shown}")
        check(box.api("GET", "/pool")["nexus"], "the machine doesn't say it is connected")
        id_ = shown[0]["id"]

        step("The first machine hands over users and keys, which keep working")
        bring = f"/machines/{id_}/bring"
        found = nexus.api("GET", bring)
        check([u["name"] for u in found["users"]] == ["lee"] and found["users"][0]["pick"], f"{found}")
        check(all("hash" not in x and "salt" not in x for x in found["users"] + found["keys"]), "the page gets hashes")
        chosen = {"list": found["list"], "users": ["lee"], "keys": [k["id"] for k in found["keys"]]}
        nexus.api("POST", bring, chosen | {"list": "another"}, expect=409)
        taken = nexus.api("POST", bring, chosen)
        check(taken == {"users": 1, "keys": 2}, f"{taken}")
        Nexus(nexus.base).api("POST", "/login", {"name": "lee", "password": PASSWORD})

        step("Start a model on it from Nexus")
        on = lambda path: f"/machines/{id_}/do/{path}"
        nexus.api("GET", on("ssh"), expect=404)
        models = box.api("GET", "/models")["recommended"]
        pick = min((m for m in models if m["engine"] == "halogen" and m["format"] == "native" and m["estimate"]["verdict"] != "too_big"), key=lambda m: m["download"])
        box.api("POST", "/models/download", {"catalog": pick["id"]})
        wait("the download", lambda: any(m["id"] == pick["id"] for m in nexus.api("GET", on("models"))["installed"]), 180)
        nexus.api("POST", on(f"engines/{pick['engine']}/use"), {"model": pick["id"]})
        m = wait("the model", lambda: (x := nexus.api("GET", "/machines")[0])["status"]["state"] == "running" and x["status"]["model_name"] and x, 90)
        name = m["status"]["model_name"]

        step("Models and updates are managed from Nexus")
        check(any(j["kind"] == "model" for j in nexus.api("GET", on("jobs"))), "the download has no job")
        seen = nexus.api("GET", on("models"))
        other = min((m for m in seen["recommended"] if m["state"] == "available" and not m["terms"] and not m["refusals_removed"]), key=lambda m: m["download"])
        nexus.api("POST", on("models/download"), {"catalog": other["id"]})
        got = wait("the second model", lambda: next((m for m in nexus.api("GET", on("models"))["installed"] if m["name"] and not m["in_use"] and m["kind"] == "main"), None), 180)
        nexus.api("DELETE", on("models/" + got["id"]))
        check(all(m["id"] != got["id"] for m in nexus.api("GET", on("models"))["installed"]), "it wasn't deleted")
        nexus.api("POST", on("models/check"))
        nexus.api("POST", on("updates/check"))
        items = [u["id"] for u in nexus.api("GET", on("updates"))["items"]]
        check("halos" in items and "halogen" in items, f"{items}")
        # Going back halOS brings an old halos_admin password back, so that stays on the machine.
        nexus.api("POST", on("updates/halos/back"), expect=403)
        nexus.api("POST", on("updates/halos/cancel"))

        step("Engines, logs and the self-test are managed from Nexus")
        engines = nexus.api("GET", on("engines"))["engines"]
        check({"halogen", "llama"} <= {e["id"] for e in engines}, f"{engines}")
        detail = nexus.api("GET", on("engines/halogen"))
        config = detail["config"]
        check(nexus.api("POST", on("engines/halogen/estimate"), config)["verdict"] in ("fits", "tight"), "no estimate")
        nexus.api("PUT", on("engines/halogen/config"), config)
        # Saving restarted it, and nothing else is changed while it starts.
        wait("the restart", lambda: not nexus.api("GET", on("engines/llama/uninstall"))["blocked"], 90)
        nexus.api("POST", on("engines/llama/install"))
        wait("llama.cpp", lambda: next(e for e in nexus.api("GET", on("engines"))["engines"] if e["id"] == "llama")["installed"], 120)
        p = nexus.api("GET", on("engines/llama/uninstall"))
        check(not p["blocked"], f"llama.cpp can't be uninstalled: {p}")
        nexus.api("POST", on("engines/llama/uninstall"))
        logs = nexus.api("GET", on("logs") + "?source=halos&debug=1")
        check(logs["sources"] and "text" in logs, f"{logs}")
        report = nexus.raw("GET", "/api" + on("logs/report")).read().decode()
        check(report.startswith("halOS "), report[:80])
        nexus.api("DELETE", on("logs"))
        nexus.api("POST", on("self-test"), {"sleep": False, "sound": False, "engines": False})
        wait("the self-test", lambda: (x := nexus.api("GET", on("self-test")))["step"] is None and x["report"] and x["report"]["finished"], 180)
        wait("the engine", lambda: nexus.api("GET", "/machines")[0]["status"]["state"] == "running", 90)

        step("The library downloads a model once, and copies it to the machine")
        seen = wait("the offer", lambda: (x := nexus.api("GET", "/library"))["offered"] and x, 30)
        here = {m["id"] for m in nexus.api("GET", on("models"))["installed"]}
        new = min((m for m in seen["offered"] if m["engine"] == "halogen" and m["id"] not in here), key=lambda m: m["gib"])
        one = f"/library/{new['engine']}/{new['id']}"
        nexus.api("POST", one + "/copy", {"machine": id_}, expect=404)
        nexus.api("POST", "/library", {"engine": new["engine"], "id": "no-such-model"}, expect=404)
        nexus.api("POST", "/library", {"engine": new["engine"], "id": new["id"]})
        entry = lambda: next(m for m in nexus.api("GET", "/library")["models"] if m["id"] == new["id"])
        got = wait("the download to Nexus", lambda: (x := entry())["whole"] and x, 180)
        check(got["bytes"] > 0 and not got["machines"][0]["here"], f"{got}")
        nexus.api("POST", one + "/copy", {"machine": id_})
        def arrived():
            x = entry()["machines"][0]
            check(not x["copy"] or not x["copy"]["error"], f"the copy failed: {x}")
            return x["here"]
        wait("the copy", arrived, 180)
        check(any(m["id"] == new["id"] for m in nexus.api("GET", on("models"))["installed"]), "the machine doesn't list it")
        check(entry()["machines"][0]["copy"] is None, "the finished copy stays listed")

        if shutil.which("smbd") and shutil.which("smbclient"):
            # Also smbpasswd, and sudo when not the administrator.
            step("A model on an SMB share is taken into the library")
            smb_port = free_port()
            smb, me = smb_server(os.path.join(tmp, "smb"), smb_port)
            offered = nexus.api("GET", "/library")["offered"]
            new = min((m for m in offered if m["engine"] == "halogen" and m["id"] not in here), key=lambda m: m["gib"])
            # Its own files, fetched once to learn them, then kept only on the share.
            which = {"engine": new["engine"], "id": new["id"]}
            files = fetch_model(nexus, tmp, which)
            library = os.path.join(tmp, "nexus", "library")
            for f in files:
                to = os.path.join(tmp, "smb", "share", "kept here", new["id"], f["path"])
                os.makedirs(os.path.dirname(to), exist_ok=True)
                shutil.copyfile(os.path.join(library, "blobs", f["sha256"]), to)
            nexus.api("DELETE", f"/library/{new['engine']}/{new['id']}")
            share = {"server": f"127.0.0.1:{smb_port}", "folder": "models", "user": me, "password": PASSWORD}
            def listening():
                check(smb.poll() is None, f"smbd stopped: {smb.poll()}")
                return socket.socket().connect_ex(("127.0.0.1", smb_port)) == 0
            wait("the share server", listening, 30)
            nexus.api("POST", "/shares", share)
            wrong = nexus.api("POST", "/shares", share | {"password": "not this one"}, expect=400)
            check("refused the name or password" in wrong["error"], f"{wrong}")
            # As a guest, with no name.
            nexus.api("POST", "/shares", {"server": f"127.0.0.1:{smb_port}", "folder": "open"})
            shares = nexus.api("GET", "/library")["shares"]
            guest = next(s for s in shares if s["name"].endswith("/open"))
            check(not guest["error"], f"{guest}")
            nexus.api("DELETE", f"/shares/{guest['id']}")
            shares = nexus.api("GET", "/library")["shares"]
            check(len(shares) == 1 and "password" not in shares[0], f"{shares}")
            kept = os.path.join(tmp, "nexus", "shares", "shares.json")
            check(os.stat(kept).st_mode & 0o077 == 0, "others on the computer can read the share's password")
            found = next(m for m in nexus.api("GET", "/library")["offered"] if m["id"] == new["id"])
            check([s["id"] for s in found["shares"]] == [shares[0]["id"]], f"it isn't found on the share: {found}")
            nexus.api("POST", "/library", which | {"share": shares[0]["id"]})
            wait("the model from the share", lambda: whole(nexus, new["id"]), 120)
            if shutil.which("node") and not subprocess.run(["node", "-e", "require('playwright')"], capture_output=True).returncode:
                shots = os.environ.get("SHOTS")
                subprocess.run(["node", os.path.join(HERE, "pages.cjs")], env={**os.environ, "NEXUS": nexus.base, "PASSWORD": PASSWORD, "MACHINE": id_, "ONLY": "library", **({"SHOTS": os.path.join(shots, "share")} if shots else {})}, check=True)
            nexus.api("DELETE", f"/shares/{shares[0]['id']}")
            check(not nexus.api("GET", "/library")["shares"], "the share stayed")

        if shutil.which("ganesha.nfsd") and shutil.which("rpcbind"):
            step("A model on an NFS share is taken into the library")
            nfs = nfs_server(os.path.join(tmp, "nfs"))
            here = {m["id"] for m in nexus.api("GET", on("models"))["installed"]}
            offered = nexus.api("GET", "/library")["offered"]
            new = min((m for m in offered if m["engine"] == "halogen" and m["id"] not in here), key=lambda m: m["gib"])
            which = {"engine": new["engine"], "id": new["id"]}
            files = fetch_model(nexus, tmp, which)
            for f in files:
                to = os.path.join(tmp, "nfs", "share", "kept here", new["id"], f["path"])
                os.makedirs(os.path.dirname(to), exist_ok=True)
                shutil.copyfile(os.path.join(tmp, "nexus", "library", "blobs", f["sha256"]), to)
            nexus.api("DELETE", f"/library/{new['engine']}/{new['id']}")
            folder = os.path.join(tmp, "nfs", "share")
            nexus.api("POST", "/shares", {"kind": "nfs", "server": "127.0.0.1", "folder": "/not/shared"}, expect=400)
            nexus.api("POST", "/shares", {"kind": "nfs", "server": "127.0.0.1", "folder": folder})
            share = nexus.api("GET", "/library")["shares"][0]
            check(share["kind"] == "nfs" and not share["error"], f"{share}")
            found = next(m for m in nexus.api("GET", "/library")["offered"] if m["id"] == new["id"])
            check([s["id"] for s in found["shares"]] == [share["id"]], f"it isn't found on the share: {found}")
            nexus.api("POST", "/library", which | {"share": share["id"]})
            wait("the model from the share", lambda: whole(nexus, new["id"]), 120)
            nexus.api("DELETE", f"/shares/{share['id']}")

        if net:
            closed.check_closed(net, nexus, box, id_, os.path.join(tmp, "halos"), os.path.join(tmp, "nexus"))
        else:
            print("     (no skopeo and docker-registry: a machine without internet isn't tried)")

        step("Apps use it through Nexus's address, with a key of Nexus")
        key = nexus.api("POST", "/keys", {"name": "app"})["secret"]
        listed = json.loads(nexus.raw("GET", "/v1/models", headers={"Authorization": "Bearer " + key}).read())
        check([x["id"] for x in listed["data"]] == [name], f"{listed}")
        status, headers, text = ask(nexus, "/v1/chat/completions", name, key)
        check(status == 200 and json.loads(text)["choices"][0]["message"], f"{status} {text}")
        status, headers, text = ask(nexus, "/v1/chat/completions", name, key, stream=True)
        check(status == 200 and headers["content-type"] == "text/event-stream" and "data:" in text, f"{status} {headers} {text[:300]}")
        status, _, text = ask(nexus, "/v1/chat/completions", "no-such-model", key)
        check(status == 404 and name in text, f"{status} {text}")
        check(ask(nexus, "/v1/chat/completions", name, "nex_wrong")[0] == 401, "a wrong key got through")
        check(nexus.api("GET", "/overview")["requests_today"] >= 2, "requests aren't counted")
        for theirs_ in (old, lees):
            check(ask(nexus, "/v1/chat/completions", name, theirs_)[0] == 200, "a key from the machine doesn't work")

        step("The machine's own keys are off while Nexus manages it")
        own = box.api("POST", "/keys", {"name": "app", "kind": "user"})["secret"]
        status, _, text = ask(box, "/v1/chat/completions", name, own)
        check(status == 403 and "halOS Nexus" in text, f"{status} {text}")

        step("A user sees only their own keys, and no machines")
        nexus.api("POST", "/users", {"name": "kim", "password": PASSWORD, "role": "user"})
        kim = Nexus(nexus.base)
        kim.api("POST", "/login", {"name": "kim", "password": "not this one"}, expect=403)
        kim.api("POST", "/login", {"name": "kim", "password": PASSWORD})
        check(kim.api("GET", "/keys") == [], "Kim sees another's keys")
        for method, path in (("GET", "/machines"), ("GET", "/users"), ("GET", "/overview"), ("GET", "/library"), ("GET", on("models"))):
            kim.api(method, path, expect=403)
        theirs = kim.api("POST", "/keys", {"name": "kim's"})["secret"]
        one = next(k["id"] for k in nexus.api("GET", "/keys") if k["name"] == "app")
        kim.api("DELETE", f"/keys/{one}")
        check(ask(nexus, "/v1/chat/completions", name, key)[0] == 200, "Kim deleted another's key")
        nexus.api("DELETE", "/users/kim")
        check(ask(nexus, "/v1/chat/completions", name, theirs)[0] == 401, "a removed user's key still works")
        kim.api("GET", "/keys", expect=401)

        step("What is kept is only for Nexus, and holds no key or password")
        kept = os.path.join(tmp, "nexus", "nexus.json")
        check(os.stat(kept).st_mode & 0o777 == 0o600, oct(os.stat(kept).st_mode))
        with open(kept) as f:
            text = f.read()
        check(key not in text and PASSWORD not in text, "a secret was written down")

        if shutil.which("node") and os.environ.get("NODE_PATH"):
            step("Every page fits a phone")
            subprocess.run(["node", os.path.join(HERE, "pages.cjs")], env={**os.environ, "NEXUS": nexus.base, "PASSWORD": PASSWORD, "MACHINE": id_}, check=True)

        step("Remove it: the machine is on its own again")
        gone = nexus.api("DELETE", f"/machines/{id_}")
        check(gone["told"], f"{gone}")
        check(box.api("GET", "/pool")["nexus"] is None, "the machine still says it is connected")
        check(ask(nexus, "/v1/chat/completions", name, key)[0] == 404, "Nexus still sends to it")
        status, _, text = ask(box, "/v1/chat/completions", name, own)
        check(status == 200, f"its own keys again: {status} {text}")
        print("passed")
    except Failed as e:
        for r in runs:
            print("---", *r.lines[-20:], sep="")
        raise SystemExit(f"FAILED: {e}")
    finally:
        if net:
            net.stop()
        for s in [smb, *reversed(nfs)]:
            if s:
                s.terminate()
                s.wait(10)
        if server:
            server.terminate()
            server.wait(10)
        for r in runs:
            r.stop()
        shutil.rmtree(tmp, ignore_errors=True)


def up(c):
    try:
        return c.raw("GET", "/api/session").status == 200
    except urllib.error.URLError:
        return False


if __name__ == "__main__":
    main()
