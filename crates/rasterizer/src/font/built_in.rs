//! The built-in typefaces, drawn in the weight and width that text asks for.

use super::*;
use rust_motion_typeface::Style;

/// Font source that names the built-in typeface.
pub(super) const BUILT_IN_FONT: &str = "<bundled:RustMotionSans>";
const PREFIX: &str = "<bundled:";
const REGULAR_WEIGHT: u16 = 400;

/// Fonts of recently used styles and texts. An animated weight uses a new one for every frame.
const CACHED_FONTS: usize = 128;

/// How a built-in font is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BuiltIn {
    style: Style,
    /// The font source names the weight, so the weight of the text does not count.
    fixed_weight: bool,
}

#[derive(PartialEq, Eq)]
struct Key {
    font: BuiltIn,
    /// The text that a Hangul font is for, or `None` for the text font.
    hangul: Option<String>,
}

fn cached(key: Key, bytes: impl FnOnce() -> Vec<u8>) -> Arc<LoadedFont> {
    static FONTS: Mutex<VecDeque<(Key, Arc<LoadedFont>)>> = Mutex::new(VecDeque::new());
    let mut fonts = FONTS.lock().expect("built-in font cache lock poisoned");
    let entry = match fonts.iter().position(|(known, _)| *known == key) {
        Some(index) => fonts.remove(index).expect("the index is valid"),
        None => {
            let mut font = LoadedFont::from_bytes(bytes()).expect("the generated font is valid");
            font.built_in = Some(key.font);
            (key, Arc::new(font))
        }
    };
    let font = entry.1.clone();
    fonts.push_front(entry);
    fonts.truncate(CACHED_FONTS);
    font
}

fn text_font(font: BuiltIn) -> Arc<LoadedFont> {
    let key = Key { font, hangul: None };
    cached(key, || rust_motion_typeface::text_font(font.style))
}

/// The regular built-in Latin, Greek and Cyrillic font.
pub(super) fn regular_font() -> Arc<LoadedFont> {
    text_font(BuiltIn {
        style: Style::REGULAR,
        fixed_weight: false,
    })
}

/// A font source for the built-in typeface in a width from 60 to 140 percent and a weight from
/// 100 to 900. Without a weight it follows the weight of the text.
pub fn built_in_font_source(weight: Option<u16>, width: u16) -> Result<String, RasterError> {
    Style::new(weight.unwrap_or(REGULAR_WEIGHT), width)
        .map_err(|error| RasterError::Scene(error.to_string()))?;
    let name = BUILT_IN_FONT.trim_end_matches('>');
    Ok(match weight {
        Some(weight) => format!("{name}?weight={weight}&width={width}>"),
        None => format!("{name}?width={width}>"),
    })
}

/// Whether a font source names a built-in font instead of a file.
pub(super) fn is_built_in(source: &str) -> bool {
    source.starts_with(PREFIX)
}

/// The font for a source that [`is_built_in`], such as
/// `<bundled:RustMotionSans?weight=700&width=90>`.
pub(super) fn from_source(source: &str) -> Result<Arc<LoadedFont>, String> {
    let (mut weight, mut width) = (None, 100);
    let parameters = source
        .trim_end_matches('>')
        .split_once('?')
        .map_or("", |(_, parameters)| parameters);
    for parameter in parameters.split('&').filter(|part| !part.is_empty()) {
        let (name, value) = parameter.split_once('=').unwrap_or((parameter, ""));
        let number = || {
            let number = value.parse::<u16>();
            number.map_err(|_| format!("font {name} must be a whole number, not '{value}'"))
        };
        match name {
            "weight" => weight = Some(number()?),
            "width" => width = number()?,
            _ => {
                return Err(format!(
                    "unknown font parameter '{name}'; expected weight or width"
                ))
            }
        }
    }
    let style = Style::new(weight.unwrap_or(REGULAR_WEIGHT), width);
    Ok(text_font(BuiltIn {
        style: style.map_err(|error| error.to_string())?,
        fixed_weight: weight.is_some(),
    }))
}

/// `font` in the weight of the text, for built-in fonts that follow it.
pub(super) fn in_weight(font: Arc<LoadedFont>, weight: u16) -> Arc<LoadedFont> {
    match font.built_in {
        Some(built_in) if !built_in.fixed_weight && built_in.style.weight() != weight => {
            text_font(with_weight(built_in, weight))
        }
        _ => font,
    }
}

fn with_weight(font: BuiltIn, weight: u16) -> BuiltIn {
    let style = Style::new(weight, font.style.width()).expect("the weight is in range");
    BuiltIn { style, ..font }
}

/// The nearest weight that the built-in typefaces have. Zero stands for no weight at all.
pub(super) fn supported_weight(weight: u16) -> u16 {
    let range = Style::WEIGHTS;
    match weight {
        0 => REGULAR_WEIGHT,
        _ => weight.clamp(*range.start(), *range.end()),
    }
}

/// The built-in Hangul and symbol font with the characters of `text`, to go with `fonts`.
///
/// Drawing every syllable takes much longer than drawing those of one text.
pub(super) fn hangul_font(text: &str, fonts: &[Arc<LoadedFont>], weight: u16) -> Arc<LoadedFont> {
    let regular = BuiltIn {
        style: Style::REGULAR,
        fixed_weight: false,
    };
    let companion = fonts.iter().find_map(|font| font.built_in);
    let font = companion.unwrap_or_else(|| with_weight(regular, weight));
    let characters: String = text
        .chars()
        .filter(|&character| rust_motion_typeface::covers(character))
        .collect();
    let bytes = || rust_motion_typeface::fallback_font_for(font.style, &characters);
    let key = Key {
        font,
        hangul: Some(characters.clone()),
    };
    cached(key, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_name_a_weight_and_a_width() {
        let style = |source: &str| from_source(source).unwrap().built_in.unwrap();
        let bold = style("<bundled:RustMotionSans?weight=700&width=90>");
        assert_eq!((bold.style.weight(), bold.style.width()), (700, 90));
        assert!(bold.fixed_weight);
        let narrow = style(&built_in_font_source(None, 80).unwrap());
        assert_eq!((narrow.style.weight(), narrow.style.width()), (400, 80));
        assert!(!narrow.fixed_weight);
        assert_eq!(style(BUILT_IN_FONT).style, Style::REGULAR);
    }

    #[test]
    fn wrong_parameters_are_errors() {
        for (source, message) in [
            ("<bundled:RustMotionSans?weight=950>", "between 100 and 900"),
            ("<bundled:RustMotionSans?width=20>", "between 60 and 140"),
            ("<bundled:RustMotionSans?weight=bold>", "whole number"),
            (
                "<bundled:RustMotionSans?slant=10>",
                "unknown font parameter",
            ),
        ] {
            let error = from_source(source).err().expect(source);
            assert!(error.contains(message), "{error}");
        }
        assert!(built_in_font_source(Some(50), 100).is_err());
    }

    #[test]
    fn the_cache_does_not_grow_without_end() {
        for weight in 100..=100 + 2 * CACHED_FONTS as u16 {
            in_weight(regular_font(), weight);
        }
        // An evicted font is drawn again.
        assert!(in_weight(regular_font(), 100).built_in.is_some());
    }
}
