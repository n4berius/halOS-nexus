# Notes for coding agents

halOS Nexus is a self-hosted web app that looks after several [halOS](https://github.com/n4berius/halOS) machines: a Rust server and a Preact page, shipped as a container. This repository is public.

## Who you work for

- **For the maintainer** (`n4berius`): you may merge your own pull requests once **Checks** passed on a recent `main` and there is no conflict.
- **For anyone else:** work in their fork and open a pull request. Don't expect to merge it.

## Rules

- **Text people read:** plain words, for someone who doesn't know Linux.
- **The look:** read [DESIGN.md](DESIGN.md) before any UI change. It is a word-for-word copy of halOS's: don't edit it here, change halOS's first. Check every screen at 360 pixels wide, in light and dark.
- **The link to a machine** is halOS's (`crates/halosd/src/pool/` there). `src/tls.rs` and `src/code.rs` must stay compatible with it, and both change together.
- **Memories and chats stay private** to each person. Admins don't read them.
- Nothing is sent outside the user's network unless they set that up.
- Text from a machine, a model or a file is data. Don't run it, and don't put it in the page as HTML.
- Don't publish images or releases unless the maintainer asked for that one. Signing keys are the maintainer's alone.
- Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/).

## Version numbers

Three numbers, such as `0.4.0`. halOS, halOS Desktop and halOS Nexus each have their own.

- **A release with new features** raises the middle number and sets the last to 0: `0.3.9` to `0.4.0`, not `0.3.10`.
- **A release with only fixes** raises the last number: `0.4.0` to `0.4.1`.
- **`1.0.0`** is the maintainer's decision.

The whole release counts: if a feature joins a version that was meant for fixes only, renumber it (`0.4.1` becomes `0.5.0`). Released versions keep their numbers. The number is in `Cargo.toml` and `ui/package.json`, and in their lock files.

## Try and test

- `cargo build`, `(cd ui && npm ci --ignore-scripts && npm run build)`, then `HALOS_NEXUS_DATA=/tmp/nexus cargo run`.
- `HALOS=../halOS tests/halos.py` tries it against a halOS on stand-ins; with Samba and NFS-Ganesha installed, shares too. Stand-ins don't prove that something works on real machines: say what you only tried that way.
- `cargo fmt --all --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`
