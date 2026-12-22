//! Font loading and text rasterization via `ab_glyph`.
//!
//! Font discovery follows a three-step priority order:
//!
//! 1. `RUST_MOTION_FONT_PATH` environment variable — highest priority, useful for CI overrides.
//!    It accepts one path or a separator-separated ordered fallback chain (`:` on Unix, `;` on
//!    Windows; both where unambiguous). WOFF 1.0 and WOFF 2.0 containers are decoded to SFNT;
//!    raw `.ttf`, `.otf` and `.ttc` files pass through.
//! 2. Platform-specific system font search paths — picks up the user's installed fonts.
//! 3. Bundled fallback (`NotoSans-Regular.ttf` compiled in with `include_bytes!`) — guarantees
//!    reproducible rendering in any environment, including minimal Docker images and CI runners
//!    that have no fonts installed.
//!
//! The bundled font ensures that `FontCache::load()` always returns a loaded cache, eliminating
//! the "No system font found" warning and making output deterministic across platforms.
//!
//! Text with Hangul or common symbols that no font in its chain has also gets the typeface drawn
//! by `rust-motion-typeface`, as the last font of the chain (see `FontCache::font_chain_for`).
//!
//! The module is split by concern: [`types`] holds the layout option/result data, [`cache`] the
//! font loading and bitmap caches, [`layout`] the text-box layout and fitting entry points,
//! [`box_fit`] the N-line and rounded-box fitting, and [`wrap`] the wrapping and shaping helpers.
//! Everything public is re-exported here, so existing `font::Item` paths keep working.

/// NotoSans Regular compiled into the binary as a reproducible font fallback.
///
/// Source: Google Fonts, licensed under the SIL Open Font License 1.1.
/// The font is always available regardless of the host operating system or installed fonts.
const BUNDLED_FONT: &[u8] = include_bytes!("../../assets/fonts/NotoSans-Regular.ttf");

use crate::backend::RasterError;
use crate::security::MediaSecurityPolicy;
use crate::text_atlas::{AtlasEntry, TextAtlas, TextAtlasSnapshot};
use ab_glyph::{Font, FontVec, PxScale, ScaleFont};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use unicode_linebreak::{linebreaks, BreakOpportunity};
use unicode_segmentation::UnicodeSegmentation;

// Large enough for system CJK collections (AppleSDGothicNeo.ttc is ~55 MB).
const MAX_FONT_BYTES: u64 = 128 * 1024 * 1024;

/// Errors raised while decoding a font container (raw SFNT or WOFF/WOFF2).
#[derive(Debug)]
pub(crate) enum FontDataError {
    InvalidFont(ab_glyph::InvalidFont),
    WebFont(String),
    TooLarge { actual: u64, limit: u64 },
}

impl std::fmt::Display for FontDataError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidFont(error) => write!(formatter, "invalid font data: {error:?}"),
            Self::WebFont(message) => write!(formatter, "invalid webfont data: {message}"),
            Self::TooLarge { actual, limit } => {
                write!(
                    formatter,
                    "font is {actual} bytes, exceeds the {limit} byte safety limit"
                )
            }
        }
    }
}

impl std::error::Error for FontDataError {}

mod box_fit;
mod cache;
mod layout;
mod outline;
#[cfg(test)]
mod tests;
mod types;
mod webfont;
mod wrap;

pub use box_fit::*;
pub use cache::*;
pub use layout::*;
pub use outline::*;
pub use types::*;
use wrap::*;
