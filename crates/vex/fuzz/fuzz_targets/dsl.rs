#![no_main]

use libfuzzer_sys::fuzz_target;

// Valid UTF-8 text exercises the DSL lexer/parser, JSON HIR front end, semantic validator,
// canonical formatter round-trip, compiler, binary codec and frame evaluator. Any failure is a
// structured diagnostic; panics and overflow are bugs.
fuzz_target!(|data: &[u8]| {
    let Ok(source) = std::str::from_utf8(data) else {
        return;
    };
    let _ = rust_motion_vex::json::parse(source);
    if let Ok(scene) = rust_motion_vex::dsl::parse(source) {
        let formatted = rust_motion_vex::dsl::format_scene(&scene);
        let _ = rust_motion_vex::dsl::parse(&formatted);
        if let Ok(lir) = rust_motion_vex::compile::compile_scene(&scene) {
            let _ = rust_motion_vex::eval::evaluate_frame(&lir, 0);
            if let Ok(bytes) = rust_motion_vex::binary::encode(&lir) {
                let _ = rust_motion_vex::binary::decode(&bytes);
            }
        }
    }
});
