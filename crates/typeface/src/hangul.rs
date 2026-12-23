//! Hangul letters and the rules that compose them into syllables.
//!
//! A syllable is an initial consonant, a vowel and an optional final consonant. The shape of the
//! vowel decides the layout: a vertical vowel stands to the right of the initial, a horizontal
//! one lies under it, and a compound vowel does both.

use crate::outline::{Cubic, Outline, Vec2};
use crate::style::{REGULAR_BAR, REGULAR_STEM};
use crate::Glyph;

/// Initial consonants in Unicode order.
const INITIALS: [char; 19] = [
    'ㄱ', 'ㄲ', 'ㄴ', 'ㄷ', 'ㄸ', 'ㄹ', 'ㅁ', 'ㅂ', 'ㅃ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅉ', 'ㅊ', 'ㅋ',
    'ㅌ', 'ㅍ', 'ㅎ',
];
/// Final consonants in Unicode order, after "no final".
const FINALS: [char; 27] = [
    'ㄱ', 'ㄲ', 'ㄳ', 'ㄴ', 'ㄵ', 'ㄶ', 'ㄷ', 'ㄹ', 'ㄺ', 'ㄻ', 'ㄼ', 'ㄽ', 'ㄾ', 'ㄿ', 'ㅀ', 'ㅁ',
    'ㅂ', 'ㅄ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅊ', 'ㅋ', 'ㅌ', 'ㅍ', 'ㅎ',
];
const VOWEL_COUNT: usize = 21;
/// Slots per vowel: no final, then each final.
const FINAL_SLOTS: usize = FINALS.len() + 1;

const SYLLABLES: std::ops::RangeInclusive<char> = '가'..='힣';
/// Hangul Compatibility Jamo, used for letters on their own such as ㅋㅋ and ㅠㅠ.
const LETTERS: std::ops::RangeInclusive<char> = 'ㄱ'..='ㅣ';
const LETTER_VOWELS: char = 'ㅏ';
/// Conjoining letters. Text shaping joins them into syllables when the font has both.
const CONJOINING_INITIALS: char = '\u{1100}';
const CONJOINING_VOWELS: char = '\u{1161}';
const CONJOINING_FINALS: char = '\u{11A8}';

const ADVANCE: f64 = 900.0;
/// The square that syllables fill.
const LEFT: f64 = 44.0;
const WIDTH: f64 = ADVANCE - 2.0 * LEFT;
const BOTTOM: f64 = -95.0;
const HEIGHT: f64 = 860.0;

pub(crate) fn covers(character: char) -> bool {
    SYLLABLES.contains(&character) || LETTERS.contains(&character) || conjoining(character)
}

fn conjoining(character: char) -> bool {
    let within = |first: char, count: usize| {
        (first as u32..first as u32 + count as u32).contains(&(character as u32))
    };
    within(CONJOINING_INITIALS, INITIALS.len())
        || within(CONJOINING_VOWELS, VOWEL_COUNT)
        || within(CONJOINING_FINALS, FINALS.len())
}

/// The character `index` places after `first`.
fn after(first: char, index: usize) -> char {
    char::from_u32(first as u32 + index as u32).expect("Hangul code points are valid")
}

/// Syllables made up by the conjoining letters in `text`.
pub(crate) fn composed(text: &str) -> impl Iterator<Item = char> + '_ {
    let index = |character: Option<char>, first: char, count: usize| {
        let index = (character? as usize).checked_sub(first as usize)?;
        (index < count).then_some(index)
    };
    text.char_indices().filter_map(move |(start, _)| {
        let mut letters = text[start..].chars();
        let initial = index(letters.next(), CONJOINING_INITIALS, INITIALS.len())?;
        let vowel = index(letters.next(), CONJOINING_VOWELS, VOWEL_COUNT)?;
        let last = index(letters.next(), CONJOINING_FINALS, FINALS.len());
        let slot = (initial * VOWEL_COUNT + vowel) * FINAL_SLOTS + last.map_or(0, |i| i + 1);
        Some(after(*SYLLABLES.start(), slot))
    })
}

