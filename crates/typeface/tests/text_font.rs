//! Checks on the finished Latin, Greek and Cyrillic font, read back with an independent parser.

mod common;

use common::{assert_hash, assert_valid_checksum, glyph, name, shape};
use rust_motion_typeface::{text_font, Style};
use std::collections::HashMap;
use std::sync::OnceLock;
use ttf_parser::{name_id, Face};

fn bytes() -> &'static [u8] {
    static FONT: OnceLock<Vec<u8>> = OnceLock::new();
    FONT.get_or_init(|| text_font(Style::REGULAR))
}

fn face() -> Face<'static> {
    Face::parse(bytes(), 0).expect("the font parses")
}

fn advance(face: &Face, character: char) -> u16 {
    face.glyph_hor_advance(glyph(face, character)).unwrap()
}

#[test]
fn common_european_text_has_glyphs() {
    let face = face();
    let ranges = [
        '!'..='~',
        '\u{A1}'..='\u{17F}',
        'Α'..='Ρ',
        'Σ'..='ώ',
        'Ѐ'..='џ',
        '\u{1EA0}'..='\u{1EF9}',
        '‐'..='―',
        '‘'..='„',
    ];
    for character in ranges.into_iter().flatten().filter(|&c| c != '\u{AD}') {
        assert!(!shape(&face, character).is_empty(), "{character} is empty");
    }
    for character in "€₩£¥₹₽…•™©®°±×÷≤≥≠≈−№".chars() {
        assert!(!shape(&face, character).is_empty(), "{character} is empty");
    }
    for space in [' ', '\u{A0}', '\u{2009}'] {
        assert!(advance(&face, space) > 0, "{space:?}");
        assert!(shape(&face, space).is_empty(), "{space:?}");
    }
}

#[test]
fn characters_of_one_script_can_be_told_apart() {
    let face = face();
    let scripts = [
        ('!'..='~').chain("‘’“”–—•·".chars()).collect::<Vec<_>>(),
        ('\u{C0}'..='\u{17F}')
            .filter(|c| !"ÐĐ".contains(*c))
            .collect(),
        ('Α'..='ώ').filter(|&c| c != '\u{3A2}').collect(),
        ('Ѐ'..='џ').collect(),
        ('\u{1EA0}'..='\u{1EF9}').collect(),
    ];
    for script in scripts {
        let mut seen = HashMap::new();
        for character in script {
            if let Some(other) = seen.insert(shape(&face, character), character) {
                panic!("{character} looks like {other}");
            }
        }
    }
}

/// Neighbouring letters must not run into each other, and lines must not need more room than the
/// font says. Letters with two marks on top may reach into the line above.
#[test]
fn letters_stay_near_their_advance_and_inside_the_line() {
    let face = face();
    let letters = ('!'..='~')
        .chain('\u{A1}'..='\u{17F}')
        .chain('Σ'..='ώ')
        .chain('Ѐ'..='џ')
        .filter(|&c| !"\u{AD}_¯jJĴĵĲĳЈј".contains(c));
    for character in letters {
        let bounds = face
            .glyph_bounding_box(glyph(&face, character))
            .expect("outline");
        let advance = i32::from(advance(&face, character));
        assert!(bounds.x_min >= -40, "{character}: {bounds:?}");
        assert!(
            i32::from(bounds.x_max) <= advance + 40,
            "{character}: {bounds:?} {advance}"
        );
        assert!(bounds.y_min >= face.descender(), "{character}: {bounds:?}");
        assert!(bounds.y_max <= face.ascender(), "{character}: {bounds:?}");
    }
}

/// Digits line up in columns and counters do not shake.
#[test]
fn digits_have_the_same_width() {
    let face = face();
    for digit in '0'..='9' {
        assert_eq!(advance(&face, digit), 572, "{digit}");
    }
}

#[test]
fn pairs_with_large_gaps_are_kerned() {
    let face = face();
    let kern = face.tables().kern.expect("kern table");
    let subtable = kern.subtables.into_iter().next().expect("subtable");
    let distance = |a, b| subtable.glyphs_kerning(glyph(&face, a), glyph(&face, b));
    assert!(distance('A', 'V').unwrap() < 0);
    assert!(distance('T', 'o').unwrap() < 0);
    assert_eq!(distance('H', 'n'), None);
}

#[test]
fn metadata_describes_the_font() {
    let face = face();
    assert_eq!(face.units_per_em(), 1000);
    assert!(face.is_regular());
    assert_eq!((face.ascender(), face.descender()), (1069, -293));
    assert_eq!(face.x_height(), Some(536));
    assert_eq!(
        name(&face, name_id::FAMILY).as_deref(),
        Some("Rust Motion Sans")
    );
}

#[test]
fn the_file_is_valid_and_the_same_on_every_platform() {
    assert_valid_checksum(bytes());
    assert_hash(bytes(), 0xAA8E_0946_846A_0E19);
}
