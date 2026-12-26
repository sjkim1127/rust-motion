//! Builds the [`Scene3DFrame`] of a [`Scene3D`] for one viewport.
//!
//! Everything that decides what is drawn happens here, once, for the CPU reference and
//! the GPU backends: triangulation, instancing, culling state, draw order, light and
//! shadow setup, and the expansion of wireframe edges into triangles.
//!
//! Materials map to the three kinds of the shading model as follows. PBR materials shade
//! with metallic-roughness. MatCap materials, whose textures are not loaded, shade as matte
//! surfaces of their tint. Unlit materials keep their colour and neither receive nor cast
//! shadows. Blinn-Phong materials follow their own `accepts_lights` and `casts_shadows`
//! flags. Wireframe materials draw each polygon edge in their colour, unlit.

use super::camera::Scene3DCamera;
use super::frame::{
    Batch3D, Cull3D, InstanceData, LightData, LineVertex, MaterialData, Scene3DFrame,
    ShadowViewData, Vertex3D, ViewData, Viewport3D, LIGHT_AMBIENT, LIGHT_DIRECTIONAL, LIGHT_POINT,
    LIGHT_SPOT, MATERIAL_BLINN, MATERIAL_PBR, MATERIAL_UNLIT,
};
use super::geometry::Geometry3D;
use super::light::{Light3DType, Scene3DLight};
use super::material::Material3D;
use super::mesh_data::{self, TriMesh};
use super::scene::{Scene3D, Scene3DBackground};
use super::shading::{srgb_to_linear, MIN_ROUGHNESS};
use super::types::unit_or;
use crate::mesh3d::{Mat4, Vec3};
use crate::scene::Color;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// Maximum estimated memory retained by the triangulated mesh cache (64 MiB).
const MAX_MESH_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// Custom `Geometry3D::Mesh` payloads larger than this skip the content-keyed cache.
const MAX_CUSTOM_MESH_KEY_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum GeometryKey {
    Plane {
        width: u32,
        height: u32,
        subdivisions: u32,
    },
    Cube {
        size: u32,
    },
    Sphere {
        radius: u32,
        rings: usize,
        sectors: usize,
    },
    Cylinder {
        radius: u32,
        height: u32,
        segments: usize,
    },
    Torus {
        r_major: u32,
        r_minor: u32,
        segs_major: usize,
        segs_minor: usize,
    },
    ExtrudedPath {
        svg_path: String,
        depth: u32,
        bevel_radius: u32,
        bevel_segments: usize,
    },
    Mesh {
        vertices: Vec<[u32; 3]>,
        faces: Vec<Vec<usize>>,
    },
}

impl GeometryKey {
    fn from_geometry(geometry: &Geometry3D) -> Option<Self> {
        Some(match geometry {
            Geometry3D::Plane {
                width,
                height,
                subdivisions,
            } => Self::Plane {
                width: width.to_bits(),
                height: height.to_bits(),
                subdivisions: *subdivisions,
            },
            Geometry3D::Cube { size } => Self::Cube {
                size: size.to_bits(),
            },
            Geometry3D::Sphere {
                radius,
                rings,
                sectors,
            } => Self::Sphere {
                radius: radius.to_bits(),
                rings: *rings,
                sectors: *sectors,
            },
            Geometry3D::Cylinder {
                radius,
                height,
                segments,
            } => Self::Cylinder {
                radius: radius.to_bits(),
                height: height.to_bits(),
                segments: *segments,
            },
            Geometry3D::Torus {
                r_major,
                r_minor,
                segs_major,
                segs_minor,
            } => Self::Torus {
                r_major: r_major.to_bits(),
                r_minor: r_minor.to_bits(),
                segs_major: *segs_major,
                segs_minor: *segs_minor,
            },
            Geometry3D::ExtrudedPath {
                svg_path,
                depth,
                bevel_radius,
                bevel_segments,
            } => Self::ExtrudedPath {
                svg_path: svg_path.clone(),
                depth: depth.to_bits(),
                bevel_radius: bevel_radius.to_bits(),
                bevel_segments: *bevel_segments,
            },
            Geometry3D::Mesh(mesh) => {
                let face_indices: usize = mesh.faces.iter().map(Vec::len).sum();
                let est = mesh.vertices.len() * 12 + face_indices * std::mem::size_of::<usize>();
                if est > MAX_CUSTOM_MESH_KEY_BYTES {
                    return None;
                }
                Self::Mesh {
                    vertices: mesh
                        .vertices
                        .iter()
                        .map(|v| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()])
                        .collect(),
                    faces: mesh.faces.clone(),
                }
            }
            Geometry3D::GltfAsset { .. } => Self::Cube {
                size: 100.0f32.to_bits(),
            },
        })
    }

    fn estimated_bytes(&self) -> usize {
        match self {
            Self::ExtrudedPath { svg_path, .. } => svg_path.len() + 32,
            Self::Mesh { vertices, faces } => {
                vertices.len() * 12
                    + faces.iter().map(Vec::len).sum::<usize>() * std::mem::size_of::<usize>()
                    + 48
            }
            _ => 32,
        }
    }
}

fn tri_mesh_bytes(mesh: &TriMesh, key: &GeometryKey) -> usize {
    mesh.positions.len() * 12
        + mesh.normals.len() * 12
        + mesh.indices.len() * 4
        + mesh.edges.len() * 24
        + key.estimated_bytes()
}

#[derive(Default)]
struct TriMeshCache {
    entries: Vec<(GeometryKey, Arc<TriMesh>, usize)>,
    total_bytes: usize,
}

