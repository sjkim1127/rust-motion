//! Bounded video metadata, decoder-session, and decoded-frame caches.

use crate::backend::{RasterError, NOT_BUILT_IN};
use crate::security::MediaSecurityPolicy;
use image::RgbaImage;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const MAX_CACHE_BYTES: usize = 128 * 1024 * 1024;
const MAX_DECODER_SOURCES: usize = 4;
const MAX_FORWARD_DECODE_SECONDS: f64 = 5.0;
const MAX_DECODED_VIDEO_PIXELS: u64 = 64 * 1024 * 1024;

/// Video stream information from the built-in MP4 probe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoMetadata {
    pub width: u32,
    pub height: u32,
    /// Dimensions after applying the stream rotation metadata.
    pub display_width: u32,
    pub display_height: u32,
    pub duration: Option<f64>,
    pub fps: Option<f64>,
    /// Clockwise display rotation normalized to `0..360`.
    pub rotation: u16,
    pub video_stream_index: usize,
    pub audio_stream_indices: Vec<usize>,
    pub codec_name: Option<String>,
    pub pixel_format: Option<String>,
}

/// Identity of a probed or decoded source.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SourceKey {
    path: PathBuf,
}

impl SourceKey {
    fn new(path: PathBuf, _policy: &MediaSecurityPolicy) -> Self {
        Self { path }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VideoFrameKey {
    source: SourceKey,
    sampling_rate_micros: u64,
    frame_index: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DecoderKey {
    source: SourceKey,
    sampling_rate_micros: u64,
}

#[derive(Default)]
struct CacheState {
    frames: VecDeque<(VideoFrameKey, Arc<RgbaImage>)>,
    bytes: usize,
}

#[derive(Default)]
struct DecoderPool {
    sessions: VecDeque<(DecoderKey, Arc<Mutex<DecoderSession>>)>,
}

#[derive(Default)]
pub(crate) struct VideoFrameCache {
    state: Mutex<CacheState>,
    metadata: Mutex<HashMap<SourceKey, Arc<VideoMetadata>>>,
    decoders: Mutex<DecoderPool>,
    #[cfg(test)]
    spawn_count: std::sync::atomic::AtomicUsize,
}

impl VideoFrameCache {
    /// The size of the decoded frames of the video at `src`, when it opens.
    #[cfg(feature = "gpu")]
    pub(crate) fn dimensions(
        &self,
        src: &str,
        policy: &crate::security::MediaSecurityPolicy,
    ) -> Option<(u32, u32)> {
        let path = canonical_local_path_with_policy(src, policy).ok()?;
        let metadata = self.metadata_for(&SourceKey::new(path, policy)).ok()?;
        Some((metadata.display_width, metadata.display_height))
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn frame_index_for(
        &self,
        src: &str,
        time: f64,
        sampling_fps: f64,
        looped: bool,
        policy: &crate::security::MediaSecurityPolicy,
    ) -> Result<u64, RasterError> {
        let path = canonical_local_path_with_policy(src, policy)?;
        let metadata = self.metadata_for(&SourceKey::new(path, policy))?;
        Ok(normalize_frame_index(
            time,
            sampling_fps,
            metadata.duration,
            looped,
        ))
    }

    #[allow(dead_code)]
    pub(crate) fn load(
        &self,
        src: &str,
        time: f64,
        sampling_fps: f64,
        looped: bool,
    ) -> Result<Arc<RgbaImage>, RasterError> {
        self.load_with_policy(
            src,
            time,
            sampling_fps,
            looped,
            &MediaSecurityPolicy::default(),
        )
    }

    pub(crate) fn load_with_policy(
        &self,
        src: &str,
        time: f64,
        sampling_fps: f64,
        looped: bool,
        policy: &MediaSecurityPolicy,
    ) -> Result<Arc<RgbaImage>, RasterError> {
        if !time.is_finite() || time < 0.0 {
            return Err(media_error(
                src,
                "video time must be finite and non-negative",
            ));
        }
        if !sampling_fps.is_finite() || sampling_fps <= 0.0 {
            return Err(media_error(
                src,
                "video sampling FPS must be finite and greater than zero",
            ));
        }

        let path = canonical_local_path_with_policy(src, policy)?;
        let source = SourceKey::new(path, policy);
        let metadata = self.metadata_for(&source)?;
        let sampling_rate_micros = fps_key(sampling_fps);
        let frame_index = normalize_frame_index(time, sampling_fps, metadata.duration, looped);
        let key = VideoFrameKey {
            source: source.clone(),
            sampling_rate_micros,
            frame_index,
        };

        if let Some(frame) = self.cached(&key) {
            return Ok(frame);
        }

        let decoder_key = DecoderKey {
            source: source.clone(),
            sampling_rate_micros,
        };
        let decoder = self.decoder_for(decoder_key, &metadata, sampling_fps, frame_index)?;
        let mut decoder = decoder.lock().expect("video decoder lock poisoned");

        if let Some(frame) = self.cached(&key) {
            return Ok(frame);
        }

        let should_restart = frame_index < decoder.next_frame
            || frame_index.saturating_sub(decoder.next_frame)
                > (sampling_fps * MAX_FORWARD_DECODE_SECONDS).ceil() as u64;
        if should_restart {
            *decoder = self.spawn_decoder(&source, &metadata, sampling_fps, frame_index)?;
        }

        while decoder.next_frame <= frame_index {
            let decoded_index = decoder.next_frame;
            let frame = Arc::new(decoder.read_frame()?);
            decoder.next_frame += 1;
            self.insert(
                VideoFrameKey {
                    source: source.clone(),
                    sampling_rate_micros,
                    frame_index: decoded_index,
                },
                Arc::clone(&frame),
            );
        }

        self.cached(&key).ok_or_else(|| {
            media_error(
                source.path.display().to_string(),
                format!("failed to cache decoded video frame {frame_index}"),
            )
        })
    }

    fn metadata_for(&self, source: &SourceKey) -> Result<Arc<VideoMetadata>, RasterError> {
        if let Some(metadata) = self
            .metadata
            .lock()
            .expect("video metadata lock poisoned")
            .get(source)
            .cloned()
        {
            return Ok(metadata);
        }

        let metadata = Arc::new(probe_source(source)?);
        self.metadata
            .lock()
            .expect("video metadata lock poisoned")
            .insert(source.clone(), Arc::clone(&metadata));
        Ok(metadata)
    }

    fn decoder_for(
        &self,
        key: DecoderKey,
        metadata: &VideoMetadata,
        sampling_fps: f64,
        first_frame: u64,
    ) -> Result<Arc<Mutex<DecoderSession>>, RasterError> {
        let mut pool = self.decoders.lock().expect("video decoder pool poisoned");
        if let Some(index) = pool
            .sessions
            .iter()
            .position(|(candidate, _)| candidate == &key)
        {
            let entry = pool.sessions.remove(index).expect("decoder entry exists");
            let decoder = Arc::clone(&entry.1);
            pool.sessions.push_back(entry);
            return Ok(decoder);
        }

        if pool.sessions.len() >= MAX_DECODER_SOURCES {
            let evictable = pool
                .sessions
                .iter()
                .position(|(_, decoder)| Arc::strong_count(decoder) == 1)
                .ok_or_else(|| {
                    media_error(
                        key.source.path.display().to_string(),
                        format!(
                            "video decoder source limit ({MAX_DECODER_SOURCES}) reached; reduce render concurrency or active video sources"
                        ),
                    )
                })?;
            pool.sessions.remove(evictable);
        }

        let forward_window = (sampling_fps * MAX_FORWARD_DECODE_SECONDS).ceil() as u64;
        let decoder_start = if first_frame <= forward_window {
            0
        } else {
            first_frame
        };
        let decoder = Arc::new(Mutex::new(self.spawn_decoder(
            &key.source,
            metadata,
            sampling_fps,
            decoder_start,
        )?));
        pool.sessions.push_back((key, Arc::clone(&decoder)));
        Ok(decoder)
    }

    fn spawn_decoder(
        &self,
        source: &SourceKey,
        metadata: &VideoMetadata,
        sampling_fps: f64,
        first_frame: u64,
    ) -> Result<DecoderSession, RasterError> {
        #[cfg(test)]
        self.spawn_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        DecoderSession::spawn(source, metadata, sampling_fps, first_frame)
    }

    fn cached(&self, key: &VideoFrameKey) -> Option<Arc<RgbaImage>> {
        let mut state = self.state.lock().expect("video cache lock poisoned");
        let index = state
            .frames
            .iter()
            .position(|(candidate, _)| candidate == key)?;
        let entry = state.frames.remove(index)?;
        let frame = Arc::clone(&entry.1);
        state.frames.push_back(entry);
        Some(frame)
    }

    fn insert(&self, key: VideoFrameKey, frame: Arc<RgbaImage>) {
        let frame_bytes = frame.as_raw().len();
        if frame_bytes > MAX_CACHE_BYTES {
            return;
        }

        let mut state = self.state.lock().expect("video cache lock poisoned");
        if let Some(index) = state
            .frames
            .iter()
            .position(|(candidate, _)| candidate == &key)
        {
            if let Some((_, duplicate)) = state.frames.remove(index) {
                state.bytes = state.bytes.saturating_sub(duplicate.as_raw().len());
            }
        }
        while state.bytes.saturating_add(frame_bytes) > MAX_CACHE_BYTES {
            let Some((_, evicted)) = state.frames.pop_front() else {
                break;
            };
            state.bytes = state.bytes.saturating_sub(evicted.as_raw().len());
        }
        state.bytes += frame_bytes;
        state.frames.push_back((key, frame));
    }

    pub(crate) fn shutdown(&self) {
        self.decoders
            .lock()
            .expect("video decoder pool poisoned")
            .sessions
            .clear();
    }

    #[cfg(test)]
    pub(crate) fn spawn_count(&self) -> usize {
        self.spawn_count.load(std::sync::atomic::Ordering::Relaxed)
    }
}

struct DecoderSession {
    next_frame: u64,
    inner: DecoderImpl,
}

enum DecoderImpl {
    NativeHevc(Box<NativeHevcDecoder>),
    Hardware(Box<HardwareMp4Decoder>),
}

struct NativeHevcDecoder {
    path: PathBuf,
    demuxer: rust_motion_media_container::Mp4Demuxer<std::fs::File>,
    track: rust_motion_media_container::DemuxedVideoTrack,
    decoder: NativeCodec,
    sampling_fps: f64,
    rotation: u16,
    next_sample_idx: usize,
    eof_flushed: bool,
    ready_pics: Vec<rust_motion_hevc::Picture>,
    sample_buf: Vec<u8>,
}

/// The built-in software decoder of a [`NativeHevcDecoder`] session (HEVC or H.264).
enum NativeCodec {
    Hevc(rust_motion_hevc::Decoder),
    H264(rust_motion_h264dec::Decoder),
}

impl NativeCodec {
    fn name(&self) -> &'static str {
        match self {
            NativeCodec::Hevc(_) => "HEVC",
            NativeCodec::H264(_) => "H.264",
        }
    }

    fn decode(&mut self, data: &[u8], pts: i64) -> Result<Vec<rust_motion_hevc::Picture>, String> {
        match self {
            NativeCodec::Hevc(d) => d.decode(data, pts).map_err(|e| e.to_string()),
            NativeCodec::H264(d) => d
                .decode(data, pts)
                .map(|v| v.into_iter().map(h264_picture_to_common).collect())
                .map_err(|e| e.to_string()),
        }
    }

    fn flush(&mut self) -> Vec<rust_motion_hevc::Picture> {
        match self {
            NativeCodec::Hevc(d) => d.flush(),
            NativeCodec::H264(d) => d.flush().into_iter().map(h264_picture_to_common).collect(),
        }
    }
}

/// Re-wrap a decoded 8-bit H.264 picture in the common picture type used for colour conversion.
fn h264_picture_to_common(p: rust_motion_h264dec::Picture) -> rust_motion_hevc::Picture {
    rust_motion_hevc::Picture {
        width: p.width,
        height: p.height,
        chroma_width: p.chroma_width,
        chroma_height: p.chroma_height,
        bit_depth: 8,
        y: rust_motion_hevc::Plane::U8(p.y),
        u: rust_motion_hevc::Plane::U8(p.u),
        v: rust_motion_hevc::Plane::U8(p.v),
        y_stride: p.y_stride,
        uv_stride: p.uv_stride,
        pts: p.pts,
        poc: p.poc,
        key: p.key,
        color: rust_motion_hevc::ColorInfo {
            full_range: p.color.full_range,
            primaries: p.color.primaries,
            transfer: p.color.transfer,
            matrix: p.color.matrix,
        },
        sar: p.sar,
        draft: false,
    }
}

impl NativeHevcDecoder {
    fn try_open(
        path: &Path,
        metadata: &VideoMetadata,
        sampling_fps: f64,
        first_frame: u64,
        codec_id: rust_motion_media_core::VideoCodecId,
    ) -> Result<Self, RasterError> {
        let demuxer = rust_motion_media_container::Mp4Demuxer::open_path(path).map_err(|e| {
            media_error(
                path.display().to_string(),
                format!("native MP4 demuxer failed: {e}"),
            )
        })?;
        let track = demuxer
            .video_tracks()
            .first()
            .filter(|t| t.codec == codec_id && !t.codec_config.is_empty())
            .cloned()
            .ok_or_else(|| {
                media_error(
                    path.display().to_string(),
                    "MP4 does not contain a natively decodable HEVC / H.264 track with hvcC / avcC",
                )
            })?;
        let init_err = |e: String| {
            media_error(
                path.display().to_string(),
                format!("native decoder init failed: {e}"),
            )
        };
        let decoder = if codec_id == rust_motion_media_core::VideoCodecId::H264 {
            let mut d = rust_motion_h264dec::Decoder::new();
            d.configure_avcc(&track.codec_config)
                .map_err(|e| init_err(e.to_string()))?;
            NativeCodec::H264(d)
        } else {
            let mut d = rust_motion_hevc::Decoder::with_threads(1);
            d.configure_hvcc(&track.codec_config)
                .map_err(|e| init_err(e.to_string()))?;
            NativeCodec::Hevc(d)
        };

        let start_time = first_frame as f64 / sampling_fps;
        let target_sample = track.sample_index_for_time(start_time);
        let keyframe_sample = track.keyframe_index_before_or_at(target_sample);

        Ok(Self {
            path: path.to_path_buf(),
            demuxer,
            track,
            decoder,
            sampling_fps,
            rotation: metadata.rotation,
            next_sample_idx: keyframe_sample,
            eof_flushed: false,
            ready_pics: Vec::new(),
            sample_buf: Vec::new(),
        })
    }

    fn read_frame(&mut self, output_frame: u64) -> Result<RgbaImage, RasterError> {
        if self.track.samples.is_empty() {
            return Err(media_error(
                self.path.display().to_string(),
                format!("{} track contains no samples", self.decoder.name()),
            ));
        }

        let target_tick = if self.track.timescale > 0 {
            let scaled =
                (output_frame as f64 / self.sampling_fps) * f64::from(self.track.timescale);
            if scaled >= i64::MAX as f64 {
                i64::MAX
            } else {
                scaled.floor() as i64
            }
        } else {
            0
        };

        // Decode samples sequentially until DPB has emitted pictures strictly past `target_tick`
        // (or flush at EOF), ensuring B-frame reordering is complete before selecting `target_tick`.
        while !self.eof_flushed {
            let have_passed_target = self.ready_pics.last().is_some_and(|p| p.pts > target_tick);
            if have_passed_target {
                break;
            }
            if self.next_sample_idx < self.track.samples.len() {
                let sample = self
                    .demuxer
                    .read_sample(0, self.next_sample_idx, &mut self.sample_buf)
                    .map_err(|e| {
                        media_error(
                            self.path.display().to_string(),
                            format!("MP4 sample read failed: {e}"),
                        )
                    })?;
                self.next_sample_idx += 1;
                let pics = self
                    .decoder
                    .decode(&self.sample_buf, sample.pts)
                    .map_err(|e| {
                        media_error(
                            self.path.display().to_string(),
                            format!("native {} decode error: {e}", self.decoder.name()),
                        )
                    })?;
                self.insert_pictures(pics);
            } else {
                let trailing = self.decoder.flush();
                self.insert_pictures(trailing);
                self.eof_flushed = true;
            }
        }

        if self.ready_pics.is_empty() {
            return Err(media_error(
                self.path.display().to_string(),
                format!(
                    "no decoded {} picture available at frame {output_frame}",
                    self.decoder.name()
                ),
            ));
        }

        let chosen_idx = self
            .ready_pics
            .iter()
            .rposition(|p| p.pts <= target_tick)
            .unwrap_or(0);
        if chosen_idx > 0 {
            self.ready_pics.drain(0..chosen_idx);
        }
        let pic = &self.ready_pics[0];
        Ok(hevc_picture_to_rgba(pic, &self.track.color, self.rotation))
    }

    fn insert_pictures(&mut self, pics: Vec<rust_motion_hevc::Picture>) {
        if pics.is_empty() {
            return;
        }
        self.ready_pics.extend(pics);
        self.ready_pics.sort_by_key(|p| p.pts);
    }
}

struct HardwareMp4Decoder {
    path: PathBuf,
    demuxer: rust_motion_media_container::Mp4Demuxer<std::fs::File>,
    track: rust_motion_media_container::DemuxedVideoTrack,
    decoder: rust_motion_media_hwaccel::HardwareVideoDecoder,
    sampling_fps: f64,
    rotation: u16,
    next_sample_idx: usize,
    eof_flushed: bool,
    ready_frames: Vec<rust_motion_media_hwaccel::DecodedVideoFrame>,
    sample_buf: Vec<u8>,
}

impl HardwareMp4Decoder {
    fn try_open(
        path: &Path,
        metadata: &VideoMetadata,
        sampling_fps: f64,
        first_frame: u64,
    ) -> Result<Self, RasterError> {
        if !rust_motion_media_hwaccel::is_videotoolbox_available() {
            return Err(media_error(
                path.display().to_string(),
                "VideoToolbox hardware decoder is not available on this platform",
            ));
        }
        let demuxer = rust_motion_media_container::Mp4Demuxer::open_path(path).map_err(|e| {
            media_error(
                path.display().to_string(),
                format!("native MP4 demuxer failed: {e}"),
            )
        })?;
        let track = demuxer
            .video_tracks()
            .first()
            .filter(|t| {
                t.width >= 16
                    && t.height >= 16
                    && matches!(
                        t.codec,
                        rust_motion_media_core::VideoCodecId::H264
                            | rust_motion_media_core::VideoCodecId::Hevc
                    )
                    && !t.codec_config.is_empty()
            })
            .cloned()
            .ok_or_else(|| {
                media_error(
                    path.display().to_string(),
                    "MP4 does not contain a >=16x16 hardware-decodable H.264/HEVC track with codec config",
                )
            })?;

        let decoder = rust_motion_media_hwaccel::HardwareVideoDecoder::new(
            track.codec,
            track.width,
            track.height,
            track.timescale,
            &track.codec_config,
        )
        .map_err(|e| {
            media_error(
                path.display().to_string(),
                format!("hardware video decoder init failed: {e}"),
            )
        })?;

        let start_time = first_frame as f64 / sampling_fps;
        let target_sample = track.sample_index_for_time(start_time);
        let keyframe_sample = track.keyframe_index_before_or_at(target_sample);

        Ok(Self {
            path: path.to_path_buf(),
            demuxer,
            track,
            decoder,
            sampling_fps,
            rotation: metadata.rotation,
            next_sample_idx: keyframe_sample,
            eof_flushed: false,
            ready_frames: Vec::new(),
            sample_buf: Vec::new(),
        })
    }

    fn read_frame(&mut self, output_frame: u64) -> Result<RgbaImage, RasterError> {
        if self.track.samples.is_empty() {
            return Err(media_error(
                self.path.display().to_string(),
                "video track contains no samples",
            ));
        }

        let target_tick = if self.track.timescale > 0 {
            let scaled =
                (output_frame as f64 / self.sampling_fps) * f64::from(self.track.timescale);
            if scaled >= i64::MAX as f64 {
                i64::MAX
            } else {
                scaled.floor() as i64
            }
        } else {
            0
        };

        while !self.eof_flushed {
            let have_passed_target = self
                .ready_frames
                .last()
                .is_some_and(|f| f.pts > target_tick);
            if have_passed_target {
                break;
            }
            if self.next_sample_idx < self.track.samples.len() {
                let sample = self
                    .demuxer
                    .read_sample(0, self.next_sample_idx, &mut self.sample_buf)
                    .map_err(|e| {
                        media_error(
                            self.path.display().to_string(),
                            format!("MP4 sample read failed: {e}"),
                        )
                    })?;
                self.next_sample_idx += 1;
                let frames = self
                    .decoder
                    .decode(
                        &self.sample_buf,
                        sample.pts,
                        sample.dts,
                        i64::from(sample.duration),
                    )
                    .map_err(|e| {
                        media_error(
                            self.path.display().to_string(),
                            format!("hardware video decode error: {e}"),
                        )
                    })?;
                self.insert_frames(frames);
            } else {
                let trailing = self.decoder.flush().map_err(|e| {
                    media_error(
                        self.path.display().to_string(),
                        format!("hardware video flush error: {e}"),
                    )
                })?;
                self.insert_frames(trailing);
                self.eof_flushed = true;
            }
        }

        if self.ready_frames.is_empty() {
            return Err(media_error(
                self.path.display().to_string(),
                format!("no hardware-decoded frame available at frame {output_frame}"),
            ));
        }

        let chosen_idx = self
            .ready_frames
            .iter()
            .rposition(|f| f.pts <= target_tick)
            .unwrap_or(0);
        if chosen_idx > 0 {
            self.ready_frames.drain(0..chosen_idx);
        }
        let f = &self.ready_frames[0];
        Ok(rotate_rgba_image(f.width, f.height, &f.rgba, self.rotation))
    }

    fn insert_frames(&mut self, frames: Vec<rust_motion_media_hwaccel::DecodedVideoFrame>) {
        if frames.is_empty() {
            return;
        }
        self.ready_frames.extend(frames);
        self.ready_frames.sort_by_key(|f| f.pts);
    }
}

fn rotate_rgba_image(width: u32, height: u32, rgba: &[u8], rotation: u16) -> RgbaImage {
    let w = width as usize;
    let h = height as usize;
    if rotation == 0 || !matches!(rotation, 90 | 180 | 270) {
        return RgbaImage::from_raw(width, height, rgba.to_vec())
            .expect("decoded frame dimensions match buffer size");
    }
    let (out_w, out_h) = if rotation == 90 || rotation == 270 {
        (h, w)
    } else {
        (w, h)
    };
    let mut out = vec![0u8; out_w * out_h * 4];
    for y in 0..h {
        for x in 0..w {
            let si = (y * w + x) * 4;
            let (dx, dy) = match rotation {
                90 => (h - 1 - y, x),
                180 => (w - 1 - x, h - 1 - y),
                270 => (y, w - 1 - x),
                _ => (x, y),
            };
            let di = (dy * out_w + dx) * 4;
            out[di..di + 4].copy_from_slice(&rgba[si..si + 4]);
        }
    }
    RgbaImage::from_raw(out_w as u32, out_h as u32, out)
        .expect("rotated dimensions match buffer size")
}

impl DecoderSession {
    fn spawn(
        source: &SourceKey,
        metadata: &VideoMetadata,
        sampling_fps: f64,
        first_frame: u64,
    ) -> Result<Self, RasterError> {
        let path = source.path.as_path();
        let is_h264 = metadata.codec_name.as_deref() == Some("h264");
        let is_hevc = metadata.codec_name.as_deref() == Some("hevc");
        // HEVC: built-in decoder first (bit-exact, no platform dependency), then VideoToolbox.
        // H.264: VideoToolbox first on macOS, then the built-in decoder (which also handles the
        // streams VideoToolbox rejects).
        let try_native = |codec_id| {
            NativeHevcDecoder::try_open(path, metadata, sampling_fps, first_frame, codec_id)
                .ok()
                .map(|native| Self {
                    next_frame: first_frame,
                    inner: DecoderImpl::NativeHevc(Box::new(native)),
                })
        };
        if is_hevc {
            if let Some(s) = try_native(rust_motion_media_core::VideoCodecId::Hevc) {
                return Ok(s);
            }
        }
        if (is_h264 || is_hevc) && rust_motion_media_hwaccel::is_videotoolbox_available() {
            if let Ok(hw) = HardwareMp4Decoder::try_open(path, metadata, sampling_fps, first_frame)
            {
                return Ok(Self {
                    next_frame: first_frame,
                    inner: DecoderImpl::Hardware(Box::new(hw)),
                });
            }
        }
        if is_h264 {
            if let Some(s) = try_native(rust_motion_media_core::VideoCodecId::H264) {
                return Ok(s);
            }
        }

        Err(unsupported_decode_error(path, metadata))
    }

    fn read_frame(&mut self) -> Result<RgbaImage, RasterError> {
        let frame_idx = self.next_frame;
        match &mut self.inner {
            DecoderImpl::NativeHevc(native) => native.read_frame(frame_idx),
            DecoderImpl::Hardware(hw) => hw.read_frame(frame_idx),
        }
    }
}

fn hevc_picture_to_rgba(
    pic: &rust_motion_hevc::Picture,
    container_color: &rust_motion_media_core::ColorDescription,
    rotation: u16,
) -> RgbaImage {
    use rust_motion_media_core::{ColorRange, MatrixCoefficients};

    let w = pic.width as usize;
    let h = pic.height as usize;
    let shift = pic.bit_depth.saturating_sub(8);
    let bit_scale = f32::from(1u16 << shift);

    let matrix = if pic.color.matrix != 2 && pic.color.matrix != 0 {
        MatrixCoefficients::from_cicp_u16(u16::from(pic.color.matrix))
    } else if container_color.matrix != MatrixCoefficients::Unspecified {
        container_color.matrix
    } else if w < 1280 && h < 720 {
        MatrixCoefficients::Bt601
    } else {
        MatrixCoefficients::Bt709
    };
    let full_range = if pic.color.matrix != 2 && pic.color.matrix != 0 {
        pic.color.full_range
    } else {
        container_color.range == ColorRange::Full
    };

    let (kr, kb) = match matrix {
        MatrixCoefficients::Bt601 => (0.2990f32, 0.1140f32),
        MatrixCoefficients::Bt2020Ncl => (0.2627f32, 0.0593f32),
        _ => (0.2126f32, 0.0722f32),
    };
    let kg = 1.0 - kr - kb;
    let cr_r = 2.0 * (1.0 - kr);
    let cb_b = 2.0 * (1.0 - kb);
    let cr_g = -2.0 * kr * (1.0 - kr) / kg;
    let cb_g = -2.0 * kb * (1.0 - kb) / kg;

    let chroma_w = (pic.chroma_width as usize).max(1);
    let chroma_h = (pic.chroma_height as usize).max(1);

    let (out_w, out_h) = if rotation == 90 || rotation == 270 {
        (h, w)
    } else {
        (w, h)
    };
    let mut out = vec![0u8; out_w * out_h * 4];

    for y in 0..h {
        let cy = (y >> 1).min(chroma_h - 1);
        let y_row = y * pic.y_stride;
        let uv_row = cy * pic.uv_stride;

        for x in 0..w {
            let cx = (x >> 1).min(chroma_w - 1);

            let y_val = f32::from(pic.y.get(y_row + x)) / bit_scale;
            let u_val = f32::from(pic.u.get(uv_row + cx)) / bit_scale;
            let v_val = f32::from(pic.v.get(uv_row + cx)) / bit_scale;

            let (y_lin, cb, cr) = if full_range {
                (
                    y_val / 255.0,
                    (u_val - 128.0) / 255.0,
                    (v_val - 128.0) / 255.0,
                )
            } else {
                (
                    (y_val - 16.0) / 219.0,
                    (u_val - 128.0) / 224.0,
                    (v_val - 128.0) / 224.0,
                )
            };

            let r = ((y_lin + cr_r * cr).clamp(0.0, 1.0) * 255.0).round() as u8;
            let g = ((y_lin + cr_g * cr + cb_g * cb).clamp(0.0, 1.0) * 255.0).round() as u8;
            let b = ((y_lin + cb_b * cb).clamp(0.0, 1.0) * 255.0).round() as u8;

            let (dx, dy) = match rotation {
                90 => (h - 1 - y, x),
                180 => (w - 1 - x, h - 1 - y),
                270 => (y, w - 1 - x),
                _ => (x, y),
            };
            let di = (dy * out_w + dx) * 4;
            out[di] = r;
            out[di + 1] = g;
            out[di + 2] = b;
            out[di + 3] = 255;
        }
    }

    RgbaImage::from_raw(out_w as u32, out_h as u32, out)
        .expect("output dimensions match buffer size")
}

/// Probe a local video.
///
/// MP4/MOV (ISO-BMFF) files are probed by the built-in parser; other containers are rejected with
/// an explanatory error.
pub fn probe_video_metadata(src: &str) -> Result<VideoMetadata, RasterError> {
    let path = canonical_local_path(src)?;
    probe_source(&SourceKey::new(path, &MediaSecurityPolicy::default()))
}

pub(crate) fn canonical_local_path(src: &str) -> Result<PathBuf, RasterError> {
    canonical_local_path_with_policy(src, &MediaSecurityPolicy::default())
}

pub(crate) fn canonical_local_path_with_policy(
    src: &str,
    policy: &MediaSecurityPolicy,
) -> Result<PathBuf, RasterError> {
    policy.validate_path(src)
}

fn probe_source(source: &SourceKey) -> Result<VideoMetadata, RasterError> {
    let path = source.path.as_path();
    if let Ok(meta) = rust_motion_media_container::probe_isobmff_path(path) {
        if let Some(video) = meta.video_streams.first() {
            if video.width > 0 && video.height > 0 {
                let width = video.width;
                let height = video.height;
                let pixels = u64::from(width) * u64::from(height);
                if pixels > MAX_DECODED_VIDEO_PIXELS {
                    return Err(media_error(
                        path.display().to_string(),
                        format!(
                            "video dimensions {width}x{height} exceed the decoded-frame limit of {MAX_DECODED_VIDEO_PIXELS} pixels"
                        ),
                    ));
                }
                let rotation = video.rotation_degrees.rem_euclid(360) as u16;
                let (display_width, display_height) = if rotation == 90 || rotation == 270 {
                    (height, width)
                } else {
                    (width, height)
                };
                let fps = {
                    let rate = video.fps.as_f64();
                    (rate.is_finite() && rate > 0.0).then_some(rate)
                };
                let duration = video
                    .duration_secs
                    .or(meta.duration_secs)
                    .filter(|d| d.is_finite() && *d > 0.0);
                let codec_name = match video.codec {
                    rust_motion_media_core::VideoCodecId::H264 => Some("h264"),
                    rust_motion_media_core::VideoCodecId::Hevc => Some("hevc"),
                    rust_motion_media_core::VideoCodecId::Av1 => Some("av1"),
                    rust_motion_media_core::VideoCodecId::Vp9 => Some("vp9"),
                    rust_motion_media_core::VideoCodecId::ProRes => Some("prores"),
                    rust_motion_media_core::VideoCodecId::Mpeg4 => Some("mpeg4"),
                    _ => None,
                }
                .map(str::to_string);

                return Ok(VideoMetadata {
                    width,
                    height,
                    display_width,
                    display_height,
                    duration,
                    fps,
                    rotation,
                    video_stream_index: 0,
                    audio_stream_indices: (1..=meta.audio_streams.len()).collect(),
                    codec_name,
                    pixel_format: Some("yuv420p".into()),
                });
            }
        }
    }

    Err(media_error(
        path.display().to_string(),
        format!(
            "this video file is {NOT_BUILT_IN}; the built-in probe reads MP4/MOV (ISO-BMFF) only"
        ),
    ))
}

fn normalize_frame_index(time: f64, sampling_fps: f64, duration: Option<f64>, looped: bool) -> u64 {
    let normalized_time = match duration.filter(|duration| duration.is_finite() && *duration > 0.0)
    {
        Some(duration) if looped => time % duration,
        Some(duration) => time.min(duration),
        None => time,
    };
    let requested = (normalized_time * sampling_fps)
        .round()
        .clamp(0.0, u64::MAX as f64) as u64;
    if let Some(duration) = duration.filter(|duration| duration.is_finite() && *duration > 0.0) {
        let frame_count = (duration * sampling_fps).ceil().clamp(1.0, u64::MAX as f64) as u64;
        requested.min(frame_count - 1)
    } else {
        requested
    }
}

fn fps_key(fps: f64) -> u64 {
    (fps * 1_000_000.0).round().clamp(1.0, u64::MAX as f64) as u64
}

/// Error for a stream the built-in decoders cannot decode.
fn unsupported_decode_error(path: &Path, metadata: &VideoMetadata) -> RasterError {
    let codec = metadata.codec_name.as_deref().unwrap_or("unknown");
    let supported = if cfg!(target_os = "macos") {
        "H.264 and HEVC (built-in, VideoToolbox) in MP4/MOV"
    } else {
        "H.264 and HEVC (built-in) in MP4/MOV"
    };
    media_error(
        path.display().to_string(),
        format!(
            "the `{codec}` video stream is {NOT_BUILT_IN} on this platform; they decode \
             {supported}"
        ),
    )
}

fn media_error(path: impl Into<String>, reason: impl Into<String>) -> RasterError {
    RasterError::MediaAsset {
        path: path.into(),
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_remote_video_sources() {
        let error = canonical_local_path("https://example.com/video.mp4").unwrap_err();
        assert!(error.to_string().contains("only local paths"));
    }

    #[test]
    fn replacing_a_cached_key_does_not_double_count_bytes() {
        let cache = VideoFrameCache::default();
        let key = VideoFrameKey {
            source: SourceKey::new(PathBuf::from("clip.mp4"), &MediaSecurityPolicy::default()),
            sampling_rate_micros: 30_000_000,
            frame_index: 0,
        };
        let frame = Arc::new(RgbaImage::new(2, 2));
        cache.insert(key.clone(), Arc::clone(&frame));
        cache.insert(key, frame);

        let state = cache.state.lock().unwrap();
        assert_eq!(state.frames.len(), 1);
        assert_eq!(state.bytes, 16);
    }

    #[test]
    fn frame_time_is_clamped_or_looped_at_eof() {
        assert_eq!(normalize_frame_index(4.0, 2.0, Some(1.0), false), 1);
        assert_eq!(normalize_frame_index(1.25, 4.0, Some(1.0), true), 1);
        assert_eq!(normalize_frame_index(2.0, 4.0, Some(1.0), true), 0);
    }

    #[test]
    fn probe_video_metadata_resolves_mp4() {
        use rust_motion_media_container::{Mp4Muxer, Mp4MuxerOptions};
        use rust_motion_media_core::{
            ColorDescription, ContainerMuxer, EncodedPacket, Rational, TrackConfig, VideoCodecId,
            VideoTrackConfig,
        };

        let dir = std::env::temp_dir().join(format!(
            "rust-motion-native-video-probe-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mp4 = dir.join("clip.mp4");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&mp4)
            .unwrap();
        let mut muxer = Mp4Muxer::new(
            file,
            &[TrackConfig::Video(VideoTrackConfig {
                width: 192,
                height: 108,
                timescale: 24,
                fps: Rational::new(24, 1),
                codec: VideoCodecId::H264,
                codec_config: vec![1, 100, 0, 30, 0xFF, 0xE1],
                color: ColorDescription::bt709_limited(),
            })],
            Mp4MuxerOptions::default(),
        )
        .unwrap();
        for i in 0..6 {
            muxer
                .write_packet(&EncodedPacket {
                    stream_index: 0,
                    data: vec![0, 0, 0, 2, 0x65, i as u8],
                    pts: i,
                    dts: i,
                    duration: 1,
                    is_keyframe: i == 0,
                })
                .unwrap();
        }
        muxer.finish().unwrap();

        let meta = probe_video_metadata(mp4.to_str().unwrap()).unwrap();
        assert_eq!((meta.width, meta.height), (192, 108));
        assert_eq!((meta.display_width, meta.display_height), (192, 108));
        assert_eq!(meta.codec_name.as_deref(), Some("h264"));
        assert!((meta.fps.unwrap() - 24.0).abs() < 1e-6);
        assert!((meta.duration.unwrap() - 0.25).abs() < 1e-4);

        std::fs::remove_dir_all(dir).unwrap();
    }

    const HEVC_FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/hevc_64x48_10fps.mp4"
    );

    /// Decodes a committed HEVC MP4 with the built-in decoder (no external program) and compares
    /// frames 0, 2 (after a backward seek) and 5 to reference frames decoded by FFmpeg.
    #[test]
    fn builtin_hevc_decoder_matches_reference_frames_with_seek() {
        let reference = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/hevc_64x48_10fps_frames_0_2_5.rgba"
        ))
        .unwrap();
        let frame_len = 64 * 48 * 4;
        assert_eq!(reference.len(), 3 * frame_len);

        let meta = probe_video_metadata(HEVC_FIXTURE).unwrap();
        assert_eq!(meta.codec_name.as_deref(), Some("hevc"));
        assert_eq!((meta.width, meta.height), (64, 48));

        let cache = VideoFrameCache::default();
        let f0 = cache.load(HEVC_FIXTURE, 0.0, 10.0, false).unwrap();
        let f5 = cache.load(HEVC_FIXTURE, 0.5, 10.0, false).unwrap();
        // Drop the cached frames so frame 2 needs a backward seek in the decoder session.
        cache.state.lock().unwrap().frames.clear();
        cache.state.lock().unwrap().bytes = 0;
        let f2 = cache.load(HEVC_FIXTURE, 0.2, 10.0, false).unwrap();
        assert!(cache.spawn_count() >= 2);
        {
            let pool = cache.decoders.lock().unwrap();
            let (_, session) = pool.sessions.back().unwrap();
            assert!(matches!(
                session.lock().unwrap().inner,
                DecoderImpl::NativeHevc(_)
            ));
        }

        for (slot, image) in [(0usize, &f0), (1, &f2), (2, &f5)] {
            assert_eq!(image.dimensions(), (64, 48));
            let expected = &reference[slot * frame_len..(slot + 1) * frame_len];
            let max_diff = image
                .as_raw()
                .iter()
                .zip(expected)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            assert!(
                max_diff <= 10,
                "built-in HEVC decode differs from the reference by {max_diff} (reference slot {slot})"
            );
        }
        cache.shutdown();
    }

    const H264_FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/h264_64x48_10fps.mp4"
    );

    /// Decodes a committed H.264 MP4 (with B-frames) with the built-in decoder and compares frames
    /// 0, 2 (opening the decoder at frame 2 seeks back to the keyframe) and 5 to FFmpeg's output.
    #[test]
    fn builtin_h264_decoder_matches_reference_frames_with_seek() {
        let reference = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/h264_64x48_10fps_frames_0_2_5.rgba"
        ))
        .unwrap();
        let frame_len = 64 * 48 * 4;
        assert_eq!(reference.len(), 3 * frame_len);

        let meta = probe_video_metadata(H264_FIXTURE).unwrap();
        assert_eq!(meta.codec_name.as_deref(), Some("h264"));
        assert_eq!((meta.width, meta.height), (64, 48));

        let open = |first: u64| {
            NativeHevcDecoder::try_open(
                Path::new(H264_FIXTURE),
                &meta,
                10.0,
                first,
                rust_motion_media_core::VideoCodecId::H264,
            )
            .unwrap()
        };
        let mut seq = open(0);
        let f0 = seq.read_frame(0).unwrap();
        let f5 = seq.read_frame(5).unwrap();
        let f2 = open(2).read_frame(2).unwrap();
        for (slot, image) in [(0usize, &f0), (1, &f2), (2, &f5)] {
            assert_eq!(image.dimensions(), (64, 48));
            let expected = &reference[slot * frame_len..(slot + 1) * frame_len];
            let max_diff = image
                .as_raw()
                .iter()
                .zip(expected)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            assert!(
                max_diff <= 10,
                "built-in H.264 decode differs from the reference by {max_diff} (reference slot {slot})"
            );
        }
        // The full sampling pipeline (VideoToolbox first on macOS, else the built-in decoder).
        let cache = VideoFrameCache::default();
        let via_cache = cache.load(H264_FIXTURE, 0.5, 10.0, false).unwrap();
        assert_eq!(via_cache.dimensions(), (64, 48));
        cache.shutdown();
    }

