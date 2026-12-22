//! Encode with `rust-motion-aacenc`, decode with the independent `symphonia` AAC decoder.

use rust_motion_aacenc::{AacEncoder, AacError, FRAME_SAMPLES, PRIMING_SAMPLES};
use rust_motion_media_core::EncodedPacket;
use symphonia::core::audio::layouts::{CHANNEL_LAYOUT_MONO, CHANNEL_LAYOUT_STEREO};
use symphonia::core::codecs::audio::well_known::CODEC_ID_AAC;
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoderOptions};
use symphonia::core::packet::Packet;
use symphonia::core::units::{Duration, Timestamp};

struct Lcg(u32);
impl Lcg {
    fn next_f32(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        ((self.0 >> 8) as f32 / (1u32 << 24) as f32) * 2.0 - 1.0
    }
}

fn encode_all(enc: &mut AacEncoder, pcm: &[f32], chunk_frames: usize) -> Vec<EncodedPacket> {
    let ch = usize::from(enc.channels());
    let mut packets = Vec::new();
    for chunk in pcm.chunks(chunk_frames * ch) {
        packets.extend(enc.encode_interleaved_f32(chunk).unwrap());
    }
    packets.extend(enc.flush().unwrap());
    packets
}

/// Decode raw access units; returns interleaved samples.
fn decode(enc: &AacEncoder, packets: &[EncodedPacket]) -> Vec<f32> {
    let channels = if enc.channels() == 1 {
        CHANNEL_LAYOUT_MONO
    } else {
        CHANNEL_LAYOUT_STEREO
    };
    let mut params = AudioCodecParameters::new();
    params
        .for_codec(CODEC_ID_AAC)
        .with_sample_rate(enc.sample_rate())
        .with_channels(channels)
        .with_extra_data(enc.audio_specific_config().into_boxed_slice());
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .expect("symphonia AAC decoder");
    let mut out = Vec::new();
    for p in packets {
        let packet = Packet::new(
            0,
            Timestamp::new(p.pts as i64),
            Duration::new(p.duration as u64),
            p.data.clone(),
        );
        let decoded = decoder.decode(&packet).expect("packet decodes");
        assert_eq!(decoded.frames(), FRAME_SAMPLES, "frames per packet");
        let mut samples = Vec::<f32>::new();
        decoded.copy_to_vec_interleaved(&mut samples);
        out.extend_from_slice(&samples);
    }
    out
}

struct Quality {
    snr_db: f64,
    gain: f64,
}

/// SNR of decoded vs input after removing the priming delay; also the best-fit gain.
fn quality(input: &[f32], decoded: &[f32], ch: usize) -> Quality {
    let skip = PRIMING_SAMPLES * ch;
    let n = input.len();
    assert!(
        decoded.len() >= skip + n,
        "decoded {} < {}",
        decoded.len(),
        skip + n
    );
    let (mut sig, mut err, mut xy, mut yy) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for i in 0..n {
        let x = f64::from(input[i]);
        let y = f64::from(decoded[skip + i]);
        sig += x * x;
        err += (x - y) * (x - y);
        xy += x * y;
        yy += y * y;
    }
    let _ = yy;
    Quality {
        snr_db: 10.0 * (sig / err.max(1e-30)).log10(),
        gain: xy / sig.max(1e-30),
    }
}

fn sine(freq: f64, sr: u32, frames: usize, amp: f32, ch: usize) -> Vec<f32> {
    let mut v = Vec::with_capacity(frames * ch);
    for i in 0..frames {
        let t = i as f64 / f64::from(sr);
        for c in 0..ch {
            let f = freq * (1.0 + 0.5 * c as f64);
            v.push(amp * (2.0 * std::f64::consts::PI * f * t).sin() as f32);
        }
    }
    v
}

fn chirp(sr: u32, frames: usize, ch: usize) -> Vec<f32> {
    let mut v = Vec::with_capacity(frames * ch);
    let dur = frames as f64 / f64::from(sr);
    for i in 0..frames {
        let t = i as f64 / f64::from(sr);
        let phase =
            2.0 * std::f64::consts::PI * (100.0 * t + (8000.0 - 100.0) * t * t / (2.0 * dur));
        for _ in 0..ch {
            v.push(0.6 * phase.sin() as f32);
        }
    }
    v
}

fn noise(frames: usize, ch: usize, amp: f32) -> Vec<f32> {
    let mut rng = Lcg(12345);
    (0..frames * ch).map(|_| amp * rng.next_f32()).collect()
}

