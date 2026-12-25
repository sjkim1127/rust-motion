# Toys: an experimental SDF path tracer

This is an experimental prototype renderer. It is **not part of the rust-motion engine** yet: it
is a standalone cargo project outside the repository workspace, it is not published, and CI does
not build or test it. It renders two fixed scenes, described in Rust, with a WGSL compute shader.

| Flower cluster | Toy creature |
|---|---|
| ![Flower cluster](../../../assets/3d-art/flower-cluster.jpg) | ![Toy creature](../../../assets/3d-art/toy-creature.jpg) |

## Requirements

- macOS with a Metal GPU. The Metal backend is hard-coded; there is no CPU fallback.
- A Rust toolchain. Tested with 1.100.0, the version the repository pins.

Tested only on an Apple M4 Pro (20-core GPU, 24 GB), macOS 27.2.1.

## Commands

Run from this directory:

```sh
cargo run --release --locked -- cluster --spp 512     # writes out/cluster.png
cargo run --release --locked -- creature --spp 512    # writes out/creature.png
```

A faster, denoised preview:

```sh
cargo run --release --locked -- cluster out/cluster-preview.png --spp 64 --denoise
```

The full form is `toys <cluster|creature> [out.png] [--spp N] [--size WxH] [--seed S] [--denoise]`.

| Argument | Default | Meaning |
|---|---|---|
| `out.png` | `out/<scene>.png` in this project | output file |
| `--spp` | 64 | samples per pixel |
| `--size` | 1080x1350 | frame size, up to about 2.8 million pixels (the default 128 MiB storage binding limit of wgpu) |
| `--seed` | 1 | sampling seed; changes the noise, not the layout |
| `--denoise` | off | edge-avoiding filter on the CPU |

The images above are the two 512 spp PNGs (1080x1350, no denoising), resized to 720x900 with
Pillow's Lanczos filter (`Image.LANCZOS`) and saved as JPEG with `quality=90`.

## Time

Total time printed by the program at 1080x1350:

| Scene | Samples per pixel | Measured total |
|---|---|---|
| `cluster` | 512 | 50 s and 59 s (two runs) |
| `creature` | 512 | 49 s and 56 s (two runs) |
| `cluster`, denoised preview | 64 | 12 s (one run) |

The machine was busy with other work, so these are not benchmark numbers. Time on an idle machine
was not measured.

## Determinism

- Sampling depends only on the pixel, the sample index and `--seed`. Scene layout uses fixed
  seeds, and the output dither depends only on the pixel position. Nothing depends on the clock.
- On the machine above, two runs of each 512 spp scene produced byte-identical PNGs.
- Identical output on another GPU, macOS version or toolchain is not guaranteed. The system's
  Metal compiler builds the shader at run time, floating-point results can differ between GPUs and
  compiler versions, and scene placement uses the platform's math library.

## Credits and licence

MIT OR Apache-2.0, like the repository ([LICENSE](../../../LICENSE),
[LICENSE-MIT](../../../LICENSE-MIT)), except the Khronos tone mapper (`neutral` in
`src/post.rs`, copyright 2024 The Khronos Group, Inc.), which is under Apache License 2.0 only.

- Some distance functions, the smooth union, the normal estimate and the colour palette: Inigo
  Quilez (MIT License).
- Tone mapper: Khronos PBR Neutral (Apache License 2.0).
- Hashes and random generator: hash-prospector (Unlicense) and SplitMix64 (public domain).
- Sampling and shading methods, implemented from their mathematics: Sobol', Owen, Burley, Heitz,
  Dupuy and Benyoub and others.

Full notices and the list of functions are in [THIRD_PARTY.md](THIRD_PARTY.md).

## Tests

```sh
cargo test --release --locked
```

The tests run the sampling functions of the shader on the GPU: the orthonormal basis, the sequence
and its net property, and the GGX sampling against a numerical integral.
