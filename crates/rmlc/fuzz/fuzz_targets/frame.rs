#![no_main]

use libfuzzer_sys::fuzz_target;
use rust_motion_rmlc::{FrameDecoder, FrameType, Header};

fuzz_target!(|data: &[u8]| {
    if data.len() < 2 {
        return;
    }
    let frame_type = match data[0] & 3 {
        0 | 1 => FrameType::Intra,
        _ => FrameType::Delta,
    };
    // Fixed 16x16 dimensions keep allocations small; the payload parser and prediction loops
    // are exercised by arbitrary payload bytes.
    let mut decoder = FrameDecoder::new(16, 16).unwrap();
    let _ = decoder.decode(frame_type, &data[1..]);
    // Seed a valid previous-frame state with a tiny all-zero delta chain check.
    let _ = decoder.decode(FrameType::Intra, &data[1..]);
    let _ = decoder.decode(FrameType::Delta, &data[1..]);
    // Header parsing is allocation-free and safe on any 32-byte input.
    if data.len() >= 32 {
        let _ = Header::parse(&data[..32]);
    }
});
