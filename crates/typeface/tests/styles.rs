//! Checks on the weights and widths of the generated fonts.

mod common;

use common::{assert_hash, assert_valid_checksum, glyph, name, shape};
use rust_motion_typeface::{
    complete_font, fallback_font, fallback_font_for, text_font, text_font_for, Style, StyleError,
};
use ttf_parser::{name_id, Face, OutlineBuilder};

fn style(weight: u16, width: u16) -> Style {
    Style::new(weight, width).expect("valid style")
}

fn face(bytes: &[u8]) -> Face<'_> {
    Face::parse(bytes, 0).expect("the font parses")
}

/// Characters of a font without control characters and marks that join the letter before them.
fn characters(face: &Face) -> Vec<char> {
    ('!'..='\u{FFFD}')
        .filter(|&c| face.glyph_index(c).is_some() && !('\u{300}'..='\u{36F}').contains(&c))
        .collect()
}

fn advance(face: &Face, character: char) -> i32 {
    i32::from(face.glyph_hor_advance(glyph(face, character)).unwrap())
}

/// Sum of the areas of the contours. Overlaps count twice, which does not matter for comparing
/// weights of the same letter.
#[derive(Default)]
struct Ink {
    at: (f32, f32),
    start: (f32, f32),
    area: f32,
}

