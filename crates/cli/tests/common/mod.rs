//! Builds the small fonts that the `font convert` tests read, so that the repository holds no font
//! files.
//!
//! Each font has the characters `AVfi´가Á0`, kerning between `A` and `V`, and a ligature for `fi`.

/// The kind of outlines of a test font.
#[derive(Clone, Copy, PartialEq)]
#[allow(dead_code)] // Some test targets use only one of the kinds.
pub enum Outlines {
    /// Quadratic curves. `Á` is made of two other glyphs, and the font is marked as not to be
    /// embedded. The family name is `Layout Test`.
    TrueType,
    /// Cubic curves in a CFF table. The family name is `Layout Test CFF`.
    Cff,
}

type Point = (i16, i16);

#[derive(Clone)]
struct Segment {
    /// No control point for a line, one for a quadratic curve and two for a cubic one.
    controls: Vec<Point>,
    to: Point,
}

/// A closed outline that runs clockwise, as TrueType draws them.
#[derive(Clone)]
struct Contour {
    start: Point,
    segments: Vec<Segment>,
}

impl Contour {
    fn polygon(points: &[Point]) -> Self {
        let line = |to: &Point| Segment {
            controls: Vec::new(),
            to: *to,
        };
        Self {
            start: points[0],
            segments: points[1..].iter().map(line).collect(),
        }
    }

    fn moved(&self, dx: i16, dy: i16) -> Self {
        let shift = |(x, y): Point| (x + dx, y + dy);
        let segments = self.segments.iter().map(|segment| Segment {
            controls: segment.controls.iter().map(|c| shift(*c)).collect(),
            to: shift(segment.to),
        });
        Self {
            start: shift(self.start),
            segments: segments.collect(),
        }
    }

    /// All points and whether each one is on the curve.
    fn points(&self) -> Vec<(Point, bool)> {
        let mut points = vec![(self.start, true)];
        for segment in &self.segments {
            points.extend(segment.controls.iter().map(|c| (*c, false)));
            points.push((segment.to, true));
        }
        // The contour closes by itself.
        if points.len() > 1 && points.last() == points.first() {
            points.pop();
        }
        points
    }

    /// The same outline the other way round, which is how CFF draws it.
    fn reversed(&self) -> Self {
        let mut at = self.start;
        let mut segments = Vec::new();
        for segment in &self.segments {
            let mut controls = segment.controls.clone();
            controls.reverse();
            segments.push(Segment { controls, to: at });
            at = segment.to;
        }
        segments.reverse();
        Self {
            start: at,
            segments,
        }
    }
}

/// The round glyph of `0`: cubic curves in CFF fonts and quadratic ones in TrueType fonts.
fn round(outlines: Outlines) -> Contour {
    let curves: [&[Point]; 4] = match outlines {
        Outlines::Cff => [
            &[(167, 0), (60, 157), (60, 350)],
            &[(60, 543), (167, 700), (300, 700)],
            &[(433, 700), (540, 543), (540, 350)],
            &[(540, 157), (433, 0), (300, 0)],
        ],
        Outlines::TrueType => [
            &[(60, 0), (60, 350)],
            &[(60, 700), (300, 700)],
            &[(540, 700), (540, 350)],
            &[(540, 0), (300, 0)],
        ],
    };
    let segments = curves.map(|points| Segment {
        controls: points[..points.len() - 1].to_vec(),
        to: points[points.len() - 1],
    });
    Contour {
        start: (300, 0),
        segments: segments.to_vec(),
    }
}

enum Glyph {
    Contours(Vec<Contour>),
    /// Other glyphs, moved: their numbers and offsets.
    Parts(Vec<(u16, Point)>),
}

