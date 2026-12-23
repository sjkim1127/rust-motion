//! Helpers for reading the generated fonts back with an independent parser.

use ttf_parser::{Face, GlyphId, OutlineBuilder};

pub fn glyph(face: &Face, character: char) -> GlyphId {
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

pub fn shape(face: &Face, character: char) -> String {
    let mut shape = Shape::default();
    face.outline_glyph(glyph(face, character), &mut shape);
    shape.0
}

/// One of the names of a font; see [`ttf_parser::name_id`].
pub fn name(face: &Face, id: u16) -> Option<String> {
    face.names()
        .into_iter()
        .find(|name| name.name_id == id)
        .and_then(|name| name.to_string())
}

/// The whole file must sum to a constant, which also proves the table offsets and padding.
pub fn assert_valid_checksum(bytes: &[u8]) {
    let (words, rest) = bytes.as_chunks::<4>();
    assert!(rest.is_empty());
    let sum = words.iter().fold(0_u32, |sum, &word| {
        sum.wrapping_add(u32::from_be_bytes(word))
    });
    assert_eq!(sum, 0xB1B0_AFBA);
}

/// Rendering is deterministic, so a font has to be the same on every platform. A deliberate change
/// to the design changes its hash.
pub fn assert_hash(bytes: &[u8], expected: u64) {
    let hash = bytes.iter().fold(0xCBF2_9CE4_8422_2325_u64, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3)
    });
    assert_eq!(hash, expected, "the generated font changed: {hash:#018X}");
}
