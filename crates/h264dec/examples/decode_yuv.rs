//! `decode_yuv in.h264 out.yuv` decodes an Annex-B stream to raw yuv420p (debug / oracle comparison).
use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let data = std::fs::read(&args[1]).expect("read input");
    let mut out = std::fs::File::create(&args[2]).expect("create output");
    let mut dec = rust_motion_h264dec::Decoder::new();
    let mut n = 0;
    let mut all = Vec::new();
    match dec.decode(&data, 0) {
        Ok(pics) => {
            for p in pics {
                let b = p.to_yuv420();
                out.write_all(&b).expect("write");
                all.extend_from_slice(&b);
                n += 1;
            }
        }
        Err(e) => eprintln!("decode error: {e}"),
    }
    for p in dec.flush() {
        let b = p.to_yuv420();
        out.write_all(&b).expect("write");
        all.extend_from_slice(&b);
        n += 1;
    }
    if let Some(e) = dec.take_error() {
        eprintln!("flush error: {e}");
    }
    eprintln!(
        "{n} frames crc32 {:08x}",
        rust_motion_bitstream::crc32(&all)
    );
}
