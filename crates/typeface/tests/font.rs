//! Checks on the finished font, read back with an independent parser.

use std::collections::HashMap;
use std::sync::OnceLock;
use ttf_parser::{Face, GlyphId, OutlineBuilder};

fn bytes() -> &'static [u8] {
    static FONT: OnceLock<Vec<u8>> = OnceLock::new();
    FONT.get_or_init(rust_motion_typeface::fallback_font)
}

fn face() -> Face<'static> {
    Face::parse(bytes(), 0).expect("the font parses")
}

fn glyph(face: &Face, character: char) -> GlyphId {
    face.glyph_index(character)
        .unwrap_or_else(|| panic!("no glyph for {character:?}"))
}

/// Outline as text, to compare shapes.
#[derive(Default)]
struct Shape(String);

impl OutlineBuilder for Shape {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0 += &format!("M{x} {y}");
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0 += &format!("L{x} {y}");
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0 += &format!("Q{x1} {y1} {x} {y}");
    }
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
        unreachable!("TrueType has no cubic curves");
    }
    fn close(&mut self) {
        self.0.push('Z');
    }
}

fn shape(face: &Face, character: char) -> String {
    let mut shape = Shape::default();
    face.outline_glyph(glyph(face, character), &mut shape);
    shape.0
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
    let family = face
        .names()
        .into_iter()
        .find(|name| name.name_id == ttf_parser::name_id::FAMILY)
        .and_then(|name| name.to_string());
    assert_eq!(family.as_deref(), Some("Rust Motion Hangul"));
}

/// The whole file must sum to this constant, which also proves the table offsets and padding.
#[test]
fn the_file_checksum_is_valid() {
    assert_eq!(bytes().len() % 4, 0);
    let sum = bytes().chunks_exact(4).fold(0_u32, |sum, word| {
        sum.wrapping_add(u32::from_be_bytes(word.try_into().unwrap()))
    });
    assert_eq!(sum, 0xB1B0_AFBA);
}

/// Rendering is deterministic, so the font has to be the same on every platform. A deliberate
/// change to the design changes this value.
#[test]
fn the_font_is_the_same_on_every_platform() {
    let hash = bytes()
        .iter()
        .fold(0xCBF2_9CE4_8422_2325_u64, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3)
        });
    assert_eq!(
        hash, 0xB5EC_5FEA_B399_806C,
        "the generated font changed: {hash:#018X}"
    );
}
