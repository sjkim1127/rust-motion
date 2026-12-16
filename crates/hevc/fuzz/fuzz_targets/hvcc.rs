#![no_main]

use libfuzzer_sys::fuzz_target;
use rust_motion_hevc::Decoder;

// The MP4 path: an hvcC decoder configuration record (with its VPS/SPS/PPS arrays) followed by
// length-prefixed samples. Input layout: a big-endian u16 hvcC length, the hvcC bytes, then the
// sample bytes (decoded as one access unit). Errors are expected; only panics, overflows, OOM
// and timeouts are bugs.
fuzz_target!(|data: &[u8]| {
    let Some((len, rest)) = data.split_first_chunk::<2>() else {
        return;
    };
    let len = usize::from(u16::from_be_bytes(*len)).min(rest.len());
    let (hvcc, sample) = rest.split_at(len);
    let mut dec = Decoder::with_threads(1);
    if dec.configure_hvcc(hvcc).is_err() {
        return;
    }
    let _ = dec.nal_length_size();
    let _ = dec.decode(sample, 0);
    let _ = dec.flush();
    let _ = dec.take_error();
});
