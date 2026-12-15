// Bakes the static backdrop for fission_demo.rhai: gradient, grid and the
// stacked soft radial glows at t = 0. Rendering those ~90 fullscreen-ish
// translucent discs every frame dominated GPU fill time; the demo now blits
// this 1:1 as one cached image and only keeps the drifting dust dynamic.
//
//   rust-motion render --script bake_background.rhai --width 1920 --height 1080 \
//     --fps 60 --duration 1 --frame-start 0 --frame-end 0 --codec png \
//     --output background.png

fn rgba(c, a) {
    let v = (clamp(a, 0.0, 1.0) * 255.0).round().to_int();
    let h = to_hex(v);
    if h.len() < 2 { h = "0" + h; }
    c + h
}

fn render(ctx, props) {
    let out = scene();
    out.linear_gradient(0.0, 0.0, 1920.0, 1080.0, 135.0, "#070A14", "#0E1426");

    // Fine grid
    let gx = 0.0;
    while gx <= 1920.0 {
        out.rect(gx, 0.0, 1.0, 1080.0, rgba("#94A3D6", 0.032));
        gx += 64.0;
    }
    let gy = 0.0;
    while gy <= 1080.0 {
        out.rect(0.0, gy, 1920.0, 1.0, rgba("#94A3D6", 0.032));
        gy += 64.0;
    }

    // Soft radial glows (stacked translucent discs)
    for i in 0..36 {
        let f = (i + 1).to_float() / 36.0;
        out.circle(330.0, 70.0, 760.0 * f, rgba("#3E85FB", 0.0076));
    }
    for i in 0..36 {
        let f = (i + 1).to_float() / 36.0;
        out.circle(1650.0, 1010.0, 700.0 * f, rgba("#C13FD6", 0.0068));
    }
    for i in 0..20 {
        let f = (i + 1).to_float() / 20.0;
        out.circle(1320.0, 120.0, 420.0 * f, rgba("#FF7A2F", 0.004));
    }
    out
}
