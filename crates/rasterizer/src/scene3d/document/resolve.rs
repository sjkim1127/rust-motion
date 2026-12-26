//! Validation and resolution: relations become transforms, and the document becomes a [`Scene3D`].

use super::error::DocumentError;
use super::schema::{
    CameraSpec, FrameSpec, FrameView, LightSpec, NodeSpec, PlaceSide, Placement, Scene3DDocument,
    ShapeSpec, Viewport, DOCUMENT_VERSION,
};
use crate::mesh3d::{Mat4, Mesh3D, Quat, Vec3};
use crate::scene::Color;
use crate::scene3d::{
    Aabb3D, Geometry3D, Material3D, Node3D, Scene3D, Scene3DBackground, Scene3DCamera,
    Scene3DLight, Transform3D,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

/// Largest glTF file a scene may reference.
pub const MAX_ASSET_BYTES: u64 = 256 * 1024 * 1024;

/// Longest accepted node id, in bytes. Reports repeat ids (each interpenetrating pair names two),
/// so one long id would be copied many times over.
const MAX_ID_BYTES: usize = 256;

/// Largest accepted viewport side, in pixels.
const MAX_VIEWPORT_SIDE: u32 = 16_384;

/// Tessellation of curved primitives. Fixed, so that bounds are reproducible.
const SPHERE_RINGS: usize = 16;
const SPHERE_SECTORS: usize = 32;
const CYLINDER_SEGMENTS: usize = 32;
const TORUS_MAJOR_SEGMENTS: usize = 48;
const TORUS_MINOR_SEGMENTS: usize = 16;

/// A node after resolution.
#[derive(Debug, Clone)]
pub struct ResolvedNode {
    pub id: String,
    /// World transform (translation in meters). For boxes the scale includes the box size.
    pub transform: Transform3D,
    /// Bounds of the transformed mesh vertices.
    pub world_aabb: Aabb3D,
    /// The untransformed mesh that is rendered.
    pub mesh: Arc<Mesh3D>,
}

impl ResolvedNode {
    pub fn world_matrix(&self) -> Mat4 {
        self.transform.to_mat4()
    }
}

/// The camera after resolution.
#[derive(Debug, Clone)]
pub struct ResolvedCamera {
    pub camera: Scene3DCamera,
    /// The framing request with its targets made explicit, when the camera was framed.
    pub framed: Option<FrameSpec>,
}

/// A fully resolved document.
#[derive(Debug, Clone)]
pub struct ResolvedScene {
    pub viewport: Viewport,
    pub camera: ResolvedCamera,
    /// Nodes in document order.
    pub nodes: Vec<ResolvedNode>,
    /// The renderable scene graph, e.g. for [`crate::scene3d::render_scene3d_software`].
    pub scene: Scene3D,
}

impl ResolvedScene {
    pub fn node(&self, id: &str) -> Option<&ResolvedNode> {
        self.nodes.iter().find(|node| node.id == id)
    }
}

/// An asset loader for documents that may not reference files: every `gltf` shape fails.
pub fn no_assets(path: &str) -> Result<Arc<Mesh3D>, String> {
    Err(format!(
        "asset files cannot be read in this context ('{path}')"
    ))
}

/// Decode a `.glb` (binary) or self-contained `.gltf` file into a mesh in the file's own units.
pub fn gltf_mesh_from_bytes(bytes: &[u8]) -> Result<Mesh3D, String> {
    // A scene document never plays a model's animations, so they are not decoded.
    let model = crate::gltf::parse_mesh(bytes)?;
    // The parser normalizes vertices to a unit size around the origin; undo that so the mesh keeps
    // its authored dimensions.
    let scale = model.rest_scale;
    if !scale.is_finite() || scale <= 0.0 {
        return Err("the model has degenerate bounds".to_string());
    }
    let center = model.rest_center;
    let mut mesh = model.mesh;
    for vertex in &mut mesh.vertices {
        *vertex = Vec3::new(
            vertex.x / scale + center.x,
            vertex.y / scale + center.y,
            vertex.z / scale + center.z,
        );
    }
    Ok(mesh)
}

/// Read the `.glb` or `.gltf` file `file` as a mesh in the file's own units.
///
/// Where the file lies is not judged here: resolve an untrusted path with
/// [`crate::security::MediaRoot`] first.
///
/// # Errors
///
/// Returns a message for anything but a regular file (reading a FIFO or a device need never end),
/// for a file larger than [`MAX_ASSET_BYTES`], and for one that cannot be read or decoded.
pub fn read_gltf_mesh(file: &Path) -> Result<Mesh3D, String> {
    let found = std::fs::metadata(file).map_err(|error| error.to_string())?;
    if !found.is_file() {
        return Err("it is not a file".to_string());
    }
    let size = found.len();
    if size > MAX_ASSET_BYTES {
        return Err(format!(
            "the file is {size} bytes; the limit is {MAX_ASSET_BYTES}"
        ));
    }
    let bytes = std::fs::read(file).map_err(|error| error.to_string())?;
    gltf_mesh_from_bytes(&bytes)
}

/// The models read for one scene. Each file is decoded once, however its path is written, so that
/// many spellings of one path do not hold many copies of the model.
#[derive(Debug, Default)]
pub struct ModelCache {
    meshes: HashMap<FileIdentity, Arc<Mesh3D>>,
}

impl ModelCache {
    /// [`read_gltf_mesh`], or the mesh already read from the same file.
    ///
    /// # Errors
    ///
    /// As for [`read_gltf_mesh`].
    pub fn read(&mut self, file: &Path) -> Result<Arc<Mesh3D>, String> {
        let identity = identity(file).map_err(|error| error.to_string())?;
        if let Some(mesh) = self.meshes.get(&identity) {
            return Ok(Arc::clone(mesh));
        }
        let mesh = Arc::new(read_gltf_mesh(file)?);
        self.meshes.insert(identity, Arc::clone(&mesh));
        Ok(mesh)
    }
}

/// What stays the same under every name of a file: its device and inode.
#[cfg(unix)]
type FileIdentity = (u64, u64);

#[cfg(unix)]
fn identity(file: &Path) -> std::io::Result<FileIdentity> {
    use std::os::unix::fs::MetadataExt as _;
    let found = std::fs::metadata(file)?;
    Ok((found.dev(), found.ino()))
}

/// Without inodes, the canonical path, which has the names as they are stored.
#[cfg(not(unix))]
type FileIdentity = std::path::PathBuf;

#[cfg(not(unix))]
fn identity(file: &Path) -> std::io::Result<FileIdentity> {
    file.canonicalize()
}

/// Validate a document and resolve every relation into a transform.
///
/// `load_asset` turns a `gltf` shape path into a mesh; pass [`no_assets`] when files are not
/// allowed. Each path is requested once per call. A loader that reads files should read them
/// through a [`ModelCache`], because different paths can name one file.
pub fn resolve(
    document: &Scene3DDocument,
    load_asset: &mut dyn FnMut(&str) -> Result<Arc<Mesh3D>, String>,
) -> Result<ResolvedScene, DocumentError> {
    validate(document)?;

    let mut assets: HashMap<&str, Arc<Mesh3D>> = HashMap::new();
    let mut shapes = Vec::with_capacity(document.nodes.len());
    for node in &document.nodes {
        shapes.push(shape_of(node, &mut assets, load_asset)?);
    }

    let index: HashMap<&str, usize> = document
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node.id.as_str(), i))
        .collect();

    let mut translations: Vec<Option<Vec3>> = vec![None; document.nodes.len()];
    for start in 0..document.nodes.len() {
        // Each node depends on at most one other, so the dependencies form chains.
        let mut chain = Vec::new();
        let mut on_chain = HashSet::new();
        let mut current = Some(start);
        while let Some(i) = current {
            if translations[i].is_some() {
                break;
            }
            if !on_chain.insert(i) {
                let first = chain.iter().position(|&c| c == i).unwrap_or(0);
                let mut cycle: Vec<String> = chain[first..]
                    .iter()
                    .map(|&c: &usize| document.nodes[c].id.clone())
                    .collect();
                cycle.push(document.nodes[i].id.clone());
                return Err(DocumentError::RelationCycle { cycle });
            }
            chain.push(i);
            current = dependency(&document.nodes[i]).and_then(|id| index.get(id).copied());
        }
        for &i in chain.iter().rev() {
            let node = &document.nodes[i];
            let local = shapes[i].local_aabb;
            let translation = match &node.place {
                None => node
                    .position
                    .map_or(Vec3::default(), |[x, y, z]| Vec3::new(x, y, z)),
                Some(place) => {
                    let target_id = dependency(node).unwrap_or_default();
                    let Some(&target) = index.get(target_id) else {
                        return Err(DocumentError::MissingId {
                            referrer: node.id.clone(),
                            missing: target_id.to_string(),
                        });
                    };
                    let target_box = shifted(shapes[target].local_aabb, translations[target]);
                    if !is_usable(&target_box) {
                        return Err(DocumentError::EmptyBounds {
                            id: target_id.to_string(),
                        });
                    }
                    if !is_usable(&local) {
                        return Err(DocumentError::EmptyBounds {
                            id: node.id.clone(),
                        });
                    }
                    place_against(place, &local, &target_box)
                }
            };
            translations[i] = Some(translation);
        }
    }

    let mut nodes = Vec::with_capacity(document.nodes.len());
    for ((node, shape), translation) in document.nodes.iter().zip(shapes).zip(translations) {
        let translation = translation.unwrap_or_default();
        let transform =
            Transform3D::from_translation_rotation_scale(translation, shape.rotation, shape.scale);
        nodes.push(ResolvedNode {
            id: node.id.clone(),
            transform,
            world_aabb: shifted(shape.local_aabb, Some(translation)),
            mesh: shape.mesh,
        });
    }

    let camera = resolve_camera(document, &nodes)?;
    let scene = build_scene(document, &nodes, camera.camera)?;
    Ok(ResolvedScene {
        viewport: document.viewport,
        camera,
        nodes,
        scene,
    })
}

