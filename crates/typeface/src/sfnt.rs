//! Writer for a minimal TrueType font: the tables that shapers and rasterizers read.

use crate::outline::{Outline, Point};
use crate::{Glyph, Style, UNITS_PER_EM};
use std::collections::BTreeMap;

/// What the tables say about a font as a whole.
pub(crate) struct Description<'a> {
    family: &'a str,
    /// Height above and below the baseline that lines of text need.
    ascent: i16,
    descent: i16,
    x_height: i16,
    cap_height: i16,
    /// Unicode ranges and code pages of the OS/2 table.
    unicode_ranges: [u32; 4],
    code_pages: u32,
}

pub(crate) const TEXT: Description<'static> = Description {
    family: "Rust Motion Sans",
    // The line height of Noto Sans, the default font of earlier releases.
    ascent: 1069,
    descent: -293,
    x_height: 536,
    cap_height: 714,
    unicode_ranges: [
        // Basic Latin, Latin-1, Latin Extended-A and -B, combining marks, Greek, Cyrillic,
        // Latin Extended Additional, punctuation.
        0b1111 | 1 << 6 | 1 << 7 | 1 << 9 | 1 << 29 | 1 << 31,
        // Superscripts and subscripts, currency, letter-like symbols, mathematics.
        1 | 1 << 1 | 1 << 3 | 1 << 6,
        0,
        0,
    ],
    // Western, Central European, Cyrillic, Greek, Turkish, Baltic and Vietnamese.
    code_pages: 0b1_1001_1111,
};

pub(crate) const HANGUL: Description<'static> = Description {
    family: "Rust Motion Hangul",
    ascent: 800,
    descent: -150,
    x_height: 500,
    cap_height: 700,
    unicode_ranges: [
        1 << 28, // Hangul Jamo
        // Compatibility jamo, syllables, arrows, shapes, symbols, dingbats.
        1 << 20 | 1 << 24 | 1 << 5 | 1 << 13 | 1 << 14 | 1 << 15,
        0,
        0,
    ],
    code_pages: 1 << 19, // Korean Wansung
};

impl<'a> Description<'a> {
    /// A font with the characters of [`TEXT`] and [`HANGUL`] and the line height of [`TEXT`].
    pub fn complete(family: &'a str) -> Self {
        let bits = |i| TEXT.unicode_ranges[i] | HANGUL.unicode_ranges[i];
        Self {
            family,
            unicode_ranges: std::array::from_fn(bits),
            code_pages: TEXT.code_pages | HANGUL.code_pages,
            ..TEXT
        }
    }
}

/// Characters that come first, characters that follow and the change of the distance.
pub(crate) type Kerning = (&'static str, &'static str, i16);

/// 2026-01-01, in seconds since 1904-01-01. Fixed so that the bytes never change.
const TIMESTAMP: u64 = 3_850_070_400;

#[derive(Default)]
struct Buffer(Vec<u8>);

