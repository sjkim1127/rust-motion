//! GPU rasterizer backend using `wgpu`.
#![cfg(feature = "gpu")]

pub(crate) mod adapter;
pub(crate) mod color;
pub(crate) mod compile;
mod compute;
pub(crate) mod context;
pub(crate) mod errors;
pub(crate) mod executor;
pub(crate) mod limits;
pub(crate) mod metrics;
pub(crate) mod noise;
mod oil_paint;
pub(crate) mod pipeline;
mod planes;
mod reduce_noise;
pub(crate) mod resources;
pub(crate) mod scene3d;
pub(crate) mod submit;
pub(crate) mod types;
pub(crate) mod vfx_compute;

#[cfg(test)]
mod coverage_tests;
#[cfg(test)]
mod error_tests;
#[cfg(test)]
mod sandbox_tests;
#[cfg(test)]
mod shader_portability_tests;
#[cfg(test)]
mod tests;

pub use crate::render_ir::cache::{
    ExecutionPolicy, PlanCacheStats, SelectedBackend, WorkloadSignature,
};
pub use adapter::{probe_gpu_adapter, GpuAdapterInfo};
pub(crate) use compile::*;
pub(crate) use context::*;
pub use metrics::{
    CacheTelemetry, FrameProfileSample, GpuFallbackBreakdown, GpuFallbackCategory,
    ProfilingSummary, StageSummary, WgpuRenderStats, WgpuVideoTimingStats,
};
pub(crate) use resources::*;
pub(crate) use submit::*;
pub(crate) use types::*;

use crate::backend::{
    BackendCapabilities, BackendRenderStats, FrameConfig, FrameSink, RasterError, RasterizerBackend,
};
use crate::image_cache::ImageCache;
use crate::scene::{Scene, SceneNode};
use crate::tiny_skia_backend::TinySkiaBackend;
use crate::video_cache::VideoFrameCache;
use errors::CheckedSink;
use image::RgbaImage;
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tiny_skia::Transform;

/// GPU-accelerated rasterizer using `wgpu`.
///
/// Requires a compatible GPU with Vulkan, Metal, DX12, or WebGPU support.
/// Use `TinySkiaBackend` if GPU access is unavailable (e.g. Docker/CI).
///
/// Textures and readback buffers are cached per resolution in a `Mutex`-
/// protected `HashMap`. This eliminates the per-frame allocation pressure
/// that existed in earlier versions.
pub struct WgpuBackend {
    ctx: GpuContext,
    shader_runner: crate::shader::WgpuShaderRunner,
    /// Per-resolution GPU resource pool.  Key = `(width, height)`.
    frame_resources: GpuResourcePool,
    /// Reusable single-target slots for layer offscreen passes. These are
    /// intentionally separate from the frame readback ring so a future layer
    /// pass cannot stall the ordered output slots.
    layer_resources: GpuLayerResourcePool,
    /// Staging buffer reused by blocking texture readbacks, keyed by its size.
    /// A fresh buffer per frame costs an allocation and page faults on first
    /// touch, which at 8K (132 MB a frame) took longer than the copy itself.
    readback_staging: Mutex<Option<(u64, wgpu::Buffer)>>,
    /// Color textures of the general multi-pass path, kept between frames in a
    /// byte-budgeted LRU pool. Allocating them per frame cost an 8K blur
    /// several 132 MB allocations a frame.
    dag_textures: Mutex<DagTexturePool>,
    /// Pipelines and pooled targets of the native Scene3D pass.
    scene3d: scene3d::GpuScene3D,
    /// Temporal LRU cache mapping complete canonical scene keys to lowered
    /// Render IR execution plans.
    plan_cache: Mutex<crate::render_ir::PlanCache>,
    /// Measured cost tracker and deterministic override for CPU vs GPU routing.
    scheduler: Mutex<crate::render_ir::AdaptiveScheduler>,
    fallback: TinySkiaBackend,
    /// Decoded image ownership for the future GPU texture cache. Keeping this
    /// separate from the CPU backend prevents a GPU render from depending on
    /// fallback implementation details while allowing both paths to share
    /// decoded pixels during the transition.
    /// Shared with `fallback` so mixed CPU/GPU scenes do not maintain two
    /// separate decoded image caches or double-decode the same asset.
    image_cache: Arc<ImageCache>,
    video_cache: Arc<VideoFrameCache>,
    /// Persistent GPU texture and bind-group cache keyed by the same source
    /// identity as `ImageCache`. Texture uploads therefore happen once per
    /// source, rather than once per rendered frame.
    gpu_images: GpuImageCache,
    text_atlas: Mutex<Option<Arc<GpuTextAtlasResource>>>,
    text_atlas_upload_bytes: AtomicU64,
    text_atlas_full_uploads: AtomicU64,
    text_atlas_dirty_uploads: AtomicU64,
    text_atlas_full_upload_bytes: AtomicU64,
    text_atlas_dirty_upload_bytes: AtomicU64,
    text_atlas_cache_hits: AtomicU64,
    text_atlas_cache_misses: AtomicU64,
    gpu_texture_uploads: AtomicU64,
    gpu_texture_upload_bytes: AtomicU64,
    gpu_texture_cache_hits: AtomicU64,
    gpu_texture_cache_misses: AtomicU64,
    video_decode_ns: AtomicU64,
    texture_upload_ns: AtomicU64,
    text_atlas_upload_ns: AtomicU64,
    last_session_wall_ns: AtomicU64,
    gpu_submit_readback_ns: AtomicU64,
    gpu_submit_no_readback_ns: AtomicU64,
    gpu_frame_count: AtomicU64,
    cpu_fallback_frame_count: AtomicU64,
    cpu_island_frames: AtomicU64,
    cpu_island_pixels: AtomicU64,
    cpu_island_upload_bytes: AtomicU64,
    compute_pass_count: AtomicU64,
    last_cpu_fallback_reason: Mutex<Option<String>>,
    fallback_texture_limit: AtomicU64,
    fallback_offscreen_composite: AtomicU64,
    fallback_unsupported_content: AtomicU64,
    strict_gpu: AtomicBool,
    profiling_enabled: AtomicBool,
    profile_samples: Mutex<Vec<FrameProfileSample>>,
}