/// Glyphs of the characters that are `wanted`.
pub(crate) fn glyphs(
    stem: f64,
    bar: f64,
    wanted: &dyn Fn(char) -> bool,
) -> impl Iterator<Item = Glyph> + '_ {
    let syllables = SYLLABLES.enumerate().filter(|&(_, c)| wanted(c));
    let syllables = syllables.map(move |(index, character)| {
        let vowel = Vowel::from_index(index / FINAL_SLOTS % VOWEL_COUNT);
        let initial = INITIALS[index / (FINAL_SLOTS * VOWEL_COUNT)];
        let last = (index % FINAL_SLOTS).checked_sub(1).map(|i| FINALS[i]);
        (character, syllable(initial, vowel, last, stem, bar))
    });
    let consonant = move |(character, letter)| (character, lone_consonant(letter, stem, bar));
    let vowel = move |(character, index)| {
        let vowel = Vowel::from_index(index);
        (character, lone_vowel(vowel, stem, bar))
    };
    let initials = INITIALS.into_iter().enumerate();
    let finals = FINALS.into_iter().enumerate();
    let consonants = (LETTERS.take_while(|&c| c < LETTER_VOWELS).map(|c| (c, c)))
        .chain(initials.map(|(i, letter)| (after(CONJOINING_INITIALS, i), letter)))
        .chain(finals.map(|(i, letter)| (after(CONJOINING_FINALS, i), letter)));
    let vowels = (0..VOWEL_COUNT)
        .flat_map(|i| [LETTER_VOWELS, CONJOINING_VOWELS].map(|first| (after(first, i), i)));
    syllables
        .chain(consonants.filter(|&(c, _)| wanted(c)).map(consonant))
        .chain(vowels.filter(|&(c, _)| wanted(c)).map(vowel))
        .map(|(character, outline)| Glyph {
            character,
            advance: ADVANCE as u16,
            outline,
        })
}

// ------------------------------------------------------------------ consonants

/// One stroke of a consonant. Coordinates run from 0 to 1 between the centre lines of the
/// outermost strokes, with y growing upwards.
enum Stroke {
    /// Horizontal bar: x0, x1, y.
    Bar(f64, f64, f64),
    /// Vertical post: x, y0, y1.
    Post(f64, f64, f64),
    /// Ring: x0, y0, x1, y1.
    Ring(f64, f64, f64, f64),
    Curve(Cubic),
}
use Stroke::{Bar, Curve, Post, Ring};

/// How many bars are stacked and how many posts stand side by side. Strokes get thinner when
/// that many of them do not fit.
struct Consonant {
    strokes: Vec<Stroke>,
    bars: f64,
    posts: f64,
}

/// The two halves of a double or compound consonant.
fn halves(letter: char) -> Option<(char, char)> {
    Some(match letter {
        'ㄲ' => ('ㄱ', 'ㄱ'),
        'ㄸ' => ('ㄷ', 'ㄷ'),
        'ㅃ' => ('ㅂ', 'ㅂ'),
        'ㅆ' => ('ㅅ', 'ㅅ'),
        'ㅉ' => ('ㅈ', 'ㅈ'),
        'ㄳ' => ('ㄱ', 'ㅅ'),
        'ㄵ' => ('ㄴ', 'ㅈ'),
        'ㄶ' => ('ㄴ', 'ㅎ'),
        'ㄺ' => ('ㄹ', 'ㄱ'),
        'ㄻ' => ('ㄹ', 'ㅁ'),
        'ㄼ' => ('ㄹ', 'ㅂ'),
        'ㄽ' => ('ㄹ', 'ㅅ'),
        'ㄾ' => ('ㄹ', 'ㅌ'),
        'ㄿ' => ('ㄹ', 'ㅍ'),
        'ㅀ' => ('ㄹ', 'ㅎ'),
        'ㅄ' => ('ㅂ', 'ㅅ'),
        _ => return None,
    })
}

/// The two legs of ㅅ, scaled to the given height. ㅈ and ㅊ hang them from a bar.
fn legs(top: f64) -> [Stroke; 2] {
    let y = |v: f64| v * top;
    [
        Curve([
            (0.5, y(1.04)),
            (0.5, y(0.60)),
            (0.30, y(0.20)),
            (-0.02, y(-0.02)),
        ]),
        Curve([
            (0.5, y(0.74)),
            (0.56, y(0.46)),
            (0.76, y(0.16)),
            (1.02, y(-0.02)),
        ]),
    ]
}

