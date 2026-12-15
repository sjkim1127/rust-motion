#![no_main]

use std::collections::HashSet;

use libfuzzer_sys::fuzz_target;
use rust_motion_cfb::{CompoundFile, EntryKind};

// Open a compound file, walk the directory tree from the root and read every stream both by
// entry id and by path. Errors are expected on arbitrary bytes; only panics, overflows, OOM and
// timeouts are bugs.
fuzz_target!(|data: &[u8]| {
    let _ = rust_motion_cfb::sniff(data);
    let Ok(cf) = CompoundFile::open(data) else {
        return;
    };
    let _ = cf.sector_size();
    let _ = cf.root();
    // Iterative walk; the visited set only keeps this harness finite if the parser ever
    // returned a cyclic tree (which would itself be a bug worth looking at).
    let mut seen = HashSet::new();
    let mut stack = vec![(0usize, String::new())];
    while let Some((id, path)) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(entry) = cf.entry(id) else { continue };
        if entry.kind == EntryKind::Stream {
            let _ = cf.read(id);
            let _ = cf.read_path(&path);
        }
        for &child in &entry.children {
            if let Some(c) = cf.entry(child) {
                let _ = cf.child(id, &c.name);
                let child_path = if path.is_empty() {
                    c.name.clone()
                } else {
                    format!("{path}/{}", c.name)
                };
                stack.push((child, child_path));
            }
        }
    }
    // Entries not reachable from the root (orphans, unallocated slots).
    for id in 0..cf.entries.len() {
        let _ = cf.read(id);
    }
});
