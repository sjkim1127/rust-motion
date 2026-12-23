//! Weight and width of the built-in typefaces.

use std::fmt;

/// How heavy and how wide a typeface is drawn.
///
/// The weight is a number from 100 to 900 as in CSS: 400 is regular and 700 is bold. The width is
/// a percentage of the normal width from 60 to 140.
///
/// The weight does not change how much room a character takes, so text keeps its line breaks when
/// it becomes bold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Style {
    weight: u16,
    width: u16,
}

/// A weight or width outside the range of [`Style`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleError {
    Weight(u16),
    Width(u16),
}

impl fmt::Display for StyleError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let (name, value, range) = match self {
            Self::Weight(value) => ("weight", value, Style::WEIGHTS),
            Self::Width(value) => ("width", value, Style::WIDTHS),
        };
        let (low, high) = (range.start(), range.end());
        write!(
            f,
            "font {name} must be between {low} and {high}, not {value}"
        )
    }
}

impl std::error::Error for StyleError {}

/// Thickness of vertical and horizontal strokes at some weights. Horizontal strokes are thinner,
/// so both look equally heavy, and more so in heavy letters, which would fill up otherwise.
const THICKNESS: [(f64, f64, f64); 4] = [
    (100.0, 24.0, 22.0),
    (400.0, REGULAR_STEM, REGULAR_BAR),
    (700.0, 126.0, 100.0),
    (900.0, 158.0, 118.0),
];
pub(crate) const REGULAR_STEM: f64 = 80.0;
pub(crate) const REGULAR_BAR: f64 = 70.0;

impl Style {
    pub const WEIGHTS: std::ops::RangeInclusive<u16> = 100..=900;
    pub const WIDTHS: std::ops::RangeInclusive<u16> = 60..=140;
    pub const REGULAR: Self = Self {
        weight: 400,
        width: 100,
    };

    pub fn new(weight: u16, width: u16) -> Result<Self, StyleError> {
        if !Self::WEIGHTS.contains(&weight) {
            return Err(StyleError::Weight(weight));
        }
        if !Self::WIDTHS.contains(&width) {
            return Err(StyleError::Width(width));
        }
        Ok(Self { weight, width })
    }

    pub fn weight(self) -> u16 {
        self.weight
    }

    /// Percentage of the normal width.
    pub fn width(self) -> u16 {
        self.width
    }

    /// Factor from the normal width to this one.
    pub(crate) fn stretch(self) -> f64 {
        f64::from(self.width) / 100.0
    }

    /// Thickness of vertical and horizontal strokes.
    pub(crate) fn thickness(self) -> (f64, f64) {
        let weight = f64::from(self.weight);
        let segment = THICKNESS
            .windows(2)
            .find(|pair| weight <= pair[1].0)
            .unwrap_or(&THICKNESS[THICKNESS.len() - 2..]);
        let ((w0, stem0, bar0), (w1, stem1, bar1)) = (segment[0], segment[1]);
        let t = (weight - w0) / (w1 - w0);
        // Narrow letters have less room for their stems.
        let stem = (stem0 + (stem1 - stem0) * t) * (0.6 + 0.4 * self.stretch());
        (stem, bar0 + (bar1 - bar0) * t)
    }
}

impl Default for Style {
    fn default() -> Self {
        Self::REGULAR
    }
}
