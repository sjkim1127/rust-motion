#![no_main]

use libfuzzer_sys::fuzz_target;
use rust_motion_hevc::params::{Pps, Sps, Vps};

// The parameter set parsers on their own (RBSP payloads, after emulation prevention removal).
// The first byte picks the parser. Errors are expected; only panics, overflows, OOM and timeouts
// are bugs.
fuzz_target!(|data: &[u8]| {
    let Some((&which, rbsp)) = data.split_first() else {
        return;
    };
    match which % 3 {
        0 => {
            let _ = Vps::parse(rbsp);
        }
        1 => {
            let _ = Sps::parse(rbsp);
        }
        _ => {
            let _ = Pps::parse(rbsp);
        }
    }
});