impl TriMeshCache {
    fn insert_bounded(&mut self, key: GeometryKey, mesh: Arc<TriMesh>, bytes: usize, limit: usize) {
        if bytes > limit {
            return;
        }
        while !self.entries.is_empty() && self.total_bytes + bytes > limit {
            let evicted = self.entries.remove(0);
            self.total_bytes = self.total_bytes.saturating_sub(evicted.2);
        }
        self.total_bytes += bytes;
        self.entries.push((key, mesh, bytes));
    }

    fn get_or_build(&mut self, geometry: &Geometry3D) -> Arc<TriMesh> {
        let Some(key) = GeometryKey::from_geometry(geometry) else {
            return Arc::new(mesh_data::build(&geometry.to_mesh()));
        };
        if let Some(pos) = self.entries.iter().position(|(k, _, _)| k == &key) {
            let entry = self.entries.remove(pos);
            let mesh = Arc::clone(&entry.1);
            self.entries.push(entry);
            return mesh;
        }
        let mesh = Arc::new(mesh_data::build(&geometry.to_mesh()));
        let bytes = tri_mesh_bytes(&mesh, &key);
        self.insert_bounded(key, Arc::clone(&mesh), bytes, MAX_MESH_CACHE_BYTES);
        mesh
    }
}

fn global_mesh_cache() -> &'static Mutex<TriMeshCache> {
    static CACHE: OnceLock<Mutex<TriMeshCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(TriMeshCache::default()))
}

fn cached_tri_mesh(geometry: &Geometry3D) -> Arc<TriMesh> {
    let mut cache = global_mesh_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    cache.get_or_build(geometry)
}

/// Shadow map layers a frame can use. Later shadow-casting lights stay unshadowed.
pub(crate) const MAX_SHADOW_VIEWS: usize = 16;
/// Shadow map side when at most four views exist, all of directional lights.
const LARGE_SHADOW_SIZE: u32 = 2048;
/// Shadow map side otherwise.
const SHADOW_SIZE: u32 = 1024;
/// Depth factor that lifts wireframe lines above the surfaces they lie on (reverse Z).
const LINE_DEPTH_LIFT: f32 = 1.000_5;

/// Draw data of `scene` for the crop of `viewport`.
pub(crate) fn prepare(scene: &Scene3D, viewport: &Viewport3D) -> Scene3DFrame {
    if !viewport.is_valid() {
        return Scene3DFrame::default();
    }
    let camera = &scene.camera;
    let view = camera.view_matrix();
    let view_proj = crop_matrix(viewport) * projection(camera, viewport) * view;
    let forward = unit_or(
        sub(camera.target, camera.position),
        Vec3::new(0.0, 1.0, 0.0),
    );
    let lift = line_lift(camera);

    let mut frame = Scene3DFrame {
        width: viewport.crop_width,
        height: viewport.crop_height,
        clear: match scene.background {
            Scene3DBackground::Solid { color } => premultiplied(color),
            _ => [0; 4],
        },
        ..Scene3DFrame::default()
    };

    let mut meshes = Meshes::default();
    let mut materials = Materials::default();
    let mut opaque: Vec<(BatchKey, Vec<InstanceData>)> = Vec::new();
    let mut opaque_index: HashMap<BatchKey, usize> = HashMap::new();
    let mut transparent: Vec<TransparentInstance> = Vec::new();
    let mut bounds = Bounds::default();

    for item in scene.collect_render_items() {
        let Some(mesh) = meshes.get(item.geometry, &mut frame) else {
            continue;
        };
        let single = [(item.world_matrix, None)];
        let placements_vec;
        let placements: &[(Mat4, Option<Color>)] = match item.instancing {
            Some(buffer) => {
                placements_vec = buffer
                    .instances
                    .iter()
                    .map(|i| {
                        let local =
                            Mat4::from_translation_rotation_scale(i.position, i.rotation, i.scale);
                        (item.world_matrix * local, i.color_override)
                    })
                    .collect::<Vec<_>>();
                &placements_vec
            }
            None => &single,
        };
        for &(model, color_override) in placements {
            if !model.0.iter().all(|v| v.is_finite()) {
                continue;
            }
            if let Material3D::Wireframe(wire) = item.material {
                let color = color_override.unwrap_or(wire.color);
                let edges = &meshes.list[mesh.index].edges;
                push_wireframe(
                    &mut frame,
                    &view_proj,
                    &model,
                    edges,
                    wire.line_width,
                    color,
                    lift,
                );
                continue;
            }
            let Some(surface) = surface_of(item.material, color_override) else {
                continue;
            };
            let data = instance_data(&model, materials.index(surface.data, &mut frame));
            let mirrored = determinant(&model) < 0.0;
            let source = &meshes.list[mesh.index];
            // Only surfaces that cast or receive shadows set the extent of the shadow maps.
            if surface.casts_shadow || surface.data.kind[0] != MATERIAL_UNLIT {
                bounds.add(&model, source.min, source.max);
            }
            if surface.data.base[3] < 1.0 {
                let center = scale(add(source.min, source.max), 0.5);
                let world = model.transform_point(center);
                let depth = -(view.0[2] * world.x
                    + view.0[6] * world.y
                    + view.0[10] * world.z
                    + view.0[14]);
                transparent.push(TransparentInstance {
                    depth,
                    mesh,
                    double_sided: surface.double_sided,
                    mirrored,
                    data,
                });
            } else {
                let key = BatchKey {
                    mesh: mesh.index,
                    double_sided: surface.double_sided,
                    mirrored,
                    casts_shadow: surface.casts_shadow,
                };
                let slot = *opaque_index.entry(key).or_insert_with(|| {
                    opaque.push((key, Vec::new()));
                    opaque.len() - 1
                });
                opaque[slot].1.push(data);
            }
        }
    }

    for (key, instances) in opaque {
        let range = meshes.ranges[key.mesh];
        frame.opaque.push(range.batch(
            frame.instances.len() as u32,
            instances.len() as u32,
            if key.double_sided {
                Cull3D::None
            } else {
                Cull3D::Back
            },
            key.mirrored,
            key.casts_shadow,
        ));
        frame.instances.extend(instances);
    }
    push_transparent(&mut frame, transparent);

    frame.lights = scene.lights.iter().map(light_data).collect();
    push_shadow_views(&mut frame, &scene.lights, &bounds);
    frame.view = ViewData {
        view_proj: columns(&view_proj),
        camera: [camera.position.x, camera.position.y, camera.position.z, 0.0],
        forward_ortho: [
            forward.x,
            forward.y,
            forward.z,
            f32::from(u8::from(camera.is_orthographic)),
        ],
        counts: [
            frame.lights.len() as u32,
            u32::from(frame.lights.is_empty()),
            0,
            0,
        ],
    };
    frame
}

