// Fission (https://github.com/fission-systems/Fission) product demo,
// rendered natively with Rust Motion from this single Rhai script.
//
// Designed for 1920x1080 at 60 fps; render with:
//
//   rust-motion render --script fission_demo.rhai \
//     --width 1920 --height 1080 --fps 60 --duration 2040 \
//     --codec h264 --crf 18 --output fission_demo_1080p.mp4
//
// Every line shown in the terminal panes is the verbatim output captured from
// fission_cli on the small x86-64 ELF sample `inventory` (see captures/ in
// this folder). Colours are added by this script; no text is rewritten.

// ------------------------------------------------------------------ colours

fn hexv(ch) {
    let code = ch.to_int();
    if code >= 48 && code <= 57 { return code - 48; }
    if code >= 65 && code <= 70 { return code - 55; }
    if code >= 97 && code <= 102 { return code - 87; }
    0
}

fn hex2(v) {
    let n = v.to_int();
    if n < 0 { n = 0; }
    if n > 255 { n = 255; }
    let h = to_hex(n);
    if h.len() < 2 { h = "0" + h; }
    h
}

fn chan(c, idx) {
    let chars = c.to_chars();
    hexv(chars[idx * 2 + 1]) * 16 + hexv(chars[idx * 2 + 2])
}

fn mix_hex(c1, c2, t) {
    let tt = clamp(t, 0.0, 1.0);
    let r = (chan(c1, 0).to_float() + (chan(c2, 0) - chan(c1, 0)).to_float() * tt).round().to_int();
    let g = (chan(c1, 1).to_float() + (chan(c2, 1) - chan(c1, 1)).to_float() * tt).round().to_int();
    let b = (chan(c1, 2).to_float() + (chan(c2, 2) - chan(c1, 2)).to_float() * tt).round().to_int();
    "#" + hex2(r) + hex2(g) + hex2(b)
}

fn rgba(c, a) {
    c + hex2((clamp(a, 0.0, 1.0) * 255.0).round())
}

fn brand_at(t) {
    let pal = "#159cff#189aff#1b99fe#1e97fe#2195fe#2494fe#2792fd#2a90fd#2d8ffd#308dfc#338bfc#368afc#3888fc#3b86fb#3f85fb#4381fb#467efa#4a7afa#4e77f9#5273f9#5670f9#5a6cf8#5e69f8#6265f7#6662f7#6a5ef7#6e5bf6#7358f5#7a56f2#8054f0#8752ed#8d50ea#944ee8#9a4ce5#a049e3#a747e0#ad45de#b443db#ba41d9#c13fd6#c543cb#ca47bf#ce4cb3#d350a7#d7549a#dc588e#e05d82#e56176#e9656a#ed695e#f26e52#f67246#fb763a#ff7a2f#ff7f2d#ff832b#ff8829#ff8d27#ff9125#ff9624#ff9a22#ff9f20#ffa31e#ffa81c";
    let i = (clamp(t, 0.0, 1.0) * 63.0).round().to_int();
    pal.sub_string(i * 7, 7)
}

// ------------------------------------------------------------------ timing

fn seg(t, start, dur) {
    if dur <= 0.0001 { return if t >= start { 1.0 } else { 0.0 }; }
    clamp((t - start) / dur, 0.0, 1.0)
}

fn ease_out(x) {
    let u = 1.0 - clamp(x, 0.0, 1.0);
    1.0 - u * u * u
}

fn ease_in(x) {
    let u = clamp(x, 0.0, 1.0);
    u * u * u
}

fn ease_in_out(x) {
    let u = clamp(x, 0.0, 1.0);
    if u < 0.5 {
        4.0 * u * u * u
    } else {
        let v = -2.0 * u + 2.0;
        1.0 - v * v * v / 2.0
    }
}

fn pop(t, start, fps, damping, stiffness) {
    if t <= start { return 0.0; }
    spring((t - start) * fps, fps, damping, 1.0, stiffness)
}

fn fmax(a, b) { if a > b { a } else { b } }
fn fmin(a, b) { if a < b { a } else { b } }

// ------------------------------------------------------------------ primitives

// A round-capped thick line segment, drawn with plain world-space nodes (a quad
// plus two end circles) so it needs no transform group.
fn capsule(x1, y1, x2, y2, thick, color) {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len = sqrt(dx * dx + dy * dy);
    if len <= 0.01 { return; }
    let nx = -dy / len * thick / 2.0;
    let ny = dx / len * thick / 2.0;
    let d = "M " + (x1 + nx) + " " + (y1 + ny)
        + " L " + (x2 + nx) + " " + (y2 + ny)
        + " L " + (x2 - nx) + " " + (y2 - ny)
        + " L " + (x1 - nx) + " " + (y1 - ny) + " Z";
    this.path(d, color, "", 0.0, 1.0);
    this.circle(x1, y1, thick / 2.0, color);
    this.circle(x2, y2, thick / 2.0, color);
}

// Attach a scene layer to the root with fade/slide envelope.
fn layer_attach(layer, lt, dur) {
    let fi = ease_out(seg(lt, 0.0, 0.34));
    let fo = 1.0 - ease_in(seg(lt, dur - 0.30, 0.30));
    let a = clamp(fmin(fi, fo), 0.0, 1.0);
    if a <= 0.001 { return; }
    let dy = 24.0 * (1.0 - fi) - 16.0 * (1.0 - fo);
    this.group(layer, 0.0, dy, 1.0, 0.0, a);
}

// ------------------------------------------------------------------ background

fn paint_bg(t, fps) {
    // Static gradient, grid and radial glows are baked once into background.png
    // (see bake_background.rhai) and blitted 1:1 through the image cache; only
    // the cheap drifting dust is drawn per frame.
    this.image(0.0, 0.0, 1920.0, 1080.0, "background.png", "fill", 1.0);
    let dust = [
        [146.3, 221.2, 14.2, 2.39, 0.137, 3.12],
        [915.0, 666.5, 7.8, 2.9, 0.06, 3.16],
        [592.2, 1078.1, 12.3, 2.93, 0.058, 4.13],
        [827.9, 471.4, 8.8, 2.35, 0.067, 2.75],
        [371.1, 750.3, 18.3, 2.56, 0.123, 0.34],
        [199.7, 248.9, 9.8, 2.19, 0.127, 0.64],
        [1577.8, 48.4, 7.7, 2.03, 0.07, 5.16],
        [1770.1, 150.0, 7.2, 1.51, 0.141, 2.8],
        [854.4, 894.9, 13.1, 1.94, 0.074, 3.35],
        [13.5, 426.4, 15.9, 2.54, 0.081, 0.89],
        [383.9, 659.3, 13.6, 2.58, 0.138, 0.06],
        [990.8, 120.0, 16.7, 1.53, 0.127, 1.4],
        [1124.2, 525.5, 13.1, 1.68, 0.136, 5.54],
        [969.4, 1043.8, 13.0, 1.42, 0.075, 5.47],
        [1828.5, 194.6, 15.6, 1.7, 0.123, 2.85],
        [1912.4, 443.7, 8.2, 1.34, 0.076, 1.09],
        [1096.4, 741.1, 14.0, 1.58, 0.137, 1.24],
        [1013.4, 379.7, 9.2, 2.3, 0.107, 1.61],
        [564.4, 934.9, 16.5, 2.51, 0.12, 5.54],
        [409.1, 1012.7, 13.0, 1.98, 0.087, 5.97],
        [1033.1, 11.3, 11.6, 1.72, 0.099, 1.29],
        [1228.2, 927.5, 14.1, 2.99, 0.118, 1.17],
        [1411.4, 561.6, 13.1, 2.77, 0.09, 2.87],
        [556.2, 727.8, 9.0, 2.77, 0.111, 2.46]
    ];
    for d in dust {
        let y = ((d[1] - t * d[2]) % 1080.0 + 1080.0) % 1080.0;
        let tw = 0.55 + 0.45 * sin(t * 0.7 + d[5]);
        this.circle(d[0], y, d[3], rgba("#C8D4F2", d[4] * tw));
    }
}

