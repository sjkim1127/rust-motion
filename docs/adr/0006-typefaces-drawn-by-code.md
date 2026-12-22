# ADR 0006: The built-in typefaces are drawn by code

- Status: Accepted
- Date: 2026-12-22

## Context

The default font was Noto Sans Regular, a 569 KB file compiled into every binary, wheel and wasm
module. It has no Hangul, arrows or check marks, so Korean text rendered as empty boxes unless the
user supplied a font file, and the result depended on which font that was. Encoding is not involved:
the text is valid UTF-8, but no glyph exists for it.

These ways to fix this were considered:

- **Bundle a Korean font as well.** Simple, but a full Hangul font adds megabytes everywhere, and
  its shapes are fixed.
- **Bundle a subset, or download a font on first use.** A subset still draws boxes for the
  characters it leaves out. A download breaks offline rendering and reproducibility.
- **Draw the glyphs in code.** Hangul syllables are built from 24 basic letters by rule, so all
  11,172 of them follow from a small amount of code, and European letters are a few hundred short
  drawings. The strokes are parameters, so weight and width can change later, including per frame.

## Decision

- A new crate, `rust-motion-typeface`, draws the glyphs and returns them as TrueType fonts in
  memory. It has no runtime dependencies. The repository contains no font file that the renderer
  uses.
- **Rust Motion Sans** (`text_font`) is the default font: Latin with accents, Greek, Cyrillic,
  digits, punctuation and currency signs. Its line height, and the widths of nearly all characters,
  are those of Noto Sans, so layouts made with earlier releases keep their line breaks.
- **Rust Motion Hangul** (`fallback_font`) has the Hangul syllables and letters and a few common
  symbols; `covers(char)` is the exact list. The rasterizer builds it and appends it to the end of a
  font chain only for text with a character that no font in the chain has. Other text does not pay
  for it, in time or in changed metrics.
- Fonts chosen by the user always win.
- A `Style` sets the weight (100 to 900) and the width (60 to 140 percent) of both fonts. The weight
  never changes the width of a character. Measuring and line breaking therefore do not depend on
  it, and an animated weight does not make text move. Heavy letters pay for this with tighter
  counters than in a typeface whose bold is wider, and crowded letters and syllables take less of
  the extra weight.
- Text heavier or lighter than regular uses these outlines for the built-in fonts. Synthetic bold
  remains for font files. A font source such as `<bundled:RustMotionSans?weight=700&width=90>`
  selects a style wherever a font path is accepted.
- The renderer builds the Hangul font with only the characters of the text, which takes well under
  a millisecond instead of tens of milliseconds for all syllables.
- Both fonts go through the same shaping and outline code as a font file, on both backends.
- The outlines use only `+`, `-`, `*`, `/` and `sqrt`, which IEEE 754 rounds the same way everywhere.
  Tests pin a hash of each font.
- Other scripts are out of scope and still need a font file. This includes Han, kana, Arabic, and
  characters that Noto Sans had but these fonts do not: phonetic symbols, polytonic Greek and the
  rarer Latin and Cyrillic letters.

## Consequences

- Korean and European text renders with no font file and looks the same on every machine, and there
  is no third-party font licence to track.
- Every frame with text in the default font looks different from earlier releases. A project that
  needs the old look can pass Noto Sans as a font file.
- The design is a plain geometric sans. It is a dependable default, not a replacement
  for a professionally drawn font.
- Changing any outline changes rendered frames. The pinned hashes make such a change deliberate; it
  needs a changelog entry.
- `rust-motion font build` writes both fonts to one TrueType file for use in other programs.
