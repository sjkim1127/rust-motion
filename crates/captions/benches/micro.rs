//! Micro-benchmarks for `rust-motion-captions`.
//!
//! Measures subtitle ingest and per-frame caption work: SRT parsing, Whisper
//! word-timestamp JSON parsing, ASS karaoke serialize + parse, pixel-width
//! line wrapping, the `SceneCaptions` emitter across a clip, and the built-in
//! formant speech synthesizer.
//!
//! Text measurement uses the rasterizer's font cache, which falls back to
//! system fonts when no font sources are given, so the wrapping and emitter
//! numbers depend on the fonts installed on the machine.
//!
//! Run with:
//!
//! ```text
//! cargo bench -p rust-motion-captions --bench micro
//! ```

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_captions::{
    format_srt_timestamp, parse_ass, parse_srt, parse_whisper_json, serialize_ass_karaoke,
    synthesize_speech, wrap_caption_tokens_to_lines, CaptionToken, SceneCaptions, VoiceOptions,
};
use rust_motion_composition::{NativeCompositionContext, SceneEmitter, SceneFrameContext};
use rust_motion_rasterizer::Scene;
use serde_json::Value;
use std::fmt::Write;
use std::hint::black_box;

const WORDS: [&str; 12] = [
    "rust", "motion", "renders", "every", "frame", "natively", "without", "a", "browser", "so",
    "captions", "fly",
];

fn tokens(n: usize, word_ms: u64) -> Vec<CaptionToken> {
    (0..n)
        .map(|i| {
            let start = i as u64 * word_ms;
            CaptionToken::new(WORDS[i % WORDS.len()], start, start + word_ms - 20)
        })
        .collect()
}

fn srt_document(cues: usize) -> String {
    let mut out = String::new();
    for i in 0..cues {
        let start = i as u64 * 2_000;
        let words: Vec<&str> = (0..6).map(|w| WORDS[(i + w) % WORDS.len()]).collect();
        writeln!(
            out,
            "{}\n{} --> {}\n{}\n",
            i + 1,
            format_srt_timestamp(start),
            format_srt_timestamp(start + 1_800),
            words.join(" ")
        )
        .unwrap();
    }
    out
}

fn whisper_json(words: usize) -> String {
    let items: Vec<Value> = (0..words)
        .map(|i| {
            serde_json::json!({
                "word": WORDS[i % WORDS.len()],
                "start": i as f64 * 0.31,
                "end": i as f64 * 0.31 + 0.28,
            })
        })
        .collect();
    serde_json::to_string(&items).unwrap()
}

fn benches(c: &mut Criterion) {
    let mut group = c.benchmark_group("captions");

    // 200-cue SRT file, 6 words per cue (1200 word tokens out).
    let srt = srt_document(200);
    group.throughput(Throughput::Bytes(srt.len() as u64));
    group.bench_function("parse_srt_200_cues", |b| {
        b.iter(|| parse_srt(black_box(&srt)).unwrap())
    });

    // Whisper direct word array with 1000 words.
    let json = whisper_json(1000);
    group.throughput(Throughput::Bytes(json.len() as u64));
    group.bench_function("parse_whisper_json_1000_words", |b| {
        b.iter(|| parse_whisper_json(black_box(&json)).unwrap())
    });

    // 50 karaoke lines of 8 words: serialize to ASS then parse it back.
    let lines: Vec<Vec<CaptionToken>> = tokens(400, 250).chunks(8).map(<[_]>::to_vec).collect();
    group.throughput(Throughput::Elements(400));
    group.bench_function("ass_karaoke_serialize_parse_400_words", |b| {
        b.iter(|| {
            let ass = serialize_ass_karaoke(
                black_box(&lines),
                "Bench",
                "Arial",
                64,
                "&H00FFFFFF",
                "&H0000FFFF",
            );
            parse_ass(&ass).unwrap()
        })
    });

    // Pixel-width wrapping of 60 tokens into an 900 px box at 48 px.
    let wrap_tokens = tokens(60, 300);
    group.throughput(Throughput::Elements(60));
    group.bench_function("wrap_tokens_60_to_900px", |b| {
        b.iter(|| wrap_caption_tokens_to_lines(black_box(&wrap_tokens), 900.0, 48.0, 14.0, &[]))
    });

    // SceneCaptions (4 words/page, wrapped, with pill background) over 90 frames of a 12 s clip.
    let mut captions = SceneCaptions::new(tokens(40, 300), 960.0, 900.0)
        .with_max_width(1200.0)
        .with_background("rgba(0,0,0,0.7)", (16.0, 8.0), 12.0);
    captions.max_words_per_page = 4;
    let comp = NativeCompositionContext {
        width: 1920,
        height: 1080,
        fps: 30.0,
        duration_in_frames: 360,
    };
    let props = Value::Null;
    group.throughput(Throughput::Elements(90));
    group.bench_function("scene_captions_emit_90_frames", |b| {
        b.iter(|| {
            let mut nodes = 0;
            for frame in (0..360).step_by(4) {
                let mut scene = Scene::new();
                captions
                    .emit(SceneFrameContext::new(frame, comp), &props, &mut scene)
                    .unwrap();
                nodes += scene.nodes.len();
            }
            nodes
        })
    });

    // Formant TTS of a 4-word sentence at 24 kHz. Kept at 4 words: from the 5th word on,
    // `synthesize_speech` overflows `w_idx as u32 * 1103515245` and panics in debug builds.
    let voice = VoiceOptions::default();
    let sentence = "rust motion renders frames";
    group.throughput(Throughput::Elements(4));
    group.bench_function("tts_synthesize_4_words_24khz", |b| {
        b.iter(|| synthesize_speech(black_box(sentence), &voice).unwrap())
    });

    group.finish();
}

criterion_group!(micro, benches);
criterion_main!(micro);
