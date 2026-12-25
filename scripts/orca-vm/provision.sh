#!/usr/bin/env bash
# Turn an Ubuntu 24.04 machine into a rust-motion workspace environment. Run as
# root: the Docker image and every cloud base image use it, so the toolchain is
# defined once. Expects orca-git-ssh next to this file. It stores no credential.
#   provision.sh USER [vm]
set -euo pipefail

ENV_USER=${1:?usage: provision.sh USER [vm]}
MACHINE_KIND=${2:-container}
REPO_URL=https://github.com/rust-motion/rust-motion
here=$(cd "$(dirname "$0")" && pwd)

# Pinned versions, with each download's checksum per architecture below. The
# Rust version comes from the repository's rust-toolchain.toml.
NODE_VERSION=24.24.0
CLAUDE_VERSION=2.1.358
AGY_VERSION=1.6.4-4620199824064512
ORCA_VERSION=1.4.320 # keep near the desktop app's version
NEXTEST_VERSION=0.9.154
DENY_VERSION=0.22.3
AUDIT_VERSION=0.23.0
SEMVER_CHECKS_VERSION=0.52.0

case "$(uname -m)" in
  x86_64)
    rust_arch=x86_64 node_arch=x64 orca_arch=x64
    agy_path=linux-x64/cli_linux_x64.tar.gz
    agy_sha512=ec5844c3130cd78b9ccdb10ec9bf6f6ec960933b4cc3efe7c23c6a80b4635591d2a4b3cc9d8e25c5afe0b60adddca3452cbea67112bade42f09240ad5e1d3272
    orca_sha=a5978ee988f7ee8d1604d9f41aab8b773cfbff0ab03c5053dc051f76d3823213
    nextest_sha=4168dffaa1d41dd9490c7027e4f59fe654d0a139cebcc96bf418d42c7c4b0e31
    deny_sha=f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c
    audit_sha=b77993532b253fcbf550996d7716465ec3d734d4e74e7f87bfb65a19add0fb59
    semver_sha=3240d156a489369b42e17dddced9cb4bb3e976dc4a84ab1d93e46e47115e0e4b
    ;;
  aarch64)
    rust_arch=aarch64 node_arch=arm64 orca_arch=arm64
    agy_path=linux-arm/cli_linux_arm64.tar.gz
    agy_sha512=4ccca64dd7eb8aafcc0513350f4d7f3b46c71c2a71751eca329a0c492b4c59fe627d9e741786dcba0fb02c70143747392eb1380573ce0629690868afee409265
    orca_sha=bc49f74cdf6031dedfcf7ad876896be344163caa8d82912bc25dab8074ae5f5b
    nextest_sha=991bd6d0abb41769429936b95e3ae3f925e61a6098cc205d73aca3b1bffabe80
    deny_sha=7058ed596d0c395c793f8b9da2a5f9c1701bcf80988bead0e3774b30fc15b68d
    audit_sha=00eff3158429b9629abe8748e971f29f99ee53d4cff54a25072cbb15167bdda8
    semver_sha=86fa1e039a2ae58b440cc13e509c1e0667eee53aa561bb1fc13a0854841c62d4
    ;;
  *)
    echo "provision: unsupported machine $(uname -m)" >&2
    exit 1
    ;;
esac

export DEBIAN_FRONTEND=noninteractive
# A fresh cloud VM may still be running its own apt jobs.
command -v cloud-init >/dev/null 2>&1 && cloud-init status --wait >/dev/null 2>&1 || true
apt-get -o DPkg::Lock::Timeout=300 update
# python3-dev for the PyO3 crate; Mesa's lavapipe is the software Vulkan adapter
# CI's Linux GPU job also uses.
apt-get -o DPkg::Lock::Timeout=300 install -y --no-install-recommends \
  openssh-server openssh-client git curl ca-certificates sudo \
  build-essential cmake pkg-config libssl-dev file python3 python3-dev python3-venv \
  jq ripgrep xz-utils unzip less mesa-vulkan-drivers libvulkan1 vulkan-tools

