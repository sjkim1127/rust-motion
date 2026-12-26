//! Consolidated integration tests for `cli` to reduce link overhead.

#[path = "../common/mod.rs"]
mod common;

mod cli_agent_contract_tests;
#[cfg(feature = "rhai")]
mod documented_commands;
#[cfg(all(feature = "gpu", feature = "rhai"))]
mod gpu_sandbox_integration;
mod hybrid_and_studio_tests;
mod killer_templates_integration;
mod mcp_live_edit_tests;
mod native_media_integration;
mod render_formats_integration;
#[cfg(feature = "rhai")]
mod rhai_charts_integration;
mod rhai_layout_integration;
#[cfg(feature = "rhai")]
mod rhai_particles_gltf_integration;
#[cfg(feature = "rhai")]
mod rhai_render_integration;
#[cfg(feature = "rhai")]
mod rhai_sandbox_integration;
mod scene3d_command_tests;
mod serve_integration;
mod studio_live_edit_tests;
mod studio_mode_tests;
mod studio_scene_tests;
mod tier1_feature_coverage;
mod tier2_boundary_cases;
mod tier3_subsystem_integration;
mod tier4_acceptance_scenario;
mod vector_cli_tests;
