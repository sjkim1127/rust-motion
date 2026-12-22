//! Deterministic limits shared by the text parser, HIR/LIR validator and binary decoder.
//!
//! The limits are part of the v1 contract: invalid input over a limit is reported as a
//! structured diagnostic instead of allocating unbounded memory or recursing without a bound.

/// Maximum size of a text (DSL or JSON) source accepted by the crate, in bytes (16 MiB).
pub const MAX_SOURCE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum size of a compiled VEX binary accepted by the decoder, in bytes (256 MiB).
pub const MAX_BINARY_BYTES: usize = 256 * 1024 * 1024;
/// Maximum width or height of a scene, in pixels.
pub const MAX_DIMENSION: u32 = 16_384;
/// Maximum number of frames in a scene timeline.
pub const MAX_DURATION_FRAMES: u32 = 1_000_000;
/// Maximum number of nodes (groups and shapes) in one scene.
pub const MAX_NODES: usize = 100_000;
/// Maximum nesting depth of groups in one scene.
pub const MAX_DEPTH: usize = 128;
/// Maximum byte length of a node id.
pub const MAX_ID_LEN: usize = 64;
/// Maximum total number of path commands in one scene.
pub const MAX_PATH_COMMANDS: usize = 1_000_000;
/// Maximum total number of keyframes in one scene.
pub const MAX_KEYFRAMES: usize = 1_000_000;
/// Maximum number of animation tracks in one scene.
pub const MAX_TRACKS: usize = 100_000;
/// Maximum total number of stroke dash values in one scene.
pub const MAX_DASH_VALUES: usize = 100_000;
/// Maximum number of layers (one per node before optimisation) in a compiled scene.
pub const MAX_LAYERS: usize = MAX_NODES;
/// Maximum number of draw/scope commands in a compiled scene.
pub const MAX_COMMANDS: usize = MAX_NODES * 3;
/// Maximum numerator or denominator accepted in a frame rate.
pub const MAX_FPS_NUMERATOR_OR_DENOMINATOR: u32 = 1_000_000;