impl WgpuBackend {
    pub fn new() -> Result<Self, RasterError> {
        let ctx = GpuContext::new()?;
        let shader_runner = crate::shader::WgpuShaderRunner::from_device(&ctx.device, &ctx.queue);
        let fallback = TinySkiaBackend::new();
        fallback.set_text_atlas_max_dimension(
            ctx.max_texture_dimension_2d.min(TEXT_ATLAS_MAX_DIMENSION),
        );
        let image_cache = fallback.image_cache();
        let video_cache = fallback.video_cache();
        Ok(Self {
            ctx,
            shader_runner,
            frame_resources: Mutex::new(HashMap::new()),
            layer_resources: Mutex::new(HashMap::new()),
            readback_staging: Mutex::new(None),
            dag_textures: Mutex::new(DagTexturePool::new(
                crate::render_ir::DEFAULT_DAG_TEXTURE_POOL_MAX_BYTES,
            )),
            scene3d: scene3d::GpuScene3D::default(),
            plan_cache: Mutex::new(crate::render_ir::PlanCache::default()),
            scheduler: Mutex::new(crate::render_ir::AdaptiveScheduler::new()),
            fallback,
            image_cache,
            video_cache,
            gpu_images: Mutex::new(GpuImageCacheState::new(256 * 1024 * 1024)),
            text_atlas: Mutex::new(None),
            text_atlas_upload_bytes: AtomicU64::new(0),
            text_atlas_full_uploads: AtomicU64::new(0),
            text_atlas_dirty_uploads: AtomicU64::new(0),
            text_atlas_full_upload_bytes: AtomicU64::new(0),
            text_atlas_dirty_upload_bytes: AtomicU64::new(0),
            text_atlas_cache_hits: AtomicU64::new(0),
            text_atlas_cache_misses: AtomicU64::new(0),
            gpu_texture_uploads: AtomicU64::new(0),
            gpu_texture_upload_bytes: AtomicU64::new(0),
            gpu_texture_cache_hits: AtomicU64::new(0),
            gpu_texture_cache_misses: AtomicU64::new(0),
            video_decode_ns: AtomicU64::new(0),
            texture_upload_ns: AtomicU64::new(0),
            text_atlas_upload_ns: AtomicU64::new(0),
            last_session_wall_ns: AtomicU64::new(0),
            gpu_submit_readback_ns: AtomicU64::new(0),
            gpu_submit_no_readback_ns: AtomicU64::new(0),
            gpu_frame_count: AtomicU64::new(0),
            cpu_fallback_frame_count: AtomicU64::new(0),
            cpu_island_frames: AtomicU64::new(0),
            cpu_island_pixels: AtomicU64::new(0),
            cpu_island_upload_bytes: AtomicU64::new(0),
            compute_pass_count: AtomicU64::new(0),
            last_cpu_fallback_reason: Mutex::new(None),
            fallback_texture_limit: AtomicU64::new(0),
            fallback_offscreen_composite: AtomicU64::new(0),
            fallback_unsupported_content: AtomicU64::new(0),
            strict_gpu: AtomicBool::new(false),
            profiling_enabled: AtomicBool::new(false),
            profile_samples: Mutex::new(Vec::new()),
        })
    }

    /// The adapter this backend renders on.
    pub fn adapter_info(&self) -> &GpuAdapterInfo {
        &self.ctx.adapter_info
    }

    /// Whether the underlying WGPU device reported a fatal device-lost event.
    pub fn is_device_lost(&self) -> bool {
        self.ctx.is_device_lost()
    }

    /// Formatted reason for the first fatal device-lost event, if any.
    pub fn device_lost_reason(&self) -> Option<String> {
        self.ctx.device_lost_reason()
    }

    /// Snapshot of the temporal Render IR plan cache counters.
    pub fn plan_cache_stats(&self) -> PlanCacheStats {
        self.plan_cache
            .lock()
            .map(|cache| cache.stats())
            .unwrap_or_default()
    }

    /// Configure the Render IR plan cache entry and byte budgets.
    pub fn with_plan_cache_budget(self, max_entries: usize, max_bytes: usize) -> Self {
        if let Ok(mut cache) = self.plan_cache.lock() {
            cache.set_limits(max_entries, max_bytes);
        }
        self
    }

    /// Configure the byte budget for pooled multi-pass DAG intermediate textures.
    pub fn with_dag_texture_budget_bytes(self, max_bytes: u64) -> Self {
        if let Ok(mut pool) = self.dag_textures.lock() {
            pool.set_max_bytes(max_bytes);
        }
        self
    }

    /// Current bytes held inside the pooled DAG intermediate texture cache.
    pub fn dag_texture_pool_bytes(&self) -> u64 {
        self.dag_textures
            .lock()
            .map(|pool| pool.bytes())
            .unwrap_or(0)
    }

    /// Cumulative eviction count from the pooled DAG intermediate texture cache.
    pub fn dag_texture_pool_evictions(&self) -> u64 {
        self.dag_textures
            .lock()
            .map(|pool| pool.evictions())
            .unwrap_or(0)
    }