fn paint_footer(t, dur_frames, progress) {
    let a = clamp(seg(t, 0.25, 0.7), 0.0, 1.0) * 0.85;
    this.rect(96.0, 1032.0, 1728.0, 1.0, rgba("#94A3D6", 0.12 * a));
    this.text_font(96.0, 1057.0, "fission-systems/Fission  ·  fission_cli demo", 19.0, rgba("#7C87A6", a), "fonts/JetBrainsMono-400.ttf");
    let right = "rendered natively with Rust Motion";
    let rw = right.len().to_float() * 11.4;
    this.text_font(1824.0 - rw, 1057.0, right, 19.0, rgba("#7C87A6", a), "fonts/JetBrainsMono-400.ttf");

    // Whole-clip progress bar along the very bottom edge
    this.rect(0.0, 1073.0, 1920.0, 7.0, rgba("#94A3D6", 0.09));
    let pw = 1920.0 * clamp(progress, 0.0, 1.0);
    if pw > 0.5 {
        this.rect(0.0, 1073.0, pw, 7.0, rgba(brand_at(clamp(progress, 0.0, 1.0)), 0.9));
        this.circle(pw, 1076.5, 6.0, rgba("#F4F6FC", 0.35));
        this.circle(pw, 1076.5, 3.0, rgba("#F4F6FC", 0.9));
    }
}

// ------------------------------------------------------------------ brand mark

fn mark_trace(x, y, s, x1, y1, x2, y2, prog, thick, alpha) {
    let e = clamp(prog, 0.0, 1.0);
    if e <= 0.0001 { return; }
    let pieces = 3;
    for i in 0..pieces {
        let a = i.to_float() / pieces.to_float();
        let b = (i + 1).to_float() / pieces.to_float();
        let sa = fmin(a * e, 1.0);
        let sb = fmin(b * e, 1.0);
        if sb > sa {
            let lax = x1 + (x2 - x1) * sa;
            let lay = y1 + (y2 - y1) * sa;
            let lbx = x1 + (x2 - x1) * sb;
            let lby = y1 + (y2 - y1) * sb;
            let mx = (lax + lbx) / 2.0;
            let my = (lay + lby) / 2.0;
            let g = clamp(((mx - 140.0) * 260.0 + (my - 452.0) * (-356.0)) / (260.0 * 260.0 + 356.0 * 356.0), 0.0, 1.0);
            this.capsule(x + lax * s, y + lay * s, x + lbx * s, y + lby * s, thick, rgba(brand_at(g), alpha));
        }
    }
}

// Draw the Fission mark at (x, y) with side `size`, in the caller's coordinate
// space, with the spine drawing in and the pads landing.
fn draw_mark(x, y, size, t, fps, delay, alpha) {
    let s = size / 512.0;
    let lt = t - delay;
    if lt <= 0.0 { return; }

    // White squircle tile, springing in around its centre.
    let tile_p = pop(lt, 0.0, fps, 14.0, 130.0);
    if tile_p > 0.001 {
        let cx = x + 256.0 * s;
        let cy = y + 256.0 * s;
        let half = 220.0 * s * tile_p;
        let rad = fmin(104.0 * s * tile_p, half);
        // soft shadow
        for i in 0..3 {
            let off = (10.0 + 6.0 * i.to_float()) * s;
            let ex = (6.0 + 4.0 * i.to_float()) * s;
            this.round_rect(cx - half - ex, cy - half + off, (half + ex) * 2.0, (half + ex) * 2.0, rgba("#02040A", (0.05 - 0.012 * i.to_float()) * alpha), rad + ex);
        }
        this.round_rect(cx - half, cy - half, half * 2.0, half * 2.0, rgba("#F6F8FC", alpha), rad);
        this.rect_stroke(cx - half, cy - half, half * 2.0, half * 2.0, "#00000000", rgba("#FFFFFF", 0.9 * alpha), 1.5, rad);
    }

    // Traces
    let thick = 32.0 * s;
    this.mark_trace(x, y, s, 146.0, 436.0, 146.0, 186.0, (lt - 0.08) / 0.26, thick, alpha);
    this.mark_trace(x, y, s, 146.0, 186.0, 194.0, 138.0, (lt - 0.32) / 0.14, thick, alpha);
    this.mark_trace(x, y, s, 194.0, 138.0, 346.0, 138.0, (lt - 0.44) / 0.18, thick, alpha);
    this.mark_trace(x, y, s, 146.0, 278.0, 194.0, 230.0, (lt - 0.42) / 0.12, thick, alpha);
    this.mark_trace(x, y, s, 194.0, 230.0, 310.0, 230.0, (lt - 0.52) / 0.14, thick, alpha);
    this.mark_trace(x, y, s, 146.0, 358.0, 194.0, 310.0, (lt - 0.58) / 0.12, thick, alpha);
    this.mark_trace(x, y, s, 194.0, 310.0, 274.0, 310.0, (lt - 0.68) / 0.14, thick, alpha);

    // Terminal pads
    let pads = [[370.0, 138.0, "#FFA81C", 0.55], [334.0, 230.0, "#C13FD6", 0.66], [298.0, 310.0, "#7B61FF", 0.77]];
    for pd in pads {
        let pp = pop(lt, pd[3], fps, 12.0, 160.0);
        if pp > 0.001 {
            let half = 32.0 * s * pp;
            let px = x + pd[0].to_float() * s;
            let py = y + pd[1].to_float() * s;
            this.round_rect(px - half, py - half, half * 2.0, half * 2.0, rgba(pd[2], alpha), fmin(17.0 * s * pp, half));
        }
    }
}

// ------------------------------------------------------------------ window chrome

fn window(x, y, w, h, title, accent, a) {
    // Single soft accent halo (one stroked ring instead of stacked full-window
    // shadow rects, which were pure overdraw under the body).
    this.rect_stroke(x - 9.0, y - 9.0, w + 18.0, h + 18.0, "#00000000", rgba(accent, 0.09 * a), 18.0, 29.0);
    this.round_rect(x, y, w, h, rgba("#0D1221", 0.965 * a), 20.0);
    // Title bar
    this.round_rect(x, y, w, 58.0, rgba("#151C30", a), 20.0);
    this.rect(x, y + 30.0, w, 28.0, rgba("#151C30", a));
    this.rect(x + 1.0, y + 58.0, w - 2.0, 1.5, rgba("#94A3D6", 0.16 * a));
    this.rect_stroke(x, y, w, h, "#00000000", rgba("#94A3D6", 0.21 * a), 1.5, 20.0);
    // Traffic lights
    let dots = ["#FF5F57", "#FEBC2E", "#28C840"];
    for i in 0..3 {
        this.circle(x + 36.0 + 28.0 * i.to_float(), y + 29.0, 8.5, rgba(dots[i], 0.9 * a));
    }
    // Title
    let tw = title.len().to_float() * 12.0;
    this.text_font(x + (w - tw) / 2.0, y + 36.5, title, 20.0, rgba("#7C87A6", a), "fonts/JetBrainsMono-400.ttf");
}

