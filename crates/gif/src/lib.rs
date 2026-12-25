//! Animated GIF (GIF89a) encoder for RGBA8 frames.
//!
//! Frames are pushed one at a time at a fixed rate. Each stored image covers only the
//! rectangle that changed, with a palette of its own, and unchanged pixels inside it are
//! transparent. Alpha is ignored: the animation is opaque.
//!
//! A pixel is stored again when its colour has moved by more than one level in some channel
//! since it was last stored. It is also stored again when the screen shows only an
//! approximation of it and the new image has its exact colour, so whenever a frame has at most
//! 255 colours, what is on screen is within one level of it.
//!
//! GIF delays are whole hundredths of a second, and browsers play a delay below two
//! hundredths as ten. Above 50 frames per second, only one frame in every 2/100 s is therefore
//! stored, and the animation keeps its duration to within 2/100 s.
//!
//! ```
//! use rust_motion_gif::GifEncoder;
//!
//! let mut encoder = GifEncoder::new(Vec::new(), 2, 1, 25, 1)?;
//! encoder.write_frame(&[255, 0, 0, 255, 0, 0, 255, 255])?;
//! let gif = encoder.finish()?;
//! assert!(gif.starts_with(b"GIF89a"));
//! # Ok::<(), rust_motion_gif::GifError>(())
//! ```

mod lzw;
mod palette;

use std::io::Write;

use palette::Palette;

/// The shortest delay, in hundredths of a second, that browsers play as written.
const MIN_DELAY: u64 = 2;
/// The longest delay one image can carry.
const MAX_DELAY: u64 = u16::MAX as u64;
/// Colours this close in every channel count as the same. A slowly moving gradient would
/// otherwise be stored again in every image.
const TOLERANCE: u8 = 1;

/// Whether two colours are further apart than the tolerance.
fn differs(old: [u8; 3], new: [u8; 3]) -> bool {
    (0..3).any(|channel| old[channel].abs_diff(new[channel]) > TOLERANCE)
}

/// Why a GIF could not be written.
#[derive(Debug, thiserror::Error)]
pub enum GifError {
    #[error("GIF dimensions must be between 1 and 65535, got {width}x{height}")]
    Dimensions { width: u32, height: u32 },
    #[error("frame rate must be a positive fraction, got {num}/{den}")]
    FrameRate { num: u32, den: u32 },
    #[error("a frame needs {expected} bytes of RGBA, got {actual}")]
    FrameLength { expected: usize, actual: usize },
    #[error("a GIF needs at least one frame")]
    NoFrames,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// One image of the file: a rectangle of the canvas with its own palette.
struct Image {
    left: u16,
    top: u16,
    width: u16,
    height: u16,
    colours: Vec<[u8; 3]>,
    indices: Vec<u8>,
    transparent: Option<u8>,
}

impl Image {
    /// Changes nothing on the canvas; it only adds to the time the picture is shown.
    fn blank() -> Self {
        Self {
            left: 0,
            top: 0,
            width: 1,
            height: 1,
            colours: vec![[0; 3]],
            indices: vec![0],
            transparent: Some(0),
        }
    }
}

/// Writes a looping animation, one RGBA8 frame at a time.
pub struct GifEncoder<W: Write> {
    writer: W,
    width: u16,
    height: u16,
    fps_num: u32,
    fps_den: u32,
    /// Frames received so far.
    frames: u64,
    /// For each pixel the source colour it was last stored with, to find what changes next.
    source: Vec<[u8; 3]>,
    /// The colour each pixel has on screen: its palette entry, which can be an approximation.
    shown: Vec<[u8; 3]>,
    /// The latest image and when it appears. It is written once its delay is known.
    pending: Option<(u64, Image)>,
}

impl<W: Write> GifEncoder<W> {
    /// Starts a `width` x `height` animation of `fps_num / fps_den` frames per second.
    pub fn new(
        mut writer: W,
        width: u32,
        height: u32,
        fps_num: u32,
        fps_den: u32,
    ) -> Result<Self, GifError> {
        let (Ok(width @ 1..), Ok(height @ 1..)) = (u16::try_from(width), u16::try_from(height))
        else {
            return Err(GifError::Dimensions { width, height });
        };
        if fps_num == 0 || fps_den == 0 {
            return Err(GifError::FrameRate {
                num: fps_num,
                den: fps_den,
            });
        }
        writer.write_all(b"GIF89a")?;
        writer.write_all(&width.to_le_bytes())?;
        writer.write_all(&height.to_le_bytes())?;
        // No global colour table: every image carries its own.
        writer.write_all(&[0x70, 0, 0])?;
        // Loop forever.
        writer.write_all(b"\x21\xFF\x0BNETSCAPE2.0\x03\x01\x00\x00\x00")?;
        Ok(Self {
            writer,
            width,
            height,
            fps_num,
            fps_den,
            frames: 0,
            source: Vec::new(),
            shown: Vec::new(),
            pending: None,
        })
    }

