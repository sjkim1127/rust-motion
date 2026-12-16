#![no_main]

use libfuzzer_sys::fuzz_target;
use rust_motion_dng::Dng;

// A DNG/TIFF raw file: the container parse, metadata, raw sample unpacking (uncompressed,
// packed, lossless JPEG, tiles/strips) and the full develop pipeline. Errors are expected on
// arbitrary bytes; only panics, overflows, OOM and timeouts are bugs.
fuzz_target!(|data: &[u8]| {
    let _ = rust_motion_dng::sniff(data);
    let Ok(dng) = Dng::parse(data) else {
        return;
    };
    let _ = dng.info();
    let _ = dng.params();
    let _ = dng.calibration().map(|c| c.solve());
    if dng.raw().is_ok() {
        let _ = dng.develop();
    }
});
