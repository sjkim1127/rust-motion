//! Font cache: discovery, loading, glyph-run shaping data and the rasterized-bitmap caches.

use super::*;
#[cfg(feature = "gpu")]
use std::sync::atomic::AtomicU32;
use std::sync::atomic::{AtomicBool, Ordering};

/// Platform-specific font search paths, in preference order.
#[cfg(target_os = "macos")]
pub(super) const FONT_SEARCH_PATHS: &[&str] = &[
    "/System/Library/Fonts/Supplemental/Arial.ttf",
    "/System/Library/Fonts/Supplemental/Verdana.ttf",
    "/System/Library/Fonts/Supplemental/Georgia.ttf",
    "/System/Library/Fonts/SFNS.ttf",
];

#[cfg(target_os = "linux")]
pub(super) const FONT_SEARCH_PATHS: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
];

#[cfg(target_os = "windows")]
pub(super) const FONT_SEARCH_PATHS: &[&str] = &[
    "C:\\Windows\\Fonts\\arial.ttf",
    "C:\\Windows\\Fonts\\segoeui.ttf",
    "C:\\Windows\\Fonts\\calibri.ttf",
];

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub(super) const FONT_SEARCH_PATHS: &[&str] = &[];

enum DefaultFonts {
    /// Built-in default font generated lazily on first text shaping/rendering
    /// so non-text backends do not pay TTF synthesis and parsing at startup.
    LazyBuiltIn(OnceLock<Vec<Arc<LoadedFont>>>),
    Loaded(Vec<Arc<LoadedFont>>),
}

impl DefaultFonts {
    fn is_loaded(&self) -> bool {
        match self {
            Self::LazyBuiltIn(_) => true,
            Self::Loaded(fonts) => !fonts.is_empty(),
        }
    }

    fn get(&self) -> &[Arc<LoadedFont>] {
        match self {
            Self::LazyBuiltIn(cell) => cell.get_or_init(|| vec![built_in::regular_font()]),
            Self::Loaded(fonts) => fonts,
        }
    }
}

/// A loaded, ready-to-use font.
pub struct FontCache {
    fonts: DefaultFonts,
    path: Option<String>,
    assets: Mutex<HashMap<String, Arc<LoadedFont>>>,
    pub(super) rasterized: Mutex<HashMap<TextRasterKey, Arc<RenderedText>>>,
    /// Allocated lazily so pure vector/image backends do not pay the 4 MiB atlas cost.
    atlas: OnceLock<Mutex<TextAtlas>>,
    #[cfg(feature = "gpu")]
    atlas_max_dimension: AtomicU32,
    /// Restricts which font files `font_sources` may read.
    security: MediaSecurityPolicy,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub(super) struct TextRasterKey {
    text: String,
    font_size_bits: u32,
    font_weight: u16,
    sources: Vec<String>,
}

pub(crate) struct LoadedFont {
    pub(crate) raster: FontVec,
    /// Set for fonts that Rust Motion draws itself.
    pub(super) built_in: Option<BuiltIn>,
}

pub(super) struct ShapedGlyph {
    pub(super) font: Arc<LoadedFont>,
    pub(super) glyph: ab_glyph::Glyph,
}

/// Pixels by which synthetic bold thickens glyphs to the right and downwards.
///
/// The built-in fonts have real weights and never use it.
pub fn synthetic_bold_radius(font_weight: u16) -> u32 {
    if font_weight <= 400 {
        return 0;
    }
    u32::from(font_weight - 400).div_ceil(200).min(3)
}

/// Whether no font in the chain has a glyph for a visible character.
fn has_missing_glyph(text: &str, fonts: &[Arc<LoadedFont>]) -> bool {
    text.chars()
        .filter(|&ch| {
            !(ch.is_control()
                || ch.is_whitespace()
                || matches!(ch, '\u{200B}'..='\u{200F}' | '\u{FE00}'..='\u{FE0F}')
                || crate::emoji::is_emoji_char(ch))
        })
        .any(|ch| fonts.iter().all(|font| font.raster.glyph_id(ch).0 == 0))
}

/// Say once per process why text renders as empty boxes.
fn warn_missing_glyph(text: &str, fonts: &[Arc<LoadedFont>]) {
    static WARNED: AtomicBool = AtomicBool::new(false);
    if !WARNED.load(Ordering::Relaxed)
        && has_missing_glyph(text, fonts)
        && !WARNED.swap(true, Ordering::Relaxed)
    {
        tracing::warn!(
            text = %text.chars().take(40).collect::<String>(),
            "no loaded font has some of these characters, so they render as empty boxes; \
             the built-in fonts cover Latin, Greek, Cyrillic, Hangul and a few symbols. Pass \
             a font chain with the missing characters to text_fonts/text_box \
             or set RUST_MOTION_FONT_PATH to a list of fallback fonts"
        );
    }
}

pub(super) fn apply_synthetic_bold(pixels: &mut [u8], width: u32, height: u32, weight: u16) {
    let radius = synthetic_bold_radius(weight).max(1);
    let original = pixels.to_vec();
    for y in 0..height {
        for x in 0..width {
            let mut coverage = 0u8;
            for dy in 0..=radius {
                for dx in 0..=radius {
                    let sx = x.saturating_sub(dx);
                    let sy = y.saturating_sub(dy);
                    coverage = coverage.max(original[(sy * width + sx) as usize]);
                }
            }
            pixels[(y * width + x) as usize] = coverage;
        }
    }
}

impl LoadedFont {
    /// Pixel scale at which one em equals `font_size` pixels.
    ///
    /// `ab_glyph::PxScale` is the *line height* (ascent - descent) in pixels, not the em
    /// size, so `PxScale::from(font_size)` draws glyphs smaller than `font_size` while the
    /// shaper advances (`font_size / units_per_em`) stay em-based, which spreads letters.
    pub(crate) fn em_scale(&self, font_size: f32) -> PxScale {
        // Not `Font::pt_to_px_scale`: that also applies a 96/72 dpi factor.
        match self.raster.units_per_em() {
            Some(units_per_em) if units_per_em > 0.0 => {
                PxScale::from(font_size * self.raster.height_unscaled() / units_per_em)
            }
            _ => PxScale::from(font_size),
        }
    }

