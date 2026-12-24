---
name: rust-motion
description: Make videos, animated graphics and still images from code with the rust-motion command. Use when asked to create or edit a programmatic video, motion graphic, title card, caption video, animated chart or social clip, or to make or convert a font file for one.
---

# Rust Motion

`rust-motion` renders a script to a video or an image. It needs no browser, no FFmpeg and no font files. A script is a [Rhai](https://rhai.rs) function that returns the picture for one frame; the engine calls it for every frame.

## Workflow

1. Write the script and, if the content varies, a props file.
2. Check the syntax with `validate`. It does not run the script, so it cannot find misspelled functions.
3. Render single frames to PNG and **look at them**: one near the start, one in the middle and one near the end. Fix overlaps, clipped text and empty areas now.
4. Render the video and check it with `probe`.

```bash
rust-motion validate --script video.rhai --props props.json
rust-motion render --script video.rhai --props props.json --codec png --frame-start 45 --frame-end 45 -o frame.png
rust-motion render --script video.rhai --props props.json --fps 30 --duration 90 -o video.mp4
rust-motion probe video.mp4
```

`--duration` is in **frames**: 90 frames at 30 fps are 3 seconds. The defaults are 1920×1080, 30 fps and 150 frames; change the size with `--width` and `--height`. Use the same size, `--fps` and `--duration` for test frames and the video, because the script sees them.

Add `--json` for output that is easy to parse. Exit codes: `0` success, `1` the render failed, `2` wrong arguments, `3` a missing optional tool, `4` invalid input, `5` a timeout.

## A complete script

`video.rhai`:

```rhai
// Progress from 0 to 1 while `t` goes through `length` seconds from `start`, slowing at the end.
fn ease(t, start, length) {
    let left = 1.0 - clamp((t - start) / length, 0.0, 1.0);
    1.0 - left * left * left
}

fn render(ctx, props) {
    let w = ctx.width.to_float();
    let h = ctx.height.to_float();
    let t = ctx.time;
    let out = scene();
    out.linear_gradient(0.0, 0.0, w, h, 120.0, "#0b1020", "#1d2b53");

    // A title that slides up into place, centred by its measured width.
    let title = props.title ?? "Hello";
    let size = h * 0.1;
    let shown = ease(t, 0.2, 0.7);
    let line = measure_text(title, size);
    let x = (w - line.width) / 2.0;
    let y = h * 0.45 + (1.0 - shown) * 60.0;
    let layer = scene();
    layer.text(x, y, title, size, "#ffffff", #{ weight: 800 });
    out.group(layer, 0.0, 0.0, 1.0, 0.0, shown); // the last argument is the opacity

    // One bar for each value, one after the other.
    let bars = props.values ?? [3, 5, 8];
    let gap = w * 0.02;
    let bar = (w * 0.5 - gap * (bars.len() - 1).to_float()) / bars.len().to_float();
    for i in 0..bars.len() {
        let height = bars[i].to_float() * h * 0.03 * ease(t, 0.6 + 0.15 * i.to_float(), 0.6);
        let left = w * 0.25 + i.to_float() * (bar + gap);
        out.round_rect(left, h * 0.88 - height, bar, height, "#38bdf8", 8.0);
    }
    out
}
```

`props.json`:

```json
{ "title": "올해의 성장", "values": [3, 5, 8, 10] }
```

## Rules that prevent most errors

- **Coordinates and sizes are floats.** `out.rect(0, 0, 10, 10, "#fff")` fails with "Function not found"; write `0.0`, and convert whole numbers with `.to_float()`.
- Compute positions from `ctx.width` and `ctx.height`, and movement from `ctx.time` (seconds) or `ctx.frame`. A frame must depend only on `ctx` and `props`: frames render in parallel and nothing carries over from one to the next.
- `x, y` of `text` is the **left end of the baseline**, not the top corner. Centre and wrap with `measure_text` or `text_box`.
- Colours are `"#rrggbb"` or `"#rrggbbaa"`.
- Later drawings cover earlier ones.
- Functions receive copies. A helper that draws must use `this` and be called as `out.helper(...)`, or return its own `scene()`.
- `interpolate` stops at the ends of its range.
- `random(seed)` always gives the same number for the same seed. Use a different seed for each item, not for each frame.
- Files are read only from the folder of the script. Allow another folder with `--sandbox-root`.

`ctx` has `frame`, `time`, `fps`, `width`, `height`, `duration` (frames) and `progress` (`0.0` to `1.0`).

## Drawing

```text
rect(x, y, w, h, fill)                               round_rect(x, y, w, h, fill, radius)
rect_stroke(x, y, w, h, fill, stroke, line, radius)  circle(cx, cy, radius, fill)
circle_stroke(cx, cy, radius, fill, stroke, line)    linear_gradient(x, y, w, h, degrees, from, to)
path(svg_path, fill, stroke, line, opacity)          absolute commands only: M L H V C Q A Z
image(x, y, w, h, file, fit, opacity)                fit: "cover", "contain" or "fill"
video(x, y, w, h, file, seconds, fit, opacity)       pass ctx.time to play it
audio(file, volume)                                  call it on every frame
group(child_scene, x, y, scale, degrees, opacity)
```

Numbers: `interpolate(value, in_start, in_end, out_start, out_end)`, `spring(frame, fps)` (0 to 1 with a small bounce), `clamp(value, low, high)`, `interpolate_colors(from, to, amount)`, `random(seed)`.

`group` moves its child first, and then scales and turns it around the corner of the frame. To scale or turn something around its own centre, draw it around `0.0, 0.0` and place it with this helper. Do not put a scaled or turned group inside another one.

```rhai
fn place(child, cx, cy, scale, degrees, opacity) {
    let turn = degrees * PI() / 180.0;
    let x = (cx * cos(turn) + cy * sin(turn)) / scale;
    let y = (cy * cos(turn) - cx * sin(turn)) / scale;
    this.group(child, x, y, scale, degrees, opacity);
}

fn render(ctx, props) {
    let out = scene();
    let card = scene();
    card.round_rect(-150.0, -90.0, 300.0, 180.0, "#f59e0b", 24.0);
    let size = 0.2 + 0.8 * spring(ctx.frame.to_float(), ctx.fps);
    out.place(card, 960.0, 540.0, size, 12.0, 1.0);
    out
}
```

## Text and fonts

The built-in typeface has Latin, Greek, Cyrillic and Hangul in weights from 100 to 900 and widths from 60 to 140 percent:

```rhai
fn render(ctx, props) {
    let out = scene();
    out.rect(0.0, 0.0, 1920.0, 1080.0, "#101418");
    out.text(120.0, 200.0, "굵은 제목 Bold", 96.0, "#ffffff", #{ weight: 850 });
    let narrow = typeface(#{ width: 80 });
    out.text(120.0, 320.0, "Narrow 좁게", 72.0, "#9fb3c8", #{ font: narrow });
    // x, y, width, height, text, size, smallest size, most lines, colour, font, alignment
    out.text_box(120.0, 400.0, 900.0, 300.0, "Long text wraps and shrinks to fit its box.",
        64.0, 32.0, 3, "#ffffff", "", "start");
    // A caption that stays readable on any picture.
    out.text(120.0, 900.0, "자막 Caption", 64.0, "#ffffff", #{ weight: 700, stroke_width: 6, shadow_y: 4 });
    out
}
```

It has no Chinese, Japanese or Arabic characters and draws empty boxes for them. For those, or for another look, use a font file next to the script: `#{ font: "MyFont.ttf" }`, or an array of files to try in order. Make large fonts small by keeping only the characters in the script and the props:

```bash
rust-motion font convert input.otf --text-file video.rhai --text-file props.json -o MyFont.ttf
```

This reads `.ttf`, `.otf`, `.ttc`, `.woff` and `.woff2`. Convert again when the text changes, and make sure that the licence of the font allows it. To save the built-in typeface as a font file:

```bash
rust-motion font build --weight 700 --width 90 --name Heading -o Heading.ttf
```

## When something goes wrong

| Problem | Cause |
| --- | --- |
| `Function not found: rect (Scene, i64, ...)` | Whole numbers where floats are needed |
| `Function not found: name (...)` | A misspelled name or a wrong number of arguments; the message lists the types that were passed |
| `Invalid frame range` | `--frame-end` is not less than `--duration` |
| Empty boxes instead of letters | No font has the character |
| Nothing is visible | Coordinates outside the frame, opacity `0.0`, or a later drawing covers it |
| `ffmpeg` in the message | The codec needs a build with FFmpeg. `h264` (the default), `hevc` and image formats do not |

`rust-motion doctor` checks the installation. The full reference is at <https://github.com/rust-motion/rust-motion/blob/main/docs/user-guide/rhai.md>.
