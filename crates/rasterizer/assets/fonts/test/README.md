# Test font fixtures

Small test-only fonts used by `crates/rasterizer` tests. They are deterministic checked-in fixtures,
not runtime fallbacks.

- `NotoSansKR-test.ttf` — static weight-400 subset of Noto Sans KR (variable font from
  <https://github.com/google/fonts/tree/main/ofl/notosanskr>, SIL Open Font License 1.1)
  containing the glyphs `한글테스트→★` for Latin + CJK/symbol fallback tests.
- `NotoSans-woff-test.woff` / `NotoSans-woff2-test.woff2` — subset of the bundled
  `assets/fonts/NotoSans-Regular.ttf` containing `Hello WOFF2 Test`, packaged as WOFF 1.0 and
  WOFF 2.0 with fontTools 4.61.1 and brotli.

Regenerate with `fontTools` (`pyftsubset` / `fontTools.ttLib`) if the fixtures ever need to change;
keep the files small and document any license change here.
