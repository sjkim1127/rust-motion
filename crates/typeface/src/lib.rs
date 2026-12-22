//! A typeface drawn by code instead of loaded from a file.
//!
//! [`fallback_font`] builds a TrueType font in memory with every modern Hangul syllable, the
//! Hangul letters and a few common symbols. The rasterizer uses it for characters that no loaded
//! font has, so Korean text renders without a font file and looks the same on every machine.
//!
//! Glyphs are built from strokes: [`outline`] turns strokes into contours, [`hangul`] composes
//! letters into syllables, [`symbols`] draws the symbols and [`sfnt`] writes the font tables.
//! Coordinates use only `+ - * /` and `sqrt`, which IEEE 754 rounds the same way on every
//! platform, so the font bytes are identical everywhere.

mod hangul;
mod outline;
mod sfnt;
mod symbols;

use outline::Outline;

/// Units per em.
pub(crate) const UNITS_PER_EM: u16 = 1000;
/// Thickness of a vertical stroke, chosen to sit next to Noto Sans Regular.
const STEM: f64 = 80.0;
/// Horizontal strokes are slightly thinner than vertical ones, so both look equally heavy.
const BAR: f64 = 70.0;

pub(crate) struct Glyph {
    pub character: char,
    pub advance: u16,
    pub outline: Outline,
}

/// Whether [`fallback_font`] has a glyph for `character`.
pub fn covers(character: char) -> bool {
    hangul::covers(character) || symbols::covers(character)
}

/// Build the font. The result is the same on every call and every platform.
///
/// This draws more than 11,000 glyphs, so call it once and keep the result.
pub fn fallback_font() -> Vec<u8> {
    let mut glyphs: Vec<Glyph> = symbols::glyphs(STEM, BAR)
        .chain(hangul::glyphs(STEM, BAR))
        .collect();
    glyphs.sort_by_key(|glyph| glyph.character);
    sfnt::write(&glyphs)
}