    /// Set a deterministic override or auto mode for CPU vs GPU execution.
    pub fn with_execution_policy(self, policy: ExecutionPolicy) -> Self {
        if let Ok(mut sched) = self.scheduler.lock() {
            sched.set_policy(policy);
        }
        self
    }

    /// Opt in to adaptive CPU/GPU switching based on measured end-to-end timings.
    pub fn with_adaptive_scheduling(self, enabled: bool) -> Self {
        if let Ok(mut sched) = self.scheduler.lock() {
            sched.set_adaptive_enabled(enabled);
        }
        self
    }

    /// Clear cached plans and pooled GPU intermediates, advancing the device
    /// generation (called after edits or fatal device loss).
    pub fn invalidate_plan_cache(&self) {
        if let Ok(mut cache) = self.plan_cache.lock() {
            cache.invalidate_and_advance_generation();
        }
        if let Ok(mut pool) = self.dag_textures.lock() {
            pool.clear();
        }
        self.scene3d.clear();
    }

    /// Return the number of frames rendered by WGPU and by the CPU fallback,
    /// along with texture cache hit and miss counts.
    pub fn render_stats(&self) -> WgpuRenderStats {
        WgpuRenderStats {
            gpu_frames: self.gpu_frame_count.load(Ordering::Relaxed),
            cpu_fallback_frames: self.cpu_fallback_frame_count.load(Ordering::Relaxed),
            texture_cache_hits: self.gpu_texture_cache_hits.load(Ordering::Relaxed),
            texture_cache_misses: self.gpu_texture_cache_misses.load(Ordering::Relaxed),
        }
    }

    /// Number of frames that executed at least one bounded CPU island pass.
    pub fn cpu_island_frames(&self) -> u64 {
        self.cpu_island_frames.load(Ordering::Relaxed)
    }

    /// Cumulative pixels rasterized inside bounded CPU island passes.
    pub fn cpu_island_pixels(&self) -> u64 {
        self.cpu_island_pixels.load(Ordering::Relaxed)
    }

    /// Cumulative RGBA bytes uploaded to GPU from bounded CPU island passes.
    pub fn cpu_island_upload_bytes(&self) -> u64 {
        self.cpu_island_upload_bytes.load(Ordering::Relaxed)
    }

    /// Cumulative GPU compute shader passes dispatched.
    pub fn compute_pass_count(&self) -> u64 {
        self.compute_pass_count.load(Ordering::Relaxed)
    }

    /// Return the most recent reason a frame was rendered by the CPU fallback.
    /// This is intended for diagnostics and benchmark attribution, not for
    /// controlling rendering behavior.
    pub fn last_cpu_fallback_reason(&self) -> Option<String> {
        self.last_cpu_fallback_reason
            .lock()
            .ok()
            .and_then(|reason| reason.clone())
    }

    /// Whole-frame CPU fallbacks so far, by category.
    pub fn fallback_breakdown(&self) -> GpuFallbackBreakdown {
        GpuFallbackBreakdown {
            texture_limit: self.fallback_texture_limit.load(Ordering::Relaxed),
            offscreen_composite: self.fallback_offscreen_composite.load(Ordering::Relaxed),
            unsupported_content: self.fallback_unsupported_content.load(Ordering::Relaxed),
        }
    }

    /// Fail instead of rendering any part of a frame on the CPU.
    ///
    /// With strict mode on, a frame that would use the CPU fallback or a
    /// bounded CPU island returns [`RasterError::Frame`] that names the
    /// category and reason.
    pub fn with_strict_gpu(self, strict: bool) -> Self {
        self.strict_gpu.store(strict, Ordering::Relaxed);
        self
    }

    /// Whether strict GPU mode is on.
    pub fn is_strict_gpu(&self) -> bool {
        self.strict_gpu.load(Ordering::Relaxed)
    }

    /// Account for `frames` whole frames rendered by the CPU fallback, or
    /// refuse them in strict mode.
    fn record_cpu_fallback_frames(
        &self,
        frame: u32,
        frames: u64,
        reason: &str,
    ) -> Result<(), RasterError> {
        let category = GpuFallbackCategory::from_reason(reason);
        if self.is_strict_gpu() {
            return Err(RasterError::Frame {
                frame,
                reason: format!(
                    "strict GPU mode: the frame would render on the CPU ({category}): {reason}"
                ),
            });
        }
        self.cpu_fallback_frame_count
            .fetch_add(frames, Ordering::Relaxed);
        let counter = match category {
            GpuFallbackCategory::TextureLimit => &self.fallback_texture_limit,
            GpuFallbackCategory::OffscreenComposite => &self.fallback_offscreen_composite,
            GpuFallbackCategory::UnsupportedContent => &self.fallback_unsupported_content,
        };
        counter.fetch_add(frames, Ordering::Relaxed);
        if let Ok(mut last) = self.last_cpu_fallback_reason.lock() {
            *last = Some(reason.to_string());
        }
        Ok(())
    }

    /// The size of a picture in `scene` that no texture of this adapter holds.
    pub(crate) fn oversized_picture(&self, scene: &Scene) -> Option<(u32, u32)> {
        limits::oversized_picture(
            &scene.nodes,
            self.ctx.max_texture_dimension_2d,
            &self.fallback,
            &self.video_cache,
        )
    }