// ---------------------------------------------------------------------------
// Camera
// ---------------------------------------------------------------------------

fn projection(camera: &Scene3DCamera, viewport: &Viewport3D) -> Mat4 {
    let aspect = viewport.width as f32 / viewport.height as f32;
    let (near, far) = depth_range(camera);
    if camera.is_orthographic {
        let half_height = ortho_half_height(camera);
        orthographic(half_height * aspect, half_height, near, far)
    } else {
        let fov = finite_or(camera.fov_y_deg, 45.0).clamp(1.0, 179.0);
        perspective(fov.to_radians(), aspect, near, far)
    }
}

/// Distances of the near and far planes.
fn depth_range(camera: &Scene3DCamera) -> (f32, f32) {
    let near = finite_or(camera.near_clip, 0.1).clamp(0.001, 1.0e9);
    // An infinite far plane is as far as depth values reach. Orthographic depth is linear
    // over the range, so there it would lose all precision and means the default instead.
    let far = if camera.far_clip == f32::INFINITY && !camera.is_orthographic {
        f32::MAX
    } else {
        finite_or(camera.far_clip, 10_000.0)
    };
    (near, far.max(near * 1.001 + 0.1).min(1.0e12))
}

fn ortho_half_height(camera: &Scene3DCamera) -> f32 {
    match camera.ortho_scale {
        s if s.is_finite() && s > 0.0 => s,
        _ => 500.0,
    }
}

/// Moves the depth of wireframe lines towards the eye, as `[scale, offset]`.
///
/// Perspective depth is inverse to the distance, so scaling it lifts a line by a fraction of
/// its distance. Orthographic depth is linear over the whole near-to-far range, so lines are
/// lifted by a fraction of the view height instead.
fn line_lift(camera: &Scene3DCamera) -> [f32; 2] {
    if !camera.is_orthographic {
        return [LINE_DEPTH_LIFT, 0.0];
    }
    let (near, far) = depth_range(camera);
    let fraction = LINE_DEPTH_LIFT - 1.0;
    let offset = fraction * 2.0 * ortho_half_height(camera) / (far - near);
    // At least a few units in the last place, at most the fraction of the whole range.
    [1.0, offset.clamp(4.0 * f32::EPSILON, fraction)]
}

/// Reverse-Z perspective projection: depth `1` at `near`, `0` at `far`.
fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fov_y * 0.5).tan();
    Mat4::from_cols(
        [f / aspect, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, near / (far - near), -1.0],
        [0.0, 0.0, near * far / (far - near), 0.0],
    )
}

/// Reverse-Z orthographic projection: depth `1` at `near`, `0` at `far`.
fn orthographic(half_width: f32, half_height: f32, near: f32, far: f32) -> Mat4 {
    Mat4::from_cols(
        [1.0 / half_width, 0.0, 0.0, 0.0],
        [0.0, 1.0 / half_height, 0.0, 0.0],
        [0.0, 0.0, 1.0 / (far - near), 0.0],
        [0.0, 0.0, far / (far - near), 1.0],
    )
}