# Linking the workspace's test binaries can outgrow a small VM's memory.
if [ "$MACHINE_KIND" = vm ] && [ -z "$(swapon --noheadings --show)" ] && [ ! -e /swapfile ]; then
  fallocate -l 8G /swapfile
  chmod 600 /swapfile
  mkswap /swapfile
  swapon /swapfile
  echo '/swapfile none swap sw 0 0' >>/etc/fstab
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# fetch FILE URL sha256|sha512 SUM: download into $work and verify.
fetch() {
  curl -fsSL --retry 3 -o "$work/$1" "$2"
  echo "$4  $work/$1" | "${3}sum" -c - >/dev/null || {
    echo "provision: checksum mismatch for $2" >&2
    exit 1
  }
}

# install_binary FILE NAME [AS]: put the archive's NAME into /usr/local/bin.
install_binary() {
  local dir found
  dir=$(mktemp -d -p "$work")
  tar -xzf "$work/$1" -C "$dir" --no-same-owner
  found=$(find "$dir" -type f -name "$2" | head -n1)
  [ -n "$found" ] || {
    echo "provision: no $2 in $1" >&2
    exit 1
  }
  install -m 0755 "$found" "/usr/local/bin/${3:-$2}"
}

# Node (Claude Code and Orca's SSH relay), checked against the release's sums.
node_tar="node-v$NODE_VERSION-linux-$node_arch.tar.xz"
curl -fsSL -o "$work/$node_tar" "https://nodejs.org/dist/v$NODE_VERSION/$node_tar"
curl -fsSL -o "$work/SHASUMS256.txt" "https://nodejs.org/dist/v$NODE_VERSION/SHASUMS256.txt"
(cd "$work" && grep " $node_tar\$" SHASUMS256.txt | sha256sum -c -)
tar -xJf "$work/$node_tar" -C /usr/local --strip-components=1 --no-same-owner
# Its postinstall puts the native binary in place; npm blocks unlisted ones.
npm install -g --allow-scripts=@anthropic-ai/claude-code "@anthropic-ai/claude-code@$CLAUDE_VERSION"

# Antigravity CLI. Root owns it, so it cannot replace itself.
fetch agy.tar.gz "https://storage.googleapis.com/antigravity-public/antigravity-cli/$AGY_VERSION/$agy_path" \
  sha512 "$agy_sha512"
install_binary agy.tar.gz antigravity agy

# Headless Orca, for `orca vm env doctor` inside the environment.
fetch orca.tar.gz \
  "https://github.com/stablyai/orca/releases/download/v$ORCA_VERSION/orca-server-linux-$orca_arch.tar.gz" \
  sha256 "$orca_sha"
mkdir -p /opt/orca-server
tar -xzf "$work/orca.tar.gz" -C /opt/orca-server --strip-components=1 --no-same-owner
ln -sf /opt/orca-server/bin/orca-ide /usr/local/bin/orca

# The cargo subcommands that AGENTS.md's verification levels use.
gh=https://github.com
fetch nextest.tar.gz \
  "$gh/nextest-rs/nextest/releases/download/cargo-nextest-$NEXTEST_VERSION/cargo-nextest-$NEXTEST_VERSION-$rust_arch-unknown-linux-gnu.tar.gz" \
  sha256 "$nextest_sha"
install_binary nextest.tar.gz cargo-nextest
fetch deny.tar.gz \
  "$gh/EmbarkStudios/cargo-deny/releases/download/$DENY_VERSION/cargo-deny-$DENY_VERSION-$rust_arch-unknown-linux-musl.tar.gz" \
  sha256 "$deny_sha"
install_binary deny.tar.gz cargo-deny
fetch audit.tar.gz \
  "$gh/rustsec/rustsec/releases/download/cargo-audit%2Fv$AUDIT_VERSION/cargo-audit-$rust_arch-unknown-linux-gnu-v$AUDIT_VERSION.tgz" \
  sha256 "$audit_sha"
