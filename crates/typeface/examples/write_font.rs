//! Write the built-in font to a file, to look at it in a font viewer.
//!
//! `cargo run -p rust-motion-typeface --example write_font -- fallback.ttf`

fn main() -> std::io::Result<()> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "fallback.ttf".into());
    std::fs::write(path, rust_motion_typeface::fallback_font())
}
