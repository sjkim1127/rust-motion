#![no_main]

use libfuzzer_sys::fuzz_target;
use rust_motion_h264dec::Decoder;

// An Annex B H.264 byte stream (start-code delimited NAL units) decoded as one access unit,
// then flushed. Errors are expected on arbitrary bytes; only panics, overflows, OOM and timeouts
// are bugs.
fuzz_target!(|data: &[u8]| {
    let mut dec = Decoder::new();
    let _ = dec.decode(data, 0);
    let _ = dec.flush();
    let _ = dec.take_error();
});