/// The node a placement refers to.
fn dependency(node: &NodeSpec) -> Option<&str> {
    let place = node.place.as_ref()?;
    place.on.as_deref().or(place.next_to.as_deref())
}

fn is_usable(aabb: &Aabb3D) -> bool {
    !aabb.is_empty()
        && [aabb.min, aabb.max]
            .iter()
            .all(|v| v.x.is_finite() && v.y.is_finite() && v.z.is_finite())
}

fn shifted(aabb: Aabb3D, by: Option<Vec3>) -> Aabb3D {
    let t = by.unwrap_or_default();
    Aabb3D::new(
        Vec3::new(aabb.min.x + t.x, aabb.min.y + t.y, aabb.min.z + t.z),
        Vec3::new(aabb.max.x + t.x, aabb.max.y + t.y, aabb.max.z + t.z),
    )
}

/// The translation that puts a node with `local` bounds (rotation and scale applied, not yet
/// translated) in the requested relation to `target` world bounds.
fn place_against(place: &Placement, local: &Aabb3D, target: &Aabb3D) -> Vec3 {
    let local_center = local.center();
    let target_center = target.center();
    // Defaults: centered on the target horizontally, standing on the target's floor level.
    let mut x = target_center.x - local_center.x;
    let mut y = target.min.y - local.min.y;
    let mut z = target_center.z - local_center.z;
    if place.on.is_some() {
        let [dx, dz] = place.offset.unwrap_or([0.0, 0.0]);
        x += dx;
        z += dz;
        y = target.max.y - local.min.y;
    } else {
        let gap = place.gap.unwrap_or(0.0);
        match place.side.unwrap_or(PlaceSide::Right) {
            PlaceSide::Left => x = target.min.x - gap - local.max.x,
            PlaceSide::Right => x = target.max.x + gap - local.min.x,
            PlaceSide::Front => z = target.max.z + gap - local.min.z,
            PlaceSide::Back => z = target.min.z - gap - local.max.z,
        }
    }
    Vec3::new(x, y, z)
}

