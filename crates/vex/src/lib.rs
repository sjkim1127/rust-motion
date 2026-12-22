//! # VEX — a typed vector graphics and motion IR (experimental)
//!
//! VEX is Rust Motion's agent-friendly native vector graphics and motion representation. It is
//! deliberately not an XML, CSS or DOM format: a scene is typed HIR (groups, shapes, paints,
//! transforms and integer-frame keyframe tracks), compiled to flat LIR tables and commands, then
//! stored in a versioned, checksummed VEX v1 binary container.
//!
//! The name VEX is a working codename for Rust Motion's internal vector IR; the standalone format
//! and SDK are future work. The crate currently provides:
//!
//! - [`hir`]: typed scene/timeline model shared by all front ends;
//! - [`dsl`]: declarative text front end with spans and a canonical formatter;
//! - [`json`]: typed JSON HIR front end (schema at `schemas/vex-hir-v1.schema.json`);
//! - [`validate`]: deterministic semantic validation with stable `VEX_*` diagnostic codes;
//! - [`compile`]: HIR-to-LIR compilation;
//! - [`lir`]: flat typed tables, draw commands and resolved timeline targets;
//! - [`binary`]: canonical v1 binary encoder, decoder and container inspector;
//! - [`eval`]: pure, frame-independent timeline evaluation;
//! - [`limits`]: documented v1 resource limits.
//!
//! ## Example
//!
//! ```
//! use rust_motion_vex::{compile, binary, dsl, eval};
//!
//! let source = r#"
//! scene 640x360 fps 30 frames 31 {
//!   background #101010;
//!   circle logo {
//!     center 320 180;
//!     radius 40;
//!     fill #ff4d8d;
//!   }
//!   animate logo {
//!     opacity {
//!       keyframe 0 = 0;
//!       keyframe 30 = 1;
//!     }
//!   }
//! }
//! "#;
//! let scene = dsl::parse(source).expect("valid DSL");
//! let lir = compile::compile_scene(&scene).expect("compiles");
//! let bytes = binary::encode(&lir).expect("encodes");
//! let decoded = binary::decode(&bytes).expect("decodes");
//! let frame = eval::evaluate_frame(&decoded, 15).expect("frame 15 exists");
//! assert_eq!(frame.frame, 15);
//! assert!((frame.draws[0].opacity - 0.5).abs() < 1e-6);
//! ```
//!
//! The example is intentionally minimal; downstream code lowers [`eval::Frame`] draws into
//! Rust Motion's CPU/GPU `Scene` in the CPU backend milestone.

#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unimplemented,
        clippy::todo,
        clippy::unreachable
    )
)]

pub mod binary;
pub mod compile;
pub mod dsl;
pub mod error;
pub mod eval;
pub mod hir;
pub mod json;
pub mod limits;
pub mod lir;
pub mod validate;

pub use binary::{decode as decode_binary, encode as encode_binary, inspect as inspect_binary};
pub use compile::compile_scene;
pub use dsl::{format_scene, parse as parse_dsl};
pub use error::{Diagnostic, ErrorCode, Severity, Span};
pub use eval::{evaluate_frame, Affine2D, DrawOp, Frame};
pub use hir::{
    Animation, Channel, Color, Easing, Fill, FillRule, FrameRate, Geometry, GroupNode, Keyframe,
    KeyframeValue, LineCap, LineJoin, Node, PathCommand, Scene, ShapeNode, Stroke, Track,
    Transform, HIR_VERSION,
};
pub use json::parse as parse_json;
pub use lir::{Command, Layer, Lir, LirTrack, SceneSummary, Stats, TrackTarget};
pub use validate::{validate_lir, validate_scene};
