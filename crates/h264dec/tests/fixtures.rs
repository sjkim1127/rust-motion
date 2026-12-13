//! Bit-exactness against reference YUV checksums of x264-encoded fixtures.
//!
//! The reference checksums in `tests/fixtures/expected.txt` are CRC-32s of the raw yuv420p output of
//! the ffmpeg command line tool (see `tests/fixtures/gen.sh`); the tests themselves never run ffmpeg.

use rust_motion_bitstream::{annexb_nals, crc32};
use rust_motion_h264dec::Decoder;
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

struct Expected {
    name: String,
    width: u32,
    height: u32,
    frames: usize,
    crc: u32,
}

fn expected() -> Vec<Expected> {
    let text = std::fs::read_to_string(dir().join("expected.txt")).expect("expected.txt");
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let (w, h) = f[1].split_once('x').expect("WxH");
            Expected {
                name: f[0].to_string(),
                width: w.parse().expect("w"),
                height: h.parse().expect("h"),
                frames: f[2].parse().expect("frames"),
                crc: u32::from_str_radix(f[3], 16).expect("crc"),
            }
        })
        .collect()
}

fn decode_all(dec: &mut Decoder, chunks: &[Vec<u8>], e: &Expected) -> Vec<u8> {
    let mut out = Vec::new();
    let mut n = 0;
    let mut push = |pics: Vec<rust_motion_h264dec::Picture>, out: &mut Vec<u8>| {
        for p in pics {
            assert_eq!((p.width, p.height), (e.width, e.height), "{}", e.name);
            out.extend_from_slice(&p.to_yuv420());
            n += 1;
        }
    };
    for (i, c) in chunks.iter().enumerate() {
        let pics = dec
            .decode(c, i as i64)
            .unwrap_or_else(|err| panic!("{}: {err}", e.name));
        push(pics, &mut out);
    }
    push(dec.flush(), &mut out);
    assert_eq!(n, e.frames, "{}: frame count", e.name);
    out
}

#[test]
fn annexb_whole_stream_matches_reference() {
    let list = expected();
    assert!(list.len() >= 10);
    for e in list {
        let data = std::fs::read(dir().join(format!("{}.h264", e.name))).expect("fixture");
        let mut dec = Decoder::new();
        let out = decode_all(&mut dec, &[data], &e);
        assert_eq!(
            crc32(&out),
            e.crc,
            "{}: decoded YUV differs from the reference",
            e.name
        );
    }
}

/// Split an Annex-B stream into avcC + length-prefixed access units (what an MP4 holds).
fn to_avcc(data: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let (mut sps, mut pps) = (Vec::new(), Vec::new());
    let mut aus: Vec<Vec<u8>> = Vec::new();
    let mut cur: Vec<u8> = Vec::new();
    let mut cur_has_slice = false;
    for nal in annexb_nals(data) {
        match nal[0] & 31 {
            7 => sps.push(nal.to_vec()),
            8 => pps.push(nal.to_vec()),
            t => {
                let first_slice = (t == 1 || t == 5) && nal[1] & 0x80 != 0;
                if (first_slice && cur_has_slice) || (t == 6 && cur_has_slice) {
                    aus.push(std::mem::take(&mut cur));
                    cur_has_slice = false;
                }
                cur_has_slice |= t == 1 || t == 5;
                cur.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                cur.extend_from_slice(nal);
            }
        }
    }
    if !cur.is_empty() {
        aus.push(cur);
    }
    let mut avcc = vec![1, 100, 0, 40, 0xff, 0xe0 | sps.len() as u8];
    for s in &sps {
        avcc.extend_from_slice(&(s.len() as u16).to_be_bytes());
        avcc.extend_from_slice(s);
    }
    avcc.push(pps.len() as u8);
    for p in &pps {
        avcc.extend_from_slice(&(p.len() as u16).to_be_bytes());
        avcc.extend_from_slice(p);
    }
    (avcc, aus)
}

#[test]
fn avcc_length_prefixed_access_units_match_reference() {
    for e in expected() {
        let data = std::fs::read(dir().join(format!("{}.h264", e.name))).expect("fixture");
        let (avcc, aus) = to_avcc(&data);
        let mut dec = Decoder::from_avcc(&avcc).expect("avcC");
        assert_eq!(dec.nal_length_size(), Some(4));
        let out = decode_all(&mut dec, &aus, &e);
        assert_eq!(
            crc32(&out),
            e.crc,
            "{}: avcC path differs from the reference",
            e.name
        );
    }
}

#[test]
fn pts_travels_with_pictures_through_reordering() {
    let e = expected()
        .into_iter()
        .find(|e| e.name == "high_b_spatial_176x144")
        .expect("entry");
    let data = std::fs::read(dir().join(format!("{}.h264", e.name))).expect("fixture");
    let (avcc, aus) = to_avcc(&data);
    let mut dec = Decoder::from_avcc(&avcc).expect("avcC");
    let mut pts = Vec::new();
    for (i, au) in aus.iter().enumerate() {
        pts.extend(
            dec.decode(au, i as i64 * 10)
                .expect("decode")
                .iter()
                .map(|p| p.pts),
        );
    }
    pts.extend(dec.flush().iter().map(|p| p.pts));
    let mut sorted = pts.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(
        sorted.len(),
        aus.len(),
        "every access unit yields exactly one picture"
    );
    assert_ne!(
        pts, sorted,
        "B-frame reordering changes the output order of decode-order timestamps"
    );
}
