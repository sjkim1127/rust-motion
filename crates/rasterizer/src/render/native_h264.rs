//! Built-in native MP4 video encoder sink (pure-Rust H.264 and Apple VideoToolbox H.264/HEVC).

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};

use rust_motion_h264enc::{
    ColorConfig, Encoder, EncoderConfig, PacketFormat, Preset, Profile, RateControl, YuvFrame,
};
use rust_motion_media_container::{Mp4Muxer, Mp4MuxerOptions};
use rust_motion_media_core::{
    AudioCodecId, AudioTrackConfig, ColorDescription, ContainerMuxer, EncodedPacket, Rational,
    TrackConfig, VideoCodecId, VideoEncodeConfig, VideoEncoder, VideoTrackConfig,
};
use rust_motion_media_hwaccel::{
    is_audiotoolbox_available, is_videotoolbox_available, HardwareAacEncoder, HardwareVideoEncoder,
};

const NATIVE_AAC_BITRATE: u32 = 192_000;

/// Encode interleaved stereo `f32` PCM to AAC-LC access units.
///
/// Uses Apple AudioToolbox where available and the pure-Rust encoder everywhere else, so audio
/// muxing never needs an external program. Returns the `AudioSpecificConfig` and the packets.
fn encode_native_aac(pcm: &[f32]) -> Result<(Vec<u8>, Vec<EncodedPacket>), RasterError> {
    if is_audiotoolbox_available() {
        let mut encoder = HardwareAacEncoder::new(NATIVE_AUDIO_SAMPLE_RATE, 2, NATIVE_AAC_BITRATE)
            .map_err(|e| {
                RasterError::ImageEncode(format!("Failed to create native AAC encoder: {e}"))
            })?;
        let mut packets = encoder
            .encode_interleaved_f32(pcm)
            .map_err(|e| RasterError::ImageEncode(format!("Native AAC encode error: {e}")))?;
        packets.extend(
            encoder
                .flush()
                .map_err(|e| RasterError::ImageEncode(format!("Native AAC flush error: {e}")))?,
        );
        return Ok((encoder.audio_specific_config(), packets));
    }
    encode_pure_rust_aac(pcm)
}

/// Pure-Rust AAC-LC encode of interleaved stereo `f32` PCM at [`NATIVE_AUDIO_SAMPLE_RATE`].
pub(super) fn encode_pure_rust_aac(
    pcm: &[f32],
) -> Result<(Vec<u8>, Vec<EncodedPacket>), RasterError> {
    let mut encoder =
        rust_motion_aacenc::AacEncoder::new(NATIVE_AUDIO_SAMPLE_RATE, 2, NATIVE_AAC_BITRATE)
            .map_err(|e| {
                RasterError::ImageEncode(format!("Failed to create pure-Rust AAC encoder: {e}"))
            })?;
    let mut packets = encoder
        .encode_interleaved_f32(pcm)
        .map_err(|e| RasterError::ImageEncode(format!("AAC encode error: {e}")))?;
    packets.extend(
        encoder
            .flush()
            .map_err(|e| RasterError::ImageEncode(format!("AAC flush error: {e}")))?,
    );
    Ok((encoder.audio_specific_config(), packets))
}

use super::audio::{mix_audio_tracks_pcm, NATIVE_AUDIO_SAMPLE_RATE};
use super::*;

enum NativeVideoEncoderImpl {
    PureRustH264(Box<Encoder>),
    Hardware(Box<HardwareVideoEncoder>),
}

pub(super) struct NativeH264FrameSink<'a> {
    control: &'a RenderControl,
    started: Instant,
    input_width: u32,
    input_height: u32,
    output_width: u32,
    output_height: u32,
    total: u32,
    start_frame: u32,
    frame_step: u32,
    effective_fps: f64,
    frame_duration_ticks: i64,
    y_stride: usize,
    uv_stride: usize,
    y_plane: Vec<u8>,
    u_plane: Vec<u8>,
    v_plane: Vec<u8>,
    encoder: NativeVideoEncoderImpl,
    muxer: Mp4Muxer<File>,
    audio_packets: VecDeque<EncodedPacket>,
    codec_config_written: bool,
    encoded_count: u32,
}

