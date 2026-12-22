//! Write the built-in fonts to files, to look at them in a font viewer.
//!
//! `cargo run -p rust-motion-typeface --example write_font -- <directory>`

fn main() -> std::io::Result<()> {
    let directory = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let directory = std::path::Path::new(&directory);
    std::fs::write(
        directory.join("RustMotionSans.ttf"),
        rust_motion_typeface::text_font(),
    )?;
    std::fs::write(
        directory.join("RustMotionHangul.ttf"),
        rust_motion_typeface::fallback_font(),
    )
}
