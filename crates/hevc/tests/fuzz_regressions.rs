//! Inputs found by the fuzz targets in `fuzz/` that used to crash the decoder. Each must now be
//! rejected or decoded without panicking. Add new crashing inputs to the matching directory.

use std::fs;
use std::path::Path;

use rust_motion_hevc::params::{Pps, Sps, Vps};

fn inputs(dir: &str) -> Vec<(String, Vec<u8>)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fuzz_regressions")
        .join(dir);
    let mut inputs: Vec<_> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, fs::read(&path).unwrap())
        })
        .collect();
    inputs.sort();
    assert!(!inputs.is_empty(), "no inputs in {}", dir.display());
    inputs
}

/// Parameter sets whose `*_minus1` / `log2_diff_*` fields were added to without an overflow
/// check (`fuzz/fuzz_targets/params.rs`: the first byte picks the parser).
#[test]
fn parameter_sets_with_out_of_range_fields_are_rejected_without_panicking() {
    for (name, data) in inputs("params") {
        let (&which, rbsp) = data.split_first().unwrap();
        let result = std::panic::catch_unwind(|| match which % 3 {
            0 => Vps::parse(rbsp).map(drop),
            1 => Sps::parse(rbsp).map(drop),
            _ => Pps::parse(rbsp).map(drop),
        });
        assert!(result.is_ok(), "{name} panicked");
    }
}
