//! Thread-safe Lottie animation asset cache and headless rasterizer.

use crate::backend::RasterError;
use crate::frame_cache::{FrameCacheConfig, FrameCacheKey, FrameCacheManager};
use image::RgbaImage;
use rasterlottie::{Animation, RenderConfig, Renderer};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Cached Lottie animation entry.
struct CachedLottie {
    animation: Animation,
    width: f32,
    height: f32,
    total_frames: f32,
    frame_rate: f32,
    cache_id: String,
}

/// Basic metadata for a Lottie animation, equivalent to Remotion's
/// `getLottieMetadata()` result.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LottieMetadata {
    pub width: f32,
    pub height: f32,
    pub frame_rate: f32,
    pub duration_in_frames: f32,
}

/// Read Lottie dimensions, frame rate, and duration without rasterizing it.
pub fn get_lottie_metadata(
    src: impl AsRef<std::path::Path>,
) -> Result<LottieMetadata, RasterError> {
    let path = src.as_ref();
    let json_content = std::fs::read_to_string(path).map_err(|e| RasterError::ImageAsset {
        path: path.display().to_string(),
        reason: format!("failed to read Lottie file: {e}"),
    })?;
    let animation =
        Animation::from_json_str(&json_content).map_err(|e| RasterError::ImageAsset {
            path: path.display().to_string(),
            reason: format!("failed to parse Lottie JSON: {e}"),
        })?;
    Ok(LottieMetadata {
        width: animation.width as f32,
        height: animation.height as f32,
        frame_rate: if animation.frame_rate > 0.0 {
            animation.frame_rate
        } else {
            30.0
        },
        duration_in_frames: (animation.out_point - animation.in_point).max(1.0),
    })
}

pub(crate) struct LottieCache {
    animations: Mutex<HashMap<PathBuf, Arc<CachedLottie>>>,
    rendered_frames: FrameCacheManager,
}

impl Default for LottieCache {
    fn default() -> Self {
        Self {
            animations: Mutex::new(HashMap::new()),
            rendered_frames: FrameCacheManager::default(),
        }
    }
}

impl LottieCache {
    pub(crate) fn with_rendered_frame_cache_bytes(max_bytes: usize) -> Self {
        Self {
            animations: Mutex::new(HashMap::new()),
            rendered_frames: FrameCacheManager::new(FrameCacheConfig::new(max_bytes)),
        }
    }

    /// Loads or retrieves a parsed Lottie animation.
    fn get_or_load(
        &self,
        src: &str,
        policy: &crate::security::MediaSecurityPolicy,
    ) -> Result<(Arc<CachedLottie>, PathBuf), RasterError> {
        let canonical = policy.validate_path(src).map_err(|e| match e {
            RasterError::MediaAsset { path, reason } => RasterError::ImageAsset { path, reason },
            other => other,
        })?;

        let mut cache = self.animations.lock().expect("lottie cache poisoned");
        if let Some(entry) = cache.get(&canonical) {
            return Ok((Arc::clone(entry), canonical));
        }

        let json_content =
            std::fs::read_to_string(&canonical).map_err(|e| RasterError::ImageAsset {
                path: canonical.display().to_string(),
                reason: format!("failed to read Lottie file: {e}"),
            })?;

        let animation =
            Animation::from_json_str(&json_content).map_err(|e| RasterError::ImageAsset {
                path: canonical.display().to_string(),
                reason: format!("failed to parse Lottie JSON: {e}"),
            })?;

        let width = animation.width as f32;
        let height = animation.height as f32;
        let total_frames = animation.out_point - animation.in_point;
        let frame_rate = animation.frame_rate;

        let entry = Arc::new(CachedLottie {
            animation,
            width,
            height,
            total_frames: total_frames.max(1.0),
            frame_rate: if frame_rate > 0.0 { frame_rate } else { 30.0 },
            cache_id: encode_path_for_cache(&canonical),
        });

        cache.insert(canonical.clone(), Arc::clone(&entry));
        Ok((entry, canonical))
    }

    /// Renders a specific frame of a Lottie animation at `target_w x target_h`.
    #[allow(dead_code)]
    pub(crate) fn render(
        &self,
        src: &str,
        time_secs: f64,
        target_w: u32,
        target_h: u32,
        loop_behavior: crate::gif_cache::LoopBehavior,
    ) -> Result<Arc<RgbaImage>, RasterError> {
        self.render_with_policy(
            src,
            time_secs,
            target_w,
            target_h,
            loop_behavior,
            &crate::security::MediaSecurityPolicy::default(),
        )
    }

