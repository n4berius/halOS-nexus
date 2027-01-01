# halOS Nexus

One web page for all your [halOS](https://github.com/n4berius/halOS) machines. You run it yourself, in Docker, Podman or LXC.

It is at the very start, not released yet, and has only been tried against stand-ins, not real machines.

## What it does

- **Connects machines** with an address and a six-digit code. Either side can disconnect. While connected, only `halos_admin` can sign in on a machine, its own API keys are off, and everything goes through Nexus. Nothing on it is deleted.
- **Shows them:** what runs on each, memory, graphics, speed, power and temperature.
- **Manages them:** download, use, update and delete models, stop or start the engine, update halOS and the engines, and restart or shut down.
- **Gives apps one address.** A request goes to a machine that runs the model it asks for, and a conversation stays on the machine that had it.
- **Users and keys** of its own. Each user sees only their own keys.
- **Takes over from your first machine,** if you want: its users keep their password and programs keep their key. Not copied: limits, prices, chats, memories, and people who sign in with a code or passkey.

Not yet: limits, copying users and keys to the machines, outside providers, routing rules, MCP and knowledge.

A machine needs a halOS that knows Nexus, which isn't released yet. An older halOS doesn’t show that it is managed, and has no chat even for `halos_admin` while connected.

## Try it

```
git clone https://github.com/n4berius/halOS-nexus
cd halOS-nexus
docker compose up -d --build
```

Then open `http://<this computer>:8740`. **The first visitor makes the admin account,** so open it right away.

On each halOS machine, open **Settings**, **Other machines**, choose **Join another halOS**, and type what it shows under **Add a machine** in Nexus.

Nexus serves plain http. Use it on your own network only, or put a reverse proxy with https in front of it.

## Keep it safe

Everything is in the `nexus` volume, including what Nexus uses to manage your machines. Treat a copy of it like a password.

## Settings

| Variable | Default | For |
| --- | --- | --- |
| `HALOS_NEXUS_LISTEN` | `0.0.0.0:8740` | where it listens |
| `HALOS_NEXUS_DATA` | `/data` | what it keeps |
| `HALOS_NEXUS_NAME` | the address in your browser | what machines call this Nexus |
