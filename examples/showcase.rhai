// Rust Motion README showcase.
//
// Designed at 1920x1080 for 5 seconds; every coordinate is scaled by `k`, so any
// 16:9 size works. The background layer repeats with period T and the content fades
// out over the last 0.45 s, so the clip loops seamlessly as a GIF.
//
//   rust-motion render --script examples/showcase.rhai --output showcase.mp4 \
//     --width 1920 --height 1080 --fps 60 --duration 300

// Two-digit hex alpha for 0.0..=1.0.
fn hex2(a) {
    let v = (clamp(a, 0.0, 1.0) * 255.0).round().to_int();
    let h = to_hex(v);
    if h.len() < 2 { h = "0" + h; }
    h
}

fn rgba(c, a) { c + hex2(a) }

fn fmax(a, b) { if a > b { a } else { b } }

fn fmin(a, b) { if a < b { a } else { b } }

// Normalised progress of `t` through [start, start + dur].
fn seg(t, start, dur) { clamp((t - start) / dur, 0.0, 1.0) }

fn ease_out(x) {
    let u = 1.0 - x;
    1.0 - u * u * u
}

fn ease_in_out(x) {
    if x < 0.5 {
        4.0 * x * x * x
    } else {
        let u = -2.0 * x + 2.0;
        1.0 - u * u * u / 2.0
    }
}

// Spring that starts at `start` seconds (0 before it).
fn pop(t, start, fps, damping, stiffness) {
    if t <= start { return 0.0; }
    spring((t - start) * fps, fps, damping, 1.0, stiffness)
}

fn pad3(n) {
    let s = "" + n;
    while s.len() < 3 { s = "0" + s; }
    s
}

