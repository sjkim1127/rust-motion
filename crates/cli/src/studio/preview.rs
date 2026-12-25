//! Deterministic `tiny-skia` preview rendering and revision-aware frame caching.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use rust_motion_composition::{NativeCompositionContext, TimeEventSchedule};
use rust_motion_project::Project;
use rust_motion_rasterizer::{FrameConfig, RasterizerBackend, TinySkiaBackend};

use crate::composition_shim::ProjectTimelineComposition;

/// Maximum preview frames cached in memory for scrubbing.
pub(super) const PREVIEW_CACHE_CAPACITY: usize = 32;

/// Upper bound on concurrent preview renders across all HTTP/WS clients.
pub(super) const MAX_CONCURRENT_RENDERS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PreviewCacheKey {
    pub(super) revision: u64,
    pub(super) composition_override: Option<String>,
    pub(super) frame: u32,
    pub(super) width: u32,
    pub(super) height: u32,
}

#[derive(Clone)]
struct StudioCachedFrame {
    key: PreviewCacheKey,
    png: Arc<Vec<u8>>,
}

#[derive(Default)]
pub(super) struct PreviewCache {
    entries: Mutex<VecDeque<StudioCachedFrame>>,
}

impl PreviewCache {
    pub(super) fn new() -> Self {
        Self {
            entries: Mutex::new(VecDeque::with_capacity(PREVIEW_CACHE_CAPACITY)),
        }
    }

    pub(super) fn get(&self, key: &PreviewCacheKey) -> Option<Arc<Vec<u8>>> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        entries
            .iter()
            .find(|entry| &entry.key == key)
            .map(|entry| Arc::clone(&entry.png))
    }

    pub(super) fn insert(&self, key: PreviewCacheKey, png: Arc<Vec<u8>>) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(pos) = entries.iter().position(|entry| entry.key == key) {
            entries.remove(pos);
        }
        while entries.len() >= PREVIEW_CACHE_CAPACITY {
            entries.pop_front();
        }
        entries.push_back(StudioCachedFrame { key, png });
    }
}

/// Render a single frame from the live [`Project`] using the CPU reference rasterizer.
///
/// When `composition_override` is `None` and the project defines tracks, clips are
/// evaluated through [`ProjectTimelineComposition`] so live preview matches
/// `rust-motion render-project`.
pub(super) fn render_project_frame(
    project: &Project,
    composition_override: Option<&str>,
    frame: u32,
) -> anyhow::Result<Vec<u8>> {
    let registry = crate::built_in_registry();
    let width = project.settings.width.max(1);
    let height = project.settings.height.max(1);
    let fps = project.settings.fps;
    let duration_in_frames = project.settings.duration.max(1);

    let time_events = TimeEventSchedule::new(project.events.clone())
        .map_err(|err| anyhow::anyhow!(err.to_string()))?;

    let ctx = NativeCompositionContext {
        width,
        height,
        fps,
        duration_in_frames,
    };

    let scene = if let Some(override_id) = composition_override {
        let comp = registry.get(override_id)?;
        let prepared = comp.prepare_with_time_events(&project.props, ctx, time_events)?;
        prepared.render(frame)?
    } else if !project.tracks.is_empty() {
        let timeline = ProjectTimelineComposition {
            id: project.composition.clone(),
            clips: project
                .tracks
                .iter()
                .flat_map(|track| track.clips.iter().cloned())
                .collect(),
            registry,
        };
        let prepared = timeline
            .prepare_with_time_events(&project.props, ctx, time_events)
            .map_err(|err| anyhow::anyhow!(err.to_string()))?;
        prepared.render(frame)?
    } else {
        let comp = registry.get(&project.composition)?;
        let prepared = comp.prepare_with_time_events(&project.props, ctx, time_events)?;
        prepared.render(frame)?
    };

    let backend = TinySkiaBackend::new();
    let frame_cfg = FrameConfig::new(width, height, frame, fps);
    let rgba = backend.render_frame(&scene, &frame_cfg)?;

    crate::serve::preview_png(rgba)
}

use crate::composition::Composition;