// ------------------------------------------------------------------ terminal

fn cmd_rows(cmd, adv, max_w) {
    let cpl = (max_w / adv).floor().to_int();
    if cpl < 8 { cpl = 8; }
    let first = cpl - 2;
    let n = cmd.len();
    if n <= first { return 1; }
    let rest = n - first;
    1 + ((rest + cpl - 1) / cpl)
}

// Shell prompt + typed command, wrapping at max_w (character cells for mono).
fn draw_cmd(x, y, cmd, typed, size, adv, line_h, max_w, alpha, cursor_on) {
    let cpl = (max_w / adv).floor().to_int();
    if cpl < 8 { cpl = 8; }
    let first_cap = cpl - 2;
    this.text_font(x, y, "$", size, rgba("#4FD1A5", alpha), "fonts/JetBrainsMono-700.ttf");

    let n = cmd.len();
    let start = 0;
    let row = 0;
    loop {
        let cap = if row == 0 { first_cap } else { cpl };
        let remaining = n - start;
        let chunk_len = if remaining < cap { remaining } else { cap };
        if chunk_len < 0 { chunk_len = 0; }
        let line_x = if row == 0 { x + 2.0 * adv } else { x };
        let line_y = y + row.to_float() * line_h;
        let vis = typed - start;
        if vis > chunk_len { vis = chunk_len; }
        if vis > 0 {
            this.text_font(line_x, line_y, cmd.sub_string(start, vis), size, rgba("#F4F6FC", alpha), "fonts/JetBrainsMono-400.ttf");
        }
        if cursor_on && ((typed >= start && typed < start + chunk_len) || (typed == n && start + chunk_len == n)) {
            let cx = line_x + vis.to_float() * adv;
            this.rect(cx + 1.0, line_y - size * 0.80, adv, size * 1.04, rgba("#F4F6FC", alpha * 0.9));
        }
        start += chunk_len;
        row += 1;
        if start >= n { break; }
        if row > 8 { break; }
    }
}

// Draw one pre-tokenised C line: each run is [start column, colour, text].
fn runs_line(runs, x, y, size, adv, alpha) {
    for r in runs {
        this.text_font(x + r[0].to_float() * adv, y, r[2], size, rgba(r[1], alpha), "fonts/JetBrainsMono-400.ttf");
    }
}

// One line of the pretty-printed JSON capture, token-coloured.
fn json_line(line, x, y, size, adv, alpha) {
    if line == "{" || line == "}" {
        this.text_font(x, y, line, size, rgba("#8F9BB8", alpha), "fonts/JetBrainsMono-400.ttf");
        return;
    }
    let ci = line.index_of(":");
    let prefix = line.sub_string(0, ci);
    this.text_font(x, y, prefix, size, rgba("#FFCB6B", alpha), "fonts/JetBrainsMono-400.ttf");
    let rest = line.sub_string(ci + 1, line.len() - ci - 1);
    let lead = 0;
    while lead < rest.len() && rest.sub_string(lead, 1) == " " { lead += 1; }
    this.text_font(x + ci.to_float() * adv, y, line.sub_string(ci, lead + 1), size, rgba("#8F9BB8", alpha), "fonts/JetBrainsMono-400.ttf");
    let val_all = rest.sub_string(lead, rest.len() - lead);
    let lastc = val_all.to_chars()[val_all.len() - 1];
    let has_comma = lastc == ',';
    let val = if has_comma { val_all.sub_string(0, val_all.len() - 1) } else { val_all };
    let vx = x + (ci + 1 + lead).to_float() * adv;
    if val == "true" || val == "false" || val == "null" {
        this.text_font(vx, y, val, size, rgba("#FF8FB1", alpha), "fonts/JetBrainsMono-700.ttf");
    } else if val.to_chars()[0] == '"' {
        this.text_font(vx, y, val, size, rgba("#C3E88D", alpha), "fonts/JetBrainsMono-400.ttf");
    } else {
        this.text_font(vx, y, val, size, rgba("#F78C6C", alpha), "fonts/JetBrainsMono-700.ttf");
    }
    if has_comma {
        this.text_font(x + (ci + 1 + lead + val.len()).to_float() * adv, y, ",", size, rgba("#8F9BB8", alpha), "fonts/JetBrainsMono-400.ttf");
    }
}

// Measured advance widths for the five fixed Inter-800 headings (size 49).
fn header_title_w(title) {
    if title == "Load any binary" { return 386.09; }
    if title == "Decompile to C" { return 364.65; }
    if title == "A versioned JSON contract" { return 655.59; }
    if title == "Check it against the machine code" { return 830.80; }
    if title == "One engine, the whole workflow" { return 777.71; }
    0.0
}

fn step_header(step, title, note, accent, lt, fps) {
    let p = pop(lt, 0.02, fps, 16.0, 150.0);
    let a = clamp(p * 1.5, 0.0, 1.0);
    if a <= 0.001 { return; }
    let dy = 16.0 * (1.0 - clamp(p, 0.0, 1.15));
    let y = 118.0 + dy;
    let x = 96.0;
    this.text_font(x, y, step, 30.0, rgba(accent, a), "fonts/JetBrainsMono-700.ttf");
    let sw = step.len().to_float() * 18.0;
    let tx = x + sw + 22.0;
    this.text_font(tx, y, title, 49.0, rgba("#F4F6FC", a), "fonts/Inter-800.ttf");
    let tw = header_title_w(title);
    if note != "" {
        this.text_font(tx + tw + 24.0, y, note, 27.0, rgba("#7C87A6", a), "fonts/Inter-400.ttf");
    }
}

// ------------------------------------------------------------------ scene: intro

