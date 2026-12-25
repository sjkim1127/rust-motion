//! Encodes with `rust-motion-gif` and reads the result back with the `gif` crate.

use rust_motion_gif::{GifEncoder, GifError};

/// One image of the animation, composed onto the canvas as a viewer shows it.
struct Shown {
    canvas: Vec<u8>,
    delay: u16,
    /// Left, top, width and height of the stored image.
    stored: (u16, u16, u16, u16),
}

struct Decoded {
    size: (u16, u16),
    repeat: gif::Repeat,
    shown: Vec<Shown>,
}

fn decode(bytes: &[u8]) -> Decoded {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    options.check_frame_consistency(true);
    // `check_lzw_end_code` stays off: the decoder stops feeding its LZW reader once the
    // pixels are complete, so it rejects some streams the `gif` crate itself wrote. The unit
    // tests in `src/lzw.rs` check the end code.
    let mut decoder = options.read_info(bytes).expect("header");
    let size = (decoder.width(), decoder.height());
    let mut canvas = vec![0; usize::from(size.0) * usize::from(size.1) * 4];
    let mut shown = Vec::new();
    while let Some(frame) = decoder.read_next_frame().expect("frame") {
        assert_eq!(frame.dispose, gif::DisposalMethod::Keep);
        for row in 0..usize::from(frame.height) {
            for column in 0..usize::from(frame.width) {
                let source = (row * usize::from(frame.width) + column) * 4;
                let target = ((usize::from(frame.top) + row) * usize::from(size.0)
                    + usize::from(frame.left)
                    + column)
                    * 4;
                if frame.buffer[source + 3] != 0 {
                    canvas[target..target + 4].copy_from_slice(&frame.buffer[source..source + 4]);
                }
            }
        }
        shown.push(Shown {
            canvas: canvas.clone(),
            delay: frame.delay,
            stored: (frame.left, frame.top, frame.width, frame.height),
        });
    }
    Decoded {
        size,
        repeat: decoder.repeat(),
        shown,
    }
}

fn encode(width: u32, height: u32, fps: (u32, u32), frames: &[Vec<u8>]) -> Vec<u8> {
    let mut encoder = GifEncoder::new(Vec::new(), width, height, fps.0, fps.1).unwrap();
    for frame in frames {
        encoder.write_frame(frame).unwrap();
    }
    encoder.finish().unwrap()
}

/// A frame whose pixel `i` has the colour `colour(i)`.
fn frame(width: u32, height: u32, colour: impl Fn(u32) -> [u8; 3]) -> Vec<u8> {
    (0..width * height)
        .flat_map(|i| {
            let [r, g, b] = colour(i);
            [r, g, b, 255]
        })
        .collect()
}

/// Deterministic noise picking one of `colours` colours.
fn noise(width: u32, height: u32, colours: u32, seed: u32) -> Vec<u8> {
    let mut state = seed.max(1);
    let picks: Vec<u32> = (0..width * height)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % colours
        })
        .collect();
    frame(width, height, |i| {
        let pick = picks[i as usize] as u8;
        [pick, pick.wrapping_mul(3), 255 - pick]
    })
}

#[test]
fn a_frame_with_few_colours_decodes_to_the_same_pixels() {
    let input = frame(7, 5, |i| match i % 4 {
        0 => [10, 20, 30],
        1 => [200, 0, 0],
        2 => [0, 200, 0],
        _ => [255, 255, 255],
    });

    let decoded = decode(&encode(7, 5, (25, 1), std::slice::from_ref(&input)));

    assert_eq!(decoded.size, (7, 5));
    assert_eq!(decoded.shown.len(), 1);
    assert_eq!(decoded.shown[0].canvas, input);
}

#[test]
fn every_length_round_trips_across_code_widths() {
    for width in 1..=700 {
        let input = noise(width, 1, 4, width);

        let decoded = decode(&encode(width, 1, (25, 1), std::slice::from_ref(&input)));

        assert_eq!(decoded.shown[0].canvas, input, "width {width}");
    }
}

#[test]
fn noise_that_refills_the_code_table_round_trips() {
    let input = noise(300, 200, 200, 7);

    let decoded = decode(&encode(300, 200, (25, 1), std::slice::from_ref(&input)));

    assert_eq!(decoded.shown[0].canvas, input);
}

/// Red and green ramps: 65536 colours, far more than a palette holds.
fn ramps() -> Vec<u8> {
    frame(256, 256, |i| [(i % 256) as u8, (i / 256) as u8, 128])
}