/// `slanted` bends the leg of ㄱ and ㅋ to the left, as they are written beside a vertical vowel.
fn consonant(letter: char, slanted: bool) -> Consonant {
    let giyeok_leg = || {
        if slanted {
            Curve([(1.0, 1.0), (1.0, 0.55), (0.62, 0.18), (0.02, 0.0)])
        } else {
            Post(1.0, 0.0, 1.0)
        }
    };
    let (strokes, bars, posts) = match letter {
        'ㄱ' => (vec![Bar(0.0, 1.0, 1.0), giyeok_leg()], 1.0, 1.0),
        'ㅋ' => {
            let end = if slanted { 0.86 } else { 1.0 };
            (
                vec![Bar(0.0, 1.0, 1.0), giyeok_leg(), Bar(0.0, end, 0.54)],
                2.0,
                1.0,
            )
        }
        'ㄴ' => (vec![Post(0.0, 0.0, 1.0), Bar(0.0, 1.0, 0.0)], 1.0, 1.0),
        'ㄷ' => (
            vec![Bar(0.0, 1.0, 1.0), Post(0.0, 0.0, 1.0), Bar(0.0, 1.0, 0.0)],
            2.0,
            1.0,
        ),
        'ㅌ' => (
            vec![
                Bar(0.0, 1.0, 1.0),
                Post(0.0, 0.0, 1.0),
                Bar(0.0, 1.0, 0.0),
                Bar(0.0, 0.96, 0.5),
            ],
            3.0,
            1.0,
        ),
        'ㄹ' => (
            vec![
                Bar(0.0, 1.0, 1.0),
                Post(1.0, 0.5, 1.0),
                Bar(0.0, 1.0, 0.5),
                Post(0.0, 0.0, 0.5),
                Bar(0.0, 1.0, 0.0),
            ],
            3.0,
            2.0,
        ),
        'ㅁ' => (
            vec![
                Bar(0.0, 1.0, 1.0),
                Post(0.0, 0.0, 1.0),
                Post(1.0, 0.0, 1.0),
                Bar(0.0, 1.0, 0.0),
            ],
            2.0,
            2.0,
        ),
        'ㅂ' => (
            vec![
                Post(0.0, 0.0, 1.0),
                Post(1.0, 0.0, 1.0),
                Bar(0.0, 1.0, 0.0),
                Bar(0.0, 1.0, 0.54),
            ],
            2.6,
            2.0,
        ),
        'ㅍ' => (
            vec![
                Bar(0.0, 1.0, 1.0),
                Bar(0.0, 1.0, 0.0),
                Post(0.27, 0.0, 1.0),
                Post(0.73, 0.0, 1.0),
            ],
            2.0,
            2.6,
        ),
        'ㅅ' => (Vec::from(legs(1.0)), 1.4, 1.8),
        'ㅈ' => {
            let mut strokes = Vec::from(legs(0.98));
            strokes.push(Bar(0.04, 0.96, 1.0));
            (strokes, 2.4, 1.8)
        }
        'ㅊ' => {
            let mut strokes = Vec::from(legs(0.72));
            strokes.extend([Bar(0.04, 0.96, 0.72), Bar(0.32, 0.68, 1.0)]);
            (strokes, 3.6, 1.8)
        }
        'ㅎ' => (
            vec![
                Bar(0.32, 0.68, 1.0),
                Bar(0.0, 1.0, 0.74),
                Ring(0.1, 0.0, 0.9, 0.46),
            ],
            4.2,
            2.0,
        ),
        // ㅇ, the only letter left.
        _ => (vec![Ring(0.0, 0.0, 1.0, 1.0)], 2.0, 2.0),
    };
    Consonant {
        strokes,
        bars,
        posts,
    }
}

