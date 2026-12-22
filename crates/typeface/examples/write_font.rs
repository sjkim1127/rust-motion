//! Write the built-in fonts to files, to look at them in a font viewer.
//!
//! `cargo run -p rust-motion-typeface --example write_font -- <directory> [weight] [width]`

use rust_motion_typeface::{fallback_font, text_font, Style};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args().skip(1);
    let directory = arguments.next().unwrap_or_else(|| ".".into());
    let weight = arguments.next().map_or(Ok(400), |value| value.parse())?;
    let width = arguments.next().map_or(Ok(100), |value| value.parse())?;
    let style = Style::new(weight, width)?;
    let directory = std::path::Path::new(&directory);
    std::fs::write(directory.join("RustMotionSans.ttf"), text_font(style))?;
    std::fs::write(directory.join("RustMotionHangul.ttf"), fallback_font(style))?;
    Ok(())
}