fn run(sr: u32, ch: u16, bitrate: u32, pcm: &[f32], label: &str) -> Quality {
    let mut enc = AacEncoder::new(sr, ch, bitrate).unwrap();
    let frames = pcm.len() / usize::from(ch);
    let packets = encode_all(&mut enc, pcm, 777);
    let expected = frames.div_ceil(FRAME_SAMPLES) + 1;
    assert_eq!(packets.len(), expected, "{label}: packet count");
    for (i, p) in packets.iter().enumerate() {
        assert_eq!(p.pts, (i * FRAME_SAMPLES) as i64);
        assert_eq!(p.duration, FRAME_SAMPLES as i64);
        assert!(!p.data.is_empty());
    }
    let decoded = decode(&enc, &packets);
    assert_eq!(
        decoded.len(),
        packets.len() * FRAME_SAMPLES * usize::from(ch)
    );
    let q = quality(pcm, &decoded, usize::from(ch));
    let bytes: usize = packets.iter().map(|p| p.data.len()).sum();
    let secs = frames as f64 / f64::from(sr);
    eprintln!(
        "{label}: sr={sr} ch={ch} target={bitrate} actual={:.0} bps snr={:.1} dB gain={:.4}",
        bytes as f64 * 8.0 / secs,
        q.snr_db,
        q.gain
    );
    q
}

#[test]
fn sine_mono_and_stereo_roundtrip() {
    for sr in [44_100u32, 48_000] {
        let q = run(
            sr,
            1,
            128_000,
            &sine(440.0, sr, sr as usize, 0.5, 1),
            "sine mono",
        );
        assert!(q.snr_db > 25.0, "mono sine snr {}", q.snr_db);
        assert!((q.gain - 1.0).abs() < 0.05, "gain {}", q.gain);
        let q = run(
            sr,
            2,
            192_000,
            &sine(440.0, sr, sr as usize, 0.5, 2),
            "sine stereo",
        );
        assert!(q.snr_db > 25.0, "stereo sine snr {}", q.snr_db);
        assert!((q.gain - 1.0).abs() < 0.05, "gain {}", q.gain);
    }
}

#[test]
fn chirp_roundtrip() {
    for (sr, ch, br) in [(44_100u32, 1u16, 128_000u32), (48_000, 2, 192_000)] {
        let q = run(
            sr,
            ch,
            br,
            &chirp(sr, sr as usize * 2, usize::from(ch)),
            "chirp",
        );
        assert!(q.snr_db > 20.0, "chirp snr {}", q.snr_db);
        assert!((q.gain - 1.0).abs() < 0.05, "gain {}", q.gain);
    }
}

#[test]
fn noise_roundtrip_at_high_bitrate() {
    for (sr, ch) in [(44_100u32, 1u16), (48_000, 2)] {
        let q = run(
            sr,
            ch,
            320_000,
            &noise(sr as usize, usize::from(ch), 0.3),
            "noise",
        );
        assert!(q.snr_db > 8.0, "noise snr {}", q.snr_db);
        assert!((q.gain - 1.0).abs() < 0.1, "gain {}", q.gain);
    }
}

#[test]
fn correlated_stereo_gets_better_snr_than_independent_at_equal_bitrate() {
    let sr = 48_000u32;
    let frames = sr as usize;
    let mono = noise(frames, 1, 0.3);
    let correlated: Vec<f32> = mono.iter().flat_map(|&s| [s, s]).collect();
    let independent = noise(frames, 2, 0.3);
    // 128 kbps is far below what noise needs, so the budget (not the quantiser floor) binds.
    let qc = run(sr, 2, 128_000, &correlated, "correlated stereo noise");
    let qi = run(sr, 2, 128_000, &independent, "independent stereo noise");
    assert!(
        qc.snr_db > qi.snr_db + 2.0,
        "mid/side should help: correlated {:.1} dB vs independent {:.1} dB",
        qc.snr_db,
        qi.snr_db
    );
}

#[test]
fn partial_frame_flush_and_odd_chunking() {
    let sr = 44_100u32;
    let pcm = sine(1000.0, sr, 1024 * 3 + 123, 0.4, 1);
    let q = run(sr, 1, 96_000, &pcm, "partial frame");
    assert!(q.snr_db > 20.0);
}

#[test]
fn silence_and_clipping_and_nonfinite() {
    let sr = 48_000u32;
    let mut enc = AacEncoder::new(sr, 2, 128_000).unwrap();
    let silence = vec![0.0f32; 2 * 4096];
    let packets = encode_all(&mut enc, &silence, 4096);
    let decoded = decode(&enc, &packets);
    assert!(
        decoded.iter().all(|s| s.abs() < 1e-4),
        "silence stays silent"
    );

    // Full-scale square wave plus out-of-range and NaN/inf samples must not panic.
    let mut pcm: Vec<f32> = (0..2 * 8192)
        .map(|i| if (i / 2 / 50) % 2 == 0 { 1.0 } else { -1.0 })
        .collect();
    pcm[10] = f32::NAN;
    pcm[11] = f32::INFINITY;
    pcm[12] = 5.0;
    pcm[13] = -7.0;
    let mut enc = AacEncoder::new(sr, 2, 128_000).unwrap();
    let packets = encode_all(&mut enc, &pcm, 1000);
    let decoded = decode(&enc, &packets);
    assert_eq!(decoded.len(), packets.len() * FRAME_SAMPLES * 2);
    assert!(decoded.iter().all(|s| s.is_finite()));
}