fn render(ctx, props) {
    let ORANGE = "#d35427";
    let ORANGE_SOFT = "#f08a5d";
    let INK = "#f5f7fa";
    let MUTED = "#8fa3b8";
    let BG_A = "#0a1624";
    let BG_B = "#13304f";
    let out = scene();
    let W = ctx.width.to_float();
    let H = ctx.height.to_float();
    let k = W / 1920.0;
    let fps = ctx.fps;
    let t = ctx.frame.to_float() / fps;
    let T = ctx.duration.to_float() / fps;
    let p = t / T;

    // Global fade-out at the end so the GIF loops back to an empty stage.
    let fo = 1.0 - ease_in_out(seg(t, T - 0.45, 0.45));

    // ---------------------------------------------------------------- background
    out.linear_gradient(0.0, 0.0, W, H, 125.0 + 12.0 * sin(p * 2.0 * PI()), BG_A, BG_B);

    // Dot grid with a light band sweeping diagonally twice per loop.
    let band = -500.0 + 3200.0 * ((p * 2.0) % 1.0);
    let step = 64.0;
    for gy in 0..17 {
        for gx in 0..30 {
            let x = 48.0 + gx.to_float() * step;
            let y = 36.0 + gy.to_float() * step;
            let d = (x + y * 0.6 - band).abs();
            let glow = fmax(0.0, 1.0 - d / 300.0);
            out.circle(x * k, y * k, (1.6 + 1.4 * glow) * k, rgba(INK, 0.05 + 0.20 * glow));
        }
    }

    // Film-frame outlines drifting upward; positions repeat every loop.
    for i in 0..7 {
        let fi = i.to_float();
        let fw = 120.0 + 90.0 * random(i * 7 + 1);
        let fh = fw * 0.5625;
        let fx = 60.0 + 1800.0 * random(i * 13 + 5);
        let span = 1080.0 + fh * 2.0;
        let fy = ((1.0 - p - fi / 7.0 + 2.0) % 1.0) * span - fh;
        out.rect_stroke(fx * k, fy * k, fw * k, fh * k, "#00000000", rgba(INK, 0.06), 2.0 * k, 10.0 * k);
    }

    // ---------------------------------------------------------------- logo
    // The outlines of assets/logo.svg as absolute path commands (the CPU path parser
    // only accepts absolute M/L/H/V/C/Q/A/Z). The two bars mark earlier
    // frames; the R slides out from behind them and settles, then the rest of the name follows.
    let parts = [
        // [start, distance, colour, path]
        [0.15, 0.0, ORANGE, "M 12 16 L 20.3 16 L 20.3 216 L 12 216 Z"],
        [0.25, 0.0, ORANGE, "M 37 16 L 55.8 16 L 55.8 216 L 37 216 Z"],
        [0.35, 56.0, INK, "M 67.2 16 L 164.1 16 A 64.6 64.6 0 0 1 189.2 140.1 L 233.9 216 L 175.5 216 L 133.9 145.2 L 115.1 145.2 L 115.1 216 L 67.2 216 Z M 115.1 58.7 L 115.1 102.5 L 164.1 102.5 A 21.9 21.9 0 0 0 164.1 58.7 Z"],
        [0.5, 40.0, INK, "M 305.1 219.5 Q 280.5 219.5 266.2 206.5 Q 251.9 193.5 251.9 163.9 L 251.9 62.6 L 290.9 62.6 L 290.9 157.3 Q 290.9 165.5 292.8 171 Q 294.8 176.6 298.6 180 Q 302.4 183.4 307.9 185 Q 313.3 186.5 320 186.5 Q 330 186.5 338.2 181.9 Q 346.3 177.2 351.2 169 Q 356 160.8 356 150.3 L 356 62.6 L 395 62.6 L 395 216 L 362.9 216 L 360 194.2 L 357.8 194.2 Q 352 202.2 344 207.8 Q 335.9 213.5 326.1 216.5 Q 316.3 219.5 305.1 219.5 Z M 495.6 219.5 Q 479.1 219.5 465.9 216.1 Q 452.6 212.7 443.2 206.5 Q 433.7 200.3 428.7 191.6 Q 423.7 182.9 423.7 172 Q 423.7 170.6 423.8 169.4 Q 423.9 168.3 424 167.5 L 462.4 167.5 Q 462.4 168.1 462.4 168.8 Q 462.3 169.4 462.3 170 Q 462.6 177.5 467.4 182.1 Q 472.2 186.6 480 188.6 Q 487.9 190.6 496.7 190.6 Q 504.6 190.6 512 189.2 Q 519.4 187.7 524.3 184.2 Q 529.1 180.7 529.1 174.7 Q 529.1 167.3 523.1 163.6 Q 517 159.8 506.9 157.4 Q 496.7 155.1 484.5 152.3 Q 473.9 149.9 463.8 146.7 Q 453.6 143.6 445.5 138.6 Q 437.4 133.6 432.5 125.6 Q 427.6 117.7 427.6 105.8 Q 427.6 93.8 432.9 85.1 Q 438.1 76.4 447.5 70.7 Q 456.9 65 469.7 62.1 Q 482.5 59.3 497.5 59.3 Q 511.8 59.3 523.8 62.1 Q 535.8 65 544.8 70.4 Q 553.9 75.8 558.9 83.7 Q 563.9 91.6 563.9 101.5 Q 563.9 103.2 563.8 105 Q 563.7 106.8 563.6 107.3 L 525.5 107.3 L 525.5 105.4 Q 525.5 99.8 521.8 96 Q 518.1 92.3 511.6 90.2 Q 505.1 88 496.1 88 Q 490.3 88 484.9 88.9 Q 479.6 89.8 475.5 91.6 Q 471.4 93.4 469 96 Q 466.5 98.6 466.5 102.2 Q 466.5 107.7 471.4 110.8 Q 476.3 113.9 484.4 116 Q 492.6 118 502.1 120.4 Q 513.5 123.1 525.2 125.9 Q 536.9 128.8 546.6 133.5 Q 556.4 138.2 562.4 146.8 Q 568.3 155.3 568.3 169.6 Q 568.3 183.4 562.9 193 Q 557.5 202.7 547.8 208.5 Q 538 214.2 524.7 216.9 Q 511.4 219.5 495.6 219.5 Z M 644.6 219.5 Q 629.6 219.5 620.5 214.2 Q 611.4 208.9 607.4 199.6 Q 603.4 190.3 603.4 178.5 L 603.4 93.3 L 582.5 93.3 L 582.5 62.6 L 604.5 62.6 L 611.9 19 L 642.4 19 L 642.4 62.6 L 672.5 62.6 L 672.5 93.3 L 642.4 93.3 L 642.4 173.6 Q 642.4 180.9 645.8 184.9 Q 649.2 188.8 657.4 188.8 L 672.5 188.8 L 672.5 214.7 Q 669.2 216 664.3 217 Q 659.4 218.1 654.2 218.8 Q 649 219.5 644.6 219.5 Z"],
        [0.6, 40.0, INK, "M 765.4 216 L 765.4 16 L 830.5 16 L 863.2 121.4 Q 865 126.9 867.1 134.5 Q 869.2 142.1 871.2 149.6 Q 873.3 157.1 874.6 162.8 L 876.9 162.8 Q 878 157.8 879.6 150.8 Q 881.3 143.7 883.4 135.9 Q 885.4 128.1 887.5 121.3 L 920.2 16 L 984.3 16 L 984.3 216 L 942.4 216 L 942.4 113.9 Q 942.4 102.3 942.7 90.4 Q 942.9 78.5 943.3 69.4 Q 943.7 60.3 943.8 57.5 L 941.4 57.5 Q 940.6 60.8 938.4 69 Q 936.1 77.2 933.6 86.5 Q 931.1 95.7 929.1 102.3 L 892.9 216 L 854.8 216 L 818.5 102.6 Q 816.6 96.4 814.4 88.3 Q 812.2 80.2 810.1 71.9 Q 808 63.6 806.4 57.6 L 804 57.6 Q 804.3 64.5 804.6 74.5 Q 804.9 84.4 805.1 94.8 Q 805.4 105.2 805.4 113.9 L 805.4 216 L 765.4 216 Z M 1098.2 219.5 Q 1072.1 219.5 1054.1 210.8 Q 1036 202.1 1026.8 184.3 Q 1017.5 166.5 1017.5 139.3 Q 1017.5 111.8 1026.8 94.2 Q 1036 76.5 1054.1 67.8 Q 1072.1 59.1 1098.2 59.1 Q 1124.5 59.1 1142.4 67.8 Q 1160.3 76.5 1169.6 94.2 Q 1178.9 111.8 1178.9 139.3 Q 1178.9 166.5 1169.6 184.3 Q 1160.3 202.1 1142.4 210.8 Q 1124.5 219.5 1098.2 219.5 Z M 1098.2 188.8 Q 1112.3 188.8 1121.2 183.6 Q 1130.2 178.3 1134.5 167.9 Q 1138.8 157.4 1138.8 142.1 L 1138.8 136.5 Q 1138.8 121.1 1134.5 110.7 Q 1130.2 100.2 1121.2 95 Q 1112.3 89.8 1098.2 89.8 Q 1084.1 89.8 1075.1 95 Q 1066.2 100.2 1061.9 110.7 Q 1057.6 121.1 1057.6 136.5 L 1057.6 142.1 Q 1057.6 157.4 1061.9 167.9 Q 1066.2 178.3 1075.1 183.6 Q 1084.1 188.8 1098.2 188.8 Z M 1255.8 219.5 Q 1240.8 219.5 1231.7 214.2 Q 1222.7 208.9 1218.6 199.6 Q 1214.6 190.3 1214.6 178.5 L 1214.6 93.3 L 1193.8 93.3 L 1193.8 62.6 L 1215.7 62.6 L 1223.1 19 L 1253.6 19 L 1253.6 62.6 L 1283.7 62.6 L 1283.7 93.3 L 1253.6 93.3 L 1253.6 173.6 Q 1253.6 180.9 1257 184.9 Q 1260.4 188.8 1268.6 188.8 L 1283.7 188.8 L 1283.7 214.7 Q 1280.4 216 1275.5 217 Q 1270.7 218.1 1265.4 218.8 Q 1260.2 219.5 1255.8 219.5 Z M 1309.5 39.4 L 1309.5 5.2 L 1348.5 5.2 L 1348.5 39.4 L 1309.5 39.4 Z M 1309.5 216 L 1309.5 62.6 L 1348.5 62.6 L 1348.5 216 L 1309.5 216 Z M 1458.5 219.5 Q 1432.4 219.5 1414.4 210.8 Q 1396.3 202.1 1387.1 184.3 Q 1377.8 166.5 1377.8 139.3 Q 1377.8 111.8 1387.1 94.2 Q 1396.3 76.5 1414.4 67.8 Q 1432.4 59.1 1458.5 59.1 Q 1484.8 59.1 1502.7 67.8 Q 1520.6 76.5 1529.9 94.2 Q 1539.2 111.8 1539.2 139.3 Q 1539.2 166.5 1529.9 184.3 Q 1520.6 202.1 1502.7 210.8 Q 1484.8 219.5 1458.5 219.5 Z M 1458.5 188.8 Q 1472.5 188.8 1481.5 183.6 Q 1490.5 178.3 1494.8 167.9 Q 1499 157.4 1499 142.1 L 1499 136.5 Q 1499 121.1 1494.8 110.7 Q 1490.5 100.2 1481.5 95 Q 1472.5 89.8 1458.5 89.8 Q 1444.4 89.8 1435.4 95 Q 1426.5 100.2 1422.2 110.7 Q 1417.9 121.1 1417.9 136.5 L 1417.9 142.1 Q 1417.9 157.4 1422.2 167.9 Q 1426.5 178.3 1435.4 183.6 Q 1444.4 188.8 1458.5 188.8 Z M 1568.4 216 L 1568.4 62.6 L 1600.6 62.6 L 1603.7 84.4 L 1605.8 84.4 Q 1611.8 76.4 1619.7 70.8 Q 1627.7 65.1 1637.5 62.1 Q 1647.3 59.1 1658.4 59.1 Q 1674.7 59.1 1686.7 64.8 Q 1698.6 70.5 1705.1 82.7 Q 1711.7 94.9 1711.7 114.7 L 1711.7 216 L 1672.5 216 L 1672.5 121.3 Q 1672.5 113.1 1670.5 107.6 Q 1668.5 102.1 1664.7 98.6 Q 1660.9 95.2 1655.5 93.6 Q 1650 92.1 1643.3 92.1 Q 1633.3 92.1 1625.2 96.7 Q 1617 101.4 1612.2 109.5 Q 1607.4 117.6 1607.4 128.3 L 1607.4 216 L 1568.4 216 Z"],
    ];
    let logo_scale = 0.52 * k;
    for part in parts {
        let e = pop(t, part[0], fps, 17.0, 110.0);
        let a = clamp(e * 3.0, 0.0, 1.0) * fo;
        if a > 0.0 {
            let piece = scene();
            piece.path(part[3], rgba(part[2], a), "", 0.0, 1.0);
            // world = s * (local + offset): the first bar starts at x = 160, like the timeline.
            let dx = -12.0 - part[1] * (1.0 - e);
            out.group(piece, 160.0 * k / logo_scale + dx, 290.0 * k / logo_scale, logo_scale, 0.0, 1.0);
        }
    }

    // Tagline typed out with a cursor.
    let tag = "Programmatic video, rendered natively in Rust.";
    let tp = seg(t, 1.05, 1.1);
    if tp > 0.0 {
        let shown = if tp >= 1.0 && ((t * 2.0).floor().to_int() % 2 == 0) { tag } else { typewriter_text(tag, tp) };
        out.text(160.0 * k, 472.0 * k, shown, 34.0 * k, rgba("#b6c4d4", fo));
    }

    // Front-end chips. After 3 s the highlight walks across them once, then returns.
    let chips = ["Rust", "Rhai", "Python", "WASM"];
    let active = 0;
    if t >= 3.0 {
        active = ((t - 3.0) / 0.3).floor().to_int();
        if active >= chips.len() { active = 0; }
    }
    let cxp = 160.0;
    for i in 0..chips.len() {
        let label = chips[i];
        let cw = 46.0 + 15.5 * label.len().to_float();
        let e = pop(t, 1.75 + 0.11 * i.to_float(), fps, 12.0, 160.0);
        let a = clamp(e * 1.5, 0.0, 1.0) * fo;
        if a > 0.0 {
            let y = 515.0 + 26.0 * (1.0 - e);
            let first = i == active;
            let fill = if first { rgba(ORANGE, 0.22 * a) } else { rgba(INK, 0.06 * a) };
            let stroke = if first { rgba(ORANGE, 0.9 * a) } else { rgba(INK, 0.28 * a) };
            out.rect_stroke(cxp * k, y * k, cw * k, 56.0 * k, fill, stroke, 2.0 * k, 28.0 * k);
            out.text((cxp + 23.0) * k, (y + 37.0) * k, label, 26.0 * k, rgba(if first { ORANGE_SOFT } else { INK }, a));
        }
        cxp += cw + 14.0;
    }

    // ---------------------------------------------------------------- code card
    let ce = ease_out(seg(t, 0.55, 0.7));
    let ca = ce * fo;
    if ca > 0.0 {
        let oy = 50.0 * (1.0 - ce);
        let x0 = 1150.0;
        let y0 = 168.0 + oy;
        let cw = 620.0;
        let ch = 560.0;
        out.rect_stroke(x0 * k, y0 * k, cw * k, ch * k, rgba("#0d1f33", 0.85 * ca), rgba(INK, 0.14 * ca), 2.0 * k, 26.0 * k);
        for d in 0..3 {
            let dc = ["#ff5f57", "#febc2e", "#28c840"][d];
            out.circle((x0 + 34.0 + 24.0 * d.to_float()) * k, (y0 + 34.0) * k, 7.0 * k, rgba(dc, 0.85 * ca));
        }
        out.text((x0 + 120.0) * k, (y0 + 43.0) * k, "scene.rhai", 24.0 * k, rgba(MUTED, ca));
        out.rect(x0 * k, (y0 + 68.0) * k, cw * k, 2.0 * k, rgba(INK, 0.08 * ca));

        // Code line describing what the plot shows.
        out.text((x0 + 36.0) * k, (y0 + 118.0) * k, "let v =", 30.0 * k, rgba("#9cc4ff", ca));
        out.text((x0 + 138.0) * k, (y0 + 118.0) * k, "spring(frame, fps);", 30.0 * k, rgba(INK, ca));

        // Plot of the spring value over time, drawn up to the current time.
        let px0 = x0 + 46.0;
        let pw = 380.0;
        let py0 = y0 + 470.0;   // value 0
        let py1 = y0 + 230.0;   // value 1
        out.rect(px0 * k, py0 * k, pw * k, 2.0 * k, rgba(INK, 0.16 * ca));
        let dash = 0.0;
        while dash < pw {
            out.rect((px0 + dash) * k, py1 * k, 12.0 * k, 2.0 * k, rgba(ORANGE, 0.45 * ca));
            dash += 22.0;
        }
        out.text((px0 + pw + 12.0) * k, (py1 + 8.0) * k, "1.0", 20.0 * k, rgba(MUTED, ca));
        out.text((px0 + pw + 12.0) * k, (py0 + 8.0) * k, "0", 20.0 * k, rgba(MUTED, ca));

        let s0 = 1.2;      // spring start (seconds)
        let win = 1.9;     // seconds shown across the plot
        let elapsed = clamp(t - s0, 0.0, win);
        let v = 0.0;
        if elapsed > 0.0 {
            let n = 72;
            let d = "";
            for i in 0..=n {
                let st = elapsed * i.to_float() / n.to_float();
                let sv = spring(st * fps, fps, 7.0, 1.0, 110.0);
                let x = (px0 + pw * st / win) * k;
                let y = (py0 - (py0 - py1) * sv) * k;
                d += if i == 0 { "M" } else { " L" };
                d += " " + x + " " + y;
                v = sv;
            }
            out.path(d, "", rgba(ORANGE, ca), 4.0 * k, 1.0);
            let hx = (px0 + pw * elapsed / win) * k;
            let hy = (py0 - (py0 - py1) * v) * k;
            out.circle(hx, hy, 16.0 * k, rgba(ORANGE, 0.25 * ca));
            out.circle(hx, hy, 8.0 * k, rgba(INK, ca));
        }

        // The animated object driven by the same value.
        let ox = x0 + 505.0;
        let oyc = y0 + 350.0;
        let box = scene();
        let half = 48.0;
        box.rect_stroke(-half, -half, half * 2.0, half * 2.0, rgba(ORANGE, ca), rgba(ORANGE_SOFT, ca), 3.0, 22.0);
        let sc = fmax(v, 0.001) * k;
        let ang = (1.0 - v) * 120.0;
        // world = s * R * (local + offset)  =>  offset = R^-1 * centre / s
        let rad = -ang * PI() / 180.0;
        let cxw = ox * k;
        let cyw = oyc * k;
        let ux = (cxw * cos(rad) - cyw * sin(rad)) / sc;
        let uy = (cxw * sin(rad) + cyw * cos(rad)) / sc;
        if v > 0.001 {
            out.group(box, ux, uy, sc, ang, 1.0);
        }
        let iv = (v * 100.0).round().to_int();
        let frac = "" + (iv % 100).abs();
        if frac.len() < 2 { frac = "0" + frac; }
        out.text((ox - 62.0) * k, (y0 + 520.0) * k, "v = " + (iv / 100) + "." + frac, 26.0 * k, rgba(MUTED, ca));
    }

    // ---------------------------------------------------------------- timeline
    let tl = ease_out(seg(t, 0.0, 0.7));
    let ta = tl * fo;
    let tx0 = 160.0;
    let tw = 1600.0;
    let ty = 900.0;
    out.round_rect(tx0 * k, ty * k, tw * tl * k, 6.0 * k, rgba(INK, 0.12 * ta), 3.0 * k);
    let head = tx0 + tw * p;
    out.round_rect(tx0 * k, ty * k, fmax(0.0, (head - tx0)) * tl * k, 6.0 * k, rgba(ORANGE, ta), 3.0 * k);

    for s in 0..6 {
        let sx = tx0 + tw * s.to_float() / T;
        if sx <= tx0 + tw * tl + 0.5 {
            out.rect((sx - 1.0) * k, (ty + 16.0) * k, 2.0 * k, 12.0 * k, rgba(INK, 0.3 * ta));
            out.text((sx - 8.0) * k, (ty + 56.0) * k, "" + s + "s", 22.0 * k, rgba(MUTED, ta));
        }
    }

    // Keyframes light up when the playhead passes them.
    let keys = [0.15, 0.35, 0.55, 1.05, 1.2, 1.75];
    for kt in keys {
        let kx = tx0 + tw * kt / T;
        let lit = t >= kt;
        let r = if lit { 9.0 } else { 7.0 };
        let c = if lit { rgba(ORANGE_SOFT, ta) } else { rgba(INK, 0.35 * ta) };
        out.path("M " + (kx * k) + " " + ((ty + 3.0 - r) * k) + " L " + ((kx + r) * k) + " " + ((ty + 3.0) * k)
            + " L " + (kx * k) + " " + ((ty + 3.0 + r) * k) + " L " + ((kx - r) * k) + " " + ((ty + 3.0) * k) + " Z",
            c, "", 0.0, 1.0);
    }

    // Playhead.
    out.rect((head - 1.5) * k, (ty - 34.0) * k, 3.0 * k, 46.0 * k, rgba(ORANGE, ta));
    out.circle(head * k, (ty + 3.0) * k, 11.0 * k, rgba(INK, ta));
    out.circle(head * k, (ty + 3.0) * k, 6.0 * k, rgba(ORANGE, ta));

    out.text(tx0 * k, (ty - 30.0) * k, "" + ctx.width + " × " + ctx.height + "  ·  " + fps.round().to_int() + " fps", 22.0 * k, rgba(MUTED, ta));
    out.text_box((tx0 + tw - 400.0) * k, (ty - 58.0) * k, 400.0 * k, 40.0 * k,
        "frame " + pad3(ctx.frame) + " / " + pad3(ctx.duration), 22.0 * k, 10.0 * k, 1, rgba(MUTED, ta), "", "end");

    out
}