/// A box in font units.
#[derive(Clone, Copy)]
struct Area {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

/// Map a box given as fractions of the syllable square to font units.
fn area(x0: f64, y0: f64, x1: f64, y1: f64) -> Area {
    Area {
        x0: LEFT + x0 * WIDTH,
        y0: BOTTOM + y0 * HEIGHT,
        x1: LEFT + x1 * WIDTH,
        y1: BOTTOM + y1 * HEIGHT,
    }
}

/// White space next to a stroke is at least this share of its thickness.
const MIN_GAP: f64 = 0.85;

/// The thickness at which `count` strokes and the gaps between them fit into `space`.
fn fit(thickness: f64, count: f64, space: f64) -> f64 {
    thickness.min(space / (count + (count - 1.0) * MIN_GAP))
}

/// Returns which share of the thickness of vertical and horizontal strokes there is room for.
fn draw_consonant(
    out: &mut Outline,
    letter: char,
    a: Area,
    slanted: bool,
    stem: f64,
    bar: f64,
) -> Vec2 {
    if let Some((first, second)) = halves(letter) {
        let gap = stem * 0.62;
        let middle = (a.x0 + a.x1) / 2.0;
        let left = draw_consonant(
            out,
            first,
            Area {
                x1: middle - gap / 2.0,
                ..a
            },
            slanted,
            stem,
            bar,
        );
        let right = draw_consonant(
            out,
            second,
            Area {
                x0: middle + gap / 2.0,
                ..a
            },
            slanted,
            stem,
            bar,
        );
        return (left.0.min(right.0), left.1.min(right.1));
    }
    let Consonant {
        strokes,
        bars,
        posts,
    } = consonant(letter, slanted);
    // Legs need more room than posts to look like legs.
    let legs = if "ㅅㅈㅊ".contains(letter) {
        0.8
    } else {
        0.0
    };
    let room = (
        fit(stem, posts + legs, a.x1 - a.x0) / stem,
        fit(bar, bars, a.y1 - a.y0) / bar,
    );
    let stem = fit(stem, posts, a.x1 - a.x0);
    let bar = fit(bar, bars, a.y1 - a.y0);
    let (half_stem, half_bar) = (stem / 2.0, bar / 2.0);
    let x = |v: f64| a.x0 + half_stem + v * (a.x1 - a.x0 - stem);
    let y = |v: f64| a.y0 + half_bar + v * (a.y1 - a.y0 - bar);
    for stroke in &strokes {
        match *stroke {
            Bar(x0, x1, at) => {
                out.rect(
                    x(x0) - half_stem,
                    y(at) - half_bar,
                    x(x1) + half_stem,
                    y(at) + half_bar,
                );
            }
            Post(at, y0, y1) => {
                out.rect(
                    x(at) - half_stem,
                    y(y0) - half_bar,
                    x(at) + half_stem,
                    y(y1) + half_bar,
                );
            }
            Ring(x0, y0, x1, y1) => out.ring(
                x(x0) - half_stem,
                y(y0) - half_bar,
                x(x1) + half_stem,
                y(y1) + half_bar,
                stem,
                bar,
            ),
            Curve(curve) => out.curve(&curve.map(|(px, py): Vec2| (x(px), y(py))), stem, bar),
        }
    }
    room
}

// ---------------------------------------------------------------------- vowels

/// The part of a vowel that lies under the initial.
#[derive(Clone, Copy, PartialEq)]
enum Flat {
    /// ㅗ and ㅛ, with this many ticks.
    Up(usize),
    /// ㅜ and ㅠ.
    Down(usize),
    /// ㅡ.
    Plain,
}

/// The part of a vowel that stands to the right of the initial.
#[derive(Clone, Copy, PartialEq)]
struct Tall {
    /// Two posts, as in ㅐ and ㅔ.
    double: bool,
    /// Ticks point left, as in ㅓ and ㅔ.
    left: bool,
    ticks: usize,
}

#[derive(Clone, Copy)]
struct Vowel {
    flat: Option<Flat>,
    tall: Option<Tall>,
}

impl Vowel {
    /// From the position in Unicode order, ㅏ to ㅣ.
    fn from_index(index: usize) -> Self {
        let tall = |double, left, ticks| {
            Some(Tall {
                double,
                left,
                ticks,
            })
        };
        let (flat, tall) = match index {
            0 => (None, tall(false, false, 1)),                 // ㅏ
            1 => (None, tall(true, false, 1)),                  // ㅐ
            2 => (None, tall(false, false, 2)),                 // ㅑ
            3 => (None, tall(true, false, 2)),                  // ㅒ
            4 => (None, tall(false, true, 1)),                  // ㅓ
            5 => (None, tall(true, true, 1)),                   // ㅔ
            6 => (None, tall(false, true, 2)),                  // ㅕ
            7 => (None, tall(true, true, 2)),                   // ㅖ
            8 => (Some(Flat::Up(1)), None),                     // ㅗ
            9 => (Some(Flat::Up(1)), tall(false, false, 1)),    // ㅘ
            10 => (Some(Flat::Up(1)), tall(true, false, 1)),    // ㅙ
            11 => (Some(Flat::Up(1)), tall(false, false, 0)),   // ㅚ
            12 => (Some(Flat::Up(2)), None),                    // ㅛ
            13 => (Some(Flat::Down(1)), None),                  // ㅜ
            14 => (Some(Flat::Down(1)), tall(false, true, 1)),  // ㅝ
            15 => (Some(Flat::Down(1)), tall(true, true, 1)),   // ㅞ
            16 => (Some(Flat::Down(1)), tall(false, false, 0)), // ㅟ
            17 => (Some(Flat::Down(2)), None),                  // ㅠ
            18 => (Some(Flat::Plain), None),                    // ㅡ
            19 => (Some(Flat::Plain), tall(false, false, 0)),   // ㅢ
            _ => (None, tall(false, false, 0)),                 // ㅣ
        };
        Self { flat, tall }
    }

