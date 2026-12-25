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

## Groups

```rhai
out.group(child, x, y, scale, degrees, opacity);
```

The child is scaled, then turned, both around its own `0.0, 0.0`, and then that point is moved to `x, y`. To scale or turn something around its centre, draw it around `0.0, 0.0`:

```rhai
fn render(ctx, props) {
    let out = scene();
    let card = scene();
    card.round_rect(-150.0, -90.0, 300.0, 180.0, "#f59e0b", 24.0);
    out.group(card, 960.0, 540.0, 0.5, 12.0, 1.0); // half size, turned, centred on (960, 540)
    out
}
```

Groups can be nested. The inner group's transform applies first, and its `x, y` are in the outer group's coordinates.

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
out.text_fonts(x, y, content, font_size, color, fonts); // fonts: ordered fallback array
out.text_box(x, y, width, height, content, font_size, min_font_size, max_lines, color, font, align);
```

`font` is a file path string, `fonts` is an array of file path strings (the first font that has a glyph for each character is used), and `""` or `[]` in `text_box` means the default font chain. `align` is `"start"`, `"center"` or `"end"`.

Font fallback chains work anywhere a font is accepted:

```rhai
let fonts = ["fonts/NotoSans-Regular.ttf", "fonts/NotoSansKR-Regular.ttf"];
out.text_fonts(40.0, 120.0, "Hello 한글", 48.0, "#ffffff", fonts);
out.text(40.0, 180.0, "Hello 한글", 48.0, "#ffffff", #{ font: fonts });
out.text_box(40.0, 220.0, 600.0, 80.0, "Hello 한글", 40.0, 20.0, 2,
    "#ffffff", fonts, "left");
let m = measure_text("Hello 한글", 40.0, fonts);
```

`text_box` also accepts `#{ font: fonts }` in its style map, which overrides the positional font argument when both are present.

### Weight and width

The built-in typeface comes in every weight from `100` to `900` (`400` is regular, `700` is bold) and in widths from `60` to `140` percent:

```rhai
out.text(40.0, 120.0, "Heavy 굵게", 64.0, "#ffffff", #{ weight: 850 });
let narrow = typeface(#{ width: 80 });              // follows the weight of the text
let light = typeface(#{ weight: 250, width: 120 }); // always this weight
out.text(40.0, 200.0, "Narrow", 64.0, "#ffffff", #{ font: narrow, bold: true });
out.text_box(40.0, 240.0, 600.0, 80.0, "Light", 40.0, 20.0, 2, "#ffffff", light, "start");
```

`typeface` returns a font source that works wherever a font path does. A character takes the same room in every weight, so text keeps its size and line breaks when only its weight changes. Fonts loaded from files have one weight; above `400` they are thickened by a few pixels instead.

To use the typeface in other programs, write it to a TrueType file:

```bash
rust-motion font build --weight 700 --width 90 --name "My Font" --output MyFont.ttf
```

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
| `weight` | `400` | `text` only; `100` to `900` |
| `bold` | `false` | `text` only; the same as `weight: 700` |
| `font` | default font | `text` and `text_box`; a font file path or an array of fallback paths |

Setting any `stroke_*` key turns the outline on, and any `shadow_*` key turns the shadow on. Unknown keys are errors. Emoji are not outlined. The GPU backend renders shadowed text on the CPU.

### Measuring text

`measure_text(content, font_size)` or `measure_text(content, font_size, fonts)` returns `#{ width, height, ascent, descent }` for one line. `fonts` is a path string or an array of fallback paths. To put a box behind a line whose baseline is at `y`:

```rhai
let m = measure_text(label, 40.0);
out.rect(x, y - m.ascent, m.width, m.height, "#000000");
out.text(x, y, label, 40.0, "#ffffff");
```

### Korean, Japanese and Chinese text

Korean text needs no font file. Rust Motion draws its own typefaces: Rust Motion Sans, the default font, has Latin, Greek and Cyrillic letters, digits and punctuation, and Rust Motion Hangul has every Hangul syllable and letter and these symbols: `← ↑ → ↓ ■ □ ▲ △ ▶ ▼ ▽ ◀ ◆ ◇ ○ ● ☆ ♪ ✓ ✔ ✕ ✗ ✘`. The Hangul typeface steps in when no loaded font has a character. Both have a plain geometric design with [adjustable weight and width](#weight-and-width); choose your own fonts for any other look.

The built-in typefaces have no Japanese, Chinese or Arabic characters, so such text renders as empty boxes and a warning is logged. To draw it, or to use your own Korean font, supply a fallback chain, either per call (`text_fonts`, an array in `text_font`'s style map / `text_box` / `measure_text`, or the `font:` key of a style map) or for the whole render with the `RUST_MOTION_FONT_PATH` environment variable.

`RUST_MOTION_FONT_PATH` accepts one font path or a separator-separated list of fallback fonts: `:` on Unix-like systems and `;` on Windows (`:` and `;` are both accepted where a Windows drive letter is not involved). For example:

```bash
RUST_MOTION_FONT_PATH="fonts/NotoSans-Regular.ttf:fonts/NotoSansKR-Regular.ttf" \
  rust-motion render --script captions.rhai --output captions.mp4
```

The list is an ordered fallback chain: each grapheme is shaped with the first font in the chain that has a glyph for it, so a Latin body font and a CJK or symbols font can be combined. Per-call font arrays are prepended to the default chain (the env list, system opt-in, or the built-in font). If every `RUST_MOTION_FONT_PATH` entry fails to load, loading falls back to the system-font opt-in and then the built-in font.

Font files may be `.ttf`, `.otf`, `.ttc`, `.woff` or `.woff2` up to 128 MiB (the limit applies both to the file and to decoded WOFF/WOFF2 data); a `.ttc` collection uses its first face, and WOFF/WOFF2 collections are rejected. WOFF 1.0 tables are decompressed with `flate2` and WOFF 2.0 is decoded to SFNT before shaping. A script can read fonts only inside the sandbox, which is the script's directory by default; every file in a font chain is checked. To use a system font, copy it next to the script or allow its directory:

```bash
rust-motion render --script captions.rhai --sandbox-root . --sandbox-root /System/Library/Fonts
```

Large fonts can be reduced to the characters that a video uses, which makes them small enough to keep next to the script (see [`font convert`](cli.md#310-font)):

```bash
rust-motion font convert NotoSansKR-Regular.otf --text-file captions.rhai --output fonts/captions.ttf
```

## Math

Besides Rhai's standard functions (`floor`, `ceiling`, `round`, `abs`, `min`, `max`, `sqrt`, `sin`, `cos`, `atan`, `PI()`, `**` and the rest), the engine adds `ceil`, `pow`, `atan2`, and `floor`/`ceil`/`round` on integers, along with `clamp`, `interpolate`, `spring` and `random`.

`floor`, `ceil` and `round` return a float when given a float. Use `.to_int()` when a count is needed.
