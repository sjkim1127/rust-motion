//! `yuvcmp a.yuv b.yuv width height` prints the first differing frame / plane / position.
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let x = std::fs::read(&a[1]).expect("a");
    let y = std::fs::read(&a[2]).expect("b");
    let (w, h): (usize, usize) = (a[3].parse().expect("w"), a[4].parse().expect("h"));
    let fs = w * h * 3 / 2;
    println!(
        "sizes {} {} (frames {} {})",
        x.len(),
        y.len(),
        x.len() / fs,
        y.len() / fs
    );
    let n = x.len().min(y.len());
    let mut bad_frames = 0;
    for f in 0..n / fs {
        let (fa, fb) = (&x[f * fs..(f + 1) * fs], &y[f * fs..(f + 1) * fs]);
        if fa != fb {
            bad_frames += 1;
            if bad_frames <= 3 {
                let i = fa.iter().zip(fb).position(|(p, q)| p != q).unwrap();
                let (plane, pw, off) = if i < w * h {
                    ("Y", w, i)
                } else if i < w * h * 5 / 4 {
                    ("U", w / 2, i - w * h)
                } else {
                    ("V", w / 2, i - w * h * 5 / 4)
                };
                let cnt = fa.iter().zip(fb).filter(|(p, q)| p != q).count();
                println!("frame {f} differs: first at {plane} ({}, {}) mb ({}, {}): {} vs {}; {cnt} samples differ", off % pw, off / pw, off % pw / if plane == "Y" { 16 } else { 8 }, off / pw / if plane == "Y" { 16 } else { 8 }, fa[i], fb[i]);
            }
        }
    }
    println!("{bad_frames} differing frames of {}", n / fs);
}
