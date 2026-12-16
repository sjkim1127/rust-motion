# Rhai script reference

A script defines `render(ctx, props)` and returns a `scene()`.

`ctx` has `frame`, `time` (seconds), `fps`, `width`, `height`, `duration` (**frames**) and `progress` (`0.0`–`1.0`). Coordinates and sizes are pixels and take floats, so convert integers with `.to_float()`.

## Passing a scene to a function

Rhai passes function arguments **by value**. A helper that draws into an argument changes a copy, and the caller's scene stays the same:

```rhai
fn draw(out) { out.rect(0.0, 0.0, 10.0, 10.0, "#ff0000"); }  // no effect on the caller
```

Call the helper as a method and draw on `this`, which is the caller's scene:

```rhai
fn badge(label) {
    this.round_rect(20.0, 20.0, 200.0, 60.0, "#222222", 8.0);
    this.text(32.0, 60.0, label, 28.0, "#ffffff");
}

fn render(ctx, props) {
    let out = scene();
    out.badge("Hello");
    out
}
```

A helper can also build and return its own `scene()`, which the caller attaches with `group(...)`.

## Audio and video time

Every media time is in **seconds**, not frames. Convert a frame number with `frame.to_float() / ctx.fps`.

```rhai
out.audio(src, start_from, timeline_start, duration, volume, playback_rate, looped);
```

| Argument | Unit | Meaning |
| --- | --- | --- |
| `src` | path | Audio file, or a video file with an audio stream |
| `start_from` | seconds | Offset into the source |
| `timeline_start` | seconds | When the sound starts in the composition. A track with `0.0` that the script first adds on a later frame starts at that frame |
| `duration` | seconds | How long it plays. `0.0` means no limit |
| `volume` | `0.0`–`1.0` | Linear gain |
| `playback_rate` | `0.5`–`2.0` | Speed |
| `looped` | bool | Repeat a source shorter than `duration` |

`audio(src, volume)` plays the whole source from the start. `audio_ducked(src, volume, keyframes)` takes `[time, volume]` pairs, with `time` in seconds on the composition timeline.

In `video(x, y, w, h, src, time, fit, opacity)`, `time` is the position in the source in seconds. Pass `ctx.time` to play it at normal speed.

## Text

```rhai
out.text(x, y, content, font_size, color);             // x, y: start of the baseline
out.text_bold(x, y, content, font_size, color);
out.text_font(x, y, content, font_size, color, font);
out.text_box(x, y, width, height, content, font_size, min_font_size, max_lines, color, font, align);
```

`font` is a file path, and `""` in `text_box` means the default font. `align` is `"start"`, `"center"` or `"end"`.

### Outline and shadow

`text` and `text_box` take an optional style map as their last argument:

```rhai
out.text(40.0, 120.0, "Caption", 64.0, "#ffffff", #{ stroke_width: 4, shadow_y: 6, shadow_blur: 3 });
```

| Key | Default | Meaning |
| --- | --- | --- |
| `stroke_width` | `2` | Visible outline width in pixels |
| `stroke_color` | black | Outline color |
| `shadow_x`, `shadow_y` | `2` | Shadow offset in pixels |
| `shadow_blur` | `0` | Blur sigma, up to `100` |
| `shadow_color` | black | Shadow color; `#rrggbbaa` sets its strength |
| `bold` | `false` | `text` only |
| `font` | default font | `text` only; a font file path |

Setting any `stroke_*` key turns the outline on, and any `shadow_*` key turns the shadow on. Unknown keys are errors. Emoji are not outlined. The GPU backend renders shadowed text on the CPU.

### Measuring text

`measure_text(content, font_size)` or `measure_text(content, font_size, font)` returns `#{ width, height, ascent, descent }` for one line. To put a box behind a line whose baseline is at `y`:

```rhai
let m = measure_text(label, 40.0);
out.rect(x, y - m.ascent, m.width, m.height, "#000000");
out.text(x, y, label, 40.0, "#ffffff");
```

### Korean, Japanese and Chinese text

The bundled default font (Noto Sans) has no CJK glyphs, so such text renders as empty boxes and a warning is logged. Supply a font, either per call (`text_font`, `text_box`, or `font:` in a style map) or for the whole render with the `RUST_MOTION_FONT_PATH` environment variable.

Font files may be `.ttf`, `.otf` or `.ttc` up to 128 MiB; a `.ttc` collection uses its first face. A script can read fonts only inside the sandbox, which is the script's directory by default. To use a system font, copy it next to the script or allow its directory:

```bash
rust-motion render --script captions.rhai --sandbox-root . --sandbox-root /System/Library/Fonts
```

## Math

Besides Rhai's standard functions (`floor`, `ceiling`, `round`, `abs`, `min`, `max`, `sqrt`, `sin`, `cos`, `atan`, `PI()`, `**` and the rest), the engine adds `ceil`, `pow`, `atan2`, and `floor`/`ceil`/`round` on integers, along with `clamp`, `interpolate`, `spring` and `random`.

`floor`, `ceil` and `round` return a float when given a float. Use `.to_int()` when a count is needed.