struct Shape {
    mesh: Arc<Mesh3D>,
    rotation: Quat,
    scale: Vec3,
    /// Bounds of the mesh after rotation and scale, before translation.
    local_aabb: Aabb3D,
}

fn shape_of<'a>(
    node: &'a NodeSpec,
    assets: &mut HashMap<&'a str, Arc<Mesh3D>>,
    load_asset: &mut dyn FnMut(&str) -> Result<Arc<Mesh3D>, String>,
) -> Result<Shape, DocumentError> {
    let [sx, sy, sz] = node.scale.axes();
    let (scale, mesh) = match &node.shape {
        ShapeSpec::Box { size } => (
            Vec3::new(sx * size[0], sy * size[1], sz * size[2]),
            Arc::new(geometry_of(&node.shape).to_mesh()),
        ),
        ShapeSpec::Gltf { path } => {
            let mesh = match assets.get(path.as_str()) {
                Some(mesh) => Arc::clone(mesh),
                None => {
                    let mesh = load_asset(path).map_err(|reason| DocumentError::Asset {
                        id: node.id.clone(),
                        path: path.clone(),
                        reason,
                    })?;
                    assets.insert(path.as_str(), Arc::clone(&mesh));
                    mesh
                }
            };
            (Vec3::new(sx, sy, sz), mesh)
        }
        other => (
            Vec3::new(sx, sy, sz),
            Arc::new(geometry_of(other).to_mesh()),
        ),
    };
    let [rx, ry, rz] = node.rotation_deg;
    let rotation = if node.rotation_deg == [0.0; 3] {
        Quat::IDENTITY
    } else {
        Quat::from_euler(rx.to_radians(), ry.to_radians(), rz.to_radians())
    };
    let oriented = Mat4::from_translation_rotation_scale(Vec3::default(), rotation, scale);
    let points: Vec<Vec3> = mesh
        .vertices
        .iter()
        .map(|&v| oriented.transform_point(v))
        .collect();
    Ok(Shape {
        mesh,
        rotation,
        scale,
        local_aabb: Aabb3D::from_points(&points),
    })
}

