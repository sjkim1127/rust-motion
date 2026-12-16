# rust-motion-affinity

An independent, bounded Rust reader for native Affinity documents: `.af` from Affinity 3 and
`.afdesign`, `.afphoto` and `.afpub` from Affinity 1 and 2 (container versions 8 to 12). It reads
the archive, the tagged object stream in `doc.dat` and the part of the document model listed below,
and returns a `Document` in pixels with every transform composed. It does not write Affinity files.
In Rust Motion, `rust-motion-rasterizer` turns that model into a scene
([`affinity_loader.rs`](../rasterizer/src/affinity_loader.rs)).

## What is read

`read(bytes, Limits)` returns the document's resolution and its spreads, each a tree of
`model::Node`s:

| Affinity | Read as |
|---|---|
| Pages, Publisher spreads | a `Spread` with its pages (one, or two facing pages) |
| Artboards (legacy `ABEn`, or current `.af` `phrp`/`aprp` properties, including converted curves), with name, solid background, any transform | `Kind::Artboard`, which clips its children (rotated, flipped or converted boards use their bounding rectangle) |
| Layers (`Scop`), groups (`Grup`), pass-through or isolated | `Kind::Layer` / `Kind::Group` (pass-through or Normal) |
| Curves (`PCrv`): cubic subpaths, closed flags, live corners (`CnrD`) | `Kind::Shape` (multi-subpath curves fill even-odd) |
| Rectangles with corner radii (relative or absolute, locked or per corner) and round or straight corners, ellipses, polygons (smooth too), stars, square stars, pies, triangles, trapezoids, clouds, hearts, cogs, rounded and elliptical callouts, arrows, double stars, tears, crescents, diamonds and circular segments | `Kind::Shape` |
| Compound shapes (`Comp`, add and subtract) | one even-odd `Kind::Shape` |
| A shape or curve with children clips them | children clipped by the outline, painted over its fills and under its strokes |
| Vector masks (`AdCh` curves and shapes) | `Node::mask` |
| Pixel masks (`MRst`, attached or as a layer in a group) | `Node::pixel_mask` |
| Solid fills: RGBA, HSLA, CMYK, grey, Lab (D50) | `paint::Color` (HSLA as RGB) |
| Linear, elliptical, radial and conical gradients with Affinity's midpoint bias | gradient paints |
| Strokes: weight, scale with object, dash pattern, alignment, caps, joins, miter limit, behind the fill | `paint::Stroke` |
| Fill layers (`FRst`) | filled rectangles |
| Artistic and frame text: characters, font family/weight/style, size, tracking, fixed leading, colour, paragraph alignment, first baseline | `Kind::Text` |
| Placed images (`ImgN`): the original JPEG/PNG embedded in the file | `Kind::Image` with the encoded file (`Pixels::Encoded`) |
| Pixel layers (`Rstr`): RGBA 8/16-bit and CMYK 8-bit tiles, cropped to their content | `Kind::Image` with 8-bit RGBA (`Pixels::Rgba8`) |
| Embedded documents and symbols (`EmbN`) | the picture Affinity cached of them |
| Opacity, visibility, lock, names, blend modes | `Node` fields |

Everything else is reported in `Document::warnings`, one line per kind, never dropped silently:
layer effects, adjustment layers and other unsupported layer kinds, brush and pressure strokes,
transparency gradients, fill opacity, bitmap and pattern fills, spot colours, master pages,
unrecognized parametric shapes (read as their bounding ellipses), corner types other than round or
straight, stars with rounded points, several fills or strokes on one object (only the active one is
read), compound shapes that intersect or exclude (read as add), outlined or scaled text, text fields
such as page numbers, text frames with columns or a curved outline, grey/Lab/32-bit pixel layers,
CMYK pixel layers (converted to RGB without the document's profile) and unknown blend modes (read
as Normal).

## Embedded preview

`preview(bytes)` reads only the thumbnail record the header's offset 24 points to (the same in
container versions 8 to 12); it never scans for PNG signatures. All integers are little-endian.

| Record offset | Size | Observed value |
|---|---:|---|
| 0 | 8 | `ffffffff` followed by `Thmb` |
| 8 | 4 | Record version 1 |
| 12 | 4 | PNG byte length + 13 |
| 16 | 4 | PNG start offset 29 |
| 20 | 4 | Zero |
| 24 | 4 | PNG byte length |
| 28 | 1 | PNG encoding 1 |
| 29 | declared length | Exactly one PNG |

