# Test fonts

Small fonts for tests that need a font file. They are subsets of the typefaces drawn by
`rust-motion-typeface`, so they have the licence of this repository. The renderer never uses them.

- `latin.ttf`: the ASCII characters of Rust Motion Sans.
- `hangul-slanted.ttf`: `한글테스트→` of Rust Motion Hangul, slanted so that tests can tell it from
  the built-in font.
- `latin.woff` and `latin.woff2`: the characters of `Hello WOFF2 Test`, packaged as WOFF 1.0 and
  WOFF 2.0 with fontTools and brotli. The WOFF 2.0 file has transformed `glyf` and `loca` tables.
  Its glyphs do not have the `OVERLAP_SIMPLE` flag, because the WOFF 2.0 decoder cannot read files that use it.

They do not have to follow changes to the design of the typefaces.