fn scene_intro(lt, fps) {
    let s = scene();
    let size = 232.0;
    let ww = 532.91;
    let total = size + 44.0 + ww;
    let sx = 960.0 - total / 2.0;
    let my = 298.0;
    s.draw_mark(sx, my, size, lt, fps, 0.12, 1.0);

    let e = pop(lt, 0.42, fps, 16.0, 130.0);
    let a = clamp(e * 1.5, 0.0, 1.0);
    if a > 0.001 {
        let dx = -26.0 * (1.0 - clamp(e, 0.0, 1.15));
        let wx = sx + size + 44.0 + dx;
        s.text_font(wx, my + 162.0, "Fission", 150.0, rgba("#F4F6FC", a), "fonts/Inter-800.ttf");
        s.text_font(wx + 6.0, my + 214.0, "fission_cli · binary analysis toolkit", 28.0, rgba("#8E9AB8", a), "fonts/JetBrainsMono-400.ttf");
    }

    // Brand trace line under the lockup (31 colour steps read as continuous at 4 px tall)
    let le = ease_out(seg(lt, 0.85, 0.55));
    if le > 0.001 {
        let lw = 620.0 * le;
        let lx = 960.0 - lw / 2.0;
        let ly = 592.0;
        let n = 31;
        let segw = 620.0 / n.to_float();
        for i in 0..n {
            let x0 = i.to_float() * segw;
            let wseg = fmin(segw, lw - x0);
            if wseg > 0.01 {
                s.round_rect(960.0 - 310.0 + x0, ly, wseg, 4.0, brand_at((i.to_float() + 0.5) / n.to_float()), 2.0);
            }
        }
    }

    // Tagline
    let te = ease_out(seg(lt, 1.0, 0.5));
    if te > 0.001 {
        let tag = "A binary analysis toolkit built for agents and scripts.";
        let tw = 975.08;
        s.text_font(960.0 - tw / 2.0, 668.0 + 10.0 * (1.0 - te), tag, 40.0, rgba("#C9D3E8", te), "fonts/Inter-400.ttf");
    }

    // Feature chips
    let labels = ["ELF", "PE", "Mach-O", "JSON contract", "MCP server"];
    let colors = ["#159CFF", "#3E85FB", "#7059F6", "#C13FD6", "#FF7A2F"];
    let widths = [];
    let total_w = 0.0;
    for i in 0..labels.len() {
        let tw = labels[i].len().to_float() * 15.6;
        let cw = 30.0 + 10.0 + 12.0 + tw + 30.0;
        widths.push(cw);
        total_w += cw;
    }
    total_w += 18.0 * (labels.len() - 1).to_float();
    let cx = 960.0 - total_w / 2.0;
    let cy = 710.0;
    for i in 0..labels.len() {
        let p = pop(lt, 1.35 + 0.10 * i.to_float(), fps, 13.0, 160.0);
        let ca = clamp(p * 1.6, 0.0, 1.0);
        let cw = widths[i];
        if ca > 0.001 {
            let yy = cy + 18.0 * (1.0 - clamp(p, 0.0, 1.2));
            s.round_rect(cx, yy, cw, 60.0, rgba("#D7DEF0", 0.055 * ca), 30.0);
            s.rect_stroke(cx, yy, cw, 60.0, "#00000000", rgba("#94A3D6", 0.22 * ca), 1.5, 30.0);
            s.circle(cx + 30.0, yy + 30.0, 5.5, rgba(colors[i], ca));
            s.text_font(cx + 52.0, yy + 38.0, labels[i], 26.0, rgba("#D7DEF0", ca), "fonts/JetBrainsMono-400.ttf");
        }
        cx += cw + 18.0;
    }
    s
}

// ------------------------------------------------------------------ scene 01: list

fn scene_list(lt, fps) {
    let s = scene();
    s.step_header("01", "Load any binary", "ELF · PE · Mach-O", "#3E85FB", lt, fps);

    let x = 180.0;
    let y = 196.0;
    let w = 1560.0;
    let h = 640.0;
    s.window(x, y, w, h, "~/demo — fission_cli", "#3E85FB", 1.0);

    let fs = 34.0;
    let adv = fs * 0.6;
    let lh = 48.0;
    let px = x + 44.0;
    let cmd = "fission_cli list inventory";
    let cmd_y = y + 58.0 + 34.0 + fs * 0.80;
    let type_at = 0.45;
    let cps = 36.0;
    let typed = clamp((lt - type_at) * cps, 0.0, cmd.len().to_float()).floor().to_int();
    let type_dur = cmd.len().to_float() / cps;
    let enter_t = type_at + type_dur + 0.22;
    let blink = ((lt * 2.0).floor().to_int() % 2 == 0);
    let cursor_on = if lt < enter_t + 0.04 { blink || typed < cmd.len() } else { false };
    s.draw_cmd(px, cmd_y, cmd, typed, fs, adv, lh, w - 88.0, 1.0, cursor_on);

    let lines = [
        "Functions (7):",
        "           Address      Size  Name",
        "────────────────────────────────────────────────────────────",
        "  0x000001001510      43  _start [export]",
        "  0x000001001540      62  shipping_cost [export]",
        "  0x000001001580      32  item_cost [export]",
        "  0x0000010015a0      72  order_cost [export]",
        "  0x0000010015f0      41  main [export]",
        "  0x000001001620     102  __libc_csu_init [export]",
        "  0x000001001690       6  __libc_csu_fini [export]"
    ];

    let ofs = 30.0;
    let adv_o = ofs * 0.6;
    let out_lh = 44.0;
    let out_y = cmd_y + 64.0;
    let reveal_t = enter_t + 0.05;
    let lps = 9.5;
    let shown = clamp((lt - reveal_t) * lps, 0.0, lines.len().to_float()).floor().to_int();
    let hl_t = reveal_t + lines.len().to_float() / lps + 0.05;
    let hl = ease_out(seg(lt, hl_t, 0.35));

    for i in 0..shown {
        let line = lines[i];
        let by = out_y + i.to_float() * out_lh;
        if i == 2 {
            s.rect(px, by - 12.0, w - 88.0, 2.0, rgba("#94A3D6", 0.22));
        } else if i == 0 {
            s.text_font(px, by, "Functions (7)", 32.0, "#F4F6FC", "fonts/JetBrainsMono-700.ttf");
            let fw = 14.0 * 19.2;
            s.text_font(px + fw, by, ":", 32.0, "#7C87A6", "fonts/JetBrainsMono-700.ttf");
        } else if i == 1 {
            s.text_font(px, by, line, ofs, "#7C87A6", "fonts/JetBrainsMono-400.ttf");
        } else {
            let selected = line.index_of("shipping_cost") >= 0;
            if selected && hl > 0.001 {
                s.round_rect(px - 14.0, by - ofs * 0.86, w - 88.0 + 28.0, 40.0, rgba("#7059F6", 0.14 * hl), 10.0);
                s.round_rect(px - 14.0, by - ofs * 0.86, 4.0, 40.0, rgba("#9B8CFF", 0.95 * hl), 2.0);
            }
            let addr = line.sub_string(2, 14);
            let size_s = line.sub_string(18, 6);
            let name = line.sub_string(26, line.len() - 26);
            let c_addr = if selected { mix_hex("#5FC8F5", "#CFC4FF", hl) } else { "#5FC8F5" };
            let c_name = if selected { mix_hex("#D7DEF0", "#FFFFFF", hl) } else { "#D7DEF0" };
            s.text_font(px + 2.0 * adv_o, by, addr, ofs, c_addr, "fonts/JetBrainsMono-400.ttf");
            s.text_font(px + 18.0 * adv_o, by, size_s, ofs, "#F78C6C", "fonts/JetBrainsMono-400.ttf");
            let bi = name.index_of(" [");
            if bi >= 0 {
                let nm = name.sub_string(0, bi);
                let rest = name.sub_string(bi + 1, name.len() - bi - 1);
                s.text_font(px + 26.0 * adv_o, by, nm, ofs, c_name, "fonts/JetBrainsMono-400.ttf");
                s.text_font(px + (26.0 + (bi + 1).to_float()) * adv_o, by, rest, ofs, "#4FD1A5", "fonts/JetBrainsMono-400.ttf");
            } else {
                s.text_font(px + 26.0 * adv_o, by, name, ofs, c_name, "fonts/JetBrainsMono-400.ttf");
            }
        }
    }
    s
}

// ------------------------------------------------------------------ scene 02: decomp

