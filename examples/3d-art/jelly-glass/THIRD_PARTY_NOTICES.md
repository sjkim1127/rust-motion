# Third-party notices

This example reuses some formulas and short code fragments from published sources. Each one is
marked in the source where it appears. Everything else is licensed as stated in
[Cargo.toml](Cargo.toml).

## Khronos PBR Neutral tone mapper (Apache-2.0)

- Used in: `tone` in [src/post.rs](src/post.rs).
- Source: `PBR_Neutral/pbrNeutral.glsl` in <https://github.com/KhronosGroup/ToneMapping>.
- Copyright 2024 The Khronos Group, Inc.
- Licence: Apache License 2.0. A copy is in [LICENSE](../../../LICENSE) at the repository root and
  at <https://www.apache.org/licenses/LICENSE-2.0>.
- Changes made here: ported to Rust, and the black-level offset removed.

This function stays under Apache-2.0 whichever licence is chosen for the rest of the example.

## Inigo Quilez: distance functions, smooth minimum, normals and palette (MIT)

- Used in:
  - [src/common.wgsl](src/common.wgsl): `smin` (`smax` is derived from it).
  - [src/jelly.wgsl](src/jelly.wgsl): `capsule_sd`, the torus distance, `normal_of`, and the cosine
    palette `a + b*cos(2*pi*(c*t + d))` that colours the glitter flakes.
  - [src/glass.wgsl](src/glass.wgsl): `round_box`, the torus and capsule cases of `shape_sd`, and
    `normal_of`.
- Sources:
  - <https://iquilezles.org/articles/distfunctions/>
  - <https://iquilezles.org/articles/smin/>
  - <https://iquilezles.org/articles/normalsSDF/> (the author credits Paulo Falcao for the
    tetrahedron technique)
  - <https://iquilezles.org/articles/palettes/>
- Licence statement, from <https://iquilezles.org/articles/>: "all technical code snippets you'll
  find are under the MIT license".
- Copyright (c) Inigo Quilez

## PCG hash (MIT)

- Used in: `pcg_hash` in [src/common.wgsl](src/common.wgsl) and `hash` in
  [src/post.rs](src/post.rs).
- Source: `include/pcg_variants.h` of the PCG library, <https://github.com/imneme/pcg-c>: one step
  of the 32-bit LCG (`PCG_DEFAULT_MULTIPLIER_32`, `PCG_DEFAULT_INCREMENT_32`) followed by the
  output permutation `pcg_output_rxs_m_xs_32_32`, used as a hash of one integer.
- Licence: offered under Apache-2.0 OR MIT and used here under MIT.
- Copyright (c) 2014-2017 Melissa O'Neill and PCG Project contributors

## MIT License

The two MIT notices above are covered by this text:

```text
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Published formulas

These are implementations of published mathematics, cited for reference:

- The colour matching fit in `lobe`, `wavelength_rgb` and `spectral_normalization`: Chris Wyman,
  Peter-Pike Sloan and Peter Shirley, "Simple Analytic Approximations to the CIE XYZ Color
  Matching Functions", Journal of Computer Graphics Techniques 2(2), 2013,
  <https://jcgt.org/published/0002/02/01/>.
- The R4 low-discrepancy sequence in `main` of `common.wgsl`: Martin Roberts, "The Unreasonable
  Effectiveness of Quasirandom Sequences",
  <https://extremelearning.com.au/unreasonable-effectiveness-of-quasirandom-sequences/>
  ([archived copy](https://web.archive.org/web/20251229075135/https://extremelearning.com.au/unreasonable-effectiveness-of-quasirandom-sequences/)).
- The sRGB transfer function and XYZ-to-sRGB matrix (IEC 61966-2-1), Rec. 709 luminance weights,
  the Fresnel equations and Cauchy dispersion are standard formulas.