impl Buffer {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend(v.to_be_bytes());
    }
    fn i16(&mut self, v: i16) {
        self.0.extend(v.to_be_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend(v.to_be_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend(v.to_be_bytes());
    }
    fn u16s(&mut self, values: &[u16]) {
        for &v in values {
            self.u16(v);
        }
    }
    fn pad(&mut self) {
        while !self.0.len().is_multiple_of(4) {
            self.0.push(0);
        }
    }
}

#[derive(Clone, Copy)]
struct Bounds {
    x0: i16,
    y0: i16,
    x1: i16,
    y1: i16,
}

fn bounds(outline: &Outline) -> Option<Bounds> {
    let mut points = outline.contours.iter().flatten();
    let first = points.next()?;
    let start = Bounds {
        x0: first.x,
        y0: first.y,
        x1: first.x,
        y1: first.y,
    };
    Some(points.fold(start, |b, p| Bounds {
        x0: b.x0.min(p.x),
        y0: b.y0.min(p.y),
        x1: b.x1.max(p.x),
        y1: b.y1.max(p.y),
    }))
}

/// The glyph shown for characters without a glyph: an empty box.
fn missing_glyph() -> Glyph {
    let mut outline = Outline::default();
    outline.polygon(
        &[(60.0, 0.0), (60.0, 700.0), (440.0, 700.0), (440.0, 0.0)],
        true,
    );
    outline.polygon(
        &[(110.0, 50.0), (110.0, 650.0), (390.0, 650.0), (390.0, 50.0)],
        false,
    );
    Glyph {
        character: '\0',
        advance: 500,
        outline,
    }
}

/// Write a font with `glyphs`, which are sorted by character and in the Basic Multilingual Plane.
///
/// For a pair of characters in more than one `kerning` entry, the first entry counts.
pub(crate) fn write(
    glyphs: &[Glyph],
    about: &Description,
    style: Style,
    kerning: &[Kerning],
) -> Vec<u8> {
    let missing = missing_glyph();
    let all = || std::iter::once(&missing).chain(glyphs);
    let count = (glyphs.len() + 1) as u16;

    let (mut glyf, mut loca, mut hmtx) = (Buffer::default(), Buffer::default(), Buffer::default());
    let mut total: Option<Bounds> = None;
    let (mut max_points, mut max_contours, mut max_advance) = (0, 0, 0);
    let (mut min_right_bearing, mut advances) = (i16::MAX, 0_u64);
    for glyph in all() {
        loca.u32(glyf.0.len() as u32);
        hmtx.u16(glyph.advance);
        max_advance = max_advance.max(glyph.advance);
        advances += u64::from(glyph.advance);
        let Some(b) = bounds(&glyph.outline) else {
            hmtx.i16(0);
            continue;
        };
        hmtx.i16(b.x0);
        min_right_bearing = min_right_bearing.min(glyph.advance as i16 - b.x1);
        total = Some(total.map_or(b, |t| Bounds {
            x0: t.x0.min(b.x0),
            y0: t.y0.min(b.y0),
            x1: t.x1.max(b.x1),
            y1: t.y1.max(b.y1),
        }));
        let contours = &glyph.outline.contours;
        max_points = max_points.max(contours.iter().map(Vec::len).sum::<usize>());
        max_contours = max_contours.max(contours.len());
        write_glyph(&mut glyf, contours, b);
    }
    loca.u32(glyf.0.len() as u32);
    let total = total.expect("the missing glyph has an outline");

    let mut head = Buffer::default();
    head.u32(0x0001_0000);
    head.u32(0x0001_0000); // Font revision 1.0.
    head.u32(0); // Checksum adjustment, patched at the end.
    head.u32(0x5F0F_3CF5);
    head.u16(0b1011); // Baseline at 0, left side bearing at 0, integer scaling.
    head.u16(UNITS_PER_EM);
    head.u64(TIMESTAMP);
    head.u64(TIMESTAMP);
    for v in [total.x0, total.y0, total.x1, total.y1] {
        head.i16(v);
    }
    // Style bits, 8 ppem, direction hint, long loca, glyf format.
    head.u16s(&[u16::from(is_bold(style)), 8, 2, 1, 0]);

    let mut hhea = Buffer::default();
    hhea.u32(0x0001_0000);
    hhea.i16(about.ascent);
    hhea.i16(about.descent);
    hhea.i16(0);
    hhea.u16(max_advance);
    hhea.i16(total.x0);
    hhea.i16(min_right_bearing);
    hhea.i16(total.x1);
    hhea.u16s(&[1, 0, 0, 0, 0, 0, 0, 0, count]);

    let mut maxp = Buffer::default();
    maxp.u32(0x0001_0000);
    maxp.u16s(&[count, max_points as u16, max_contours as u16]);
    maxp.u16s(&[0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]);

    let characters: Vec<u16> = glyphs.iter().map(|g| g.character as u16).collect();
    let mut tables = vec![
        (
            b"OS/2",
            os2(
                about,
                style,
                &characters,
                (advances / u64::from(count)) as i16,
            ),
        ),
        (b"cmap", cmap(&characters)),
        (b"glyf", glyf),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"loca", loca),
        (b"maxp", maxp),
        (b"name", name(about.family, style)),
        (b"post", post()),
    ];
    if let Some(kern) = kern(&characters, kerning, style) {
        tables.push((b"kern", kern));
        // The directory is sorted by tag.
        tables.sort_by_key(|(tag, _)| **tag);
    }
    assemble(&tables)
}

