//! The palette of one image: its own colours if they fit, otherwise a median cut of them with
//! ordered dithering. The dither pattern is fixed on the canvas, so it does not crawl between
//! frames the way error diffusion does.

use std::collections::{HashMap, HashSet};

/// One entry of the 256 stays free for the transparent index.
const MAX_COLOURS: usize = 255;

type Colour = [u8; 3];

/// The 8x8 Bayer threshold matrix.
#[rustfmt::skip]
const BAYER: [[u8; 8]; 8] = [
    [ 0, 32,  8, 40,  2, 34, 10, 42],
    [48, 16, 56, 24, 50, 18, 58, 26],
    [12, 44,  4, 36, 14, 46,  6, 38],
    [60, 28, 52, 20, 62, 30, 54, 22],
    [ 3, 35, 11, 43,  1, 33,  9, 41],
    [51, 19, 59, 27, 49, 17, 57, 25],
    [15, 47,  7, 39, 13, 45,  5, 37],
    [63, 31, 55, 23, 61, 29, 53, 21],
];

/// Whether pixels of these colours can all be stored exactly.
pub(crate) fn fits(mut pixels: impl Iterator<Item = Colour>) -> bool {
    let mut colours = HashSet::new();
    pixels.all(|pixel| {
        colours.insert(pixel);
        colours.len() <= MAX_COLOURS
    })
}

pub(crate) struct Palette {
    colours: Vec<Colour>,
    /// Entries already looked up, so each distinct colour is searched once.
    nearest: HashMap<Colour, u8>,
    /// Peak-to-peak size of the dither offset: the typical step between entries.
    spread: i32,
}

impl Palette {
    /// Builds the palette for an image with these pixels.
    pub(crate) fn of(pixels: impl Iterator<Item = Colour>) -> Self {
        let mut counts: HashMap<Colour, u32> = HashMap::new();
        for pixel in pixels {
            *counts.entry(pixel).or_insert(0) += 1;
        }
        let mut counts: Vec<(Colour, u32)> = counts.into_iter().collect();
        // A `HashMap` iterates in a random order; the output must not depend on it.
        counts.sort_unstable();
        let (colours, spread) = if counts.len() <= MAX_COLOURS {
            (counts.iter().map(|&(colour, _)| colour).collect(), 0)
        } else {
            let colours = median_cut(&mut counts);
            let spread = spread(&colours);
            (colours, spread)
        };
        let nearest = colours.iter().copied().zip(0..=u8::MAX).collect();
        Self {
            colours,
            nearest,
            spread,
        }
    }

    pub(crate) fn colours(&self) -> &[Colour] {
        &self.colours
    }

    /// Whether `colour` is an entry, so that a pixel of it is shown exactly.
    pub(crate) fn holds(&self, colour: Colour) -> bool {
        self.nearest
            .get(&colour)
            .is_some_and(|&index| self.colours[usize::from(index)] == colour)
    }

    /// The entry that stands for `colour` at canvas position `x`, `y`.
    pub(crate) fn index(&mut self, colour: Colour, x: usize, y: usize) -> u8 {
        // A colour the palette holds is used as it is, so flat areas stay flat.
        if let Some(&index) = self.nearest.get(&colour) {
            if self.colours[usize::from(index)] == colour {
                return index;
            }
        }
        // The matrix as an offset between -spread/2 and +spread/2.
        let threshold = i32::from(BAYER[y % 8][x % 8]) * 2 - 63;
        let offset = threshold * self.spread / 128;
        let colour = colour.map(|channel| (i32::from(channel) + offset).clamp(0, 255) as u8);
        let colours = &self.colours;
        *self
            .nearest
            .entry(colour)
            .or_insert_with(|| nearest(colours, colour))
    }
}

fn distance(a: Colour, b: Colour) -> u32 {
    (0..3)
        .map(|channel| u32::from(a[channel].abs_diff(b[channel])).pow(2))
        .sum()
}

fn nearest(colours: &[Colour], colour: Colour) -> u8 {
    let mut best = (u32::MAX, 0);
    for (index, &candidate) in colours.iter().enumerate() {
        let distance = distance(candidate, colour);
        if distance < best.0 {
            best = (distance, index as u8);
        }
    }
    best.1
}

/// The mean distance from each entry to its closest neighbour, per channel.
fn spread(colours: &[Colour]) -> i32 {
    let total: f64 = colours
        .iter()
        .enumerate()
        .map(|(index, &colour)| {
            colours
                .iter()
                .enumerate()
                .filter(|&(other, _)| other != index)
                .map(|(_, &other)| distance(colour, other))
                .min()
                .map_or(0.0, |closest| f64::from(closest).sqrt())
        })
        .sum();
    (total / colours.len().max(1) as f64).round() as i32
}

/// A run of `counts` that will become one palette entry.
struct Cube {
    start: usize,
    end: usize,
    /// The channel with the widest range.
    channel: usize,
    /// Pixels times that range: the cube with the most to gain is split next.
    score: u64,
}

impl Cube {
    fn new(counts: &[(Colour, u32)], start: usize, end: usize) -> Self {
        let (mut low, mut high) = ([u8::MAX; 3], [0; 3]);
        let mut pixels = 0u64;
        for &(colour, count) in &counts[start..end] {
            for channel in 0..3 {
                low[channel] = low[channel].min(colour[channel]);
                high[channel] = high[channel].max(colour[channel]);
            }
            pixels += u64::from(count);
        }
        let channel = (0..3)
            .max_by_key(|&channel| high[channel] - low[channel])
            .unwrap_or(0);
        let score = pixels * u64::from(high[channel] - low[channel]);
        Self {
            start,
            end,
            channel,
            score,
        }
    }
}

/// Splits the colours at the median pixel until there is one group per palette entry.
fn median_cut(counts: &mut [(Colour, u32)]) -> Vec<Colour> {
    let mut cubes = vec![Cube::new(counts, 0, counts.len())];
    while cubes.len() < MAX_COLOURS {
        // A cube of one colour has no range, so its score is zero.
        let Some(widest) = (0..cubes.len())
            .filter(|&cube| cubes[cube].score > 0)
            .max_by_key(|&cube| cubes[cube].score)
        else {
            break;
        };
        let Cube {
            start,
            end,
            channel,
            ..
        } = cubes[widest];
        let group = &mut counts[start..end];
        group.sort_unstable_by_key(|&(colour, _)| (colour[channel], colour));
        let total: u64 = group.iter().map(|&(_, count)| u64::from(count)).sum();
        let mut below = 0;
        let median = group
            .iter()
            .position(|&(_, count)| {
                below += u64::from(count);
                below * 2 >= total
            })
            .unwrap_or(0);
        let split = start + (median + 1).min(group.len() - 1);
        cubes[widest] = Cube::new(counts, start, split);
        cubes.push(Cube::new(counts, split, end));
    }
    cubes
        .iter()
        .map(|cube| mean(&counts[cube.start..cube.end]))
        .collect()
}

fn mean(counts: &[(Colour, u32)]) -> Colour {
    let mut sum = [0u64; 3];
    let mut pixels = 0u64;
    for &(colour, count) in counts {
        for channel in 0..3 {
            sum[channel] += u64::from(colour[channel]) * u64::from(count);
        }
        pixels += u64::from(count);
    }
    sum.map(|channel| ((channel + pixels / 2) / pixels.max(1)) as u8)
}