    pub(super) fn from_bytes(bytes: Vec<u8>) -> Result<Self, FontDataError> {
        let decoded = super::webfont::decode_webfont(bytes)?;
        let raster = FontVec::try_from_vec(decoded).map_err(FontDataError::InvalidFont)?;
        Ok(Self {
            raster,
            built_in: None,
        })
    }
}

#[derive(Debug)]
pub(crate) struct FontLoadError {
    pub path: String,
    pub reason: String,
    /// The source was refused by the media security policy.
    pub security_violation: bool,
}

impl FontLoadError {
    pub(super) fn new(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            reason: reason.into(),
            security_violation: false,
        }
    }
}

/// Whether `text` has characters that only the built-in Hangul font can draw.
fn needs_hangul_font(text: &str, fonts: &[Arc<LoadedFont>]) -> bool {
    use crate::text_layout::font_resolver::grapheme_supported;
    // Most text has no such character, so check that before looking at the fonts.
    text.chars().any(rust_motion_typeface::covers)
        && text.graphemes(true).any(|grapheme| {
            grapheme.chars().any(rust_motion_typeface::covers)
                && !crate::emoji::is_emoji_grapheme(grapheme)
                && !fonts
                    .iter()
                    .any(|font| grapheme_supported(&font.raster, grapheme))
        })
}

/// Split a `RUST_MOTION_FONT_PATH` value into path entries.
///
/// `:` and `;` are both accepted as separators. A colon directly after a single leading ASCII
/// letter is treated as a Windows drive prefix (`C:\fonts\a.ttf`) rather than a separator.
pub(super) fn split_font_path_list(raw: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut current = String::new();
    for character in raw.chars() {
        let drive_prefix = current.len() == 1 && current.as_bytes()[0].is_ascii_alphabetic();
        let separator = character == ';' || (character == ':' && !drive_prefix);
        if separator {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                paths.push(trimmed.to_string());
            }
            current.clear();
        } else {
            current.push(character);
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        paths.push(trimmed.to_string());
    }
    paths
}

impl From<FontLoadError> for RasterError {
    fn from(error: FontLoadError) -> Self {
        let FontLoadError {
            path,
            reason,
            security_violation,
        } = error;
        if security_violation {
            Self::SecurityViolation { path, reason }
        } else {
            Self::FontAsset { path, reason }
        }
    }
}

impl FontCache {
    /// Load a font using a three-step priority order:
    ///
    /// 1. `RUST_MOTION_FONT_PATH` env var — one path or a separator-separated list of fallback
    ///    fonts (`:` on Unix, `;` on Windows; both are accepted where unambiguous).
    /// 2. Platform system font search paths
    /// 3. The built-in typeface — always succeeds
    ///
    /// This method never returns a cache with `is_loaded() == false`.
    pub fn load() -> Self {
        // Step 1: environment-variable override (single path or fallback chain)
        if let Ok(raw) = std::env::var("RUST_MOTION_FONT_PATH") {
            let raw = raw.trim();
            if !raw.is_empty() {
                if let Some(cache) = Self::load_override_paths(raw) {
                    return cache;
                }
            }
        }

        // Step 2: optional system font search if explicitly opted in
        if std::env::var("RUST_MOTION_USE_SYSTEM_FONTS")
            .map(|v| v == "1" || v == "true")
            .unwrap_or(false)
        {
            for path in FONT_SEARCH_PATHS {
                if let Ok(bytes) = std::fs::read(path) {
                    if let Ok(font) = LoadedFont::from_bytes(bytes) {
                        tracing::debug!(font_path = %path, "Loaded system font");
                        return Self::with_default_fonts(
                            DefaultFonts::Loaded(vec![Arc::new(font)]),
                            Some(path.to_string()),
                        );
                    }
                }
            }
        }

        // Step 3: built-in typeface — guarantees deterministic cross-platform typography
        tracing::debug!("Using the built-in typeface as deterministic default font");
        Self::bundled()
    }

