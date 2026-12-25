//! Animated GIF (GIF89a) encoder for RGBA8 frames.
//!
//! Frames are pushed one at a time at a fixed rate. Each stored image covers only the
//! rectangle that changed, with a palette of its own, and unchanged pixels inside it are
//! transparent. Alpha is ignored: the animation is opaque.
//!
//! A pixel within one level of what is on screen, in every channel, counts as unchanged.
//!
//! GIF delays are whole hundredths of a second, and browsers play a delay below two
//! hundredths as ten. Above 50 frames per second, frames are therefore left out so that the
//! animation keeps its duration.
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
/// A pixel that differs from what is on screen by at most this much in every channel keeps the
/// colour shown. A slowly moving gradient would otherwise be stored again in every image.
const TOLERANCE: u8 = 1;

/// Whether `new` has to be stored over `shown`.
fn differs(shown: [u8; 3], new: [u8; 3]) -> bool {
    (0..3).any(|channel| shown[channel].abs_diff(new[channel]) > TOLERANCE)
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
    canvas: Vec<[u8; 3]>,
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
            canvas: Vec::new(),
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
        let start = self.time(self.frames);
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
        self.draw(pixels);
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

    /// Records what the image made from `pixels` puts on the canvas. Pixels left unstored keep
    /// their old colour here too, so small changes add up until they are stored.
    fn draw(&mut self, pixels: Vec<[u8; 3]>) {
        if self.canvas.is_empty() {
            self.canvas = pixels;
            return;
        }
        for (shown, new) in self.canvas.iter_mut().zip(pixels) {
            if differs(*shown, new) {
                *shown = new;
            }
        }
    }

    /// The image that brings the canvas to `pixels`, or `None` if nothing has to change.
    fn image(&self, pixels: &[[u8; 3]]) -> Option<Image> {
        let width = usize::from(self.width);
        // The first image has no canvas to build on, so all of it is drawn.
        let first = self.canvas.is_empty();
        let changed = |at: usize| first || differs(self.canvas[at], pixels[at]);

        let (mut left, mut top, mut right, mut bottom) = (usize::MAX, usize::MAX, 0, 0);
        for at in (0..pixels.len()).filter(|&at| changed(at)) {
            let (x, y) = (at % width, at / width);
            (left, top) = (left.min(x), top.min(y));
            (right, bottom) = (right.max(x + 1), bottom.max(y + 1));
        }
        if right == 0 {
            return None;
        }

        let positions =
            || (top..bottom).flat_map(move |y| (left..right).map(move |x| (x, y, y * width + x)));
        let mut palette = Palette::of(
            positions()
                .filter(|&(_, _, at)| changed(at))
                .map(|(_, _, at)| pixels[at]),
        );
        // The palette leaves one of the 256 entries free for this.
        let transparent = (!first).then(|| palette.colours().len() as u8);
        let indices = positions()
            .map(|(x, y, at)| match transparent {
                Some(index) if !changed(at) => index,
                _ => palette.index(pixels[at], x, y),
            })
            .collect();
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