    /// Adds the next frame: `width * height` RGBA8 pixels in row order.
    pub fn write_frame(&mut self, rgba: &[u8]) -> Result<(), GifError> {
        let expected = usize::from(self.width)
            .saturating_mul(usize::from(self.height))
            .saturating_mul(4);
        if rgba.len() != expected {
            return Err(GifError::FrameLength {
                expected,
                actual: rgba.len(),
            });
        }
        let start = self.start(self.frames);
        self.frames += 1;
        // Too soon after the last image to be seen. A change that lasts is picked up by a
        // later frame, because the comparison is with the last image and not this frame.
        if matches!(&self.pending, Some((since, _)) if start - since < MIN_DELAY) {
            return Ok(());
        }
        let pixels: Vec<[u8; 3]> = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&[red, green, blue, _]| [red, green, blue])
            .collect();
        let Some(image) = self.image(&pixels) else {
            return Ok(());
        };
        if let Some((since, previous)) = self.pending.replace((start, image)) {
            self.show(previous, start - since)?;
        }
        Ok(())
    }

    /// Writes what is still pending and returns the writer.
    pub fn finish(mut self) -> Result<W, GifError> {
        let (since, image) = self.pending.take().ok_or(GifError::NoFrames)?;
        let delay = (self.time(self.frames) - since).max(MIN_DELAY);
        self.show(image, delay)?;
        self.writer.write_all(&[0x3B])?;
        self.writer.flush()?;
        Ok(self.writer)
    }

    /// When frame `frame` starts, in hundredths of a second, rounded to the nearest.
    fn time(&self, frame: u64) -> u64 {
        let num = u128::from(self.fps_num);
        let time = (u128::from(frame) * 100 * u128::from(self.fps_den) + num / 2) / num;
        u64::try_from(time).unwrap_or(u64::MAX)
    }

    /// When an image of frame `frame` would appear, in hundredths of a second. Above 50 frames
    /// per second the frames of one 2/100 s slot share a start, so only one of them is stored.
    fn start(&self, frame: u64) -> u64 {
        let (num, den) = (u64::from(self.fps_num), u64::from(self.fps_den));
        if num <= 50 * den {
            return self.time(frame);
        }
        let slot = u128::from(frame) * 50 * u128::from(den) / u128::from(num);
        u64::try_from(slot).map_or(u64::MAX, |slot| slot.saturating_mul(MIN_DELAY))
    }

