//! Errors the device reports outside an error scope, and `wgpu`'s own panics.
//!
//! `wgpu` panics on both by default. Either one fails the render it hits: the
//! commands that depend on a rejected one are not run, so its frames cannot be
//! trusted. It also retires the backend, because a rejected texture or buffer
//! stays in the caches, where a later render would draw it as blank without any
//! error.

use crate::backend::{FrameSink, RasterError};
use std::any::Any;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::OnceLock;

/// The first error of a device.
#[derive(Default)]
pub(crate) struct DeviceErrors {
    first: OnceLock<String>,
}

impl DeviceErrors {
    pub(crate) fn record(&self, message: String) {
        // Later errors follow from the first.
        let _ = self.first.set(message);
    }

    /// Fail if the device has reported an error.
    pub(crate) fn check(&self) -> Result<(), RasterError> {
        match self.first.get() {
            None => Ok(()),
            Some(message) => Err(RasterError::Gpu(message.clone())),
        }
    }

    /// Run `render`, and fail it if the device reported an error meanwhile,
    /// whatever `render` itself returned, or if `wgpu` panicked in it.
    pub(crate) fn guard<T>(
        &self,
        render: impl FnOnce() -> Result<T, RasterError>,
    ) -> Result<T, RasterError> {
        if let Some(message) = self.first.get() {
            return Err(RasterError::Gpu(format!(
                "an earlier error retired this backend, create a new one: {message}"
            )));
        }
        match catch_unwind(AssertUnwindSafe(render)) {
            Ok(result) => {
                self.check()?;
                result
            }
            Err(panic) => {
                if let Some(message) = wgpu_panic_message(panic.as_ref()) {
                    self.record(message.to_owned());
                }
                match self.check() {
                    Err(error) => Err(error),
                    // Not the GPU's doing: a bug, or the caller's own panic.
                    Ok(()) => resume_unwind(panic),
                }
            }
        }
    }
}

/// The message of a panic `wgpu` raises for an operation it cannot report,
/// which reads `Error in <operation>: <cause>`.
fn wgpu_panic_message(panic: &(dyn Any + Send)) -> Option<&str> {
    let message = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())?;
    message.starts_with("Error in ").then_some(message)
}

/// A sink that takes no more frames once the device has reported an error.
pub(crate) struct CheckedSink<'a> {
    pub(crate) sink: &'a mut dyn FrameSink,
    pub(crate) errors: &'a DeviceErrors,
}

impl FrameSink for CheckedSink<'_> {
    fn consume(&mut self, frame: u32, rgba: &[u8]) -> Result<(), RasterError> {
        self.errors.check()?;
        self.sink.consume(frame, rgba)
    }

    #[cfg(all(target_os = "macos", feature = "metal"))]
    fn try_acquire_hardware_pixel_buffer(
        &mut self,
    ) -> Result<Option<rust_motion_media_hwaccel::HardwarePixelBuffer>, RasterError> {
        self.sink.try_acquire_hardware_pixel_buffer()
    }

    #[cfg(all(target_os = "macos", feature = "metal"))]
    fn consume_hardware_pixel_buffer(
        &mut self,
        frame: u32,
        pb: rust_motion_media_hwaccel::HardwarePixelBuffer,
    ) -> Result<(), RasterError> {
        self.errors.check()?;
        self.sink.consume_hardware_pixel_buffer(frame, pb)
    }
}
