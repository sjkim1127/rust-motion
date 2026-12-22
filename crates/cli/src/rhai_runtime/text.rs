//! Scene builder methods for plain and boxed text.

use super::*;

/// Keys of a text style map that select the face, not an effect.
const FACE_KEYS: [&str; 3] = ["font", "bold", "weight"];

const EFFECT_KEYS: [&str; 6] = [
    "stroke_color",
    "stroke_width",
    "shadow_color",
    "shadow_x",
    "shadow_y",
    "shadow_blur",
];

/// Outline and drop shadow parsed from a script's style map.
pub(super) struct TextEffects {
    /// Outline color and its visible width in pixels.
    stroke: Option<(Color, f32)>,
    shadow: Option<SceneShadow>,
}

impl TextEffects {
    /// Parse `style`, rejecting keys that are neither effects nor in `extra`.
    pub(super) fn from_map(style: &Map, extra: &[&str]) -> RhaiResult<Self> {
        if let Some(key) = style
            .keys()
            .find(|key| !EFFECT_KEYS.contains(&key.as_str()) && !extra.contains(&key.as_str()))
        {
            let allowed: Vec<&str> = extra.iter().chain(&EFFECT_KEYS).copied().collect();
            return Err(runtime_error(format!(
                "unknown text style key '{key}'; expected one of {}",
                allowed.join(", ")
            )));
        }
        let stroke = if style.contains_key("stroke_color") || style.contains_key("stroke_width") {
            let width = style_number(style, "stroke_width", 2.0)?;
            if width < 0.0 {
                return Err(runtime_error("stroke_width must not be negative".into()));
            }
            Some((style_color(style, "stroke_color")?, width))
        } else {
            None
        };
        let shadow = if EFFECT_KEYS
            .iter()
            .any(|key| key.starts_with("shadow_") && style.contains_key(*key))
        {
            let blur_sigma = style_number(style, "shadow_blur", 0.0)?;
            if !(0.0..=100.0).contains(&blur_sigma) {
                return Err(runtime_error(
                    "shadow_blur must be between 0 and 100".into(),
                ));
            }
            Some(SceneShadow {
                offset_x: style_number(style, "shadow_x", 2.0)?,
                offset_y: style_number(style, "shadow_y", 2.0)?,
                blur_sigma,
                color: style_color(style, "shadow_color")?,
            })
        } else {
            None
        };
        Ok(Self { stroke, shadow })
    }
}

fn style_number(style: &Map, key: &str, default: f32) -> RhaiResult<f32> {
    style
        .get(key)
        .map_or(Ok(default), |value| dynamic_to_finite_f32(value, key))
}

/// Read a color from the style map, defaulting to black.
fn style_color(style: &Map, key: &str) -> RhaiResult<Color> {
    match style.get(key) {
        None => Ok(Color::BLACK),
        Some(value) => parse_color(
            &value
                .clone()
                .into_string()
                .map_err(|_| runtime_error(format!("{key} must be a color string")))?,
        ),
    }
}

/// Read a whole number such as a font weight.
fn whole_number(value: &Dynamic, name: &str) -> RhaiResult<u16> {
    // Animated values are fractions.
    let number = dynamic_to_finite_f32(value, name)?.round();
    if !(0.0..=f32::from(u16::MAX)).contains(&number) {
        return Err(runtime_error(format!("{name} is out of range: {number}")));
    }
    Ok(number as u16)
}

/// The weight that the `weight` or `bold` key of a style map asks for.
fn text_weight(style: &Map) -> RhaiResult<u16> {
    match (style.get("weight"), style.get("bold")) {
        (Some(_), Some(_)) => Err(runtime_error(
            "a text style takes either weight or bold, not both".into(),
        )),
        (Some(value), None) => {
            let weight = whole_number(value, "weight")?;
            if !(100..=900).contains(&weight) {
                return Err(runtime_error(format!(
                    "weight must be between 100 and 900, not {weight}"
                )));
            }
            Ok(weight)
        }
        (None, Some(value)) => match value.as_bool() {
            Ok(bold) => Ok(if bold { 700 } else { 400 }),
            Err(_) => Err(runtime_error("bold must be true or false".into())),
        },
        (None, None) => Ok(400),
    }
}

/// `typeface(#{ weight, width })`: the built-in typeface as a font path.
pub(super) fn typeface(style: &Map) -> RhaiResult<ImmutableString> {
    if let Some(key) = style
        .keys()
        .find(|key| !["weight", "width"].contains(&key.as_str()))
    {
        return Err(runtime_error(format!(
            "unknown typeface key '{key}'; expected weight or width"
        )));
    }
    let number = |key: &str| {
        let value = style.get(key);
        value.map(|value| whole_number(value, key)).transpose()
    };
    built_in_font_source(number("weight")?, number("width")?.unwrap_or(100))
        .map(Into::into)
        .map_err(|error| runtime_error(error.to_string()))
}

