//! The MP4 presentation timeline: every frame is presented, the first one at time 0, whatever
//! composition offsets the encoder produced.

use std::io::Cursor;

use rust_motion_h264enc::{Encoder, EncoderConfig, PacketFormat, Profile, YuvFrame};
use rust_motion_media_container::{probe_isobmff, Mp4Demuxer, Mp4Muxer, Mp4MuxerOptions};
use rust_motion_media_core::{
    AudioCodecId, AudioTrackConfig, ColorDescription, ContainerMuxer, EncodedPacket, Rational,
    TrackConfig, VideoCodecId, VideoTrackConfig,
};

/// Video timescale in ticks per second (29.97 fps with [`FRAME`] ticks per frame).
const TIMESCALE: u32 = 30_000;
const FRAME: i64 = 1_001;
const AUDIO_RATE: u32 = 48_000;
const AUDIO_FRAME: i64 = 1_024;
const SIZE: u32 = 32;

fn video_track(codec: VideoCodecId, codec_config: Vec<u8>) -> TrackConfig {
    TrackConfig::Video(VideoTrackConfig {
        width: SIZE,
        height: SIZE,
        timescale: TIMESCALE,
        fps: Rational::new(TIMESCALE, FRAME as u32),
        codec,
        codec_config,
        color: ColorDescription::bt709_limited(),
    })
}

fn audio_track() -> TrackConfig {
    TrackConfig::Audio(AudioTrackConfig {
        codec: AudioCodecId::Aac,
        sample_rate: AUDIO_RATE,
        channels: 2,
        timescale: AUDIO_RATE,
        codec_config: vec![0x11, 0x90],
    })
}

fn audio_packet(index: i64) -> EncodedPacket {
    EncodedPacket {
        stream_index: 1,
        data: vec![0xAA; 8],
        pts: index * AUDIO_FRAME,
        dts: index * AUDIO_FRAME,
        duration: AUDIO_FRAME,
        is_keyframe: true,
    }
}

/// A video packet whose timestamps are given in frames.
fn video_packet(index: u8, pts: i64, dts: i64) -> EncodedPacket {
    EncodedPacket {
        stream_index: 0,
        data: vec![0, 0, 0, 2, 0x41, index],
        pts: pts * FRAME,
        dts: dts * FRAME,
        duration: FRAME,
        is_keyframe: index == 0,
    }
}

/// Encodes `frames` pictures with the built-in H.264 encoder: the decoder configuration and the
/// packets in decoding order, exactly as the encoder timestamps them.
fn encode_h264(bframes: u8, frames: u32) -> (Vec<u8>, Vec<EncodedPacket>) {
    let mut config = EncoderConfig::new(SIZE, SIZE, TIMESCALE, FRAME as u32);
    config.profile = Profile::High;
    config.bframes = bframes;
    config.format = PacketFormat::LengthPrefixed;
    config.keyint = 12;
    config.scenecut = false;
    config.threads = 1;
    let mut encoder = Encoder::new(config).expect("encoder");
    let avcc = encoder.avcc();

    let size = SIZE as usize;
    let chroma = vec![128u8; size * size / 4];
    let mut luma = vec![0u8; size * size];
    let mut packets = Vec::new();
    for frame in 0..frames {
        for (i, pixel) in luma.iter_mut().enumerate() {
            *pixel = (i % size + i / size + frame as usize * 3) as u8;
        }
        let picture = YuvFrame {
            y: &luma,
            u: &chroma,
            v: &chroma,
            y_stride: size,
            uv_stride: size / 2,
        };
        packets.extend(encoder.encode(&picture, i64::from(frame)).expect("encodes"));
    }
    packets.extend(encoder.flush());
    let packets = packets
        .into_iter()
        .map(|p| EncodedPacket {
            stream_index: 0,
            data: p.data,
            pts: p.pts * FRAME,
            dts: p.dts * FRAME,
            duration: FRAME,
            is_keyframe: p.keyframe,
        })
        .collect();
    (avcc, packets)
}

fn mux(tracks: &[TrackConfig], packets: &[EncodedPacket], faststart: bool) -> Vec<u8> {
    let options = Mp4MuxerOptions {
        faststart,
        force_co64: false,
    };
    let mut muxer = Mp4Muxer::new(Cursor::new(Vec::new()), tracks, options).expect("muxer");
    for packet in packets {
        muxer.write_packet(packet).expect("writes");
    }
    muxer.into_inner().expect("finishes").into_inner()
}

fn movie_duration_secs(file: &[u8]) -> f64 {
    probe_isobmff(&mut Cursor::new(file))
        .expect("probes")
        .duration_secs
        .expect("movie duration")
}

