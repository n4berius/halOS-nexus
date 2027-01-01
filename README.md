# halOS Nexus

One web page for all your [halOS](https://github.com/n4berius/halOS) machines. You run it yourself, in Docker, Podman or LXC.

<p align="center">
  <a href="https://n4berius.github.io/halOS/">Website</a> ·
  <a href="https://github.com/n4berius/halOS">halOS, the server</a> ·
  <a href="https://github.com/n4berius/halOS-desktop">Apps for computer and phone</a> ·
  <b>halOS Nexus, for several machines</b>
</p>

> [!WARNING]
> **At the very start.** Version 0.1.0 is published, and it has only been tried against stand-ins, not real machines.

![Three machines on one page](docs/images/overview.webp)

<sub>Made-up machines, here and below.</sub>

| One machine | One address for apps |
|---|---|
| ![The models of one machine](docs/images/machine.webp) | ![The address and keys for apps](docs/images/connect.webp) |

On a phone:

<img src="docs/images/phone.webp" alt="The overview on a phone" width="240">

## What it does

- **Connects machines** with an address and a six-digit code. Either side can disconnect. While connected, only `halos_admin` can sign in on a machine, its own API keys are off, and everything goes through Nexus. Nothing on it is deleted.
- **Shows them:** what runs on each, memory, graphics, speed, power and temperature.
- **Manages them:** models, engines and their settings, updates of halOS and the engines, alerts, logs, the self-test, restart and shut down.
- **Keeps a library of models:** download one once, and copy it to any machine without the internet. Only models a machine's halOS lists, and not yet ones whose maker asks for a Hugging Face sign-in. Models you already keep on an SMB or NFS share can be taken from there instead of downloaded: Nexus only reads the share, and keeps a model only if every file is exactly the one your machine lists. An NFS server has to let the computer Nexus runs on read the folder (NFS version 3). NFS has no sign-in or encryption: anyone on that network may read the same files, and only the check of each file protects your models.
- **Serves machines without internet.** One switch per machine, on its Status tab: its halOS updates, engines and engine files then come through Nexus. It is not a web proxy: only halOS's own sources are passed on, and the machine checks every approval and digest itself, as before. Downloads are kept, so the next machine gets them from Nexus. Let's Encrypt and Folding@home are off on such a machine, and models come from the library. Nexus needs the internet, and the machine must reach Nexus on port 8741. Web search, alerts by phone and mail, and the clock are left to your network. Tried only with stand-ins.
- **Gives apps one address.** A request goes to a machine that runs the model it asks for, and a conversation stays on the machine that had it.
- **Users and keys** of its own. Each user sees only their own keys.
- **Takes over from your first machine,** if you want: its users keep their password and programs keep their key. Not copied: limits, prices, chats, memories, and people who sign in with a code or passkey.

Not yet: limits, copying users and keys to the machines, outside providers, routing rules, MCP and knowledge.

A machine needs halOS 0.3.9 or newer, 0.3.10 to take models from the library, and 0.3.11 to go without internet. Update it to that before you take its internet away. An older halOS doesn’t show that it is managed, and has no chat even for `halos_admin` while connected.

## Install it

Version 0.1.0 is published. It does not have the library of models yet: that comes with the next one.

- **With Portainer,** without a terminal: choose **Stacks**, **Add stack**, paste [compose.image.yaml](compose.image.yaml) and press **Deploy**. The setup code is in the container's log: **Containers**, then the log button beside Nexus.
- **With Docker:**
  ```
  docker run -d --name halos-nexus --restart unless-stopped -p 8740:8740 -p 8741:8741 -v nexus:/data --read-only --cap-drop ALL --security-opt no-new-privileges ghcr.io/n4berius/halos-nexus:latest
  docker logs halos-nexus
  ```
- **With Podman:** the same two commands, with `podman` for `docker`. For Nexus to start again after a restart of the computer, also turn on `podman-restart.service`.

- **In LXC,** install Docker or Podman inside the container and use the lines above.

Then open `http://<this computer>:8740` and make the admin account with the setup code from the log.

## Build it yourself

```
git clone https://github.com/n4berius/halOS-nexus
cd halOS-nexus
docker compose up -d --build
```

Then open `http://<this computer>:8740` and make the admin account. It asks for the setup code that Nexus wrote in its log: `docker compose logs nexus`.

On each halOS machine, open **Settings**, **Other machines**, choose **Connect to halOS Nexus**, and type what it shows under **Add a machine** in Nexus.

## Put https in front of it

Nexus has no https of its own. Over plain http, passwords, API keys and what people ask the models cross your network unencrypted. Before others use it, put a reverse proxy with https in front of it, and don't open port 8740 to the internet.

Set `HALOS_NEXUS_PROXY` to the IP address that the proxy's requests come from. Nexus then believes the proxy about each visitor's address, so that one person's wrong passwords don't lock out everybody.

## Keep it safe

The library of models is in the `nexus` volume too, so give it room: a model is often 20 GB or more. What is kept for machines without internet is there too, and can be deleted on the Library page.

Everything is in the `nexus` volume, including what Nexus uses to manage your machines, the hashes of all passwords and keys, and the passwords of any shares, which are stored as they are. Whoever reads it can manage every connected machine. Guard it, and any backup of it, like a password.

## Settings

| Variable | Default | For |
| --- | --- | --- |
| `HALOS_NEXUS_LISTEN` | `0.0.0.0:8740` | where it listens |
| `HALOS_NEXUS_MACHINES` | `0.0.0.0:8741` | where machines without internet get their downloads |
| `HALOS_NEXUS_MACHINES_PORT` | the port above | the port machines ask, if the container passes it on under another one |
| `HALOS_NEXUS_DATA` | `/data` | what it keeps |
| `HALOS_NEXUS_NAME` | the address in your browser | what machines call this Nexus |
| `HALOS_NEXUS_PROXY` | none | the IP address of your reverse proxy |
| `HALOS_NEXUS_HF`, `HALOS_NEXUS_GITHUB` | Hugging Face, GitHub | where the library downloads from |