fn resolve_camera(
    document: &Scene3DDocument,
    nodes: &[ResolvedNode],
) -> Result<ResolvedCamera, DocumentError> {
    let spec = &document.camera;
    let mut camera = Scene3DCamera {
        fov_y_deg: spec.fov_y_deg,
        near_clip: spec.near,
        far_clip: spec.far,
        ..Scene3DCamera::default()
    };
    if let (Some(position), Some(target)) = (spec.position, spec.target) {
        camera.position = Vec3::new(position[0], position[1], position[2]);
        camera.target = Vec3::new(target[0], target[1], target[2]);
        return Ok(ResolvedCamera {
            camera,
            framed: None,
        });
    }

    let mut frame = spec.frame.clone().unwrap_or_default();
    if frame.targets.is_empty() {
        frame.targets = nodes.iter().map(|node| node.id.clone()).collect();
    }
    if frame.targets.is_empty() {
        return Err(DocumentError::invalid(
            "camera.frame",
            "there are no nodes to frame; add nodes or place the camera with 'position' and 'target'",
        ));
    }
    let mut bounds = Aabb3D::default();
    for id in &frame.targets {
        let node =
            nodes
                .iter()
                .find(|node| &node.id == id)
                .ok_or_else(|| DocumentError::MissingId {
                    referrer: "camera.frame.targets".to_string(),
                    missing: id.clone(),
                })?;
        if !is_usable(&node.world_aabb) {
            return Err(DocumentError::EmptyBounds { id: id.clone() });
        }
        bounds = bounds.union(&node.world_aabb);
    }

    let aspect = document.viewport.width as f32 / document.viewport.height as f32;
    frame_bounds(&mut camera, &bounds, frame.view, frame.margin, aspect);
    Ok(ResolvedCamera {
        camera,
        framed: Some(frame),
    })
}

