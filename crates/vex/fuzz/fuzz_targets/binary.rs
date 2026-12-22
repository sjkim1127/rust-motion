#![no_main]

use libfuzzer_sys::fuzz_target;

// Arbitrary bytes exercise the VEX v1 container header, section table, checksum, record decoder,
// LIR validation, canonical re-encoding and frame evaluation. Errors are expected; only panics,
// integer overflows, unbounded allocations and timeouts are bugs.
fuzz_target!(|data: &[u8]| {
    if let Ok(lir) = rust_motion_vex::binary::decode(data) {
        let _ = lir.stats();
        let _ = rust_motion_vex::binary::encode(&lir);
        let _ = rust_motion_vex::eval::evaluate_frame(&lir, 0);
    }
    let _ = rust_motion_vex::binary::inspect(data);
});