fn scene_decomp(lt, fps) {
    let s = scene();
    s.step_header("02", "Decompile to C", "lifted through Sleigh, structured in Rust", "#7059F6", lt, fps);

    let lx = 88.0;
    let ly = 190.0;
    let lw = 1024.0;
    let lh = 816.0;
    s.window(lx, ly, lw, lh, "~/demo — fission_cli decomp", "#7059F6", 1.0);

    let fs = 23.5;
    let adv = fs * 0.6;
    let px = lx + 40.0;
    let cmd = "fission_cli decomp inventory --name shipping_cost --no-header";
    let type_at = 0.45;
    let cps = 43.0;
    let typed = clamp((lt - type_at) * cps, 0.0, cmd.len().to_float()).floor().to_int();
    let type_dur = cmd.len().to_float() / cps;
    let enter_t = type_at + type_dur + 0.20;
    let blink = ((lt * 2.0).floor().to_int() % 2 == 0);
    let cursor_on = if lt < enter_t + 0.04 { blink || typed < cmd.len() } else { false };
    let cmd_y = ly + 58.0 + 32.0 + fs * 0.80;
    s.draw_cmd(px, cmd_y, cmd, typed, fs, adv, fs * 1.32, lw - 80.0, 1.0, cursor_on);

    // Pre-tokenised C: [column, colour, text] runs, so per-frame evaluation does
    // no character scanning or string building.
    let lines = [
        [[0, "#C792EA", "typedef"], [8, "#5FC8F5", "uint kind"], [17, "#8F9BB8", ";"]],
        [],
        [[0, "#C792EA", "int"], [4, "#82AAFF", "shipping_cost"], [17, "#8F9BB8", "("], [18, "#5FC8F5", "kind"], [23, "#D7DEF0", "k"], [24, "#8F9BB8", ","], [26, "#C792EA", "int"], [30, "#D7DEF0", "weight"], [36, "#8F9BB8", ")"]],
        [[0, "#8F9BB8", "{"]],
        [[4, "#C792EA", "int"], [8, "#D7DEF0", "iVar11"], [14, "#8F9BB8", ";"]],
        [],
        [[4, "#C792EA", "if"], [7, "#8F9BB8", "("], [8, "#D7DEF0", "k"], [10, "#8F9BB8", "<="], [13, "#F78C6C", "3"], [14, "#8F9BB8", ") {"]],
        [[8, "#D7DEF0", "iVar11"], [15, "#8F9BB8", "="], [17, "#D7DEF0", "weight"], [23, "#8F9BB8", ";"]],
        [[8, "#C792EA", "switch"], [15, "#8F9BB8", "("], [16, "#D7DEF0", "k"], [17, "#8F9BB8", ") {"]],
        [[12, "#C792EA", "case"], [17, "#F78C6C", "1"], [18, "#8F9BB8", ":"]],
        [[16, "#C792EA", "return"], [23, "#F78C6C", "10"], [26, "#8F9BB8", "+ ("], [29, "#D7DEF0", "iVar11"], [36, "#8F9BB8", "<<"], [39, "#F78C6C", "1"], [40, "#8F9BB8", ");"]],
        [[12, "#C792EA", "case"], [17, "#F78C6C", "2"], [18, "#8F9BB8", ":"]],
        [[16, "#C792EA", "return"], [23, "#F78C6C", "5"], [24, "#8F9BB8", ";"]],
        [[12, "#C792EA", "case"], [17, "#F78C6C", "3"], [18, "#8F9BB8", ":"]],
        [[16, "#C792EA", "return"], [23, "#D7DEF0", "iVar11"], [30, "#8F9BB8", "+"], [32, "#F78C6C", "7"], [33, "#8F9BB8", ";"]],
        [[12, "#C792EA", "default"], [19, "#8F9BB8", ":"]],
        [[16, "#C792EA", "return"], [23, "#D7DEF0", "iVar11"], [30, "#8F9BB8", "<<"], [33, "#F78C6C", "2"], [34, "#8F9BB8", ";"]],
        [[8, "#8F9BB8", "}"]],
        [[4, "#8F9BB8", "}"], [6, "#C792EA", "else"], [11, "#8F9BB8", "{"]],
        [[8, "#C792EA", "return"], [15, "#8F9BB8", "-"], [16, "#F78C6C", "1"], [17, "#8F9BB8", ";"]],
        [[4, "#8F9BB8", "}"]],
        [[0, "#8F9BB8", "}"]]
    ];

    let ofs = 23.0;
    let adv_o = ofs * 0.6;
    let out_lh = 29.5;
    let out_y = cmd_y + 52.0;
    let reveal_t = enter_t + 0.05;
    let lps = 10.0;
    let shown = clamp((lt - reveal_t) * lps, 0.0, lines.len().to_float()).floor().to_int();
    for i in 0..shown {
        s.runs_line(lines[i], px, out_y + i.to_float() * out_lh, ofs, adv_o, 1.0);
    }

    // Source panel slides in once decompilation has printed
    let done_t = reveal_t + lines.len().to_float() / lps;
    let sp = pop(lt, done_t - 0.06, fps, 15.0, 130.0);
    let sa = clamp(sp * 1.5, 0.0, 1.0);
    if sa > 0.001 {
        let dx = 38.0 * (1.0 - clamp(sp, 0.0, 1.15));
        let sx = 1148.0 + dx;
        let sy = 190.0;
        let sw = 684.0;
        let sh = 436.0;
        s.window(sx, sy, sw, sh, "inventory.c · source, for comparison", "#FF7A2F", sa);
        let src = [
        [[0, "#C792EA", "int"], [4, "#82AAFF", "shipping_cost"], [17, "#8F9BB8", "("], [18, "#C792EA", "enum"], [23, "#5FC8F5", "kind"], [28, "#D7DEF0", "k"], [29, "#8F9BB8", ","], [31, "#C792EA", "int"], [35, "#D7DEF0", "weight"], [41, "#8F9BB8", ")"]],
        [[0, "#8F9BB8", "{"]],
        [[4, "#C792EA", "switch"], [11, "#8F9BB8", "("], [12, "#D7DEF0", "k"], [13, "#8F9BB8", ") {"]],
        [[4, "#C792EA", "case"], [9, "#FFCB6B", "TOOL"], [13, "#8F9BB8", ":"], [15, "#C792EA", "return"], [22, "#D7DEF0", "weight"], [29, "#8F9BB8", "*"], [31, "#F78C6C", "4"], [32, "#8F9BB8", ";"]],
        [[4, "#C792EA", "case"], [9, "#FFCB6B", "FOOD"], [13, "#8F9BB8", ":"], [15, "#C792EA", "return"], [22, "#D7DEF0", "weight"], [29, "#8F9BB8", "*"], [31, "#F78C6C", "2"], [33, "#8F9BB8", "+"], [35, "#F78C6C", "10"], [37, "#8F9BB8", ";"]],
        [[4, "#C792EA", "case"], [9, "#FFCB6B", "BOOK"], [13, "#8F9BB8", ":"], [15, "#C792EA", "return"], [22, "#F78C6C", "5"], [23, "#8F9BB8", ";"]],
        [[4, "#C792EA", "case"], [9, "#FFCB6B", "TOY"], [12, "#8F9BB8", ":"], [15, "#C792EA", "return"], [22, "#D7DEF0", "weight"], [29, "#8F9BB8", "+"], [31, "#F78C6C", "7"], [32, "#8F9BB8", ";"]],
        [[4, "#C792EA", "default"], [11, "#8F9BB8", ":"], [15, "#C792EA", "return"], [22, "#8F9BB8", "-"], [23, "#F78C6C", "1"], [24, "#8F9BB8", ";"]],
        [[4, "#8F9BB8", "}"]],
        [[0, "#8F9BB8", "}"]]
    ];
        let sfs = 21.0;
        let sadv = sfs * 0.6;
        let slh = 31.0;
        let sy0 = sy + 58.0 + 28.0 + sfs * 0.80;
        for i in 0..src.len() {
            s.runs_line(src[i], sx + 36.0, sy0 + i.to_float() * slh, sfs, sadv, sa);
        }
        // Footnote under the source panel
        s.round_rect(sx + 4.0, sy + sh + 46.0, 4.0, 68.0, rgba("#FF7A2F", 0.75 * sa), 2.0);
        s.text_font(sx + 24.0, sy + sh + 68.0, "Fission reads only the compiled x86-64 ELF (and its", 24.0, rgba("#9AA6C4", sa), "fonts/Inter-400.ttf");
        s.text_font(sx + 24.0, sy + sh + 102.0, "DWARF), never this source file.", 24.0, rgba("#9AA6C4", sa), "fonts/Inter-400.ttf");
    }
    s
}

