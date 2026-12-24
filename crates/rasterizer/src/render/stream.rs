//! Ordered-frame streaming, pipe-config validation, frame scaling and FFmpeg process waiting.

use super::*;

/// Render at most `window` frames ahead, consuming them in timeline order.
/// A new task is issued only after the consumer releases an earlier frame.
/// Thus rendering can overlap pipe writes without retaining extra frame batches.
pub(super) fn stream_ordered_frames<F, C>(
    pool: &rayon::ThreadPool,
    total: u32,
    window: usize,
    render: F,
    mut consume: C,
) -> Result<(), RasterError>
where
    F: Fn(u32) -> Result<Vec<u8>, RasterError> + Sync,
    C: FnMut(u32, Vec<u8>) -> Result<(), RasterError>,
{
    if window == 0 {
        return Err(RasterError::Init(
            "Render concurrency must be greater than zero".into(),
        ));
    }
    let stopped = AtomicBool::new(false);
    // Signal queued tasks on errors and unwinding, before the scope joins them.
    struct StopOnDrop<'a>(&'a AtomicBool);
    impl Drop for StopOnDrop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    pool.in_place_scope(|scope| {
        let _stop = StopOnDrop(&stopped);
        let (sender, receiver) = std::sync::mpsc::channel();
        let render = &render;
        let stopped = &stopped;
        let submit = |frame| {
            let sender = sender.clone();
            scope.spawn(move |_| {
                if stopped.load(Ordering::Relaxed) {
                    return;
                }
                // Forward panics too, so a missing frame cannot deadlock the
                // ordered consumer. The caller retains normal panic semantics.
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| render(frame)));
                let _ = sender.send((frame, result));
            });
        };
        let mut submitted = total.min(u32::try_from(window).unwrap_or(u32::MAX));
        for frame in 0..submitted {
            submit(frame);
        }
        let mut next = 0;
        let mut pending = std::collections::BTreeMap::new();
        while next < total {
            let (frame, result) = receiver.recv().map_err(|_| {
                RasterError::Init(
                    "Render workers stopped before completing the frame window".into(),
                )
            })?;
            let rgba = match result {
                Ok(result) => result?,
                Err(panic) => std::panic::resume_unwind(panic),
            };
            pending.insert(frame, rgba);
            while let Some(rgba) = pending.remove(&next) {
                consume(next, rgba)?;
                next += 1;
                if submitted < total {
                    submit(submitted);
                    submitted += 1;
                }
            }
        }
        Ok(())
    })
}

/// Runs `produce` here and `sink` on a thread of its own, so the sink encodes
/// one frame while the next one is rendered. `produce` hands its frames, in
/// order, to the sink it is given.
pub(super) fn consume_on_thread<S, P>(sink: &mut S, produce: P) -> Result<(), RasterError>
where
    S: FrameSink + Send,
    P: FnOnce(&mut dyn FrameSink) -> Result<(), RasterError>,
{
    // One frame waits while another is consumed; a slower sink holds back the
    // producer.
    let (frames, incoming) = std::sync::mpsc::sync_channel::<(u32, Vec<u8>)>(1);
    let (spent, spare) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::scope(|scope| {
        let consumer = scope.spawn(move || -> Result<(), RasterError> {
            for (frame, rgba) in incoming {
                sink.consume(frame, &rgba)?;
                // The producer may have finished and dropped its end.
                let _ = spent.send(rgba);
            }
            Ok(())
        });
        let mut forward = move |frame: u32, rgba: &[u8]| {
            let mut buffer = spare.try_recv().unwrap_or_default();
            buffer.clear();
            buffer.extend_from_slice(rgba);
            frames
                .send((frame, buffer))
                .map_err(|_| RasterError::Init("the frame consumer stopped".into()))
        };
        let produced = produce(&mut forward);
        // Closes the channel, so the consumer ends once it has drained it.
        drop(forward);
        match consumer.join() {
            // A failing sink is why the producer failed, so it comes first.
            Ok(consumed) => consumed.and(produced),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

pub(super) fn validate_pipe_config(config: &PipeConfig) -> Result<(), RasterError> {
    let (output_width, output_height) = config.output_dimensions()?;
    if config.width == 0 || config.height == 0 {
        return Err(RasterError::Init(
            "render width and height must be positive".into(),
        ));
    }
    if !config.fps.is_finite() || config.fps <= 0.0 {
        return Err(RasterError::Init(
            "render FPS must be finite and positive".into(),
        ));
    }
    if config.duration_in_frames == 0 {
        return Err(RasterError::Init(
            "render duration must contain at least one frame".into(),
        ));
    }
    if config.frame_step == 0 {
        return Err(RasterError::Init(
            "render frame step must be greater than zero".into(),
        ));
    }
    config
        .start_frame
        .checked_add((config.duration_in_frames - 1).saturating_mul(config.frame_step))
        .ok_or_else(|| RasterError::Init("render frame range overflows u32".into()))?;
    if !matches!(config.codec, VideoCodec::Gif | VideoCodec::Lossless)
        && (!output_width.is_multiple_of(2) || !output_height.is_multiple_of(2))
    {
        return Err(RasterError::Init(
            "video render width and height must be even".into(),
        ));
    }
    let max_crf = match config.codec {
        VideoCodec::H264 | VideoCodec::H265 => Some(51),
        VideoCodec::Vp9 | VideoCodec::Av1 => Some(63),
        VideoCodec::ProRes | VideoCodec::Gif | VideoCodec::Lossless => None,
    };
    if max_crf.is_some_and(|maximum| config.crf > maximum) {
        return Err(RasterError::Init(format!(
            "CRF {} exceeds the {:?} maximum of {}",
            config.crf,
            config.codec,
            max_crf.expect("checked above")
        )));
    }
    if !config.audio_tracks.is_empty() {
        match config.codec {
            VideoCodec::Gif => {
                return Err(RasterError::Scene(
                    "GIF output does not support audio tracks".into(),
                ));
            }
            VideoCodec::Lossless => {
                return Err(RasterError::Scene(
                    "RMLC lossless output does not support audio tracks".into(),
                ));
            }
            _ => {}
        }
    }
    validate_audio_tracks(&config.audio_tracks, &config.security_policy)
}

pub(super) fn scale_rgba_frame(
    rgba: &[u8],
    width: u32,
    height: u32,
    output_width: u32,
    output_height: u32,
) -> Result<std::borrow::Cow<'_, [u8]>, RasterError> {
    if width == output_width && height == output_height {
        return Ok(std::borrow::Cow::Borrowed(rgba));
    }
    let image = image::RgbaImage::from_raw(width, height, rgba.to_vec()).ok_or_else(|| {
        RasterError::ImageEncode("rendered RGBA buffer has an invalid length".into())
    })?;
    Ok(std::borrow::Cow::Owned(
        image::imageops::resize(
            &image,
            output_width,
            output_height,
            image::imageops::FilterType::Lanczos3,
        )
        .into_raw(),
    ))
}
