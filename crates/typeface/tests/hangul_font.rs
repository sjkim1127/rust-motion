//! Checks on the finished Hangul font, read back with an independent parser.

mod common;

use common::{assert_hash, assert_valid_checksum, glyph, name, shape};
use rust_motion_typeface::{fallback_font, Style};
use std::collections::HashMap;
use std::sync::OnceLock;
use ttf_parser::{name_id, Face};

fn bytes() -> &'static [u8] {
    static FONT: OnceLock<Vec<u8>> = OnceLock::new();
    FONT.get_or_init(|| fallback_font(Style::REGULAR))
}

fn face() -> Face<'static> {
    Face::parse(bytes(), 0).expect("the font parses")
}

#[test]
fn every_modern_syllable_has_its_own_shape() {
    let face = face();
    let mut seen = HashMap::new();
    for character in '가'..='힣' {
        let shape = shape(&face, character);
        assert!(!shape.is_empty(), "{character} is empty");
        if let Some(other) = seen.insert(shape, character) {
            panic!("{character} looks like {other}");
        }
    }
    assert_eq!(seen.len(), 11_172);
}

#[test]
fn glyphs_exist_exactly_for_covered_characters() {
    let face = face();
    for character in '\u{21}'..='\u{FFFD}' {
        let has_glyph = face.glyph_index(character).is_some();
        assert_eq!(
            has_glyph,
            rust_motion_typeface::covers(character),
            "{character:?}"
        );
    }
    let space = glyph(&face, ' ');
    assert!(face.glyph_hor_advance(space).unwrap() > 0);
    assert!(face.glyph_bounding_box(space).is_none());
}

/// Neighbouring glyphs must not touch, and lines must not need more room than the font says.
#[test]
fn glyphs_stay_inside_their_advance_and_the_line() {
    let face = face();
    for character in ('\u{21}'..='\u{FFFD}').filter(|&c| rust_motion_typeface::covers(c)) {
        let id = glyph(&face, character);
        let bounds = face.glyph_bounding_box(id).expect("outline");
        let advance = i32::from(face.glyph_hor_advance(id).unwrap());
        assert!(bounds.x_min >= 10, "{character} starts at {}", bounds.x_min);
        assert!(
            i32::from(bounds.x_max) <= advance - 10,
            "{character} ends at {}",
            bounds.x_max
        );
        assert!(
            bounds.y_min >= face.descender(),
            "{character}: {}",
            bounds.y_min
        );
        assert!(
            bounds.y_max <= face.ascender(),
            "{character}: {}",
            bounds.y_max
        );
    }
}

#[test]
fn metadata_describes_the_font() {
    let face = face();
    assert_eq!(face.units_per_em(), 1000);
    assert!(face.is_regular());
    assert_eq!(
        name(&face, name_id::FAMILY).as_deref(),
        Some("Rust Motion Hangul")
    );
}

#[test]
fn the_file_is_valid_and_the_same_on_every_platform() {
    assert_valid_checksum(bytes());
    assert_hash(bytes(), 0xB5EC_5FEA_B399_806C);
}
