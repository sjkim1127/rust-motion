//! Keeping only the glyphs that a text needs.
//!
//! Glyphs keep their numbers and the unused ones become empty, so kerning, ligatures and other
//! layout tables work unchanged. The file is larger than with renumbered glyphs, by about six
//! bytes for each glyph of the original font.

use super::sfnt::{self, u16_at, u32_at, Tables};
use anyhow::{ensure, Context as _};
use rustybuzz::ttf_parser::gsub::{SingleSubstitution, SubstitutionSubtable};
use rustybuzz::ttf_parser::{self, GlyphId, OutlineBuilder};
use rustybuzz::UnicodeBuffer;
use std::collections::{BTreeMap, BTreeSet};

/// Tables that are not needed to draw the default style of the font as outlines.
const DROPPED: [&[u8; 4]; 26] = [
    b"DSIG", b"hdmx", b"LTSH", b"VDMX", b"JSTF", b"PCLT", b"meta", b"fvar", b"avar", b"gvar",
    b"cvar", b"HVAR", b"VVAR", b"MVAR", b"STAT", b"sbix", b"CBDT", b"CBLC", b"EBDT", b"EBLC",
    b"EBSC", b"COLR", b"CPAL", b"SVG ", b"Zapf", b"prop",
];

/// Reduces a TrueType font to `wanted` characters of `text`, which the font must have.
pub fn reduce(whole: &[u8], wanted: &BTreeSet<char>, text: &str) -> anyhow::Result<Vec<u8>> {
    let face = rustybuzz::Face::from_slice(whole, 0).context("the font is not usable")?;
    let mut tables = sfnt::read(whole, 0)?;

    // The glyphs of the text itself, and of every other text with the same characters.
    let used: BTreeSet<u16> = shape(&face, text)
        .iter()
        .map(|glyph| glyph.0 as u16)
        .collect();
    let mut characters = BTreeMap::new();
    for (character, glyph) in super::convert::characters(&face) {
        // A shaper may replace a character with one that looks the same.
        if wanted.contains(&character) || (glyph != 0 && used.contains(&glyph)) {
            characters.insert(character, glyph);
        }
    }
    let mut glyphs = used;
    glyphs.insert(0); // the box for missing characters
    glyphs.extend(characters.values());
    add_substitutes(&face, &mut glyphs);

    keep_outlines(&mut tables, glyphs, face.number_of_glyphs())?;
    for tag in DROPPED {
        tables.remove(tag);
    }
    tables.insert(*b"cmap", cmap(&characters));
    if let Some(post) = tables.get_mut(b"post").filter(|post| post.len() >= 32) {
        post.truncate(32);
        post[..4].copy_from_slice(&0x0003_0000_u32.to_be_bytes()); // no glyph names
    }
    let reduced = sfnt::write(tables)?;
    check(&face, &reduced, wanted, text)?;
    Ok(reduced)
}

