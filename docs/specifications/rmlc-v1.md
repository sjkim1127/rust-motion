# RMLC v1: lossless RGBA8 video codec and container

Status: version 1, normative.
Reference implementation: [`crates/rmlc`](../../crates/rmlc) (`rust-motion-rmlc`).
Golden fixtures: [`crates/rmlc/tests/fixtures/golden_8x6.rmlc`](../../crates/rmlc/tests/fixtures/golden_8x6.rmlc)
and [`crates/rmlc/tests/fixtures/golden_33x17.rmlc`](../../crates/rmlc/tests/fixtures/golden_33x17.rmlc)
(odd dimensions and non-integer fps).

RMLC stores a sequence of RGBA8 frames losslessly: every byte of every input frame, including
alpha, is reproduced exactly. Version 1 is intra/delta coded with a reversible YCoCg-R colour
transform, median edge prediction (MED), and row-selected Rice coding. It has no motion
compensation, no audio, and no dependency on external libraries.

The key words MUST, MUST NOT, SHOULD and MAY are used as in RFC 2119.

## 1. Byte and bit conventions

- Multi-byte integers in the container are unsigned little-endian.
- Pixel bytes are tightly packed `R, G, B, A`, row-major from the top-left pixel. There is no
  row padding or stride.
- Frame payload bits are read most-significant-bit first: bit 0 of a byte is `0x80`, bit 7 is
  `0x01`. Multi-bit fields are assembled in the order read, with the first bit as the most
  significant.
- `floor(x / 2)` denotes division rounding toward negative infinity. In C, write it as
  `(x - (x < 0 ? 1 : 0)) / 2` instead of relying on implementation-defined right shift of a
  negative signed value. In Rust, arithmetic right shift `>> 1` is equivalent.

## 2. Container `.rmlc`

A file is a 32-byte global header followed by exactly `frame_count` frame records. No bytes may
precede the header and no bytes may follow the last frame record.

### 2.1 Global header (32 bytes)

| Offset | Size | Type | Field | Value |
|---:|---:|---|---|---|
| 0 | 4 | bytes | `magic` | ASCII `RMLC` (`52 4D 4C 43`) |
| 4 | 2 | u16 | `version` | `1` |
| 6 | 2 | u16 | `flags` | `0` |
| 8 | 4 | u32 | `width` | frame width in pixels, `>= 1` |
| 12 | 4 | u32 | `height` | frame height in pixels, `>= 1` |
| 16 | 4 | u32 | `fps_num` | frame-rate numerator, `>= 1` |
| 20 | 4 | u32 | `fps_den` | frame-rate denominator, `>= 1` |
| 24 | 1 | u8 | `pixel_format` | `0` = RGBA8 |
| 25 | 3 | bytes | `reserved` | `00 00 00` |
| 28 | 4 | u32 | `frame_count` | number of frame records, `1..=1000000` |

A v1 decoder MUST reject any other magic, a version it does not support (reporting unsupported
version), non-zero `flags` or `reserved`, a `pixel_format` other than 0, zero `fps_num`/`fps_den`,
`frame_count` outside `1..=1000000`, a truncated header, or zero/oversized dimensions.

The reference implementation additionally limits each dimension to `8192` and `width * height`
to `33,554,432` pixels (8K UHD). Implementations MAY choose smaller limits to bound memory, but
MUST reject rather than allocate unbounded memory.

### 2.2 Frame record

Each frame record is a 12-byte record header followed by `payload_len` payload bytes:

| Offset | Size | Type | Field | Value |
|---:|---:|---|---|---|
| 0 | 1 | u8 | `frame_type` | `0` = intra, `1` = delta |
| 1 | 3 | bytes | `reserved` | `00 00 00` |
| 4 | 4 | u32 | `payload_len` | size of the payload in bytes, `>= 1` |
| 8 | 4 | u32 | `crc32` | CRC-32 of the decoded RGBA8 frame bytes |
| 12 | `payload_len` | bytes | `payload` | coded bitstream of Section 3 |

`payload_len` MUST be at most the v1 bound:

```
max_payload_len = ceil(4 * height * (4 + 12 * width) / 8) bytes
```

The bound follows from four planes, one 4-bit Rice selector per plane row, and at most 12 bits
per sample (`k = 10` gives quotient <= 1 for mapped residuals <= 2040).

The CRC is the standard IEEE 802.3 reflected CRC-32: polynomial `0xEDB88320`, initial value
`0xFFFFFFFF`, final XOR `0xFFFFFFFF`, computed over the uncompressed RGBA8 frame bytes (the
check value for `"123456789"` is `0xCBF43926`).

Frame 0 MUST be intra (`frame_type = 0`). A delta frame (`frame_type = 1`) MUST be preceded by a
decoded frame; its prediction uses that immediately preceding decoded frame. Decoding order is
display order. Frame `i` has presentation time `i * fps_den / fps_num` seconds. A decoder MUST
reject an unknown `frame_type`, non-zero frame-header `reserved` bytes, `payload_len` of zero or
above the bound, a truncated record, a CRC mismatch on the decoded RGBA8 bytes, and any trailing
data after the last declared frame. A malformed frame MUST NOT leave the previous-frame reference
state half-updated; the reference implementation keeps the previous frame only on success.

### 2.3 FFmpeg mapping (non-normative)