// ------------------------------------------------------------------ scene 03: JSON

fn scene_json(lt, fps) {
    let s = scene();
    s.step_header("03", "A versioned JSON contract", "for agents and scripts", "#C13FD6", lt, fps);

    let x = 110.0;
    let y = 190.0;
    let w = 1700.0;
    let h = 572.0;
    s.window(x, y, w, h, "~/demo — fission_cli --contract v1", "#C13FD6", 1.0);

    let cmd = "fission_cli --contract v1 decomp inventory --name shipping_cost --json | jq '{ok, contract} + (.data[0] | {name, address, engine_used, mapped_lines: (.line_mappings | length)})'";
    let fs = 25.0;
    let adv = fs * 0.6;
    let cmd_lh = 34.0;
    let px = x + 44.0;
    let max_w = w - 88.0;
    let rows = cmd_rows(cmd, adv, max_w);
    let cmd_y = y + 58.0 + 34.0 + fs * 0.80;
    let type_at = 0.45;
    let cps = fmax(48.0, cmd.len().to_float() / 1.7);
    let typed = clamp((lt - type_at) * cps, 0.0, cmd.len().to_float()).floor().to_int();
    let type_dur = cmd.len().to_float() / cps;
    let enter_t = type_at + type_dur + 0.20;
    let blink = ((lt * 2.0).floor().to_int() % 2 == 0);
    let cursor_on = if lt < enter_t + 0.04 { blink || typed < cmd.len() } else { false };
    s.draw_cmd(px, cmd_y, cmd, typed, fs, adv, cmd_lh, max_w, 1.0, cursor_on);

    let lines = [
        "{",
        "  \"ok\": true,",
        "  \"contract\": \"fission-cli/1\",",
        "  \"name\": \"shipping_cost\",",
        "  \"address\": \"0x1001540\",",
        "  \"engine_used\": \"rust_sleigh\",",
        "  \"mapped_lines\": 7",
        "}"
    ];
    let ofs = 30.0;
    let adv_o = ofs * 0.6;
    let jlh = 42.0;
    let out_y = cmd_y + (rows - 1).to_float() * cmd_lh + 54.0;
    let reveal_t = enter_t + 0.05;
    let lps = 13.0;
    let shown = clamp((lt - reveal_t) * lps, 0.0, lines.len().to_float()).floor().to_int();
    for i in 0..shown {
        s.json_line(lines[i], px, out_y + i.to_float() * jlh, ofs, adv_o, 1.0);
    }

    // Three takeaway cards below the window
    let cards = [
        ["CONTRACT v1", "One JSON envelope", "--contract v1 --json on stdout,", "typed exit codes 0-70.", "#3E85FB"],
        ["SCHEMA + SKILL", "Self-describing", "fission_cli schema prints its JSON Schema,", "fission_cli skill prints the built-in guide.", "#C13FD6"],
        ["MCP SERVER", "27 tools for agents", "fission_cli mcp plugs into Claude Code,", "Codex and other MCP clients.", "#FF7A2F"]
    ];
    let cw = 556.0;
    let ch = 180.0;
    let cy = 808.0;
    for i in 0..cards.len() {
        let cd = cards[i];
        let p = pop(lt, 2.30 + 0.10 * i.to_float(), fps, 14.0, 140.0);
        let a = clamp(p * 1.5, 0.0, 1.0);
        if a > 0.001 {
            let cx = 100.0 + (cw + 26.0) * i.to_float();
            let yy = cy + 22.0 * (1.0 - clamp(p, 0.0, 1.15));
            let accent = cd[4];
            s.rect_stroke(cx - 5.0, yy - 5.0, cw + 10.0, ch + 10.0, "#00000000", rgba(accent, 0.045 * a), 10.0, 23.0);
            s.round_rect(cx, yy, cw, ch, rgba("#0D1221", 0.92 * a), 18.0);
            s.rect_stroke(cx, yy, cw, ch, "#00000000", rgba("#94A3D6", 0.19 * a), 1.5, 18.0);
            s.round_rect(cx + 28.0, yy + 26.0, 24.0, 4.0, rgba(accent, a), 2.0);
            s.text_font(cx + 64.0, yy + 35.0, cd[0], 18.0, rgba(accent, 0.95 * a), "fonts/JetBrainsMono-700.ttf");
            s.text_font(cx + 28.0, yy + 90.0, cd[1], 31.0, rgba("#F4F6FC", a), "fonts/Inter-800.ttf");
            s.text_font(cx + 28.0, yy + 132.0, cd[2], 23.0, rgba("#A9B4D0", a), "fonts/Inter-400.ttf");
            s.text_font(cx + 28.0, yy + 163.0, cd[3], 23.0, rgba("#A9B4D0", a), "fonts/Inter-400.ttf");
        }
    }
    s
}

// ------------------------------------------------------------------ scene 04: verify

