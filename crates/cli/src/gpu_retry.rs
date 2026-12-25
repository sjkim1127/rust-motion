//! `--backend auto` renders again on the CPU when the GPU fails a render.

use crate::args::RenderBackend;
use rust_motion_rasterizer::RasterError;
use std::time::Duration;

/// Why a failed render should run again on the native backend: the GPU failed
/// it, and the caller left the choice of backend to us. `--backend gpu` and
/// `--strict-gpu` ask for the GPU, so their errors are reported instead.
pub(crate) fn cpu_retry_reason(
    requested: RenderBackend,
    strict_gpu: bool,
    error: &anyhow::Error,
) -> Option<String> {
    if requested != RenderBackend::Auto || strict_gpu {
        return None;
    }
    match error.downcast_ref::<RasterError>()? {
        RasterError::Gpu(message) => Some(format!(
            "the GPU render failed ({message}); rendering again with the native backend"
        )),
        _ => None,
    }
}

/// What a second attempt may still take of `--timeout`, when `elapsed` passed
/// since the first one started. `None` without a timeout.
pub(crate) fn remaining_timeout(
    timeout_seconds: Option<u64>,
    elapsed: Duration,
) -> Option<Duration> {
    timeout_seconds.map(|seconds| Duration::from_secs(seconds).saturating_sub(elapsed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu_error() -> anyhow::Error {
        RasterError::Gpu("out of memory".into()).into()
    }

    #[test]
    fn auto_retries_a_render_the_gpu_failed() {
        let reason = cpu_retry_reason(RenderBackend::Auto, false, &gpu_error())
            .expect("auto retries on the CPU");

        assert!(reason.contains("out of memory"), "reason: {reason}");
    }

    #[test]
    fn a_requested_gpu_reports_its_error() {
        assert_eq!(
            cpu_retry_reason(RenderBackend::Gpu, false, &gpu_error()),
            None
        );
        assert_eq!(
            cpu_retry_reason(RenderBackend::Auto, true, &gpu_error()),
            None
        );
    }

    #[test]
    fn an_error_that_is_not_the_gpu_is_not_retried() {
        let scene: anyhow::Error = RasterError::Scene("bad scene".into()).into();

        assert_eq!(cpu_retry_reason(RenderBackend::Auto, false, &scene), None);
    }

    #[test]
    fn a_retry_gets_only_what_is_left_of_the_timeout() {
        let after = |seconds| remaining_timeout(Some(60), Duration::from_secs(seconds));

        assert_eq!(after(55), Some(Duration::from_secs(5)));
        assert_eq!(after(70), Some(Duration::ZERO));
        assert_eq!(remaining_timeout(None, Duration::from_secs(55)), None);
    }
}
