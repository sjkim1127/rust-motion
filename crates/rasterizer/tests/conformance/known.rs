//! Backend bugs the suite has found and that are not fixed yet.
//!
//! An entry keeps CI green without hiding the case: it is reported as `known`,
//! it fails if the difference grows past `limit`, and it fails once the backend
//! agrees with the reference again, so the entry has to be removed with the fix.

pub struct Known {
    pub backend: &'static str,
    pub name: &'static str,
    /// Largest accepted mean difference; for golden cases, largest channel difference.
    pub limit: f64,
    pub reason: &'static str,
}

const fn known(
    backend: &'static str,
    name: &'static str,
    limit: f64,
    reason: &'static str,
) -> Known {
    Known {
        backend,
        name,
        limit,
        reason,
    }
}

const SCREEN: &str = "screen blend state drops the destination term (dst_factor must be One)";
const MIN_MAX: &str = "darken and lighten use Min/Max blend states, wrong for translucent sources";
const VIGNETTE: &str = "vignette is applied to each primitive instead of the composited layer";
const NEAREST: &str = "image and video textures are sampled nearest, the CPU samples bilinearly";
const METAL_FONT: &str = "the Metal executor rasterizes with a headless font cache: text is blocks";

const KNOWN: &[Known] = &[
    known("wgpu", "screen", 15.0, SCREEN),
    // The golden case of the same name uses an opaque source.
    known("wgpu", "golden:screen", 240.0, SCREEN),
    known("wgpu", "darken", 3.0, MIN_MAX),
    known("wgpu", "lighten", 1.5, MIN_MAX),
    known("wgpu", "vignette", 9.0, VIGNETTE),
    known("wgpu", "fit_cover", 2.0, NEAREST),
    known("wgpu", "fit_fill", 2.0, NEAREST),
    known("wgpu", "h264_frame", 3.0, NEAREST),
    known("metal", "sizes_and_weights", 55.0, METAL_FONT),
    known("metal", "fractal_noise_between_2d", 11.0, METAL_FONT),
];

pub fn find(backend: &str, name: &str) -> Option<&'static Known> {
    KNOWN
        .iter()
        .find(|k| k.backend == backend && k.name == name)
}

/// Entries for `backend` that no case looked up, for example after a rename.
pub fn unused<'a>(backend: &'a str, seen: &'a [String]) -> impl Iterator<Item = &'static str> + 'a {
    KNOWN
        .iter()
        .filter(move |k| k.backend == backend && !seen.iter().any(|s| s == k.name))
        .map(|k| k.name)
}
