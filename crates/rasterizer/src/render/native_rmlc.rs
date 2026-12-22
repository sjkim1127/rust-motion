//! Built-in native lossless RMLC video encoder sink (pure-Rust, RGBA8 preserved exactly).

use std::fs::{File, OpenOptions};

use rust_motion_media_core::Rational;
use rust_motion_rmlc::{Header, LosslessWriter};

use super::*;

pub(super) struct NativeLosslessFrameSink<'a> {
    control: &'a RenderControl,
    started: Instant,
    input_width: u32,
    input_height: u32,
    output_width: u32,
    output_height: u32,
    total: u32,
    start_frame: u32,
    frame_step: u32,
    writer: LosslessWriter<File>,
    encoded_count: u32,
}

impl<'a> NativeLosslessFrameSink<'a> {
    pub(super) fn new(
        config: &'a PipeConfig,
        output_width: u32,
        output_height: u32,
        started: Instant,
    ) -> Result<Self, RasterError> {
        if config.codec != VideoCodec::Lossless {
            return Err(RasterError::ImageEncode(format!(
                "the built-in lossless sink cannot produce {:?} output",
                config.codec
            )));
        }
        let container_supported = config
            .output
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("rmlc"));
        if !container_supported {
            return Err(RasterError::ImageEncode(format!(
                "the built-in lossless encoder only writes the RMLC container (.rmlc); {} has a \
                 different extension",
                config.output.display()
            )));
        }
        if !active_audio_tracks(config).is_empty() {
            return Err(RasterError::ImageEncode(
                "RMLC lossless output does not support audio tracks".into(),
            ));
        }

        let effective_fps = config.fps / f64::from(config.frame_step.max(1));
        let rational_fps = Rational::from_fps(effective_fps);
        let header = Header::new(
            output_width,
            output_height,
            rational_fps.num,
            rational_fps.den,
            config.duration_in_frames,
        )
        .map_err(|error| {
            RasterError::ImageEncode(format!("Invalid RMLC container header: {error}"))
        })?;

        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&config.output)
            .map_err(|error| {
                RasterError::ImageEncode(format!(
                    "Failed to open lossless RMLC output {}: {error}",
                    config.output.display()
                ))
            })?;
        let writer = LosslessWriter::new(file, header).map_err(|error| {
            RasterError::ImageEncode(format!(
                "Failed to initialize lossless RMLC writer: {error}"
            ))
        })?;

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
            writer,
            encoded_count: 0,
        })
    }

    pub(super) fn finish(self) -> Result<(), RasterError> {
        self.writer.finish().map_err(|error| {
            RasterError::ImageEncode(format!("Failed to finish lossless RMLC output: {error}"))
        })?;
        Ok(())
    }
}

impl FrameSink for NativeLosslessFrameSink<'_> {
    fn consume(&mut self, frame: u32, rgba: &[u8]) -> Result<(), RasterError> {
        self.control.check(self.started)?;
        let scaled = scale_rgba_frame(
            rgba,
            self.input_width,
            self.input_height,
            self.output_width,
            self.output_height,
        )?;
        self.writer.write_frame(&scaled).map_err(|error| {
            RasterError::ImageEncode(format!(
                "Lossless RMLC encode error on frame {frame}: {error}"
            ))
        })?;
        self.encoded_count = self.encoded_count.saturating_add(1).min(self.total);
        self.control.report_encoding_progress(EncodingProgress {
            encoded_frames: self.encoded_count,
            total_frames: self.total,
        });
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