/// Adds the glyphs that layout rules can put in place of `glyphs`, such as ligatures. Rules that
/// offer a choice are left out: they need features that are off by default.
fn add_substitutes(face: &ttf_parser::Face, glyphs: &mut BTreeSet<u16>) {
    let Some(rules) = face.tables().gsub else {
        return;
    };
    let mut before = 0;
    while glyphs.len() > before {
        before = glyphs.len();
        for lookup in rules.lookups {
            for rule in lookup.subtables.into_iter::<SubstitutionSubtable>() {
                let mut found = Vec::new();
                for glyph in glyphs.iter().map(|glyph| GlyphId(*glyph)) {
                    let Some(index) = rule.coverage().get(glyph) else {
                        continue;
                    };
                    match rule {
                        SubstitutionSubtable::Single(SingleSubstitution::Format1 {
                            delta, ..
                        }) => found.push(glyph.0.wrapping_add_signed(delta)),
                        SubstitutionSubtable::Single(SingleSubstitution::Format2 {
                            substitutes,
                            ..
                        }) => found.extend(substitutes.get(index).map(|glyph| glyph.0)),
                        SubstitutionSubtable::Multiple(rule) => {
                            if let Some(sequence) = rule.sequences.get(index) {
                                found.extend(sequence.substitutes.into_iter().map(|g| g.0));
                            }
                        }
                        SubstitutionSubtable::Ligature(rule) => {
                            for ligature in rule.ligature_sets.get(index).into_iter().flatten() {
                                if ligature
                                    .components
                                    .into_iter()
                                    .all(|g| glyphs.contains(&g.0))
                                {
                                    found.push(ligature.glyph.0);
                                }
                            }
                        }
                        SubstitutionSubtable::ReverseChainSingle(rule) => {
                            found.extend(rule.substitutes.get(index).map(|glyph| glyph.0));
                        }
                        // The rules that these start are in the list as well.
                        SubstitutionSubtable::Context(_)
                        | SubstitutionSubtable::ChainContext(_)
                        | SubstitutionSubtable::Alternate(_) => {}
                    }
                }
                glyphs.extend(found);
            }
        }
    }
}

/// Empties every outline except `glyphs` and the parts they are made of.
fn keep_outlines(tables: &mut Tables, mut glyphs: BTreeSet<u16>, count: u16) -> anyhow::Result<()> {
    let table = |tag: &[u8; 4]| tables.get(tag).context("the font has no outlines");
    let (glyf, loca, head) = (table(b"glyf")?, table(b"loca")?, table(b"head")?);
    let long = u16_at(head, 50)? != 0;
    let offset = |index: usize| -> anyhow::Result<usize> {
        Ok(if long {
            u32_at(loca, 4 * index)? as usize
        } else {
            2 * usize::from(u16_at(loca, 2 * index)?)
        })
    };
    let outline = |glyph: u16| -> anyhow::Result<&[u8]> {
        let glyph = usize::from(glyph);
        glyf.get(offset(glyph)?..offset(glyph + 1)?)
            .context("the outlines of the font are damaged")
    };

    glyphs.retain(|glyph| *glyph < count);
    let mut unread: Vec<u16> = glyphs.iter().copied().collect();
    while let Some(glyph) = unread.pop() {
        for part in parts(outline(glyph)?)? {
            if part < count && glyphs.insert(part) {
                unread.push(part);
            }
        }
    }

    let mut kept = Vec::new();
    let mut offsets = vec![0_u32];
    for glyph in 0..count {
        if glyphs.contains(&glyph) {
            kept.extend(outline(glyph)?);
            kept.resize(kept.len().next_multiple_of(4), 0);
        }
        offsets.push(u32::try_from(kept.len())?);
    }
    let long = kept.len() > 2 * usize::from(u16::MAX);
    let loca = offsets.into_iter().flat_map(|offset| {
        let bytes = if long { offset } else { offset / 2 }.to_be_bytes();
        bytes.into_iter().skip(if long { 0 } else { 2 })
    });
    let loca = loca.collect();
    tables.insert(*b"loca", loca);
    tables.insert(*b"glyf", kept);
    let head = tables.get_mut(b"head").context("the font has no header")?;
    head[50..52].copy_from_slice(&u16::from(long).to_be_bytes());
    Ok(())
}

/// The glyphs that a composite glyph is made of.
fn parts(outline: &[u8]) -> anyhow::Result<Vec<u16>> {
    const WORDS: u16 = 0x0001;
    const SCALE: u16 = 0x0008;
    const MORE: u16 = 0x0020;
    const TWO_SCALES: u16 = 0x0040;
    const MATRIX: u16 = 0x0080;
    let mut parts = Vec::new();
    if outline.is_empty() || u16_at(outline, 0)? as i16 >= 0 {
        return Ok(parts);
    }
    let mut at = 10;
    loop {
        let flags = u16_at(outline, at)?;
        parts.push(u16_at(outline, at + 2)?);
        at += if flags & WORDS != 0 { 8 } else { 6 };
        at += match flags {
            _ if flags & SCALE != 0 => 2,
            _ if flags & TWO_SCALES != 0 => 4,
            _ if flags & MATRIX != 0 => 8,
            _ => 0,
        };
        if flags & MORE == 0 {
            return Ok(parts);
        }
    }
}

