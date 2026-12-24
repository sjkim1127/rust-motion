# Quickstart Guide

Get up and running with Rust Motion in under 5 minutes.

---

## 1. System Requirements

- **Rust**: Not required for the prebuilt binary. Building from source needs Rust 1.92 or newer.
- **FFmpeg & FFprobe**: Not required and not used. H.264 MP4 output, RMLC lossless (`.rmlc`) output, and H.264/HEVC MP4 input are built in. The optional `ffmpeg-cli` backend has been removed; see [Codec and container support](media-support.md) and [ADR 0007](../adr/0007-remove-ffmpeg-cli.md).
- **Node.js**: (Optional) 18+ only if using the experimental `--backend browser`.

---

## 2. Installation

### Option A: Prebuilt binary (recommended)

```bash
# macOS and Linux x86-64; installs to ~/.local/bin
curl -fsSL https://raw.githubusercontent.com/rust-motion/rust-motion/main/scripts/install.sh | bash

# Or with Homebrew
brew install rust-motion/tap/rust-motion
```

On Windows, download `rust-motion-cli-windows-x86_64.zip` from the [latest release](https://github.com/rust-motion/rust-motion/releases/latest).

Verify your installation:
```bash
rust-motion --version
```

### Option B: Build from crates.io

This compiles the CLI and takes several minutes:

```bash
cargo install --locked rust-motion-cli
```

### Option C: Python Package

```bash
pip install rust-motion
```

---

## 3. Verify Environment with `doctor`

Rust Motion includes an environment doctor to inspect dependencies and hardware encoding capabilities:

```bash
rust-motion doctor
```

For AI agents and automated scripts, pass `--json`:
```bash
rust-motion doctor --json
```

Example output:
```json
{
  "ok": true,
  "ffmpeg_cli": false,
  "ffmpeg": { "available": false, "path": null, "version": null },
  "ffprobe": { "available": false, "path": null, "version": null },
  "node": { "available": false, "path": null, "version": null },
  "temp_dir": {
    "path": "/tmp",
    "writable": true
  },
  "hw_accel": "none (cpu rasterizer and encoder)",
  "native_encoders": ["h264 (pure-rust)", "mp4 (streaming)", "png", "jpeg", "webp", "aac (pure-rust)"],
  "supported_codecs": ["h264", "png", "jpeg", "webp"]
}
```

---

## 4. Render Your First Video

Render the built-in `HelloWorld` composition to MP4:

```bash
rust-motion render --composition HelloWorld -o output.mp4
```

Render a high-resolution still frame to PNG:

```bash
rust-motion render --composition HelloWorld --codec png -o frame.png
```

Inspect supported backends and capabilities:

```bash
rust-motion inspect --backends
rust-motion inspect --codecs
```

---

## 5. Next Steps

- [Write your first custom composition](hello-world.md)
- [CLI Reference & Agent Interface](cli.md)
- [Python Integration Guide](python.md)
- [Backend Capability Matrix](../architecture/backends.md)
- [Project Schema Specification](../specifications/project-format.md)