/// Maps the clip space of the whole viewport onto that of its crop.
fn crop_matrix(viewport: &Viewport3D) -> Mat4 {
    let (width, height) = (viewport.width as f32, viewport.height as f32);
    let (cw, ch) = (viewport.crop_width as f32, viewport.crop_height as f32);
    let (cx, cy) = (viewport.crop_x as f32, viewport.crop_y as f32);
    Mat4::from_cols(
        [width / cw, 0.0, 0.0, 0.0],
        [0.0, height / ch, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [
            (width - 2.0 * cx) / cw - 1.0,
            1.0 - (height - 2.0 * cy) / ch,
            0.0,
            1.0,
        ],
    )
}

/// Right-handed view matrix of an eye looking along `forward`.
fn look_to(eye: Vec3, forward: Vec3, up: Vec3) -> Mat4 {
    let forward = forward.normalize();
    let up = if forward.cross(up).length() < 1.0e-4 {
        Vec3::new(0.0, 0.0, 1.0)
    } else {
        up.normalize()
    };
    let right = forward.cross(up).normalize();
    let up = right.cross(forward).normalize();
    Mat4::from_cols(
        [right.x, up.x, -forward.x, 0.0],
        [right.y, up.y, -forward.y, 0.0],
        [right.z, up.z, -forward.z, 0.0],
        [-eye.dot(right), -eye.dot(up), eye.dot(forward), 1.0],
    )
}

// ---------------------------------------------------------------------------
// Meshes, materials and instances
// ---------------------------------------------------------------------------

/// Where a mesh lies in the shared vertex and index buffers.
#[derive(Debug, Clone, Copy)]
struct MeshRange {
    first_index: u32,
    index_count: u32,
    first_vertex: u32,
    vertex_count: u32,
}

impl MeshRange {
    fn batch(
        self,
        first_instance: u32,
        instance_count: u32,
        cull: Cull3D,
        mirrored: bool,
        casts_shadow: bool,
    ) -> Batch3D {
        Batch3D {
            first_index: self.first_index,
            index_count: self.index_count,
            first_vertex: self.first_vertex,
            vertex_count: self.vertex_count,
            first_instance,
            instance_count,
            cull,
            mirrored,
            casts_shadow,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct MeshHandle {
    index: usize,
    range: MeshRange,
}

/// Each distinct geometry, triangulated and uploaded once.
#[derive(Default)]
struct Meshes<'a> {
    keys: Vec<&'a Geometry3D>,
    list: Vec<Arc<TriMesh>>,
    ranges: Vec<MeshRange>,
}

impl<'a> Meshes<'a> {
    /// `None` for a geometry without any triangle or edge.
    fn get(&mut self, geometry: &'a Geometry3D, frame: &mut Scene3DFrame) -> Option<MeshHandle> {
        let found = self
            .keys
            .iter()
            .position(|&k| std::ptr::eq(k, geometry) || k == geometry);
        let index = match found {
            Some(index) => index,
            None => {
                let mesh = cached_tri_mesh(geometry);
                let first_vertex = frame.vertices.len() as u32;
                let first_index = frame.indices.len() as u32;
                frame
                    .vertices
                    .extend(
                        mesh.positions
                            .iter()
                            .zip(&mesh.normals)
                            .map(|(p, n)| Vertex3D {
                                position: [p.x, p.y, p.z],
                                normal: [n.x, n.y, n.z],
                            }),
                    );
                frame
                    .indices
                    .extend(mesh.indices.iter().map(|i| i + first_vertex));
                self.ranges.push(MeshRange {
                    first_index,
                    index_count: mesh.indices.len() as u32,
                    first_vertex,
                    vertex_count: mesh.positions.len() as u32,
                });
                self.keys.push(geometry);
                self.list.push(mesh);
                self.list.len() - 1
            }
        };
        let range = self.ranges[index];
        (range.index_count > 0 || !self.list[index].edges.is_empty())
            .then_some(MeshHandle { index, range })
    }
}

/// Surface materials, each uploaded once.
#[derive(Default)]
struct Materials(HashMap<[u32; 20], u32>);

impl Materials {
    fn index(&mut self, data: MaterialData, frame: &mut Scene3DFrame) -> u32 {
        let mut key = [0u32; 20];
        let floats = data
            .base
            .iter()
            .chain(&data.emissive)
            .chain(&data.params)
            .chain(&data.blinn)
            .map(|v| v.to_bits());
        for (slot, value) in key.iter_mut().zip(floats.chain(data.kind)) {
            *slot = value;
        }
        *self.0.entry(key).or_insert_with(|| {
            frame.materials.push(data);
            frame.materials.len() as u32 - 1
        })
    }
}

struct Surface {
    data: MaterialData,
    double_sided: bool,
    casts_shadow: bool,
}

/// The shading data of a surface material, or `None` if it draws nothing.
fn surface_of(material: &Material3D, color_override: Option<Color>) -> Option<Surface> {
    let pbr = |base: [f32; 4], emissive: [f32; 4], metallic: f32, roughness: f32| MaterialData {
        base,
        emissive,
        params: [metallic, roughness, 0.0, 0.0],
        blinn: [0.0; 4],
        kind: [MATERIAL_PBR, 0, 0, 0],
    };
    let unlit = |color: Color| MaterialData {
        base: encoded(color),
        kind: [MATERIAL_UNLIT, 0, 0, 0],
        ..MaterialData::default()
    };
    let result = match material {
        Material3D::Pbr(m) => {
            let mut base = linear(color_override.unwrap_or(m.base_color));
            if let Some(cutoff) = m.alpha_cutoff {
                if base[3] < cutoff {
                    return None;
                }
                base[3] = 1.0;
            }
            let intensity = finite_or(m.emissive_intensity, 0.0).max(0.0);
            let [r, g, b, _] = linear(m.emissive_color);
            let metallic = finite_or(m.metallic, 0.0).clamp(0.0, 1.0);
            let roughness = finite_or(m.roughness, 0.5).clamp(MIN_ROUGHNESS, 1.0);
            Surface {
                data: pbr(
                    base,
                    [r * intensity, g * intensity, b * intensity, 0.0],
                    metallic,
                    roughness,
                ),
                double_sided: m.double_sided,
                casts_shadow: true,
            }
        }
        Material3D::MatCap(m) => Surface {
            data: pbr(linear(color_override.unwrap_or(m.tint)), [0.0; 4], 0.0, 1.0),
            double_sided: false,
            casts_shadow: true,
        },
        Material3D::Unlit(m) => Surface {
            data: unlit(color_override.unwrap_or(m.color)),
            double_sided: false,
            casts_shadow: false,
        },
        Material3D::BlinnPhong(m) => {
            let color = color_override.unwrap_or(Color::WHITE);
            let coefficient = |v: f32| finite_or(v, 0.0).max(0.0);
            let data = if m.accepts_lights {
                MaterialData {
                    base: linear(color),
                    emissive: [0.0; 4],
                    params: [0.0, 0.0, coefficient(m.ambient), coefficient(m.diffuse)],
                    blinn: [
                        coefficient(m.specular),
                        finite_or(m.shininess, 32.0).clamp(1.0e-3, 1.0e6),
                        0.0,
                        0.0,
                    ],
                    kind: [MATERIAL_BLINN, 0, 0, 0],
                }
            } else {
                unlit(color)
            };
            Surface {
                data,
                double_sided: false,
                casts_shadow: m.casts_shadows,
            }
        }
        Material3D::Wireframe(_) => return None,
    };
    (result.data.base[3] > 0.0).then_some(result)
}

fn instance_data(model: &Mat4, material: u32) -> InstanceData {
    let [a, b, c] = unit_basis(model);
    // The cofactor matrix is the inverse transpose up to the determinant, whose sign has to
    // be kept and whose size the shader's normalisation removes.
    let sign = if determinant(model) < 0.0 { -1.0 } else { 1.0 };
    let column = |v: Vec3| [v.x * sign, v.y * sign, v.z * sign, 0.0];
    InstanceData {
        model: columns(model),
        normal: [column(b.cross(c)), column(c.cross(a)), column(a.cross(b))],
        material: [material, 0, 0, 0],
    }
}

/// The three basis vectors of the upper 3×3 matrix.
fn basis(m: &Mat4) -> [Vec3; 3] {
    let m = &m.0;
    [
        Vec3::new(m[0], m[1], m[2]),
        Vec3::new(m[4], m[5], m[6]),
        Vec3::new(m[8], m[9], m[10]),
    ]
}

/// The basis vectors scaled together so that their largest component is 1: their products
/// then neither overflow nor vanish, whatever units the model is in.
fn unit_basis(m: &Mat4) -> [Vec3; 3] {
    let basis = basis(m);
    let largest = basis
        .iter()
        .flat_map(|v| [v.x, v.y, v.z])
        .fold(0.0f32, |largest, c| largest.max(c.abs()));
    if largest > 0.0 {
        basis.map(|v| Vec3::new(v.x / largest, v.y / largest, v.z / largest))
    } else {
        basis
    }
}

/// The determinant of the upper 3×3 matrix, in `f64`, where products of `f32` values
/// neither overflow nor vanish.
fn determinant(m: &Mat4) -> f64 {
    let [a, b, c] = basis(m).map(|v| [f64::from(v.x), f64::from(v.y), f64::from(v.z)]);
    a[0] * (b[1] * c[2] - b[2] * c[1])
        + a[1] * (b[2] * c[0] - b[0] * c[2])
        + a[2] * (b[0] * c[1] - b[1] * c[0])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct BatchKey {
    mesh: usize,
    double_sided: bool,
    mirrored: bool,
    casts_shadow: bool,
}

struct TransparentInstance {
    /// Distance of the bounding box centre along the view axis.
    depth: f32,
    mesh: MeshHandle,
    double_sided: bool,
    mirrored: bool,
    data: InstanceData,
}

/// Add the transparent instances back to front. A double-sided one draws its back faces
/// first; neighbouring single-sided instances of one mesh share a draw call.
fn push_transparent(frame: &mut Scene3DFrame, mut instances: Vec<TransparentInstance>) {
    instances.sort_by(|a, b| b.depth.total_cmp(&a.depth));
    for instance in instances {
        let first = frame.instances.len() as u32;
        frame.instances.push(instance.data);
        let batch = |cull| {
            instance
                .mesh
                .range
                .batch(first, 1, cull, instance.mirrored, false)
        };
        if instance.double_sided {
            frame.transparent.push(batch(Cull3D::Front));
            frame.transparent.push(batch(Cull3D::Back));
            continue;
        }
        let next = batch(Cull3D::Back);
        match frame.transparent.last_mut() {
            Some(last)
                if last.cull == next.cull
                    && last.mirrored == next.mirrored
                    && last.first_index == next.first_index
                    && last.first_instance + last.instance_count == first =>
            {
                last.instance_count += 1;
            }
            _ => frame.transparent.push(next),
        }
    }
}

// ---------------------------------------------------------------------------
// Lights and shadows
// ---------------------------------------------------------------------------

fn light_data(light: &Scene3DLight) -> LightData {
    let kind = match light.light_type {
        Light3DType::Ambient => LIGHT_AMBIENT,
        Light3DType::Directional => LIGHT_DIRECTIONAL,
        Light3DType::Point => LIGHT_POINT,
        Light3DType::Spot => LIGHT_SPOT,
    };
    let position = finite_vec(light.position);
    let direction = unit_or(finite_vec(light.direction), Vec3::new(0.0, 1.0, 0.0));
    let range = if light.range.is_nan() {
        0.0
    } else {
        light.range.clamp(0.0, 1.0e12)
    };
    let intensity = finite_or(light.intensity, 0.0).max(0.0);
    let [r, g, b, _] = linear(light.color);
    let cone = |deg: f32| finite_or(deg, 45.0).clamp(0.0, 180.0).to_radians().cos();
    LightData {
        position_range: [position.x, position.y, position.z, range],
        direction_decay: [
            direction.x,
            direction.y,
            direction.z,
            finite_or(light.decay, 2.0).clamp(0.0, 64.0),
        ],
        color: [r * intensity, g * intensity, b * intensity, 0.0],
        cone: [
            cone(light.inner_cone_angle_deg),
            cone(light.outer_cone_angle_deg),
            0.0,
            0.0,
        ],
        kind: [kind, 0, 0, 0],
    }
}

/// Give every shadow-casting light its shadow map layers, in light order.
fn push_shadow_views(frame: &mut Scene3DFrame, lights: &[Scene3DLight], bounds: &Bounds) {
    let Some((min, max)) = bounds.0 else {
        return;
    };
    let mut casting = Vec::new();
    let mut views = 0;
    for (index, light) in lights.iter().enumerate() {
        let needed = match light.light_type {
            Light3DType::Ambient => continue,
            Light3DType::Directional | Light3DType::Spot => 1,
            Light3DType::Point => 6,
        };
        let lit = frame.lights[index].color.iter().any(|&c| c > 0.0);
        if light.casts_shadows && lit && views + needed <= MAX_SHADOW_VIEWS {
            casting.push(index);
            views += needed;
        }
    }
    if casting.is_empty() {
        return;
    }
    let only_directional = casting
        .iter()
        .all(|&i| lights[i].light_type == Light3DType::Directional);
    let size = if only_directional && views <= 4 {
        LARGE_SHADOW_SIZE
    } else {
        SHADOW_SIZE
    };
    frame.shadow_size = size;

    for index in casting {
        let data = frame.lights[index];
        let position = Vec3::new(
            data.position_range[0],
            data.position_range[1],
            data.position_range[2],
        );
        let direction = Vec3::new(
            data.direction_decay[0],
            data.direction_decay[1],
            data.direction_decay[2],
        );
        let range = data.position_range[3];
        let first = frame.shadow_views.len() as u32;
        let mut push = |view_proj: Mat4, eye: Vec3, texel: f32, axis: Vec3, bias: [f32; 2]| {
            let perspective = f32::from(u8::from(data.kind[0] != LIGHT_DIRECTIONAL));
            frame.shadow_views.push(ShadowViewData {
                view_proj: columns(&view_proj),
                position_texel: [eye.x, eye.y, eye.z, texel],
                axis_kind: [axis.x, axis.y, axis.z, perspective],
                bias: [bias[0], bias[1], size as f32, 0.0],
            });
        };
        let up = Vec3::new(0.0, 1.0, 0.0);
        match lights[index].light_type {
            Light3DType::Ambient => {}
            Light3DType::Directional => {
                let center = scale(add(min, max), 0.5);
                let radius = (scale(sub(max, min), 0.5)).length().max(1.0e-3);
                let eye = sub(center, scale(direction, 2.0 * radius));
                let view_proj = orthographic(radius, radius, 0.5 * radius, 3.5 * radius)
                    * look_to(eye, direction, up);
                push(
                    view_proj,
                    eye,
                    2.0 * radius / size as f32,
                    direction,
                    [0.001, 0.0],
                );
            }
            Light3DType::Spot => {
                let outer = finite_or(lights[index].outer_cone_angle_deg, 45.0);
                let fov = (2.0 * outer).clamp(1.0, 170.0).to_radians();
                let near = shadow_near(range);
                let view_proj = perspective(fov, 1.0, near, range.max(near * 2.0))
                    * look_to(position, direction, up);
                let texel = 2.0 * (fov * 0.5).tan() / size as f32;
                push(view_proj, position, texel, direction, [0.0, 0.002]);
            }
            Light3DType::Point => {
                let near = shadow_near(range);
                let projection = perspective(
                    std::f32::consts::FRAC_PI_2,
                    1.0,
                    near,
                    range.max(near * 2.0),
                );
                let faces = [
                    (Vec3::new(1.0, 0.0, 0.0), up),
                    (Vec3::new(-1.0, 0.0, 0.0), up),
                    (Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)),
                    (Vec3::new(0.0, -1.0, 0.0), Vec3::new(0.0, 0.0, -1.0)),
                    (Vec3::new(0.0, 0.0, 1.0), up),
                    (Vec3::new(0.0, 0.0, -1.0), up),
                ];
                for (axis, face_up) in faces {
                    let view_proj = projection * look_to(position, axis, face_up);
                    push(view_proj, position, 2.0 / size as f32, axis, [0.0, 0.002]);
                }
            }
        }
        let count = frame.shadow_views.len() as u32 - first;
        frame.lights[index].kind[1] = first;
        frame.lights[index].kind[2] = count;
    }
}

/// Near plane of the shadow views of a point or spot light. Casters closer to the light
/// than this cast no shadow, so it stays small however far the light reaches; reverse-Z
/// depth keeps its precision.
fn shadow_near(range: f32) -> f32 {
    (range * 0.001).clamp(1.0e-3, 1.0e-2)
}

/// World-space bounds of the surfaces.
#[derive(Default)]
struct Bounds(Option<(Vec3, Vec3)>);

impl Bounds {
    fn add(&mut self, model: &Mat4, min: Vec3, max: Vec3) {
        for corner in 0..8 {
            let p = model.transform_point(Vec3::new(
                if corner & 1 == 0 { min.x } else { max.x },
                if corner & 2 == 0 { min.y } else { max.y },
                if corner & 4 == 0 { min.z } else { max.z },
            ));
            let (lo, hi) = self.0.get_or_insert((p, p));
            *lo = Vec3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
            *hi = Vec3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
        }
    }
}

// ---------------------------------------------------------------------------
// Wireframe
// ---------------------------------------------------------------------------

/// Expand each edge into a screen-space quad of the line width, with square caps.
fn push_wireframe(
    frame: &mut Scene3DFrame,
    view_proj: &Mat4,
    model: &Mat4,
    edges: &[[Vec3; 2]],
    line_width: f32,
    color: Color,
    lift: [f32; 2],
) {
    let width = finite_or(line_width, 0.0).min(16_384.0);
    if width <= 0.0 || color.a == 0 {
        return;
    }
    let [r, g, b, a] = encoded(color);
    let color_data = [r * a, g * a, b * a, a];
    let (cw, ch) = (frame.width as f32, frame.height as f32);
    // The segment is clipped to slightly more than the frustum, so that caps stay whole.
    let guard = [
        1.0 + 2.0 * (width + 2.0) / cw,
        1.0 + 2.0 * (width + 2.0) / ch,
    ];
    let lines = if a < 1.0 {
        &mut frame.transparent_lines
    } else {
        &mut frame.opaque_lines
    };
    let matrix = *view_proj * *model;
    for edge in edges {
        let Some([p, q]) = clip_segment(clip(&matrix, edge[0]), clip(&matrix, edge[1]), guard)
        else {
            continue;
        };
        let screen = |v: [f32; 4]| {
            [
                (v[0] / v[3] * 0.5 + 0.5) * cw,
                (0.5 - v[1] / v[3] * 0.5) * ch,
                (v[2] / v[3] * lift[0] + lift[1]).min(1.0),
            ]
        };
        let (p, q) = (screen(p), screen(q));
        let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
        let length = dx.hypot(dy);
        let half = width * 0.5;
        let (ux, uy) = if length > 1.0e-6 {
            (dx / length * half, dy / length * half)
        } else {
            (half, 0.0)
        };
        let vertex = |x: f32, y: f32, z: f32| LineVertex {
            clip: [x / cw * 2.0 - 1.0, 1.0 - y / ch * 2.0, z, 1.0],
            color: color_data,
        };
        let corners = [
            vertex(p[0] - ux - uy, p[1] - uy + ux, p[2]),
            vertex(q[0] + ux - uy, q[1] + uy + ux, q[2]),
            vertex(q[0] + ux + uy, q[1] + uy - ux, q[2]),
            vertex(p[0] - ux + uy, p[1] - uy - ux, p[2]),
        ];
        lines.extend([0, 1, 2, 0, 2, 3].map(|i| corners[i]));
    }
}

fn clip(matrix: &Mat4, p: Vec3) -> [f32; 4] {
    let m = &matrix.0;
    std::array::from_fn(|row| m[row] * p.x + m[4 + row] * p.y + m[8 + row] * p.z + m[12 + row])
}

/// The part of a clip-space segment with `0 ≤ z ≤ w` and `|x|, |y|` within `guard · w`.
fn clip_segment(a: [f32; 4], b: [f32; 4], guard: [f32; 2]) -> Option<[[f32; 4]; 2]> {
    if !a.iter().chain(&b).all(|v| v.is_finite()) {
        return None;
    }
    let distances = |v: [f32; 4]| {
        [
            v[2],
            v[3] - v[2],
            guard[0] * v[3] + v[0],
            guard[0] * v[3] - v[0],
            guard[1] * v[3] + v[1],
            guard[1] * v[3] - v[1],
        ]
    };
    let (da, db) = (distances(a), distances(b));
    let (mut start, mut end) = (0.0f32, 1.0f32);
    for (&x, &y) in da.iter().zip(&db) {
        if x < 0.0 && y < 0.0 {
            return None;
        }
        if x < 0.0 {
            start = start.max(x / (x - y));
        } else if y < 0.0 {
            end = end.min(x / (x - y));
        }
    }
    let at = |t: f32| -> [f32; 4] { std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t) };
    let (p, q) = (at(start), at(end));
    (start <= end && p[3] > 0.0 && q[3] > 0.0).then_some([p, q])
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn columns(m: &Mat4) -> [[f32; 4]; 4] {
    std::array::from_fn(|c| std::array::from_fn(|r| m.0[c * 4 + r]))
}

fn encoded(color: Color) -> [f32; 4] {
    [color.r, color.g, color.b, color.a].map(|v| f32::from(v) / 255.0)
}

fn linear(color: Color) -> [f32; 4] {
    let [r, g, b, a] = encoded(color);
    [srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b), a]
}

fn premultiplied(color: Color) -> [u8; 4] {
    let scale = |v: u8| ((u32::from(v) * u32::from(color.a) + 127) / 255) as u8;
    [scale(color.r), scale(color.g), scale(color.b), color.a]
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

fn finite_vec(v: Vec3) -> Vec3 {
    Vec3::new(
        finite_or(v.x, 0.0),
        finite_or(v.y, 0.0),
        finite_or(v.z, 0.0),
    )
}

fn add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z)
}

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x - b.x, a.y - b.y, a.z - b.z)
}

