//! Declarative, ID-addressed 3D scene documents (#249).
//!
//! An agent describes *what* is in the scene and *how objects relate*: "the cup rests on the
//! table", "the lamp stands 10 cm left of the table", "frame all three with a 10% margin". The
//! engine resolves those relations into transforms ([`resolve`]) and reports facts about the result
//! ([`inspect`]), so the agent never projects coordinates by hand.
//!
//! Conventions: world units are meters, +Y is up, the scene is right-handed and the default
//! "front" view looks from +Z toward -Z. Nodes form a flat list; relations refer to other nodes by
//! `id`. Resolution is a pure function of the document (and of the meshes of referenced asset
//! files), so the same document always gives the same transforms.
//!
//! This is the first slice of #249: `place.on`, `place.next_to`, `camera.frame`, and inspection of
//! bounds, screen boxes, frame clipping and bounding-box interpenetration. Occlusion, ID masks,
//! intent-level animation and constraint solving are not implemented.

mod error;
mod inspect;
mod patch;
mod picture;
mod resolve;
mod schema;

#[cfg(test)]
mod tests;

pub use error::{DocumentError, PatchError};
pub use inspect::{
    inspect, AabbFacts, CameraFacts, FramedFacts, InFrame, InspectReport, Interpenetration,
    NodeFacts, ScreenBox, ViewportFacts,
};
pub use patch::{apply_patch, PatchOp};
pub use picture::{render_png, Picture};
pub use resolve::{
    gltf_mesh_from_bytes, no_assets, read_gltf_mesh, resolve, ModelCache, ResolvedCamera,
    ResolvedNode, ResolvedScene, MAX_ASSET_BYTES,
};
pub use schema::{
    CameraSpec, FrameSpec, FrameView, LightSpec, MaterialSpec, NodeSpec, PlaceSide, Placement,
    Scale, Scene3DDocument, ShapeSpec, Viewport, DOCUMENT_VERSION,
};
