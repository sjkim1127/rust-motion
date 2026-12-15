//! Micro-benchmarks for `rust-motion-media-container`.
//!
//! Works entirely in memory (`std::io::Cursor`) on a synthetic 10-second clip: 300 H.264-shaped
//! video samples at 30 fps (a 12 KiB keyframe every 30 samples, 1.5–3.5 KiB otherwise, varying
//! composition offsets) interleaved with 469 AAC-shaped audio samples (48 kHz, ~380 bytes).
//! Measured:
//!
//! - muxing the clip with and without `+faststart` (the in-place `moov` relocation);
//! - opening the result with `Mp4Demuxer` (box walk + sample-table expansion);
//! - `probe_isobmff` metadata probing;
//! - reading every video sample through the demuxer into a reused buffer;
//! - 1000 `sample_index_for_time` + `keyframe_index_before_or_at` seek lookups.
//!
//! Run with: `cargo bench -p rust-motion-media-container --bench micro`

use std::hint::black_box;
use std::io::Cursor;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_media_container::{probe_isobmff, Mp4Demuxer, Mp4Muxer, Mp4MuxerOptions};
use rust_motion_media_core::{
    AudioCodecId, AudioTrackConfig, ColorDescription, ContainerMuxer, EncodedPacket, Rational,
    TrackConfig, VideoCodecId, VideoTrackConfig,
};

const VIDEO_SAMPLES: i64 = 300;
const AUDIO_SAMPLES: i64 = 469; // 10 s of 1024-sample AAC frames at 48 kHz

fn tracks() -> Vec<TrackConfig> {
    vec![
        TrackConfig::Video(VideoTrackConfig {
            width: 1280,
            height: 720,
            timescale: 30_000,
            fps: Rational::new(30, 1),
            codec: VideoCodecId::H264,
            // avcC header (High, level 3.1, 4-byte lengths) with an empty SPS/PPS list.
            codec_config: vec![1, 100, 0, 31, 0xFF, 0xE0, 0],
            color: ColorDescription::bt709_limited(),
        }),
        TrackConfig::Audio(AudioTrackConfig {
            codec: AudioCodecId::Aac,
            sample_rate: 48_000,
            channels: 2,
            timescale: 48_000,
            codec_config: vec![0x11, 0x90],
        }),
    ]
}

/// Packets in muxing (decode-time) order, audio interleaved with video.
fn packets() -> Vec<EncodedPacket> {
    let mut seed = 42u32;
    let mut rand = |n: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) % n
    };
    let mut video = Vec::new();
    for i in 0..VIDEO_SAMPLES {
        let key = i % 30 == 0;
        let len = if key {
            12 * 1024
        } else {
            1536 + rand(2048) as usize
        };
        let mut data = vec![(i & 0xff) as u8; len];
        data[..4].copy_from_slice(&(len as u32 - 4).to_be_bytes());
        // Non-zero, varying composition offsets so the muxer writes a `ctts` table.
        let shift = if i % 3 == 1 { 2 } else { 1 };
        video.push(EncodedPacket {
            stream_index: 0,
            data,
            pts: (i + shift) * 1000,
            dts: i * 1000,
            duration: 1000,
            is_keyframe: key,
        });
    }
    let mut out = Vec::new();
    let mut a = 0i64;
    for v in video {
        // Audio up to the video sample's decode time (both in seconds).
        while a < AUDIO_SAMPLES && a * 1024 * 30_000 <= v.dts * 48_000 {
            out.push(EncodedPacket {
                stream_index: 1,
                data: vec![0x21; 300 + rand(160) as usize],
                pts: a * 1024,
                dts: a * 1024,
                duration: 1024,
                is_keyframe: true,
            });
            a += 1;
        }
        out.push(v);
    }
    while a < AUDIO_SAMPLES {
        out.push(EncodedPacket {
            stream_index: 1,
            data: vec![0x21; 380],
            pts: a * 1024,
            dts: a * 1024,
            duration: 1024,
            is_keyframe: true,
        });
        a += 1;
    }
    out
}

fn mux(tracks: &[TrackConfig], packets: &[EncodedPacket], faststart: bool) -> Vec<u8> {
    let mut muxer = Mp4Muxer::new(
        Cursor::new(Vec::new()),
        tracks,
        Mp4MuxerOptions {
            faststart,
            force_co64: false,
        },
    )
    .expect("valid tracks");
    for p in packets {
        muxer.write_packet(p).expect("packet accepted");
    }
    muxer.into_inner().expect("finish").into_inner()
}

fn media_container(c: &mut Criterion) {
    let mut group = c.benchmark_group("media-container");
    let tracks = tracks();
    let packets = packets();
    let payload: u64 = packets.iter().map(|p| p.data.len() as u64).sum();

    group.throughput(Throughput::Bytes(payload));
    group.bench_function("mux_10s_av_faststart", |b| {
        b.iter(|| black_box(mux(&tracks, black_box(&packets), true).len()))
    });
    group.bench_function("mux_10s_av_no_faststart", |b| {
        b.iter(|| black_box(mux(&tracks, black_box(&packets), false).len()))
    });

    let file = mux(&tracks, &packets, true);
    group.throughput(Throughput::Elements(VIDEO_SAMPLES as u64));
    group.bench_function("demux_open_10s_av", |b| {
        b.iter(|| {
            let d = Mp4Demuxer::open(Cursor::new(black_box(file.as_slice()))).expect("opens");
            black_box(d.video_tracks()[0].samples.len())
        })
    });

    group.throughput(Throughput::Elements(1));
    group.bench_function("probe_isobmff_10s_av", |b| {
        b.iter(|| {
            let meta = probe_isobmff(&mut Cursor::new(black_box(file.as_slice()))).expect("probes");
            black_box(meta.video_streams.len() + meta.audio_streams.len())
        })
    });

    let mut demuxer = Mp4Demuxer::open(Cursor::new(file.as_slice())).expect("opens");
    let n = demuxer.video_tracks()[0].samples.len();
    assert_eq!(n as i64, VIDEO_SAMPLES);
    let video_bytes: u64 = demuxer.video_tracks()[0]
        .samples
        .iter()
        .map(|s| u64::from(s.size))
        .sum();
    let mut buf = Vec::new();
    group.throughput(Throughput::Bytes(video_bytes));
    group.bench_function("demux_read_all_video_samples", |b| {
        b.iter(|| {
            let mut sum = 0u64;
            for i in 0..n {
                sum += u64::from(demuxer.read_sample(0, i, &mut buf).expect("sample").size);
            }
            black_box(sum)
        })
    });

    let track = demuxer.video_tracks()[0].clone();
    let times: Vec<f64> = (0..1000).map(|i| (i as f64 * 0.0137) % 10.5).collect();
    group.throughput(Throughput::Elements(times.len() as u64));
    group.bench_function("seek_lookup_1000", |b| {
        b.iter(|| {
            let mut acc = 0usize;
            for &t in &times {
                let idx = track.sample_index_for_time(black_box(t));
                acc += track.keyframe_index_before_or_at(idx);
            }
            black_box(acc)
        })
    });

    group.finish();
}

criterion_group!(benches, media_container);
criterion_main!(benches);