    fn with_default_fonts(fonts: DefaultFonts, path: Option<String>) -> Self {
        Self {
            fonts,
            path,
            assets: Mutex::new(HashMap::new()),
            rasterized: Mutex::new(HashMap::new()),
            atlas: OnceLock::new(),
            #[cfg(feature = "gpu")]
            atlas_max_dimension: AtomicU32::new(2048),
            security: MediaSecurityPolicy::default(),
        }
    }

    fn atlas(&self) -> &Mutex<TextAtlas> {
        self.atlas.get_or_init(|| {
            #[cfg_attr(not(feature = "gpu"), allow(unused_mut))]
            let mut atlas = TextAtlas::new(2048, 2048);
            #[cfg(feature = "gpu")]
            {
                atlas.set_max_dimension(self.atlas_max_dimension.load(Ordering::Relaxed));
            }
            Mutex::new(atlas)
        })
    }

    /// Load the fonts named by a `RUST_MOTION_FONT_PATH` value as an ordered fallback chain.
    ///
    /// Invalid entries are logged and skipped; returns `None` when no entry could be loaded so
    /// `load()` can continue with the system-font opt-in or the bundled fallback.
    fn load_override_paths(raw: &str) -> Option<Self> {
        // A single path that contains a separator character keeps working.
        let paths = if std::path::Path::new(raw).is_file() {
            vec![raw.to_string()]
        } else {
            split_font_path_list(raw)
        };
        let mut fonts = Vec::new();
        for path in &paths {
            let result = std::fs::metadata(path)
                .and_then(|metadata| {
                    if !metadata.is_file() {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "font source is not a regular file",
                        ));
                    }
                    if metadata.len() > MAX_FONT_BYTES {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!("font exceeds the {MAX_FONT_BYTES} byte safety limit"),
                        ));
                    }
                    std::fs::read(path)
                })
                .and_then(|bytes| {
                    LoadedFont::from_bytes(bytes)
                        .map_err(|error| std::io::Error::other(error.to_string()))
                });
            match result {
                Ok(font) => fonts.push(Arc::new(font)),
                Err(error) => tracing::warn!(
                    font_path = %path,
                    %error,
                    "RUST_MOTION_FONT_PATH entry could not be loaded; skipping"
                ),
            }
        }
        if fonts.is_empty() {
            tracing::warn!(
                font_path = %raw,
                "RUST_MOTION_FONT_PATH could not be loaded, falling back"
            );
            return None;
        }
        tracing::info!(
            font_path = %raw,
            font_count = fonts.len(),
            "Loaded fonts from RUST_MOTION_FONT_PATH"
        );
        Some(Self::with_default_fonts(
            DefaultFonts::Loaded(fonts),
            Some(raw.to_string()),
        ))
    }

    /// Return a `FontCache` loaded with the built-in typeface.
    ///
    /// Unlike [`Self::load`], this skips env-var and system-font discovery and
    /// directly uses the font drawn by the binary itself. Useful for tests that
    /// need a deterministic font independent of the host machine.
    pub fn bundled() -> Self {
        Self::with_default_fonts(
            DefaultFonts::LazyBuiltIn(OnceLock::new()),
            Some(BUILT_IN_FONT.into()),
        )
    }

    /// Create a FontCache with no font loaded (for tests that verify tofu-box rendering).
    pub fn headless() -> Self {
        Self::with_default_fonts(DefaultFonts::Loaded(Vec::new()), None)
    }

    pub fn is_loaded(&self) -> bool {
        self.fonts.is_loaded()
    }

    pub fn font_path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    /// Restrict file-based font sources to `security`.
    ///
    /// Fonts and glyph bitmaps cached under the previous policy are discarded,
    /// including fonts registered by name.
    pub(crate) fn set_security_policy(&mut self, security: MediaSecurityPolicy) {
        self.security = security;
        self.assets
            .get_mut()
            .expect("font cache lock poisoned")
            .clear();
        self.rasterized
            .get_mut()
            .expect("font raster cache lock poisoned")
            .clear();
        if let Some(atlas) = self.atlas.get_mut() {
            atlas.get_mut().expect("text atlas lock poisoned").clear();
        }
    }

    /// Register a font from raw bytes under a named key/family.
    pub fn register_font_bytes(&self, name: &str, bytes: Vec<u8>) -> Result<(), RasterError> {
        if bytes.len() as u64 > MAX_FONT_BYTES {
            return Err(RasterError::Scene(format!(
                "font '{name}' exceeds the {MAX_FONT_BYTES} byte safety limit"
            )));
        }
        let loaded = LoadedFont::from_bytes(bytes)
            .map_err(|e| RasterError::Scene(format!("failed to parse font '{name}': {e}")))?;
        self.assets
            .lock()
            .expect("font cache lock poisoned")
            .insert(name.to_string(), Arc::new(loaded));
        self.rasterized
            .lock()
            .expect("font raster cache lock poisoned")
            .clear();
        if let Some(atlas) = self.atlas.get() {
            atlas.lock().expect("text atlas lock poisoned").clear();
        }
        Ok(())
    }

    /// Load and register a font from a local file path into the cache.
    pub fn register_font_from_path(
        &self,
        name: &str,
        path: &std::path::Path,
    ) -> Result<(), RasterError> {
        let bytes = std::fs::read(path).map_err(|e| {
            RasterError::Scene(format!(
                "failed to read font from '{}': {e}",
                path.display()
            ))
        })?;
        self.register_font_bytes(name, bytes)
    }

    #[allow(dead_code)]
    pub(crate) fn text_atlas_snapshot(&self) -> TextAtlasSnapshot {
        self.atlas()
            .lock()
            .expect("text atlas lock poisoned")
            .snapshot()
    }

    #[allow(dead_code)]
    pub(crate) fn take_text_atlas_snapshot(&self) -> TextAtlasSnapshot {
        self.atlas()
            .lock()
            .expect("text atlas lock poisoned")
            .take_snapshot()
    }

    /// Reset the text atlas if it ran out of packing space. Returns whether a
    /// reset happened; only call between frames.
    #[cfg(feature = "gpu")]
    pub(crate) fn reset_exhausted_text_atlas(&self) -> bool {
        self.atlas.get().is_some_and(|atlas| {
            atlas
                .lock()
                .expect("text atlas lock poisoned")
                .reset_if_exhausted()
        })
    }

    /// Grow the text atlas if it ran out of packing space. Returns whether it
    /// grew; only call between frames.
    #[cfg(feature = "gpu")]
    pub(crate) fn grow_exhausted_text_atlas(&self) -> bool {
        self.atlas.get().is_some_and(|atlas| {
            atlas
                .lock()
                .expect("text atlas lock poisoned")
                .grow_if_exhausted()
        })
    }

    /// Let the text atlas grow up to `max_dimension` pixels on a side.
    #[cfg(feature = "gpu")]
    pub(crate) fn set_text_atlas_max_dimension(&self, max_dimension: u32) {
        self.atlas_max_dimension
            .store(max_dimension, Ordering::Relaxed);
        if let Some(atlas) = self.atlas.get() {
            atlas
                .lock()
                .expect("text atlas lock poisoned")
                .set_max_dimension(max_dimension);
        }
    }

    #[allow(dead_code)]
    pub(crate) fn text_atlas_entry(&self, key: &str) -> Option<AtlasEntry> {
        self.atlas
            .get()?
            .lock()
            .expect("text atlas lock poisoned")
            .entry(key)
    }

    /// Rasterize text with ordered explicit local fonts followed by the system fallback.
    #[allow(dead_code)]
    pub(crate) fn rasterize(
        &self,
        text: &str,
        font_size: f32,
        sources: &[String],
    ) -> Result<Option<RenderedText>, FontLoadError> {
        self.rasterize_with_weight(text, font_size, 400, sources)
    }

    /// Rasterize text using a CSS-like numeric font weight.
    ///
    /// The built-in fonts are drawn in that weight. Font assets are not
    /// variable-font aware yet, so weights heavier than regular use
    /// deterministic synthetic coverage expansion for them. Keeping the
    /// weight in both caches is important: regular and bold text must never
    /// alias the same atlas entry.
    pub(crate) fn rasterize_with_weight(
        &self,
        text: &str,
        font_size: f32,
        font_weight: u16,
        sources: &[String],
    ) -> Result<Option<RenderedText>, FontLoadError> {
        let key = TextRasterKey {
            text: text.to_string(),
            font_size_bits: font_size.to_bits(),
            font_weight,
            sources: sources.to_vec(),
        };
        if let Some(cached) = self
            .rasterized
            .lock()
            .expect("font raster cache lock poisoned")
            .get(&key)
            .cloned()
        {
            let rendered = (*cached).clone();
            let atlas_key = format!(
                "{}:{}:{}:{:?}",
                key.text, key.font_size_bits, key.font_weight, key.sources
            );
            let mut atlas = self.atlas().lock().expect("text atlas lock poisoned");
            if atlas.entry(&atlas_key).is_none() {
                let _ = atlas.insert(
                    atlas_key,
                    &rendered.pixels,
                    rendered.width,
                    rendered.height,
                    rendered.baseline,
                );
            }
            return Ok(Some(rendered));
        }
        let rendered = self.rasterize_uncached(text, font_size, font_weight, sources)?;
        if let Some(rendered) = rendered.as_ref() {
            let atlas_key = format!(
                "{}:{}:{}:{:?}",
                key.text, key.font_size_bits, key.font_weight, key.sources
            );
            let _ = self
                .atlas()
                .lock()
                .expect("text atlas lock poisoned")
                .insert(
                    atlas_key,
                    &rendered.pixels,
                    rendered.width,
                    rendered.height,
                    rendered.baseline,
                );
            self.rasterized
                .lock()
                .expect("font raster cache lock poisoned")
                .insert(key, Arc::new(rendered.clone()));
        }
        Ok(rendered)
    }

    fn rasterize_uncached(
        &self,
        text: &str,
        font_size: f32,
        font_weight: u16,
        sources: &[String],
    ) -> Result<Option<RenderedText>, FontLoadError> {
        let fonts = self.font_chain_for_weight(text, font_weight, sources)?;
        if fonts.is_empty() {
            return Ok(None);
        }
        warn_missing_glyph(text, &fonts);
        let metric_ascent = fonts
            .iter()
            .map(|font| font.raster.as_scaled(font.em_scale(font_size)).ascent())
            .fold(0.0_f32, f32::max)
            .ceil();
        let metric_descent = fonts
            .iter()
            .map(|font| -font.raster.as_scaled(font.em_scale(font_size)).descent())
            .fold(0.0_f32, f32::max)
            .ceil();
        let (mut glyphs, advance) = shape_runs(text, font_size, &fonts)?;
        let mut left = 0.0_f32;
        let mut right = advance.max(0.0);
        let mut top = -metric_ascent;
        let mut bottom = metric_descent;
        for glyph in &glyphs {
            if let Some(outlined) = glyph.font.raster.outline_glyph(glyph.glyph.clone()) {
                let bounds = outlined.px_bounds();
                left = left.min(bounds.min.x.floor());
                right = right.max(bounds.max.x.ceil());
                top = top.min(bounds.min.y.floor());
                bottom = bottom.max(bounds.max.y.ceil());
            }
        }
        let horizontal_shift = -left;
        for glyph in &mut glyphs {
            glyph.glyph.position.x += horizontal_shift;
        }
        let total_width = (right - left).ceil().max(0.0) as u32;
        let total_height = (bottom - top).ceil().max(0.0) as u32;
        let baseline = (-top).ceil().max(0.0) as u32;

        if total_width == 0 || total_height == 0 {
            return Ok(Some(RenderedText {
                pixels: vec![],
                width: 0,
                height: 0,
                baseline,
            }));
        }

        let mut pixels = vec![0u8; (total_width * total_height) as usize];

        let draw = |glyph: &ShapedGlyph, pixels: &mut [u8]| {
            if let Some(outlined) = glyph.font.raster.outline_glyph(glyph.glyph.clone()) {
                let bounds = outlined.px_bounds();
                let gx = bounds.min.x.floor() as i32;
                let gy = bounds.min.y.floor() as i32 + baseline as i32;

                outlined.draw(|rx, ry, coverage| {
                    let px = gx + rx as i32;
                    let py = gy + ry as i32;
                    if px >= 0 && py >= 0 {
                        let px = px as u32;
                        let py = py as u32;
                        if px < total_width && py < total_height {
                            let idx = (py * total_width + px) as usize;
                            // Accumulate coverage (clamp to 255)
                            let existing = pixels[idx] as f32 / 255.0;
                            let blended = (existing + coverage * (1.0 - existing)).min(1.0);
                            pixels[idx] = (blended * 255.0) as u8;
                        }
                    }
                });
            }
        };
        // Glyphs that are drawn in their weight come after the ones that need synthetic bold.
        let (own, loaded): (Vec<_>, Vec<_>) = glyphs
            .iter()
            .partition(|glyph| glyph.font.built_in.is_some());
        for glyph in &loaded {
            draw(glyph, &mut pixels);
        }
        if font_weight > 400 && !loaded.is_empty() {
            apply_synthetic_bold(&mut pixels, total_width, total_height, font_weight);
        }
        for glyph in &own {
            draw(glyph, &mut pixels);
        }

        Ok(Some(RenderedText {
            pixels,
            width: total_width,
            height: total_height,
            baseline,
        }))
    }

    /// The font chain for drawing or measuring `text`: the explicit `sources`, the default
    /// fonts, and the built-in Hangul font when `text` has characters that none of them has.
    ///
    /// The Hangul font is left out otherwise, because line metrics are taken over the whole
    /// chain and text that does not need it must not change.
    pub(crate) fn font_chain_for(
        &self,
        text: &str,
        sources: &[String],
    ) -> Result<Vec<Arc<LoadedFont>>, FontLoadError> {
        self.font_chain_for_weight(text, 400, sources)
    }

    /// [`Self::font_chain_for`] with the built-in fonts in a CSS-like numeric weight.
    ///
    /// The built-in fonts give a character the same width in every weight, so the regular chain is
    /// enough for measuring.
    pub(crate) fn font_chain_for_weight(
        &self,
        text: &str,
        font_weight: u16,
        sources: &[String],
    ) -> Result<Vec<Arc<LoadedFont>>, FontLoadError> {
        let weight = built_in::supported_weight(font_weight);
        let mut fonts: Vec<_> = self
            .font_chain(sources)?
            .into_iter()
            .map(|font| built_in::in_weight(font, weight))
            .collect();
        // A cache without default fonts draws only what `sources` can draw.
        if self.fonts.is_loaded() && needs_hangul_font(text, &fonts) {
            fonts.push(built_in::hangul_font(text, &fonts, weight));
        }
        Ok(fonts)
    }

    /// The explicit `sources` followed by the default fonts.
    pub(crate) fn font_chain(
        &self,
        sources: &[String],
    ) -> Result<Vec<Arc<LoadedFont>>, FontLoadError> {
        let default_fonts = if self.fonts.is_loaded() {
            self.fonts.get()
        } else {
            &[]
        };
        let mut fonts = Vec::with_capacity(sources.len() + default_fonts.len());
        for source in sources {
            fonts.push(self.load_asset(source)?);
        }
        fonts.extend(default_fonts.iter().cloned());
        Ok(fonts)
    }

    fn load_asset(&self, source: &str) -> Result<Arc<LoadedFont>, FontLoadError> {
        let source = source.trim();
        let path = source.strip_prefix("file://").unwrap_or(source);
        if path.is_empty() {
            return Err(FontLoadError::new(
                source,
                "font source path must not be empty",
            ));
        }
        if built_in::is_built_in(path) {
            return built_in::from_source(path).map_err(|error| FontLoadError::new(source, error));
        }
        if source.contains("://") && !source.starts_with("file://") {
            return Err(FontLoadError::new(
                source,
                "remote font sources are not supported by native rendering",
            ));
        }
        if let Some(font) = self
            .assets
            .lock()
            .expect("font cache lock poisoned")
            .get(path)
            .cloned()
        {
            return Ok(font);
        }

        // Only a restrictive policy resolves the path first; the file that
        // passed the check is then the one that gets read.
        let file = match &self.security {
            MediaSecurityPolicy::Permissive => PathBuf::from(path),
            policy => permitted_font_file(source, policy)?,
        };

        let metadata = std::fs::metadata(&file)
            .map_err(|error| FontLoadError::new(source, error.to_string()))?;
        if !metadata.is_file() {
            return Err(FontLoadError::new(
                source,
                "font source is not a regular file",
            ));
        }
        if metadata.len() > MAX_FONT_BYTES {
            return Err(FontLoadError::new(
                source,
                format!("font exceeds the {MAX_FONT_BYTES} byte safety limit"),
            ));
        }
        let bytes =
            std::fs::read(&file).map_err(|error| FontLoadError::new(source, error.to_string()))?;
        let font = Arc::new(LoadedFont::from_bytes(bytes).map_err(|error| {
            FontLoadError::new(source, format!("unsupported or invalid font data: {error}"))
        })?);
        self.assets
            .lock()
            .expect("font cache lock poisoned")
            .insert(path.into(), font.clone());
        Ok(font)
    }

    #[cfg(test)]
    pub(super) fn asset_count(&self) -> usize {
        self.assets.lock().expect("font cache lock poisoned").len()
    }
}