impl<'a> NativeH264FrameSink<'a> {
    pub(super) fn new(
        config: &'a PipeConfig,
        output_width: u32,
        output_height: u32,
        started: Instant,
    ) -> Result<Self, RasterError> {
        if !matches!(config.codec, VideoCodec::H264 | VideoCodec::H265) {
            return Err(RasterError::ImageEncode(format!(
                "the built-in encoder cannot produce {:?} output; it supports H.264 (all platforms), \
                 H.265 (macOS VideoToolbox) in MP4, and RMLC lossless (.rmlc). FFmpeg subprocess \
                 encoding has been removed",
                config.codec
            )));
        }
        if config.codec == VideoCodec::H265 && !is_videotoolbox_available() {
            return Err(RasterError::ImageEncode(
                "the built-in H.265 encoder requires Apple VideoToolbox (macOS); FFmpeg subprocess \
                 encoding has been removed"
                    .into(),
            ));
        }
        let container_supported = config
            .output
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                ["mp4", "m4v", "mov"]
                    .iter()
                    .any(|supported| extension.eq_ignore_ascii_case(supported))
            });
        if !container_supported {
            return Err(RasterError::ImageEncode(format!(
                "the built-in encoder only writes MP4 (.mp4, .m4v, .mov); {} is not supported \
                 because FFmpeg subprocess encoding has been removed",
                config.output.display()
            )));
        }

        let has_audio = !active_audio_tracks(config).is_empty();

        let effective_fps = config.fps / f64::from(config.frame_step.max(1));
        let rational_fps = Rational::from_fps(effective_fps);
        let use_hardware = config.codec == VideoCodec::H265
            || (config.hw_accel == HwAccel::VideoToolbox && is_videotoolbox_available());
        let codec_id = match config.codec {
            VideoCodec::H265 => VideoCodecId::Hevc,
            _ => VideoCodecId::H264,
        };

        let (audio_track_cfg, audio_packets) = if has_audio {
            let mixed_pcm = mix_audio_tracks_pcm(config, NATIVE_AUDIO_SAMPLE_RATE)?;
            let (audio_specific_config, pkts) = encode_native_aac(&mixed_pcm)?;
            let cfg = AudioTrackConfig {
                codec: AudioCodecId::Aac,
                sample_rate: NATIVE_AUDIO_SAMPLE_RATE,
                channels: 2,
                timescale: NATIVE_AUDIO_SAMPLE_RATE,
                codec_config: audio_specific_config,
            };
            (Some(cfg), VecDeque::from(pkts))
        } else {
            (None, VecDeque::new())
        };

        let (encoder, initial_codec_config, allocate_yuv) = if use_hardware {
            let mut hw = HardwareVideoEncoder::new(codec_id).map_err(|e| {
                RasterError::ImageEncode(format!("Failed to create hardware video encoder: {e}"))
            })?;
            hw.configure(&VideoEncodeConfig {
                width: output_width,
                height: output_height,
                fps: rational_fps,
                codec: codec_id,
                crf: config.crf.min(51),
                preset: config.preset.clone(),
                color: ColorDescription::bt709_limited(),
            })
            .map_err(|e| {
                RasterError::ImageEncode(format!("Failed to configure hardware video encoder: {e}"))
            })?;
            let cfg = hw.codec_config();
            (NativeVideoEncoderImpl::Hardware(Box::new(hw)), cfg, false)
        } else {
            let (preset, profile, bframes) = match config.preset.to_ascii_lowercase().as_str() {
                "ultrafast" | "superfast" | "veryfast" => (Preset::Speed, Profile::Baseline, 0),
                "faster" | "fast" => (Preset::Speed, Profile::Main, 0),
                "slow" | "slower" | "veryslow" | "placebo" => (Preset::Quality, Profile::High, 2),
                _ => (Preset::Balanced, Profile::High, 0),
            };

            let mut enc_cfg = EncoderConfig::new(
                output_width,
                output_height,
                rational_fps.num,
                rational_fps.den,
            );
            enc_cfg.rate = RateControl::Crf(config.crf.min(51) as f32);
            enc_cfg.preset = preset;
            enc_cfg.profile = profile;
            enc_cfg.bframes = bframes;
            enc_cfg.color = ColorConfig {
                primaries: 1,
                transfer: 1,
                matrix: 1,
                full_range: false,
            };
            enc_cfg.format = PacketFormat::LengthPrefixed;

            let encoder = Encoder::new(enc_cfg).map_err(|e| {
                RasterError::ImageEncode(format!("Failed to initialize native H.264 encoder: {e}"))
            })?;
            let avcc = encoder.avcc();
            (
                NativeVideoEncoderImpl::PureRustH264(Box::new(encoder)),
                avcc,
                true,
            )
        };

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&config.output)
            .map_err(|e| {
                RasterError::ImageEncode(format!(
                    "Failed to open native MP4 output {}: {e}",
                    config.output.display()
                ))
            })?;

        let codec_config_written = !initial_codec_config.is_empty();
        let video_track = TrackConfig::Video(VideoTrackConfig {
            width: output_width,
            height: output_height,
            timescale: rational_fps.num,
            fps: rational_fps,
            codec: codec_id,
            codec_config: initial_codec_config,
            color: ColorDescription::bt709_limited(),
        });
        let mut tracks = vec![video_track];
        if let Some(audio_cfg) = audio_track_cfg {
            tracks.push(TrackConfig::Audio(audio_cfg));
        }

        let muxer = Mp4Muxer::new(file, &tracks, Mp4MuxerOptions::default()).map_err(|e| {
            RasterError::ImageEncode(format!("Failed to initialize native MP4 muxer: {e}"))
        })?;

        let y_stride = output_width as usize;
        let uv_stride = y_stride / 2;
        let (y_plane, u_plane, v_plane) = if allocate_yuv {
            let y_len = y_stride * (output_height as usize);
            let uv_len = uv_stride * ((output_height as usize) / 2);
            (vec![0u8; y_len], vec![0u8; uv_len], vec![0u8; uv_len])
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };

        Ok(Self {
            control: &config.control,
            started,
            input_width: config.width,
            input_height: config.height,
            output_width,
            output_height,
            total: config.duration_in_frames,
            start_frame: config.start_frame,
            frame_step: config.frame_step,
            effective_fps,
            frame_duration_ticks: i64::from(rational_fps.den),
            y_stride,
            uv_stride,
            y_plane,
            u_plane,
            v_plane,
            encoder,
            muxer,
            audio_packets,
            codec_config_written,
            encoded_count: 0,
        })
    }

    fn sync_codec_config(&mut self) -> Result<(), RasterError> {
        if self.codec_config_written {
            return Ok(());
        }
        if let NativeVideoEncoderImpl::Hardware(hw) = &self.encoder {
            let cfg = hw.codec_config();
            if !cfg.is_empty() {
                self.muxer.set_video_codec_config(0, cfg).map_err(|e| {
                    RasterError::ImageEncode(format!("Native MP4 codec config error: {e}"))
                })?;
                self.codec_config_written = true;
            }
        }
        Ok(())
    }

    fn write_media_packets(&mut self, packets: Vec<EncodedPacket>) -> Result<(), RasterError> {
        self.sync_codec_config()?;
        let den = self.frame_duration_ticks;
        for mut pkt in packets {
            pkt.stream_index = 0;
            pkt.pts = pkt.pts.saturating_mul(den);
            pkt.dts = pkt.dts.saturating_mul(den);
            pkt.duration = den;
            self.muxer.write_packet(&pkt).map_err(|e| {
                RasterError::ImageEncode(format!("Native MP4 mux write error: {e}"))
            })?;
            self.encoded_count = self.encoded_count.saturating_add(1).min(self.total);
            self.control.report_encoding_progress(EncodingProgress {
                encoded_frames: self.encoded_count,
                total_frames: self.total,
            });
        }
        Ok(())
    }

    fn write_h264enc_packets(
        &mut self,
        packets: Vec<rust_motion_h264enc::Packet>,
    ) -> Result<(), RasterError> {
        let converted = packets
            .into_iter()
            .map(|pkt| EncodedPacket {
                stream_index: 0,
                data: pkt.data,
                pts: pkt.pts,
                dts: pkt.dts,
                duration: 1,
                is_keyframe: pkt.keyframe,
            })
            .collect();
        self.write_media_packets(converted)
    }

    fn flush_audio_up_to(&mut self, cutoff_secs: f64) -> Result<(), RasterError> {
        let sr = f64::from(NATIVE_AUDIO_SAMPLE_RATE);
        while let Some(front) = self.audio_packets.front() {
            if (front.pts as f64 / sr) > cutoff_secs {
                break;
            }
            let pkt = self.audio_packets.pop_front().expect("checked front");
            self.muxer.write_packet(&pkt).map_err(|e| {
                RasterError::ImageEncode(format!("Native MP4 audio mux error: {e}"))
            })?;
        }
        Ok(())
    }

    /// Whether this sink encodes on the CPU, not on a hardware encoder.
    pub(super) fn encodes_on_cpu(&self) -> bool {
        matches!(self.encoder, NativeVideoEncoderImpl::PureRustH264(_))
    }

    pub(super) fn finish(mut self) -> Result<(), RasterError> {
        match &mut self.encoder {
            NativeVideoEncoderImpl::PureRustH264(enc) => {
                let trailing = enc.flush();
                self.write_h264enc_packets(trailing)?;
            }
            NativeVideoEncoderImpl::Hardware(hw) => {
                let trailing = hw.flush().map_err(|e| {
                    RasterError::ImageEncode(format!("Hardware encoder flush error: {e}"))
                })?;
                self.write_media_packets(trailing)?;
            }
        }
        self.flush_audio_up_to(f64::INFINITY)?;
        self.sync_codec_config()?;
        self.muxer
            .finish()
            .map_err(|e| RasterError::ImageEncode(format!("Native MP4 finish error: {e}")))
    }
}

