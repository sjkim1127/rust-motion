//! Built-in animated GIF sink (pure-Rust `rust-motion-gif`).

use std::fs::File;
use std::io::BufWriter;

use rust_motion_gif::GifEncoder;
use rust_motion_media_core::Rational;

use super::*;

/// Browsers play a GIF frame shorter than 2/100 s as 10/100 s.
const MAX_GIF_FPS: f64 = 50.0;

pub(super) struct NativeGifFrameSink<'a> {
    control: &'a RenderControl,
    started: Instant,
    input_width: u32,
    input_height: u32,
    output_width: u32,
    output_height: u32,
    total: u32,
    start_frame: u32,
    frame_step: u32,
    encoder: GifEncoder<BufWriter<File>>,
    encoded_count: u32,
}

impl<'a> NativeGifFrameSink<'a> {
    pub(super) fn new(
        config: &'a PipeConfig,
        output_width: u32,
        output_height: u32,
        started: Instant,
    ) -> Result<Self, RasterError> {
        let container_supported = config
            .output
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("gif"));
        if !container_supported {
            return Err(RasterError::ImageEncode(format!(
                "the built-in GIF encoder only writes .gif files; {} has a different extension",
                config.output.display()
            )));
        }

        let effective_fps = config.fps / f64::from(config.frame_step.max(1));
        if effective_fps > MAX_GIF_FPS {
            tracing::warn!(
                fps = effective_fps,
                "GIF output plays at most {MAX_GIF_FPS} frames per second; frames are left out \
                 and the duration is kept"
            );
        }
        let rate = Rational::from_fps(effective_fps);

        let file = File::create(&config.output).map_err(|error| {
            RasterError::ImageEncode(format!(
                "Failed to open GIF output {}: {error}",
                config.output.display()
            ))
        })?;
        let encoder = GifEncoder::new(
            BufWriter::new(file),
            output_width,
            output_height,
            rate.num,
            rate.den,
        )
        .map_err(|error| {
            RasterError::ImageEncode(format!("Failed to start GIF output: {error}"))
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
            encoder,
            encoded_count: 0,
        })
    }

    pub(super) fn finish(self) -> Result<(), RasterError> {
        self.encoder.finish().map_err(|error| {
            RasterError::ImageEncode(format!("Failed to finish GIF output: {error}"))
        })?;
        Ok(())
    }
}

impl FrameSink for NativeGifFrameSink<'_> {
    fn consume(&mut self, frame: u32, rgba: &[u8]) -> Result<(), RasterError> {
        self.control.check(self.started)?;
        let scaled = scale_rgba_frame(
            rgba,
            self.input_width,
            self.input_height,
            self.output_width,
            self.output_height,
        )?;
        self.encoder.write_frame(&scaled).map_err(|error| {
            RasterError::ImageEncode(format!("GIF encode error on frame {frame}: {error}"))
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