/// Check a file-based font source against `policy` and return the file to read.
pub(super) fn permitted_font_file(
    source: &str,
    policy: &MediaSecurityPolicy,
) -> Result<PathBuf, FontLoadError> {
    policy.validate_path(source).map_err(|error| match error {
        RasterError::SecurityViolation { path, reason } => FontLoadError {
            path,
            reason,
            security_violation: true,
        },
        other => FontLoadError::new(source, other.to_string()),
    })
}

pub(super) static TEXT_LAYOUT_FONT_CACHE: OnceLock<FontCache> = OnceLock::new();

/// Rasterized text as a greyscale coverage map.
#[derive(Debug, Clone)]
pub struct RenderedText {
    /// Single-channel (alpha coverage) pixel data, row-major.
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Row index of the baseline within the pixel buffer.
    pub baseline: u32,
}

#[cfg(test)]
mod missing_glyph_tests {
    use super::*;

    #[test]
    fn bundled_font_reports_hangul_as_missing() {
        let fonts = FontCache::bundled().font_chain(&[]).expect("bundled font");
        assert!(has_missing_glyph("한글", &fonts));
        assert!(!has_missing_glyph("Latin, \n\u{200D}👍", &fonts));
    }

    fn fixture(name: &str) -> String {
        format!("{}/tests/fonts/{name}", env!("CARGO_MANIFEST_DIR"))
    }

