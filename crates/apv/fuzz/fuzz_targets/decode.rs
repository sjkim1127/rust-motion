#![no_main]

use libfuzzer_sys::fuzz_target;
use rust_motion_apv::{
    decode_frame_into, probe, split_raw_bitstream, ChromaFormat, DecodeOptions, Frame,
};

/// Access units decoded per input (a raw bitstream may hold many).
const MAX_AUS: usize = 4;

// APV: the raw bitstream splitter, the frame header probe and the full frame decode (tiles on
// the calling thread), once at the coded bit depth and once reduced to 8 bits. Errors are
// expected on arbitrary bytes; only panics, overflows, OOM and timeouts are bugs.
fuzz_target!(|data: &[u8]| {
    // A buffer the splitter rejects is still handed to the decoder as one access unit.
    let aus = split_raw_bitstream(data).unwrap_or_else(|_| vec![data]);
    let mut out = Frame::new(2, 2, ChromaFormat::Yuv422, 10, false);
    for au in aus.into_iter().take(MAX_AUS) {
        let _ = probe(au);
        let coded = DecodeOptions {
            bit_depth: None,
            threads: false,
        };
        if decode_frame_into(au, &coded, &mut out).is_ok() {
            let eight = DecodeOptions {
                bit_depth: Some(8),
                threads: false,
            };
            let _ = decode_frame_into(au, &eight, &mut out);
        }
    }
});
