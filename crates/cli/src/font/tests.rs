use super::convert::convert;
use common::{layout_font, Outlines};
use rustybuzz::ttf_parser::{Face, OutlineBuilder};
use rustybuzz::UnicodeBuffer;

#[path = "../../tests/common/mod.rs"]
mod common;

/// Glyph numbers and advances of a line.
fn shape(font: &[u8], text: &str) -> Vec<(u32, i32)> {
    let face = rustybuzz::Face::from_slice(font, 0).unwrap();
    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(text);
    let shaped = rustybuzz::shape(&face, &[], buffer);
    shaped
        .glyph_infos()
        .iter()
        .zip(shaped.glyph_positions())
        .map(|(glyph, at)| (glyph.glyph_id, at.x_advance))
        .collect()
}

/// Area (negative for clockwise outlines) and bounds of a glyph, from short straight lines.
#[derive(Default)]
struct Shape {
    points: Vec<(f32, f32)>,
    area: f32,
    bounds: Option<[f32; 4]>,
}

impl Shape {
    fn of(font: &[u8], character: char) -> Self {
        let face = Face::parse(font, 0).unwrap();
        let mut shape = Shape::default();
        face.outline_glyph(face.glyph_index(character).unwrap(), &mut shape);
        shape
    }

    fn curve(&mut self, at: impl Fn(f32, (f32, f32)) -> (f32, f32)) {
        let from = *self.points.last().unwrap();
        for step in 1..=64 {
            let (x, y) = at(step as f32 / 64.0, from);
            self.line_to(x, y);
        }
    }
}

impl OutlineBuilder for Shape {
    fn move_to(&mut self, x: f32, y: f32) {
        self.points.clear();
        self.line_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let [left, bottom, right, top] = self.bounds.unwrap_or([x, y, x, y]);
        self.bounds = Some([left.min(x), bottom.min(y), right.max(x), top.max(y)]);
        self.points.push((x, y));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.curve(|t, from| {
            let mix = |a: f32, b: f32, c: f32| {
                (1.0 - t) * (1.0 - t) * a + 2.0 * t * (1.0 - t) * b + t * t * c
            };
            (mix(from.0, x1, x), mix(from.1, y1, y))
        });
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.curve(|t, from| {
            let u = 1.0 - t;
            let mix = |a: f32, b: f32, c: f32, d: f32| {
                u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
            };
            (mix(from.0, x1, x2, x), mix(from.1, y1, y2, y))
        });
    }
    fn close(&mut self) {
        let next = self.points.iter().cycle().skip(1);
        for (a, b) in self.points.iter().zip(next) {
            self.area += (a.0 * b.1 - b.0 * a.1) / 2.0;
        }
    }
}

#[test]
fn cff_outlines_become_true_type_outlines_of_the_same_shape() {
    let cff = layout_font(Outlines::Cff);
    let font = convert(&cff, 0, None).unwrap();
    assert!(font.bytes.starts_with(&[0, 1, 0, 0]));
    let tables = super::sfnt::read(&font.bytes, 0).unwrap();
    assert!(tables.contains_key(b"glyf") && !tables.contains_key(b"CFF "));
    for character in "AVfi´가Á0".chars() {
        let (before, after) = (
            Shape::of(&cff, character),
            Shape::of(&font.bytes, character),
        );
        for (a, b) in before.bounds.unwrap().iter().zip(after.bounds.unwrap()) {
            assert!((a - b).abs() <= 1.0, "{character}: {a} {b}");
        }
        // TrueType outlines run the other way.
        let ratio = after.area / -before.area;
        assert!((ratio - 1.0).abs() < 0.005, "{character}: {ratio}");
    }
    assert_eq!(shape(&cff, "AVfi가Á0"), shape(&font.bytes, "AVfi가Á0"));
}