#[test]
fn a_frame_with_more_colours_than_a_palette_stays_close() {
    let input = ramps();

    let decoded = decode(&encode(256, 256, (25, 1), std::slice::from_ref(&input)));

    let errors: Vec<u32> = decoded.shown[0]
        .canvas
        .iter()
        .zip(&input)
        .map(|(&shown, &source)| u32::from(shown.abs_diff(source)))
        .collect();
    let mean = errors.iter().sum::<u32>() as f64 / errors.len() as f64;
    let worst = errors.iter().max().unwrap();
    assert!(mean < 6.0, "mean error {mean}");
    assert!(*worst < 48, "worst error {worst}");
}

#[test]
fn a_gradient_keeps_its_local_average() {
    let input = ramps();

    let decoded = decode(&encode(256, 256, (25, 1), std::slice::from_ref(&input)));

    // Banding moves the average of a small block away from the source; dithering does not.
    let canvas = &decoded.shown[0].canvas;
    let mut total = 0.0;
    for block in 0..32 * 32 {
        let (left, top) = (block % 32 * 8, block / 32 * 8);
        for channel in 0..2 {
            let average = |image: &[u8]| {
                (0..64)
                    .map(|i| f64::from(image[((top + i / 8) * 256 + left + i % 8) * 4 + channel]))
                    .sum::<f64>()
                    / 64.0
            };
            total += (average(canvas) - average(&input)).abs();
        }
    }
    let mean = total / (32.0 * 32.0 * 2.0);
    assert!(mean < 2.0, "mean block error {mean}");
}

#[test]
fn a_flat_background_beside_a_gradient_stays_exact() {
    const BACKGROUND: [u8; 3] = [12, 34, 56];
    let input = frame(256, 256, |i| {
        if i < 256 * 180 {
            BACKGROUND
        } else {
            [(i % 256) as u8, (i / 256) as u8, 200]
        }
    });

    let decoded = decode(&encode(256, 256, (25, 1), std::slice::from_ref(&input)));

    let background = 256 * 180 * 4;
    assert_eq!(
        decoded.shown[0].canvas[..background],
        input[..background],
        "the background changed"
    );
}

/// A solid frame with the given pixels replaced.
fn solid_with(width: u32, height: u32, changes: &[(u32, u32, [u8; 3])]) -> Vec<u8> {
    frame(width, height, |i| {
        changes
            .iter()
            .find(|&&(x, y, _)| y * width + x == i)
            .map_or([40, 40, 40], |&(_, _, colour)| colour)
    })
}

/// A solid grey frame; successive values differ by enough to be stored.
fn grey(value: u32) -> Vec<u8> {
    level((value * 7 % 256) as u8)
}

/// A solid frame of one grey level.
fn level(level: u8) -> Vec<u8> {
    frame(4, 4, |_| [level; 3])
}

fn delays(decoded: &Decoded) -> Vec<u16> {
    decoded.shown.iter().map(|shown| shown.delay).collect()
}

#[test]
fn only_the_changed_rectangle_is_stored() {
    let first = solid_with(20, 10, &[]);
    let second = solid_with(20, 10, &[(5, 4, [255, 0, 0]), (7, 5, [0, 0, 255])]);

    let decoded = decode(&encode(20, 10, (25, 1), &[first.clone(), second.clone()]));

    assert_eq!(decoded.shown[0].stored, (0, 0, 20, 10));
    assert_eq!(decoded.shown[0].canvas, first);
    assert_eq!(decoded.shown[1].stored, (5, 4, 3, 2));
    assert_eq!(decoded.shown[1].canvas, second);
}

#[test]
fn unchanged_pixels_of_a_dithered_frame_stay_as_they_were() {
    let first = ramps();
    let mut second = first.clone();
    let corners = [0, (256 * 256 - 1) * 4];
    for corner in corners {
        second[corner..corner + 3].copy_from_slice(&[255, 255, 255]);
    }

    let decoded = decode(&encode(256, 256, (25, 1), &[first, second]));

    let (before, after) = (&decoded.shown[0].canvas, &decoded.shown[1].canvas);
    let changed: Vec<usize> = (0..before.len())
        .step_by(4)
        .filter(|&at| before[at..at + 4] != after[at..at + 4])
        .collect();
    assert_eq!(changed, corners);
}

#[test]
fn identical_frames_extend_the_delay() {
    let decoded = decode(&encode(
        4,
        4,
        (10, 1),
        &[grey(1), grey(1), grey(1), grey(2)],
    ));

    assert_eq!(delays(&decoded), [30, 10]);
}