install_binary audit.tar.gz cargo-audit
fetch semver.tar.gz \
  "$gh/obi1kenobi/cargo-semver-checks/releases/download/v$SEMVER_CHECKS_VERSION/cargo-semver-checks-$rust_arch-unknown-linux-gnu.tar.gz" \
  sha256 "$semver_sha"
install_binary semver.tar.gz cargo-semver-checks

id "$ENV_USER" >/dev/null 2>&1 || useradd --create-home --shell /bin/bash "$ENV_USER"
home=$(getent passwd "$ENV_USER" | cut -d: -f6)

# Git: fetch over HTTPS (public repo, no credential), push over SSH with the
# desktop's forwarded ssh-agent. Nothing secret is stored here.
install -m 0755 "$here/orca-git-ssh" /usr/local/bin/orca-git-ssh
git config --system core.sshCommand /usr/local/bin/orca-git-ssh
git config --system 'url.git@github.com:.pushInsteadOf' https://github.com/
# GitHub's published host keys (https://api.github.com/meta).
cat >/etc/ssh/ssh_known_hosts <<'KEYS'
github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl
github.com ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBEmKSENjQEezOmxkZMy7opKgwFB9nkt5YRrYMjNuG5N87uRgg6CLrbo5wAdT/y6v0mKV0U2w0WZ2YB/++Tpockg=
github.com ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABgQCj7ndNxQowgcQnjshcLrqPEiiphnt+VTTvDP6mHBL9j1aNUkY4Ue1gvwnGLVlOhGeYrnZaMgRK6+PKCUXaDbC7qtbW8gIkhL7aGCsOr/C56SJMy/BCZfxd1nWzAOxSDPgVsmerOBYfNqltV9/hWCqBywINIR+5dIg6JTJ72pcEpEjcYgXkE2YEFXV1JHnsKgbLWNlhScqb2UmyRkQyytRLtL+38TGxkxCflmO+5Z8CSSNY7GidjMIZ7Q4zMjA2n1nGrlTDkzwDCsw+wqFPGQA179cnfGWOWRVruj16z6XyvxvjJwbz0wQZ75XK5tKSb7FNyeIEs4TT4jk+S4dhPeAUC5y+bDYirYgM4GC7uEnztnZyaVWQ7B381AK4Qdrwt51ZqExKbQpTUNn+EjqoTwvqNj4kqx5QUCI0ThS/YkOxJCXmPUWZbhjpCg56i+2aB6CmK2JGhn57K5mj0MNdBXA4/WnwH6XoPWJzK5Nyu2zB3nAZp+S5hpQs+p1vN1/wsjk=
KEYS

printf 'PasswordAuthentication no\nPermitRootLogin no\n' >/etc/ssh/sshd_config.d/10-orca.conf

# Rust (the version rust-toolchain.toml pins, plus CI's wasm target), a clone of
# the repository and its crates.
su - "$ENV_USER" -c "
  set -euo pipefail
  curl -fsSL https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal --default-toolchain none
  export PATH='$home/.cargo/bin':\$PATH
  git clone $REPO_URL '$home/rust-motion'
  cd '$home/rust-motion'
  rustup toolchain install
  rustup default \"\$(sed -nE 's/^channel[[:space:]]*=[[:space:]]*\"([^\"]+)\".*/\\1/p' rust-toolchain.toml)\"
  rustup target add wasm32-unknown-unknown
  cargo fetch --locked
"

# /etc/environment is read for every SSH session, login shell or not. The pinned
# agent CLIs are root-owned, so they must not try to update themselves. With no
# keyring on this machine, Antigravity keeps its sign-in in a file.
cat >/etc/environment <<ENV
PATH="$home/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
DISABLE_AUTOUPDATER=1
AGY_CLI_DISABLE_AUTO_UPDATE=true
AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true
ENV
