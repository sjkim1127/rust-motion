//! CPU rasterizer backend using `tiny-skia`.
//!
//! Renders a [`Scene`] into an RGBA pixel buffer without any GPU or browser dependency.

pub mod color_blend;
pub mod filters;
pub mod media;
pub mod render_node;
pub mod shapes;
#[cfg(test)]
mod tests;
pub mod visualizer;

use crate::backend::{FrameConfig, FrameSink, RasterError, RasterizerBackend};
use crate::font::FontCache;
use crate::gif_cache::GifFrameCache;
use crate::image_cache::ImageCache;
#[cfg(feature = "gpu")]
use crate::scene::Color;
use crate::scene::Scene;
use crate::shader::ShaderSourceCheck;
use crate::video_cache::VideoFrameCache;
pub use filters::apply_photo_filter;
use image::RgbaImage;
pub(crate) use render_node::render_nodes;
pub(crate) use shapes::svgpath_to_tiny_skia;
use std::sync::{Arc, Mutex, PoisonError};
use tiny_skia::{Pixmap, Transform};

/// The `tiny-skia` CPU rasterizer.
///
/// Zero dependencies on GPU drivers, Chrome, or any external process.
/// Works in CI, Docker, and serverless environments out of the box.
/// Text is rendered using real TTF glyph data via `ab_glyph`.
pub struct TinySkiaBackend {
    font: FontCache,
    images: Arc<ImageCache>,
    videos: Arc<VideoFrameCache>,
    gifs: GifFrameCache,
    lotties: crate::lottie_cache::LottieCache,
    audios: crate::audio_cache::AudioCache,
    security: crate::security::MediaSecurityPolicy,
    shaders: ShaderSourceCheck,
    warnings: Warnings,
}

