# ADR 0006: Hangul and common symbols come from a typeface drawn by code

- Status: Accepted
- Date: 2026-12-22

## Context

The only font in the binary is Noto Sans, which has no Hangul, arrows or check marks. Korean text
rendered as empty boxes unless the user supplied a font file, and the result depended on which font
that was. Encoding is not involved: the text is valid UTF-8, but no glyph exists for it.

Three ways to fix this were considered:

- **Bundle a Korean font.** Simple, but a full Hangul font adds megabytes to every binary, wheel
  and wasm module, and its shapes are fixed.
- **Bundle a subset, or download a font on first use.** A subset still draws boxes for the syllables
  it leaves out. A download breaks offline rendering and reproducibility.
- **Draw the glyphs in code.** Hangul syllables are built from 24 basic letters by rule, so all
  11,172 of them follow from a small amount of code. The strokes are parameters, so weight and width
  can change later, including per frame.

## Decision

- A new crate, `rust-motion-typeface`, draws the glyphs and returns them as a TrueType font in
  memory. It has no runtime dependencies. It covers the precomposed Hangul syllables, compatibility
  and conjoining jamo, and a few common symbols; `covers(char)` is the exact list.
- The rasterizer appends this font to the end of a font chain, and only for text that contains a
  character that no font in the chain has and the typeface covers. Fonts chosen by the user, and
  Noto Sans, always win. Text that renders without it keeps its exact font chain, so its metrics and
  pixels do not change.
- The font goes through the same shaping and outline code as a font file, on both backends.
- The outlines use only `+`, `-`, `*`, `/` and `sqrt`, which IEEE 754 rounds the same way everywhere.
  A test pins a hash of the whole font.
- Han, kana, Arabic and other scripts are out of scope. They still need a font file.

## Consequences

- Korean text renders with no font file and looks the same on every machine.
- The design is a plain geometric sans in one weight. It is a dependable default, not a replacement
  for a professionally drawn Korean font.
- Changing any outline changes rendered frames. The pinned hash makes such a change deliberate; it
  needs a changelog entry.
- Adjustable weight and width, a TTF export and per-frame animation can be added on the same outlines
  without a new font format.