/// Direction from the framed center toward the camera, and the world up vector.
fn view_axes(view: FrameView) -> (Vec3, Vec3) {
    let up = Vec3::new(0.0, 1.0, 0.0);
    match view {
        FrameView::Front => (Vec3::new(0.0, 0.0, 1.0), up),
        FrameView::Back => (Vec3::new(0.0, 0.0, -1.0), up),
        FrameView::Left => (Vec3::new(-1.0, 0.0, 0.0), up),
        FrameView::Right => (Vec3::new(1.0, 0.0, 0.0), up),
        FrameView::Top => (Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, -1.0)),
        // About 37 degrees right of front and 24 degrees above the horizon.
        FrameView::ThreeQuarter => (Vec3::new(0.6, 0.45, 0.8).normalize(), up),
    }
}

/// Place the camera on the `view` axis through the center of `bounds`, at the smallest distance
/// at which every corner of `bounds` projects inside the frame shrunk by `margin` on each side.
fn frame_bounds(
    camera: &mut Scene3DCamera,
    bounds: &Aabb3D,
    view: FrameView,
    margin: f32,
    aspect: f32,
) {
    let (to_camera, up) = view_axes(view);
    let forward = -to_camera;
    let right = forward.cross(up).normalize();
    let true_up = right.cross(forward).normalize();

    let fill = 1.0 - 2.0 * margin;
    let tan_v = (camera.fov_y_deg.to_radians() * 0.5).tan() * fill;
    let tan_h = tan_v * aspect;
    let center = bounds.center();
    let near = camera.near_clip;

    let mut distance = 2.0 * near;
    let mut farthest = 0.0f32;
    for corner in corners(bounds) {
        let q = Vec3::new(
            corner.x - center.x,
            corner.y - center.y,
            corner.z - center.z,
        );
        let (x, y, z) = (q.dot(right), q.dot(true_up), q.dot(forward));
        distance = distance
            .max(x.abs() / tan_h - z)
            .max(y.abs() / tan_v - z)
            .max(2.0 * near - z);
        farthest = farthest.max(z);
    }
    camera.position = Vec3::new(
        center.x - forward.x * distance,
        center.y - forward.y * distance,
        center.z - forward.z * distance,
    );
    camera.target = center;
    camera.up = up;
    let needed_far = (distance + farthest) * 1.5;
    if needed_far > camera.far_clip {
        camera.far_clip = needed_far;
    }
}

pub(crate) fn corners(aabb: &Aabb3D) -> [Vec3; 8] {
    let (a, b) = (aabb.min, aabb.max);
    [
        Vec3::new(a.x, a.y, a.z),
        Vec3::new(b.x, a.y, a.z),
        Vec3::new(a.x, b.y, a.z),
        Vec3::new(b.x, b.y, a.z),
        Vec3::new(a.x, a.y, b.z),
        Vec3::new(b.x, a.y, b.z),
        Vec3::new(a.x, b.y, b.z),
        Vec3::new(b.x, b.y, b.z),
    ]
}