/// The glyphs in the order of their numbers, with their advance widths.
fn glyphs(outlines: Outlines) -> Vec<(u16, Glyph)> {
    let polygon = Contour::polygon;
    let notdef = polygon(&[(50, 0), (50, 700), (450, 700), (450, 0)]);
    let a = vec![
        polygon(&[
            (0, 0),
            (250, 700),
            (450, 700),
            (700, 0),
            (550, 0),
            (500, 150),
            (200, 150),
            (150, 0),
        ]),
        polygon(&[(250, 300), (450, 300), (350, 550)]),
    ];
    let v = polygon(&[
        (0, 700),
        (150, 700),
        (350, 150),
        (550, 700),
        (700, 700),
        (450, 0),
        (250, 0),
    ]);
    let f = polygon(&[
        (80, 0),
        (80, 480),
        (20, 480),
        (20, 560),
        (80, 560),
        (80, 700),
        (320, 700),
        (320, 620),
        (170, 620),
        (170, 560),
        (300, 560),
        (300, 480),
        (170, 480),
        (170, 0),
    ]);
    let i = vec![
        polygon(&[(60, 0), (60, 480), (150, 480), (150, 0)]),
        polygon(&[(60, 580), (60, 670), (150, 670), (150, 580)]),
    ];
    let acute = polygon(&[(150, 540), (250, 700), (330, 700), (220, 540)]);
    let ga = vec![
        polygon(&[
            (80, 600),
            (80, 700),
            (450, 700),
            (450, 250),
            (350, 250),
            (350, 600),
        ]),
        polygon(&[
            (600, -50),
            (600, 750),
            (700, 750),
            (700, 380),
            (820, 380),
            (820, 300),
            (700, 300),
            (700, -50),
        ]),
    ];

    let mut fi = vec![f.clone()];
    fi.extend(i.iter().map(|contour| contour.moved(350, 0)));
    let accented = match outlines {
        Outlines::TrueType => Glyph::Parts(vec![(1, (0, 0)), (5, (60, 220))]),
        Outlines::Cff => {
            let mut contours = a.clone();
            contours.push(acute.moved(60, 220));
            Glyph::Contours(contours)
        }
    };
    vec![
        (500, Glyph::Contours(vec![notdef])),
        (700, Glyph::Contours(a)),
        (700, Glyph::Contours(vec![v])),
        (350, Glyph::Contours(vec![f])),
        (210, Glyph::Contours(i)),
        (400, Glyph::Contours(vec![acute])),
        (900, Glyph::Contours(ga)),
        (560, Glyph::Contours(fi)),
        (700, accented),
        (600, Glyph::Contours(vec![round(outlines)])),
    ]
}

/// Big-endian 16-bit values, the unit of most font tables.
fn words(values: &[i32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| (*value as u16).to_be_bytes())
        .collect()
}

fn long(value: usize) -> [u8; 4] {
    (value as u32).to_be_bytes()
}

/// The box around some points: left, bottom, right and top.
fn bounds(points: &[Point]) -> [i16; 4] {
    let x = points.iter().map(|p| p.0);
    let y = points.iter().map(|p| p.1);
    [
        x.clone().min().unwrap_or(0),
        y.clone().min().unwrap_or(0),
        x.max().unwrap_or(0),
        y.max().unwrap_or(0),
    ]
}

fn all_points(glyphs: &[(u16, Glyph)], glyph: &Glyph) -> Vec<Point> {
    match glyph {
        Glyph::Contours(contours) => contours
            .iter()
            .flat_map(|c| c.points())
            .map(|p| p.0)
            .collect(),
        Glyph::Parts(parts) => parts
            .iter()
            .flat_map(|(number, (dx, dy))| {
                let points = all_points(glyphs, &glyphs[usize::from(*number)].1);
                points.into_iter().map(move |(x, y)| (x + dx, y + dy))
            })
            .collect(),
    }
}

fn true_type_glyph(glyphs: &[(u16, Glyph)], glyph: &Glyph) -> Vec<u8> {
    let count = match glyph {
        Glyph::Contours(contours) => contours.len() as i32,
        Glyph::Parts(_) => -1,
    };
    let mut out = words(&[count]);
    out.extend(words(&bounds(&all_points(glyphs, glyph)).map(i32::from)));
    match glyph {
        Glyph::Contours(contours) => {
            let points: Vec<_> = contours.iter().map(Contour::points).collect();
            let mut end = 0;
            for contour in &points {
                end += contour.len() as i32;
                out.extend(words(&[end - 1]));
            }
            out.extend(words(&[0])); // no instructions
            let points = points.concat();
            out.extend(points.iter().map(|(_, on_curve)| u8::from(*on_curve)));
            // Every coordinate is a 16-bit step from the one before it.
            for axis in [|p: Point| p.0, |p: Point| p.1] {
                let mut before = 0;
                for (point, _) in &points {
                    out.extend(words(&[i32::from(axis(*point) - before)]));
                    before = axis(*point);
                }
            }
        }
        Glyph::Parts(parts) => {
            for (index, (number, (dx, dy))) in parts.iter().enumerate() {
                // 16-bit offsets, and whether another part follows.
                let more = if index + 1 < parts.len() { 0x20 } else { 0 };
                out.extend(words(&[
                    0x03 | more,
                    i32::from(*number),
                    i32::from(*dx),
                    i32::from(*dy),
                ]));
            }
        }
    }
    out.resize(out.len().next_multiple_of(4), 0);
    out
}