The PNG is limited to 16 MiB and 4096 pixels a side. IHDR must come first and be unique, IDAT
chunks contiguous, an optional PLTE unique and before IDAT, every chunk CRC must match and IEND must
end the file; compressed metadata (`zTXt`, `iTXt`, `iCCP`), APNG chunks and unknown critical chunks
are rejected.

## Provenance and clean-room

Affinity has no published file-format specification, so this reader is built only from a public
description of the format and from public files, never from Affinity itself, in the same way that
`rust-motion-psd` fills the gaps in Adobe's specification from the MIT-licensed psd-tools and ag-psd
(see [its README](../psd/README.md)).

* **No Affinity software.** Affinity was never downloaded, installed, run, scripted, screenshotted or
  disassembled for this work, and nothing from an Affinity installation (program code, resources,
  presets, fonts, colour profiles) was read. No file was made with Affinity for it: every sample
  is a document its author published.
* **A public, permissively licensed description.** The container and object-stream layout was
  learned from [VMDevCpp/afread](https://github.com/VMDevCpp/afread) (MIT, at
  `04b672334a43e3e37ded6b5ffc57af231d589774`, written for container versions 7–11) and re-described
  in our own words before this Rust code was written; no code was translated. No GPL/AGPL code (such
  as Inkscape's Affinity extension) was read.
* **Every structure checked against public files.** afread doesn't say how its author learned the
  format, so nothing here rests on it alone: each structure the reader relies on is confirmed by
  the public documents. Every archive entry carries a CRC-32 that must match, and every field in
  the object stream names its own type, so a misread layout fails loudly instead of producing
  plausible wrong data.
* **Meaning fitted to Affinity's own pictures.** What shapes, paints, text and pixel data mean was
  worked out by comparing our render with the thumbnail every Affinity document embeds (Affinity's
  render of itself), on 176 public documents saved by Affinity 1.x, 2.x and 3.0/3.1 on Windows,
  macOS and iPad. Most are published under CC0, MIT, BSD, Apache-2.0 or CC BY (-SA); the others
  (no licence stated, or GPL or non-commercial terms) were only opened locally to compare
  pictures, never committed or redistributed.
* **Nothing of Affinity's is in this repository**: no program code, assets or documents.
* **Read-only.** Nothing is written in Affinity's format; export waits until someone can check
  written files in Affinity itself.

## Validation

* Unit tests on synthetic containers built by the `synth` feature (stored, zlib and zstd entries,
  checksums, budgets, cycles, hostile streams, every truncation) and property tests of random
  mutations (`src/tests.rs`).
* `tests/real_files.rs` parses every `.af`/`.afdesign`/`.afphoto`/`.afpub` file under the folder
  named by `AFFINITY_SAMPLES` (searched recursively) and maps it to the model. No Affinity
  documents are committed, so without the variable these tests do nothing.
* `crates/rasterizer/tests/affinity_tests.rs` tests the rasterizer's mapping of the model.
* `fuzz/` has `cargo-fuzz` targets for the whole reader and the preview (`preview`) and for the
  object stream (`stream`); the [Extended checks](../../.github/workflows/extended.yml) workflow
  runs every target:

  ```sh
  cd crates/affinity
  cargo +nightly fuzz run stream -- -max_total_time=600
  ```
* `benches/micro.rs` measures archive extraction, stream parsing, the model read and preview
  extraction on synthetic documents
  (`cargo bench -p rust-motion-affinity --features synth --bench micro`).

What has not been verified: files from Affinity builds or platforms outside the public set, files
written by other applications, rotated or skewed images against Affinity's render, mask polarity
against a render with and without the mask, and anything listed as a warning above. The `synth`
builders write only what this reader accepts; Affinity has never opened their output, so they are
test fixtures, not an exporter.

## Safety limits

Every size is checked before it is allocated: 256 MiB per archive entry, 1 GiB extracted per import
and 1 GiB of decoded pixels per import by default (`Limits`: extracted bytes and materialized pixels
are separate budgets, since a bitmap's declared size costs memory whatever its tiles hold), a 64 MiB
zstd window, 4096 saved revisions, array lengths no longer than the bytes left, 16 777 216 decoded
values per document stream (fields and array elements together, counted before anything is
allocated: a value takes about 40 bytes in memory however few it took in the file), 128 levels of
object nesting, 128 levels of layers, 500 000 layers, four million curve nodes per curve, 64
megapixels per pixel layer (cropped to its content first) and 1024 gradient stops. Every archive
entry's CRC-32 and size must match. Malformed input returns an `Error`; the crate has no panics
outside tests.

## Privacy

Affinity documents can hold the folder they were saved in, user names, original image paths and
XMP metadata. This reader never imports those fields.