    /// Renders a specific frame validating against a security policy.
    pub(crate) fn render_with_policy(
        &self,
        src: &str,
        time_secs: f64,
        target_w: u32,
        target_h: u32,
        loop_behavior: crate::gif_cache::LoopBehavior,
        policy: &crate::security::MediaSecurityPolicy,
    ) -> Result<Arc<RgbaImage>, RasterError> {
        let (entry, canonical) = self.get_or_load(src, policy)?;

        let total_duration_secs = (entry.total_frames / entry.frame_rate) as f64;
        let effective_time = match loop_behavior {
            crate::gif_cache::LoopBehavior::Loop => {
                if total_duration_secs > 0.0 {
                    (time_secs % total_duration_secs + total_duration_secs) % total_duration_secs
                } else {
                    0.0
                }
            }
            crate::gif_cache::LoopBehavior::Pause => time_secs.max(0.0).min(total_duration_secs),
            crate::gif_cache::LoopBehavior::Unmount => {
                if time_secs >= total_duration_secs {
                    return Ok(Arc::new(RgbaImage::new(1, 1)));
                }
                time_secs.max(0.0)
            }
        };

        // Calculate frame index
        let frame_idx = (entry.animation.in_point + (effective_time as f32 * entry.frame_rate))
            .clamp(entry.animation.in_point, entry.animation.out_point);

        // `frame_idx` may be fractional when the composition and animation
        // frame rates differ. Keep those requests distinct in the cache.
        let key = FrameCacheKey::new(
            entry.cache_id.clone(),
            u64::from(frame_idx.to_bits()),
            target_w,
            target_h,
            0,
        );

        if let Some(rendered) = self.rendered_frames.get(&key) {
            return Ok(rendered);
        }

        let scale = if entry.width > 0.0 {
            (target_w as f32 / entry.width)
                .min(target_h as f32 / entry.height)
                .max(0.01)
        } else {
            1.0
        };

        let mut config = RenderConfig::default();
        config.scale = scale;

        let renderer = Renderer::default();
        let frame = renderer
            .render_frame(&entry.animation, frame_idx, config)
            .map_err(|e| RasterError::ImageAsset {
                path: canonical.display().to_string(),
                reason: format!("Lottie render error: {e}"),
            })?;

        // rasterlottie draws premultiplied pixels; images are straight alpha.
        let mut pixels = frame.pixels;
        crate::alpha::demultiply_alpha(&mut pixels);
        let img = RgbaImage::from_raw(frame.width, frame.height, pixels).ok_or_else(|| {
            RasterError::ImageAsset {
                path: canonical.display().to_string(),
                reason: "failed to construct RgbaImage from Lottie frame pixels".into(),
            }
        })?;
        let arc_img = Arc::new(img);

        self.rendered_frames.insert(key, Arc::clone(&arc_img));

        Ok(arc_img)
    }
}