    #[test]
    fn unsupported_container_is_reported_instead_of_silently_failing() {
        let dir = std::env::temp_dir().join(format!(
            "rust-motion-unsupported-video-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // EBML header of a Matroska/WebM file: not ISO-BMFF, so the built-in probe cannot read it.
        let webm = dir.join("clip.webm");
        std::fs::write(
            &webm,
            [
                0x1a, 0x45, 0xdf, 0xa3, 0x84, 0x42, 0x82, 0x84, b'w', b'e', b'b', b'm',
            ],
        )
        .unwrap();

        let error = probe_video_metadata(webm.to_str().unwrap()).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("MP4"), "{message}");
        assert!(message.contains(NOT_BUILT_IN), "{message}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Output with B-frames must read back frame for frame: its timeline starts at 0.
    #[test]
    fn builtin_h264_decoder_reads_reordered_output_frame_for_frame() {
        use crate::render::{render_to_video, EncoderBackend, PipeConfig};
        use crate::scene::{Color, Scene, SceneNode};

        const FRAMES: u32 = 10;
        let dir = std::env::temp_dir().join(format!(
            "rust-motion-reordered-readback-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("ramp.mp4");
        let config = PipeConfig::new(64, 64, 10.0, FRAMES, &out)
            .with_encoder_backend(EncoderBackend::Native)
            .with_quality(10, "slow");
        let level = |frame: u32| (30 + frame * 20) as u8;
        render_to_video(&crate::TinySkiaBackend::headless(), &config, |frame| {
            let mut scene = Scene::new();
            scene.push(SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 64.0,
                h: 64.0,
                fill: Color::rgb(level(frame), level(frame), level(frame)),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            });
            scene
        })
        .unwrap();

        let metadata = probe_video_metadata(out.to_str().unwrap()).unwrap();
        let mut decoder = NativeHevcDecoder::try_open(
            &out,
            &metadata,
            10.0,
            0,
            rust_motion_media_core::VideoCodecId::H264,
        )
        .unwrap();
        for frame in 0..FRAMES {
            let shown = decoder
                .read_frame(u64::from(frame))
                .unwrap()
                .get_pixel(32, 32)[0];
            assert!(
                shown.abs_diff(level(frame)) <= 6,
                "frame {frame} reads back as level {shown}, rendered as {}",
                level(frame)
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
