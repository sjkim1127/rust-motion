//! Consolidated integration tests for `rasterizer` to reduce link overhead.

mod affinity_tests;
mod ai_vision_matting_tests;
mod alpha_contract;
mod animated_stroke_tests;
mod e2e_rasterizer_tier1_tier2;
mod fit_text_challenge;
mod font_fallback_tests;
mod frame_cache_tests;
mod genai_math_schedule_media_tests;
mod hdr_panorama_tests;
mod image_filters_tests;
mod layout_text_fitting_tests;
mod lottie_and_emoji_tests;
mod native_vision_meta_scenes_tests;
mod raw_lut_optics_tests;
mod unified_engine_e2e;
mod vector_warp_trace_tests;
mod visual_effects_tests;
mod wasm_plugins_tests;