impl FrameSink for NativeH264FrameSink<'_> {
    fn consume(&mut self, frame: u32, rgba: &[u8]) -> Result<(), RasterError> {
        self.control.check(self.started)?;
        let scaled = scale_rgba_frame(
            rgba,
            self.input_width,
            self.input_height,
            self.output_width,
            self.output_height,
        )?;
        match &mut self.encoder {
            NativeVideoEncoderImpl::PureRustH264(enc) => {
                rgba_to_yuv420_bt709(
                    &scaled,
                    self.output_width as usize,
                    self.output_height as usize,
                    &mut self.y_plane,
                    &mut self.u_plane,
                    &mut self.v_plane,
                );
                let yuv = YuvFrame {
                    y: &self.y_plane,
                    u: &self.u_plane,
                    v: &self.v_plane,
                    y_stride: self.y_stride,
                    uv_stride: self.uv_stride,
                };
                let packets = enc.encode(&yuv, i64::from(frame)).map_err(|e| {
                    RasterError::ImageEncode(format!(
                        "Native H.264 encode error on frame {frame}: {e}"
                    ))
                })?;
                self.write_h264enc_packets(packets)?;
            }
            NativeVideoEncoderImpl::Hardware(hw) => {
                let packets = hw.encode_rgba(&scaled, i64::from(frame), 1).map_err(|e| {
                    RasterError::ImageEncode(format!(
                        "Hardware video encode error on frame {frame}: {e}"
                    ))
                })?;
                self.write_media_packets(packets)?;
            }
        }
        self.flush_audio_up_to(f64::from(frame + 1) / self.effective_fps)?;

        if let Some(callback) = &self.control.progress {
            callback(RenderProgress {
                completed_frames: frame + 1,
                total_frames: self.total,
                frame: self.start_frame + frame * self.frame_step,
            });
        }
        Ok(())
    }

    #[cfg(all(target_os = "macos", feature = "metal"))]
    fn try_acquire_hardware_pixel_buffer(
        &mut self,
    ) -> Result<Option<rust_motion_media_hwaccel::HardwarePixelBuffer>, RasterError> {
        if self.input_width != self.output_width || self.input_height != self.output_height {
            return Ok(None);
        }
        match &mut self.encoder {
            NativeVideoEncoderImpl::Hardware(hw) => {
                // Prefer bi-planar NV12 IOSurface buffers on even dimensions so
                // Metal can convert RGBA->NV12 directly on the GPU without a
                // BGRA->YUV pass inside VideoToolbox.
                if self.output_width.is_multiple_of(2) && self.output_height.is_multiple_of(2) {
                    if let Ok(pb) = hw.acquire_nv12_pixel_buffer(false) {
                        return Ok(Some(pb));
                    }
                }
                hw.acquire_pixel_buffer().map(Some).map_err(|e| {
                    RasterError::ImageEncode(format!("Hardware pixel buffer acquire error: {e}"))
                })
            }
            NativeVideoEncoderImpl::PureRustH264(_) => Ok(None),
        }
    }

    #[cfg(all(target_os = "macos", feature = "metal"))]
    fn consume_hardware_pixel_buffer(
        &mut self,
        frame: u32,
        pb: rust_motion_media_hwaccel::HardwarePixelBuffer,
    ) -> Result<(), RasterError> {
        self.control.check(self.started)?;
        let packets = match &mut self.encoder {
            NativeVideoEncoderImpl::Hardware(hw) => hw
                .encode_pixel_buffer(&pb, i64::from(frame), 1)
                .map_err(|e| {
                    RasterError::ImageEncode(format!(
                        "Hardware zero-copy video encode error on frame {frame}: {e}"
                    ))
                })?,
            NativeVideoEncoderImpl::PureRustH264(_) => {
                return Err(RasterError::ImageEncode(
                    "Pure-Rust H.264 encoder does not accept hardware pixel buffers".into(),
                ));
            }
        };
        self.write_media_packets(packets)?;
        self.flush_audio_up_to(f64::from(frame + 1) / self.effective_fps)?;

        if let Some(callback) = &self.control.progress {
            callback(RenderProgress {
                completed_frames: frame + 1,
                total_frames: self.total,
                frame: self.start_frame + frame * self.frame_step,
            });
        }
        Ok(())
    }
}