    /// Why the CPU renders a scene the GPU path declines.
    fn fallback_reason(&self, scene: &Scene) -> Cow<'static, str> {
        match self.oversized_picture(scene) {
            Some((width, height)) => format!(
                "a {width}x{height} picture exceeds the GPU texture limit of {}",
                self.ctx.max_texture_dimension_2d
            )
            .into(),
            None => gpu_fallback_reason(scene).into(),
        }
    }

    fn record_cpu_fallback(&self, frame: u32, reason: &str) -> Result<(), RasterError> {
        self.record_cpu_fallback_frames(frame, 1, reason)
    }

    /// Before strict mode refuses a fallback, render `scene` on the CPU. A scene
    /// that fails there too is broken (a missing font, say), and its own error
    /// says why; calling it GPU-unsupported would send the caller the wrong way.
    fn surface_scene_error(&self, scene: &Scene, config: &FrameConfig) -> Result<(), RasterError> {
        if self.is_strict_gpu() {
            self.fallback.render_frame(scene, config)?;
        }
        Ok(())
    }

    /// Refuse a bounded CPU island in strict mode.
    fn check_cpu_island(&self, frame: u32, reason: &str) -> Result<(), RasterError> {
        if self.is_strict_gpu() {
            return Err(RasterError::Frame {
                frame,
                reason: format!(
                    "strict GPU mode: part of the frame would render on the CPU \
                     (cpu_island): {reason}"
                ),
            });
        }
        Ok(())
    }

    /// Number of decoded image/video textures uploaded to the GPU.
    /// Re-rendering a cached source/frame must not increment this counter.
    pub fn gpu_texture_uploads(&self) -> u64 {
        self.gpu_texture_uploads.load(Ordering::Relaxed)
    }

    /// Number of source bytes uploaded by the GPU texture cache.
    pub fn gpu_texture_upload_bytes(&self) -> u64 {
        self.gpu_texture_upload_bytes.load(Ordering::Relaxed)
    }

    /// Number of GPU texture cache lookups that reused an existing texture.
    pub fn gpu_texture_cache_hits(&self) -> u64 {
        self.gpu_texture_cache_hits.load(Ordering::Relaxed)
    }

    /// Number of GPU texture cache lookups that required a texture upload.
    pub fn gpu_texture_cache_misses(&self) -> u64 {
        self.gpu_texture_cache_misses.load(Ordering::Relaxed)
    }

    /// Return cumulative timings for the native video texture pipeline.
    pub fn video_timing_stats(&self) -> WgpuVideoTimingStats {
        WgpuVideoTimingStats {
            video_decode_ns: self.video_decode_ns.load(Ordering::Relaxed),
            texture_upload_ns: self.texture_upload_ns.load(Ordering::Relaxed),
            gpu_submit_readback_ns: self.gpu_submit_readback_ns.load(Ordering::Relaxed),
            gpu_submit_no_readback_ns: self.gpu_submit_no_readback_ns.load(Ordering::Relaxed),
        }
    }

    /// Configure the media security sandbox policy on the backend.
    ///
    /// The policy covers both GPU draws and the CPU fallback. Assets decoded or
    /// uploaded under the previous policy are discarded.
    pub fn with_security_policy(mut self, security: crate::security::MediaSecurityPolicy) -> Self {
        // The CPU fallback owns the policy; GPU asset loads read it from there.
        self.fallback = self.fallback.with_security_policy(security);
        self.image_cache.clear();
        self.gpu_images
            .get_mut()
            .expect("GPU image cache lock poisoned")
            .clear();
        self
    }

    /// Configure the image cache used by both GPU asset loads and CPU fallbacks.
    pub fn with_image_cache_bytes(mut self, max_bytes: usize) -> Self {
        self.fallback = self.fallback.with_image_cache_bytes(max_bytes);
        self.image_cache = self.fallback.image_cache();
        {
            let mut gpu_images = self
                .gpu_images
                .lock()
                .expect("GPU image cache lock poisoned");
            gpu_images.max_bytes = max_bytes.max(1);
            gpu_images.trim_to_budget();
        }
        self
    }

    /// Configure the rendered Lottie frame cache budget in bytes.
    pub fn with_lottie_cache_bytes(mut self, max_bytes: usize) -> Self {
        self.fallback = self.fallback.with_lottie_cache_bytes(max_bytes);
        self
    }

    /// Number of R8 atlas bytes uploaded since backend creation.
    pub fn text_atlas_upload_bytes(&self) -> u64 {
        self.text_atlas_upload_bytes.load(Ordering::Relaxed)
    }

    /// Cumulative nanoseconds spent uploading glyphs to the GPU text atlas.
    pub fn text_atlas_upload_ns(&self) -> u64 {
        self.text_atlas_upload_ns.load(Ordering::Relaxed)
    }

    /// Total wall-clock nanoseconds of the most recent render session.
    pub fn last_session_wall_ns(&self) -> u64 {
        self.last_session_wall_ns.load(Ordering::Relaxed)
    }

    /// Number of GPU text atlas snapshots reused without an upload.
    pub fn text_atlas_cache_hits(&self) -> u64 {
        self.text_atlas_cache_hits.load(Ordering::Relaxed)
    }

    /// Number of GPU text atlas allocations after the initial snapshot.
    pub fn text_atlas_cache_misses(&self) -> u64 {
        self.text_atlas_cache_misses.load(Ordering::Relaxed)
    }

    /// Number of full R8 atlas uploads since backend creation.
    pub fn text_atlas_full_uploads(&self) -> u64 {
        self.text_atlas_full_uploads.load(Ordering::Relaxed)
    }

    /// Number of dirty-rectangle atlas uploads since backend creation.
    pub fn text_atlas_dirty_uploads(&self) -> u64 {
        self.text_atlas_dirty_uploads.load(Ordering::Relaxed)
    }

    /// Number of bytes sent by full R8 atlas uploads.
    pub fn text_atlas_full_upload_bytes(&self) -> u64 {
        self.text_atlas_full_upload_bytes.load(Ordering::Relaxed)
    }

    /// Number of bytes sent by dirty-rectangle R8 atlas uploads.
    pub fn text_atlas_dirty_upload_bytes(&self) -> u64 {
        self.text_atlas_dirty_upload_bytes.load(Ordering::Relaxed)
    }

    /// Enable or disable fine-grained stage profiling.
    pub fn with_profiling(self, enabled: bool) -> Self {
        self.profiling_enabled.store(enabled, Ordering::Relaxed);
        self
    }

    /// Check whether fine-grained stage profiling is currently enabled.
    pub fn is_profiling_enabled(&self) -> bool {
        self.profiling_enabled.load(Ordering::Relaxed)
    }

    /// Record a single frame profile sample.
    pub fn record_profile_sample(&self, sample: FrameProfileSample) {
        if let Ok(mut samples) = self.profile_samples.lock() {
            samples.push(sample);
        }
    }

    /// Retrieve all recorded frame profiling samples.
    pub fn profile_samples(&self) -> Vec<FrameProfileSample> {
        self.profile_samples
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    /// Reset all collected frame profiling samples.
    pub fn reset_profiling(&self) {
        if let Ok(mut samples) = self.profile_samples.lock() {
            samples.clear();
        }
        self.last_session_wall_ns.store(0, Ordering::Relaxed);
    }

    /// Compute an aggregated stage summary of all collected frame profiles.
    pub fn profile_summary(&self) -> ProfilingSummary {
        let samples = self.profile_samples();
        let session_wall_ns = self.last_session_wall_ns.load(Ordering::Relaxed);
        let img_hits = self.gpu_texture_cache_hits.load(Ordering::Relaxed);
        let img_misses = self.gpu_texture_cache_misses.load(Ordering::Relaxed);
        let atlas_hits = self.text_atlas_cache_hits.load(Ordering::Relaxed);
        let atlas_misses = self.text_atlas_cache_misses.load(Ordering::Relaxed);
        ProfilingSummary::from_samples(
            &samples,
            session_wall_ns,
            CacheTelemetry::new(img_hits, img_misses),
            CacheTelemetry::new(atlas_hits, atlas_misses),
        )
    }
}