/// A CFF INDEX: a list of byte strings.
fn index(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = words(&[items.len() as i32]);
    if items.is_empty() {
        return out;
    }
    out.push(2); // bytes per offset
    let mut offset = 1;
    out.extend(words(&[offset]));
    for item in items {
        offset += item.len() as i32;
        out.extend(words(&[offset]));
    }
    out.extend(items.concat());
    out
}

fn charstring(contours: &[Contour]) -> Vec<u8> {
    fn number(out: &mut Vec<u8>, value: i16) {
        out.push(28); // a 16-bit number follows
        out.extend(value.to_be_bytes());
    }
    fn step(out: &mut Vec<u8>, at: &mut Point, to: Point) {
        number(out, to.0 - at.0);
        number(out, to.1 - at.1);
        *at = to;
    }
    let mut out = Vec::new();
    let mut at = (0, 0);
    for contour in contours.iter().map(Contour::reversed) {
        step(&mut out, &mut at, contour.start);
        out.push(21); // rmoveto
        for segment in &contour.segments {
            for control in &segment.controls {
                step(&mut out, &mut at, *control);
            }
            step(&mut out, &mut at, segment.to);
            out.push(if segment.controls.is_empty() { 5 } else { 8 }); // rlineto or rrcurveto
        }
    }
    out.push(14); // endchar
    out
}

fn cff(glyphs: &[(u16, Glyph)]) -> Vec<u8> {
    let charstrings: Vec<_> = glyphs
        .iter()
        .map(|(_, glyph)| match glyph {
            Glyph::Contours(contours) => charstring(contours),
            Glyph::Parts(_) => unreachable!("CFF glyphs have no parts"),
        })
        .collect();
    let header = [1, 0, 4, 4];
    let names = index(&[b"LayoutTest".to_vec()]);
    // Where the outlines and the (empty) private dictionary are. 29 starts a 32-bit number.
    let top = |outlines: usize, private: usize| {
        let mut dict = vec![29];
        dict.extend(long(outlines));
        dict.push(17); // CharStrings
        for value in [0, private] {
            dict.push(29);
            dict.extend(long(value));
        }
        dict.push(18); // Private: size and offset
        index(&[dict])
    };
    let empty = index(&[]);
    let start = header.len() + names.len() + top(0, 0).len() + 2 * empty.len();
    let charstrings = index(&charstrings);
    let top = top(start, start + charstrings.len());

    let mut out = header.to_vec();
    for part in [&names, &top, &empty, &empty, &charstrings] {
        out.extend(part);
    }
    out
}

/// A `GSUB` or `GPOS` table with one feature of one lookup, for Latin and every other script.
fn layout_table(feature: &[u8; 4], lookup_type: i32, subtable: &[u8]) -> Vec<u8> {
    // Each script has one language system with the one feature.
    let script = words(&[4, 0, 0, 0xFFFF, 1, 0]);
    let mut scripts = words(&[2]);
    scripts.extend(b"DFLT");
    scripts.extend(words(&[14]));
    scripts.extend(b"latn");
    scripts.extend(words(&[14 + script.len() as i32]));
    scripts.extend(&script);
    scripts.extend(&script);

    let mut features = words(&[1]);
    features.extend(feature);
    features.extend(words(&[8, 0, 1, 0]));

    let mut lookups = words(&[1, 4, lookup_type, 0, 1, 8]);
    lookups.extend(subtable);

    let features_at = 10 + scripts.len() as i32;
    let lookups_at = features_at + features.len() as i32;
    let mut out = words(&[1, 0, 10, features_at, lookups_at]);
    for part in [scripts, features, lookups] {
        out.extend(part);
    }
    out
}

fn name_table(family: &str) -> Vec<u8> {
    let records = [(1, family), (2, "Regular"), (4, family)];
    let mut out = words(&[0, records.len() as i32, 6 + 12 * records.len() as i32]);
    let mut strings = Vec::new();
    for (id, text) in records {
        let text: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        // Windows, Unicode, US English.
        out.extend(words(&[
            3,
            1,
            0x409,
            id,
            text.len() as i32,
            strings.len() as i32,
        ]));
        strings.extend(text);
    }
    out.extend(strings);
    out
}