/// Convert RGBA8 (straight alpha composited over black) into BT.709 limited-range planar YUV 4:2:0.
///
/// Uses a single-pass 2x2 block fixed-point Q16 converter so each RGBA texel is
/// read once (halving memory traffic vs separate Y and UV passes), and fans out
/// across row pairs with `rayon` for frames at least 128 pixels tall.
fn rgba_to_yuv420_bt709(
    rgba: &[u8],
    width: usize,
    height: usize,
    y_plane: &mut [u8],
    u_plane: &mut [u8],
    v_plane: &mut [u8],
) {
    #[inline]
    fn premul_pixel(p: &[u8]) -> (i32, i32, i32) {
        let a = p[3];
        if a == 255 {
            (i32::from(p[0]), i32::from(p[1]), i32::from(p[2]))
        } else if a == 0 {
            (0, 0, 0)
        } else {
            let af = i32::from(a);
            (
                (i32::from(p[0]) * af + 127) / 255,
                (i32::from(p[1]) * af + 127) / 255,
                (i32::from(p[2]) * af + 127) / 255,
            )
        }
    }

    // Q16 BT.709 limited-range coefficients:
    //   Y  = 16  + (0.2126*R + 0.7152*G + 0.0722*B) * (219/255)
    //   Cb = 128 + (-0.1146*R - 0.3854*G + 0.5000*B) * (224/255)
    //   Cr = 128 + ( 0.5000*R - 0.4542*G - 0.0458*B) * (224/255)
    // For chroma, summing 4 pixels and shifting by 18 averages in place.
    // The chroma coefficients sum to exactly 0 so neutral gray maps to 128.
    #[inline]
    fn luma_q16(r: i32, g: i32, b: i32) -> u8 {
        let y = 16 + ((11966 * r + 40254 * g + 4064 * b + 32768) >> 16);
        y.clamp(16, 235) as u8
    }

    let uv_stride = width / 2;
    #[cfg(target_arch = "aarch64")]
    #[inline]
    unsafe fn neon_luma_16(
        r: std::arch::aarch64::uint8x16_t,
        g: std::arch::aarch64::uint8x16_t,
        b: std::arch::aarch64::uint8x16_t,
    ) -> std::arch::aarch64::uint8x16_t {
        use std::arch::aarch64::*;
        let bias = vdupq_n_u32(32768);
        let y_off = vdupq_n_u16(16);
        let y_min = vdupq_n_u16(16);
        let y_max = vdupq_n_u16(235);
        let luma_half = |r8: uint8x8_t, g8: uint8x8_t, b8: uint8x8_t| -> uint16x8_t {
            let r16 = vmovl_u8(r8);
            let g16 = vmovl_u8(g8);
            let b16 = vmovl_u8(b8);
            let lo = vmlal_n_u16(
                vmlal_n_u16(
                    vmlal_n_u16(bias, vget_low_u16(r16), 11966),
                    vget_low_u16(g16),
                    40254,
                ),
                vget_low_u16(b16),
                4064,
            );
            let hi = vmlal_n_u16(
                vmlal_n_u16(
                    vmlal_n_u16(bias, vget_high_u16(r16), 11966),
                    vget_high_u16(g16),
                    40254,
                ),
                vget_high_u16(b16),
                4064,
            );
            let y16 = vaddq_u16(
                vcombine_u16(vshrn_n_u32::<16>(lo), vshrn_n_u32::<16>(hi)),
                y_off,
            );
            vminq_u16(vmaxq_u16(y16, y_min), y_max)
        };
        let lo = luma_half(vget_low_u8(r), vget_low_u8(g), vget_low_u8(b));
        let hi = luma_half(vget_high_u8(r), vget_high_u8(g), vget_high_u8(b));
        vcombine_u8(vmovn_u16(lo), vmovn_u16(hi))
    }

    #[cfg(target_arch = "aarch64")]
    #[inline]
    unsafe fn neon_chroma_8(
        rs: std::arch::aarch64::int16x8_t,
        gs: std::arch::aarch64::int16x8_t,
        bs: std::arch::aarch64::int16x8_t,
        cr: i16,
        cg: i16,
        cb: i16,
    ) -> std::arch::aarch64::uint8x8_t {
        use std::arch::aarch64::*;
        let bias = vdupq_n_s32(131072);
        let c_off = vdupq_n_s32(128);
        let c_min = vdupq_n_s32(16);
        let c_max = vdupq_n_s32(240);
        let eval = |rs4: int16x4_t, gs4: int16x4_t, bs4: int16x4_t| -> int16x4_t {
            let acc = vmlal_s16(
                vmlal_s16(vmlal_s16(bias, rs4, vdup_n_s16(cr)), gs4, vdup_n_s16(cg)),
                bs4,
                vdup_n_s16(cb),
            );
            let shifted = vaddq_s32(vshrq_n_s32::<18>(acc), c_off);
            vmovn_s32(vminq_s32(vmaxq_s32(shifted, c_min), c_max))
        };
        let lo = eval(vget_low_s16(rs), vget_low_s16(gs), vget_low_s16(bs));
        let hi = eval(vget_high_s16(rs), vget_high_s16(gs), vget_high_s16(bs));
        vqmovun_s16(vcombine_s16(lo, hi))
    }

    let convert_row_pair_scalar = |row0: &[u8],
                                   row1: &[u8],
                                   y0: &mut [u8],
                                   y1: &mut [u8],
                                   u_row: &mut [u8],
                                   v_row: &mut [u8]| {
        for cx in 0..u_row.len() {
            let x = cx * 2;
            let s = x * 4;
            let (r0, g0, b0) = premul_pixel(&row0[s..s + 4]);
            let (r1, g1, b1) = premul_pixel(&row0[s + 4..s + 8]);
            let (r2, g2, b2) = premul_pixel(&row1[s..s + 4]);
            let (r3, g3, b3) = premul_pixel(&row1[s + 4..s + 8]);

            y0[x] = luma_q16(r0, g0, b0);
            y0[x + 1] = luma_q16(r1, g1, b1);
            y1[x] = luma_q16(r2, g2, b2);
            y1[x + 1] = luma_q16(r3, g3, b3);

            let rs = r0 + r1 + r2 + r3;
            let gs = g0 + g1 + g2 + g3;
            let bs = b0 + b1 + b2 + b3;
            let cb = 128 + ((-6597 * rs - 22187 * gs + 28784 * bs + 131072) >> 18);
            let cr = 128 + ((28784 * rs - 26148 * gs - 2636 * bs + 131072) >> 18);
            u_row[cx] = cb.clamp(16, 240) as u8;
            v_row[cx] = cr.clamp(16, 240) as u8;
        }
    };

    let convert_row_pair = |cy: usize, y_pair: &mut [u8], u_row: &mut [u8], v_row: &mut [u8]| {
        let row0 = &rgba[cy * 2 * width * 4..(cy * 2 + 1) * width * 4];
        let row1 = &rgba[(cy * 2 + 1) * width * 4..(cy * 2 + 2) * width * 4];
        let (y0, y1) = y_pair.split_at_mut(width);
        #[cfg(target_arch = "aarch64")]
        {
            use std::arch::aarch64::*;
            let blocks = uv_stride / 8;
            for b in 0..blocks {
                let cx = b * 8;
                let x = cx * 2;
                let s = x * 4;
                // SAFETY: `x + 16 <= uv_stride * 2 <= width`, `s + 64 <= width * 4`,
                // and `cx + 8 <= uv_stride` because `blocks == uv_stride / 8`.
                let opaque = unsafe {
                    let p0 = vld4q_u8(row0.as_ptr().add(s));
                    let p1 = vld4q_u8(row1.as_ptr().add(s));
                    if vminvq_u8(vandq_u8(p0.3, p1.3)) == 255 {
                        vst1q_u8(y0.as_mut_ptr().add(x), neon_luma_16(p0.0, p0.1, p0.2));
                        vst1q_u8(y1.as_mut_ptr().add(x), neon_luma_16(p1.0, p1.1, p1.2));
                        let rs =
                            vreinterpretq_s16_u16(vaddq_u16(vpaddlq_u8(p0.0), vpaddlq_u8(p1.0)));
                        let gs =
                            vreinterpretq_s16_u16(vaddq_u16(vpaddlq_u8(p0.1), vpaddlq_u8(p1.1)));
                        let bs =
                            vreinterpretq_s16_u16(vaddq_u16(vpaddlq_u8(p0.2), vpaddlq_u8(p1.2)));
                        vst1_u8(
                            u_row.as_mut_ptr().add(cx),
                            neon_chroma_8(rs, gs, bs, -6597, -22187, 28784),
                        );
                        vst1_u8(
                            v_row.as_mut_ptr().add(cx),
                            neon_chroma_8(rs, gs, bs, 28784, -26148, -2636),
                        );
                        true
                    } else {
                        false
                    }
                };
                if !opaque {
                    convert_row_pair_scalar(
                        &row0[s..s + 64],
                        &row1[s..s + 64],
                        &mut y0[x..x + 16],
                        &mut y1[x..x + 16],
                        &mut u_row[cx..cx + 8],
                        &mut v_row[cx..cx + 8],
                    );
                }
            }
            let cx_tail = blocks * 8;
            if cx_tail < uv_stride {
                let x_tail = cx_tail * 2;
                let s_tail = x_tail * 4;
                convert_row_pair_scalar(
                    &row0[s_tail..],
                    &row1[s_tail..],
                    &mut y0[x_tail..],
                    &mut y1[x_tail..],
                    &mut u_row[cx_tail..],
                    &mut v_row[cx_tail..],
                );
            }
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            convert_row_pair_scalar(row0, row1, y0, y1, u_row, v_row);
        }
    };

    let total_pairs = height / 2;
    if height >= 128 && uv_stride > 0 {
        use rayon::prelude::*;
        // Coarse bands avoid spawning hundreds of tiny per-row tasks once each
        // row pair is NEON-accelerated.
        let pairs_per_band = total_pairs.div_ceil(8).max(16);
        let y_band = pairs_per_band * width * 2;
        let uv_band = pairs_per_band * uv_stride;
        y_plane
            .par_chunks_mut(y_band)
            .zip(u_plane.par_chunks_mut(uv_band))
            .zip(v_plane.par_chunks_mut(uv_band))
            .enumerate()
            .for_each(|(band_idx, ((y_chunk, u_chunk), v_chunk))| {
                let base_cy = band_idx * pairs_per_band;
                let count = u_chunk.len() / uv_stride;
                for local_cy in 0..count {
                    let y_pair = &mut y_chunk[local_cy * 2 * width..(local_cy * 2 + 2) * width];
                    let u_row = &mut u_chunk[local_cy * uv_stride..(local_cy + 1) * uv_stride];
                    let v_row = &mut v_chunk[local_cy * uv_stride..(local_cy + 1) * uv_stride];
                    convert_row_pair(base_cy + local_cy, y_pair, u_row, v_row);
                }
            });
    } else if uv_stride > 0 {
        for cy in 0..total_pairs {
            let y_pair = &mut y_plane[cy * 2 * width..(cy * 2 + 2) * width];
            let u_row = &mut u_plane[cy * uv_stride..(cy + 1) * uv_stride];
            let v_row = &mut v_plane[cy * uv_stride..(cy + 1) * uv_stride];
            convert_row_pair(cy, y_pair, u_row, v_row);
        }
    }
}

