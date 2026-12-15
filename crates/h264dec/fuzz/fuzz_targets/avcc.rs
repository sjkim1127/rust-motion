#![no_main]

use libfuzzer_sys::fuzz_target;
use rust_motion_h264dec::Decoder;

// The MP4 path: an avcC decoder configuration record followed by length-prefixed samples.
// Input layout: a big-endian u16 avcC length, the avcC bytes, then the sample bytes (decoded
// as one access unit). Errors are expected; only panics, overflows, OOM and timeouts are bugs.
fuzz_target!(|data: &[u8]| {
    let Some((len, rest)) = data.split_first_chunk::<2>() else {
        return;
    };
    let len = usize::from(u16::from_be_bytes(*len)).min(rest.len());
    let (avcc, sample) = rest.split_at(len);
    let Ok(mut dec) = Decoder::from_avcc(avcc) else {
        return;
    };
    let _ = dec.nal_length_size();
    let _ = dec.decode(sample, 0);
    let _ = dec.flush();
    let _ = dec.take_error();
});