#[test]
fn alpha_alone_does_not_change_the_picture() {
    let opaque = grey(1);
    let mut clear = opaque.clone();
    clear.iter_mut().skip(3).step_by(4).for_each(|a| *a = 0);

    let decoded = decode(&encode(4, 4, (10, 1), &[opaque.clone(), clear]));

    assert_eq!(delays(&decoded), [20]);
    assert_eq!(decoded.shown[0].canvas, opaque);
}

#[test]
fn delays_add_up_to_the_duration() {
    let frames: Vec<_> = (0..30).map(grey).collect();

    let decoded = decode(&encode(4, 4, (30, 1), &frames));

    let delays = delays(&decoded);
    assert_eq!(delays.len(), 30);
    assert!(
        delays.iter().all(|&delay| delay == 3 || delay == 4),
        "{delays:?}"
    );
    assert_eq!(delays.iter().sum::<u16>(), 100);
}

#[test]
fn frames_faster_than_browsers_play_are_left_out() {
    // Browsers play a delay under 2/100 s as 10/100 s.
    let frames: Vec<_> = (0..60).map(grey).collect();

    let decoded = decode(&encode(4, 4, (60, 1), &frames));

    let delays = delays(&decoded);
    assert!(delays.iter().all(|&delay| delay >= 2), "{delays:?}");
    assert_eq!(delays.iter().sum::<u16>(), 100);
    assert!(delays.len() > 30 && delays.len() <= 50, "{}", delays.len());
}

#[test]
fn above_fifty_frames_per_second_each_two_hundredths_show_one_frame() {
    let frames: Vec<_> = (0..12).map(grey).collect();

    let decoded = decode(&encode(4, 4, (60, 1), &frames));

    assert_eq!(delays(&decoded), [2; 10]);
    let kept: Vec<_> = decoded
        .shown
        .into_iter()
        .map(|shown| shown.canvas)
        .collect();
    assert_eq!(kept, [0, 2, 3, 4, 5, 6, 8, 9, 10, 11].map(grey));
}

#[test]
fn a_very_high_frame_rate_keeps_the_duration() {
    let frames: Vec<_> = (0..240).map(grey).collect();

    let decoded = decode(&encode(4, 4, (240, 1), &frames));

    assert_eq!(delays(&decoded).iter().sum::<u16>(), 100);
}

#[test]
fn a_change_left_out_for_timing_appears_with_the_next_frame() {
    let decoded = decode(&encode(
        4,
        4,
        (100, 1),
        &[grey(1), grey(2), grey(2), grey(2)],
    ));

    assert_eq!(delays(&decoded), [2, 2]);
    assert_eq!(decoded.shown[1].canvas, grey(2));
}

#[test]
fn a_delay_longer_than_one_image_can_hold_is_continued() {
    // One frame every 1000 seconds.
    let decoded = decode(&encode(4, 4, (1, 1000), &[grey(9)]));

    let total: u32 = delays(&decoded).into_iter().map(u32::from).sum();
    assert_eq!(total, 100_000);
    assert!(decoded.shown.iter().all(|shown| shown.canvas == grey(9)));
}

#[test]
fn the_animation_loops_forever() {
    let decoded = decode(&encode(4, 4, (25, 1), &[grey(1), grey(2)]));

    assert!(matches!(decoded.repeat, gif::Repeat::Infinite));
}

#[test]
fn sizes_and_rates_that_a_gif_cannot_hold_are_refused() {
    for (width, height) in [(0, 4), (4, 0), (65_536, 4), (4, 70_000)] {
        let result = GifEncoder::new(Vec::new(), width, height, 25, 1);
        assert!(
            matches!(result, Err(GifError::Dimensions { .. })),
            "{width}x{height}"
        );
    }
    for (num, den) in [(0, 1), (25, 0)] {
        let result = GifEncoder::new(Vec::new(), 4, 4, num, den);
        assert!(
            matches!(result, Err(GifError::FrameRate { .. })),
            "{num}/{den}"
        );
    }
}

#[test]
fn a_frame_of_the_wrong_length_is_refused() {
    let mut encoder = GifEncoder::new(Vec::new(), 4, 4, 25, 1).unwrap();

    let result = encoder.write_frame(&[0; 60]);

    assert!(matches!(
        result,
        Err(GifError::FrameLength {
            expected: 64,
            actual: 60
        })
    ));
}

#[test]
fn an_animation_without_frames_is_refused() {
    let encoder = GifEncoder::new(Vec::new(), 4, 4, 25, 1).unwrap();

    assert!(matches!(encoder.finish(), Err(GifError::NoFrames)));
}