impl RasterizerBackend for WgpuBackend {
    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            native_scene: true,
            browser_runtime: false,
            gpu_accelerated: true,
            supports_streaming: self.supports_streaming(),
        }
    }

    fn render_stats(&self) -> BackendRenderStats {
        let stats = self.render_stats();
        let timing = self.video_timing_stats();
        BackendRenderStats {
            gpu_frames: stats.gpu_frames,
            cpu_fallback_frames: stats.cpu_fallback_frames,
            texture_cache_hits: stats.texture_cache_hits,
            texture_cache_misses: stats.texture_cache_misses,
            video_decode_ns: timing.video_decode_ns,
            texture_upload_ns: timing.texture_upload_ns,
            gpu_submit_readback_ns: timing.gpu_submit_readback_ns,
            browser_frame_ns: 0,
        }
    }

    fn last_cpu_fallback_reason(&self) -> Option<String> {
        self.last_cpu_fallback_reason()
    }

    fn take_warnings(&self) -> Vec<String> {
        // Raised by the CPU rasterizer for frames it drew in place of the GPU.
        self.fallback.take_warnings()
    }

    fn render_frame(&self, scene: &Scene, config: &FrameConfig) -> Result<RgbaImage, RasterError> {
        self.ctx
            .errors
            .guard(|| self.render_frame_unchecked(scene, config))
    }

    fn supports_streaming(&self) -> bool {
        true
    }

    fn streams_host_frames(&self) -> bool {
        true
    }

    fn render_stream(
        &self,
        total: u32,
        scene_fn: &(dyn Fn(u32) -> Result<Scene, RasterError> + Sync),
        config_fn: &(dyn Fn(u32) -> FrameConfig + Sync),
        sink: &mut dyn FrameSink,
    ) -> Result<(), RasterError> {
        let errors = &self.ctx.errors;
        let mut sink = CheckedSink { sink, errors };
        errors.guard(|| self.stream_frames(total, scene_fn, config_fn, &mut sink))
    }
}

impl WgpuBackend {
    /// [`RasterizerBackend::render_frame`], without looking for device errors.
    fn render_frame_unchecked(
        &self,
        scene: &Scene,
        config: &FrameConfig,
    ) -> Result<RgbaImage, RasterError> {
        // The same check as every backend, whether or not the node ends up being drawn.
        self.fallback.check_shader_sources(&scene.nodes)?;
        if self.ctx.is_device_lost() {
            self.invalidate_plan_cache();
        }
        self.ctx.ensure_device_alive()?;
        let policy = self
            .scheduler
            .lock()
            .map(|s| s.policy())
            .unwrap_or(ExecutionPolicy::Auto);
        if policy == ExecutionPolicy::ForceCpu {
            return self.fallback.render_frame(scene, config);
        }
        if self.oversized_picture(scene).is_some() {
            self.surface_scene_error(scene, config)?;
            self.record_cpu_fallback(config.frame, &self.fallback_reason(scene))?;
            return self.fallback.render_frame(scene, config);
        }
        let plan = self.compile_render_plan_cached(scene, config)?;
        let sig = WorkloadSignature::from_plan(&plan);
        let adaptive_rec = self
            .scheduler
            .lock()
            .map(|s| s.recommend(sig))
            .unwrap_or(SelectedBackend::Gpu);
        if adaptive_rec == SelectedBackend::Cpu && !self.is_strict_gpu() {
            let started = Instant::now();
            let img = self.fallback.render_frame(scene, config)?;
            if let Ok(mut sched) = self.scheduler.lock() {
                sched.record_sample(
                    sig,
                    SelectedBackend::Cpu,
                    started.elapsed().as_nanos() as u64,
                );
            }
            return Ok(img);
        }
        let started = Instant::now();
        let (image, _report) = crate::render_ir::RenderExecutor::execute_plan(self, &plan, config)?;
        if let Ok(mut sched) = self.scheduler.lock() {
            sched.record_sample(
                sig,
                SelectedBackend::Gpu,
                started.elapsed().as_nanos() as u64,
            );
        }
        Ok(image)
    }

