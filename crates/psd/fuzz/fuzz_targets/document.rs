#![no_main]

use libfuzzer_sys::fuzz_target;
use rust_motion_psd::PsdFile;

// A whole PSD/PSB document: the parse (header, resources, layer and mask info, merged image),
// the layer tree, every layer's channels and mask decoded to pixels, and the merged composite.
// Errors are expected on arbitrary bytes; only panics, overflows, OOM and timeouts are bugs.
fuzz_target!(|data: &[u8]| {
    let Ok((file, merged)) = PsdFile::from_bytes_and_merged(data, |_| true) else {
        return;
    };
    drop(merged);
    let _ = file.validate();
    let _ = file.layer_tree();
    let _ = file.resolution();
    let _ = file.has_real_merged_data();
    let _ = file.unreadable_layer_block();
    for layer in file.iter_layers() {
        let _ = layer.name();
        let _ = layer.rgba8();
        let _ = layer.user_mask();
    }
    let _ = file.composite_rgba8();
});