fn build_scene(
    document: &Scene3DDocument,
    nodes: &[ResolvedNode],
    camera: Scene3DCamera,
) -> Result<Scene3D, DocumentError> {
    let background = match &document.background {
        None => Scene3DBackground::Transparent,
        Some(css) => Scene3DBackground::Solid {
            color: color(css, "background")?,
        },
    };
    let mut scene = Scene3D::new()
        .with_camera(camera)
        .with_background(background);
    match &document.lights {
        None => {
            scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.35));
            scene.add_light(Scene3DLight::directional(
                Vec3::new(-0.4, -1.0, -0.6),
                Color::WHITE,
                0.9,
            ));
        }
        Some(lights) => {
            for (i, light) in lights.iter().enumerate() {
                let field = format!("lights[{i}].color");
                scene.add_light(match light {
                    LightSpec::Ambient {
                        color: c,
                        intensity,
                    } => Scene3DLight::ambient(color(c, &field)?, *intensity),
                    LightSpec::Directional {
                        direction: [x, y, z],
                        color: c,
                        intensity,
                    } => Scene3DLight::directional(
                        Vec3::new(*x, *y, *z),
                        color(c, &field)?,
                        *intensity,
                    ),
                    LightSpec::Point {
                        position: [x, y, z],
                        color: c,
                        intensity,
                        range,
                    } => Scene3DLight::point(
                        Vec3::new(*x, *y, *z),
                        color(c, &field)?,
                        *intensity,
                        *range,
                    ),
                });
            }
        }
    }
    for (spec, node) in document.nodes.iter().zip(nodes) {
        let material = &spec.material;
        let base = color(
            &material.color,
            &format!("nodes.{}.material.color", spec.id),
        )?;
        let geometry = match &spec.shape {
            ShapeSpec::Gltf { .. } => Geometry3D::Mesh(Arc::clone(&node.mesh)),
            _ => geometry_of(&spec.shape),
        };
        scene.add_node(
            Node3D::new(
                geometry,
                Material3D::pbr(base, material.metallic, material.roughness),
            )
            .with_id(spec.id.clone())
            .with_transform(node.transform),
        );
    }
    Ok(scene)
}

fn geometry_of(shape: &ShapeSpec) -> Geometry3D {
    match *shape {
        ShapeSpec::Sphere { radius } => Geometry3D::Sphere {
            radius,
            rings: SPHERE_RINGS,
            sectors: SPHERE_SECTORS,
        },
        ShapeSpec::Cylinder { radius, height } => Geometry3D::Cylinder {
            radius,
            height,
            segments: CYLINDER_SEGMENTS,
        },
        ShapeSpec::Torus {
            major_radius,
            minor_radius,
        } => Geometry3D::Torus {
            r_major: major_radius,
            r_minor: minor_radius,
            segs_major: TORUS_MAJOR_SEGMENTS,
            segs_minor: TORUS_MINOR_SEGMENTS,
        },
        ShapeSpec::Plane { width, depth } => Geometry3D::Plane {
            width,
            height: depth,
            subdivisions: 1,
        },
        ShapeSpec::Box { .. } | ShapeSpec::Gltf { .. } => Geometry3D::Cube { size: 1.0 },
    }
}

fn color(css: &str, field: &str) -> Result<Color, DocumentError> {
    Color::from_css(css).ok_or_else(|| {
        DocumentError::invalid(
            field,
            format!("'{css}' is not a CSS color such as '#c0392b'"),
        )
    })
}

fn finite(field: &str, values: &[f32]) -> Result<(), DocumentError> {
    if values.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(DocumentError::invalid(field, "must be a finite number"))
    }
}

fn positive(field: &str, values: &[f32]) -> Result<(), DocumentError> {
    finite(field, values)?;
    if values.iter().all(|&v| v > 0.0) {
        Ok(())
    } else {
        Err(DocumentError::invalid(field, "must be greater than 0"))
    }
}

fn unit_interval(field: &str, value: f32) -> Result<(), DocumentError> {
    if (0.0..=1.0).contains(&value) {
        Ok(())
    } else {
        Err(DocumentError::invalid(field, "must be between 0 and 1"))
    }
}

