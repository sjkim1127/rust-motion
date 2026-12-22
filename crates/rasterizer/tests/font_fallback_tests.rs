//! CPU rendering tests for ordered font fallback chains (Latin body + CJK/symbol fallback)
//! and WOFF/WOFF2 webfont loading.

use image::RgbaImage;
use rust_motion_rasterizer::backend::{FrameConfig, RasterizerBackend};
use rust_motion_rasterizer::{Color, Scene, SceneNode, TinySkiaBackend};

const WIDTH: u32 = 360;
const HEIGHT: u32 = 96;

fn korean_fixture() -> String {
    format!(
        "{}/assets/fonts/test/NotoSansKR-test.ttf",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn latin_fixture() -> String {
    format!(
        "{}/assets/fonts/NotoSans-Regular.ttf",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn woff_fixture() -> String {
    format!(
        "{}/assets/fonts/test/NotoSans-woff-test.woff",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn woff2_fixture() -> String {
    format!(
        "{}/assets/fonts/test/NotoSans-woff2-test.woff2",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn text_scene(content: &str, font_sources: Vec<String>) -> Scene {
    Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: WIDTH as f32,
                h: HEIGHT as f32,
                fill: Color::rgb(10, 14, 24),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Text {
                x: 12.0,
                y: 58.0,
                content: content.to_string(),
                font_size: 34.0,
                color: Color::WHITE,
                font_weight: 400,
                font_sources,
            },
        ],
    }
}

fn config() -> FrameConfig {
    FrameConfig::new(WIDTH, HEIGHT, 0, 30.0)
}

fn ink_pixels(image: &RgbaImage) -> usize {
    image
        .pixels()
        .filter(|pixel| pixel.0[0] > 100 && pixel.0[1] > 100 && pixel.0[2] > 100)
        .count()
}

fn mean_abs_diff(a: &RgbaImage, b: &RgbaImage) -> f64 {
    let total: u64 = a
        .as_raw()
        .iter()
        .zip(b.as_raw())
        .map(|(x, y)| u64::from(x.abs_diff(*y)))
        .sum();
    total as f64 / a.as_raw().len().max(1) as f64
}

#[test]
fn cpu_renders_latin_cjk_and_symbol_chain_per_glyph() {
    let backend = TinySkiaBackend::new();
    let mixed = "Hi 한글테스트→★";
    let chained = backend
        .render_frame(
            &text_scene(mixed, vec![latin_fixture(), korean_fixture()]),
            &config(),
        )
        .unwrap();
    let bundled_only = backend
        .render_frame(&text_scene(mixed, Vec::new()), &config())
        .unwrap();
    let hangul_only = backend
        .render_frame(&text_scene("한글테스트→★", Vec::new()), &config())
        .unwrap();

    assert!(ink_pixels(&chained) > 100, "chained text should draw ink");
    assert!(
        mean_abs_diff(&chained, &bundled_only) > 0.5,
        "the fallback font should change the CJK/symbol glyphs compared with the bundled Latin-only font"
    );
    assert!(
        mean_abs_diff(&chained, &hangul_only) > 0.5,
        "the Latin body should still render with the first font"
    );
}

/// Hangul needs no font file: each syllable gets its own glyph, not the same empty box.
#[test]
fn cpu_renders_hangul_with_the_default_fonts() {
    let backend = TinySkiaBackend::new();
    let render = |text: &str| {
        backend
            .render_frame(&text_scene(text, Vec::new()), &config())
            .unwrap()
    };
    let text = render("가나다");
    assert!(ink_pixels(&text) > 100, "Hangul should draw ink");
    assert!(
        mean_abs_diff(&text, &render("몸꽃힣")) > 0.1,
        "different syllables should look different"
    );
}

#[test]
fn cpu_renders_woff_and_woff2_webfonts() {
    let backend = TinySkiaBackend::new();
    let from_woff = backend
        .render_frame(
            &text_scene("Hello WOFF2 Test", vec![woff_fixture()]),
            &config(),
        )
        .unwrap();
    let from_woff2 = backend
        .render_frame(
            &text_scene("Hello WOFF2 Test", vec![woff2_fixture()]),
            &config(),
        )
        .unwrap();
    assert!(ink_pixels(&from_woff) > 100);
    assert_eq!(from_woff, from_woff2);
}