fn character_map() -> Vec<u8> {
    // In the order of their code points.
    let characters = [
        ('0', 9),
        ('A', 1),
        ('V', 2),
        ('f', 3),
        ('i', 4),
        ('´', 5),
        ('Á', 8),
        ('가', 6),
    ];
    // One 32-bit segment table (format 12) for Windows.
    let mut out = words(&[0, 1, 3, 10]);
    out.extend(long(12));
    out.extend(words(&[12, 0]));
    out.extend(long(16 + 12 * characters.len()));
    out.extend(long(0));
    out.extend(long(characters.len()));
    for (character, glyph) in characters {
        for value in [character as usize, character as usize, glyph] {
            out.extend(long(value));
        }
    }
    out
}

/// A TrueType or OpenType file with the outlines of the given kind.
pub fn layout_font(outlines: Outlines) -> Vec<u8> {
    let glyphs = glyphs(outlines);
    let count = glyphs.len() as i32;
    let lefts: Vec<i16> = glyphs
        .iter()
        .map(|(_, glyph)| bounds(&all_points(&glyphs, glyph))[0])
        .collect();

    let mut head = words(&[1, 0, 1, 0, 0, 0, 0x5F0F, 0x3CF5, 0x000B, 1000]);
    head.resize(36, 0); // no dates
    head.extend(words(&[0, -200, 900, 920, 0, 8, 2, 1, 0]));

    let mut hhea = words(&[1, 0, 800, -200, 0, 900, 0, 0, 900, 1, 0]);
    hhea.resize(34, 0);
    hhea.extend(words(&[count]));

    let hmtx: Vec<u8> = glyphs
        .iter()
        .zip(&lefts)
        .flat_map(|((width, _), left)| words(&[i32::from(*width), i32::from(*left)]))
        .collect();

    let mut os2 = words(&[4, 600, 400, 5]);
    os2.extend(words(&[if outlines == Outlines::TrueType {
        2 // not to be embedded
    } else {
        0
    }]));
    os2.resize(68, 0);
    os2.extend(words(&[800, -200, 0, 800, 200])); // line metrics
    os2.resize(96, 0);

    let mut post = words(&[3, 0, 0, 0, -100, 50]);
    post.resize(32, 0);

    // `A` and `V` move 90 units closer to each other.
    let pairs = words(&[1, 14, 4, 0, 2, 22, 28, 1, 2, 1, 2, 1, 2, -90, 1, 1, -90]);
    // `f` and `i` become glyph 7.
    let ligatures = words(&[1, 8, 1, 14, 1, 1, 3, 1, 4, 7, 2, 4]);

    let family = match outlines {
        Outlines::TrueType => "Layout Test",
        Outlines::Cff => "Layout Test CFF",
    };
    let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![
        (b"GPOS", layout_table(b"kern", 2, &pairs)),
        (b"GSUB", layout_table(b"liga", 4, &ligatures)),
        (b"OS/2", os2),
        (b"cmap", character_map()),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"name", name_table(family)),
        (b"post", post),
    ];
    let version = match outlines {
        Outlines::TrueType => {
            let mut glyf = Vec::new();
            let mut loca = long(0).to_vec();
            for (_, glyph) in &glyphs {
                glyf.extend(true_type_glyph(&glyphs, glyph));
                loca.extend(long(glyf.len()));
            }
            let mut maxp = words(&[1, 0, count, 64, 8, 64, 8, 2]);
            maxp.resize(32, 0);
            tables.extend([(b"glyf", glyf), (b"loca", loca), (b"maxp", maxp)]);
            [0, 1, 0, 0]
        }
        Outlines::Cff => {
            tables.push((b"CFF ", cff(&glyphs)));
            tables.push((b"maxp", words(&[0, 0x5000, count])));
            *b"OTTO"
        }
    };
    tables.sort_by_key(|(tag, _)| **tag);

    let mut out = version.to_vec();
    out.extend(words(&[tables.len() as i32, 0, 0, 0]));
    let mut offset = 12 + 16 * tables.len();
    for (tag, table) in &tables {
        out.extend(*tag);
        out.extend(long(0)); // no checksum; nothing reads it
        out.extend(long(offset));
        out.extend(long(table.len()));
        offset += table.len().next_multiple_of(4);
    }
    for (_, table) in &tables {
        out.extend(table);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}
