//! Reading and writing the table directory of TrueType and OpenType files, and replacing CFF
//! outlines with TrueType ones.

use anyhow::{bail, ensure, Context as _};
use rustybuzz::ttf_parser::{Face, GlyphId, OutlineBuilder};
use std::collections::BTreeMap;

pub type Tables = BTreeMap<[u8; 4], Vec<u8>>;

/// CFF outlines, and what only makes sense with them. A CFF2 font may be variable; its default
/// style is kept.
const REPLACED_WITH_CFF: [&[u8; 4]; 11] = [
    b"CFF ", b"CFF2", b"VORG", b"DSIG", b"fvar", b"avar", b"gvar", b"HVAR", b"VVAR", b"MVAR",
    b"STAT",
];

pub fn u16_at(bytes: &[u8], at: usize) -> anyhow::Result<u16> {
    let word = bytes.get(at..at.saturating_add(2));
    let word = word.context("the font file is cut off")?;
    Ok(u16::from_be_bytes([word[0], word[1]]))
}

pub fn u32_at(bytes: &[u8], at: usize) -> anyhow::Result<u32> {
    Ok(u32::from(u16_at(bytes, at)?) << 16 | u32::from(u16_at(bytes, at.saturating_add(2))?))
}

/// The tables of one font in a font file or collection.
pub fn read(bytes: &[u8], face: u32) -> anyhow::Result<Tables> {
    let directory = if bytes.starts_with(b"ttcf") {
        u32_at(bytes, 12 + 4 * face as usize)? as usize
    } else {
        0
    };
    let mut tables = Tables::new();
    for index in 0..usize::from(u16_at(bytes, directory.saturating_add(4))?) {
        let entry = directory + 12 + 16 * index;
        let tag = u32_at(bytes, entry)?.to_be_bytes();
        let start = u32_at(bytes, entry + 8)? as usize;
        let length = u32_at(bytes, entry + 12)? as usize;
        let data = bytes.get(start..start.saturating_add(length));
        tables.insert(tag, data.context("the font file is cut off")?.to_vec());
    }
    Ok(tables)
}