/// Parse a Rhai font argument: a path string or an array of ordered fallback paths.
pub(super) fn parse_font_sources(
    value: &Dynamic,
    context: &str,
    allow_empty: bool,
) -> RhaiResult<Vec<String>> {
    if let Ok(path) = value.clone().into_string() {
        let path = path.trim();
        if path.is_empty() {
            if allow_empty {
                return Ok(Vec::new());
            }
            return Err(runtime_error(format!(
                "{context}: font source path must not be empty"
            )));
        }
        return Ok(vec![path.to_string()]);
    }
    if let Ok(items) = value.clone().into_array() {
        let mut sources = Vec::with_capacity(items.len());
        for (index, item) in items.into_iter().enumerate() {
            let path = item.into_string().map_err(|_| {
                runtime_error(format!(
                    "{context}: font list entry {index} must be a path string"
                ))
            })?;
            let path = path.trim();
            if path.is_empty() {
                return Err(runtime_error(format!(
                    "{context}: font list entry {index} must not be empty"
                )));
            }
            sources.push(path.to_string());
        }
        if sources.is_empty() && !allow_empty {
            return Err(runtime_error(format!(
                "{context}: font list must not be empty"
            )));
        }
        return Ok(sources);
    }
    Err(runtime_error(format!(
        "{context}: font must be a path string or an array of path strings"
    )))
}

pub(super) fn measure_text_map(
    security: &MediaSecurityPolicy,
    content: &str,
    font_size: FLOAT,
    font_sources: &[String],
) -> RhaiResult<Map> {
    let metrics = measure_text_line_with_policy(
        content,
        finite_f32("font size", font_size)?,
        font_sources,
        security,
    )
    .map_err(|error| runtime_error(format!("failed to measure text: {error}")))?;
    Ok([
        ("width", metrics.width),
        ("height", metrics.ascent + metrics.descent),
        ("ascent", metrics.ascent),
        ("descent", metrics.descent),
    ]
    .into_iter()
    .map(|(key, value)| (key.into(), Dynamic::from(FLOAT::from(value))))
    .collect())
}

impl SceneBuilder {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn text_styled(
        &mut self,
        security: &MediaSecurityPolicy,
        x: FLOAT,
        y: FLOAT,
        content: ImmutableString,
        font_size: FLOAT,
        color: &str,
        style: Map,
    ) -> RhaiResult<()> {
        let effects = TextEffects::from_map(&style, &FACE_KEYS)?;
        let font_weight = text_weight(&style)?;
        let font_sources = match style.get("font") {
            None => Vec::new(),
            Some(value) => parse_font_sources(value, "text style font", false)?,
        };
        let start = self.scene.nodes.len();
        self.push_text_with_sources(x, y, content, font_size, color, font_weight, font_sources)?;
        self.apply_text_effects(security, start, &effects)
    }

    /// Add `effects` to the text nodes pushed since `start`.
    pub(super) fn apply_text_effects(
        &mut self,
        security: &MediaSecurityPolicy,
        start: usize,
        effects: &TextEffects,
    ) -> RhaiResult<()> {
        let mut nodes = Vec::new();
        for node in self.scene.nodes.split_off(start) {
            if let (
                Some((stroke, width)),
                SceneNode::Text {
                    x,
                    y,
                    content,
                    font_size,
                    font_weight,
                    font_sources,
                    ..
                },
            ) = (effects.stroke, &node)
            {
                if width > 0.0 && *font_size > 0.0 {
                    let d = text_outline_path_with_policy(
                        content,
                        *x,
                        *y,
                        *font_size,
                        *font_weight,
                        font_sources,
                        width,
                        security,
                    )
                    .map_err(|error| runtime_error(format!("failed to outline text: {error}")))?;
                    nodes.push(SceneNode::Path {
                        d,
                        fill: Some(stroke),
                        stroke: None,
                        stroke_width: 0.0,
                        opacity: 1.0,
                    });
                }
            }
            nodes.push(node);
        }
        match &effects.shadow {
            // One layer, so a shadow never falls on a neighbouring line.
            Some(shadow) if !nodes.is_empty() => self.scene.push(SceneNode::Layer {
                opacity: 1.0,
                blend_mode: Default::default(),
                clip: None,
                mask: None,
                mask_mode: Default::default(),
                filters: Vec::new(),
                shadow: Some(shadow.clone()),
                children: nodes,
            }),
            _ => self.scene.nodes.extend(nodes),
        }
        Ok(())
    }

