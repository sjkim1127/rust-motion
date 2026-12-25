//! Thread-safe decoded raster image cache shared by frame renders.

use crate::backend::RasterError;
use crate::scene::ImageFit;
use crate::security::MediaSecurityPolicy;
use crate::tiny_skia_backend::media::{fit_image_with_filter, is_opaque, rgba_to_pixmap};
use base64::Engine as _;
use image::RgbaImage;
use resvg::usvg::{ImageHrefResolver, ImageHrefStringResolverFn, Options, Resolvers, Tree};
use std::collections::{HashMap, VecDeque};
use std::mem::{discriminant, Discriminant};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use tiny_skia::Pixmap;

/// Resolve non-`data:` image references found inside an SVG under `policy`.
///
/// usvg's default resolver reads any path it is given, so a sandboxed policy has
/// to validate the reference first. The first reference that leaves the sandbox
/// is recorded in `violation`. Other unusable references are skipped, as usvg
/// does by default.
fn svg_file_resolver<'a>(
    policy: &'a MediaSecurityPolicy,
    violation: &'a OnceLock<RasterError>,
) -> ImageHrefStringResolverFn<'a> {
    let read_file = ImageHrefResolver::default_string_resolver();
    Box::new(move |href, options, resolvers| {
        if matches!(policy, MediaSecurityPolicy::Permissive) {
            return read_file(href, options, resolvers);
        }
        let path = options.get_abs_path(Path::new(href));
        match policy.validate_path(path.to_str()?) {
            // Read the canonical path that was checked, not the original href.
            Ok(canonical) => read_file(canonical.to_str()?, options, resolvers),
            Err(error @ RasterError::SecurityViolation { .. }) => {
                let _ = violation.set(error);
                None
            }
            Err(error) => {
                tracing::warn!(%error, "skipped unresolvable SVG image reference");
                None
            }
        }
    })
}

fn rasterize_svg(
    bytes: &[u8],
    source: &str,
    policy: &MediaSecurityPolicy,
) -> Result<RgbaImage, RasterError> {
    let violation = OnceLock::new();
    let options = Options::default();
    // Nested SVG images are parsed with these same resolvers, so the policy
    // also applies to references inside them.
    let resolvers = Resolvers {
        image_href: ImageHrefResolver {
            resolve_data: ImageHrefResolver::default_data_resolver(),
            resolve_string: svg_file_resolver(policy, &violation),
        },
    };
    let parsed = Tree::from_data(bytes, &options, &resolvers);
    drop(resolvers);
    if let Some(error) = violation.into_inner() {
        return Err(error);
    }
    let tree = parsed.map_err(|error| RasterError::ImageAsset {
        path: source.to_string(),
        reason: format!("invalid SVG: {error}"),
    })?;
    let size = tree.size().to_int_size();
    let mut pixmap =
        resvg::tiny_skia::Pixmap::new(size.width(), size.height()).ok_or_else(|| {
            RasterError::ImageAsset {
                path: source.to_string(),
                reason: "SVG has invalid or zero dimensions".into(),
            }
        })?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    // resvg draws premultiplied pixels; images are straight alpha.
    let mut pixels = pixmap.take();
    crate::alpha::demultiply_alpha(&mut pixels);
    RgbaImage::from_raw(size.width(), size.height(), pixels).ok_or_else(|| {
        RasterError::ImageAsset {
            path: source.to_string(),
            reason: "failed to construct RGBA image from SVG".into(),
        }
    })
}

pub(crate) struct ImageCache {
    decoded: Mutex<ImageCacheState>,
    fitted: Mutex<FittedState>,
    max_bytes: usize,
}

/// A resized image and whether all of its pixels are opaque.
pub(crate) struct Fitted {
    pub(crate) pixmap: Pixmap,
    pub(crate) opaque: bool,
}

/// Source address, destination width and height, and fit.
type FittedKey = (usize, u32, u32, Discriminant<ImageFit>);

/// Images resized to their destination. The `Weak` keeps the source address of
/// a key from being reused while the entry exists.
#[derive(Default)]
struct FittedState {
    entries: HashMap<FittedKey, (Weak<RgbaImage>, Arc<Fitted>)>,
    lru: VecDeque<FittedKey>,
    bytes: usize,
}

