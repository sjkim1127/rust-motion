#![allow(dead_code)]
//! Shared deterministic test helpers for the RMLC integration tests.

pub fn pattern_frame(width: u32, height: u32, frame: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            let r = (x * 17 + y * 5 + frame * 9) as u8;
            let g = (y * 23 + frame * 3 + if (x + y) % 7 == 0 { 80 } else { 0 }) as u8;
            let b = ((x ^ y) * 11 + frame * 19) as u8;
            let a = (255 - ((x * 3 + y * 7 + frame * 5) % 64)) as u8;
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    rgba
}

pub fn golden_frames() -> Vec<Vec<u8>> {
    (0..3).map(|frame| pattern_frame(8, 6, frame)).collect()
}

pub fn golden_odd_frames() -> Vec<Vec<u8>> {
    (0..4).map(|frame| pattern_frame(33, 17, frame)).collect()
}