#[test]
fn a_change_of_one_level_is_not_stored() {
    let decoded = decode(&encode(4, 4, (10, 1), &[level(100), level(101)]));

    assert_eq!(delays(&decoded), [20]);
    assert_eq!(decoded.shown[0].canvas, level(100));
}

#[test]
fn a_slow_fade_beside_a_moving_pixel_never_drifts_further_than_one_level() {
    // The blinking pixel makes every frame an image, while the rest fades too slowly to be
    // stored each time.
    let frames: Vec<_> = (100u8..=110)
        .map(|fade| {
            frame(4, 4, |i| match i {
                0 => [if fade % 2 == 0 { 0 } else { 255 }; 3],
                _ => [fade; 3],
            })
        })
        .collect();

    let decoded = decode(&encode(4, 4, (10, 1), &frames));

    assert_eq!(decoded.shown.len(), frames.len());
    for (shown, source) in decoded.shown.iter().zip(&frames) {
        let drift = shown
            .canvas
            .iter()
            .zip(source)
            .map(|(&a, &b)| a.abs_diff(b));
        assert!(drift.max() <= Some(1), "{:?}", shown.canvas);
    }
}

/// How far each pixel of `shown` is from `source` in its worst channel, above one level.
fn wrong_pixels(shown: &[u8], source: &[u8]) -> usize {
    shown
        .chunks(4)
        .zip(source.chunks(4))
        .filter(|(shown, source)| (0..3).any(|c| shown[c].abs_diff(source[c]) > 1))
        .count()
}

#[test]
fn a_flat_frame_after_a_colourful_one_has_no_remnants() {
    // Some pixels of the ramps already have the card's colour, but were only approximated.
    let card = frame(256, 256, |_| [100, 100, 128]);

    let decoded = decode(&encode(256, 256, (25, 1), &[ramps(), card.clone()]));

    assert_eq!(wrong_pixels(&decoded.shown[1].canvas, &card), 0);
}

#[test]
fn a_remnant_outside_the_changed_rectangle_is_redrawn() {
    // A small patch changes to a colour that one far pixel, at (122, 101), already has but was
    // only approximated.
    let second = frame(256, 256, |i| {
        let (x, y) = (i % 256, i / 256);
        if x < 4 && y < 4 {
            [122, 101, 128]
        } else {
            [x as u8, y as u8, 128]
        }
    });

    let decoded = decode(&encode(256, 256, (25, 1), &[ramps(), second.clone()]));

    let at = (101 * 256 + 122) * 4;
    assert_eq!(
        wrong_pixels(&decoded.shown[1].canvas[at..at + 4], &second[at..at + 4]),
        0
    );
}

#[test]
fn a_pixel_left_behind_in_a_frame_of_few_colours_is_drawn_exactly() {
    // One pixel keeps its colour from the ramps; its colour appears nowhere else.
    let second = frame(256, 256, |i| {
        if i == 100 * 256 + 100 {
            [100, 100, 128]
        } else {
            [200, 10, 10]
        }
    });

    let decoded = decode(&encode(256, 256, (25, 1), &[ramps(), second.clone()]));

    assert_eq!(wrong_pixels(&decoded.shown[1].canvas, &second), 0);
}

#[test]
fn a_slow_fade_of_a_colourful_frame_is_followed() {
    // Blue rises one level per frame under ramps that have to be quantized. The first pixel
    // blinks, so that every frame stores an image.
    let frames: Vec<_> = (128u8..=136)
        .map(|blue| {
            frame(64, 64, |i| match i {
                0 => [255 * (blue % 2), 0, 0],
                _ => [(i % 64 * 4) as u8, (i / 64 * 4) as u8, blue],
            })
        })
        .collect();

    let decoded = decode(&encode(64, 64, (10, 1), &frames));

    let last = decoded.shown.last().unwrap();
    let off = last
        .canvas
        .chunks(4)
        .skip(1)
        .filter(|pixel| pixel[2].abs_diff(136) > 1)
        .count();
    assert_eq!(off, 0);
}

#[test]
fn approximated_colours_are_corrected_once_few_enough_remain() {
    // 300 well-separated colours, so 45 palette entries have to stand for two of them.
    let blocks = |blue: u8| {
        frame(80, 60, |i| {
            let (column, row) = (i % 80 / 4, i / 80 / 4);
            [10 + 12 * column as u8, 10 + 16 * row as u8, blue]
        })
    };
    // The last step of a fade: within the tolerance of the frame before.
    let (first, second) = (blocks(100), blocks(101));

    let decoded = decode(&encode(80, 60, (10, 1), &[first, second.clone()]));

    assert_eq!(
        wrong_pixels(&decoded.shown.last().unwrap().canvas, &second),
        0
    );
}