#[test]
fn packet_sizes_respect_the_aac_frame_limit_and_target_bitrate() {
    let sr = 48_000u32;
    let pcm = noise(sr as usize * 2, 2, 0.8);
    let mut enc = AacEncoder::new(sr, 2, 128_000).unwrap();
    let packets = encode_all(&mut enc, &pcm, 5000);
    let max = packets.iter().map(|p| p.data.len()).max().unwrap();
    assert!(
        max * 8 <= 6144 * 2,
        "frame of {max} bytes exceeds the AAC limit"
    );
    let total: usize = packets.iter().map(|p| p.data.len()).sum();
    let bps = total as f64 * 8.0 / 2.0;
    eprintln!("rate control: target 128000 bps, actual {bps:.0} bps");
    assert!(bps < 128_000.0 * 1.05, "actual {bps}");
}

#[test]
fn empty_input_and_errors() {
    let mut enc = AacEncoder::new(48_000, 2, 128_000).unwrap();
    assert!(enc.encode_interleaved_f32(&[]).unwrap().is_empty());
    assert!(enc.flush().unwrap().is_empty());
    assert_eq!(
        enc.encode_interleaved_f32(&[0.0; 3]).unwrap_err(),
        AacError::MisalignedPcm {
            samples: 3,
            channels: 2
        }
    );
    assert_eq!(
        AacEncoder::new(12_345, 2, 128_000).err(),
        Some(AacError::UnsupportedSampleRate(12_345))
    );
    assert_eq!(
        AacEncoder::new(48_000, 6, 128_000).err(),
        Some(AacError::UnsupportedChannels(6))
    );
    assert_eq!(
        AacEncoder::new(48_000, 0, 128_000).err(),
        Some(AacError::UnsupportedChannels(0))
    );
    assert_eq!(
        AacEncoder::new(48_000, 2, 10).err(),
        Some(AacError::InvalidBitrate(10))
    );
}

#[test]
fn audio_specific_config_matches_the_standard_layout() {
    // AAC-LC (2), 48 kHz (index 3), stereo: 00010 0011 0010 000 -> 0x11 0x90.
    assert_eq!(
        AacEncoder::new(48_000, 2, 128_000)
            .unwrap()
            .audio_specific_config(),
        vec![0x11, 0x90]
    );
    // AAC-LC, 44.1 kHz (index 4), mono: 00010 0100 0001 000 -> 0x12 0x08.
    assert_eq!(
        AacEncoder::new(44_100, 1, 96_000)
            .unwrap()
            .audio_specific_config(),
        vec![0x12, 0x08]
    );
}

#[test]
fn encoder_can_be_reused_after_flush() {
    let sr = 48_000u32;
    let mut enc = AacEncoder::new(sr, 1, 96_000).unwrap();
    let first = encode_all(&mut enc, &sine(500.0, sr, 4000, 0.5, 1), 4000);
    let second = encode_all(&mut enc, &sine(500.0, sr, 4000, 0.5, 1), 4000);
    assert_eq!(first.len(), second.len());
    assert_eq!(second[0].pts, (first.len() * FRAME_SAMPLES) as i64);
}

#[test]
fn every_supported_sample_rate_decodes() {
    for &sr in &[
        96_000u32, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
        8_000, 7_350,
    ] {
        let q = run(
            sr,
            2,
            128_000,
            &sine(300.0, sr, sr as usize / 2, 0.4, 2),
            "rate sweep",
        );
        assert!(q.snr_db > 15.0, "sr {sr}: snr {}", q.snr_db);
    }
}

#[test]
fn mean_packet_size_stays_at_the_target_bitrate() {
    for sr in [44_100u32, 64_000, 96_000] {
        let mut enc = AacEncoder::new(sr, 2, 128_000).unwrap();
        let pcm = noise(sr as usize, 2, 0.5);
        let packets = encode_all(&mut enc, &pcm, 777);
        let target = 128_000.0 * 1024.0 / f64::from(sr);
        let mean =
            packets.iter().map(|p| p.data.len() * 8).sum::<usize>() as f64 / packets.len() as f64;
        eprintln!("sr {sr}: target {target:.0} bits/frame, mean {mean:.0}");
        assert!(
            mean <= target * 1.02,
            "sr {sr}: mean {mean} vs target {target}"
        );
    }
}
