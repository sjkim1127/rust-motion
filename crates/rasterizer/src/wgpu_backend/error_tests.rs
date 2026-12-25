//! An error the device reports must fail the render that hit it. `wgpu` would
//! otherwise abort the process.
//!
//! Without an adapter these print a notice and pass, unless
//! `RUST_MOTION_REQUIRE_GPU=1`.

use super::*;
use crate::scene::Color;
use crate::RasterError;

const CONFIG: FrameConfig = FrameConfig {
    width: 64,
    height: 32,
    frame: 0,
    fps: 30.0,
};

fn gpu_or_skip(test: &str) -> Option<WgpuBackend> {
    match WgpuBackend::new() {
        Ok(backend) => Some(backend),
        Err(error) => {
            assert!(
                !std::env::var("RUST_MOTION_REQUIRE_GPU").is_ok_and(|v| !v.is_empty() && v != "0"),
                "{test}: RUST_MOTION_REQUIRE_GPU is set but no GPU adapter works: {error}"
            );
            eprintln!("{test}: skipped, no GPU adapter ({error})");
            None
        }
    }
}

fn scene() -> Scene {
    Scene {
        nodes: vec![SceneNode::Rect {
            x: 8.0,
            y: 8.0,
            w: 16.0,
            h: 16.0,
            fill: Color::rgb(240, 160, 40),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        }],
    }
}

/// Ask the device for something every adapter rejects.
fn provoke_a_device_error(gpu: &WgpuBackend) {
    let _rejected = gpu.ctx.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("too_wide"),
        size: wgpu::Extent3d {
            width: gpu.ctx.max_texture_dimension_2d + 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
}

#[test]
fn an_error_during_a_stream_fails_it_before_any_later_frame_is_delivered() {
    let Some(gpu) = gpu_or_skip("an_error_during_a_stream_fails_it") else {
        return;
    };
    let mut delivered = Vec::new();
    let mut sink = |frame: u32, _: &[u8]| {
        delivered.push(frame);
        Ok(())
    };

    let error = gpu
        .render_stream(
            8,
            &|frame| {
                if frame == 0 {
                    provoke_a_device_error(&gpu);
                }
                Ok(scene())
            },
            &|frame| FrameConfig { frame, ..CONFIG },
            &mut sink,
        )
        .expect_err("the stream must fail");

    assert!(
        error.to_string().contains("exceeds the limit"),
        "got {error}"
    );
    assert!(delivered.is_empty(), "delivered {delivered:?}");
}

// A rejected texture stays in the caches, where a later render would draw it as
// blank without any error. So the backend is not used again.
#[test]
fn an_error_retires_the_backend() {
    let Some(gpu) = gpu_or_skip("an_error_retires_the_backend") else {
        return;
    };

    provoke_a_device_error(&gpu);
    for _ in 0..2 {
        let error = gpu
            .render_frame(&scene(), &CONFIG)
            .expect_err("a render after the error");
        assert!(matches!(error, RasterError::Gpu(_)), "got {error}");
        assert!(
            error.to_string().contains("exceeds the limit"),
            "got {error}"
        );
    }

    let image = WgpuBackend::new()
        .expect("a second backend")
        .render_frame(&scene(), &CONFIG)
        .expect("a render on a new backend");
    assert_eq!(image.get_pixel(16, 16).0, [240, 160, 40, 255]);
}

// `wgpu` panics on a few errors without asking its handler, reading a buffer
// that is not mapped among them. The buffer outlives the render, because `wgpu`
// releases nothing that is dropped while unwinding, and the device would stay.
#[test]
fn a_panic_from_wgpu_fails_the_render() {
    let Some(gpu) = gpu_or_skip("a_panic_from_wgpu_fails_the_render") else {
        return;
    };
    let unmapped = gpu.ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("unmapped"),
        size: 16,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut sink = |_: u32, _: &[u8]| Ok(());

    let error = gpu
        .render_stream(
            2,
            &|_| {
                drop(unmapped.slice(..).get_mapped_range());
                Ok(scene())
            },
            &|frame| FrameConfig { frame, ..CONFIG },
            &mut sink,
        )
        .expect_err("the stream must fail");

    assert!(matches!(error, RasterError::Gpu(_)), "got {error}");
    assert!(
        error.to_string().contains("Buffer::get_mapped_range"),
        "got {error}"
    );
}

// Caught here rather than with `should_panic`, so that the backend is dropped
// after the unwinding, which is when `wgpu` releases its device.
#[test]
fn other_panics_are_not_taken_for_gpu_errors() {
    let Some(gpu) = gpu_or_skip("other_panics_are_not_taken_for_gpu_errors") else {
        return;
    };
    let mut sink = |_: u32, _: &[u8]| Ok(());

    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        gpu.render_stream(
            1,
            &|_| panic!("a bug in the caller"),
            &|frame| FrameConfig { frame, ..CONFIG },
            &mut sink,
        )
    }))
    .expect_err("the panic must come through");

    assert_eq!(panic.downcast_ref::<&str>(), Some(&"a bug in the caller"));
}

