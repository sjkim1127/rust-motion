#![no_main]

use libfuzzer_sys::fuzz_target;
use rust_motion_mxf::TrackKind;

/// Samples read per track; the sample tables can be large, the reads are what is being tested.
const MAX_SAMPLES_PER_TRACK: usize = 64;
/// Sound sample frames decoded per sound track.
const PCM_FRAMES: usize = 4096;

// Open an MXF file (KLV walk, partitions, primer pack, header metadata, index tables, package
// resolution), then read picture samples and decode PCM sound. Errors are expected on arbitrary
// bytes; only panics, overflows, OOM and timeouts are bugs.
fuzz_target!(|data: &[u8]| {
    let _ = rust_motion_mxf::sniff(data);
    let Ok(file) = rust_motion_mxf::open(data) else {
        return;
    };
    let _ = file.timecode.as_ref().map(|t| t.format());
    for (i, track) in file.tracks.iter().enumerate() {
        let _ = track.first_edit_unit();
        let _ = track.samples_per_edit_unit();
        let n = track.samples.len().min(MAX_SAMPLES_PER_TRACK);
        for s in 0..n {
            let _ = track.sync_before(s);
            let _ = track.sample_at(s as i64);
            let _ = file.read_sample(data, i, s);
        }
        if track.kind == TrackKind::Sound {
            let frames = track.stored_sample_frames().min(PCM_FRAMES as u64) as usize;
            let _ = file.read_pcm(data, i, 0, frames);
        }
    }
    let _ = file.track_of_kind(TrackKind::Picture);
});
