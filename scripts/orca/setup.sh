#!/usr/bin/env bash
# orca.yaml scripts.setup: fetch what a new workspace needs before it can build.
# It does not build: a debug build of the workspace takes many gigabytes, and
# Orca runs this in every new worktree.
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

# An app started from the macOS Dock may not have rustup's directory on PATH.
command -v cargo >/dev/null 2>&1 || PATH="$PATH:$HOME/.cargo/bin"
command -v cargo >/dev/null 2>&1 || {
  echo "setup: cargo is not on PATH; install Rust with rustup (https://rustup.rs)" >&2
  exit 1
}

cargo fetch --locked