fn scale(a: Vec3, s: f32) -> Vec3 {
    Vec3::new(a.x * s, a.y * s, a.z * s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::{InstanceTransform, InstancingBuffer, Node3D, PbrMaterial, Transform3D};

    fn cube_node(color: Color) -> Node3D {
        Node3D::new(
            Geometry3D::Cube { size: 100.0 },
            Material3D::pbr(color, 0.0, 0.5),
        )
    }

    fn scene_with(nodes: Vec<Node3D>) -> Scene3D {
        let mut scene = Scene3D::new();
        for node in nodes {
            scene.add_node(node);
        }
        scene
    }

    #[test]
    fn equal_geometries_share_one_mesh_and_opaque_instances_one_batch() {
        let instanced = cube_node(Color::rgb(200, 0, 0))
            .with_instancing(InstancingBuffer::grid_3d(3, 1, 1, 150.0));
        let scene = scene_with(vec![cube_node(Color::rgb(0, 200, 0)), instanced]);
        let frame = prepare(&scene, &Viewport3D::full(64, 64));
        assert_eq!(frame.vertices.len(), 24);
        assert_eq!(frame.instances.len(), 4);
        assert_eq!(frame.materials.len(), 2);
        assert_eq!(frame.opaque.len(), 1);
        assert_eq!(frame.opaque[0].instance_count, 4);
        assert_eq!(frame.opaque[0].cull, Cull3D::Back);
        assert!(frame.transparent.is_empty());
    }

    #[test]
    fn transparent_instances_are_ordered_back_to_front() {
        let glass = Color::rgba(255, 255, 255, 128);
        let at = |z: f32| {
            cube_node(glass).with_transform(Transform3D::from_translation(Vec3::new(0.0, 0.0, z)))
        };
        let scene = scene_with(vec![at(100.0), at(-300.0), at(-100.0)]);
        let frame = prepare(&scene, &Viewport3D::full(64, 64));
        let depths: Vec<f32> = frame.instances.iter().map(|i| i.model[3][2]).collect();
        assert_eq!(depths, [-300.0, -100.0, 100.0]);
        assert_eq!(
            frame.transparent.len(),
            1,
            "one instanced draw keeps the order"
        );
        assert_eq!(frame.transparent[0].instance_count, 3);
    }

    #[test]
    fn double_sided_transparency_draws_back_faces_first() {
        let material = PbrMaterial::new(Color::rgba(0, 0, 255, 100), 0.0, 1.0).double_sided(true);
        let node = Node3D::new(Geometry3D::Cube { size: 10.0 }, Material3D::Pbr(material));
        let frame = prepare(&scene_with(vec![node]), &Viewport3D::full(32, 32));
        let culls: Vec<Cull3D> = frame.transparent.iter().map(|b| b.cull).collect();
        assert_eq!(culls, [Cull3D::Front, Cull3D::Back]);
        assert!(frame.opaque.is_empty());
    }

    #[test]
    fn shadow_views_follow_the_light_types() {
        let mut scene = scene_with(vec![cube_node(Color::WHITE)]);
        let casting = |mut light: Scene3DLight| {
            light.casts_shadows = true;
            light
        };
        scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.2));
        scene.add_light(casting(Scene3DLight::point(
            Vec3::new(0.0, 200.0, 0.0),
            Color::WHITE,
            1.0,
            1000.0,
        )));
        scene.add_light(casting(Scene3DLight::default()));
        let frame = prepare(&scene, &Viewport3D::full(32, 32));
        assert_eq!(frame.shadow_views.len(), 7);
        assert_eq!(frame.shadow_size, SHADOW_SIZE);
        assert_eq!(frame.lights[0].kind[2], 0);
        assert_eq!(&frame.lights[1].kind[1..3], [0, 6]);
        assert_eq!(&frame.lights[2].kind[1..3], [6, 1]);

        scene.lights = vec![casting(Scene3DLight::default())];
        let frame = prepare(&scene, &Viewport3D::full(32, 32));
        assert_eq!(frame.shadow_size, LARGE_SHADOW_SIZE);
    }

    #[test]
    fn invisible_and_degenerate_nodes_draw_nothing() {
        let mut hidden = cube_node(Color::WHITE);
        hidden.visible = false;
        let clear = cube_node(Color::rgba(255, 255, 255, 0));
        let broken = cube_node(Color::WHITE).with_instancing(InstancingBuffer::new(vec![
            InstanceTransform {
                position: Vec3::new(f32::NAN, 0.0, 0.0),
                ..InstanceTransform::default()
            },
        ]));
        let frame = prepare(
            &scene_with(vec![hidden, clear, broken]),
            &Viewport3D::full(32, 32),
        );
        assert!(frame.instances.is_empty());
        assert!(frame.opaque.is_empty() && frame.transparent.is_empty());
    }

    #[test]
    fn a_wireframe_cube_has_twelve_line_quads() {
        let node = Node3D::new(
            Geometry3D::Cube { size: 100.0 },
            Material3D::wireframe(Color::WHITE, 2.0),
        );
        let frame = prepare(&scene_with(vec![node]), &Viewport3D::full(64, 64));
        assert_eq!(frame.opaque_lines.len(), 12 * 6);
        assert!(frame.opaque.is_empty());
        for v in &frame.opaque_lines {
            assert!(v.clip.iter().all(|c| c.is_finite()));
        }
    }

    #[test]
    fn mesh_cache_reuses_equal_geometries_and_invalidates_on_changes() {
        let g1 = Geometry3D::Sphere {
            radius: 10.0,
            rings: 8,
            sectors: 12,
        };
        let g2 = g1.clone();
        let m1 = cached_tri_mesh(&g1);
        let m2 = cached_tri_mesh(&g2);
        assert!(Arc::ptr_eq(&m1, &m2));

        // 1-ULP difference must miss and rebuild.
        let g3 = Geometry3D::Sphere {
            radius: f32::from_bits(10.0f32.to_bits() + 1),
            rings: 8,
            sectors: 12,
        };
        let m3 = cached_tri_mesh(&g3);
        assert!(!Arc::ptr_eq(&m1, &m3));

        // Custom mesh content change must miss and rebuild.
        let mesh_a = Arc::new(crate::mesh3d::Mesh3D::cube(10.0));
        let mesh_b = Arc::new(crate::mesh3d::Mesh3D::cube(10.0));
        let mesh_c = Arc::new(crate::mesh3d::Mesh3D::cube(12.0));
        let ma = cached_tri_mesh(&Geometry3D::Mesh(mesh_a));
        let mb = cached_tri_mesh(&Geometry3D::Mesh(mesh_b));
        let mc = cached_tri_mesh(&Geometry3D::Mesh(mesh_c));
        assert!(Arc::ptr_eq(&ma, &mb));
        assert!(!Arc::ptr_eq(&ma, &mc));

        let cache = global_mesh_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(cache.total_bytes <= MAX_MESH_CACHE_BYTES);
    }

    #[test]
    fn mesh_cache_enforces_byte_limit_with_lru_eviction() {
        let mut cache = TriMeshCache::default();
        let empty = || Arc::new(TriMesh::default());
        cache.insert_bounded(GeometryKey::Cube { size: 1 }, empty(), 40, 100);
        cache.insert_bounded(GeometryKey::Cube { size: 2 }, empty(), 40, 100);
        cache.insert_bounded(GeometryKey::Cube { size: 3 }, empty(), 40, 100);
        assert_eq!(cache.total_bytes, 80);
        assert_eq!(
            cache
                .entries
                .iter()
                .map(|(k, _, _)| k.clone())
                .collect::<Vec<_>>(),
            vec![GeometryKey::Cube { size: 2 }, GeometryKey::Cube { size: 3 }]
        );
        cache.insert_bounded(GeometryKey::Cube { size: 4 }, empty(), 101, 100);
        assert_eq!(cache.total_bytes, 80);
        assert_eq!(cache.entries.len(), 2);
    }
}
