//! Typefaces drawn by code instead of loaded from a file.
//!
//! [`text_font`] builds a TrueType font in memory with Latin, Greek and Cyrillic letters, digits
//! and punctuation. It is the default font of Rust Motion. [`fallback_font`] builds a second one
//! with every modern Hangul syllable, the Hangul letters and a few common symbols, for text that
//! needs them. Text therefore renders without a font file and looks the same on every machine.
//!
//! Glyphs are built from strokes: `outline` turns strokes into contours and `pen` offers them to
//! the modules that draw letters. `accents` puts marks on letters, `hangul` composes letters into
//! syllables, `symbols` draws the symbols and `sfnt` writes the font tables. Coordinates use only
//! `+ - * /` and `sqrt`, which IEEE 754 rounds the same way on every platform, so the font bytes
//! are identical everywhere.

mod accents;
mod cyrillic;
mod greek;
mod hangul;
mod latin;
mod outline;
mod pen;
mod sfnt;
mod symbols;

use outline::Outline;
use pen::Pen;

/// Units per em.
pub(crate) const UNITS_PER_EM: u16 = 1000;
/// Thickness of a vertical stroke.
const STEM: f64 = 80.0;
/// Horizontal strokes are slightly thinner than vertical ones, so both look equally heavy.
const BAR: f64 = 70.0;

pub(crate) struct Glyph {
    pub character: char,
    pub advance: u16,
    pub outline: Outline,
}

/// Build the font for Latin, Greek and Cyrillic text.
///
/// The result is the same on every call and every platform. Its line height and the widths of its
/// characters are those of Noto Sans Regular.
pub fn text_font() -> Vec<u8> {
    sfnt::write(&text_glyphs(), &sfnt::TEXT, &latin::KERNING)
}

fn text_glyphs() -> Vec<Glyph> {
    let mut glyphs: Vec<Glyph> = Vec::new();
    let mut add = |character: char, draw: &dyn Fn(&mut Pen) -> u16| {
        let mut pen = Pen::new(STEM, BAR);
        let advance = draw(&mut pen);
        glyphs.push(Glyph {
            character,
            advance,
            outline: pen.out,
        });
    };
    for character in latin::CHARACTERS.chars() {
        add(character, &|pen| latin::draw(character, pen));
    }
    for (space, advance) in latin::SPACES {
        add(space, &|_| advance);
    }
    for character in greek::CHARACTERS.chars() {
        add(character, &|pen| greek::draw(character, pen));
    }
    for character in cyrillic::CHARACTERS.chars() {
        add(character, &|pen| cyrillic::draw(character, pen));
    }
    for (letter, draw) in accents::letters() {
        add(letter, &draw);
    }
    for (mark, draw) in accents::combining() {
        add(mark, &draw);
    }
    glyphs.sort_by_key(|glyph| glyph.character);
    glyphs
}

/// Whether [`fallback_font`] has a glyph for `character`.
pub fn covers(character: char) -> bool {
    hangul::covers(character) || symbols::covers(character)
}

/// Build the font for Hangul and common symbols. The result is the same on every call and every
/// platform.
///
/// This draws more than 11,000 glyphs, so call it once and keep the result.
pub fn fallback_font() -> Vec<u8> {
    let mut glyphs: Vec<Glyph> = symbols::glyphs(STEM, BAR)
        .chain(hangul::glyphs(STEM, BAR))
        .collect();
    glyphs.sort_by_key(|glyph| glyph.character);
    sfnt::write(&glyphs, &sfnt::HANGUL, &[])
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_character_is_drawn_twice() {
        let glyphs = super::text_glyphs();
        for pair in glyphs.windows(2) {
            assert!(
                pair[0].character < pair[1].character,
                "{:?}",
                pair[1].character
            );
        }
    }
}