    #[allow(clippy::type_complexity)]
    fn stream_frames(
        &self,
        total: u32,
        scene_fn: &(dyn Fn(u32) -> Result<Scene, RasterError> + Sync),
        config_fn: &(dyn Fn(u32) -> FrameConfig + Sync),
        sink: &mut dyn FrameSink,
    ) -> Result<(), RasterError> {
        self.ctx.ensure_device_alive()?;
        if total == 0 {
            return Ok(());
        }
        let checked_scene_fn = |frame| {
            let scene = scene_fn(frame)?;
            self.fallback.check_shader_sources(&scene.nodes)?;
            Ok(scene)
        };
        let scene_fn: &(dyn Fn(u32) -> Result<Scene, RasterError> + Sync) = &checked_scene_fn;

        let is_profiling = self.is_profiling_enabled();
        let session_start = Instant::now();

        let first_cfg = config_fn(0);
        let width = first_cfg.width;
        let height = first_cfg.height;

        if width > self.ctx.max_texture_dimension_2d || height > self.ctx.max_texture_dimension_2d {
            self.record_cpu_fallback_frames(
                first_cfg.frame,
                u64::from(total),
                "frame dimensions exceed the GPU texture limit",
            )?;
            let res = self
                .fallback
                .render_stream(total, scene_fn, config_fn, sink);
            if is_profiling {
                let session_wall_ns = session_start.elapsed().as_nanos() as u64;
                self.last_session_wall_ns
                    .store(session_wall_ns, Ordering::Relaxed);
            }
            return res;
        }

        let resource = {
            let mut pool = self
                .frame_resources
                .lock()
                .map_err(|_| RasterError::Init("GPU resource pool mutex poisoned".into()))?;
            pool.entry((width, height))
                .or_insert_with(|| {
                    std::sync::Arc::new(Mutex::new(GpuFrameResources::new(
                        &self.ctx.device,
                        width,
                        height,
                        self.ctx.supports_timestamp_queries,
                    )))
                })
                .clone()
        };
        let mut res = resource
            .lock()
            .map_err(|_| RasterError::Init("GPU frame resource mutex poisoned".into()))?;

        // Keep the whole readback ring occupied before waiting. The previous
        // implementation retained only one in-flight frame, which serialized
        // GPU submission with map/readback and left two persistent slots idle.
        //
        // Frames the GPU path cannot compile are rendered by the CPU rasterizer
        // on worker threads while later frames keep going, then drained in
        // submission order. Rendering them inline would serialize every fallback
        // frame on this thread, which is slower than the multi-threaded native
        // backend for scenes that need an unsupported effect.
        let max_cpu_workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let max_pending = RING_BUFFER_SIZE + max_cpu_workers;
        let mut pending: std::collections::VecDeque<PendingFrame> =
            std::collections::VecDeque::with_capacity(max_pending);
        let mut scratch = Vec::new();

        let outcome = std::thread::scope(|scope| -> Result<(), RasterError> {
            for frame in 0..total {
                // Islands rendered since the last frame can go to the GPU now.
                self.submit_ready_islands(&mut pending, &res, width, height)?;
                let frame_started = Instant::now();
                let decode_before = if is_profiling {
                    self.video_decode_ns.load(Ordering::Relaxed)
                } else {
                    0
                };
                let upload_ns_before = if is_profiling {
                    self.texture_upload_ns.load(Ordering::Relaxed)
                        + self.text_atlas_upload_ns.load(Ordering::Relaxed)
                } else {
                    0
                };
                let upload_bytes_before = if is_profiling {
                    self.gpu_texture_upload_bytes.load(Ordering::Relaxed)
                        + self.text_atlas_upload_bytes.load(Ordering::Relaxed)
                } else {
                    0
                };

                let scene_eval_start = if is_profiling {
                    Some(Instant::now())
                } else {
                    None
                };
                let scene = scene_fn(frame)?;
                let scene_eval_ns = scene_eval_start
                    .map(|t| t.elapsed().as_nanos() as u64)
                    .unwrap_or(0);

                let cfg = config_fn(frame);

                let encode_start = if is_profiling {
                    Some(Instant::now())
                } else {
                    None
                };
                // A scene with an oversized picture goes to a CPU worker whole.
                let oversized = self.oversized_picture(&scene).is_some();
                let compiled = if oversized {
                    None
                } else {
                    compile_scene_with_path_mask(&scene, &self.fallback, (cfg.width, cfg.height))
                };
                let compile_done = encode_start.map(|_| Instant::now());
                let Some((commands, path_mask, asset_decode_ns)) = compiled else {
                    let plan = if oversized {
                        None
                    } else {
                        self.compile_render_plan(&scene, &cfg).ok()
                    };
                    // Failed single-pass compile plus lowering to the plan; taken
                    // before draining frames in flight, which is not compile time.
                    let plan_compile_ns = encode_start
                        .map(|t| t.elapsed().as_nanos() as u64)
                        .unwrap_or(0);
                    // A plan that is one full-frame CPU island renders like any
                    // CPU fallback frame, below.
                    let plan = plan.filter(|plan| {
                        let single_island = plan.pass_order.len() == 1
                            && plan
                                .pass_order
                                .first()
                                .and_then(|pid| plan.graph.pass(*pid))
                                .is_some_and(|p| {
                                    matches!(p.op, crate::render_ir::PassOp::CpuIsland { .. })
                                });
                        !single_island && plan_output_is(plan, width, height)
                    });
                    if let Some(plan) = plan {
                        let meta = DagFrameMeta {
                            frame_idx: frame,
                            frame_started,
                            scene_eval_ns,
                            plan_compile_ns,
                        };
                        if executor::plan_uses_general_dag(&plan) {
                            // The general multi-pass path draws into its own
                            // textures and the layer pool, not the frame ring, so
                            // it can run while earlier frames are in flight. Its
                            // output takes a ring slot like a single-pass frame:
                            // copied out now and read back when drained, so the
                            // GPU works on it while this thread starts the next.
                            //
                            // CPU islands render on a worker first, like CPU
                            // fallback frames. Strict mode refuses them when the
                            // plan runs, so it skips the worker.
                            let islands = if self.is_strict_gpu() {
                                Vec::new()
                            } else {
                                executor::IslandJob::from_plan(&plan)
                            };
                            if !islands.is_empty() {
                                while pending.len() >= max_pending {
                                    self.drain_front(
                                        &mut pending,
                                        &res,
                                        width,
                                        height,
                                        &mut scratch,
                                        sink,
                                    )?;
                                }
                                let (tx, rx) = std::sync::mpsc::channel();
                                let fallback = &self.fallback;
                                let fps = cfg.fps;
                                scope.spawn(move || {
                                    let _ = tx.send(executor::IslandJob::render_all(
                                        &islands, fallback, fps,
                                    ));
                                });
                                pending.push_back(PendingFrame::Island(Box::new(
                                    PendingIslandFrame {
                                        frame_idx: frame,
                                        plan,
                                        cfg,
                                        rx,
                                        ready: None,
                                        frame_started,
                                        scene_eval_ns,
                                        plan_compile_ns,
                                    },
                                )));
                                continue;
                            }
                            while gpu_in_flight(&pending) >= RING_BUFFER_SIZE {
                                self.drain_front(
                                    &mut pending,
                                    &res,
                                    width,
                                    height,
                                    &mut scratch,
                                    sink,
                                )?;
                            }
                            let slot_idx =
                                free_ring_slot(&pending).expect("a ring slot was drained");
                            let in_flight = self.submit_dag_frame(
                                &plan, &cfg, None, &res, slot_idx, width, height, meta,
                            )?;
                            pending.push_back(PendingFrame::Gpu(in_flight));
                            continue;
                        }
                        // The single-pass fast paths of the executor draw into the
                        // frame ring; finish everything in flight first.
                        while !pending.is_empty() {
                            self.drain_front(
                                &mut pending,
                                &res,
                                width,
                                height,
                                &mut scratch,
                                sink,
                            )?;
                        }
                        drop(res);
                        let samples_before =
                            self.profile_samples.lock().map(|s| s.len()).unwrap_or(0);
                        let execute_start = is_profiling.then(Instant::now);
                        let (img, report) =
                            crate::render_ir::RenderExecutor::execute_plan(self, &plan, &cfg)?;
                        let execute_ns = execute_start
                            .map(|t| t.elapsed().as_nanos() as u64)
                            .unwrap_or(0);
                        let enc_start = if is_profiling {
                            Some(Instant::now())
                        } else {
                            None
                        };
                        sink.consume(frame, img.as_raw())?;
                        let enc_ns = enc_start
                            .map(|t| t.elapsed().as_nanos() as u64)
                            .unwrap_or(0);
                        if is_profiling {
                            let total_frame_ns = frame_started.elapsed().as_nanos() as u64;
                            // The executor records its own sample for most plan
                            // shapes; complete it with what only the stream knows
                            // instead of counting the same frame twice.
                            let completed = self
                                .profile_samples
                                .lock()
                                .ok()
                                .and_then(|mut samples| {
                                    if samples.len() <= samples_before {
                                        return None;
                                    }
                                    let last = samples.last_mut()?;
                                    last.frame_idx = frame;
                                    last.scene_eval_ns = scene_eval_ns;
                                    last.scene_compile_ns += plan_compile_ns;
                                    last.compile_encode_ns += plan_compile_ns;
                                    last.video_encode_ns += enc_ns;
                                    last.total_frame_ns = total_frame_ns;
                                    Some(())
                                })
                                .is_some();
                            if !completed {
                                self.record_profile_sample(FrameProfileSample {
                                    frame_idx: frame,
                                    scene_eval_ns,
                                    decode_ns: 0,
                                    upload_ns: 0,
                                    upload_bytes: report.cpu_island_upload_bytes,
                                    compile_encode_ns: plan_compile_ns + execute_ns,
                                    scene_compile_ns: plan_compile_ns,
                                    encode_submit_ns: execute_ns,
                                    cpu_render_ns: 0,
                                    submission_wait_ns: 0,
                                    gpu_exec_ns: None,
                                    readback_ns: 0,
                                    readback_bytes: u64::from(width) * u64::from(height) * 4,
                                    video_encode_ns: enc_ns,
                                    total_frame_ns,
                                    cpu_fallback: report.cpu_island_passes > 0
                                        && report.gpu_passes == 0,
                                });
                            }
                        }
                        res = resource.lock().map_err(|_| {
                            RasterError::Init("GPU frame resource mutex poisoned".into())
                        })?;
                        continue;
                    }
                    self.surface_scene_error(&scene, &cfg)?;
                    self.record_cpu_fallback(cfg.frame, &self.fallback_reason(&scene))?;
                    while pending.len() >= max_pending {
                        self.drain_front(&mut pending, &res, width, height, &mut scratch, sink)?;
                    }
                    let (tx, rx) = std::sync::mpsc::channel();
                    let fallback = &self.fallback;
                    scope.spawn(move || {
                        let started = Instant::now();
                        let rendered = fallback
                            .render_frame(&scene, &cfg)
                            .map(|img| (img, started.elapsed().as_nanos() as u64));
                        let _ = tx.send(rendered);
                    });
                    pending.push_back(PendingFrame::Cpu(PendingCpuFrame {
                        frame_idx: frame,
                        rx,
                        frame_started,
                        scene_eval_ns,
                    }));
                    continue;
                };

                // Slots are handed out per GPU frame, not per stream frame, so CPU
                // fallback frames in between do not skip a slot. Do not reuse a slot
                // until its oldest submission has been consumed; FIFO draining
                // preserves the stream's frame order.
                while gpu_in_flight(&pending) >= RING_BUFFER_SIZE {
                    self.drain_front(&mut pending, &res, width, height, &mut scratch, sink)?;
                }
                let slot_idx = free_ring_slot(&pending).expect("a ring slot was drained");

                // Submit this frame to GPU. Only this call counts as encode and
                // submit time: the ring drain above waits on an older frame,
                // which is already reported as that frame's fence wait.
                let submit_start = is_profiling.then(Instant::now);
                let submitted = self.submit_frame_to_slot(FrameSubmission {
                    commands: &commands,
                    path_mask: path_mask.as_ref(),
                    width,
                    height,
                    sampling_fps: cfg.fps,
                    slot: res.slot(&self.ctx.device, slot_idx),
                    readback: true,
                    base: None,
                    resolve_override: None,
                })?;
                let submission_index = submitted.submission_index;
                let rx = submitted.readback_rx;
                let query_rx = submitted.query_rx;
                let submit_total_ns = submit_start
                    .map(|t| t.elapsed().as_nanos() as u64)
                    .unwrap_or(0);
                let compile_total_ns = match (encode_start, compile_done) {
                    (Some(start), Some(done)) => done.duration_since(start).as_nanos() as u64,
                    _ => 0,
                };
                let encode_total_ns = compile_total_ns + submit_total_ns;

                let (decode_ns, upload_ns, upload_bytes, compile_encode_ns) = if is_profiling {
                    let decode_after = self.video_decode_ns.load(Ordering::Relaxed);
                    let upload_ns_after = self.texture_upload_ns.load(Ordering::Relaxed)
                        + self.text_atlas_upload_ns.load(Ordering::Relaxed);
                    let upload_bytes_after = self.gpu_texture_upload_bytes.load(Ordering::Relaxed)
                        + self.text_atlas_upload_bytes.load(Ordering::Relaxed);

                    let video_decode_diff = decode_after.saturating_sub(decode_before);
                    let dec_ns = video_decode_diff.saturating_add(asset_decode_ns);
                    let upl_ns = upload_ns_after.saturating_sub(upload_ns_before);
                    let upl_bytes = upload_bytes_after.saturating_sub(upload_bytes_before);
                    let comp_enc_ns = encode_total_ns
                        .saturating_sub(upl_ns)
                        .saturating_sub(asset_decode_ns);
                    (dec_ns, upl_ns, upl_bytes, comp_enc_ns)
                } else {
                    (0, 0, 0, 0)
                };

                self.gpu_frame_count.fetch_add(1, Ordering::Relaxed);

                pending.push_back(PendingFrame::Gpu(InFlight {
                    frame_idx: frame,
                    slot_idx,
                    submission_index,
                    rx: rx.expect("readback was requested for render_stream"),
                    query_rx,
                    frame_started,
                    scene_eval_ns,
                    decode_ns,
                    upload_ns,
                    upload_bytes,
                    compile_encode_ns,
                    scene_compile_ns: compile_total_ns.saturating_sub(asset_decode_ns),
                    encode_submit_ns: compile_encode_ns
                        .saturating_sub(compile_total_ns.saturating_sub(asset_decode_ns)),
                    cpu_render_ns: 0,
                    cpu_fallback: false,
                }));
            }

            // Drain any remaining in-flight frame at the end of the stream
            while !pending.is_empty() {
                self.drain_front(&mut pending, &res, width, height, &mut scratch, sink)?;
            }
            Ok(())
        });
        if outcome.is_err() && !pending.is_empty() {
            // A failed or cancelled stream leaves frames in flight whose ring
            // buffers would stay mapped, and the next render of this size
            // would fail to submit into them.
            if let Ok(res) = resource.lock() {
                self.abandon_pending(pending.drain(..), &res);
            }
        }
        outcome?;

        if is_profiling {
            let session_wall_ns = session_start.elapsed().as_nanos() as u64;
            self.last_session_wall_ns
                .store(session_wall_ns, Ordering::Relaxed);
        }

        Ok(())
    }
}

/// Whether `plan`'s output surface is `width` x `height`, the size of the
/// stream's readback ring.
fn plan_output_is(plan: &crate::render_ir::ExecutionPlan, width: u32, height: u32) -> bool {
    plan.graph.output.is_some_and(|output| {
        plan.graph
            .resources
            .iter()
            .any(|res| res.id == output && res.width == width && res.height == height)
    })
}