/// The video track of `file` presents one frame at each of `0, 1, .. frames - 1` frame times,
/// reads back the packets it was given, and never decodes a frame after presenting it.
fn assert_every_frame_presented_from_zero(file: &[u8], written: &[EncodedPacket], context: &str) {
    let video: Vec<&EncodedPacket> = written.iter().filter(|p| p.stream_index == 0).collect();
    let mut demuxer = Mp4Demuxer::open(Cursor::new(file)).expect("opens");
    let track = demuxer.video_tracks()[0].clone();

    let mut presented: Vec<i64> = track.samples.iter().map(|s| s.pts).collect();
    presented.sort_unstable();
    let expected: Vec<i64> = (0..video.len() as i64).map(|n| n * FRAME).collect();
    assert_eq!(presented, expected, "presentation times: {context}");
    assert!(
        track.samples.iter().all(|s| s.dts <= s.pts),
        "a sample is presented before it is decoded: {context}"
    );
    assert_eq!(
        track.duration_ticks,
        video.len() as u64 * FRAME as u64,
        "media duration: {context}"
    );

    let mut buffer = Vec::new();
    for (index, packet) in video.iter().enumerate() {
        demuxer.read_sample(0, index, &mut buffer).expect("reads");
        assert_eq!(buffer, packet.data, "sample {index}: {context}");
    }
}

#[test]
fn h264_reordering_of_any_depth_presents_every_frame_from_zero() {
    for bframes in 0..=3u8 {
        for frames in [1u32, 2, 3, 4, 8, 31] {
            let (avcc, packets) = encode_h264(bframes, frames);
            for faststart in [true, false] {
                let context = format!("{bframes} B-frames, {frames} frames, faststart {faststart}");
                let tracks = [video_track(VideoCodecId::H264, avcc.clone())];
                let file = mux(&tracks, &packets, faststart);

                assert_every_frame_presented_from_zero(&file, &packets, &context);
                let expected = f64::from(frames) * FRAME as f64 / f64::from(TIMESCALE);
                let movie = movie_duration_secs(&file);
                assert!(
                    (movie - expected).abs() < 1e-9,
                    "movie duration {movie} != {expected}: {context}"
                );
            }
        }
    }
}

#[test]
fn reordered_video_next_to_audio_presents_every_frame_from_zero() {
    const FRAMES: u32 = 31;
    let video_secs = f64::from(FRAMES) * FRAME as f64 / f64::from(TIMESCALE);
    let (avcc, video) = encode_h264(2, FRAMES);
    // One audio track shorter than the video and one longer.
    for audio_samples in [10i64, 80] {
        let mut packets = video.clone();
        for i in 0..audio_samples {
            packets.insert((2 * i as usize).min(packets.len()), audio_packet(i));
        }
        let audio_secs = (audio_samples * AUDIO_FRAME) as f64 / f64::from(AUDIO_RATE);
        for faststart in [true, false] {
            let context = format!("{audio_samples} audio samples, faststart {faststart}");
            let tracks = [video_track(VideoCodecId::H264, avcc.clone()), audio_track()];
            let file = mux(&tracks, &packets, faststart);

            assert_every_frame_presented_from_zero(&file, &packets, &context);
            let probe = probe_isobmff(&mut Cursor::new(&file)).expect("probes");
            let audio = probe.audio_streams[0]
                .duration_secs
                .expect("audio duration");
            assert!((audio - audio_secs).abs() < 1e-9, "audio: {context}");
            // The movie duration is the longer track, rounded up to a movie tick.
            let movie = probe.duration_secs.expect("movie duration");
            let longest = video_secs.max(audio_secs);
            assert!(
                movie >= longest - 1e-9 && movie < longest + 1.0 / f64::from(TIMESCALE),
                "movie duration {movie} != {longest}: {context}"
            );
        }
    }
}

#[test]
fn constant_composition_delay_is_removed() {
    // HEVC, no reordering, every frame composed two frame times after it is decoded.
    let packets: Vec<EncodedPacket> = (0..3u8)
        .map(|i| video_packet(i, i64::from(i) + 2, i64::from(i)))
        .collect();
    for faststart in [true, false] {
        let tracks = [video_track(VideoCodecId::Hevc, vec![1, 1, 0x60])];
        let file = mux(&tracks, &packets, faststart);
        assert_every_frame_presented_from_zero(&file, &packets, "constant delay");
    }
}

#[test]
fn composition_times_before_zero_are_moved_to_zero() {
    // Every frame composed one frame time before it is decoded.
    let early: Vec<EncodedPacket> = (0..3u8)
        .map(|i| video_packet(i, i64::from(i) - 1, i64::from(i)))
        .collect();
    // Offsets of both signs, the first presented frame before time 0.
    let mixed = vec![
        video_packet(0, -1, 0),
        video_packet(1, 2, 1),
        video_packet(2, 0, 2),
        video_packet(3, 1, 3),
    ];
    for packets in [early, mixed] {
        let tracks = [video_track(VideoCodecId::H264, vec![1, 100, 0, 30])];
        let file = mux(&tracks, &packets, true);
        let demuxer = Mp4Demuxer::open(Cursor::new(&file)).expect("opens");
        let mut presented: Vec<i64> = demuxer.video_tracks()[0]
            .samples
            .iter()
            .map(|s| s.pts)
            .collect();
        presented.sort_unstable();
        let expected: Vec<i64> = (0..packets.len() as i64).map(|n| n * FRAME).collect();
        assert_eq!(presented, expected);
    }
}