/// One simple glyph with coordinates packed as TrueType allows.
fn write_glyph(out: &mut Buffer, contours: &[Vec<Point>], b: Bounds) {
    const ON_CURVE: u8 = 0x01;
    const OVERLAP: u8 = 0x40;
    out.i16(contours.len() as i16);
    for v in [b.x0, b.y0, b.x1, b.y1] {
        out.i16(v);
    }
    let mut last = 0;
    for contour in contours {
        last += contour.len();
        out.u16((last - 1) as u16);
    }
    out.u16(0); // No instructions.

    let (mut flags, mut xs, mut ys) = (Vec::new(), Buffer::default(), Buffer::default());
    let (mut x, mut y) = (0_i16, 0_i16);
    for (i, p) in contours.iter().flatten().enumerate() {
        let mut flag = if p.on_curve { ON_CURVE } else { 0 };
        if i == 0 {
            flag |= OVERLAP;
        }
        flag |= pack(&mut xs, p.x - x, 0x02, 0x10);
        flag |= pack(&mut ys, p.y - y, 0x04, 0x20);
        flags.push(flag);
        (x, y) = (p.x, p.y);
    }
    out.0.extend(flags);
    out.0.extend(xs.0);
    out.0.extend(ys.0);
    out.pad();
}

/// Append a coordinate step in its shortest form and return its flag bits.
fn pack(out: &mut Buffer, step: i16, short: u8, same_or_positive: u8) -> u8 {
    match u8::try_from(step.unsigned_abs()) {
        Ok(0) => same_or_positive,
        Ok(size) => {
            out.u8(size);
            short | if step > 0 { same_or_positive } else { 0 }
        }
        Err(_) => {
            out.i16(step);
            0
        }
    }
}

/// Format 4 subtable. Glyph `i + 1` belongs to `characters[i]`, so consecutive characters share a
/// segment.
fn cmap(characters: &[u16]) -> Buffer {
    let mut segments: Vec<(u16, u16, u16)> = Vec::new();
    for (i, &character) in characters.iter().enumerate() {
        let delta = (i as u16 + 1).wrapping_sub(character);
        match segments.last_mut() {
            Some((_, end, d)) if *end + 1 == character && *d == delta => *end = character,
            _ => segments.push((character, character, delta)),
        }
    }
    segments.push((0xFFFF, 0xFFFF, 1));
    let count = segments.len() as u16;
    let power = 1_u16 << count.ilog2();

    let mut out = Buffer::default();
    out.u16s(&[0, 2]); // Version, encodings.
    for platform in [0_u16, 3] {
        out.u16s(&[platform, if platform == 0 { 3 } else { 1 }]);
        out.u32(20);
    }
    out.u16s(&[4, 16 + 8 * count, 0, 2 * count]);
    out.u16s(&[2 * power, power.ilog2() as u16, 2 * (count - power)]);
    segments.iter().for_each(|s| out.u16(s.1));
    out.u16(0);
    segments.iter().for_each(|s| out.u16(s.0));
    segments.iter().for_each(|s| out.u16(s.2));
    segments.iter().for_each(|_| out.u16(0));
    out
}

/// Format 0 subtable: a sorted list of glyph pairs, or `None` when there are none.
fn kern(characters: &[u16], kerning: &[Kerning], style: Style) -> Option<Buffer> {
    let glyph = |character: char| {
        let index = characters.binary_search(&(character as u16));
        index.map(|index| index as u16 + 1).ok()
    };
    let mut pairs = BTreeMap::new();
    for (firsts, seconds, distance) in kerning {
        for first in firsts.chars().filter_map(glyph) {
            for second in seconds.chars().filter_map(glyph) {
                let distance = (f64::from(*distance) * style.stretch()).round() as i16;
                pairs.entry((first, second)).or_insert(distance);
            }
        }
    }
    if pairs.is_empty() {
        return None;
    }
    let count = pairs.len() as u16;
    let power = 1_u16 << count.ilog2();
    let mut out = Buffer::default();
    out.u16s(&[0, 1]); // Version, subtables.
    out.u16s(&[0, 14 + 6 * count, 1]); // Version, length, horizontal kerning.
    out.u16s(&[count, 6 * power, power.ilog2() as u16, 6 * (count - power)]);
    for ((first, second), distance) in pairs {
        out.u16s(&[first, second]);
        out.i16(distance);
    }
    Some(out)
}

fn is_bold(style: Style) -> bool {
    style.weight() == 700
}

/// Names of a weight and a width, such as "Condensed Bold" or "Regular".
fn style_name(style: Style) -> String {
    let weight = match style.weight() {
        100 => "Thin".into(),
        200 => "ExtraLight".into(),
        300 => "Light".into(),
        400 => "Regular".into(),
        500 => "Medium".into(),
        600 => "SemiBold".into(),
        700 => "Bold".into(),
        800 => "ExtraBold".into(),
        900 => "Black".into(),
        other => format!("Weight {other}"),
    };
    match (style.width(), style.weight()) {
        (100, _) => weight,
        (width, 400) => format!("Width {width}"),
        (width, _) => format!("Width {width} {weight}"),
    }
}

