# Hearts and quill: two artworks from a small path tracer

This is an experimental prototype renderer. It is **not part of the rust-motion engine** yet: it is
a standalone Cargo project outside the workspace, it is not published, and its code and options
may change or be removed.

| `hearts` | `quill` |
|---|---|
| ![Rows of glossy inflated hearts](../../../assets/3d-art/hearts.jpg) | ![Coils and ribbons of rolled paper](../../../assets/3d-art/quill.jpg) |

`hearts` inflates one SVG path into a balloon mesh and repeats it in a brick pattern. `quill`
builds a paper quilling picture from long scrolled ribbons and packed coils.

## Run

From this directory:

```sh
cargo run --release --locked -- hearts --spp 384 --noise 0.0055
cargo run --release --locked -- quill --spp 384 --noise 0.0055
```

Each command writes a 1080x1350 PNG to `out/<scene>.png`. The JPEG files above are those images
resized to 720x900 with Pillow's Lanczos filter (`Image.LANCZOS`) and saved as JPEG with
`quality=90`.

Without `--spp` and `--noise`, every pixel gets 64 samples, which gives a quicker and noisier
preview. Give it a name of its own, so that it does not replace a final render:

```sh
cargo run --release --locked -- hearts --out out/hearts-preview.png
cargo run --release --locked -- quill --out out/quill-preview.png
```

Other options: `--width`, `--height`, `--depth` (default 6), `--seed` (default 7), `--exposure` and
`--aperture` (both multipliers) and `--out FILE`.

## Hardware

CPU only; no GPU or Metal is needed. All cores are used (`RAYON_NUM_THREADS` limits them). Peak
memory was about 130 MiB for `hearts` and 175 MiB for `quill`.

## Time

Expect minutes rather than seconds for a final image. These are rough figures from an Apple M4 Pro
(14 cores) that was busy with other work, not a benchmark; time on an idle machine was not
measured.

| Scene | Wall time, two runs | Mean samples per pixel |
|---|---|---|
| `hearts` | 102 s and 13 minutes | 355.5 |
| `quill` | 88 s and 6 minutes | 323.6 |

## Samples per pixel

Sampling is adaptive. `--spp` is the upper bound (384 for the final images). A pixel stops earlier
once the estimated error of its perceptual brightness falls below `--noise` (0.0055), checked every
32 samples from the 96th. With `--noise 0`, the default, every pixel gets exactly `--spp` samples.

## Determinism

- The same binary with the same arguments gives the same pixels, whatever the thread count and
  scheduling. Checked: 1 and 14 threads give identical images (at 216x270), and repeated
  full-size renders give byte-identical PNG files.
- Sample values are computed with integers only, and transcendental functions come from the `libm`
  crate instead of the system math library.
- This has only been checked on Apple Silicon with macOS and Rust 1.100.0. Bit-exact output on
  other CPUs, operating systems or compiler versions is unverified.
- Changing the size, sample settings or seed changes the noise pattern, so compare images pixel by
  pixel only when those match.

## Credits

Code and constants from other projects:

- Tone mapping (`neutral` in `src/post.rs`): Khronos PBR Neutral from
  [KhronosGroup/ToneMapping](https://github.com/KhronosGroup/ToneMapping), copyright 2024 The
  Khronos Group, Inc., [Apache License 2.0](http://www.apache.org/licenses/LICENSE-2.0).
  Translated from GLSL.
- Integer hash parameters (`src/rng.rs`):
  [hash-prospector](https://github.com/skeeto/hash-prospector) by Chris Wellons, parameters found
  by TheIronBorn, public domain (Unlicense).

Methods from the literature, implemented here from their mathematics. No code is taken from these
works.

- Sampling: Sobol' (1967) for the sequence; Owen, *Randomly Permuted (t,m,s)-Nets and
  (t,s)-Sequences* (1995), for the nested uniform scramble; Burley,
  [Practical Hash-based Owen Scrambling](https://jcgt.org/published/0009/04/01/) (2020), for the
  shuffled and scrambled padding.
- Visible normals: Heitz,
  [Sampling the GGX Distribution of Visible Normals](https://jcgt.org/published/0007/04/01/)
  (2018), sampled through a spherical cap as in Dupuy and Benyoub, *Sampling Visible GGX Normals
  with Spherical Caps* (2023, CC BY 4.0).
- Balloon inflation: Baran and Lehtinen, *Notes on Inflating Curves* (2009).
- Shading: Schlick (1994), Walter et al. (2007), Veach (1997).
- Ray tracing: Kay and Kajiya (1986), Möller and Trumbore (1997), Wald (2007).

`cargo test --release --locked` checks the sequence, the scramble, the orthonormal basis and the
GGX sampling against their definitions.

The libraries `libm`, `png`, `rayon` and `svgtypes` are used under their own licenses. The heart
outline was drawn for this example.

## License

`MIT OR Apache-2.0`, like the repository ([LICENSE-MIT](../../../LICENSE-MIT),
[LICENSE](../../../LICENSE)). The Khronos tone mapper is under Apache-2.0 only.