    fn stroke_count(self) -> usize {
        let flat = self.flat.map_or(0, |flat| match flat {
            Flat::Up(ticks) | Flat::Down(ticks) => 1 + ticks,
            Flat::Plain => 1,
        });
        let tall = self
            .tall
            .map_or(0, |tall| 1 + usize::from(tall.double) + tall.ticks);
        flat + tall
    }
}

/// Where the posts of a tall vowel stand, as fractions of the syllable square.
struct TallPlace {
    /// Left edge of the leftmost post.
    left: f64,
    inner: f64,
    outer: f64,
}

impl TallPlace {
    fn new(tall: Tall, stem: f64) -> Self {
        let stem = stem / WIDTH;
        // A tick on the right needs room; otherwise the post is close to the edge.
        let outer = if tall.double || tall.left || tall.ticks == 0 {
            0.945 - stem
        } else {
            0.985 - stem - TICK
        };
        let inner = if tall.double {
            outer - (stem * 1.75).max(0.165)
        } else {
            outer
        };
        Self {
            left: inner,
            inner,
            outer,
        }
    }
}

/// Length of the ticks of a tall vowel.
const TICK: f64 = 0.150;

fn draw_tall(out: &mut Outline, tall: Tall, bottom: f64, crowded: bool, stem: f64, bar: f64) {
    let place = TallPlace::new(tall, stem);
    let width = stem / WIDTH;
    let mut rect = |x0: f64, y0: f64, x1: f64, y1: f64| {
        let a = area(x0, y0, x1, y1);
        out.rect(a.x0, a.y0, a.x1, a.y1);
    };
    rect(place.outer, bottom, place.outer + width, 1.0);
    if tall.double {
        rect(place.inner, bottom + 0.02, place.inner + width, 0.985);
    }
    let half_bar = bar / HEIGHT / 2.0;
    let middle = bottom + (1.0 - bottom) * 0.52;
    let spread = ((1.0 - bottom) * 0.105).max(half_bar * 1.9);
    let heights: &[f64] = match tall.ticks {
        0 => &[],
        1 => &[middle],
        _ => &[middle - spread, middle + spread],
    };
    for &y in heights {
        let (x0, x1) = match (tall.left, tall.double) {
            (true, _) => (
                place.inner - if crowded { TICK * 0.72 } else { TICK },
                place.inner,
            ),
            (false, true) => (place.inner, place.outer),
            (false, false) => (place.outer, place.outer + width + TICK),
        };
        rect(x0, y - half_bar, x1, y + half_bar);
    }
}

fn draw_flat(
    out: &mut Outline,
    flat: Flat,
    x0: f64,
    x1: f64,
    y: f64,
    tick: f64,
    stem: f64,
    bar: f64,
) {
    let half_bar = bar / HEIGHT / 2.0;
    let mut rect = |x0: f64, y0: f64, x1: f64, y1: f64| {
        let a = area(x0, y0, x1, y1);
        out.rect(a.x0, a.y0, a.x1, a.y1);
    };
    rect(x0, y - half_bar, x1, y + half_bar);
    let (ticks, end) = match flat {
        Flat::Up(ticks) => (ticks, y + half_bar + tick),
        Flat::Down(ticks) => (ticks, y - half_bar - tick),
        Flat::Plain => return,
    };
    let middle = (x0 + x1) / 2.0;
    let half_stem = stem / WIDTH / 2.0;
    let spread = (x1 - x0) * 0.155;
    let positions: &[f64] = if ticks == 1 {
        &[middle]
    } else {
        &[middle - spread, middle + spread]
    };
    for &x in positions {
        rect(x - half_stem, y.min(end), x + half_stem, y.max(end));
    }
}

// ------------------------------------------------------------------- syllables

/// How many strokes a consonant puts into its box, as a measure of how dark it looks.
fn stroke_count(letter: char) -> usize {
    match halves(letter) {
        Some((first, second)) => stroke_count(first) + stroke_count(second),
        None => consonant(letter, false).strokes.len(),
    }
}

/// Syllables have less room than Latin letters. They take this share of the extra thickness of a
/// heavy pen, and crowded ones between that and the smaller share.
const HEAVY_SHARE: f64 = 0.86;
const CROWDED_SHARE: f64 = 0.68;
/// A heavy syllable is crowded when its consonants have room for less than this share of the
/// thickness of the vowel strokes.
const MIN_ROOM: f64 = 0.74;

fn syllable(initial: char, vowel: Vowel, last: Option<char>, stem: f64, bar: f64) -> Outline {
    let share = |thickness: f64, regular: f64, share: f64| {
        thickness.min(regular + (thickness - regular).max(0.0) * share)
    };
    let least = (
        share(stem, REGULAR_STEM, CROWDED_SHARE),
        share(bar, REGULAR_BAR, CROWDED_SHARE),
    );
    let mut stem = share(stem, REGULAR_STEM, HEAVY_SHARE);
    let mut bar = share(bar, REGULAR_BAR, HEAVY_SHARE);
    loop {
        let (out, room) = compose(initial, vowel, last, stem, bar);
        // Thin consonants look weak next to a heavy vowel, so make the whole syllable lighter
        // until they match.
        let (thin_stem, thin_bar) = (
            room.0 < MIN_ROOM && stem > least.0,
            room.1 < MIN_ROOM && bar > least.1,
        );
        if !thin_stem && !thin_bar {
            return out;
        }
        if thin_stem {
            stem = (stem * 0.94).max(least.0);
        }
        if thin_bar {
            bar = (bar * 0.94).max(least.1);
        }
    }
}

/// Draw a syllable. Also returns which share of the thickness of vertical and horizontal strokes
/// its consonants have room for.
fn compose(
    initial: char,
    vowel: Vowel,
    last: Option<char>,
    stem: f64,
    bar: f64,
) -> (Outline, Vec2) {
    let mut out = Outline::default();
    // Crowded syllables use thinner strokes, so they look as dark as simple ones.
    let strokes = stroke_count(initial) + vowel.stroke_count() + last.map_or(0, stroke_count);
    let weight = (1.06 - 0.022 * strokes as f64).clamp(0.70, 1.0);
    let (stem, bar) = (stem * weight, bar * weight);
    let (width, height) = (stem / WIDTH, bar / HEIGHT);

    // Space between the parts of the syllable.
    let gap = 0.055;
    let has_final = last.is_some();
    let posts_from = vowel.tall.map(|tall| TallPlace::new(tall, stem).left);

    let initial_area = if let Some(flat) = vowel.flat {
        let right = posts_from.map_or(1.0, |x| x - gap * 0.8);
        let compound = vowel.tall.is_some();
        let tick = match (has_final, compound) {
            (false, false) => 0.155,
            (false, true) => 0.115,
            (true, _) => 0.075,
        };
        // Centre of the bar.
        let y = match (flat, has_final) {
            (Flat::Up(_), false) if compound => 0.155,
            (Flat::Up(_), false) => 0.095 + height / 2.0,
            (Flat::Plain, false) => 0.140 + height / 2.0,
            (Flat::Down(_), false) => 0.045 + tick + height / 2.0 + 0.07,
            (Flat::Up(_) | Flat::Plain, true) => 0.385 + height / 2.0,
            (Flat::Down(_), true) => 0.385 + tick + height / 2.0,
        };
        let down = if matches!(flat, Flat::Down(_)) && !has_final {
            tick + 0.07
        } else {
            tick
        };
        draw_flat(&mut out, flat, 0.01, right - 0.01, y, down, stem, bar);
        let top_of_vowel = y
            + height / 2.0
            + if matches!(flat, Flat::Up(_)) {
                tick
            } else {
                0.0
            };
        // A tick may touch the initial, but a bar needs air.
        let air = if matches!(flat, Flat::Up(_)) {
            0.0
        } else {
            gap
        };
        let (x0, x1) = if compound {
            (0.05, right - 0.05)
        } else {
            (0.14, 0.86)
        };
        area(x0, top_of_vowel + air, x1, 0.955)
    } else {
        let left_tick = vowel.tall.is_some_and(|tall| tall.left);
        let edge = posts_from.unwrap_or(1.0) - if left_tick { TICK * 0.80 } else { 0.0 };
        if has_final {
            area(0.05, 0.465, edge - gap * 1.7, 0.950)
        } else {
            area(0.05, 0.165, edge - gap * 1.7, 0.880)
        }
    };
    if let Some(tall) = vowel.tall {
        let bottom = if has_final { 0.375 } else { 0.0 };
        draw_tall(&mut out, tall, bottom, vowel.flat.is_some(), stem, bar);
    }
    let mut room = draw_consonant(
        &mut out,
        initial,
        initial_area,
        vowel.flat.is_none(),
        stem,
        bar,
    );
    if let Some(last) = last {
        let right = match vowel.tall {
            Some(tall) => TallPlace::new(tall, stem).outer + width,
            None => 0.86,
        };
        let below = draw_consonant(
            &mut out,
            last,
            area(0.14, 0.0, right, 0.320),
            false,
            stem,
            bar,
        );
        room = (room.0.min(below.0), room.1.min(below.1));
    }
    (out, room)
}

fn lone_consonant(letter: char, stem: f64, bar: f64) -> Outline {
    let mut out = Outline::default();
    draw_consonant(
        &mut out,
        letter,
        area(0.10, 0.10, 0.90, 0.88),
        false,
        stem,
        bar,
    );
    out
}

fn lone_vowel(vowel: Vowel, stem: f64, bar: f64) -> Outline {
    let mut out = Outline::default();
    if let Some(flat) = vowel.flat {
        let right = vowel
            .tall
            .map_or(1.0, |tall| TallPlace::new(tall, stem).left - 0.045);
        let y = if matches!(flat, Flat::Down(_)) {
            0.52
        } else {
            0.30
        };
        draw_flat(&mut out, flat, 0.0, right, y, 0.28, stem, bar);
    }
    if let Some(tall) = vowel.tall {
        draw_tall(&mut out, tall, 0.0, vowel.flat.is_some(), stem, bar);
        if vowel.flat.is_none() {
            out.centre(ADVANCE / 2.0);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strokes_get_thinner_only_when_they_do_not_fit() {
        assert_eq!(fit(80.0, 3.0, 1000.0), 80.0);
        let thin = fit(80.0, 3.0, 200.0);
        assert!(thin < 80.0);
        assert!((3.0 * thin + 2.0 * thin * MIN_GAP - 200.0).abs() < 1e-9);
    }

    #[test]
    fn every_consonant_has_strokes() {
        for letter in INITIALS.into_iter().chain(FINALS) {
            assert!(stroke_count(letter) > 0, "{letter}");
        }
    }

    #[test]
    fn letters_and_syllables_are_covered() {
        for character in [
            '가', '힣', '뷁', 'ㅋ', 'ㅠ', '\u{1100}', '\u{1175}', '\u{11C2}',
        ] {
            assert!(covers(character), "{character}");
        }
        for character in ['A', '\u{1113}', '\u{11A7}', '\u{D7A4}', '中', 'あ'] {
            assert!(!covers(character), "{character}");
        }
    }
}
