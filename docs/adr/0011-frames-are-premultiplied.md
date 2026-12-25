# ADR 0011: Rendered frames have premultiplied alpha

- Status: Accepted
- Date: 2026-12-25
- Pull requests: not yet opened

## Context

`RasterizerBackend::render_frame` returns an `RgbaImage`, a type whose other users take straight
alpha. The CPU and GPU backends returned premultiplied pixels, which was not written down. Video
sinks multiplied them by alpha a second time, PNG and WebP outputs stored them as straight alpha,
and several asset decoders put premultiplied pixels where straight ones were expected, so
translucent content came out darker in almost every output.

## Decision

- A rendered frame is premultiplied RGBA8, for every backend. A backend that receives straight
  alpha, as the browser backend does, premultiplies it before returning the frame.
- Image data that enters a scene, such as decoded images, SVG, Lottie frames and emoji sprites, is
  straight alpha. A source that produces premultiplied pixels converts them.
- Code that writes a frame to a format with straight alpha, such as PNG, WebP or `ImageData`,
  converts it with `demultiply_alpha`.
- Video has no alpha. A translucent frame is shown over black, which for premultiplied pixels
  means using the colour channels as they are.
- RMLC is a lossless store of frame bytes, so it holds frames as rendered, premultiplied.

## Consequences

- Translucent pixels in PNG, WebP, `ImageData` and video output are brighter than before, matching
  what the composition asks for.
- A new exporter or backend has to state which form of alpha it takes, and convert at its boundary.
