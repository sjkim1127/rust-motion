# Architecture decision records

Each record states a decision, why it was made and what follows from it. A record is not edited
after it is accepted; a later decision that changes it gets a new record that supersedes it.

| ADR | Decision | Status |
|---|---|---|
| [0001](0001-cpu-reference-renderer-is-the-test-oracle.md) | The CPU reference renderer is the test oracle | Accepted |
| [0002](0002-built-in-codecs-ffmpeg-optional.md) | Built-in codecs; FFmpeg is optional | Superseded by 0007 |
| [0003](0003-remotion-compatibility-by-delegation.md) | Remotion compatibility delegates to the official Remotion renderer | Accepted |
| [0004](0004-rmlc-built-in-lossless-codec.md) | RMLC built-in lossless codec and FFmpeg upstream target | Accepted; upstream target dropped by 0009 |
| [0005](0005-vex-native-vector-motion-ir.md) | VEX: a native typed vector graphics and motion IR (experimental P0) | Accepted |
| [0006](0006-typefaces-drawn-by-code.md) | The built-in typefaces are drawn by code | Accepted |
| [0007](0007-remove-ffmpeg-cli.md) | Remove the optional `ffmpeg-cli` backend | Accepted |
| [0008](0008-shader-output-is-outside-the-cpu-oracle.md) | Custom shader output is outside the CPU oracle | Accepted |
| [0009](0009-no-ffmpeg.md) | The repository has no FFmpeg code, patch or tooling | Accepted |
| [0010](0010-shader-sources-are-checked-on-every-backend.md) | Every backend checks shader sources | Accepted |
| [0011](0011-frames-are-premultiplied.md) | Rendered frames have premultiplied alpha | Accepted |
| [0012](0012-the-wgpu-backend-is-supported.md) | The `wgpu` GPU backend is supported | Accepted |
| [0013](0013-scene3d-reference-rasterizer.md) | Scene3D is defined by a shared draw list and a CPU reference rasterizer | Accepted |

New records are numbered in order and use the sections of the existing ones: Context, Decision,
Consequences.
