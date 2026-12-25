# Third-party code and formulas

This project is licensed under MIT OR Apache-2.0. The parts listed here come from, or follow,
published work. Parts with their own licence keep it.

## Inigo Quilez (MIT License)

Source: the articles at <https://iquilezles.org/articles/> (`distfunctions`, `distfunctions2d`,
`smin`, `normalsSDF`, `palettes`). The article index states that the technical code snippets are
under the MIT license.

| Here (`src/shader.wgsl`) | Published as |
|---|---|
| `smin` | quadratic polynomial smooth minimum, original form |
| `sd_ellipsoid` (also `Shape::distance` in `src/scene.rs`) | ellipsoid bound |
| `sd_round_box` (also `Shape::distance`) | `sdRoundBox` |
| `sd_round_cone` | `sdRoundCone` between two points |
| `prim_dist` cases 4 and 10 | `sdTorus`, `sdCappedTorus` |
| `sd_star2` | `sdStar5` (in an earlier revision of the 2D article; Shadertoy `3tSGDy`) |
| `sd_heart2` | `sdHeart` |
| `inflate` | `opExtrusion` with rounding; the dome term was added here |
| `obj_normal` | tetrahedron technique; the loop form is credited there to Klems, after an idea by tdhooper |
| pearl tint | cosine palette `a + b*cos(2*pi*(c*t + d))` |

> MIT License
>
> Copyright (c) Inigo Quilez
>
> Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
> associated documentation files (the "Software"), to deal in the Software without restriction,
> including without limitation the rights to use, copy, modify, merge, publish, distribute,
> sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is
> furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all copies or
> substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT
> NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
> NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
> DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
> OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## Khronos PBR Neutral tone mapper (Apache License 2.0)

`neutral` in `src/post.rs` is a Rust port of `PBR_Neutral/pbrNeutral.glsl` from
<https://github.com/KhronosGroup/ToneMapping>.

- Copyright 2024 The Khronos Group, Inc.
- Licence: Apache License 2.0. A copy is in [LICENSE](../../../LICENSE) at the repository root and
  at <https://www.apache.org/licenses/LICENSE-2.0>.
- Changes made here: translated from GLSL to Rust.

This function stays under Apache-2.0 whichever licence is chosen for the rest of the project.

## Public domain

- `hash_u32` in `src/shader.wgsl`: `lowbias32` from <https://github.com/skeeto/hash-prospector>
  (Unlicense).
- `Rng` in `src/math.rs`: SplitMix64 by Sebastiano Vigna, <https://prng.di.unimi.it/splitmix64.c>.

## Published methods

Credit for the methods and equations implemented here. The code is written for this project from
the mathematics; none of it is taken from code in these works.

| Here | Source |
|---|---|
| `sobol_second` | I. M. Sobol', "On the distribution of points in a cube and the approximate evaluation of integrals", 1967 |
| `owen_scramble` | A. B. Owen, "Randomly permuted (t,m,s)-nets and (t,s)-sequences", 1995 |
| `rnd2` | shuffled and scrambled padding of one two-dimensional sequence, as described by B. Burley, ["Practical Hash-based Owen Scrambling"](https://jcgt.org/published/0009/04/01/), JCGT 9(4), 2020 |
| `visible_normal` | the visible normal distribution of E. Heitz, ["Sampling the GGX Distribution of Visible Normals"](https://jcgt.org/published/0007/04/01/), JCGT 7(4), 2018; sampled through a spherical cap, as in J. Dupuy and A. Benyoub, "Sampling Visible GGX Normals with Spherical Caps", 2023 (CC BY 4.0) |
| `fresnel` | C. Schlick, 1994 |
| GGX distribution and Smith masking | B. Walter et al., 2007; E. Heitz, 2014 |
| power heuristic | E. Veach and L. Guibas, 1995 |
| output dither | J. Jimenez, interleaved gradient noise, "Next Generation Post Processing in Call of Duty: Advanced Warfare", SIGGRAPH 2014 |
| `denoise` | H. Dammertz et al., "Edge-Avoiding A-Trous Wavelet Transform for fast Global Illumination Filtering", 2010; C. Schied et al., "Spatiotemporal Variance-Guided Filtering", 2017 |
| sRGB transfer functions | IEC 61966-2-1 |