#[test]
fn a_lost_device_is_reported_as_a_gpu_error() {
    let Some(gpu) = gpu_or_skip("a_lost_device_is_reported_as_a_gpu_error") else {
        return;
    };

    gpu.ctx.mark_device_lost_for_test();
    let error = gpu
        .render_frame(&scene(), &CONFIG)
        .expect_err("a render on a lost device");

    assert!(matches!(error, RasterError::Gpu(_)), "got {error}");
}

// The frame fits the adapter but the video drawn in it does not. A small limit
// stands in for a video wider than a real one, and only the header is read.
#[test]
fn a_video_larger_than_a_texture_is_found_before_rendering() {
    let Some(mut gpu) = gpu_or_skip("a_video_larger_than_a_texture_is_found") else {
        return;
    };
    let directory = tempfile::tempdir().expect("a temporary directory");
    let clip = directory.path().join("clip.mp4");
    write_mp4_header(&clip, 192, 108);
    gpu.ctx.max_texture_dimension_2d = 128;
    let video = Scene {
        nodes: vec![SceneNode::Video {
            src: clip.to_str().expect("a UTF-8 path").into(),
            time: 0.0,
            x: 0.0,
            y: 0.0,
            w: 64.0,
            h: 32.0,
            fit: crate::scene::ImageFit::Fill,
            looped: false,
            opacity: 1.0,
            interpolation: Default::default(),
            time_remap: None,
        }],
    };

    assert_eq!(gpu.oversized_picture(&video), Some((192, 108)));
}

fn write_mp4_header(path: &std::path::Path, width: u32, height: u32) {
    use rust_motion_media_container::{Mp4Muxer, Mp4MuxerOptions};
    use rust_motion_media_core::{
        ColorDescription, ContainerMuxer, EncodedPacket, Rational, TrackConfig, VideoCodecId,
        VideoTrackConfig,
    };

    let file = std::fs::File::create_new(path).expect("create the MP4");
    let track = TrackConfig::Video(VideoTrackConfig {
        width,
        height,
        timescale: 24,
        fps: Rational::new(24, 1),
        codec: VideoCodecId::H264,
        codec_config: vec![1, 100, 0, 30, 0xFF, 0xE1],
        color: ColorDescription::bt709_limited(),
    });
    let mut muxer = Mp4Muxer::new(file, &[track], Mp4MuxerOptions::default()).expect("a muxer");
    muxer
        .write_packet(&EncodedPacket {
            stream_index: 0,
            data: vec![0, 0, 0, 2, 0x65, 0],
            pts: 0,
            dts: 0,
            duration: 1,
            is_keyframe: true,
        })
        .expect("a packet");
    muxer.finish().expect("finish the MP4");
}