#[cfg(test)]
mod yuv_tests {
    use super::*;

    fn rgba_to_yuv420_bt709_ref(
        rgba: &[u8],
        width: usize,
        height: usize,
    ) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let uv_stride = width / 2;
        let mut y_plane = vec![0u8; width * height];
        let mut u_plane = vec![0u8; uv_stride * (height / 2)];
        let mut v_plane = vec![0u8; uv_stride * (height / 2)];
        let rgb = |x: usize, y: usize| -> (f32, f32, f32) {
            let i = (y * width + x) * 4;
            let alpha = rgba[i + 3];
            if alpha == 255 {
                (
                    f32::from(rgba[i]),
                    f32::from(rgba[i + 1]),
                    f32::from(rgba[i + 2]),
                )
            } else {
                let a = f32::from(alpha) / 255.0;
                (
                    f32::from(rgba[i]) * a,
                    f32::from(rgba[i + 1]) * a,
                    f32::from(rgba[i + 2]) * a,
                )
            }
        };
        for y in 0..height {
            for x in 0..width {
                let (r, g, b) = rgb(x, y);
                let luma = 16.0 + (0.2126 * r + 0.7152 * g + 0.0722 * b) * (219.0 / 255.0);
                y_plane[y * width + x] = luma.round().clamp(16.0, 235.0) as u8;
            }
        }
        let k = 224.0 / 255.0;
        for cy in 0..height / 2 {
            for cx in 0..uv_stride {
                let (r0, g0, b0) = rgb(cx * 2, cy * 2);
                let (r1, g1, b1) = rgb(cx * 2 + 1, cy * 2);
                let (r2, g2, b2) = rgb(cx * 2, cy * 2 + 1);
                let (r3, g3, b3) = rgb(cx * 2 + 1, cy * 2 + 1);
                let r = (r0 + r1 + r2 + r3) * 0.25;
                let g = (g0 + g1 + g2 + g3) * 0.25;
                let b = (b0 + b1 + b2 + b3) * 0.25;
                let cb = 128.0 + (-0.1146 * r - 0.3854 * g + 0.5 * b) * k;
                let cr = 128.0 + (0.5 * r - 0.4542 * g - 0.0458 * b) * k;
                u_plane[cy * uv_stride + cx] = cb.round().clamp(16.0, 240.0) as u8;
                v_plane[cy * uv_stride + cx] = cr.round().clamp(16.0, 240.0) as u8;
            }
        }
        (y_plane, u_plane, v_plane)
    }

    #[test]
    fn fixed_point_yuv_matches_float_reference_and_keeps_neutral_gray() {
        let (w, h) = (64usize, 132usize); // exercises rayon path (>= 128)
        let mut rgba = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                if y < 4 {
                    // Neutral gray ramp must map Cb/Cr to exact 128.
                    let g = ((x * 4) % 256) as u8;
                    rgba[i..i + 4].copy_from_slice(&[g, g, g, 255]);
                } else {
                    rgba[i] = ((x * 13 + y * 7) % 256) as u8;
                    rgba[i + 1] = ((x * 5 + y * 19) % 256) as u8;
                    rgba[i + 2] = ((x * 23 + y * 3) % 256) as u8;
                    rgba[i + 3] = match y % 5 {
                        0 => 0,
                        1 => 128,
                        _ => 255,
                    };
                }
            }
        }
        let mut y = vec![0u8; w * h];
        let mut u = vec![0u8; (w / 2) * (h / 2)];
        let mut v = vec![0u8; (w / 2) * (h / 2)];
        rgba_to_yuv420_bt709(&rgba, w, h, &mut y, &mut u, &mut v);
        let (ry, ru, rv) = rgba_to_yuv420_bt709_ref(&rgba, w, h);

        for cy in 0..2 {
            for cx in 0..(w / 2) {
                assert_eq!(u[cy * (w / 2) + cx], 128);
                assert_eq!(v[cy * (w / 2) + cx], 128);
            }
        }
        let max_diff =
            |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
        assert!(max_diff(&y, &ry) <= 1, "Y max diff {}", max_diff(&y, &ry));
        assert!(max_diff(&u, &ru) <= 1, "U max diff {}", max_diff(&u, &ru));
        assert!(max_diff(&v, &rv) <= 1, "V max diff {}", max_diff(&v, &rv));
    }
}
