#![no_main]

use std::io::Cursor;

use libfuzzer_sys::fuzz_target;
use rust_motion_media_container::{probe_isobmff, Mp4Demuxer};

/// Samples read per track; the sample tables can be large, the reads are what is being tested.
const MAX_SAMPLES_PER_TRACK: usize = 64;

// An ISO BMFF / MP4 file: the metadata probe, the demuxer's moov / sample table parse, sample
// reads and the seek helpers. Errors are expected on arbitrary bytes; only panics, overflows,
// OOM and timeouts are bugs.
fuzz_target!(|data: &[u8]| {
    let _ = probe_isobmff(&mut Cursor::new(data));
    let Ok(mut demuxer) = Mp4Demuxer::open(Cursor::new(data)) else {
        return;
    };
    let tracks = demuxer.video_tracks().to_vec();
    let mut buf = Vec::new();
    for (t, track) in tracks.iter().enumerate() {
        for &secs in &[-1.0, 0.0, 0.5, 1e9, f64::NAN] {
            let idx = track.sample_index_for_time(secs);
            let _ = track.keyframe_index_before_or_at(idx);
        }
        for s in 0..track.samples.len().min(MAX_SAMPLES_PER_TRACK) {
            let _ = demuxer.read_sample(t, s, &mut buf);
        }
    }
});