impl FittedState {
    fn get(&mut self, key: FittedKey) -> Option<Arc<Fitted>> {
        let (_, fitted) = self.entries.get(&key)?;
        let fitted = Arc::clone(fitted);
        self.lru.retain(|entry| *entry != key);
        self.lru.push_back(key);
        Some(fitted)
    }

    fn insert(
        &mut self,
        key: FittedKey,
        source: Weak<RgbaImage>,
        fitted: Arc<Fitted>,
        max_bytes: usize,
    ) {
        let size = fitted.pixmap.data().len();
        if size > max_bytes || self.entries.contains_key(&key) {
            return;
        }
        self.entries.insert(key, (source, fitted));
        self.lru.push_back(key);
        self.bytes += size;
        while self.bytes > max_bytes {
            let Some(oldest) = self.lru.pop_front() else {
                break;
            };
            if let Some((_, evicted)) = self.entries.remove(&oldest) {
                self.bytes -= evicted.pixmap.data().len();
            }
        }
    }
}

const MAX_DATA_URI_BYTES: usize = 32 * 1024 * 1024;
/// Default decoded image cache budget for the native backend.
pub const DEFAULT_IMAGE_CACHE_BYTES: usize = 256 * 1024 * 1024;

#[derive(Default)]
struct ImageCacheState {
    images: HashMap<String, Arc<RgbaImage>>,
    lru: VecDeque<String>,
    bytes: usize,
}

impl ImageCacheState {
    fn get(&mut self, key: &str) -> Option<Arc<RgbaImage>> {
        let image = self.images.get(key).cloned()?;
        self.lru.retain(|entry| entry != key);
        self.lru.push_back(key.to_string());
        Some(image)
    }

    fn insert(&mut self, key: String, image: Arc<RgbaImage>, max_bytes: usize) -> Arc<RgbaImage> {
        if let Some(existing) = self.get(&key) {
            return existing;
        }
        let size = image.as_raw().len();
        self.images.insert(key.clone(), Arc::clone(&image));
        self.lru.push_back(key);
        self.bytes = self.bytes.saturating_add(size);
        while self.bytes > max_bytes {
            let Some(oldest) = self.lru.pop_front() else {
                break;
            };
            if let Some(evicted) = self.images.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(evicted.as_raw().len());
            }
        }
        image
    }
}

impl Default for ImageCache {
    fn default() -> Self {
        Self::with_max_bytes(DEFAULT_IMAGE_CACHE_BYTES)
    }
}