fn scene_verify(lt, fps) {
    let s = scene();
    s.step_header("04", "Check it against the machine code", "in Fission's own emulator", "#FF7A2F", lt, fps);

    let x = 300.0;
    let y = 212.0;
    let w = 1320.0;
    let h = 328.0;
    s.window(x, y, w, h, "~/demo — fission_cli verify", "#4FD1A5", 1.0);

    let cmd = "fission_cli verify inventory --addr 0x1001540 --tier ground-truth";
    let fs = 30.0;
    let adv = fs * 0.6;
    let px = x + 44.0;
    let cmd_y = y + 58.0 + 36.0 + fs * 0.80;
    let type_at = 0.45;
    let cps = 42.0;
    let typed = clamp((lt - type_at) * cps, 0.0, cmd.len().to_float()).floor().to_int();
    let type_dur = cmd.len().to_float() / cps;
    let enter_t = type_at + type_dur + 0.22;
    let blink = ((lt * 2.0).floor().to_int() % 2 == 0);
    let cursor_on = if lt < enter_t + 0.04 { blink || typed < cmd.len() } else { false };
    s.draw_cmd(px, cmd_y, cmd, typed, fs, adv, 38.0, w - 88.0, 1.0, cursor_on);

    let wfs = 20.0;
    let wadv = wfs * 0.6;
    let wlh = 30.0;
    let warn_y = cmd_y + 64.0;
    let w1 = "2026-12-04T09:06:24.150167Z  WARN dynlink: `<main>` carries ELF symbol versioning (DT_VER*);";
    let w2 = "symbols are bound by name and version requirements are ignored";
    let t0 = enter_t + 0.05;
    let t1 = t0 + 0.12;
    let t2 = t0 + 0.48;
    if lt >= t0 {
        let wi = w1.index_of("WARN");
        s.text_font(px, warn_y, w1.sub_string(0, wi), wfs, rgba("#5C6A8A", 1.0), "fonts/JetBrainsMono-400.ttf");
        s.text_font(px + wi.to_float() * wadv, warn_y, "WARN", wfs, rgba("#FFCB6B", 1.0), "fonts/JetBrainsMono-700.ttf");
        s.text_font(px + (wi + 4).to_float() * wadv, warn_y, w1.sub_string(wi + 4, w1.len() - wi - 4), wfs, rgba("#7C87A6", 1.0), "fonts/JetBrainsMono-400.ttf");
    }
    if lt >= t1 {
        s.text_font(px, warn_y + wlh, w2, wfs, rgba("#7C87A6", 1.0), "fonts/JetBrainsMono-400.ttf");
    }
    let res_t = t2;
    let res_y = warn_y + wlh + 44.0;
    if lt >= res_t {
        let ra = clamp((lt - res_t) * 7.0, 0.0, 1.0);
        let rdy = 6.0 * (1.0 - ra);
        let yb = res_y + rdy;
        let rfs = 31.0;
        let radv = rfs * 0.6;
        let res = "ground_truth: Equivalent { checked: 245 }";
        let ei = res.index_of("Equivalent");
        let prefix = res.sub_string(0, ei);
        s.text_font(px, yb, prefix, rfs, rgba("#7C87A6", ra), "fonts/JetBrainsMono-400.ttf");
        s.text_font(px + ei.to_float() * radv, yb, "Equivalent", rfs, rgba("#4FD1A5", ra), "fonts/JetBrainsMono-700.ttf");
        let rest = res.sub_string(ei + 10, res.len() - ei - 10);
        s.text_font(px + (ei + 10).to_float() * radv, yb, rest, rfs, rgba("#E8ECF7", ra), "fonts/JetBrainsMono-400.ttf");
    }

    // Verdict badge pops under the window
    let badge_t = res_t + 0.16;
    let bp = pop(lt, badge_t, fps, 13.0, 150.0);
    let ba = clamp(bp * 1.5, 0.0, 1.0);
    if ba > 0.001 {
        let bx = 470.0;
        let by = 648.0 + 26.0 * (1.0 - clamp(bp, 0.0, 1.2));
        let bw = 980.0;
        let bh = 176.0;
        // Soft green glow + body
        for i in 0..3 {
            let g = 4.0 + 6.0 * i.to_float();
            s.rect_stroke(bx - g, by - g, bw + g * 2.0, bh + g * 2.0, "#00000000", rgba("#4FD1A5", 0.05 * ba), 12.0, 28.0 + g);
        }
        s.round_rect(bx, by, bw, bh, rgba("#0D1221", 0.92 * ba), 28.0);
        s.rect_stroke(bx, by, bw, bh, "#00000000", rgba("#4FD1A5", 0.5 * ba), 2.0, 28.0);

        // Animated check mark
        let ccx = bx + 92.0;
        let ccy = by + 88.0;
        s.circle(ccx, ccy, 41.0, rgba("#4FD1A5", 0.09 * ba));
        s.circle_stroke(ccx, ccy, 41.0, "#00000000", rgba("#4FD1A5", 0.88 * ba), 4.5);
        let cp = ease_out(seg(lt, badge_t + 0.16, 0.42));
        let p0x = ccx - 18.0; let p0y = ccy + 2.0;
        let p1x = ccx - 5.0;  let p1y = ccy + 15.0;
        let p2x = ccx + 20.0; let p2y = ccy - 14.0;
        let e1 = clamp(cp * 2.0, 0.0, 1.0);
        if e1 > 0.001 {
            s.capsule(p0x, p0y, p0x + (p1x - p0x) * e1, p0y + (p1y - p0y) * e1, 7.0, rgba("#4FD1A5", ba));
        }
        let e2 = clamp(cp * 2.0 - 1.0, 0.0, 1.0);
        if e2 > 0.001 {
            s.capsule(p1x, p1y, p1x + (p2x - p1x) * e2, p1y + (p2y - p1y) * e2, 7.0, rgba("#4FD1A5", ba));
        }

        s.text_font(bx + 164.0, by + 109.0, "Equivalent", 62.0, rgba("#F4F6FC", ba), "fonts/Inter-800.ttf");
        s.rect(bx + 588.0, by + 34.0, 1.5, bh - 68.0, rgba("#94A3D6", 0.18 * ba));
        s.text_font(bx + 622.0, by + 68.0, "tier", 19.0, rgba("#7C87A6", ba), "fonts/JetBrainsMono-400.ttf");
        s.text_font(bx + 622.0, by + 102.0, "ground-truth", 24.0, rgba("#E8ECF7", ba), "fonts/JetBrainsMono-400.ttf");
        s.text_font(bx + 806.0, by + 68.0, "checked", 19.0, rgba("#7C87A6", ba), "fonts/JetBrainsMono-400.ttf");
        s.text_font(bx + 806.0, by + 102.0, "245 runs", 24.0, rgba("#4FD1A5", ba), "fonts/JetBrainsMono-700.ttf");

        let cap_a = clamp(seg(lt, badge_t + 0.42, 0.4), 0.0, 1.0);
        if cap_a > 0.001 {
            let cap = "The decompiled C and the original machine code run on the same inputs";
            s.text_font(960.0 - 411.2, 896.0, cap, 24.0, rgba("#8E9AB8", cap_a), "fonts/Inter-400.ttf");
        }
    }
    s
}

// ------------------------------------------------------------------ scene 05: workflow

fn workflow_card(x, y, w, h, num, tag, title, d1, d2, accent, lt, fps, delay) {
    let p = pop(lt, delay, fps, 14.0, 140.0);
    let a = clamp(p * 1.5, 0.0, 1.0);
    if a <= 0.001 { return; }
    let yy = y + 28.0 * (1.0 - clamp(p, 0.0, 1.15));
    this.rect_stroke(x - 5.0, yy - 5.0, w + 10.0, h + 10.0, "#00000000", rgba(accent, 0.05 * a), 10.0, 27.0);
    this.round_rect(x, yy, w, h, rgba("#0D1221", 0.92 * a), 22.0);
    this.rect_stroke(x, yy, w, h, "#00000000", rgba("#94A3D6", 0.20 * a), 1.5, 22.0);
    this.round_rect(x + 34.0, yy + 32.0, 62.0, 42.0, rgba(accent, 0.16 * a), 21.0);
    let nw = num.len().to_float() * 13.2;
    this.text_font(x + 34.0 + (62.0 - nw) / 2.0, yy + 60.0, num, 22.0, rgba(accent, a), "fonts/JetBrainsMono-700.ttf");
    this.text_font(x + 114.0, yy + 59.0, tag, 20.0, rgba(accent, 0.95 * a), "fonts/JetBrainsMono-400.ttf");
    this.text_font(x + 34.0, yy + 134.0, title, 38.0, rgba("#F4F6FC", a), "fonts/Inter-800.ttf");
    this.text_font(x + 34.0, yy + 210.0, d1, 25.0, rgba("#A9B4D0", a), "fonts/Inter-400.ttf");
    this.text_font(x + 34.0, yy + 250.0, d2, 25.0, rgba("#A9B4D0", a), "fonts/Inter-400.ttf");
}

fn scene_workflow(lt, fps) {
    let s = scene();
    s.step_header("05", "One engine, the whole workflow", "Sleigh specs as data · everything after is Rust", "#FFA81C", lt, fps);
    let w = 830.0;
    let h = 312.0;
    let x1 = 96.0;
    let x2 = 994.0;
    let y1 = 212.0;
    let y2 = 558.0;
    s.workflow_card(x1, y1, w, h, "01", "DECOMPILE", "Disassemble & decompile", "ELF, PE and Mach-O. Sleigh lift to p-code,", "SSA, normalization and one C tree.", "#3E85FB", lt, fps, 0.30);
    s.workflow_card(x2, y1, w, h, "02", "EMULATE + FUZZ", "Emulate & fuzz", "Run a function or a whole program in the sandbox,", "then fuzz it with edge-coverage guidance.", "#7059F6", lt, fps, 0.52);
    s.workflow_card(x1, y2, w, h, "03", "VERIFY", "Verified by execution", "Interprets the decompiled C, runs the machine code,", "and reports Equivalent or Diverged.", "#C13FD6", lt, fps, 0.74);
    s.workflow_card(x2, y2, w, h, "04", "AGENTS + SCRIPTS", "Built for agents", "One JSON envelope, typed exit codes and a schema.", "27 MCP tools for Claude Code, Codex and more.", "#FF7A2F", lt, fps, 0.96);
    s
}

