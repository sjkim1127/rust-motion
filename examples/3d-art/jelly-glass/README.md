# jelly-glass

An experimental prototype renderer. **It is not part of the rust-motion engine yet.** It is a
standalone cargo project outside the repository workspace, with two hard-coded scenes. A compute
shader traces signed distance fields on the GPU, and the CPU adds bloom, star glints, tone mapping
and dither.

| `jelly` | `glass` |
|---|---|
| ![An iridescent jelly dome with a cherry on a black mirror floor](../../../assets/3d-art/jelly.jpg) | ![Floating clear glass shapes with spectral dispersion](../../../assets/3d-art/glass.jpg) |

The pictures above are the 1080x1350 PNG files from the two full-quality commands below, resized to
720x900 with Pillow's Lanczos filter (`Image.LANCZOS`) and saved as JPEG with `quality=90` and
`optimize=True`.

## Run

From this directory:

```sh
# Full quality, 1080x1350 at 1024 samples per pixel
cargo run --release --locked -- --scene jelly --spp 1024 --batch 8   # out/jelly.png
cargo run --release --locked -- --scene glass --spp 1024 --batch 8   # out/glass.png

# Quick preview, 540x675 at 64 samples per pixel
cargo run --release --locked -- --scene jelly --width 540 --height 675 --out out/jelly_preview.png
```

| Option | Default | Meaning |
|---|---|---|
| `--scene` | `jelly` | `jelly` or `glass` |
| `--width`, `--height` | `1080`, `1350` | image size in pixels |
| `--spp` | `64` | samples per pixel |
| `--batch` | `4` | samples per pixel in one GPU pass |
| `--band` | `135` | image rows in one GPU pass |
| `--seed` | `7` | random seed |
| `--out` | `out/<scene>.png` in this project | output PNG; a relative path is relative to the current directory |

## Requirements

- A GPU that wgpu can use for compute. It has been run only on an Apple M4 Pro with Metal.
- Rust 1.100.0, which the repository's `rust-toolchain.toml` selects.

## Measured time

Apple M4 Pro (20-core GPU), 24 GB, 1080x1350, 1024 samples per pixel, `--batch 8`. The machine was
heavily loaded by other work (load average above 50 on 14 cores), so treat these as rough figures,
not as a benchmark.

| Scene | GPU render | Total |
|---|---|---|
| `jelly` | 72 s | 80 s |
| `glass` | 36 s | 44 s |

Totals of other full-quality runs on the same machine ranged from 37 s to 104 s. The preview took
2 to 4 s.

## Determinism

- The same GPU and the same arguments gave byte-identical PNG files across repeated runs.
- `--batch` changes the order of floating-point additions. Between `--batch 4` and `--batch 8`,
  32 pixels of `jelly` and 17 of `glass` differ, each by 1 of 255 in a channel. Use `--batch 8`, as
  above, to get the exact pixels behind the pictures.
- `--band` did not change the output (135 against 450 rows, at 256 samples per pixel).
- `--seed` and `--spp` change the noise.
- Other GPUs, drivers and operating system versions have not been tested. Do not expect identical
  pixels there.

## Credits

Some distance functions (capsule, torus and rounded box), the smooth minimum, the surface normal
estimate and the cosine palette follow Inigo Quilez (MIT). The tone curve is adapted from the
Khronos PBR Neutral tone mapper (Apache-2.0). The random hash is from M. E. O'Neill's PCG library
(MIT), the colour matching fit is by Wyman, Sloan and Shirley, and the sample sequence is by Martin
Roberts. Sources and licence notices are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

This project is licensed `MIT OR Apache-2.0` (see [LICENSE-MIT](../../../LICENSE-MIT) and
[LICENSE](../../../LICENSE)), except the adapted Khronos function, which stays under Apache-2.0.