impl OutlineBuilder for Ink {
    fn move_to(&mut self, x: f32, y: f32) {
        (self.at, self.start) = ((x, y), (x, y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.area += (self.at.1 * x - self.at.0 * y) / 2.0;
        self.at = (x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.line_to(x1, y1);
        self.line_to(x, y);
    }
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
        unreachable!("TrueType has no cubic curves");
    }
    fn close(&mut self) {
        self.line_to(self.start.0, self.start.1);
    }
}

fn ink(face: &Face, character: char) -> f32 {
    let mut ink = Ink::default();
    face.outline_glyph(glyph(face, character), &mut ink);
    ink.area
}

/// Text keeps its line breaks when its weight changes.
#[test]
fn the_weight_does_not_change_the_width_of_text() {
    let (regular, thin, black) = (
        text_font(Style::REGULAR),
        text_font(style(100, 100)),
        text_font(style(900, 100)),
    );
    let (regular, thin, black) = (face(&regular), face(&thin), face(&black));
    for character in characters(&regular) {
        let expected = advance(&regular, character);
        assert_eq!(advance(&thin, character), expected, "{character}");
        assert_eq!(advance(&black, character), expected, "{character}");
    }
}

#[test]
fn heavier_letters_have_more_ink() {
    let sample = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789$₩%&@?éőΔωЖщ";
    let hangul = "가힣뷁굵은한글뭉침꽃밭흙쁘띠왜세빠ㅋㅠ";
    let fonts: Vec<_> = [100, 250, 400, 550, 700, 900]
        .map(|weight| style(weight, 100))
        .map(|s| (text_font_for(s, sample), fallback_font_for(s, hangul)))
        .into();
    for pair in fonts.windows(2) {
        for character in sample.chars() {
            let (light, heavy) = (face(&pair[0].0), face(&pair[1].0));
            assert!(
                ink(&light, character) < ink(&heavy, character),
                "{character}"
            );
        }
        for character in hangul.chars() {
            let (light, heavy) = (face(&pair[0].1), face(&pair[1].1));
            assert!(
                ink(&light, character) < ink(&heavy, character),
                "{character}"
            );
        }
    }
}

/// Neighbouring letters must not run into each other in any style.
#[test]
fn letters_stay_near_their_advance_in_every_style() {
    for style in [
        style(100, 60),
        style(900, 60),
        style(900, 100),
        style(900, 140),
    ] {
        for bytes in [text_font(style), fallback_font(style)] {
            let face = face(&bytes);
            // These reach out of their box in the regular style, too.
            let letters = characters(&face)
                .into_iter()
                .filter(|&c| advance(&face, c) > 0 && !"_¯jJĴĵǰĲĳЈјſƒ⁄".contains(c));
            for character in letters {
                let Some(bounds) = face.glyph_bounding_box(glyph(&face, character)) else {
                    continue;
                };
                let (left, right) = (i32::from(bounds.x_min), i32::from(bounds.x_max));
                let advance = advance(&face, character);
                assert!(left >= -75, "{character} {style:?}: starts at {left}");
                assert!(
                    right <= advance + 75,
                    "{character} {style:?}: ends at {right} of {advance}"
                );
            }
        }
    }
}

#[test]
fn the_width_scales_every_character() {
    let (regular, narrow) = (text_font(Style::REGULAR), text_font(style(400, 70)));
    let (regular, narrow) = (face(&regular), face(&narrow));
    for character in characters(&regular) {
        let expected = f64::from(advance(&regular, character)) * 0.7;
        let actual = f64::from(advance(&narrow, character));
        assert!((actual - expected).abs() <= 0.51, "{character}");
    }
}

/// The renderer draws only the characters it needs, which must look like those of the whole font.
#[test]
fn fonts_for_one_text_have_the_same_glyphs() {
    let style = style(650, 90);
    let text = "Weight 굵기 ✓ \u{1112}\u{1161}\u{11AB}";
    let whole = (text_font(style), fallback_font(style));
    let part = (text_font_for(style, text), fallback_font_for(style, text));
    assert!(part.1.len() * 100 < whole.1.len());
    for (whole, part) in [(&whole.0, &part.0), (&whole.1, &part.1)] {
        let (whole, part) = (face(whole), face(part));
        for character in text.chars().chain(['한']) {
            assert_eq!(
                part.glyph_index(character).is_some(),
                whole.glyph_index(character).is_some(),
                "{character:?}"
            );
            if part.glyph_index(character).is_some() {
                assert_eq!(shape(&part, character), shape(&whole, character));
                assert_eq!(advance(&part, character), advance(&whole, character));
            }
        }
    }
    // A text without any character of the font still gives a font.
    assert!(face(&fallback_font_for(style, ""))
        .glyph_index(' ')
        .is_some());
}

#[test]
fn the_complete_font_has_every_character() {
    let bytes = complete_font(style(700, 100), "My Font");
    assert_valid_checksum(&bytes);
    let complete = face(&bytes);
    let (text, fallback) = (text_font(Style::REGULAR), fallback_font(Style::REGULAR));
    for part in [face(&text), face(&fallback)] {
        for character in characters(&part) {
            assert!(complete.glyph_index(character).is_some(), "{character}");
        }
    }
    assert!(complete.is_bold());
    assert_eq!(complete.weight().to_number(), 700);
}

#[test]
fn names_tell_styles_apart() {
    let names = |weight, width| {
        let bytes = complete_font(style(weight, width), "My Font");
        let face = face(&bytes);
        [
            name_id::FAMILY,
            name_id::SUBFAMILY,
            name_id::POST_SCRIPT_NAME,
        ]
        .map(|id| name(&face, id).unwrap())
    };
    assert_eq!(names(400, 100), ["My Font", "Regular", "MyFont-Regular"]);
    assert_eq!(names(700, 100), ["My Font", "Bold", "MyFont-Bold"]);
    assert_eq!(
        names(700, 90),
        ["My Font Width 90", "Bold", "MyFont-Width90Bold"]
    );
    assert_eq!(
        names(300, 100),
        ["My Font Light", "Regular", "MyFont-Light"]
    );
}

#[test]
fn styles_outside_the_range_are_errors() {
    assert_eq!(Style::new(99, 100), Err(StyleError::Weight(99)));
    assert_eq!(Style::new(901, 100), Err(StyleError::Weight(901)));
    assert_eq!(Style::new(400, 59), Err(StyleError::Width(59)));
    let error = Style::new(400, 141).unwrap_err();
    assert_eq!(
        error.to_string(),
        "font width must be between 60 and 140, not 141"
    );
}

#[test]
fn styles_are_the_same_on_every_platform() {
    let style = style(700, 90);
    assert_hash(&text_font(style), 0xF35A_19D4_D798_BFE3);
    assert_hash(&fallback_font(style), 0x0FA9_A123_95BC_27EF);
}