/// A character map with one 32-bit segment table, listed for Unicode and for Windows.
fn cmap(characters: &BTreeMap<char, u16>) -> Vec<u8> {
    let mut groups: Vec<[u32; 3]> = Vec::new();
    for (character, glyph) in characters {
        let (code, glyph) = (*character as u32, u32::from(*glyph));
        match groups.last_mut() {
            Some([first, last, start]) if *last + 1 == code && *start + code - *first == glyph => {
                *last = code;
            }
            _ => groups.push([code, code, glyph]),
        }
    }
    let mut out = Vec::new();
    for value in [0_u16, 2, 0, 4, 0, 20, 3, 10, 0, 20, 12, 0] {
        out.extend(value.to_be_bytes());
    }
    let count = groups.len() as u32;
    for value in [16 + 12 * count, 0, count] {
        out.extend(value.to_be_bytes());
    }
    for value in groups.into_iter().flatten() {
        out.extend(value.to_be_bytes());
    }
    out
}

/// Glyphs with their advances and offsets, for `text` line by line.
fn shape(face: &rustybuzz::Face, text: &str) -> Vec<(u32, [i32; 4])> {
    let mut glyphs = Vec::new();
    for line in text.lines() {
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(line);
        buffer.guess_segment_properties();
        let shaped = rustybuzz::shape(face, &[], buffer);
        for (glyph, at) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
            let place = [at.x_advance, at.y_advance, at.x_offset, at.y_offset];
            glyphs.push((glyph.glyph_id, place));
        }
    }
    glyphs
}

/// Makes sure that the reduced font draws the text and every wanted character like the original.
fn check(
    whole: &rustybuzz::Face,
    reduced: &[u8],
    wanted: &BTreeSet<char>,
    text: &str,
) -> anyhow::Result<()> {
    let reduced = rustybuzz::Face::from_slice(reduced, 0).context("the result is not usable")?;
    let glyphs = shape(whole, text);
    let same_text = glyphs == shape(&reduced, text);
    let same_glyphs = wanted
        .iter()
        .all(|c| whole.glyph_index(*c) == reduced.glyph_index(*c));
    let mut drawn: BTreeSet<u16> = glyphs.iter().map(|glyph| glyph.0 as u16).collect();
    drawn.extend(
        wanted
            .iter()
            .filter_map(|c| whole.glyph_index(*c))
            .map(|g| g.0),
    );
    ensure!(
        same_text
            && same_glyphs
            && drawn
                .into_iter()
                .all(|glyph| segments(whole, glyph) == segments(&reduced, glyph)),
        "the font cannot be reduced without changing the text; convert it without --text"
    );
    Ok(())
}

fn segments(face: &ttf_parser::Face, glyph: u16) -> Vec<[f32; 7]> {
    struct Segments(Vec<[f32; 7]>);
    impl OutlineBuilder for Segments {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.push([0.0, x, y, 0.0, 0.0, 0.0, 0.0]);
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.push([1.0, x, y, 0.0, 0.0, 0.0, 0.0]);
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            self.0.push([2.0, x1, y1, x, y, 0.0, 0.0]);
        }
        fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            self.0.push([3.0, x1, y1, x2, y2, x, y]);
        }
        fn close(&mut self) {
            self.0.push([4.0; 7]);
        }
    }
    let mut segments = Segments(Vec::new());
    face.outline_glyph(GlyphId(glyph), &mut segments);
    segments.0
}
