//! Native glTF 2.0 and GLB 3D model loader.
//!
//! Parses 3D meshes, vertex buffers, triangle faces, PBR materials,
//! and skeletal bone animations into [`Mesh3D`] for browserless 3D rendering.

use crate::mesh3d::{Mat4, Mesh3D, Quat, SkinnedVertex, Vec3};
use crate::scene::Color;
use base64::Engine;
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::HashMap;

/// Result of loading a glTF model.
#[derive(Debug, Clone)]
pub struct GltfModel {
    pub name: String,
    pub mesh: Mesh3D,
    pub base_color: Color,
    pub skinned_vertices: Vec<SkinnedVertex>,
    pub skin: Option<GltfSkinData>,
    pub nodes: Vec<GltfNodeData>,
    pub animations: Vec<GltfAnimationData>,
    pub rest_center: Vec3,
    pub rest_scale: f32,
}

#[derive(Debug, Clone)]
pub struct GltfSkinData {
    pub joints: Vec<usize>,
    pub inverse_bind_matrices: Vec<Mat4>,
}

#[derive(Debug, Clone)]
pub struct GltfNodeData {
    pub name: String,
    pub children: Vec<usize>,
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

#[derive(Debug, Clone)]
pub struct GltfAnimationData {
    pub name: String,
    pub duration: f32,
    pub channels: Vec<GltfChannelData>,
}

#[derive(Debug, Clone)]
pub struct GltfChannelData {
    pub target_node: usize,
    pub property: AnimationProperty,
    pub timestamps: Vec<f32>,
    pub values: Vec<[f32; 4]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimationProperty {
    Translation,
    Rotation,
    Scale,
}

#[derive(Deserialize, Debug)]
struct GltfRoot {
    #[serde(default)]
    buffers: Vec<GltfBuffer>,
    #[serde(default, rename = "bufferViews")]
    buffer_views: Vec<GltfBufferView>,
    #[serde(default)]
    accessors: Vec<GltfAccessor>,
    #[serde(default)]
    meshes: Vec<GltfMeshDef>,
    #[serde(default)]
    materials: Vec<GltfMaterial>,
    #[serde(default)]
    nodes: Vec<GltfNodeDef>,
    #[serde(default)]
    skins: Vec<GltfSkinDef>,
    #[serde(default)]
    animations: Vec<GltfAnimationDef>,
}

#[derive(Deserialize, Debug)]
#[allow(dead_code)]
struct GltfBuffer {
    #[serde(default, rename = "byteLength")]
    byte_length: usize,
    #[serde(default)]
    uri: Option<String>,
}

#[derive(Deserialize, Debug)]
#[allow(dead_code)]
struct GltfBufferView {
    buffer: usize,
    #[serde(default, rename = "byteOffset")]
    byte_offset: usize,
    #[serde(rename = "byteLength")]
    byte_length: usize,
}

#[derive(Deserialize, Debug)]
struct GltfAccessor {
    #[serde(default, rename = "bufferView")]
    buffer_view: Option<usize>,
    #[serde(default, rename = "byteOffset")]
    byte_offset: usize,
    #[serde(rename = "componentType")]
    component_type: u32,
    count: usize,
    #[serde(rename = "type")]
    accessor_type: String,
}

#[derive(Deserialize, Debug)]
struct GltfMeshDef {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    primitives: Vec<GltfPrimitive>,
}

#[derive(Deserialize, Debug)]
struct GltfPrimitive {
    attributes: HashMap<String, usize>,
    #[serde(default)]
    indices: Option<usize>,
    #[serde(default)]
    material: Option<usize>,
}

#[derive(Deserialize, Debug)]
struct GltfMaterial {
    #[serde(default, rename = "pbrMetallicRoughness")]
    pbr: Option<GltfPbr>,
}

#[derive(Deserialize, Debug, Default)]
struct GltfPbr {
    #[serde(default, rename = "baseColorFactor")]
    base_color_factor: Option<[f32; 4]>,
}

#[derive(Deserialize, Debug)]
struct GltfNodeDef {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    children: Vec<usize>,
    #[serde(default)]
    translation: Option<[f32; 3]>,
    #[serde(default)]
    rotation: Option<[f32; 4]>,
    #[serde(default)]
    scale: Option<[f32; 3]>,
}

#[derive(Deserialize, Debug)]
struct GltfSkinDef {
    #[serde(default)]
    #[allow(dead_code)]
    name: Option<String>,
    #[serde(rename = "inverseBindMatrices")]
    inverse_bind_matrices: Option<usize>,
    #[serde(default)]
    joints: Vec<usize>,
}

#[derive(Deserialize, Debug)]
struct GltfAnimationDef {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    channels: Vec<GltfAnimChannelDef>,
    #[serde(default)]
    samplers: Vec<GltfAnimSamplerDef>,
}

#[derive(Deserialize, Debug)]
struct GltfAnimChannelDef {
    sampler: usize,
    target: GltfAnimTargetDef,
}

#[derive(Deserialize, Debug)]
struct GltfAnimTargetDef {
    node: Option<usize>,
    path: String,
}

#[derive(Deserialize, Debug)]
struct GltfAnimSamplerDef {
    input: usize,
    output: usize,
}

/// The most bytes of keyframes that the animations of one model may decode to. Channels may read
/// the same accessor over and over, so the size of the file does not bound this.
const MAX_KEYFRAME_BYTES: usize = 256 * 1024 * 1024;

/// Load a glTF model from a JSON string, optionally with external/binary buffer data.
///
/// The model must be well formed where it is read: finite positions, accessors inside their
/// buffer views, no URI only on the first buffer (the binary chunk of a GLB), and at most
/// 256 MiB of decoded animation keyframes.
pub fn parse_gltf(json_str: &str, bin_buffer: Option<&[u8]>) -> Result<GltfModel, String> {
    parse(json_str, bin_buffer, Parts::All)
}

/// What of a model is decoded.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Parts {
    /// The mesh with its skin, nodes and animations.
    All,
    /// The mesh as it stands: what a still picture needs, and nothing that could cost more than
    /// the file is large.
    Mesh,
}

/// The mesh of a `.glb` or `.gltf` file, without its skin, nodes and animations, which are left
/// empty and are not decoded.
pub(crate) fn parse_mesh(bytes: &[u8]) -> Result<GltfModel, String> {
    if bytes.starts_with(b"glTF") {
        let (json, bin) = glb_chunks(bytes)?;
        parse(json, bin, Parts::Mesh)
    } else {
        let json = std::str::from_utf8(bytes).map_err(|_| "not a glTF file".to_string())?;
        parse(json, None, Parts::Mesh)
    }
}

fn parse(json_str: &str, bin_buffer: Option<&[u8]>, parts: Parts) -> Result<GltfModel, String> {
    let root: GltfRoot =
        serde_json::from_str(json_str).map_err(|e| format!("glTF JSON parse error: {e}"))?;

    // Resolve buffers
    let mut resolved_buffers: Vec<Cow<'_, [u8]>> = Vec::new();
    for (i, buf) in root.buffers.iter().enumerate() {
        if let Some(ref uri) = buf.uri {
            if let Some(base64_data) = uri.strip_prefix("data:application/octet-stream;base64,") {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(base64_data)
                    .map_err(|e| format!("Base64 decode error in buffer {i}: {e}"))?;
                resolved_buffers.push(Cow::Owned(bytes));
            } else if let Some(base64_data) =
                uri.strip_prefix("data:application/gltf-buffer;base64,")
            {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(base64_data)
                    .map_err(|e| format!("Base64 decode error in buffer {i}: {e}"))?;
                resolved_buffers.push(Cow::Owned(bytes));
            } else {
                return Err(format!(
                    "External file URIs not supported in sandboxed glTF parser: {uri}"
                ));
            }
        } else if i > 0 {
            // As GLB requires. A copy of the chunk for every such buffer would let a small file
            // take memory without bound.
            return Err(format!(
                "Buffer {i} has no URI; only the first buffer may use the binary chunk of a GLB"
            ));
        } else if let Some(bin) = bin_buffer {
            resolved_buffers.push(Cow::Borrowed(bin));
        } else {
            return Err(format!(
                "Buffer {i} has no URI and no binary chunk was provided"
            ));
        }
    }

    // Extract first mesh
    let mesh_def = root
        .meshes
        .first()
        .ok_or_else(|| "glTF file contains no meshes".to_string())?;
    let prim = mesh_def
        .primitives
        .first()
        .ok_or_else(|| "Mesh has no primitives".to_string())?;

    // Extract POSITION attribute
    let pos_accessor_idx = prim
        .attributes
        .get("POSITION")
        .copied()
        .ok_or_else(|| "Primitive missing POSITION attribute".to_string())?;

    let vertices = read_vec3_accessor(&root, &resolved_buffers, pos_accessor_idx)?;

    // Extract indices (faces)
    let faces = if let Some(indices_idx) = prim.indices {
        read_indices_accessor(&root, &resolved_buffers, indices_idx)?
    } else {
        (0..vertices.len() / 3)
            .map(|i| vec![i * 3, i * 3 + 1, i * 3 + 2])
            .collect()
    };

    if let Some(index) = faces
        .iter()
        .flatten()
        .find(|&&index| index >= vertices.len())
    {
        return Err(format!(
            "Face index {index} is out of range: the mesh has {} vertices",
            vertices.len()
        ));
    }

    // Extract base color
    let mut base_color = Color::rgb(0x3b, 0x82, 0xf6);
    if let Some(mat_idx) = prim.material {
        if let Some(mat) = root.materials.get(mat_idx) {
            if let Some(ref pbr) = mat.pbr {
                if let Some(factor) = pbr.base_color_factor {
                    base_color = Color::rgba(
                        (factor[0].clamp(0.0, 1.0) * 255.0) as u8,
                        (factor[1].clamp(0.0, 1.0) * 255.0) as u8,
                        (factor[2].clamp(0.0, 1.0) * 255.0) as u8,
                        (factor[3].clamp(0.0, 1.0) * 255.0) as u8,
                    );
                }
            }
        }
    }

    let (rest_center, rest_scale) = compute_bounds(&vertices);
    let name = mesh_def.name.clone().unwrap_or_else(|| "Model3D".into());

    if parts == Parts::Mesh {
        let mut mesh = Mesh3D::new(vertices, faces);
        apply_normalization(&mut mesh, rest_center, rest_scale);
        return Ok(GltfModel {
            name,
            mesh,
            base_color,
            skinned_vertices: Vec::new(),
            skin: None,
            nodes: Vec::new(),
            animations: Vec::new(),
            rest_center,
            rest_scale,
        });
    }

    // Parse JOINTS_0 & WEIGHTS_0
    let joints_opt = prim
        .attributes
        .get("JOINTS_0")
        .and_then(|&idx| read_vec4_u16_accessor(&root, &resolved_buffers, idx).ok());

    let weights_opt = prim
        .attributes
        .get("WEIGHTS_0")
        .and_then(|&idx| read_vec4_f32_accessor(&root, &resolved_buffers, idx).ok());

    let skinned_vertices = if let (Some(joints), Some(weights)) = (joints_opt, weights_opt) {
        vertices
            .iter()
            .enumerate()
            .map(|(i, &pos)| SkinnedVertex {
                position: pos,
                normal: Vec3::new(0.0, 1.0, 0.0),
                joints: joints.get(i).copied().unwrap_or([0, 0, 0, 0]),
                weights: weights.get(i).copied().unwrap_or([1.0, 0.0, 0.0, 0.0]),
            })
            .collect()
    } else {
        vertices
            .iter()
            .map(|&pos| SkinnedVertex {
                position: pos,
                normal: Vec3::new(0.0, 1.0, 0.0),
                joints: [0, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            })
            .collect()
    };

    // Parse Nodes
    let mut nodes = Vec::with_capacity(root.nodes.len());
    for (i, n) in root.nodes.iter().enumerate() {
        let name = n.name.clone().unwrap_or_else(|| format!("Node_{i}"));
        let translation = n
            .translation
            .map(|t| Vec3::new(t[0], t[1], t[2]))
            .unwrap_or_default();
        let rotation = n
            .rotation
            .map(|r| Quat::new(r[0], r[1], r[2], r[3]).normalize())
            .unwrap_or(Quat::IDENTITY);
        let scale = n
            .scale
            .map(|s| Vec3::new(s[0], s[1], s[2]))
            .unwrap_or(Vec3::new(1.0, 1.0, 1.0));

        nodes.push(GltfNodeData {
            name,
            children: n.children.clone(),
            translation,
            rotation,
            scale,
        });
    }

    // Parse Skin
    let skin = if let Some(skin_def) = root.skins.first() {
        let ibms = if let Some(ibm_idx) = skin_def.inverse_bind_matrices {
            read_mat4_accessor(&root, &resolved_buffers, ibm_idx).unwrap_or_default()
        } else {
            vec![Mat4::IDENTITY; skin_def.joints.len()]
        };
        Some(GltfSkinData {
            joints: skin_def.joints.clone(),
            inverse_bind_matrices: ibms,
        })
    } else {
        None
    };

    // Parse Animations
    if keyframe_bytes(&root, &resolved_buffers) > MAX_KEYFRAME_BYTES {
        return Err(format!(
            "The animations decode to more than {MAX_KEYFRAME_BYTES} bytes of keyframes"
        ));
    }
    let mut animations = Vec::new();
    for anim_def in &root.animations {
        let mut channels = Vec::new();
        let mut max_time = 0.0f32;

        for ch in &anim_def.channels {
            let Some((target_node, property)) = animated(ch) else {
                continue;
            };

            let Some(sampler) = anim_def.samplers.get(ch.sampler) else {
                continue;
            };

            let Ok(timestamps) = read_f32_accessor(&root, &resolved_buffers, sampler.input) else {
                continue;
            };
            let Ok(values) =
                read_anim_values_accessor(&root, &resolved_buffers, sampler.output, property)
            else {
                continue;
            };

            if let Some(&last) = timestamps.last() {
                if last > max_time {
                    max_time = last;
                }
            }

            channels.push(GltfChannelData {
                target_node,
                property,
                timestamps,
                values,
            });
        }

        animations.push(GltfAnimationData {
            name: anim_def.name.clone().unwrap_or_else(|| "Animation".into()),
            duration: max_time,
            channels,
        });
    }

    let mut mesh = Mesh3D::new(vertices, faces);
    apply_normalization(&mut mesh, rest_center, rest_scale);

    Ok(GltfModel {
        name,
        mesh,
        base_color,
        skinned_vertices,
        skin,
        nodes,
        animations,
        rest_center,
        rest_scale,
    })
}

impl GltfModel {
    /// Sample a skinned skeletal animation pose at `time_sec` and return the deformed [`Mesh3D`].
    pub fn sample_pose(&self, time_sec: f32) -> Mesh3D {
        let (Some(skin), Some(anim)) = (&self.skin, self.animations.first()) else {
            return self.mesh.clone();
        };

        if self.skinned_vertices.is_empty() || skin.joints.is_empty() || self.nodes.is_empty() {
            return self.mesh.clone();
        }

        let duration = anim.duration.max(0.001);
        let time = if duration > 0.0 {
            let t = time_sec % duration;
            if t == 0.0 && time_sec > 0.0 {
                duration
            } else {
                t
            }
        } else {
            0.0
        };

        let mut local_t: Vec<Vec3> = self.nodes.iter().map(|n| n.translation).collect();
        let mut local_r: Vec<Quat> = self.nodes.iter().map(|n| n.rotation).collect();
        let mut local_s: Vec<Vec3> = self.nodes.iter().map(|n| n.scale).collect();

        // Sample animated channels
        for ch in &anim.channels {
            if ch.timestamps.is_empty()
                || ch.values.is_empty()
                || ch.target_node >= self.nodes.len()
            {
                continue;
            }

            let val = if time <= ch.timestamps[0] {
                ch.values[0]
            } else if time >= *ch.timestamps.last().unwrap() {
                *ch.values.last().unwrap()
            } else {
                let mut idx = 0;
                while idx + 1 < ch.timestamps.len() && ch.timestamps[idx + 1] <= time {
                    idx += 1;
                }
                let t0 = ch.timestamps[idx];
                let t1 = ch.timestamps[idx + 1];
                let alpha = if (t1 - t0).abs() > 1e-6 {
                    (time - t0) / (t1 - t0)
                } else {
                    0.0
                };
                let v0 = ch.values[idx];
                let v1 = ch.values[idx + 1];

                match ch.property {
                    AnimationProperty::Rotation => {
                        let q0 = Quat::new(v0[0], v0[1], v0[2], v0[3]);
                        let q1 = Quat::new(v1[0], v1[1], v1[2], v1[3]);
                        let q = q0.nlerp(q1, alpha);
                        [q.x, q.y, q.z, q.w]
                    }
                    AnimationProperty::Translation | AnimationProperty::Scale => [
                        v0[0] + (v1[0] - v0[0]) * alpha,
                        v0[1] + (v1[1] - v0[1]) * alpha,
                        v0[2] + (v1[2] - v0[2]) * alpha,
                        1.0,
                    ],
                }
            };

            match ch.property {
                AnimationProperty::Translation => {
                    local_t[ch.target_node] = Vec3::new(val[0], val[1], val[2]);
                }
                AnimationProperty::Rotation => {
                    local_r[ch.target_node] = Quat::new(val[0], val[1], val[2], val[3]).normalize();
                }
                AnimationProperty::Scale => {
                    local_s[ch.target_node] = Vec3::new(val[0], val[1], val[2]);
                }
            }
        }

        // Forward Kinematics (FK)
        let mut world_matrices = vec![Mat4::IDENTITY; self.nodes.len()];
        let mut is_child = vec![false; self.nodes.len()];
        for node in &self.nodes {
            for &child in &node.children {
                if child < is_child.len() {
                    is_child[child] = true;
                }
            }
        }

        fn eval_fk(
            node_idx: usize,
            parent_world: &Mat4,
            nodes: &[GltfNodeData],
            local_t: &[Vec3],
            local_r: &[Quat],
            local_s: &[Vec3],
            world_matrices: &mut [Mat4],
        ) {
            let local_m = Mat4::from_translation_rotation_scale(
                local_t[node_idx],
                local_r[node_idx],
                local_s[node_idx],
            );
            let world_m = parent_world.mul(&local_m);
            world_matrices[node_idx] = world_m;

            for &child in &nodes[node_idx].children {
                if child < nodes.len() {
                    eval_fk(
                        child,
                        &world_m,
                        nodes,
                        local_t,
                        local_r,
                        local_s,
                        world_matrices,
                    );
                }
            }
        }

        for (i, &child) in is_child.iter().enumerate() {
            if !child {
                eval_fk(
                    i,
                    &Mat4::IDENTITY,
                    &self.nodes,
                    &local_t,
                    &local_r,
                    &local_s,
                    &mut world_matrices,
                );
            }
        }

        // Joint skinning matrices: S_j = M_joint_world * IBM_j
        let mut skin_matrices = Vec::with_capacity(skin.joints.len());
        for (j, &joint_node) in skin.joints.iter().enumerate() {
            let ibm = skin
                .inverse_bind_matrices
                .get(j)
                .copied()
                .unwrap_or(Mat4::IDENTITY);
            let world = world_matrices
                .get(joint_node)
                .copied()
                .unwrap_or(Mat4::IDENTITY);
            skin_matrices.push(world.mul(&ibm));
        }

        // Vertex Skinning
        let mut deformed = Vec::with_capacity(self.skinned_vertices.len());
        for sv in &self.skinned_vertices {
            let mut pos = Vec3::new(0.0, 0.0, 0.0);
            for i in 0..4 {
                let w = sv.weights[i];
                if w > 1e-4 {
                    let j_idx = sv.joints[i] as usize;
                    if let Some(m) = skin_matrices.get(j_idx) {
                        let tp = m.transform_point(sv.position);
                        pos.x += tp.x * w;
                        pos.y += tp.y * w;
                        pos.z += tp.z * w;
                    }
                }
            }
            deformed.push(pos);
        }

        let mut mesh = Mesh3D::new(deformed, self.mesh.faces.clone());
        apply_normalization(&mut mesh, self.rest_center, self.rest_scale);
        mesh
    }
}

/// The node and the property that a channel animates; `None` for a channel that is not decoded,
/// such as one of morph target weights.
fn animated(channel: &GltfAnimChannelDef) -> Option<(usize, AnimationProperty)> {
    let property = match channel.target.path.as_str() {
        "translation" => AnimationProperty::Translation,
        "rotation" => AnimationProperty::Rotation,
        "scale" => AnimationProperty::Scale,
        _ => return None,
    };
    Some((channel.target.node?, property))
}

/// The bytes that the channels of all the animations would decode to. It is worked out from the
/// accessor counts before any channel is read, so that neither the memory nor the time it takes to
/// refuse a model grows with them, and a channel that turns out to be broken costs like any other.
fn keyframe_bytes(root: &GltfRoot, buffers: &[Cow<'_, [u8]>]) -> usize {
    // A keyframe takes at least four bytes of a buffer, so no accessor that can be read holds
    // more of them than this. One that claims more is broken, and its channel is left out.
    let most = buffers.iter().map(|buffer| buffer.len()).max().unwrap_or(0) / 4;
    let count = |index: usize| {
        root.accessors
            .get(index)
            .map_or(0, |accessor| accessor.count.min(most))
    };
    let channel_bytes = |animation: &GltfAnimationDef, channel: &GltfAnimChannelDef| {
        animation
            .samplers
            .get(channel.sampler)
            .map_or(0, |sampler| {
                let times = count(sampler.input).saturating_mul(std::mem::size_of::<f32>());
                let values = count(sampler.output).saturating_mul(std::mem::size_of::<[f32; 4]>());
                times.saturating_add(values)
            })
    };
    root.animations
        .iter()
        .flat_map(|animation| {
            animation
                .channels
                .iter()
                .filter(|channel| animated(channel).is_some())
                .map(move |channel| channel_bytes(animation, channel))
        })
        .fold(0, usize::saturating_add)
}

/// Load a binary `.glb` model from raw bytes.
pub fn parse_glb(bytes: &[u8]) -> Result<GltfModel, String> {
    let (json, bin) = glb_chunks(bytes)?;
    parse_gltf(json, bin)
}

/// The JSON chunk of a GLB, and its binary chunk if it has one.
fn glb_chunks(bytes: &[u8]) -> Result<(&str, Option<&[u8]>), String> {
    if bytes.len() < 12 {
        return Err("Invalid GLB: file too short".into());
    }

    let magic = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    if magic != 0x4654_6C67 {
        return Err(format!("Invalid GLB magic header: {magic:#x}"));
    }

    let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    if version != 2 {
        return Err(format!("Unsupported GLB version: {version}"));
    }

    let mut offset = 12;
    let mut json_str = None;
    let mut bin_chunk = None;

    while offset + 8 <= bytes.len() {
        let chunk_len = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        let chunk_type = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap());
        offset += 8;

        if offset + chunk_len > bytes.len() {
            return Err("GLB chunk extends past end of file".into());
        }

        let chunk_data = &bytes[offset..offset + chunk_len];

        match chunk_type {
            0x4E4F_534A => {
                let s = std::str::from_utf8(chunk_data)
                    .map_err(|e| format!("Invalid UTF-8 in GLB JSON chunk: {e}"))?;
                json_str = Some(s);
            }
            0x004E_4942 => {
                bin_chunk = Some(chunk_data);
            }
            _ => {}
        }

        offset += chunk_len;
    }

    let json = json_str.ok_or_else(|| "GLB contains no JSON chunk".to_string())?;
    Ok((json, bin_chunk))
}

/// Where the accessor's data starts, once its buffer view and the buffer are known to hold all of
/// it.
///
/// The count and the offsets come from the file, so nothing is indexed or
/// allocated with them before this check.
fn accessor_start(
    buf: &[u8],
    view: &GltfBufferView,
    accessor: &GltfAccessor,
    item_size: usize,
    what: &str,
) -> Result<usize, String> {
    let start = view.byte_offset.checked_add(accessor.byte_offset);
    let length = accessor.count.checked_mul(item_size);
    // Past its view lie bytes that belong to something else.
    let end_in_view = length.and_then(|length| accessor.byte_offset.checked_add(length));
    if end_in_view.is_none_or(|end| end > view.byte_length) {
        return Err(format!(
            "Buffer overrun reading {what}: the accessor runs past its bufferView"
        ));
    }
    match (start, length) {
        (Some(start), Some(length))
            if start
                .checked_add(length)
                .is_some_and(|end| end <= buf.len()) =>
        {
            Ok(start)
        }
        _ => Err(format!("Buffer overrun reading {what}")),
    }
}

fn read_vec3_accessor(
    root: &GltfRoot,
    buffers: &[Cow<'_, [u8]>],
    accessor_idx: usize,
) -> Result<Vec<Vec3>, String> {
    let accessor = root
        .accessors
        .get(accessor_idx)
        .ok_or_else(|| format!("Invalid accessor index {accessor_idx}"))?;

    if accessor.accessor_type != "VEC3" || accessor.component_type != 5126 {
        return Err("POSITION accessor must be VEC3 of FLOAT".into());
    }

    let bv_idx = accessor
        .buffer_view
        .ok_or_else(|| "Accessor has no bufferView".to_string())?;
    let bv = root
        .buffer_views
        .get(bv_idx)
        .ok_or_else(|| format!("Invalid bufferView index {bv_idx}"))?;

    let buf = buffers
        .get(bv.buffer)
        .ok_or_else(|| format!("Invalid buffer index {}", bv.buffer))?;

    let float_bytes = 12;
    let start = accessor_start(buf, bv, accessor, float_bytes, "VEC3 positions")?;

    let mut vertices = Vec::with_capacity(accessor.count);
    for i in 0..accessor.count {
        let o = start + i * float_bytes;
        let x = f32::from_le_bytes(buf[o..o + 4].try_into().unwrap());
        let y = f32::from_le_bytes(buf[o + 4..o + 8].try_into().unwrap());
        let z = f32::from_le_bytes(buf[o + 8..o + 12].try_into().unwrap());
        if !(x.is_finite() && y.is_finite() && z.is_finite()) {
            return Err(format!("POSITION of vertex {i} is not a finite number"));
        }
        vertices.push(Vec3::new(x, y, z));
    }

    Ok(vertices)
}

fn read_mat4_accessor(
    root: &GltfRoot,
    buffers: &[Cow<'_, [u8]>],
    accessor_idx: usize,
) -> Result<Vec<Mat4>, String> {
    let accessor = root
        .accessors
        .get(accessor_idx)
        .ok_or_else(|| format!("Invalid accessor index {accessor_idx}"))?;

    let bv_idx = accessor
        .buffer_view
        .ok_or_else(|| "Accessor has no bufferView".to_string())?;
    let bv = root
        .buffer_views
        .get(bv_idx)
        .ok_or_else(|| format!("Invalid bufferView index {bv_idx}"))?;

    let buf = buffers
        .get(bv.buffer)
        .ok_or_else(|| format!("Invalid buffer index {}", bv.buffer))?;

    let matrix_bytes = 64; // 16 * 4
    let start = accessor_start(buf, bv, accessor, matrix_bytes, "MAT4")?;

    let mut matrices = Vec::with_capacity(accessor.count);
    for i in 0..accessor.count {
        let o = start + i * matrix_bytes;
        let mut m = [0.0f32; 16];
        for (k, item) in m.iter_mut().enumerate() {
            let mo = o + k * 4;
            *item = f32::from_le_bytes(buf[mo..mo + 4].try_into().unwrap());
        }
        matrices.push(Mat4(m));
    }

    Ok(matrices)
}

fn read_vec4_u16_accessor(
    root: &GltfRoot,
    buffers: &[Cow<'_, [u8]>],
    accessor_idx: usize,
) -> Result<Vec<[u16; 4]>, String> {
    let accessor = root
        .accessors
        .get(accessor_idx)
        .ok_or_else(|| format!("Invalid accessor index {accessor_idx}"))?;

    let bv_idx = accessor
        .buffer_view
        .ok_or_else(|| "Accessor has no bufferView".to_string())?;
    let bv = root
        .buffer_views
        .get(bv_idx)
        .ok_or_else(|| format!("Invalid bufferView index {bv_idx}"))?;

    let buf = buffers
        .get(bv.buffer)
        .ok_or_else(|| format!("Invalid buffer index {}", bv.buffer))?;

    let mut out = Vec::new();

    match accessor.component_type {
        5121 => {
            let item_size = 4;
            let start = accessor_start(buf, bv, accessor, item_size, "u8 JOINTS_0")?;
            for i in 0..accessor.count {
                let o = start + i * item_size;
                out.push([
                    buf[o] as u16,
                    buf[o + 1] as u16,
                    buf[o + 2] as u16,
                    buf[o + 3] as u16,
                ]);
            }
        }
        5123 => {
            let item_size = 8;
            let start = accessor_start(buf, bv, accessor, item_size, "u16 JOINTS_0")?;
            for i in 0..accessor.count {
                let o = start + i * item_size;
                out.push([
                    u16::from_le_bytes(buf[o..o + 2].try_into().unwrap()),
                    u16::from_le_bytes(buf[o + 2..o + 4].try_into().unwrap()),
                    u16::from_le_bytes(buf[o + 4..o + 6].try_into().unwrap()),
                    u16::from_le_bytes(buf[o + 6..o + 8].try_into().unwrap()),
                ]);
            }
        }
        _ => return Err("Unsupported componentType for JOINTS_0".into()),
    }

    Ok(out)
}

fn read_vec4_f32_accessor(
    root: &GltfRoot,
    buffers: &[Cow<'_, [u8]>],
    accessor_idx: usize,
) -> Result<Vec<[f32; 4]>, String> {
    let accessor = root
        .accessors
        .get(accessor_idx)
        .ok_or_else(|| format!("Invalid accessor index {accessor_idx}"))?;

    let bv_idx = accessor
        .buffer_view
        .ok_or_else(|| "Accessor has no bufferView".to_string())?;
    let bv = root
        .buffer_views
        .get(bv_idx)
        .ok_or_else(|| format!("Invalid bufferView index {bv_idx}"))?;

    let buf = buffers
        .get(bv.buffer)
        .ok_or_else(|| format!("Invalid buffer index {}", bv.buffer))?;

    let mut out = Vec::new();

    match accessor.component_type {
        5126 => {
            let item_size = 16;
            let start = accessor_start(buf, bv, accessor, item_size, "f32 WEIGHTS_0")?;
            for i in 0..accessor.count {
                let o = start + i * item_size;
                out.push([
                    f32::from_le_bytes(buf[o..o + 4].try_into().unwrap()),
                    f32::from_le_bytes(buf[o + 4..o + 8].try_into().unwrap()),
                    f32::from_le_bytes(buf[o + 8..o + 12].try_into().unwrap()),
                    f32::from_le_bytes(buf[o + 12..o + 16].try_into().unwrap()),
                ]);
            }
        }
        5121 => {
            let item_size = 4;
            let start = accessor_start(buf, bv, accessor, item_size, "u8 WEIGHTS_0")?;
            for i in 0..accessor.count {
                let o = start + i * item_size;
                out.push([
                    buf[o] as f32 / 255.0,
                    buf[o + 1] as f32 / 255.0,
                    buf[o + 2] as f32 / 255.0,
                    buf[o + 3] as f32 / 255.0,
                ]);
            }
        }
        _ => return Err("Unsupported componentType for WEIGHTS_0".into()),
    }

    Ok(out)
}

fn read_f32_accessor(
    root: &GltfRoot,
    buffers: &[Cow<'_, [u8]>],
    accessor_idx: usize,
) -> Result<Vec<f32>, String> {
    let accessor = root
        .accessors
        .get(accessor_idx)
        .ok_or_else(|| format!("Invalid accessor index {accessor_idx}"))?;

    let bv_idx = accessor
        .buffer_view
        .ok_or_else(|| "Accessor has no bufferView".to_string())?;
    let bv = root
        .buffer_views
        .get(bv_idx)
        .ok_or_else(|| format!("Invalid bufferView index {bv_idx}"))?;

    let buf = buffers
        .get(bv.buffer)
        .ok_or_else(|| format!("Invalid buffer index {}", bv.buffer))?;

    let item_size = 4;
    let start = accessor_start(buf, bv, accessor, item_size, "f32 timeline")?;

    let mut out = Vec::with_capacity(accessor.count);
    for i in 0..accessor.count {
        let o = start + i * item_size;
        out.push(f32::from_le_bytes(buf[o..o + 4].try_into().unwrap()));
    }

    Ok(out)
}

fn read_anim_values_accessor(
    root: &GltfRoot,
    buffers: &[Cow<'_, [u8]>],
    accessor_idx: usize,
    property: AnimationProperty,
) -> Result<Vec<[f32; 4]>, String> {
    let accessor = root
        .accessors
        .get(accessor_idx)
        .ok_or_else(|| format!("Invalid accessor index {accessor_idx}"))?;

    let bv_idx = accessor
        .buffer_view
        .ok_or_else(|| "Accessor has no bufferView".to_string())?;
    let bv = root
        .buffer_views
        .get(bv_idx)
        .ok_or_else(|| format!("Invalid bufferView index {bv_idx}"))?;

    let buf = buffers
        .get(bv.buffer)
        .ok_or_else(|| format!("Invalid buffer index {}", bv.buffer))?;

    let mut out = Vec::new();

    match property {
        AnimationProperty::Rotation => {
            let item_size = 16;
            let start = accessor_start(buf, bv, accessor, item_size, "rotation values")?;
            for i in 0..accessor.count {
                let o = start + i * item_size;
                out.push([
                    f32::from_le_bytes(buf[o..o + 4].try_into().unwrap()),
                    f32::from_le_bytes(buf[o + 4..o + 8].try_into().unwrap()),
                    f32::from_le_bytes(buf[o + 8..o + 12].try_into().unwrap()),
                    f32::from_le_bytes(buf[o + 12..o + 16].try_into().unwrap()),
                ]);
            }
        }
        AnimationProperty::Translation | AnimationProperty::Scale => {
            let item_size = 12;
            let start = accessor_start(buf, bv, accessor, item_size, "translation/scale values")?;
            for i in 0..accessor.count {
                let o = start + i * item_size;
                out.push([
                    f32::from_le_bytes(buf[o..o + 4].try_into().unwrap()),
                    f32::from_le_bytes(buf[o + 4..o + 8].try_into().unwrap()),
                    f32::from_le_bytes(buf[o + 8..o + 12].try_into().unwrap()),
                    1.0,
                ]);
            }
        }
    }

    Ok(out)
}

fn read_indices_accessor(
    root: &GltfRoot,
    buffers: &[Cow<'_, [u8]>],
    accessor_idx: usize,
) -> Result<Vec<Vec<usize>>, String> {
    let accessor = root
        .accessors
        .get(accessor_idx)
        .ok_or_else(|| format!("Invalid accessor index {accessor_idx}"))?;

    let bv_idx = accessor
        .buffer_view
        .ok_or_else(|| "Accessor has no bufferView".to_string())?;
    let bv = root
        .buffer_views
        .get(bv_idx)
        .ok_or_else(|| format!("Invalid bufferView index {bv_idx}"))?;

    let buf = buffers
        .get(bv.buffer)
        .ok_or_else(|| format!("Invalid buffer index {}", bv.buffer))?;

    let mut flat_indices = Vec::new();

    match accessor.component_type {
        5123 => {
            let item_size = 2;
            let start = accessor_start(buf, bv, accessor, item_size, "u16 indices")?;
            for i in 0..accessor.count {
                let o = start + i * item_size;
                let idx = u16::from_le_bytes(buf[o..o + 2].try_into().unwrap());
                flat_indices.push(idx as usize);
            }
        }
        5125 => {
            let item_size = 4;
            let start = accessor_start(buf, bv, accessor, item_size, "u32 indices")?;
            for i in 0..accessor.count {
                let o = start + i * item_size;
                let idx = u32::from_le_bytes(buf[o..o + 4].try_into().unwrap());
                flat_indices.push(idx as usize);
            }
        }
        _ => return Err("Unsupported index componentType".into()),
    }

    let mut faces = Vec::with_capacity(flat_indices.len() / 3);
    for chunk in flat_indices.chunks_exact(3) {
        faces.push(vec![chunk[0], chunk[1], chunk[2]]);
    }

    Ok(faces)
}

fn compute_bounds(vertices: &[Vec3]) -> (Vec3, f32) {
    if vertices.is_empty() {
        return (Vec3::default(), 1.0);
    }

    let mut min_x = f32::MAX;
    let mut max_x = f32::MIN;
    let mut min_y = f32::MAX;
    let mut max_y = f32::MIN;
    let mut min_z = f32::MAX;
    let mut max_z = f32::MIN;

    for v in vertices {
        min_x = min_x.min(v.x);
        max_x = max_x.max(v.x);
        min_y = min_y.min(v.y);
        max_y = max_y.max(v.y);
        min_z = min_z.min(v.z);
        max_z = max_z.max(v.z);
    }

    let cx = (min_x + max_x) * 0.5;
    let cy = (min_y + max_y) * 0.5;
    let cz = (min_z + max_z) * 0.5;

    let span_x = (max_x - min_x).abs();
    let span_y = (max_y - min_y).abs();
    let span_z = (max_z - min_z).abs();
    let max_span = span_x.max(span_y).max(span_z).max(1e-4);

    (Vec3::new(cx, cy, cz), 1.0 / max_span)
}

fn apply_normalization(mesh: &mut Mesh3D, center: Vec3, scale: f32) {
    for v in &mut mesh.vertices {
        v.x = (v.x - center.x) * scale;
        v.y = (v.y - center.y) * scale;
        v.z = (v.z - center.z) * scale;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_embedded_gltf_triangle() {
        let mut bin = Vec::new();
        for &(x, y, z) in &[
            (-1.0f32, 0.0f32, 0.0f32),
            (1.0f32, 0.0f32, 0.0f32),
            (0.0f32, 1.0f32, 0.0f32),
        ] {
            bin.extend_from_slice(&x.to_le_bytes());
            bin.extend_from_slice(&y.to_le_bytes());
            bin.extend_from_slice(&z.to_le_bytes());
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bin);

        let json = format!(
            r#"{{
                "asset": {{ "version": "2.0" }},
                "buffers": [{{ "byteLength": {}, "uri": "data:application/octet-stream;base64,{}" }}],
                "bufferViews": [{{ "buffer": 0, "byteOffset": 0, "byteLength": {} }}],
                "accessors": [{{ "bufferView": 0, "byteOffset": 0, "componentType": 5126, "count": 3, "type": "VEC3" }}],
                "meshes": [{{
                    "name": "TestTriangle",
                    "primitives": [{{ "attributes": {{ "POSITION": 0 }} }}]
                }}]
            }}"#,
            bin.len(),
            b64,
            bin.len()
        );

        let model = parse_gltf(&json, None).expect("parse gltf");
        assert_eq!(model.name, "TestTriangle");
        assert_eq!(model.mesh.vertices.len(), 3);
        assert_eq!(model.mesh.faces.len(), 1);
        assert_eq!(model.mesh.faces[0], vec![0, 1, 2]);
    }

    /// A one-triangle model whose index buffer holds `indices` and claims `count` of them.
    fn indexed_triangle(indices: [u16; 3], position_count: u64, index_count: u64) -> String {
        let mut bin = Vec::new();
        for value in [-1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            bin.extend_from_slice(&value.to_le_bytes());
        }
        for index in indices {
            bin.extend_from_slice(&index.to_le_bytes());
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bin);
        format!(
            r#"{{
                "asset": {{ "version": "2.0" }},
                "buffers": [{{ "byteLength": {}, "uri": "data:application/octet-stream;base64,{b64}" }}],
                "bufferViews": [
                    {{ "buffer": 0, "byteOffset": 0, "byteLength": 36 }},
                    {{ "buffer": 0, "byteOffset": 36, "byteLength": 6 }}
                ],
                "accessors": [
                    {{ "bufferView": 0, "componentType": 5126, "count": {position_count}, "type": "VEC3" }},
                    {{ "bufferView": 1, "componentType": 5123, "count": {index_count}, "type": "SCALAR" }}
                ],
                "meshes": [{{ "primitives": [{{ "attributes": {{ "POSITION": 0 }}, "indices": 1 }}] }}]
            }}"#,
            bin.len()
        )
    }

    #[test]
    fn a_face_that_points_past_the_vertices_is_an_error() {
        assert!(parse_gltf(&indexed_triangle([0, 1, 2], 3, 3), None).is_ok());

        let error = parse_gltf(&indexed_triangle([0, 1, 3], 3, 3), None).unwrap_err();

        assert!(error.contains("index 3"), "{error}");
    }

    #[test]
    fn an_index_count_far_past_the_buffer_is_an_error() {
        let json = indexed_triangle([0, 1, 2], 3, 1_000_000_000_000_000);

        let error = parse_gltf(&json, None).unwrap_err();

        assert!(error.contains("overrun"), "{error}");
    }

    #[test]
    fn a_count_whose_byte_length_overflows_is_an_error() {
        let json = indexed_triangle([0, 1, 2], u64::MAX / 2, 3);

        let error = parse_gltf(&json, None).unwrap_err();

        assert!(error.contains("overrun"), "{error}");
    }

    /// A GLB with one JSON chunk and one binary chunk.
    fn glb(json: &serde_json::Value, bin: &[u8]) -> Vec<u8> {
        let mut json = json.to_string().into_bytes();
        json.resize(json.len().next_multiple_of(4), b' ');
        let mut bin = bin.to_vec();
        bin.resize(bin.len().next_multiple_of(4), 0);
        let length = |length: usize| u32::try_from(length).expect("small").to_le_bytes();

        let mut file = b"glTF".to_vec();
        file.extend_from_slice(&2u32.to_le_bytes());
        file.extend_from_slice(&length(12 + 8 + json.len() + 8 + bin.len()));
        file.extend_from_slice(&length(json.len()));
        file.extend_from_slice(b"JSON");
        file.extend_from_slice(&json);
        file.extend_from_slice(&length(bin.len()));
        file.extend_from_slice(b"BIN\0");
        file.extend_from_slice(&bin);
        file
    }

    fn floats(values: &[f32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    }

    const TRIANGLE: [f32; 9] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];

    /// The JSON of a triangle whose positions are the first 36 bytes of the binary chunk.
    fn triangle_json() -> serde_json::Value {
        serde_json::json!({
            "asset": { "version": "2.0" },
            "buffers": [{}],
            "bufferViews": [{ "buffer": 0, "byteLength": 36 }],
            "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }]
        })
    }

    /// The error of a model that must not load. A model that does load is not printed: it can be
    /// very large.
    fn refusal(file: &[u8]) -> String {
        match parse_glb(file) {
            Ok(_) => panic!("the model was accepted"),
            Err(error) => error,
        }
    }

    #[test]
    fn only_the_first_buffer_may_use_the_binary_chunk() {
        let mut json = triangle_json();
        assert!(parse_glb(&glb(&json, &floats(&TRIANGLE))).is_ok());

        // Every such buffer would be another copy of the chunk.
        json["buffers"] = serde_json::json!([{}, {}]);
        let error = refusal(&glb(&json, &floats(&TRIANGLE)));

        assert!(error.contains("Buffer 1"), "{error}");
    }

    #[test]
    fn an_accessor_that_runs_past_its_buffer_view_is_an_error() {
        // The buffer goes on, with bytes that belong to something else.
        let bin = floats(&[TRIANGLE, [50.0; 9]].concat());
        let too_long = |field: &str, value: u32| {
            let mut json = triangle_json();
            json["accessors"][0][field] = value.into();
            refusal(&glb(&json, &bin))
        };

        for error in [too_long("count", 6), too_long("byteOffset", 12)] {
            assert!(error.contains("bufferView"), "{error}");
        }
    }

    #[test]
    fn a_position_that_is_not_a_finite_number_is_an_error() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut positions = TRIANGLE;
            positions[3] = bad;

            let error = refusal(&glb(&triangle_json(), &floats(&positions)));

            assert!(error.contains("finite"), "{bad}: {error}");
        }
    }

    /// A 2 MB model whose `channels` read the same 100,000 keys, from the values of the accessor
    /// `output`: accessor 2 holds them all, accessor 3 claims twice as many as there are.
    fn channels_of_the_same_keys(channels: usize, output: usize, path: &str) -> Vec<u8> {
        const KEYS: usize = 100_000;
        let mut bin = floats(&TRIANGLE);
        bin.resize(36 + KEYS * 16, 0);
        let mut json = triangle_json();
        json["bufferViews"] = serde_json::json!([
            { "buffer": 0, "byteLength": 36 },
            { "buffer": 0, "byteOffset": 36, "byteLength": KEYS * 16 }
        ]);
        json["accessors"] = serde_json::json!([
            { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" },
            { "bufferView": 1, "componentType": 5126, "count": KEYS, "type": "SCALAR" },
            { "bufferView": 1, "componentType": 5126, "count": KEYS, "type": "VEC4" },
            { "bufferView": 1, "componentType": 5126, "count": KEYS * 2, "type": "VEC4" }
        ]);
        json["nodes"] = serde_json::json!([{}]);
        let channel = serde_json::json!({ "sampler": 0, "target": { "node": 0, "path": path } });
        json["animations"] = serde_json::json!([{
            "samplers": [{ "input": 1, "output": output }],
            "channels": vec![channel; channels]
        }]);
        glb(&json, &bin)
    }

    #[test]
    fn keyframes_decoded_over_and_over_are_refused() {
        // 280 MB once decoded.
        let error = refusal(&channels_of_the_same_keys(140, 2, "rotation"));

        assert!(error.contains("keyframe"), "{error}");
    }

    #[test]
    fn keyframes_of_a_channel_that_is_then_dropped_count_too() {
        // The values cannot be read, so the channel would be left out, but only after its key
        // times had been decoded: 280 MB of them over 700 channels.
        let error = refusal(&channels_of_the_same_keys(700, 3, "rotation"));

        assert!(error.contains("keyframe"), "{error}");
    }

    #[test]
    fn keyframes_of_channels_that_are_not_decoded_do_not_count() {
        // Morph target weights are not played, however many keys they have.
        let file = channels_of_the_same_keys(700, 2, "weights");

        let model = parse_glb(&file).expect("the model");

        assert!(model.animations[0].channels.is_empty());
    }

    #[test]
    fn a_still_mesh_does_not_decode_the_animations() {
        let file = channels_of_the_same_keys(140, 2, "rotation");

        // Decoding them would be refused, as above.
        let mesh = crate::scene3d::document::gltf_mesh_from_bytes(&file).expect("the mesh");

        assert_eq!(mesh.vertices.len(), 3);
    }

    #[test]
    fn test_skeletal_bone_animation_pose_sampling() {
        let mut bin = Vec::new();

        // Accessor 0: 3 Positions [(-1, 0, 0), (1, 0, 0), (0, 1, 0)]
        let pos_start = bin.len();
        for &(x, y, z) in &[
            (-1.0f32, 0.0f32, 0.0f32),
            (1.0f32, 0.0f32, 0.0f32),
            (0.0f32, 1.0f32, 0.0f32),
        ] {
            bin.extend_from_slice(&x.to_le_bytes());
            bin.extend_from_slice(&y.to_le_bytes());
            bin.extend_from_slice(&z.to_le_bytes());
        }
        let pos_len = bin.len() - pos_start;

        // Accessor 1: JOINTS_0 (u16 x 4) -> all bound to joint 1
        let joints_start = bin.len();
        for _ in 0..3 {
            bin.extend_from_slice(&1u16.to_le_bytes());
            bin.extend_from_slice(&0u16.to_le_bytes());
            bin.extend_from_slice(&0u16.to_le_bytes());
            bin.extend_from_slice(&0u16.to_le_bytes());
        }
        let joints_len = bin.len() - joints_start;

        // Accessor 2: WEIGHTS_0 (f32 x 4) -> 1.0 weight on joint 1
        let weights_start = bin.len();
        for _ in 0..3 {
            bin.extend_from_slice(&1.0f32.to_le_bytes());
            bin.extend_from_slice(&0.0f32.to_le_bytes());
            bin.extend_from_slice(&0.0f32.to_le_bytes());
            bin.extend_from_slice(&0.0f32.to_le_bytes());
        }
        let weights_len = bin.len() - weights_start;

        // Accessor 3: Inverse bind matrices (2 x Mat4 = 2 x 64 = 128 bytes)
        let ibm_start = bin.len();
        for _ in 0..2 {
            for v in Mat4::IDENTITY.0 {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        let ibm_len = bin.len() - ibm_start;

        // Accessor 4: Animation timestamps [0.0, 1.0]
        let time_start = bin.len();
        bin.extend_from_slice(&0.0f32.to_le_bytes());
        bin.extend_from_slice(&1.0f32.to_le_bytes());
        let time_len = bin.len() - time_start;

        // Accessor 5: Animation rotations (2 x Quat: identity at t=0, 90 deg z-rotation at t=1)
        let rot_start = bin.len();
        // t=0: Quat::IDENTITY = [0, 0, 0, 1]
        bin.extend_from_slice(&0.0f32.to_le_bytes());
        bin.extend_from_slice(&0.0f32.to_le_bytes());
        bin.extend_from_slice(&0.0f32.to_le_bytes());
        bin.extend_from_slice(&1.0f32.to_le_bytes());
        // t=1: 90 deg z rot: sin(pi/4) = 0.7071068, cos(pi/4) = 0.7071068
        let half_angle = std::f32::consts::FRAC_PI_4;
        let s = half_angle.sin();
        let c = half_angle.cos();
        bin.extend_from_slice(&0.0f32.to_le_bytes());
        bin.extend_from_slice(&0.0f32.to_le_bytes());
        bin.extend_from_slice(&s.to_le_bytes());
        bin.extend_from_slice(&c.to_le_bytes());
        let rot_len = bin.len() - rot_start;

        let b64 = base64::engine::general_purpose::STANDARD.encode(&bin);

        let json = format!(
            r#"{{
                "asset": {{ "version": "2.0" }},
                "buffers": [{{ "byteLength": {}, "uri": "data:application/octet-stream;base64,{}" }}],
                "bufferViews": [
                    {{ "buffer": 0, "byteOffset": {}, "byteLength": {} }},
                    {{ "buffer": 0, "byteOffset": {}, "byteLength": {} }},
                    {{ "buffer": 0, "byteOffset": {}, "byteLength": {} }},
                    {{ "buffer": 0, "byteOffset": {}, "byteLength": {} }},
                    {{ "buffer": 0, "byteOffset": {}, "byteLength": {} }},
                    {{ "buffer": 0, "byteOffset": {}, "byteLength": {} }}
                ],
                "accessors": [
                    {{ "bufferView": 0, "byteOffset": 0, "componentType": 5126, "count": 3, "type": "VEC3" }},
                    {{ "bufferView": 1, "byteOffset": 0, "componentType": 5123, "count": 3, "type": "VEC4" }},
                    {{ "bufferView": 2, "byteOffset": 0, "componentType": 5126, "count": 3, "type": "VEC4" }},
                    {{ "bufferView": 3, "byteOffset": 0, "componentType": 5126, "count": 2, "type": "MAT4" }},
                    {{ "bufferView": 4, "byteOffset": 0, "componentType": 5126, "count": 2, "type": "SCALAR" }},
                    {{ "bufferView": 5, "byteOffset": 0, "componentType": 5126, "count": 2, "type": "VEC4" }}
                ],
                "nodes": [
                    {{ "name": "RootBone", "children": [1] }},
                    {{ "name": "AnimatedBone" }}
                ],
                "skins": [
                    {{
                        "name": "Armature",
                        "inverseBindMatrices": 3,
                        "joints": [0, 1]
                    }}
                ],
                "animations": [
                    {{
                        "name": "BoneDance",
                        "channels": [
                            {{ "sampler": 0, "target": {{ "node": 1, "path": "rotation" }} }}
                        ],
                        "samplers": [
                            {{ "input": 4, "output": 5 }}
                        ]
                    }}
                ],
                "meshes": [{{
                    "name": "SkinnedMesh",
                    "primitives": [{{
                        "attributes": {{
                            "POSITION": 0,
                            "JOINTS_0": 1,
                            "WEIGHTS_0": 2
                        }}
                    }}]
                }}]
            }}"#,
            bin.len(),
            b64,
            pos_start,
            pos_len,
            joints_start,
            joints_len,
            weights_start,
            weights_len,
            ibm_start,
            ibm_len,
            time_start,
            time_len,
            rot_start,
            rot_len
        );

        let model = parse_gltf(&json, None).expect("parse skinned gltf");
        assert_eq!(model.name, "SkinnedMesh");
        assert!(model.skin.is_some());
        assert_eq!(model.animations.len(), 1);

        // Sample pose at t=0.0 (rest pose)
        let mesh_t0 = model.sample_pose(0.0);
        // Sample pose at t=1.0 (90 deg rotation)
        let mesh_t1 = model.sample_pose(1.0);

        // At t=1.0, the vertices should be rotated
        assert_ne!(
            mesh_t0.vertices[0], mesh_t1.vertices[0],
            "Skeletal animation at t=1.0 must deform vertex positions"
        );
    }
}
