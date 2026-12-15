#!/usr/bin/env bash
# Render the Fission demo with Rust Motion (fast GPU + VideoToolbox path).
#
#   examples/fission-demo/render.sh [path/to/rust-motion] [output.mp4]
#
# Override the acceleration defaults for other machines:
#   RUST_MOTION_BACKEND=native RUST_MOTION_HW_ACCEL=disabled ./render.sh
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
BIN="${1:-${RUST_MOTION_BIN:-$ROOT/target/release/rust-motion}}"
OUT="${2:-$ROOT/fission_motion_1080p.mp4}"
BACKEND="${RUST_MOTION_BACKEND:-gpu}"
HW_ACCEL="${RUST_MOTION_HW_ACCEL:-videotoolbox}"

if [ ! -x "$BIN" ]; then
  echo "rust-motion binary not found at $BIN" >&2
  echo "pass its path as the first argument, or build it with: cargo build --release -p rust-motion-cli" >&2
  exit 1
fi

cd "$HERE"

# background.png is the baked static backdrop (gradient, grid, radial glows).
# Re-bake it if it is missing or older than its source script.
if [ ! -f background.png ] || [ bake_background.rhai -nt background.png ]; then
  "$BIN" render --script bake_background.rhai \
    --width 1920 --height 1080 --fps 60 --duration 1 \
    --frame-start 0 --frame-end 0 --codec png --output background.png
fi

exec "$BIN" render \
  --script fission_demo.rhai \
  --width 1920 --height 1080 --fps 60 --duration 2064 \
  --codec h264 --crf 18 --preset fast \
  --backend "$BACKEND" --hw-accel "$HW_ACCEL" \
  --output "$OUT"