fn name(family: &str, style: Style) -> Buffer {
    let compact = |text: &str| -> String { text.split(' ').collect() };
    let style_name = style_name(style);
    let postscript = format!("{}-{}", compact(family), compact(&style_name));
    let mut records = vec![
        (1_u16, family.to_string()),
        (2, style_name.clone()),
        (3, format!("{postscript} 1.0")),
        (4, format!("{family} {style_name}")),
        (5, "Version 1.0".to_string()),
        (6, postscript),
    ];
    // Names 1 and 2 only know regular and bold. Other weights and widths are families of their own
    // there, and names 16 and 17 say where they belong.
    if !matches!(style_name.as_str(), "Regular" | "Bold") {
        let (group, member) = match style_name.strip_suffix(" Bold") {
            Some(group) => (group, "Bold"),
            None => (style_name.as_str(), "Regular"),
        };
        records[0].1 = format!("{family} {group}");
        records[1].1 = member.into();
        records.extend([(16, family.to_string()), (17, style_name)]);
    }
    let mut out = Buffer::default();
    out.u16s(&[0, records.len() as u16, 6 + 12 * records.len() as u16]);
    let mut strings = Buffer::default();
    for (id, text) in &records {
        let start = strings.0.len() as u16;
        text.encode_utf16().for_each(|unit| strings.u16(unit));
        out.u16s(&[3, 1, 0x409, *id, strings.0.len() as u16 - start, start]);
    }
    out.0.extend(strings.0);
    out
}

/// Width class of the OS/2 table: 5 is normal and each class has its own percentage.
fn width_class(style: Style) -> u16 {
    match style.width() {
        ..=56 => 1,
        57..=68 => 2,
        69..=81 => 3,
        82..=93 => 4,
        94..=106 => 5,
        107..=118 => 6,
        119..=137 => 7,
        _ => 8,
    }
}

fn os2(about: &Description, style: Style, characters: &[u16], average_advance: i16) -> Buffer {
    let mut out = Buffer::default();
    out.u16(4);
    out.i16(average_advance);
    out.u16s(&[style.weight(), width_class(style), 0]); // Installable.
                                                        // Subscript, superscript and strikeout.
    out.u16s(&[650, 600, 0, 75, 650, 600, 0, 350, 50, 300, 0]);
    out.0.extend([0_u8; 10]); // PANOSE: any.
    about.unicode_ranges.iter().for_each(|&bits| out.u32(bits));
    out.0.extend(b"RSTM");
    out.u16(if is_bold(style) { 0x0020 } else { 0x0040 });
    out.u16(characters.first().copied().unwrap_or(0));
    out.u16(characters.last().copied().unwrap_or(0));
    out.i16(about.ascent);
    out.i16(about.descent);
    out.i16(0);
    out.u16s(&[about.ascent.unsigned_abs(), about.descent.unsigned_abs()]);
    out.u32(about.code_pages);
    out.u32(0);
    out.i16(about.x_height);
    out.i16(about.cap_height);
    out.u16s(&[0, 0x20, 0]);
    out
}

fn post() -> Buffer {
    let mut out = Buffer::default();
    out.u32(0x0003_0000); // No glyph names.
    out.u32(0);
    out.i16(-100);
    out.i16(50);
    for _ in 0..5 {
        out.u32(0);
    }
    out
}

fn checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0, |sum: u32, chunk| {
        let mut word = [0; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

fn assemble(tables: &[(&[u8; 4], Buffer)]) -> Vec<u8> {
    let count = tables.len() as u16;
    let power = 1_u16 << count.ilog2();
    let mut out = Buffer::default();
    out.u32(0x0001_0000);
    out.u16s(&[
        count,
        16 * power,
        power.ilog2() as u16,
        16 * (count - power),
    ]);
    let mut offset = 12 + 16 * tables.len();
    let mut head = 0;
    for (tag, table) in tables {
        if *tag == b"head" {
            head = offset;
        }
        out.0.extend(*tag);
        out.u32(checksum(&table.0));
        out.u32(offset as u32);
        out.u32(table.0.len() as u32);
        offset += table.0.len().next_multiple_of(4);
    }
    for (_, table) in tables {
        out.0.extend(&table.0);
        out.pad();
    }
    let adjustment = 0xB1B0_AFBA_u32.wrapping_sub(checksum(&out.0));
    out.0[head + 8..head + 12].copy_from_slice(&adjustment.to_be_bytes());
    out.0
}
