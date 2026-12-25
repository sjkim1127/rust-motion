# Orca per-workspace environments

[`orca.yaml`](../../orca.yaml) defines four [Orca](https://github.com/stablyai/orca) environment
recipes. Each gives a workspace its own machine, reached over SSH, with a clone of this repository
at `/home/orca/rust-motion`. Using them is optional: nothing else in the repository depends on them.

| Recipe | Where | Default shape | Cost |
| --- | --- | --- | --- |
| `docker-ssh` | container on this machine | 4 CPUs, 8 GB | free; shares this machine |
| `azure-vm-ssh` | Azure VM, `japanwest` | `Standard_B4s_v2` (4 vCPU, 16 GB, burstable) | billed |
| `gcp-vm-ssh` | Compute Engine VM, `asia-northeast3-a` | `e2-standard-4` (4 vCPU, 16 GB) | billed |
| `vultr-vm-ssh` | Vultr instance, `icn` | `vc2-4c-8gb` (4 vCPU, 8 GB) | billed |

A cloud machine bills while it exists. Suspending an Azure or Google VM stops the compute charge but
not the disk (or, on Azure, the public IP). Vultr bills a halted instance like a running one, so only
destroying it stops the charge. Vultr's halt also cuts the power, so suspend first syncs and shuts
the guest down over SSH, and fails without halting a guest it cannot reach.

## What an environment holds

[`provision.sh`](provision.sh) defines it for every provider, on Ubuntu 24.04 as CI uses:

- the Rust toolchain from `rust-toolchain.toml`, with the `wasm32-unknown-unknown` target;
- `cargo-nextest`, `cargo-deny`, `cargo-audit` and `cargo-semver-checks`;
- Mesa's lavapipe, the software Vulkan adapter CI's Linux GPU job uses (it says nothing about speed);
- Node.js, Claude Code, the Antigravity CLI (`agy`) and the headless `orca` CLI.

`scripts.setup` ([`scripts/orca/setup.sh`](../orca/setup.sh)) fetches crates. It does not build.
Keep disk space free for builds: one `cargo xtask ci` run in a Docker environment left 49 GB in
`target/`.

## One-time desktop setup

1. Put `jq` and `curl` on `PATH`.
2. Git in an environment fetches without a credential and pushes with your forwarded ssh-agent.
   Load a key that is registered with GitHub (again after a reboot):

   ```bash
   ssh-add ~/.ssh/<your-github-key>
   ```

3. Orca reads agent forwarding from `~/.ssh/config`. Add the aliases you use:

   ```
   Host orca-rust-motion-docker orca-rust-motion-azure orca-rust-motion-gcp orca-rust-motion-vultr
     ForwardAgent yes
   ```

   Anything running in an environment, coding agents included, can use every key in your agent
   while the connection is open. Load only what it needs (`ssh-add -c` asks before each use).
4. Orca started from the Dock does not see your shell's exports. Put settings in
   `~/.config/orca-rust-motion/env`, a shell file that the scripts source, and keep it `chmod 600`.
5. Claude Code in an environment signs in with a token. Run `claude setup-token` once and add the
   result to that file:

   ```bash
   RUST_MOTION_ENV_CLAUDE_OAUTH_TOKEN='sk-ant-oat...'
   ```

   `create` and `resume` send it over SSH into the environment's `~/.claude/settings.json`; no
   image, recipe result or log holds it. Anything running in an environment can read it, so revoke
   it in your claude.ai settings if one is compromised. A `/login` session saved into an image does
   not work instead: its refresh token changes at each renewal, so environments created from that
   image are signed out after the first one renews it.

Recipe scripts get only `RUST_MOTION_ENV_*`, a provider's own variables and `SSH_AUTH_SOCK` from
Orca's environment (`passEnv` in `orca.yaml`).

## Provider setup

| Provider | Needs |
| --- | --- |
| Docker | a running Docker (OrbStack: `orbctl start`) |
| Azure | `az login` |
| Google Cloud | `gcloud auth login`; `compute.googleapis.com` enabled; `RUST_MOTION_ENV_GCP_PROJECT` or a gcloud default project |
| Vultr | an API key with this machine's address on its allow list, as `VULTR_API_KEY` in the settings file or `api-key` in `~/.vultr-cli.yaml` |

Cloud firewalls let SSH in from this machine's current IPv4 address only. It is looked up at
`api.ipify.org`; set `RUST_MOTION_ENV_SSH_SOURCE_IP` to override.

## Images

Each provider needs a base image once. It holds the toolchain and no credential. On a cloud
provider, every command below that starts a machine costs money.

```bash
scripts/orca-vm/image.sh <docker|azure|gcp|vultr> build
scripts/orca-vm/image.sh <provider> status
scripts/orca-vm/image.sh <provider> abort     # delete a half-done builder
```

Rebuild with `build` to pick up new tool versions or a fresher clone and crate cache.

### Signing Antigravity in

Either sign in inside each new workspace (`agy login --no-browser`), or save a sign-in layer once
per provider, which `create` then boots from:

```bash
scripts/orca-vm/image.sh <provider> auth          # prints the ssh command for the next step
ssh -t ... agy login --no-browser                 # in your own terminal
scripts/orca-vm/image.sh <provider> auth-commit   # checks the sign-in and saves the layer
```

The layer image holds your Antigravity credential: do not push or share it. `build` removes the
layer, because it sits on the old base, so sign in again after a rebuild.

## Check

```bash
orca vm recipe doctor <recipe-id> --json               # static, free
orca vm recipe doctor <recipe-id> --provision --json   # creates and destroys one
orca vm env doctor --run-setup --json                  # inside the environment
```

The doctor checks Claude Code's sign-in but not Antigravity's; use `agy login --status` for that.
Claude Code asks once in each new environment whether to trust the repository folder. The recipes
leave that answer to you.

The new-workspace composer lists recipes from the primary checkout's `orca.yaml`, so a recipe on a
branch does not appear there until it is merged.

## Settings

| Variable | Default | Meaning |
| --- | --- | --- |
| `RUST_MOTION_ENV_REF` | `main` | ref checked out in the environment's clone |
| `RUST_MOTION_ENV_CPUS`, `RUST_MOTION_ENV_MEMORY` | `4`, `8g` | container limits |
| `RUST_MOTION_ENV_AZURE_LOCATION`, `RUST_MOTION_ENV_AZURE_SIZE` | `japanwest`, `Standard_B4s_v2` | VM shape |
| `RUST_MOTION_ENV_AZURE_SHUTDOWN_UTC` | `1700` | daily shutdown of every Azure VM |
| `RUST_MOTION_ENV_GCP_PROJECT` | gcloud default | project |
| `RUST_MOTION_ENV_GCP_ZONE`, `RUST_MOTION_ENV_GCP_MACHINE` | `asia-northeast3-a`, `e2-standard-4` | VM shape |
| `RUST_MOTION_ENV_GCP_MAX_RUN` | `12h` | the VM stops itself after this long |
| `RUST_MOTION_ENV_VULTR_REGION`, `RUST_MOTION_ENV_VULTR_PLAN` | `icn`, `vc2-4c-8gb` | instance shape |

Azure subscriptions cap vCPUs per region and limit the regions they may use. Deallocated VMs still
count against the cap, so a full region fails with a quota error; pick another with
`RUST_MOTION_ENV_AZURE_LOCATION`.

## Removing everything

Destroy the workspaces first; then delete the images and shared resources.

- Docker: `docker rmi orca-rust-motion-auth orca-rust-motion-base`
- Azure: `az group delete -n orca-rust-motion-images`
- Google Cloud: delete the images `orca-rust-motion-base` and `orca-rust-motion-auth`, the firewall
  rule `orca-rust-motion-ssh` and the network `orca-rust-motion`
- Vultr: delete the snapshots and firewall group described `orca-rust-motion*`