    /// The image that brings the screen to `pixels`, recorded as drawn, or `None` if there is
    /// nothing to draw.
    fn image(&mut self, pixels: &[[u8; 3]]) -> Option<Image> {
        let width = usize::from(self.width);
        // The first image has no screen to build on, so all of it is drawn.
        let first = self.source.is_empty();
        let changed = |at: usize| first || differs(self.source[at], pixels[at]);
        // Unchanged, but the screen is off: an earlier image approximated this colour.
        let stale = |at: usize| !changed(at) && differs(self.shown[at], pixels[at]);
        // Stale pixels are drawn again when the palette of this image has their colour. If
        // theirs fit beside those of the changed pixels, the palette is made to have them.
        let exact = !first
            && palette::fits(
                (0..pixels.len())
                    .filter(|&at| changed(at) || stale(at))
                    .map(|at| pixels[at]),
            );
        let mut palette = Palette::of(
            (0..pixels.len())
                .filter(|&at| changed(at) || exact && stale(at))
                .map(|at| pixels[at]),
        );
        let drawn: Vec<bool> = (0..pixels.len())
            .map(|at| changed(at) || stale(at) && palette.holds(pixels[at]))
            .collect();
        if !drawn.contains(&true) {
            return None;
        }

        let (mut left, mut top, mut right, mut bottom) = (usize::MAX, usize::MAX, 0, 0);
        for at in (0..pixels.len()).filter(|&at| drawn[at]) {
            let (x, y) = (at % width, at / width);
            (left, top) = (left.min(x), top.min(y));
            (right, bottom) = (right.max(x + 1), bottom.max(y + 1));
        }

        if first {
            self.source = vec![[0; 3]; pixels.len()];
            self.shown = vec![[0; 3]; pixels.len()];
        }
        // The palette leaves one of the 256 entries free for this.
        let transparent = (!first).then(|| palette.colours().len() as u8);
        let mut indices = Vec::with_capacity((right - left) * (bottom - top));
        for y in top..bottom {
            for x in left..right {
                let at = y * width + x;
                indices.push(match transparent {
                    Some(index) if !drawn[at] => index,
                    _ => {
                        let index = palette.index(pixels[at], x, y);
                        self.source[at] = pixels[at];
                        self.shown[at] = palette.colours()[usize::from(index)];
                        index
                    }
                });
            }
        }
        let mut colours = palette.colours().to_vec();
        if transparent.is_some() {
            colours.push([0; 3]);
        }
        // All four are below the canvas size, which fits in 16 bits.
        Some(Image {
            left: left as u16,
            top: top as u16,
            width: (right - left) as u16,
            height: (bottom - top) as u16,
            colours,
            indices,
            transparent,
        })
    }

    /// Writes `image` to be shown for `delay` hundredths of a second.
    fn show(&mut self, mut image: Image, mut delay: u64) -> Result<(), GifError> {
        loop {
            let step = if delay <= MAX_DELAY {
                delay
            } else {
                // Leave the next image a delay that browsers honour.
                (delay - MIN_DELAY).min(MAX_DELAY)
            };
            self.write_image(&image, step as u16)?;
            delay -= step;
            if delay == 0 {
                return Ok(());
            }
            image = Image::blank();
        }
    }

    fn write_image(&mut self, image: &Image, delay: u16) -> Result<(), GifError> {
        // A colour table holds a power of two of colours, at least two.
        let table_bits = image
            .colours
            .len()
            .next_power_of_two()
            .trailing_zeros()
            .max(1) as u8;
        // Graphic control: keep the image on the canvas when the next one is drawn.
        let flags = (1 << 2) | u8::from(image.transparent.is_some());
        self.writer.write_all(&[0x21, 0xF9, 4, flags])?;
        self.writer.write_all(&delay.to_le_bytes())?;
        self.writer
            .write_all(&[image.transparent.unwrap_or(0), 0])?;
        // Image descriptor, followed by its local colour table.
        self.writer.write_all(&[0x2C])?;
        for value in [image.left, image.top, image.width, image.height] {
            self.writer.write_all(&value.to_le_bytes())?;
        }
        self.writer.write_all(&[0x80 | (table_bits - 1)])?;
        for entry in 0..1usize << table_bits {
            self.writer
                .write_all(image.colours.get(entry).unwrap_or(&[0; 3]))?;
        }
        let min_code_size = table_bits.max(2);
        self.writer.write_all(&[min_code_size])?;
        for block in lzw::compress(&image.indices, min_code_size).chunks(255) {
            self.writer.write_all(&[block.len() as u8])?;
            self.writer.write_all(block)?;
        }
        self.writer.write_all(&[0])?;
        Ok(())
    }
}
