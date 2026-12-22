//! Typefaces drawn by code instead of loaded from a file.
//!
//! [`text_font`] builds a TrueType font in memory with Latin, Greek and Cyrillic letters, digits
//! and punctuation. It is the default font of Rust Motion. [`fallback_font`] builds a second one
//! with every modern Hangul syllable, the Hangul letters and a few common symbols, for text that
//! needs them. Text therefore renders without a font file and looks the same on every machine.
//! A [`Style`] sets the weight and the width of both. [`complete_font`] puts them into one file.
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
mod style;
mod symbols;

use outline::Outline;
use pen::Pen;
use std::collections::BTreeSet;
pub use style::{Style, StyleError};

/// Units per em.
pub(crate) const UNITS_PER_EM: u16 = 1000;

pub(crate) struct Glyph {
    pub character: char,
    pub advance: u16,
    pub outline: Outline,
}

impl Glyph {
    /// From the normal width to the width of `style`.
    fn stretched(self, style: Style) -> Self {
        if style.width() == 100 {
            return self;
        }
        let factor = style.stretch();
        Self {
            advance: (f64::from(self.advance) * factor).round() as u16,
            outline: self.outline.map(|x, y| (x * factor, y)),
            ..self
        }
    }
}

/// Build the font for Latin, Greek and Cyrillic text.
///
/// The result is the same on every call and every platform. Its line height and the widths of its
/// characters at the normal width are those of Noto Sans Regular.
pub fn text_font(style: Style) -> Vec<u8> {
    let glyphs = text_glyphs(style, &|_| true);
    sfnt::write(&glyphs, &sfnt::TEXT, style, &latin::KERNING)
}

/// [`text_font`] with only the characters of `text`, which is much faster to build.
pub fn text_font_for(style: Style, text: &str) -> Vec<u8> {
    let wanted = characters(text);
    let glyphs = text_glyphs(style, &|character| wanted.contains(&character));
    sfnt::write(&glyphs, &sfnt::TEXT, style, &latin::KERNING)
}

/// Whether [`fallback_font`] has a glyph for `character`.
pub fn covers(character: char) -> bool {
    hangul::covers(character) || symbols::covers(character)
}

/// Build the font for Hangul and common symbols. The result is the same on every call and every
/// platform.
///
/// This draws more than 11,000 glyphs. Use [`fallback_font_for`] to draw a known text.
pub fn fallback_font(style: Style) -> Vec<u8> {
    let glyphs = fallback_glyphs(style, &|_| true);
    sfnt::write(&glyphs, &sfnt::HANGUL, style, &[])
}

/// [`fallback_font`] with only the characters of `text`, which is much faster to build.
///
/// It also has the syllables that conjoining letters in `text` make up.
pub fn fallback_font_for(style: Style, text: &str) -> Vec<u8> {
    let mut wanted = characters(text);
    wanted.extend(hangul::composed(text));
    let glyphs = fallback_glyphs(style, &|character| wanted.contains(&character));
    sfnt::write(&glyphs, &sfnt::HANGUL, style, &[])
}

/// Build one font with the characters of [`text_font`] and [`fallback_font`], to install or to
/// use in other programs.
pub fn complete_font(style: Style, family: &str) -> Vec<u8> {
    let mut glyphs = text_glyphs(style, &|_| true);
    let known: BTreeSet<char> = glyphs.iter().map(|glyph| glyph.character).collect();
    glyphs.extend(fallback_glyphs(style, &|c| !known.contains(&c)));
    glyphs.sort_by_key(|glyph| glyph.character);
    sfnt::write(
        &glyphs,
        &sfnt::Description::complete(family),
        style,
        &latin::KERNING,
    )
}

fn characters(text: &str) -> BTreeSet<char> {
    // Fonts need a space even when the text has none.
    text.chars().chain([' ']).collect()
}

fn text_glyphs(style: Style, wanted: &dyn Fn(char) -> bool) -> Vec<Glyph> {
    let mut glyphs: Vec<Glyph> = Vec::new();
    let mut add = |character: char, draw: &dyn Fn(&mut Pen) -> u16| {
        if !wanted(character) {
            return;
        }
        let mut pen = Pen::new(style);
        let advance = draw(&mut pen);
        glyphs.push(
            Glyph {
                character,
                advance,
                outline: pen.out,
            }
            .stretched(style),
        );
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

fn fallback_glyphs(style: Style, wanted: &dyn Fn(char) -> bool) -> Vec<Glyph> {
    let Pen { stem, bar, .. } = Pen::new(style);
    let mut glyphs: Vec<Glyph> = symbols::glyphs(stem, bar, wanted)
        .chain(hangul::glyphs(stem, bar, wanted))
        .map(|glyph| glyph.stretched(style))
        .collect();
    glyphs.sort_by_key(|glyph| glyph.character);
    glyphs
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_character_is_drawn_twice() {
        let glyphs = super::text_glyphs(super::Style::REGULAR, &|_| true);
        for pair in glyphs.windows(2) {
            assert!(
                pair[0].character < pair[1].character,
                "{:?}",
                pair[1].character
            );
        }
    }
}