impl ImageCache {
    pub(crate) fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            decoded: Mutex::new(ImageCacheState::default()),
            fitted: Mutex::new(FittedState::default()),
            max_bytes: max_bytes.max(1),
        }
    }

    /// `source` resized into a `width` x `height` pixmap, resized once for as
    /// long as the entry stays within the cache budget. `None` when the
    /// rasterizer cannot hold those dimensions.
    pub(crate) fn fitted(
        &self,
        source: &Arc<RgbaImage>,
        width: u32,
        height: u32,
        fit: ImageFit,
    ) -> Option<Arc<Fitted>> {
        let key = (
            Arc::as_ptr(source) as usize,
            width,
            height,
            discriminant(&fit),
        );
        let lock = || self.fitted.lock().expect("fitted image lock poisoned");
        if let Some(fitted) = lock().get(key) {
            return Some(fitted);
        }
        // Resized outside the lock so that frames do not wait on each other.
        let pixmap = rgba_to_pixmap(fit_image_with_filter(
            source,
            width,
            height,
            fit,
            image::imageops::FilterType::Lanczos3,
        ))?;
        let fitted = Arc::new(Fitted {
            opaque: is_opaque(&pixmap),
            pixmap,
        });
        lock().insert(
            key,
            Arc::downgrade(source),
            Arc::clone(&fitted),
            self.max_bytes,
        );
        Some(fitted)
    }

    #[allow(dead_code)]
    pub(crate) fn load(&self, src: &str) -> Result<Arc<RgbaImage>, RasterError> {
        self.load_with_policy(src, &crate::security::MediaSecurityPolicy::default())
    }

    pub(crate) fn load_with_policy(
        &self,
        src: &str,
        policy: &crate::security::MediaSecurityPolicy,
    ) -> Result<Arc<RgbaImage>, RasterError> {
        let trimmed = src.trim();
        if let Some(data) = trimmed.strip_prefix("data:") {
            return self.load_data_uri(trimmed, data, policy);
        }

        let canonical = policy.validate_path(trimmed).map_err(|e| match e {
            RasterError::MediaAsset { path, reason } => RasterError::ImageAsset { path, reason },
            other => other,
        })?;

        let key = canonical.display().to_string();
        if let Some(image) = self
            .decoded
            .lock()
            .expect("image cache lock poisoned")
            .get(&key)
        {
            return Ok(image);
        }

        // Decode outside the global cache lock so different assets can load in
        // parallel. A second lookup below prevents replacing an image decoded
        // concurrently for the same key.
        let bytes = std::fs::read(&canonical).map_err(|error| RasterError::ImageAsset {
            path: canonical.display().to_string(),
            reason: error.to_string(),
        })?;
        let decoded = if canonical
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
        {
            rasterize_svg(&bytes, &canonical.display().to_string(), policy)?
        } else if canonical
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("dng"))
            || rust_motion_dng::sniff(&bytes)
        {
            let dng_img = rust_motion_dng::decode(&bytes).map_err(|e| RasterError::ImageAsset {
                path: canonical.display().to_string(),
                reason: format!("failed to decode DNG: {e}"),
            })?;
            let mut rgba_bytes = Vec::with_capacity(dng_img.width * dng_img.height * 4);
            for px in dng_img.rgba.chunks_exact(4) {
                let to_srgb = |c: f32| -> u8 {
                    let s = if c <= 0.0031308 {
                        12.92 * c
                    } else {
                        1.055 * c.powf(1.0 / 2.4) - 0.055
                    };
                    (s * 255.0).clamp(0.0, 255.0).round() as u8
                };
                rgba_bytes.push(to_srgb(px[0]));
                rgba_bytes.push(to_srgb(px[1]));
                rgba_bytes.push(to_srgb(px[2]));
                rgba_bytes.push((px[3] * 255.0).clamp(0.0, 255.0).round() as u8);
            }
            RgbaImage::from_raw(dng_img.width as u32, dng_img.height as u32, rgba_bytes)
                .ok_or_else(|| RasterError::ImageAsset {
                    path: canonical.display().to_string(),
                    reason: "failed to construct RGBA image from DNG".into(),
                })?
        } else {
            image::load_from_memory(&bytes)
                .map_err(|error| RasterError::ImageAsset {
                    path: canonical.display().to_string(),
                    reason: error.to_string(),
                })?
                .to_rgba8()
        };
        let decoded = Arc::new(decoded);
        let mut cache = self.decoded.lock().expect("image cache lock poisoned");
        Ok(cache.insert(key, decoded, self.max_bytes))
    }

    fn load_data_uri(
        &self,
        src: &str,
        data: &str,
        policy: &MediaSecurityPolicy,
    ) -> Result<Arc<RgbaImage>, RasterError> {
        if let Some(image) = self
            .decoded
            .lock()
            .expect("image cache lock poisoned")
            .get(src)
        {
            return Ok(image);
        }
        let Some((metadata, encoded)) = data.split_once(',') else {
            return Err(RasterError::ImageAsset {
                path: src.to_string(),
                reason: "data URI is missing its payload".into(),
            });
        };
        let mime = metadata
            .split(';')
            .next()
            .filter(|value| {
                matches!(
                    *value,
                    "image/png" | "image/jpeg" | "image/webp" | "image/svg+xml"
                )
            })
            .ok_or_else(|| RasterError::ImageAsset {
                path: src.to_string(),
                reason: "only PNG, JPEG, WebP, and SVG data URIs are supported".into(),
            })?;
        let is_base64 = metadata.split(';').any(|part| part == "base64");
        if !is_base64 && mime != "image/svg+xml" {
            return Err(RasterError::ImageAsset {
                path: src.to_string(),
                reason: "PNG, JPEG, and WebP data URIs must be base64-encoded".into(),
            });
        }
        if encoded.len() > (MAX_DATA_URI_BYTES * 4 / 3) + 4 {
            return Err(RasterError::ImageAsset {
                path: src.to_string(),
                reason: format!("data URI exceeds the {MAX_DATA_URI_BYTES} byte limit"),
            });
        }
        let bytes = if is_base64 {
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|error| RasterError::ImageAsset {
                    path: src.to_string(),
                    reason: format!("invalid base64 image data: {error}"),
                })?
        } else {
            urlencoding::decode(encoded)
                .map_err(|error| RasterError::ImageAsset {
                    path: src.to_string(),
                    reason: format!("invalid percent-encoded SVG data: {error}"),
                })?
                .into_owned()
                .into_bytes()
        };
        if bytes.len() > MAX_DATA_URI_BYTES {
            return Err(RasterError::ImageAsset {
                path: src.to_string(),
                reason: format!("data URI exceeds the {MAX_DATA_URI_BYTES} byte limit"),
            });
        }
        let decoded = if mime == "image/svg+xml" {
            rasterize_svg(&bytes, src, policy)?
        } else {
            image::load_from_memory_with_format(
                &bytes,
                match mime {
                    "image/png" => image::ImageFormat::Png,
                    "image/jpeg" => image::ImageFormat::Jpeg,
                    _ => image::ImageFormat::WebP,
                },
            )
            .map_err(|error| RasterError::ImageAsset {
                path: src.to_string(),
                reason: error.to_string(),
            })?
            .to_rgba8()
        };
        let decoded = Arc::new(decoded);
        let mut cache = self.decoded.lock().expect("image cache lock poisoned");
        Ok(cache.insert(src.to_string(), decoded, self.max_bytes))
    }

    /// Drop all decoded images.
    ///
    /// A decoded SVG can embed other files, so it is only valid under the policy
    /// that was active when it was decoded.
    pub(crate) fn clear(&self) {
        *self.decoded.lock().expect("image cache lock poisoned") = ImageCacheState::default();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.decoded
            .lock()
            .expect("image cache lock poisoned")
            .images
            .len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_remote_sources_before_io() {
        let cache = ImageCache::default();
        let error = cache.load("https://example.com/image.png").unwrap_err();
        assert!(error.to_string().contains("only local paths"));
    }

    fn pattern() -> Arc<RgbaImage> {
        Arc::new(RgbaImage::from_fn(17, 11, |x, y| {
            image::Rgba([(x * 15) as u8, (y * 23) as u8, 90, (x * y) as u8])
        }))
    }

    #[test]
    fn fitted_images_are_resized_once_per_size_and_fit() {
        use image::imageops::FilterType;

        let cache = ImageCache::default();
        let source = pattern();
        let fitted = |source: &Arc<RgbaImage>, width, fit| {
            cache.fitted(source, width, 9, fit).expect("fitted pixmap")
        };
        let first = fitted(&source, 31, ImageFit::Cover);
        let direct = rgba_to_pixmap(fit_image_with_filter(
            &source,
            31,
            9,
            ImageFit::Cover,
            FilterType::Lanczos3,
        ))
        .unwrap();
        assert_eq!(first.pixmap.data(), direct.data());
        assert!(Arc::ptr_eq(&first, &fitted(&source, 31, ImageFit::Cover)));
        // Another size, fit or source is another entry.
        assert!(!Arc::ptr_eq(&first, &fitted(&source, 30, ImageFit::Cover)));
        assert!(!Arc::ptr_eq(&first, &fitted(&source, 31, ImageFit::Fill)));
        assert!(!Arc::ptr_eq(
            &first,
            &fitted(&pattern(), 31, ImageFit::Cover)
        ));
    }

    #[test]
    fn fitted_images_stay_within_the_byte_budget() {
        // Room for two 8 x 9 pixmaps of 288 bytes.
        let cache = ImageCache::with_max_bytes(600);
        let source = pattern();
        let fitted = |width| cache.fitted(&source, width, 9, ImageFit::Fill).unwrap();
        let first = fitted(8);
        let second = fitted(7);
        assert!(Arc::ptr_eq(&first, &fitted(8)));
        // The third pushes out the least recently used one, the second.
        fitted(6);
        assert!(Arc::ptr_eq(&first, &fitted(8)));
        assert!(!Arc::ptr_eq(&second, &fitted(7)));
    }

    #[test]
    fn decodes_and_caches_png_data_uri() {
        let cache = ImageCache::default();
        let source = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let image = cache.load(source).unwrap();
        assert_eq!((image.width(), image.height()), (1, 1));
        assert_eq!(cache.len(), 1);
        let cached = cache.load(source).unwrap();
        assert!(std::sync::Arc::ptr_eq(&image, &cached));
    }

    #[test]
    fn cache_reuses_decoded_pixels_until_lru_eviction() {
        let source_a = "data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20width%3D%221%22%20height%3D%221%22%3E%3Crect%20width%3D%221%22%20height%3D%221%22%20fill%3D%22%23f00%22%2F%3E%3C%2Fsvg%3E";
        let source_b = "data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20width%3D%221%22%20height%3D%221%22%3E%3Crect%20width%3D%221%22%20height%3D%221%22%20fill%3D%22%2300f%22%2F%3E%3C%2Fsvg%3E";
        let cache = ImageCache::with_max_bytes(4);

        let first = cache.load(source_a).unwrap();
        let second = cache.load(source_a).unwrap();
        assert!(std::sync::Arc::ptr_eq(&first, &second));
        assert_eq!(cache.len(), 1);

        let _ = cache.load(source_b).unwrap();
        assert_eq!(
            cache.len(),
            1,
            "the byte budget must evict the least-recently-used image"
        );
        let reloaded = cache.load(source_a).unwrap();
        assert!(!std::sync::Arc::ptr_eq(&first, &reloaded));
    }

    #[test]
    fn rasterizes_base64_svg_data_uri() {
        let cache = ImageCache::default();
        let source = "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIyIiBoZWlnaHQ9IjEiPjxyZWN0IHdpZHRoPSIyIiBoZWlnaHQ9IjEiIGZpbGw9InJlZCIvPjwvc3ZnPg==";
        let image = cache.load(source).unwrap();
        assert_eq!((image.width(), image.height()), (2, 1));
        assert_eq!(image.get_pixel(0, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn rasterizes_percent_encoded_svg_data_uri() {
        let cache = ImageCache::default();
        let source = "data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20width%3D%221%22%20height%3D%221%22%3E%3Crect%20width%3D%221%22%20height%3D%221%22%20fill%3D%22%2300ff00%22%2F%3E%3C%2Fsvg%3E";
        let image = cache.load(source).unwrap();
        assert_eq!((image.width(), image.height()), (1, 1));
        assert_eq!(image.get_pixel(0, 0).0, [0, 255, 0, 255]);
    }

    const RED_PNG_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
    const RED_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2" fill="#f00"/></svg>"##;

    /// A temporary directory with a sandbox `root` and an `outside` sibling.
    struct Sandbox {
        _dir: tempfile::TempDir,
        root: std::path::PathBuf,
        outside: std::path::PathBuf,
    }

    impl Sandbox {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("root");
            let outside = dir.path().join("outside");
            std::fs::create_dir(&root).unwrap();
            std::fs::create_dir(&outside).unwrap();
            let root = root.canonicalize().unwrap();
            let outside = outside.canonicalize().unwrap();
            std::fs::write(outside.join("secret.svg"), RED_SVG).unwrap();
            Self {
                _dir: dir,
                root,
                outside,
            }
        }

        fn policy(&self) -> crate::security::MediaSecurityPolicy {
            crate::security::MediaSecurityPolicy::sandboxed([&self.root])
        }
    }

    fn svg_with_image(href: &str) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><image href="{href}" width="2" height="2"/></svg>"#
        )
    }

    fn svg_with_filter_image(href: &str) -> String {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><filter id="f" x="0" y="0" width="1" height="1"><feImage href="{href}"/></filter><rect width="2" height="2" filter="url(#f)"/></svg>"##
        )
    }

    fn svg_data_uri(svg: &str) -> String {
        format!("data:image/svg+xml,{}", urlencoding::encode(svg))
    }

    fn load_in_sandbox(sandbox: &Sandbox, svg: &str) -> Result<Arc<RgbaImage>, RasterError> {
        let path = sandbox.root.join("scene.svg");
        std::fs::write(&path, svg).unwrap();
        ImageCache::default().load_with_policy(path.to_str().unwrap(), &sandbox.policy())
    }

    fn assert_violation(result: Result<Arc<RgbaImage>, RasterError>) {
        match result {
            Err(RasterError::SecurityViolation { path, .. }) => {
                assert!(path.contains("secret"), "unexpected path: {path}");
            }
            Err(other) => panic!("expected SecurityViolation, got {other:?}"),
            Ok(image) => panic!(
                "outside reference was accepted, first pixel: {:?}",
                image.get_pixel(0, 0).0
            ),
        }
    }

    #[test]
    fn sandbox_blocks_svg_reference_outside_root() {
        let sandbox = Sandbox::new();
        let href = sandbox.outside.join("secret.svg");
        assert_violation(load_in_sandbox(
            &sandbox,
            &svg_with_image(href.to_str().unwrap()),
        ));
    }

    #[test]
    fn sandbox_blocks_svg_reference_traversing_out_of_root() {
        let sandbox = Sandbox::new();
        let href = sandbox.root.join("../outside/secret.svg");
        assert_violation(load_in_sandbox(
            &sandbox,
            &svg_with_image(href.to_str().unwrap()),
        ));
    }

    #[cfg(unix)]
    #[test]
    fn sandbox_blocks_svg_reference_through_escaping_symlink() {
        let sandbox = Sandbox::new();
        let link = sandbox.root.join("secret-link.svg");
        std::os::unix::fs::symlink(sandbox.outside.join("secret.svg"), &link).unwrap();
        assert_violation(load_in_sandbox(
            &sandbox,
            &svg_with_image(link.to_str().unwrap()),
        ));
    }

    #[test]
    fn sandbox_blocks_raster_reference_outside_root() {
        let sandbox = Sandbox::new();
        let href = sandbox.outside.join("secret.png");
        std::fs::write(
            &href,
            base64::engine::general_purpose::STANDARD
                .decode(RED_PNG_BASE64)
                .unwrap(),
        )
        .unwrap();
        assert_violation(load_in_sandbox(
            &sandbox,
            &svg_with_image(href.to_str().unwrap()),
        ));
    }

    #[test]
    fn sandbox_blocks_filter_image_reference_outside_root() {
        let sandbox = Sandbox::new();
        let href = sandbox.outside.join("secret.svg");
        assert_violation(load_in_sandbox(
            &sandbox,
            &svg_with_filter_image(href.to_str().unwrap()),
        ));
    }

    #[test]
    fn sandbox_blocks_outside_reference_from_svg_data_uri() {
        let sandbox = Sandbox::new();
        let href = sandbox.outside.join("secret.svg");
        let source = svg_data_uri(&svg_with_image(href.to_str().unwrap()));
        assert_violation(ImageCache::default().load_with_policy(&source, &sandbox.policy()));
    }

    #[test]
    fn sandbox_allows_svg_reference_inside_root() {
        let sandbox = Sandbox::new();
        let href = sandbox.root.join("inner.svg");
        std::fs::write(&href, RED_SVG).unwrap();
        let image = load_in_sandbox(&sandbox, &svg_with_image(href.to_str().unwrap())).unwrap();
        assert_eq!(image.get_pixel(0, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn sandbox_allows_data_uri_reference() {
        let sandbox = Sandbox::new();
        let image = load_in_sandbox(&sandbox, &svg_with_image(&svg_data_uri(RED_SVG))).unwrap();
        assert_eq!(image.get_pixel(0, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn permissive_policy_allows_svg_reference_to_any_path() {
        let sandbox = Sandbox::new();
        let href = sandbox.outside.join("secret.svg");
        let source = svg_data_uri(&svg_with_image(href.to_str().unwrap()));
        let image = ImageCache::default().load(&source).unwrap();
        assert_eq!(image.get_pixel(0, 0).0, [255, 0, 0, 255]);
    }
}