fn validate(document: &Scene3DDocument) -> Result<(), DocumentError> {
    if document.version != DOCUMENT_VERSION {
        return Err(DocumentError::UnsupportedVersion {
            found: document.version,
            supported: DOCUMENT_VERSION,
        });
    }
    let Viewport { width, height } = document.viewport;
    for (field, side) in [("viewport.width", width), ("viewport.height", height)] {
        if side == 0 || side > MAX_VIEWPORT_SIDE {
            return Err(DocumentError::invalid(
                field,
                format!("must be between 1 and {MAX_VIEWPORT_SIDE}"),
            ));
        }
    }
    if let Some(css) = &document.background {
        color(css, "background")?;
    }
    validate_camera(&document.camera)?;
    if let Some(lights) = &document.lights {
        for (i, light) in lights.iter().enumerate() {
            let (intensity, colour) = match light {
                LightSpec::Ambient { color, intensity } => (*intensity, color),
                LightSpec::Directional {
                    direction,
                    color,
                    intensity,
                } => {
                    let field = format!("lights[{i}].direction");
                    finite(&field, direction)?;
                    if direction.iter().all(|&v| v == 0.0) {
                        return Err(DocumentError::invalid(field, "must not be the zero vector"));
                    }
                    (*intensity, color)
                }
                LightSpec::Point {
                    position,
                    color,
                    intensity,
                    range,
                } => {
                    finite(&format!("lights[{i}].position"), position)?;
                    positive(&format!("lights[{i}].range"), &[*range])?;
                    (*intensity, color)
                }
            };
            let field = format!("lights[{i}].intensity");
            finite(&field, &[intensity])?;
            if intensity < 0.0 {
                return Err(DocumentError::invalid(field, "must not be negative"));
            }
            color(colour, &format!("lights[{i}].color"))?;
        }
    }

    let mut ids = HashSet::new();
    for node in &document.nodes {
        if node.id.len() > MAX_ID_BYTES {
            // Only its start is said back: it may be huge.
            let start: String = node.id.chars().take(16).collect();
            return Err(DocumentError::InvalidId {
                id: format!("{start}..."),
                reason: format!(
                    "ids are at most {MAX_ID_BYTES} bytes; this one has {}",
                    node.id.len()
                ),
            });
        }
        if node.id.trim().is_empty() {
            return Err(DocumentError::InvalidId {
                id: node.id.clone(),
                reason: "ids must not be empty".to_string(),
            });
        }
        if !ids.insert(node.id.as_str()) {
            return Err(DocumentError::InvalidId {
                id: node.id.clone(),
                reason: "another node already uses this id".to_string(),
            });
        }
    }
    for node in &document.nodes {
        validate_node(node, &ids)?;
    }
    if let Some(frame) = &document.camera.frame {
        for id in &frame.targets {
            if !ids.contains(id.as_str()) {
                return Err(DocumentError::MissingId {
                    referrer: "camera.frame.targets".to_string(),
                    missing: id.clone(),
                });
            }
        }
    }
    Ok(())
}

fn validate_camera(camera: &CameraSpec) -> Result<(), DocumentError> {
    finite("camera.fov_y_deg", &[camera.fov_y_deg])?;
    if !(1.0..=179.0).contains(&camera.fov_y_deg) {
        return Err(DocumentError::invalid(
            "camera.fov_y_deg",
            "must be between 1 and 179 degrees",
        ));
    }
    positive("camera.near", &[camera.near])?;
    finite("camera.far", &[camera.far])?;
    if camera.far <= camera.near {
        return Err(DocumentError::invalid(
            "camera.far",
            "must be greater than 'near'",
        ));
    }
    match (camera.position, camera.target, &camera.frame) {
        (Some(_), Some(_), Some(_)) => Err(DocumentError::invalid(
            "camera",
            "set either 'frame' or 'position' and 'target', not both",
        )),
        (Some(position), Some(target), None) => {
            finite("camera.position", &position)?;
            finite("camera.target", &target)?;
            if position == target {
                return Err(DocumentError::invalid(
                    "camera.target",
                    "must differ from 'position'",
                ));
            }
            Ok(())
        }
        (Some(_), None, _) | (None, Some(_), _) => Err(DocumentError::invalid(
            "camera",
            "'position' and 'target' must be set together",
        )),
        (None, None, frame) => {
            if let Some(frame) = frame {
                finite("camera.frame.margin", &[frame.margin])?;
                if !(0.0..0.5).contains(&frame.margin) {
                    return Err(DocumentError::invalid(
                        "camera.frame.margin",
                        "must be at least 0 and less than 0.5",
                    ));
                }
            }
            Ok(())
        }
    }
}

