//! Simple owned RGBA8 image buffer and HDR sample detection.

use rust_motion_color::SampleType;

use crate::error::AllocationError;

/// A simple owned RGBA8 image, used for display and thumbnails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgba8Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Rgba8Image {
    /// Number of bytes of an RGBA8 image, or `None` if it does not fit in `usize`.
    pub fn byte_len(width: u32, height: u32) -> Option<usize> {
        (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
    }

    /// Creates a zeroed image, returning an error instead of wrapping or aborting when the
    /// pixel buffer cannot be represented or reserved. A zero width or height gives an empty
    /// buffer. On success `pixels.len() == width * height * 4` holds mathematically.
    pub fn try_new(width: u32, height: u32) -> Result<Self, AllocationError> {
        let len = Self::byte_len(width, height).ok_or(AllocationError::SizeOverflow)?;
        // `Vec` cannot hold more than `isize::MAX` bytes.
        if len > isize::MAX as usize {
            return Err(AllocationError::SizeOverflow);
        }
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(len)
            .map_err(|_| AllocationError::NotEnoughMemory { bytes: len })?;
        pixels.resize(len, 0);
        Ok(Self {
            width,
            height,
            pixels,
        })
    }
}

/// Is this sample type able to hold values above 1.0 (HDR)?
pub fn is_hdr(sample: SampleType) -> bool {
    matches!(sample, SampleType::F32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_sizes_have_exactly_width_height_four_bytes() {
        for (w, h) in [(1u32, 1u32), (3, 2), (17, 5), (256, 64)] {
            let image = Rgba8Image::try_new(w, h).unwrap();
            assert_eq!(image.pixels.len(), w as usize * h as usize * 4);
            assert!(image.pixels.iter().all(|&b| b == 0));
            assert_eq!((image.width, image.height), (w, h));
        }
    }

    #[test]
    fn zero_dimensions_give_an_empty_buffer() {
        for (w, h) in [
            (0u32, 0u32),
            (0, 100),
            (100, 0),
            (u32::MAX, 0),
            (0, u32::MAX),
        ] {
            let image = Rgba8Image::try_new(w, h).unwrap();
            assert!(image.pixels.is_empty(), "{w}x{h}");
            assert_eq!((image.width, image.height), (w, h));
        }
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn overflowing_sizes_are_rejected_without_allocating() {
        // 2^31 * 2^31 * 4 = 2^64 wraps to zero in unchecked arithmetic.
        assert_eq!(
            Rgba8Image::try_new(1 << 31, 1 << 31),
            Err(AllocationError::SizeOverflow)
        );
        assert_eq!(
            Rgba8Image::try_new(u32::MAX, u32::MAX),
            Err(AllocationError::SizeOverflow)
        );
        // Representable in usize but larger than a Vec may hold (isize::MAX bytes).
        assert_eq!(
            Rgba8Image::try_new(1 << 31, 1 << 30),
            Err(AllocationError::SizeOverflow)
        );
        assert_eq!(Rgba8Image::byte_len(1 << 31, 1 << 31), None);
    }

    #[cfg(target_pointer_width = "32")]
    #[test]
    fn overflowing_sizes_are_rejected_on_32_bit_targets() {
        assert_eq!(
            Rgba8Image::try_new(1 << 16, 1 << 14),
            Err(AllocationError::SizeOverflow)
        );
    }
}
