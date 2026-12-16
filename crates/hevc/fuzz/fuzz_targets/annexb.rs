#![no_main]

use libfuzzer_sys::fuzz_target;
use rust_motion_hevc::Decoder;

// An Annex B HEVC byte stream decoded as one access unit on the calling thread, then flushed.
// Errors are expected on arbitrary bytes; only panics, overflows, OOM and timeouts are bugs.
fuzz_target!(|data: &[u8]| {
    let mut dec = Decoder::with_threads(1);
    let _ = dec.decode(data, 0);
    let _ = dec.flush();
    let _ = dec.take_error();
});
