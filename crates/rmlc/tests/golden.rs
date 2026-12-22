//! Golden byte-stream test: the committed container fixture must decode to the expected
//! pixels and be re-encoded byte for byte identically.

mod common;

use common::{golden_frames, golden_odd_frames};
use rust_motion_rmlc::{Header, LosslessReader, LosslessWriter};
use std::io::Cursor;
use std::path::PathBuf;

const FIXTURE: &str = "golden_8x6.rmlc";
const ODD_FIXTURE: &str = "golden_33x17.rmlc";

fn build_container(
    frames: &[Vec<u8>],
    width: u32,
    height: u32,
    fps_num: u32,
    fps_den: u32,
) -> Vec<u8> {
    let header = Header::new(width, height, fps_num, fps_den, frames.len() as u32).unwrap();
    let mut writer = LosslessWriter::new(Vec::new(), header).unwrap();
    for frame in frames {
        writer.write_frame(frame).unwrap();
    }
    writer.finish().unwrap()
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn check_golden(
    name: &str,
    frames: &[Vec<u8>],
    width: u32,
    height: u32,
    fps_num: u32,
    fps_den: u32,
) {
    let encoded = build_container(frames, width, height, fps_num, fps_den);
    let path = fixture_path(name);
    if std::env::var_os("RUST_MOTION_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &encoded).unwrap();
    }
    let expected = std::fs::read(&path).unwrap_or_else(|_| {
        panic!(
            "missing golden fixture {name}; regenerate with \
             RUST_MOTION_BLESS=1 cargo test -p rust-motion-rmlc --test golden"
        )
    });
    assert_eq!(encoded, expected);

    let mut reader = LosslessReader::new(Cursor::new(expected)).unwrap();
    assert_eq!(reader.header().width, width);
    assert_eq!(reader.header().height, height);
    assert_eq!(reader.header().frame_count, frames.len() as u32);
    assert_eq!(
        (reader.header().fps_num, reader.header().fps_den),
        (fps_num, fps_den)
    );
    for expected_frame in frames {
        let decoded = reader.read_frame().unwrap().unwrap();
        assert_eq!(&decoded.rgba, expected_frame);
    }
    assert!(reader.read_frame().unwrap().is_none());
}

#[test]
fn golden_fixtures_roundtrip_and_match_bytes() {
    check_golden(FIXTURE, &golden_frames(), 8, 6, 30, 1);
    check_golden(ODD_FIXTURE, &golden_odd_frames(), 33, 17, 24000, 1001);
}