fn checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0, |sum: u32, chunk| {
        let mut word = [0; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

/// Rejects a character map that cannot be right. A damaged one can claim billions of characters,
/// which take minutes to go through, or more groups than the table holds, at which `ttf-parser`
/// stops a debug build with an assertion.
pub fn check_character_map(cmap: &[u8]) -> anyhow::Result<()> {
    // Unicode has 0x110000 code points, and fonts list the same ones in a few tables.
    const MOST: u64 = 4 * 0x11_0000;
    const DAMAGED: &str = "the character map of the font is damaged";
    let mut characters = 0_u64;
    for record in 0..usize::from(u16_at(cmap, 2)?) {
        let start = u32_at(cmap, 8 + 8 * record)? as usize;
        match u16_at(cmap, start) {
            // Segments of 16-bit codes: their last codes, a gap, then their first codes.
            Ok(4) => {
                let segments = usize::from(u16_at(cmap, start + 6).unwrap_or(0)) / 2;
                for segment in 0..segments {
                    let last = u16_at(cmap, start + 14 + 2 * segment);
                    let first = u16_at(cmap, start + 16 + 2 * (segments + segment));
                    let (Ok(last), Ok(first)) = (last, first) else {
                        break;
                    };
                    characters += u64::from((u32::from(last) + 1).saturating_sub(first.into()));
                }
            }
            // Groups of 12 bytes: the first code, the last code and a glyph.
            Ok(12 | 13) => {
                let groups = u32_at(cmap, start + 12)? as usize;
                ensure!(
                    groups <= cmap.len().saturating_sub(start + 16) / 12,
                    DAMAGED
                );
                for group in 0..groups {
                    let at = start + 16 + 12 * group;
                    let (first, last) = (u32_at(cmap, at)?, u32_at(cmap, at + 4)?);
                    characters += (u64::from(last) + 1).saturating_sub(first.into());
                }
            }
            _ => {}
        }
        ensure!(characters <= MOST, DAMAGED);
    }
    Ok(())
}

/// A font file with `tables`.
pub fn write(mut tables: Tables) -> anyhow::Result<Vec<u8>> {
    let head = tables.get_mut(b"head").context("the font has no header")?;
    ensure!(head.len() >= 54, "the font header is cut off");
    head[8..12].fill(0);
    let cff = tables.contains_key(b"CFF ") || tables.contains_key(b"CFF2");
    let count = u16::try_from(tables.len())?;
    let power = 1_u16 << count.ilog2();

    let mut out = if cff { *b"OTTO" } else { [0, 1, 0, 0] }.to_vec();
    for value in [
        count,
        16 * power,
        power.ilog2() as u16,
        16 * (count - power),
    ] {
        out.extend(value.to_be_bytes());
    }
    let mut offset = 12 + 16 * tables.len();
    let mut head_at = 0;
    for (tag, table) in &tables {
        if tag == b"head" {
            head_at = offset;
        }
        out.extend(tag);
        for value in [
            checksum(table),
            u32::try_from(offset)?,
            u32::try_from(table.len())?,
        ] {
            out.extend(value.to_be_bytes());
        }
        offset += table.len().next_multiple_of(4);
    }
    for table in tables.values() {
        out.extend(table);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    let adjustment = 0xB1B0_AFBA_u32.wrapping_sub(checksum(&out));
    out[head_at + 8..head_at + 12].copy_from_slice(&adjustment.to_be_bytes());
    Ok(out)
}

/// Replaces CFF outlines with TrueType ones that differ by at most 1/2000 of the font size plus
/// rounding to whole font units. Every glyph keeps its number, so the other tables stay valid.
pub fn cff_to_true_type(mut tables: Tables, face: &Face) -> anyhow::Result<Tables> {
    let mut glyf = Vec::new();
    let mut loca = 0_u32.to_be_bytes().to_vec();
    let mut left_edges = Vec::new();
    let (mut most_points, mut most_contours) = (0, 0);
    for glyph in 0..face.number_of_glyphs() {
        let mut outline = Outline::new(f32::from(face.units_per_em()) / 2000.0);
        face.outline_glyph(GlyphId(glyph), &mut outline);
        let contours = outline.finish()?;
        most_contours = most_contours.max(contours.len());
        most_points = most_points.max(contours.iter().map(Vec::len).sum());
        left_edges.push(write_glyph(&mut glyf, &contours)?);
        loca.extend(u32::try_from(glyf.len())?.to_be_bytes());
    }

    for tag in REPLACED_WITH_CFF {
        tables.remove(tag);
    }
    tables.insert(*b"glyf", glyf);
    tables.insert(*b"loca", loca);
    let mut maxp = 0x0001_0000_u32.to_be_bytes().to_vec();
    for value in [
        face.number_of_glyphs(),
        u16::try_from(most_points)?,
        u16::try_from(most_contours)?,
        0,
        0,
        2, // zones
    ] {
        maxp.extend(value.to_be_bytes());
    }
    maxp.resize(32, 0);
    tables.insert(*b"maxp", maxp);

    let head = tables.get_mut(b"head").context("the font has no header")?;
    ensure!(head.len() >= 54, "the font header is cut off");
    head[50..52].copy_from_slice(&1_u16.to_be_bytes()); // 32-bit offsets in `loca`

    // TrueType places a glyph by its left side bearing, which CFF fonts may round differently.
    let metrics = tables.get(b"hhea").context("the font has no metrics")?;
    let full = usize::from(u16_at(metrics, 34)?);
    let hmtx = tables
        .get_mut(b"hmtx")
        .context("the font has no glyph widths")?;
    for (glyph, edge) in left_edges.into_iter().enumerate() {
        let at = if glyph < full {
            4 * glyph + 2
        } else {
            4 * full + 2 * (glyph - full)
        };
        if let (Some(edge), Some(bearing)) = (edge, hmtx.get_mut(at..at + 2)) {
            bearing.copy_from_slice(&edge.to_be_bytes());
        }
    }
    Ok(tables)
}

#[derive(Clone, Copy, PartialEq)]
struct Point {
    x: f32,
    y: f32,
    on_curve: bool,
}

/// Collects a glyph as quadratic curves in whole font units.
struct Outline {
    contours: Vec<Vec<Point>>,
    at: (f32, f32),
    tolerance: f32,
}

impl Outline {
    fn new(tolerance: f32) -> Self {
        Self {
            contours: Vec::new(),
            at: (0.0, 0.0),
            tolerance,
        }
    }

    fn push(&mut self, x: f32, y: f32, on_curve: bool) {
        let point = Point {
            x: x.round(),
            y: y.round(),
            on_curve,
        };
        if on_curve {
            self.at = (x, y);
        }
        if let Some(contour) = self.contours.last_mut() {
            if !(on_curve && contour.last() == Some(&point)) {
                contour.push(point);
            }
        }
    }

    /// The contours with TrueType's direction, which is the opposite of CFF's.
    fn finish(mut self) -> anyhow::Result<Vec<Vec<Point>>> {
        for contour in &mut self.contours {
            while contour.len() > 1 && contour.first() == contour.last() {
                contour.pop();
            }
            contour.reverse();
            if !contour.is_empty() {
                contour.rotate_right(1); // start on the curve
            }
            let limit = f32::from(i16::MAX);
            ensure!(
                contour
                    .iter()
                    .all(|p| p.x.abs() <= limit && p.y.abs() <= limit),
                "a glyph is too large for a TrueType font"
            );
        }
        self.contours.retain(|contour| contour.len() > 2);
        Ok(self.contours)
    }
}

impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.contours.push(Vec::new());
        self.push(x, y, true);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.push(x, y, true);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.push(x1, y1, false);
        self.push(x, y, true);
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x3: f32, y3: f32) {
        let (x0, y0) = self.at;
        // One quadratic curve is off by at most sqrt(3)/36 of this length, and by n³ times less
        // when the curve is cut into n parts.
        let bend = (x3 - 3.0 * x2 + 3.0 * x1 - x0).hypot(y3 - 3.0 * y2 + 3.0 * y1 - y0);
        let error = bend * 3_f32.sqrt() / 36.0;
        let parts = (1..16)
            .find(|n| error <= self.tolerance * (n * n * n) as f32)
            .unwrap_or(16);
        let step = 1.0 / parts as f32;
        // Position and slope of one coordinate at `t`.
        let position = |a: f32, b: f32, c: f32, d: f32, t: f32| {
            let u = 1.0 - t;
            u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
        };
        let slope = |a: f32, b: f32, c: f32, d: f32, t: f32| {
            let u = 1.0 - t;
            3.0 * (u * u * (b - a) + 2.0 * u * t * (c - b) + t * t * (d - c))
        };
        for part in 0..parts {
            let (from, to) = (part as f32 * step, (part + 1) as f32 * step);
            let control = |a, b, c, d| {
                (position(a, b, c, d, from) + position(a, b, c, d, to)) / 2.0
                    + (slope(a, b, c, d, from) - slope(a, b, c, d, to)) * step / 4.0
            };
            let (x, y) = (control(x0, x1, x2, x3), control(y0, y1, y2, y3));
            self.push(x, y, false);
            if part + 1 == parts {
                self.push(x3, y3, true);
            } else {
                self.push(
                    position(x0, x1, x2, x3, to),
                    position(y0, y1, y2, y3, to),
                    true,
                );
            }
        }
    }

    fn close(&mut self) {}
}

/// Appends a glyph to `glyf` and returns its left edge, or `None` for an empty glyph.
fn write_glyph(glyf: &mut Vec<u8>, contours: &[Vec<Point>]) -> anyhow::Result<Option<i16>> {
    const ON_CURVE: u8 = 1;
    if contours.is_empty() {
        return Ok(None);
    }
    let points: Vec<(i16, i16, bool)> = contours
        .iter()
        .flatten()
        .map(|p| (p.x as i16, p.y as i16, p.on_curve))
        .collect();
    let edge = |values: &mut dyn Iterator<Item = i16>, largest: bool| {
        if largest { values.max() } else { values.min() }.unwrap_or(0)
    };
    let left = edge(&mut points.iter().map(|p| p.0), false);
    let header = [
        i16::try_from(contours.len())?,
        left,
        edge(&mut points.iter().map(|p| p.1), false),
        edge(&mut points.iter().map(|p| p.0), true),
        edge(&mut points.iter().map(|p| p.1), true),
    ];
    for value in header {
        glyf.extend(value.to_be_bytes());
    }
    let mut end = 0;
    for contour in contours {
        end += contour.len();
        let last = u16::try_from(end - 1).context("a glyph has too many points")?;
        glyf.extend(last.to_be_bytes());
    }
    glyf.extend(0_u16.to_be_bytes()); // no instructions

    let (mut flags, mut xs, mut ys) = (Vec::new(), Vec::new(), Vec::new());
    let mut previous = (0_i16, 0_i16);
    for (x, y, on_curve) in points {
        let mut flag = if on_curve { ON_CURVE } else { 0 };
        flag |= write_step(&mut xs, previous.0, x, 0x02, 0x10)?;
        flag |= write_step(&mut ys, previous.1, y, 0x04, 0x20)?;
        flags.push(flag);
        previous = (x, y);
    }
    glyf.extend(flags);
    glyf.extend(xs);
    glyf.extend(ys);
    glyf.resize(glyf.len().next_multiple_of(4), 0);
    Ok(Some(left))
}

/// Writes a coordinate as the distance from the previous one, and returns its flags.
fn write_step(
    out: &mut Vec<u8>,
    from: i16,
    to: i16,
    short: u8,
    same_or_positive: u8,
) -> anyhow::Result<u8> {
    let step = i32::from(to) - i32::from(from);
    Ok(match (step, u8::try_from(step.abs())) {
        (0, _) => same_or_positive,
        (_, Ok(size)) => {
            out.push(size);
            if step > 0 {
                short | same_or_positive
            } else {
                short
            }
        }
        _ => {
            let Ok(step) = i16::try_from(step) else {
                bail!("a glyph is too large for a TrueType font");
            };
            out.extend(step.to_be_bytes());
            0
        }
    })
}
