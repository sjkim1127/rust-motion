#![no_main]

use libfuzzer_sys::fuzz_target;

/// Sample budget passed to the decoder (its own allocation limit), small enough that libFuzzer's
/// RSS limit is not what stops a huge declared frame.
const MAX_SAMPLES: usize = 1 << 22;

// The lossless JPEG (ITU-T T.81 process 14) decoder used for compressed DNG tiles, on its own.
fuzz_target!(|data: &[u8]| {
    let _ = rust_motion_dng::ljpeg::decode(data, MAX_SAMPLES);
});