// ------------------------------------------------------------------ scene 06: outro

fn scene_outro(lt, fps) {
    let s = scene();
    let size = 156.0;
    let ww = 397.91;
    let total = size + 36.0 + ww;
    let sx = 960.0 - total / 2.0;
    let my = 280.0;
    s.draw_mark(sx, my, size, lt, fps, 0.10, 1.0);

    let e = pop(lt, 0.30, fps, 16.0, 130.0);
    let a = clamp(e * 1.5, 0.0, 1.0);
    if a > 0.001 {
        let dx = -18.0 * (1.0 - clamp(e, 0.0, 1.15));
        s.text_font(sx + size + 36.0 + dx, my + 112.0, "Fission", 112.0, rgba("#F4F6FC", a), "fonts/Inter-800.ttf");
    }

    // Install command box with typed command
    let cmd = "brew install fission-systems/tap/fission-cli";
    let fs = 32.0;
    let adv = fs * 0.6;
    let bw = adv * (cmd.len() + 2).to_float() + 104.0;
    let bh = 86.0;
    let bx = 960.0 - bw / 2.0;
    let box_t = 0.55;
    let ep = pop(lt, box_t, fps, 15.0, 140.0);
    let ea = clamp(ep * 1.5, 0.0, 1.0);
    if ea > 0.001 {
        let by = 516.0 + 16.0 * (1.0 - clamp(ep, 0.0, 1.15));
        s.round_rect(bx, by, bw, bh, rgba("#0D1221", 0.94 * ea), 18.0);
        s.rect_stroke(bx, by, bw, bh, "#00000000", rgba("#94A3D6", 0.24 * ea), 1.5, 18.0);
        let type_at = 0.72;
        let cps = 42.0;
        let typed = clamp((lt - type_at) * cps, 0.0, cmd.len().to_float()).floor().to_int();
        let enter_t = type_at + cmd.len().to_float() / cps + 0.22;
        let blink = ((lt * 2.0).floor().to_int() % 2 == 0);
        let cursor_on = if lt < enter_t { blink || typed < cmd.len() } else { false };
        s.draw_cmd(bx + 52.0, by + 54.0, cmd, typed, fs, adv, 40.0, adv * (cmd.len() + 2).to_float(), ea, cursor_on);
    }

    // Repo link with brand-gradient repo name
    let la = clamp(seg(lt, 1.25, 0.4), 0.0, 1.0);
    if la > 0.001 {
        let lfs = 28.0;
        let ladv = lfs * 0.6;
        let pre = "github.com/";
        let repo = "fission-systems/Fission";
        let lw = ladv * (pre.len() + repo.len()).to_float();
        let lx = 960.0 - lw / 2.0;
        let ly = 692.0 + 8.0 * (1.0 - ease_out(la));
        s.text_font(lx, ly, pre, lfs, rgba("#7C87A6", la), "fonts/JetBrainsMono-400.ttf");
        for i in 0..repo.len() {
            let ch = repo.sub_string(i, 1);
            let tt = i.to_float() / (repo.len() - 1).to_float();
            s.text_font(lx + (pre.len() + i).to_float() * ladv, ly, ch, lfs, rgba(brand_at(tt), la), "fonts/JetBrainsMono-700.ttf");
        }
    }

    // Docs line
    let da = clamp(seg(lt, 1.45, 0.4), 0.0, 1.0);
    if da > 0.001 {
        let docs = "docs.fission-systems.dev · studio.fission-systems.dev";
        let dw = docs.len().to_float() * 13.8;
        s.text_font(960.0 - dw / 2.0, 748.0, docs, 23.0, rgba("#8E9AB8", da), "fonts/JetBrainsMono-400.ttf");
    }

    // Renderer credit line
    let na = clamp(seg(lt, 1.65, 0.5), 0.0, 1.0);
    if na > 0.001 {
        let p1 = "Rendered natively with ";
        let hi = "Rust Motion";
        let p2 = "  ·  one process, no browser";
        let nfs = 25.0;
        let w1 = 275.81;
        let w2 = 148.83;
        let w3 = 328.75;
        let nx = 960.0 - (w1 + w2 + w3) / 2.0;
        let ny = 900.0;
        s.text_font(nx, ny, p1, nfs, rgba("#8E9AB8", na), "fonts/Inter-400.ttf");
        s.text_font(nx + w1, ny, hi, nfs, rgba("#FF9A52", na), "fonts/Inter-800.ttf");
        s.text_font(nx + w1 + w2, ny, p2, nfs, rgba("#8E9AB8", na), "fonts/Inter-400.ttf");
    }
    s
}

// ------------------------------------------------------------------ frame

fn render(ctx, props) {
    let fps = ctx.fps;
    let t = ctx.frame.to_float() / fps;
    let root = scene();
    root.paint_bg(t, fps);

    // Timeline (seconds): 0-4.2 intro, 4.2-8.6 list, 8.6-14.8 decomp,
    // 14.8-19.8 json, 19.8-25.4 verify, 25.4-30.0 workflow, 30.0-34.4 outro.
    let t_intro = 0.0;   let d_intro = 4.2;
    let t_list = 4.2;    let d_list = 4.4;
    let t_decomp = 8.6;  let d_decomp = 6.2;
    let t_json = 14.8;   let d_json = 5.0;
    let t_verify = 19.8; let d_verify = 5.6;
    let t_work = 25.4;   let d_work = 4.6;
    let t_outro = 30.0;  let d_outro = 4.4;

    if t >= t_intro && t < t_intro + d_intro {
        let lt = t - t_intro;
        let l = scene_intro(lt, fps);
        root.layer_attach(l, lt, d_intro);
    }
    if t >= t_list && t < t_list + d_list {
        let lt = t - t_list;
        let l = scene_list(lt, fps);
        root.layer_attach(l, lt, d_list);
    }
    if t >= t_decomp && t < t_decomp + d_decomp {
        let lt = t - t_decomp;
        let l = scene_decomp(lt, fps);
        root.layer_attach(l, lt, d_decomp);
    }
    if t >= t_json && t < t_json + d_json {
        let lt = t - t_json;
        let l = scene_json(lt, fps);
        root.layer_attach(l, lt, d_json);
    }
    if t >= t_verify && t < t_verify + d_verify {
        let lt = t - t_verify;
        let l = scene_verify(lt, fps);
        root.layer_attach(l, lt, d_verify);
    }
    if t >= t_work && t < t_work + d_work {
        let lt = t - t_work;
        let l = scene_workflow(lt, fps);
        root.layer_attach(l, lt, d_work);
    }
    if t >= t_outro && t < t_outro + d_outro {
        let lt = t - t_outro;
        let l = scene_outro(lt, fps);
        root.layer_attach(l, lt, d_outro);
    }

    root.paint_footer(t, ctx.duration, ctx.progress);
    root
}