fn encode_path_for_cache(path: &Path) -> String {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    let bytes = path.as_os_str().as_encoded_bytes();
    let mut encoded = String::with_capacity(bytes.len().saturating_mul(2));

    for byte in bytes {
        encoded.push(char::from(HEX_DIGITS[(byte >> 4) as usize]));
        encoded.push(char::from(HEX_DIGITS[(byte & 0x0f) as usize]));
    }

    encoded
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gif_cache::LoopBehavior;

    const ANIMATED_LOTTIE: &str = r#"
    {
      "v":"5.7.6",
      "fr":30,
      "ip":0,
      "op":30,
      "w":100,
      "h":100,
      "layers":[{
        "nm":"Shape Layer 1",
        "ind":1,
        "ty":4,
        "shapes":[{
          "ty":"gr",
          "it":[
            {"ty":"rc","p":{"a":1,"k":[
              {"t":0,"s":[10,50],"e":[90,50],"i":{"x":[1,1],"y":[1,1]},"o":{"x":[0,0],"y":[0,0]}},
              {"t":2,"s":[90,50]}
            ]},"s":{"a":0,"k":[10,10]},"r":{"a":0,"k":0}},
            {"ty":"fl","c":{"a":0,"k":[1,0,0,1]},"o":{"a":0,"k":100}},
            {"ty":"tr","a":{"a":0,"k":[0,0]},"p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},"r":{"a":0,"k":0},"o":{"a":0,"k":100}}
          ]
        }]
      }]
    }
    "#;

    const ONE_SECOND_LOTTIE: &str = r#"
    {
      "v":"5.7.6",
      "fr":30,
      "ip":0,
      "op":30,
      "w":100,
      "h":100,
      "layers":[{
        "nm":"Shape Layer 1",
        "ind":1,
        "ty":4,
        "shapes":[{
          "ty":"gr",
          "it":[
            {"ty":"rc","p":{"a":0,"k":[50,50]},"s":{"a":0,"k":[10,10]},"r":{"a":0,"k":0}},
            {"ty":"fl","c":{"a":0,"k":[1,0,0,1]},"o":{"a":0,"k":100}},
            {"ty":"tr","a":{"a":0,"k":[0,0]},"p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},"r":{"a":0,"k":0},"o":{"a":0,"k":100}}
          ]
        }]
      }]
    }
    "#;

    fn direct_render(frame_idx: f32) -> RgbaImage {
        let animation = Animation::from_json_str(ANIMATED_LOTTIE).unwrap();
        let mut frame = Renderer::default()
            .render_frame(&animation, frame_idx, RenderConfig::default())
            .unwrap();
        crate::alpha::demultiply_alpha(&mut frame.pixels);
        RgbaImage::from_raw(frame.width, frame.height, frame.pixels).unwrap()
    }

    #[test]
    fn fractional_frame_cache_keys_preserve_frame_and_request_order() {
        let temp_dir = tempfile::tempdir().unwrap();
        let animation_path = temp_dir.path().join("fractional-frames.json");
        std::fs::write(&animation_path, ANIMATED_LOTTIE).unwrap();
        let animation_path = animation_path.to_str().unwrap();

        // Both positions round to frame 0 in the old cache key, though they
        // produce visibly different positions in this fast-moving animation.
        let early_frame = 0.25_f32;
        let late_frame = 0.49_f32;
        let expected_early = direct_render(early_frame);
        let expected_late = direct_render(late_frame);
        assert_ne!(expected_early, expected_late);

        let render = |cache: &LottieCache, frame: f32| {
            cache
                .render(
                    animation_path,
                    f64::from(frame) / 30.0,
                    100,
                    100,
                    LoopBehavior::Pause,
                )
                .unwrap()
        };

        let forward_cache = LottieCache::default();
        let forward_early = render(&forward_cache, early_frame);
        let forward_late = render(&forward_cache, late_frame);
        assert_eq!(forward_early.as_ref(), &expected_early);
        assert_eq!(forward_late.as_ref(), &expected_late);

        let reverse_cache = LottieCache::default();
        let reverse_late = render(&reverse_cache, late_frame);
        let reverse_early = render(&reverse_cache, early_frame);
        assert_eq!(reverse_late.as_ref(), &expected_late);
        assert_eq!(reverse_early.as_ref(), &expected_early);
    }

    #[test]
    fn unmount_uses_a_half_open_animation_duration() {
        let temp_dir = tempfile::tempdir().unwrap();
        let animation_path = temp_dir.path().join("unmount-boundary.json");
        std::fs::write(&animation_path, ONE_SECOND_LOTTIE).unwrap();
        let animation_path = animation_path.to_str().unwrap();
        let cache = LottieCache::default();

        let render = |time_secs| {
            cache
                .render(animation_path, time_secs, 100, 100, LoopBehavior::Unmount)
                .unwrap()
        };

        let just_before_end = render(1.0 - 1e-6);
        let at_end = render(1.0);
        let just_after_end = render(1.0 + 1e-6);

        assert_eq!(just_before_end.dimensions(), (100, 100));
        assert_eq!(at_end.dimensions(), (1, 1));
        assert_eq!(just_after_end.dimensions(), (1, 1));
    }

    #[test]
    fn rendered_frame_cache_evicts_lru_entries_within_byte_budget() {
        let temp_dir = tempfile::tempdir().unwrap();
        let animation_path = temp_dir.path().join("bounded-cache.json");
        std::fs::write(&animation_path, ANIMATED_LOTTIE).unwrap();
        let animation_path = animation_path.to_str().unwrap();
        let frame_bytes = 100 * 100 * 4;
        let max_bytes = frame_bytes * 2;
        let cache = LottieCache::with_rendered_frame_cache_bytes(max_bytes);
        let (entry, _) = cache
            .get_or_load(
                animation_path,
                &crate::security::MediaSecurityPolicy::default(),
            )
            .unwrap();

        let times = [3.0_f32, 6.0, 9.0].map(|frame| f64::from(frame) / 30.0);
        let keys = times.map(|time_secs| {
            let frame_idx = (time_secs as f32 * entry.frame_rate)
                .clamp(entry.animation.in_point, entry.animation.out_point);
            FrameCacheKey::new(
                entry.cache_id.clone(),
                u64::from(frame_idx.to_bits()),
                100,
                100,
                0,
            )
        });

        for time_secs in times {
            cache
                .render(animation_path, time_secs, 100, 100, LoopBehavior::Pause)
                .unwrap();
        }

        let metrics = cache.rendered_frames.metrics();
        assert_eq!(metrics.max_bytes, max_bytes);
        assert_eq!(metrics.entry_count, 2);
        assert!(metrics.current_bytes <= max_bytes);
        assert!(metrics.evictions >= 1);
        assert!(!cache.rendered_frames.contains(&keys[0]));
        assert!(cache.rendered_frames.contains(&keys[1]));
        assert!(cache.rendered_frames.contains(&keys[2]));
    }
}
