//! Conversion between premultiplied alpha, which rendered frames hold, and straight alpha, which
//! image files and `RgbaImage` sources hold.

/// Converts premultiplied RGBA8 pixels to straight alpha in place, as PNG, WebP and `ImageData`
/// expect.
///
/// Opaque pixels are unchanged and fully transparent ones become zero. A colour channel above
/// its alpha, which resampling can produce, becomes 255.
pub fn demultiply_alpha(rgba: &mut [u8]) {
    for pixel in rgba.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        match alpha {
            255 => {}
            0 => pixel[..3].fill(0),
            _ => {
                for channel in &mut pixel[..3] {
                    *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
                }
            }
        }
    }
}

/// Converts straight RGBA8 pixels to premultiplied alpha in place.
pub(crate) fn premultiply_alpha(rgba: &mut [u8]) {
    for pixel in rgba.chunks_exact_mut(4) {
        let alpha = u16::from(pixel[3]);
        for channel in &mut pixel[..3] {
            *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every premultiplied colour and alpha survives a round trip through straight alpha.
    #[test]
    fn premultiplied_pixels_round_trip_through_straight_alpha() {
        for alpha in 0..=255u8 {
            for value in 0..=alpha {
                let mut pixel = [value, value, value, alpha];
                demultiply_alpha(&mut pixel);
                premultiply_alpha(&mut pixel);
                assert_eq!(pixel, [value, value, value, alpha]);
            }
        }
    }

    #[test]
    fn channels_above_alpha_saturate() {
        let mut pixels = [200, 10, 0, 100, 9, 9, 9, 0];
        demultiply_alpha(&mut pixels);
        assert_eq!(pixels, [255, 26, 0, 100, 0, 0, 0, 0]);
    }
}