#[test]
fn a_reduced_font_keeps_kerning_ligatures_and_composite_glyphs() {
    for outlines in [Outlines::TrueType, Outlines::Cff] {
        let whole = &layout_font(outlines);
        let font = convert(whole, 0, Some("ÁfViA\n")).unwrap();
        assert_eq!((font.characters, font.missing.as_str()), (5, ""));
        // Neither pair is in the text above.
        assert_eq!(shape(&font.bytes, "AV"), shape(whole, "AV"));
        assert_ne!(shape(whole, "AV")[0].1, shape(whole, "AA")[0].1);
        assert_eq!(shape(&font.bytes, "fi"), shape(whole, "fi"));
        assert_eq!(shape(whole, "fi").len(), 1);
        for character in "ÁfViA".chars() {
            let (before, after) = (
                Shape::of(whole, character),
                Shape::of(&font.bytes, character),
            );
            assert!((before.area.abs() / after.area.abs() - 1.0).abs() < 0.005);
        }
        let face = Face::parse(&font.bytes, 0).unwrap();
        assert!(face.glyph_index('가').is_none() && face.glyph_index('0').is_none());
        assert!(font.name.starts_with("Layout Test"));
        assert!(font.bytes.len() < convert(whole, 0, None).unwrap().bytes.len());
    }
}

#[test]
fn missing_characters_are_reported() {
    let true_type = layout_font(Outlines::TrueType);
    let font = convert(&true_type, 0, Some("A漢V字漢")).unwrap();
    assert_eq!((font.characters, font.missing.as_str()), (2, "字漢"));
    assert_eq!(font.embedding, "restricted");
    let error = convert(&true_type, 0, Some("漢")).err().unwrap();
    assert!(
        error.to_string().contains("none of the characters"),
        "{error}"
    );
}

/// A collection of whole font files.
fn collection(fonts: &[&[u8]]) -> Vec<u8> {
    let mut file = b"ttcf\0\x01\0\0".to_vec();
    file.extend((fonts.len() as u32).to_be_bytes());
    let mut start = 12 + 4 * fonts.len();
    for font in fonts {
        file.extend((start as u32).to_be_bytes());
        start += font.len();
    }
    for font in fonts {
        let start = file.len() as u32;
        file.extend(*font);
        for table in 0..usize::from(super::sfnt::u16_at(font, 4).unwrap()) {
            let entry = 12 + 16 * table + 8;
            let offset = super::sfnt::u32_at(font, entry).unwrap() + start;
            let at = start as usize + entry;
            file[at..at + 4].copy_from_slice(&offset.to_be_bytes());
        }
    }
    file
}

#[test]
fn one_font_of_a_collection_is_chosen_by_number() {
    let cff = layout_font(Outlines::Cff);
    let file = collection(&[&layout_font(Outlines::TrueType), &cff]);
    let font = convert(&file, 1, None).unwrap();
    assert_eq!(font.faces, ["Layout Test", "Layout Test CFF"]);
    assert_eq!(font.name, "Layout Test CFF");
    assert!(font.bytes == convert(&cff, 0, None).unwrap().bytes);
    let error = convert(&file, 2, None).err().unwrap().to_string();
    assert!(error.contains("there is no font 2"), "{error}");
}

#[test]
fn an_impossible_character_map_is_an_error() {
    let whole = layout_font(Outlines::TrueType);
    let cmap = super::sfnt::read(&whole, 0).unwrap()[b"cmap"].clone();
    let at = whole
        .windows(cmap.len())
        .position(|window| window == cmap)
        .unwrap();
    // The format 12 table starts at byte 12 of `cmap`. Its number of groups is 12 bytes further,
    // and the last code of its first group 20 bytes further.
    for field in [at + 24, at + 32] {
        let mut font = whole.clone();
        font[field..field + 4].copy_from_slice(&u32::MAX.to_be_bytes());
        let error = convert(&font, 0, None).err().unwrap().to_string();
        assert!(
            error.contains("character map of the font is damaged"),
            "{error}"
        );
    }
}

#[test]
fn damaged_fonts_are_errors_or_convert_but_never_panic() {
    for outlines in [Outlines::TrueType, Outlines::Cff] {
        let font = &layout_font(outlines);
        for length in (0..font.len()).step_by(61) {
            let _ = convert(&font[..length], 0, Some("AVfi가Á0"));
        }
        for index in (0..font.len()).step_by(7) {
            for mask in [0x01, 0x80, 0xFF] {
                let mut bytes = font.to_vec();
                bytes[index] ^= mask;
                let _ = convert(&bytes, 0, Some("AVfi가Á0"));
            }
        }
    }
}
