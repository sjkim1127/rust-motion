#!/usr/bin/env bash
# Regenerate the README showcase video (assets/showcase.mp4) from examples/showcase.rhai, so the banner always matches the current renderer and
# project name.
#
# Usage: scripts/make-showcase.sh [path/to/rust-motion]
# assets/showcase.gif is not regenerated: Rust Motion does not write GIF yet.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${1:-${RUST_MOTION_BIN:-$ROOT/target/release/rust-motion}}"
OUT="$ROOT/assets"

if [ ! -x "$BIN" ]; then
  echo "rust-motion binary not found at $BIN" >&2
  echo "build it with: cargo build --release -p rust-motion-cli" >&2
  exit 1
fi

# 5 seconds, 1080p at 60 fps. The scene loops seamlessly (see examples/showcase.rhai).
"$BIN" render --script "$ROOT/examples/showcase.rhai" \
  --width 1920 --height 1080 --fps 60 --duration 300 \
  --codec h264 --output "$OUT/showcase.mp4" >/dev/null

ls -lh "$OUT/showcase.mp4"