A libavformat/libavcodec integration patch is maintained in
[`contrib/ffmpeg/`](../../contrib/ffmpeg/README.md); it is not upstreamed yet. Its mapping uses
one `AVPacket` per frame record containing the complete record (the 12-byte frame header followed
by the payload), so the decoder can validate the record header and CRC-32. `AV_PKT_FLAG_KEY` is
set exactly when `frame_type == 0` (intra). The demuxer exposes the 32-byte global header as
codec extradata, width/height and `AV_PIX_FMT_RGBA` on the stream, and timestamps in the stream
time base `fps_den/fps_num` (one tick per frame). These mappings do not assign upstream codec or
demuxer identifiers; those are chosen by FFmpeg if a demuxer/decoder is accepted.

## 3. Frame payload bitstream

The payload is a single bitstream covering four planes in order: plane 0 = `Y`, plane 1 = `Co`,
plane 2 = `Cg`, plane 3 = `A`. Within each plane, rows are processed for `y = 0 .. height - 1`;
within a row, samples are processed for `x = 0 .. width - 1`.

### 3.1 Colour transform

For each pixel, forward transform from 8-bit `R, G, B, A`:

```
Co = R - B
t  = B + floor(Co / 2)
Cg = G - t
Y  = t + floor(Cg / 2)
A  = alpha
```

Inverse transform:

```
t = Y - floor(Cg / 2)
G = Cg + t
B = t - floor(Co / 2)
R = Co + B
```

All plane samples are signed integers. Valid plane ranges are `Y: 0..=255`, `Co: -255..=255`,
`Cg: -255..=255`, `A: 0..=255`. After the inverse transform, `R`, `G`, `B` MUST also be in
`0..=255`; a decoder MUST reject a sample or inverse result outside these ranges instead of
wrapping or clamping. The transform is exactly reversible, so decoding returns the original bytes.

### 3.2 Prediction

The median edge predictor MED takes left `a`, up `b` and upper-left `c`:

```
if c >= max(a, b):  prediction = min(a, b)
else if c <= min(a, b): prediction = max(a, b)
else: prediction = a + b - c
```

For an **intra** frame, each sample at `(x, y)` predicts from the current frame's already
reconstructed plane samples:

```
left       = (x > 0) ? plane[y][x - 1] : 0
up         = (y > 0) ? plane[y - 1][x] : 0
upper_left = (x > 0 && y > 0) ? plane[y - 1][x - 1] : 0
prediction = MED(left, up, upper_left)
```

Missing neighbours are 0. Because decoding proceeds in raster order, `left`, `up` and
`upper_left` are available when each sample is decoded.

For a **delta** frame, each sample predicts from the same pixel and plane of the immediately
preceding decoded frame:

```
prediction = previous_plane[y][x]
```

A delta frame has no spatial prediction inside the current frame.

### 3.3 Residual mapping

The signed residual is `r = sample - prediction`. It is mapped to an unsigned value:

```
u = (r >= 0) ? 2 * r : -2 * r - 1
```

Equivalently `u = (r << 1) ^ (r >> 31)` in 32-bit two's-complement arithmetic. For valid plane
samples and predictions the residual is in `-1020..=1020` and `u` is in `0..=2040`. The inverse is:

```
r = (u even) ? (u / 2) : -((u + 1) / 2)
```

A decoder MUST reject `u > 2040` and MUST reject a reconstructed sample outside the plane range
of Section 3.1.

### 3.4 Row Rice coding

Each plane row starts with a 4-bit unsigned Rice parameter `k` (0..=10; values 11..=15 are
invalid). Then each sample's mapped residual `u`, in increasing `x` order, is coded as:

```
quotient  = u >> k
remainder = u & ((1 << k) - 1)
write quotient zero bits
write one 1 bit
if k > 0: write remainder as k bits, most significant bit first
```

A decoder reads zero bits until the terminating 1 bit, then reads `k` remainder bits. Valid
streams never produce a quotient above 2040; a decoder MUST bound the unary loop and reject a
resulting `u > 2040`.

An encoder MUST choose the `k` in `0..=10` that minimizes the row's total coded bits
`sum_x ((u >> k) + 1 + k)`, and MUST choose the smallest such `k` on a tie. A decoder accepts any
valid `k` in `0..=10`.

### 3.5 Payload termination

After the last sample of the last plane (`A`, row `height - 1`, `x = width - 1`), the encoder pads
the final byte with zero bits. A payload MUST NOT contain extra whole bytes after the coded
samples and all padding bits MUST be zero. A decoder MUST reject trailing bytes or non-zero
padding.

## 4. Encoder frame-type selection

The first frame MUST be intra. For every later frame, an encoder MUST encode the intra and delta
candidates and select delta only when its payload length is strictly smaller than the intra
payload length; otherwise it selects intra (ties select intra). This rule, together with the
per-row `k` rule, makes the reference encoder's output byte-for-byte deterministic; the golden
fixture is checked for exact equality.

## 5. Conformance

An implementation is conformant if it:

- writes containers and payloads that satisfy Sections 2 and 3 and accepts every conformant
  stream;
- rejects every invalid stream listed in Sections 2 and 3 with an error, without panicking,
  overflowing, reading out of bounds, or allocating outside its configured dimension/frame
  limits;
- reproduces decoded RGBA8 bytes exactly (verified against the golden fixture and randomized
  round-trips in the reference tests).

The reference implementation's differential tests are `cargo test -p rust-motion-rmlc`, its
property test is in `tests/roundtrip.rs`, its golden bytes are in `tests/fixtures/golden_8x6.rmlc`
(regenerate only with `RUST_MOTION_BLESS=1 cargo test -p rust-motion-rmlc --test golden`), and its
fuzz target is `crates/rmlc/fuzz` (`cargo +nightly fuzz run frame`).
