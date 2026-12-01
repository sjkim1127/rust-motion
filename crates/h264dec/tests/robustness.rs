//! Corrupt, truncated and random input must produce errors (or garbage pictures), never a panic
//! or an endless loop; unsupported streams must be reported as `Error::Unsupported`.

use rust_motion_bitstream::{escape_rbsp, BitWriter};
use rust_motion_h264dec::{Decoder, Error};
use std::path::PathBuf;

fn fixture(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

/// `H264DEC_FUZZ_ITERS` raises the number of mutations per fixture (default 30).
fn iterations() -> usize {
    std::env::var("H264DEC_FUZZ_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30)
}

fn run(data: &[u8]) {
    let mut dec = Decoder::new();
    let _ = dec.decode(data, 0);
    let _ = dec.flush();
    let _ = dec.take_error();
}

#[test]
fn truncated_streams_do_not_panic() {
    for name in [
        "baseline_cavlc_96x64.h264",
        "main_cabac_ip_96x64.h264",
        "high_b_temporal_176x144.h264",
    ] {
        let data = fixture(name);
        for k in 0..24 {
            run(&data[..data.len() * k / 24]);
        }
    }
}

#[test]
fn corrupted_streams_do_not_panic() {
    let mut rng = Lcg(0x1234_5678);
    for name in [
        "baseline_cavlc_96x64.h264",
        "main_cabac_ip_96x64.h264",
        "high_b_spatial_176x144.h264",
        "high_tiny_18x18.h264",
        "baseline_slices_constrained_176x144.h264",
    ] {
        let data = fixture(name);
        for _ in 0..iterations() {
            let mut d = data.clone();
            for _ in 0..1 + rng.next() % 8 {
                let i = (rng.next() as usize) % d.len();
                d[i] ^= 1 << (rng.next() % 8);
            }
            run(&d);
        }
    }
}

#[test]
fn random_bytes_do_not_panic() {
    let mut rng = Lcg(99);
    for _ in 0..40 {
        let n = 1 + (rng.next() as usize) % 600;
        let mut d: Vec<u8> = vec![0, 0, 0, 1];
        d.extend((0..n).map(|_| rng.next() as u8));
        run(&d);
        // with plausible NAL headers
        let mut d2 = Vec::new();
        for t in [7u8, 8, 5, 1] {
            d2.extend_from_slice(&[0, 0, 1, 0x60 | t]);
            d2.extend((0..40).map(|_| rng.next() as u8));
        }
        run(&d2);
    }
}

#[test]
fn garbage_after_valid_parameter_sets_does_not_panic() {
    let data = fixture("main_cabac_ip_96x64.h264");
    let mut rng = Lcg(5);
    // keep the first 60 bytes (SPS, PPS, start of the first slice) and randomise the remainder
    for _ in 0..30 {
        let mut d = data.clone();
        for b in d.iter_mut().skip(60) {
            if rng.next().is_multiple_of(4) {
                *b = rng.next() as u8;
            }
        }
        run(&d);
    }
}

fn stream_with_slice(sps_extra: impl FnOnce(&mut BitWriter), profile: u8) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.write_bits(profile as u32, 8);
    w.write_bits(0, 8);
    w.write_bits(30, 8);
    w.write_ue(0);
    sps_extra(&mut w);
    w.write_ue(0); // log2_max_frame_num - 4
    w.write_ue(0); // poc type 0
    w.write_ue(0); // log2_max_poc_lsb - 4
    w.write_ue(1); // max_num_ref_frames
    w.write_bit(false);
    w.write_ue(0);
    w.write_ue(0);
    w.write_bit(true); // frame_mbs_only
    w.write_bit(true); // direct_8x8_inference
    w.write_bit(false); // cropping
    w.write_bit(false); // vui
    w.rbsp_trailing();
    let mut out = vec![0, 0, 0, 1, 0x67];
    out.extend(escape_rbsp(&w.finish()));
    out
}

#[test]
fn unsupported_features_are_reported_explicitly() {
    // High 4:4:4 Predictive SPS: chroma_format_idc 3
    let s = stream_with_slice(
        |w| {
            w.write_ue(3);
            w.write_bit(false);
            w.write_ue(0);
            w.write_ue(0);
            w.write_bit(false);
            w.write_bit(false);
        },
        244,
    );
    let mut dec = Decoder::new();
    assert!(matches!(dec.decode(&s, 0), Err(Error::Unsupported(_))));
    // High 10: bit depth 10
    let s = stream_with_slice(
        |w| {
            w.write_ue(1);
            w.write_ue(2);
            w.write_ue(2);
            w.write_bit(false);
            w.write_bit(false);
        },
        110,
    );
    let mut dec = Decoder::new();
    assert!(matches!(dec.decode(&s, 0), Err(Error::Unsupported(m)) if m.contains("8-bit")));
    for (name, what) in [
        ("unsupported_mbaff.h264", "MBAFF"),
        ("unsupported_yuv444.h264", "chroma_format_idc"),
        ("unsupported_10bit.h264", "bit depth"),
        ("unsupported_lossless.h264", "lossless"),
    ] {
        let mut dec = Decoder::new();
        match dec.decode(&fixture(name), 0) {
            Err(Error::Unsupported(m)) => assert!(m.contains(what), "{name}: {m}"),
            other => panic!(
                "{name}: expected Unsupported, got {:?}",
                other.map(|v| v.len())
            ),
        }
    }
}

/// A hand-built CAVLC IDR picture consisting of one I_PCM macroblock must reproduce its samples.
#[test]
fn i_pcm_macroblock_is_reproduced_exactly() {
    let mut out = stream_with_slice(|_| {}, 66);
    let mut w = BitWriter::new();
    w.write_ue(0); // pps id
    w.write_ue(0); // sps id
    w.write_bit(false); // CAVLC
    w.write_bit(false);
    w.write_ue(0);
    w.write_ue(0);
    w.write_ue(0);
    w.write_bit(false);
    w.write_bits(0, 2);
    w.write_se(0);
    w.write_se(0);
    w.write_se(0);
    w.write_bit(false);
    w.write_bit(false);
    w.write_bit(false);
    w.rbsp_trailing();
    out.extend_from_slice(&[0, 0, 0, 1, 0x68]);
    out.extend(escape_rbsp(&w.finish()));
    let mut w = BitWriter::new();
    w.write_ue(0); // first_mb
    w.write_ue(7); // I slice
    w.write_ue(0); // pps
    w.write_bits(0, 4); // frame_num
    w.write_ue(0); // idr_pic_id
    w.write_bits(0, 4); // poc lsb
    w.write_bit(false); // no_output_of_prior_pics
    w.write_bit(false); // long_term_reference_flag
    w.write_se(0); // slice_qp_delta
    w.write_ue(25); // I_PCM
    w.align_zero();
    let samples: Vec<u8> = (0..384u32).map(|i| (i * 7 + 3) as u8).collect();
    w.write_bytes(&samples);
    w.rbsp_trailing();
    out.extend_from_slice(&[0, 0, 0, 1, 0x65]);
    out.extend(escape_rbsp(&w.finish()));
    if let Ok(p) = std::env::var("H264DEC_DUMP_PCM") {
        std::fs::write(p, &out).expect("dump");
    }
    let mut dec = Decoder::new();
    let mut pics = dec.decode(&out, 0).expect("decode");
    pics.extend(dec.flush());
    assert_eq!(pics.len(), 1);
    assert_eq!(pics[0].to_yuv420(), samples);
}