    pub(super) fn text(
        &mut self,
        x: FLOAT,
        y: FLOAT,
        content: ImmutableString,
        font_size: FLOAT,
        color: &str,
    ) -> RhaiResult<()> {
        self.push_text(x, y, content, font_size, color, 400)
    }

    pub(super) fn text_bold(
        &mut self,
        x: FLOAT,
        y: FLOAT,
        content: ImmutableString,
        font_size: FLOAT,
        color: &str,
    ) -> RhaiResult<()> {
        self.push_text(x, y, content, font_size, color, 700)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn text_font(
        &mut self,
        x: FLOAT,
        y: FLOAT,
        content: ImmutableString,
        font_size: FLOAT,
        color: &str,
        font_source: ImmutableString,
    ) -> RhaiResult<()> {
        let font_source = font_source.trim();
        if font_source.is_empty() {
            return Err(runtime_error("font source path must not be empty".into()));
        }
        self.push_text_with_sources(
            x,
            y,
            content,
            font_size,
            color,
            400,
            vec![font_source.to_string()],
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn text_fonts(
        &mut self,
        x: FLOAT,
        y: FLOAT,
        content: ImmutableString,
        font_size: FLOAT,
        color: &str,
        font_sources: Vec<String>,
    ) -> RhaiResult<()> {
        if font_sources.is_empty() {
            return Err(runtime_error(
                "text_fonts requires at least one font source path".into(),
            ));
        }
        let mut fonts = Vec::with_capacity(font_sources.len());
        for (index, source) in font_sources.into_iter().enumerate() {
            let trimmed = source.trim();
            if trimmed.is_empty() {
                return Err(runtime_error(format!(
                    "text_fonts font list entry {index} must not be empty"
                )));
            }
            fonts.push(trimmed.to_string());
        }
        self.push_text_with_sources(x, y, content, font_size, color, 400, fonts)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn text_box(
        &mut self,
        security: &MediaSecurityPolicy,
        x: FLOAT,
        y: FLOAT,
        width: FLOAT,
        height: FLOAT,
        content: ImmutableString,
        font_size: FLOAT,
        min_font_size: FLOAT,
        max_lines: INT,
        color: &str,
        font_sources: Vec<String>,
        align: &str,
    ) -> RhaiResult<()> {
        if max_lines <= 0 {
            return Err(runtime_error("text box max lines must be positive".into()));
        }
        let mut request = TextBox::new(
            content.into_owned(),
            finite_f32("x", x)?,
            finite_f32("y", y)?,
            finite_f32("width", width)?,
            finite_f32("height", height)?,
            finite_f32("font size", font_size)?,
        );
        request.min_font_size = finite_f32("minimum font size", min_font_size)?;
        request.max_lines = Some(max_lines as usize);
        request.horizontal_align = match align.trim().to_ascii_lowercase().as_str() {
            "left" | "start" => TextHorizontalAlign::Start,
            "center" => TextHorizontalAlign::Center,
            "right" | "end" => TextHorizontalAlign::End,
            _ => {
                return Err(runtime_error(format!(
                    "text box alignment must be start, center, or end, got '{align}'"
                )))
            }
        };
        request.overflow = TextOverflow::Ellipsis;
        request.font_sources = font_sources.clone();
        let layout = layout_text_box_with_policy(&request, security)
            .map_err(|error| runtime_error(format!("failed to layout text box: {error}")))?;
        let color = parse_color(color)?;
        for line in layout.lines {
            if line.text.is_empty() {
                continue;
            }
            self.scene.push(SceneNode::Text {
                x: line.x,
                y: line.y,
                content: line.text,
                font_size: layout.font_size,
                color,
                font_weight: 400,
                font_sources: font_sources.clone(),
            });
        }
        Ok(())
    }

    fn push_text(
        &mut self,
        x: FLOAT,
        y: FLOAT,
        content: ImmutableString,
        font_size: FLOAT,
        color: &str,
        font_weight: u16,
    ) -> RhaiResult<()> {
        self.push_text_with_sources(x, y, content, font_size, color, font_weight, Vec::new())
    }

    #[allow(clippy::too_many_arguments)]
    fn push_text_with_sources(
        &mut self,
        x: FLOAT,
        y: FLOAT,
        content: ImmutableString,
        font_size: FLOAT,
        color: &str,
        font_weight: u16,
        font_sources: Vec<String>,
    ) -> RhaiResult<()> {
        self.scene.push(SceneNode::Text {
            x: finite_f32("x", x)?,
            y: finite_f32("y", y)?,
            content: content.into_owned(),
            font_size: non_negative_f32("font size", font_size)?,
            color: parse_color(color)?,
            font_weight,
            font_sources,
        });
        Ok(())
    }
}