fn validate_node(node: &NodeSpec, ids: &HashSet<&str>) -> Result<(), DocumentError> {
    let field = |name: &str| format!("nodes.{}.{name}", node.id);
    match &node.shape {
        ShapeSpec::Box { size } => positive(&field("shape.size"), size)?,
        ShapeSpec::Sphere { radius } => positive(&field("shape.radius"), &[*radius])?,
        ShapeSpec::Cylinder { radius, height } => {
            positive(&field("shape.radius"), &[*radius])?;
            positive(&field("shape.height"), &[*height])?;
        }
        ShapeSpec::Torus {
            major_radius,
            minor_radius,
        } => {
            positive(&field("shape.major_radius"), &[*major_radius])?;
            positive(&field("shape.minor_radius"), &[*minor_radius])?;
        }
        ShapeSpec::Plane { width, depth } => {
            positive(&field("shape.width"), &[*width])?;
            positive(&field("shape.depth"), &[*depth])?;
        }
        ShapeSpec::Gltf { path } => {
            if path.trim().is_empty() {
                return Err(DocumentError::invalid(
                    field("shape.path"),
                    "must not be empty",
                ));
            }
        }
    }
    positive(&field("scale"), &node.scale.axes())?;
    finite(&field("rotation_deg"), &node.rotation_deg)?;
    if let Some(position) = &node.position {
        finite(&field("position"), position)?;
    }
    color(&node.material.color, &field("material.color"))?;
    unit_interval(&field("material.metallic"), node.material.metallic)?;
    unit_interval(&field("material.roughness"), node.material.roughness)?;

    let Some(place) = &node.place else {
        return Ok(());
    };
    if node.position.is_some() {
        return Err(DocumentError::ConflictingPlacement {
            id: node.id.clone(),
        });
    }
    let (relation, target) = match (&place.on, &place.next_to) {
        (Some(on), None) => {
            if place.side.is_some() || place.gap.is_some() {
                return Err(DocumentError::invalid(
                    field("place"),
                    "'side' and 'gap' belong to 'next_to', not 'on'",
                ));
            }
            if let Some(offset) = &place.offset {
                finite(&field("place.offset"), offset)?;
            }
            ("place.on", on)
        }
        (None, Some(next_to)) => {
            if place.offset.is_some() {
                return Err(DocumentError::invalid(
                    field("place.offset"),
                    "'offset' belongs to 'on'; use 'gap' with 'next_to'",
                ));
            }
            if place.side.is_none() {
                return Err(DocumentError::invalid(
                    field("place.side"),
                    "'next_to' needs a side: left, right, front or back",
                ));
            }
            if let Some(gap) = place.gap {
                finite(&field("place.gap"), &[gap])?;
                if gap < 0.0 {
                    return Err(DocumentError::invalid(
                        field("place.gap"),
                        "must not be negative",
                    ));
                }
            }
            ("place.next_to", next_to)
        }
        _ => {
            return Err(DocumentError::invalid(
                field("place"),
                "set exactly one of 'on' and 'next_to'",
            ))
        }
    };
    if !ids.contains(target.as_str()) {
        return Err(DocumentError::MissingId {
            referrer: field(relation),
            missing: target.clone(),
        });
    }
    Ok(())
}