/// Warnings a backend has raised and nobody has taken yet, each once.
#[derive(Default)]
pub(crate) struct Warnings(Mutex<Vec<&'static str>>);

impl Warnings {
    pub(crate) fn raise(&self, warning: &'static str) {
        let mut raised = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !raised.contains(&warning) {
            tracing::warn!("{warning}");
            raised.push(warning);
        }
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
            .into_iter()
            .map(String::from)
            .collect()
    }
}

impl TinySkiaBackend {
    /// Create a new backend, loading a system font automatically.
    pub fn new() -> Self {
        Self::new_with_policy(crate::security::MediaSecurityPolicy::default())
    }

    /// Create a new backend with a media security sandbox policy.
    pub fn new_with_policy(security: crate::security::MediaSecurityPolicy) -> Self {
        Self::from_font(FontCache::load(), security)
    }

    fn from_font(font: FontCache, security: crate::security::MediaSecurityPolicy) -> Self {
        Self {
            font,
            images: Arc::new(ImageCache::default()),
            videos: Arc::new(VideoFrameCache::default()),
            gifs: GifFrameCache::new(),
            lotties: crate::lottie_cache::LottieCache::default(),
            audios: crate::audio_cache::AudioCache::default(),
            security: crate::security::MediaSecurityPolicy::Permissive,
            shaders: ShaderSourceCheck::default(),
            warnings: Warnings::default(),
        }
        .with_security_policy(security)
    }

    /// Configure the decoded image cache budget in bytes.
    ///
    /// This is useful for embedded hosts such as Tauri, where the renderer
    /// should share an explicit memory budget with the application. The
    /// default constructors retain the 256 MiB cache budget.
    pub fn with_image_cache_bytes(mut self, max_bytes: usize) -> Self {
        self.images = Arc::new(ImageCache::with_max_bytes(max_bytes));
        self
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn image_cache(&self) -> Arc<ImageCache> {
        Arc::clone(&self.images)
    }

    /// The size of the image at `src`, when it loads.
    #[cfg(feature = "gpu")]
    pub(crate) fn image_size(&self, src: &str) -> Option<(u32, u32)> {
        let image = self.images.load_with_policy(src, &self.security).ok()?;
        Some(image.dimensions())
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn video_cache(&self) -> Arc<VideoFrameCache> {
        Arc::clone(&self.videos)
    }

    /// The size of the GIF at `src`, when it loads.
    #[cfg(feature = "gpu")]
    pub(crate) fn gif_size(&self, src: &str) -> Option<(u32, u32)> {
        let frames = self
            .gifs
            .load_frames_with_policy(src, &self.security)
            .ok()?;
        Some(frames.first()?.image.dimensions())
    }

    /// Configure the rendered Lottie frame cache budget in bytes.
    ///
    /// The default cache budget is 512 MiB. Frames larger than the configured
    /// budget are rendered but are not retained in the cache.
    pub fn with_lottie_cache_bytes(mut self, max_bytes: usize) -> Self {
        self.lotties = crate::lottie_cache::LottieCache::with_rendered_frame_cache_bytes(max_bytes);
        self
    }

    /// Create without loading a font (text will use placeholder blocks).
    pub fn headless() -> Self {
        Self::headless_with_policy(crate::security::MediaSecurityPolicy::default())
    }

    /// Create without loading a font, with a media security sandbox policy.
    pub fn headless_with_policy(security: crate::security::MediaSecurityPolicy) -> Self {
        Self::from_font(FontCache::headless(), security)
    }

    /// Configure the media security sandbox policy on the backend.
    pub fn with_security_policy(mut self, security: crate::security::MediaSecurityPolicy) -> Self {
        self.font.set_security_policy(security.clone());
        self.security = security;
        self.images.clear();
        self
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn security_policy(&self) -> &crate::security::MediaSecurityPolicy {
        &self.security
    }

    /// Drop all idle cached video decoders immediately.
    ///
    /// Decoders are also dropped together with the backend.
    pub fn shutdown_media(&self) {
        self.videos.shutdown();
    }

    /// Rejects `nodes` if one of their shader sources does not compile.
    pub(crate) fn check_shader_sources(
        &self,
        nodes: &[crate::scene::SceneNode],
    ) -> Result<(), RasterError> {
        self.shaders.check(nodes)
    }

    pub(crate) fn render_nodes_into_pixmap(
        &self,
        pixmap: &mut Pixmap,
        nodes: &[crate::scene::SceneNode],
        fps: f64,
    ) -> Result<(), RasterError> {
        let canvas = (pixmap.width(), pixmap.height());
        self.render_island_into_pixmap(pixmap, nodes, fps, canvas)
    }

    /// Render `nodes` into a pixmap that holds a part of a `canvas`, such as a CPU island.
    pub(crate) fn render_island_into_pixmap(
        &self,
        pixmap: &mut Pixmap,
        nodes: &[crate::scene::SceneNode],
        fps: f64,
        canvas: (u32, u32),
    ) -> Result<(), RasterError> {
        self.check_shader_sources(nodes)?;
        let resources = RenderResources {
            canvas_side: canvas.0.max(canvas.1),
            font: &self.font,
            images: &self.images,
            videos: &self.videos,
            gifs: &self.gifs,
            lotties: &self.lotties,
            audios: &self.audios,
            sampling_fps: fps,
            security: &self.security,
            warnings: &self.warnings,
        };
        render_nodes(pixmap, nodes, Transform::identity(), 1.0, &resources)
    }

    /// Whether the security policy lets this backend read `font_sources`.
    #[cfg(feature = "gpu")]
    pub(crate) fn font_sources_readable(&self, font_sources: &[String]) -> bool {
        self.font.font_chain(font_sources).is_ok()
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn rasterize_text(
        &self,
        content: &str,
        font_size: f32,
        font_weight: u16,
        font_sources: &[String],
    ) -> Option<crate::font::RenderedText> {
        self.font
            .rasterize_with_weight(content, font_size, font_weight, font_sources)
            .ok()
            .flatten()
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn text_atlas_entry(&self, key: &str) -> Option<crate::text_atlas::AtlasEntry> {
        self.font.text_atlas_entry(key)
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn reset_exhausted_text_atlas(&self) -> bool {
        self.font.reset_exhausted_text_atlas()
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn grow_exhausted_text_atlas(&self) -> bool {
        self.font.grow_exhausted_text_atlas()
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn set_text_atlas_max_dimension(&self, max_dimension: u32) {
        self.font.set_text_atlas_max_dimension(max_dimension);
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn take_text_atlas_snapshot(&self) -> crate::text_atlas::TextAtlasSnapshot {
        self.font.take_text_atlas_snapshot()
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn lottie_frame(
        &self,
        src: &str,
        time_secs: f64,
        target_w: u32,
        target_h: u32,
        loop_behavior: crate::gif_cache::LoopBehavior,
    ) -> Result<Arc<image::RgbaImage>, RasterError> {
        self.lotties.render_with_policy(
            src,
            time_secs,
            target_w,
            target_h,
            loop_behavior,
            &self.security,
        )
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn gif_frame_with_index(
        &self,
        src: &str,
        time_secs: f64,
        loop_behavior: crate::gif_cache::LoopBehavior,
    ) -> Result<Option<(usize, Arc<image::RgbaImage>)>, RasterError> {
        let frames = self.gifs.load_frames_with_policy(src, &self.security)?;
        Ok(crate::gif_cache::GifFrameCache::frame_index_at_time_ms(
            &frames,
            time_secs * 1000.0,
            loop_behavior,
        )
        .map(|(index, image)| (index, Arc::new(image.clone()))))
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn audio_visualizer_picture(
        &self,
        src: &str,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Color,
        style: &crate::scene::VisualizerStyle,
        time: f64,
        transform: Transform,
        canvas: (u32, u32),
    ) -> Result<Option<(u32, u32, image::RgbaImage)>, RasterError> {
        let resources = RenderResources {
            canvas_side: canvas.0.max(canvas.1),
            font: &self.font,
            images: &self.images,
            videos: &self.videos,
            gifs: &self.gifs,
            lotties: &self.lotties,
            audios: &self.audios,
            sampling_fps: 30.0,
            security: &self.security,
            warnings: &self.warnings,
        };
        visualizer::visualizer_picture(
            &resources, src, x, y, width, height, color, style, time, transform, canvas,
        )
    }
}

impl Default for TinySkiaBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl RasterizerBackend for TinySkiaBackend {
    fn take_warnings(&self) -> Vec<String> {
        self.warnings.take()
    }

    fn render_frame(&self, scene: &Scene, config: &FrameConfig) -> Result<RgbaImage, RasterError> {
        let mut pixmap = Pixmap::new(config.width, config.height).ok_or_else(|| {
            RasterError::Init("Failed to create Pixmap — invalid dimensions".into())
        })?;

        // Pixmap::new already allocates zeroed (transparent) pixels.

        self.render_nodes_into_pixmap(&mut pixmap, &scene.nodes, config.fps)?;

        // Transfer the pixel allocation; copying a full frame here doubles
        // output-buffer traffic and temporarily retains two frame buffers.
        let raw_data = pixmap.take();
        RgbaImage::from_raw(config.width, config.height, raw_data).ok_or_else(|| {
            RasterError::ImageEncode("Failed to build RgbaImage from pixel data".into())
        })
    }

    #[allow(clippy::type_complexity)]
    fn render_stream(
        &self,
        total: u32,
        scene_fn: &(dyn Fn(u32) -> Result<Scene, RasterError> + Sync),
        config_fn: &(dyn Fn(u32) -> FrameConfig + Sync),
        sink: &mut dyn FrameSink,
    ) -> Result<(), RasterError> {
        for frame in 0..total {
            let scene = scene_fn(frame)?;
            let cfg = config_fn(frame);
            let img = self.render_frame(&scene, &cfg)?;
            sink.consume(frame, img.as_raw())?;
        }
        Ok(())
    }
}

pub(crate) struct RenderResources<'a> {
    font: &'a FontCache,
    images: &'a ImageCache,
    videos: &'a VideoFrameCache,
    gifs: &'a GifFrameCache,
    lotties: &'a crate::lottie_cache::LottieCache,
    audios: &'a crate::audio_cache::AudioCache,
    sampling_fps: f64,
    security: &'a crate::security::MediaSecurityPolicy,
    /// The longer side of the canvas; the pixmap drawn into may hold only a part of it.
    canvas_side: u32,
    warnings: &'a Warnings,
}