    fn latin_fixture() -> String {
        fixture("latin.ttf")
    }

    #[test]
    fn font_path_list_splits_colon_and_semicolon_with_drive_letters() {
        assert_eq!(
            split_font_path_list("/fonts/a.ttf:/fonts/b.ttf"),
            vec!["/fonts/a.ttf", "/fonts/b.ttf"]
        );
        assert_eq!(
            split_font_path_list(" /fonts/a.ttf ; /fonts/b.ttf "),
            vec!["/fonts/a.ttf", "/fonts/b.ttf"]
        );
        assert_eq!(
            split_font_path_list("C:\\fonts\\a.ttf;D:\\fonts\\b.ttf"),
            vec!["C:\\fonts\\a.ttf", "D:\\fonts\\b.ttf"]
        );
        assert!(split_font_path_list("  ").is_empty());
    }

    #[test]
    fn override_path_with_a_separator_in_its_name_is_one_font() {
        let directory =
            std::env::temp_dir().join(format!("rust_motion_font;path_{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let font = directory.join("font.ttf");
        std::fs::copy(latin_fixture(), &font).unwrap();
        let cache = FontCache::load_override_paths(font.to_str().unwrap());
        std::fs::remove_dir_all(&directory).unwrap();
        assert_eq!(
            cache.expect("single font").font_chain(&[]).unwrap().len(),
            1
        );
    }

    #[test]
    fn override_path_chain_falls_back_per_glyph_in_order() {
        let chain = format!("{}:{}", latin_fixture(), fixture("hangul-slanted.ttf"));
        let cache = FontCache::load_override_paths(&chain).expect("font chain from env value");
        assert!(cache.is_loaded());
        let fonts = cache.font_chain(&[]).expect("default chain");
        assert_eq!(fonts.len(), 2);
        assert!(!has_missing_glyph("Hello 한글테스트→★", &fonts));
        assert!(fonts[0].raster.glyph_id('H').0 != 0);
        assert!(fonts[1].raster.glyph_id('한').0 != 0);
        let rendered = cache
            .rasterize("Hello 한글테스트→★", 32.0, &[])
            .unwrap()
            .unwrap();
        assert!(rendered.width > 0 && rendered.height > 0);
        assert!(rendered.pixels.iter().any(|coverage| *coverage > 0));

        let reverse = format!("{}:{}", fixture("hangul-slanted.ttf"), latin_fixture());
        let reversed = FontCache::load_override_paths(&reverse).expect("reversed chain");
        let reversed_fonts = reversed.font_chain(&[]).unwrap();
        assert!(!has_missing_glyph("Hello 한글테스트→★", &reversed_fonts));

        let bundled = FontCache::bundled();
        assert!(has_missing_glyph("한글", &bundled.font_chain(&[]).unwrap()));
    }

    #[test]
    fn default_fonts_draw_hangul_and_symbols_without_a_font_file() {
        let cache = FontCache::bundled();
        for text in [
            "안녕하세요",
            "ㅋㅋ ㅠㅠ",
            "Rust 모션 ✓ → ▶ ♪",
            "\u{1112}\u{1161}\u{11AB}",
        ] {
            let fonts = cache.font_chain_for(text, &[]).unwrap();
            assert_eq!(fonts.len(), 2, "{text}");
            assert!(!has_missing_glyph(text, &fonts), "{text}");
        }
        // Different syllables must not all render as the same box.
        let pixels = |text| cache.rasterize(text, 48.0, &[]).unwrap().unwrap().pixels;
        assert_ne!(pixels("각"), pixels("힣"));
        // Conjoining letters render as the syllable they spell.
        assert_eq!(
            pixels("한글"),
            pixels("\u{1112}\u{1161}\u{11AB}\u{1100}\u{1173}\u{11AF}")
        );
    }

    #[test]
    fn text_the_loaded_fonts_can_draw_keeps_its_font_chain() {
        let cache = FontCache::bundled();
        for text in ["", "Rust Motion 1.3", "Ελλάδα Привет", "🚀 ❤️", "日本語"]
        {
            assert_eq!(cache.font_chain_for(text, &[]).unwrap().len(), 1, "{text}");
        }
        // The user's font wins, also for decomposed syllables it has only in composed form.
        let korean = [fixture("hangul-slanted.ttf")];
        for text in ["한글", "\u{1112}\u{1161}\u{11AB}\u{1100}\u{1173}\u{11AF}"] {
            assert_eq!(
                cache.font_chain_for(text, &korean).unwrap().len(),
                2,
                "{text}"
            );
        }
        // It fills only the gaps of that font.
        assert_eq!(cache.font_chain_for("한글 뷁", &korean).unwrap().len(), 3);
    }

    #[test]
    fn explicit_and_env_chains_combine_in_order() {
        let korean = fixture("hangul-slanted.ttf");
        let cache = FontCache::load_override_paths(&latin_fixture()).expect("latin default");
        let fonts = cache
            .font_chain(std::slice::from_ref(&korean))
            .expect("combined chain");
        assert_eq!(fonts.len(), 2);
        assert!(fonts[0].raster.glyph_id('한').0 != 0);
        assert!(fonts[1].raster.glyph_id('H').0 != 0);
        assert!(!has_missing_glyph("Hello 한글", &fonts));

        // An explicit bundled sentinel still resolves the bundled font even when a
        // custom env override is active.
        let env = FontCache::load_override_paths(&fixture("hangul-slanted.ttf")).unwrap();
        let fonts = env.font_chain(&[BUILT_IN_FONT.to_string()]).unwrap();
        assert_eq!(fonts.len(), 2);
        assert!(fonts[0].raster.glyph_id('H').0 != 0);
        assert!(fonts[1].raster.glyph_id('한').0 != 0);
    }

    #[test]
    fn woff_and_woff2_fixtures_decode_and_match() {
        let woff = fixture("latin.woff");
        let woff2 = fixture("latin.woff2");
        let cache = FontCache::headless();
        let from_woff = cache
            .rasterize("Hello WOFF2 Test", 32.0, &[woff])
            .unwrap()
            .unwrap();
        let from_woff2 = cache
            .rasterize("Hello WOFF2 Test", 32.0, &[woff2])
            .unwrap()
            .unwrap();
        assert!(from_woff.width > 0 && from_woff.height > 0);
        assert_eq!(from_woff.width, from_woff2.width);
        assert_eq!(from_woff.height, from_woff2.height);
        assert_eq!(from_woff.pixels, from_woff2.pixels);
        assert!(from_woff.pixels.iter().any(|coverage| *coverage > 0));
        assert_eq!(cache.asset_count(), 2);
    }

    #[test]
    fn truncated_and_oversized_webfont_headers_are_rejected() {
        assert!(LoadedFont::from_bytes(b"wOFF".to_vec()).is_err());
        assert!(LoadedFont::from_bytes(b"wOF2".to_vec()).is_err());

        let mut woff = vec![0_u8; 44];
        woff[..4].copy_from_slice(b"wOFF");
        woff[12..14].copy_from_slice(&1_u16.to_be_bytes());
        woff[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        let error = match LoadedFont::from_bytes(woff) {
            Ok(_) => panic!("oversized WOFF header must be rejected"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("exceeds"), "{error}");

        let mut woff2 = vec![0_u8; 48];
        woff2[..4].copy_from_slice(b"wOF2");
        woff2[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        let error = match LoadedFont::from_bytes(woff2) {
            Ok(_) => panic!("oversized WOFF2 header must be rejected"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("exceeds"), "{error}");
    }

    #[test]
    fn bundled_font_is_lazy_until_first_use() {
        let cache = FontCache::bundled();
        assert!(cache.is_loaded());
        assert_eq!(cache.font_path(), Some(BUILT_IN_FONT));
        match &cache.fonts {
            DefaultFonts::LazyBuiltIn(cell) => assert!(cell.get().is_none()),
            DefaultFonts::Loaded(_) => panic!("bundled font should start lazily"),
        }
        assert!(cache.atlas.get().is_none());
        let fonts = cache.font_chain(&[]).expect("lazy bundled font");
        assert_eq!(fonts.len(), 1);
        match &cache.fonts {
            DefaultFonts::LazyBuiltIn(cell) => assert!(cell.get().is_some()),
            DefaultFonts::Loaded(_) => unreachable!(),
        }
    }
}
