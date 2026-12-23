//! The CPU reference rasterizer of a [`Scene3DFrame`].
//!
//! It follows the drawing order documented on [`super::frame`] and the rules GPUs use, so
//! that the GPU backends can be compared with it pixel by pixel:
//!
//! - the vertex stage computes `world = model · p`, `normal = normalize(N · n)` and
//!   `clip = view_proj · world`;
//! - triangles are clipped to `-w ≤ x, y ≤ w` and `0 ≤ z ≤ w`, with reverse-Z depth;
//! - positions snap to 1/256 pixel, coverage follows the top-left rule, and the colour
//!   target takes the standard 4× sample positions;
//! - surfaces shade once per pixel, at the pixel centre, with perspective-correct
//!   attributes;
//! - colour is premultiplied RGBA8, blended and resolved per sample.
//!
//! Row bands are drawn in parallel, each in submission order, so the output does not
//! depend on the number of threads.

use super::frame::{Batch3D, Cull3D, InstanceData, LineVertex, Scene3DFrame, Vertex3D};
use super::shading::{shade, ShadowDepth};
use rayon::prelude::*;

/// Sample positions of 4× MSAA inside a pixel, in 1/256 pixel.
const SAMPLES: [(i64, i64); 4] = [(96, 32), (224, 96), (32, 160), (160, 224)];
const CENTER: (i64, i64) = (128, 128);
const BAND_ROWS: usize = 64;

/// Draw the frame as premultiplied sRGB RGBA8 rows of `width × height` pixels.
pub(crate) fn render(frame: &Scene3DFrame) -> Vec<u8> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let mut out = vec![0u8; width * height * 4];
    if width == 0 || height == 0 {
        return out;
    }
    let shadows = ShadowMaps::render(frame);
    let triangles = assemble_frame(frame);

    let mut bins = vec![Vec::new(); height.div_ceil(BAND_ROWS)];
    for (index, triangle) in triangles.iter().enumerate() {
        let (top, bottom) = triangle.rows();
        let last_row = height as i64 - 1;
        let first = top.clamp(0, last_row) as usize / BAND_ROWS;
        let last = bottom.clamp(0, last_row) as usize / BAND_ROWS;
        for bin in &mut bins[first..=last] {
            bin.push(index as u32);
        }
    }

    out.par_chunks_mut(width * BAND_ROWS * 4)
        .zip(bins.par_iter())
        .enumerate()
        .for_each(|(band, (pixels, bin))| {
            if bin.is_empty() {
                for pixel in pixels.chunks_exact_mut(4) {
                    pixel.copy_from_slice(&frame.clear);
                }
                return;
            }
            let rows = pixels.len() / (width * 4);
            let mut target = Target {
                top: (band * BAND_ROWS) as i64,
                width,
                rows,
                color: vec![frame.clear; width * rows * 4],
                depth: vec![0.0; width * rows * 4],
            };
            for &index in bin {
                target.draw(frame, &shadows, &triangles[index as usize]);
            }
            target.resolve(pixels);
        });
    out
}

// ---------------------------------------------------------------------------
// Geometry stage
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct ClipVertex {
    clip: [f32; 4],
    /// World position and normal.
    attr: [f32; 6],
}

#[derive(Debug, Clone, Copy)]
enum Paint {
    Surface {
        material: u32,
        back: bool,
        blend: bool,
    },
    Line {
        color: [f32; 4],
        blend: bool,
    },
}

/// A screen-space triangle, wound so that its edge functions are positive inside.
#[derive(Debug, Clone, Copy)]
struct Triangle {
    x: [i64; 3],
    y: [i64; 3],
    z: [f32; 3],
    inv_w: [f32; 3],
    attr: [[f32; 6]; 3],
    paint: Paint,
}

impl Triangle {
    /// First and last pixel row touched.
    fn rows(&self) -> (i64, i64) {
        let top = self.y[0].min(self.y[1]).min(self.y[2]);
        let bottom = self.y[0].max(self.y[1]).max(self.y[2]);
        (top >> 8, bottom >> 8)
    }
}

/// The triangles of the colour pass, in draw order.
fn assemble_frame(frame: &Scene3DFrame) -> Vec<Triangle> {
    let size = [frame.width as f32, frame.height as f32];
    let view_proj = &frame.view.view_proj;
    let mut out = Vec::new();
    let mut push = |triangle| out.push(triangle);
    for batch in &frame.opaque {
        assemble_batch(frame, batch, view_proj, size, batch.cull, false, &mut push);
    }
    assemble_lines(&frame.opaque_lines, size, false, &mut push);
    for batch in &frame.transparent {
        assemble_batch(frame, batch, view_proj, size, batch.cull, true, &mut push);
    }
    assemble_lines(&frame.transparent_lines, size, true, &mut push);
    out
}

fn vertex_stage(
    vertex: &Vertex3D,
    instance: &InstanceData,
    view_proj: &[[f32; 4]; 4],
) -> ClipVertex {
    let p = vertex.position;
    let m = &instance.model;
    let world: [f32; 3] =
        std::array::from_fn(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r]);
    let n = vertex.normal;
    let columns = &instance.normal;
    let mut normal: [f32; 3] =
        std::array::from_fn(|r| columns[0][r] * n[0] + columns[1][r] * n[1] + columns[2][r] * n[2]);
    let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
    if length > 1.0e-12 {
        normal = normal.map(|v| v / length);
    }
    let clip = std::array::from_fn(|r| {
        view_proj[0][r] * world[0]
            + view_proj[1][r] * world[1]
            + view_proj[2][r] * world[2]
            + view_proj[3][r]
    });
    ClipVertex {
        clip,
        attr: [
            world[0], world[1], world[2], normal[0], normal[1], normal[2],
        ],
    }
}

fn assemble_batch(
    frame: &Scene3DFrame,
    batch: &Batch3D,
    view_proj: &[[f32; 4]; 4],
    size: [f32; 2],
    cull: Cull3D,
    blend: bool,
    sink: &mut impl FnMut(Triangle),
) {
    let first_vertex = batch.first_vertex as usize;
    let vertices = &frame.vertices[first_vertex..][..batch.vertex_count as usize];
    let indices = &frame.indices[batch.first_index as usize..][..batch.index_count as usize];
    let instances =
        &frame.instances[batch.first_instance as usize..][..batch.instance_count as usize];
    let mut transformed = Vec::with_capacity(vertices.len());
    let mut clipper = Clipper::default();
    for instance in instances {
        transformed.clear();
        transformed.extend(
            vertices
                .iter()
                .map(|v| vertex_stage(v, instance, view_proj)),
        );
        for triangle in indices.chunks_exact(3) {
            let corners = [0, 1, 2].map(|i| transformed[triangle[i] as usize - first_vertex]);
            let paint = |back| Paint::Surface {
                material: instance.material[0],
                back,
                blend,
            };
            clipper.emit(corners, size, cull, batch.mirrored, paint, sink);
        }
    }
}

fn assemble_lines(
    lines: &[LineVertex],
    size: [f32; 2],
    blend: bool,
    sink: &mut impl FnMut(Triangle),
) {
    let mut clipper = Clipper::default();
    for triangle in lines.chunks_exact(3) {
        let corners = [0, 1, 2].map(|i| ClipVertex {
            clip: triangle[i].clip,
            attr: [0.0; 6],
        });
        let color = triangle[0].color;
        let paint = |_: bool| Paint::Line { color, blend };
        clipper.emit(corners, size, Cull3D::None, false, paint, sink);
    }
}

/// Distances to the six frustum planes; inside is non-negative.
fn planes(c: [f32; 4]) -> [f32; 6] {
    [
        c[3] - c[0],
        c[3] + c[0],
        c[3] - c[1],
        c[3] + c[1],
        c[2],
        c[3] - c[2],
    ]
}

/// Scratch buffers of Sutherland–Hodgman clipping.
#[derive(Default)]
struct Clipper {
    polygon: Vec<ClipVertex>,
    next: Vec<ClipVertex>,
}

impl Clipper {
    /// Clip a triangle to the frustum and hand the screen triangles it leaves to `sink`.
    fn emit(
        &mut self,
        triangle: [ClipVertex; 3],
        size: [f32; 2],
        cull: Cull3D,
        mirrored: bool,
        paint: impl Fn(bool) -> Paint,
        sink: &mut impl FnMut(Triangle),
    ) {
        if !triangle
            .iter()
            .all(|v| v.clip.iter().all(|c| c.is_finite()))
        {
            return;
        }
        let distances = triangle.map(|v| planes(v.clip));
        if (0..6).any(|p| distances.iter().all(|d| d[p] < 0.0)) {
            return;
        }
        self.polygon.clear();
        self.polygon.extend_from_slice(&triangle);
        for plane in 0..6 {
            // Clipped vertices are convex combinations, so they stay inside this plane.
            if distances.iter().all(|d| d[plane] >= 0.0) {
                continue;
            }
            self.next.clear();
            for i in 0..self.polygon.len() {
                let a = self.polygon[i];
                let b = self.polygon[(i + 1) % self.polygon.len()];
                let (da, db) = (planes(a.clip)[plane], planes(b.clip)[plane]);
                if da >= 0.0 {
                    self.next.push(a);
                }
                if (da >= 0.0) != (db >= 0.0) {
                    let t = da / (da - db);
                    self.next.push(ClipVertex {
                        clip: std::array::from_fn(|k| a.clip[k] + (b.clip[k] - a.clip[k]) * t),
                        attr: std::array::from_fn(|k| a.attr[k] + (b.attr[k] - a.attr[k]) * t),
                    });
                }
            }
            std::mem::swap(&mut self.polygon, &mut self.next);
        }
        for i in 1..self.polygon.len().saturating_sub(1) {
            let fan = [self.polygon[0], self.polygon[i], self.polygon[i + 1]];
            if let Some(triangle) = setup(fan, size, cull, mirrored, &paint) {
                sink(triangle);
            }
        }
    }
}

/// Project, snap, cull and orient one clipped triangle.
fn setup(
    v: [ClipVertex; 3],
    size: [f32; 2],
    cull: Cull3D,
    mirrored: bool,
    paint: &impl Fn(bool) -> Paint,
) -> Option<Triangle> {
    if v.iter().any(|v| v.clip[3] <= 0.0) {
        return None;
    }
    let inv_w = v.map(|v| 1.0 / v.clip[3]);
    let snap = |p: f32| (p * 256.0).round() as i64;
    let mut x = [0; 3];
    let mut y = [0; 3];
    let mut z = [0.0; 3];
    for i in 0..3 {
        // Clipped positions are inside the frustum only up to rounding, which is large next
        // to the eye for huge triangles; fixed-point coordinates have to stay in range.
        let ndc = |k: usize| v[i].clip[k] * inv_w[i];
        x[i] = snap((ndc(0).clamp(-1.0, 1.0) * 0.5 + 0.5) * size[0]);
        y[i] = snap((0.5 - ndc(1).clamp(-1.0, 1.0) * 0.5) * size[1]);
        z[i] = ndc(2).clamp(0.0, 1.0);
    }
    let area = (x[1] - x[0]) * (y[2] - y[0]) - (x[2] - x[0]) * (y[1] - y[0]);
    if area == 0 {
        return None;
    }
    // Counter-clockwise in normalized device coordinates is negative on screen (y down).
    let front = (area < 0) != mirrored;
    match cull {
        Cull3D::Back if !front => return None,
        Cull3D::Front if front => return None,
        _ => {}
    }
    let mut triangle = Triangle {
        x,
        y,
        z,
        inv_w,
        attr: v.map(|v| v.attr),
        paint: paint(!front),
    };
    if area < 0 {
        triangle.x.swap(1, 2);
        triangle.y.swap(1, 2);
        triangle.z.swap(1, 2);
        triangle.inv_w.swap(1, 2);
        triangle.attr.swap(1, 2);
    }
    Some(triangle)
}

// ---------------------------------------------------------------------------
// Coverage
// ---------------------------------------------------------------------------

/// Edge functions of a triangle; edge `i` is opposite vertex `i`.
struct Edges {
    dx: [i64; 3],
    dy: [i64; 3],
    c: [i64; 3],
    /// Smallest value that is inside: `0` on top and left edges, `1` elsewhere.
    min: [i64; 3],
    area: f32,
}

impl Edges {
    fn new(t: &Triangle) -> Self {
        let (x, y) = (t.x, t.y);
        let mut edges = Edges {
            dx: [0; 3],
            dy: [0; 3],
            c: [0; 3],
            min: [0; 3],
            area: ((x[1] - x[0]) * (y[2] - y[0]) - (x[2] - x[0]) * (y[1] - y[0])) as f32,
        };
        for i in 0..3 {
            let (j, k) = ((i + 1) % 3, (i + 2) % 3);
            let (dx, dy) = (x[k] - x[j], y[k] - y[j]);
            let top_left = (dy == 0 && dx > 0) || dy < 0;
            edges.dx[i] = dx;
            edges.dy[i] = dy;
            edges.c[i] = dy * x[j] - dx * y[j];
            edges.min[i] = i64::from(!top_left);
        }
        edges
    }

    fn at(&self, x: i64, y: i64) -> [i64; 3] {
        std::array::from_fn(|i| self.dx[i] * y - self.dy[i] * x + self.c[i])
    }

    fn covers(&self, e: [i64; 3]) -> bool {
        e[0] >= self.min[0] && e[1] >= self.min[1] && e[2] >= self.min[2]
    }

    /// Screen-space interpolation of a per-vertex value.
    fn interpolate(&self, e: [i64; 3], values: [f32; 3]) -> f32 {
        (e[0] as f32 * values[0] + e[1] as f32 * values[1] + e[2] as f32 * values[2]) / self.area
    }
}

/// Pixel columns and rows the triangle can touch inside `[left, right) × [top, bottom)`.
fn pixel_bounds(t: &Triangle, left: i64, right: i64, top: i64, bottom: i64) -> [i64; 4] {
    let min_x = t.x[0].min(t.x[1]).min(t.x[2]);
    let max_x = t.x[0].max(t.x[1]).max(t.x[2]);
    let (first_row, last_row) = t.rows();
    [
        (min_x >> 8).max(left),
        (max_x >> 8).min(right - 1),
        first_row.max(top),
        last_row.min(bottom - 1),
    ]
}

// ---------------------------------------------------------------------------
// Colour pass
// ---------------------------------------------------------------------------

/// Sample buffers of one row band.
struct Target {
    top: i64,
    width: usize,
    rows: usize,
    color: Vec<[u8; 4]>,
    depth: Vec<f32>,
}

impl Target {
    fn draw(&mut self, frame: &Scene3DFrame, shadows: &ShadowMaps, t: &Triangle) {
        let edges = Edges::new(t);
        let [x0, x1, y0, y1] = pixel_bounds(
            t,
            0,
            self.width as i64,
            self.top,
            self.top + self.rows as i64,
        );
        let blend = match t.paint {
            Paint::Surface { blend, .. } | Paint::Line { blend, .. } => blend,
        };
        for py in y0..=y1 {
            for px in x0..=x1 {
                let base = ((py - self.top) as usize * self.width + px as usize) * 4;
                let mut pass = 0u32;
                let mut depth = [0.0; 4];
                let mut first = [0; 3];
                for (s, (sx, sy)) in SAMPLES.into_iter().enumerate() {
                    let e = edges.at((px << 8) + sx, (py << 8) + sy);
                    if !edges.covers(e) {
                        continue;
                    }
                    let z = edges.interpolate(e, t.z);
                    let stored = self.depth[base + s];
                    let visible = match t.paint {
                        Paint::Surface { .. } => z > stored,
                        Paint::Line { .. } => z >= stored,
                    };
                    if visible {
                        if pass == 0 {
                            first = e;
                        }
                        pass |= 1 << s;
                        depth[s] = z;
                    }
                }
                if pass == 0 {
                    continue;
                }
                let color = match t.paint {
                    Paint::Line { color, .. } => color,
                    Paint::Surface { material, back, .. } => {
                        let center = edges.at((px << 8) + CENTER.0, (py << 8) + CENTER.1);
                        let attr = attributes(t, &edges, center, first);
                        let sign = if back { -1.0 } else { 1.0 };
                        shade(
                            frame,
                            shadows,
                            &frame.materials[material as usize],
                            [attr[0], attr[1], attr[2]],
                            [attr[3] * sign, attr[4] * sign, attr[5] * sign],
                        )
                    }
                };
                for (s, &z) in depth.iter().enumerate() {
                    if pass & (1 << s) == 0 {
                        continue;
                    }
                    let slot = &mut self.color[base + s];
                    if blend {
                        let keep = 1.0 - color[3];
                        *slot = std::array::from_fn(|i| {
                            quantize(color[i] + f32::from(slot[i]) / 255.0 * keep)
                        });
                    } else {
                        *slot = color.map(quantize);
                        self.depth[base + s] = z;
                    }
                }
            }
        }
    }

    fn resolve(&self, pixels: &mut [u8]) {
        for (pixel, samples) in pixels.chunks_exact_mut(4).zip(self.color.chunks_exact(4)) {
            for i in 0..4 {
                let sum: u32 = samples.iter().map(|s| u32::from(s[i])).sum();
                pixel[i] = ((sum + 2) / 4) as u8;
            }
        }
    }
}

/// Perspective-correct attributes at the pixel centre. A centre far outside the triangle
/// can extrapolate past the eye plane; the covered sample stands in for it then.
fn attributes(t: &Triangle, edges: &Edges, center: [i64; 3], sample: [i64; 3]) -> [f32; 6] {
    let weights = |e: [i64; 3]| -> [f32; 3] {
        std::array::from_fn(|i| e[i] as f32 / edges.area * t.inv_w[i])
    };
    let mut q = weights(center);
    let mut sum = q[0] + q[1] + q[2];
    if sum <= 0.0 {
        q = weights(sample);
        sum = q[0] + q[1] + q[2];
    }
    std::array::from_fn(|k| (q[0] * t.attr[0][k] + q[1] * t.attr[1][k] + q[2] * t.attr[2][k]) / sum)
}

fn quantize(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

// ---------------------------------------------------------------------------
// Shadow pass
// ---------------------------------------------------------------------------

/// Depth maps of the shadow views, one sample per texel.
struct ShadowMaps {
    size: usize,
    layers: Vec<Vec<f32>>,
}

impl ShadowDepth for ShadowMaps {
    fn load(&self, layer: u32, x: u32, y: u32) -> f32 {
        self.layers[layer as usize][y as usize * self.size + x as usize]
    }
}

impl ShadowMaps {
    fn render(frame: &Scene3DFrame) -> Self {
        let size = frame.shadow_size as usize;
        let layers = frame
            .shadow_views
            .par_iter()
            .map(|view| {
                let pixels = [size as f32; 2];
                let mut depth = vec![0.0f32; size * size];
                // Each triangle is drawn as it is assembled: keeping them for up to
                // sixteen views at once would take memory many times the size of the maps.
                for batch in frame.opaque.iter().filter(|b| b.casts_shadow) {
                    let cull = Cull3D::None;
                    let mut draw = |t| draw_depth(&mut depth, size, &t);
                    assemble_batch(
                        frame,
                        batch,
                        &view.view_proj,
                        pixels,
                        cull,
                        false,
                        &mut draw,
                    );
                }
                depth
            })
            .collect();
        ShadowMaps { size, layers }
    }
}

/// One sample per texel centre, keeping the depth nearest the light.
fn draw_depth(depth: &mut [f32], size: usize, t: &Triangle) {
    let edges = Edges::new(t);
    let [x0, x1, y0, y1] = pixel_bounds(t, 0, size as i64, 0, size as i64);
    for py in y0..=y1 {
        for px in x0..=x1 {
            let e = edges.at((px << 8) + CENTER.0, (py << 8) + CENTER.1);
            if edges.covers(e) {
                let slot = &mut depth[py as usize * size + px as usize];
                *slot = slot.max(edges.interpolate(e, t.z));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh3d::{Mesh3D, Vec3};
    use crate::scene::Color;
    use crate::scene3d::frame::Viewport3D;
    use crate::scene3d::prepare::prepare;
    use crate::scene3d::{
        Geometry3D, InstancingBuffer, Material3D, Node3D, PbrMaterial, Scene3D, Scene3DCamera,
        Scene3DLight, Transform3D,
    };
    use std::sync::Arc;

    const SIZE: u32 = 64;

    /// One world unit per pixel, looking down `-Z`, origin in the centre.
    fn ortho_scene(nodes: Vec<Node3D>) -> Scene3D {
        let mut scene = Scene3D::new().with_camera(Scene3DCamera::orthographic(
            Vec3::new(0.0, 0.0, 500.0),
            Vec3::new(0.0, 0.0, 0.0),
            SIZE as f32 / 2.0,
        ));
        for node in nodes {
            scene.add_node(node);
        }
        scene
    }

    fn quad(x: [f32; 2], y: [f32; 2], z: f32, material: Material3D) -> Node3D {
        let vertices = vec![
            Vec3::new(x[0], y[0], z),
            Vec3::new(x[1], y[0], z),
            Vec3::new(x[1], y[1], z),
            Vec3::new(x[0], y[1], z),
        ];
        let mesh = Mesh3D::new(vertices, vec![vec![0, 1, 2, 3]]);
        Node3D::new(Geometry3D::Mesh(Arc::new(mesh)), material)
    }

    fn draw(scene: &Scene3D) -> Vec<u8> {
        render(&prepare(scene, &Viewport3D::full(SIZE, SIZE)))
    }

    fn pixel(image: &[u8], x: u32, y: u32) -> [u8; 4] {
        let at = ((y * SIZE + x) * 4) as usize;
        image[at..at + 4].try_into().expect("four channels")
    }

    fn assert_close(actual: [u8; 4], expected: [u8; 4], tolerance: u8) {
        for i in 0..4 {
            assert!(
                actual[i].abs_diff(expected[i]) <= tolerance,
                "{actual:?} != {expected:?}"
            );
        }
    }

    #[test]
    fn a_quad_on_pixel_boundaries_covers_exactly_its_pixels() {
        let red = Material3D::unlit(Color::rgb(255, 0, 0));
        let image = draw(&ortho_scene(vec![quad(
            [-16.0, 16.0],
            [-16.0, 16.0],
            0.0,
            red,
        )]));
        for y in 0..SIZE {
            for x in 0..SIZE {
                let inside = (16..48).contains(&x) && (16..48).contains(&y);
                let expected = if inside { [255, 0, 0, 255] } else { [0; 4] };
                assert_eq!(pixel(&image, x, y), expected, "{x},{y}");
            }
        }
    }

    #[test]
    fn a_half_covered_pixel_takes_half_the_samples() {
        let red = Material3D::unlit(Color::rgb(255, 0, 0));
        let image = draw(&ortho_scene(vec![quad(
            [-16.0, 0.5],
            [-16.0, 16.0],
            0.0,
            red,
        )]));
        assert_eq!(pixel(&image, 32, 32), [128, 0, 0, 128]);
        assert_eq!(pixel(&image, 31, 32), [255, 0, 0, 255]);
        assert_eq!(pixel(&image, 33, 32), [0; 4]);
    }

    #[test]
    fn the_nearer_surface_wins_in_any_order() {
        let near = quad(
            [-8.0, 8.0],
            [-8.0, 8.0],
            10.0,
            Material3D::unlit(Color::rgb(255, 0, 0)),
        );
        let far = quad(
            [-8.0, 8.0],
            [-8.0, 8.0],
            0.0,
            Material3D::unlit(Color::rgb(0, 0, 255)),
        );
        for nodes in [vec![near.clone(), far.clone()], vec![far, near]] {
            assert_eq!(pixel(&draw(&ortho_scene(nodes)), 32, 32), [255, 0, 0, 255]);
        }
    }

    #[test]
    fn a_facing_light_gives_the_analytic_colour() {
        let mut scene = ortho_scene(vec![Node3D::new(
            Geometry3D::Cube { size: 32.0 },
            Material3D::pbr(Color::rgb(255, 0, 0), 0.0, 1.0),
        )]);
        scene.add_light(Scene3DLight::directional(
            Vec3::new(0.0, 0.0, -1.0),
            Color::WHITE,
            1.0,
        ));
        // Linear red is 0.96 * 1 + 0.01 (diffuse and specular), green 0.01.
        assert_close(pixel(&draw(&scene), 32, 32), [252, 25, 25, 255], 1);
    }

    #[test]
    fn transparency_blends_over_what_is_behind() {
        let behind = quad(
            [-8.0, 8.0],
            [-8.0, 8.0],
            0.0,
            Material3D::unlit(Color::rgb(0, 0, 255)),
        );
        let glass = quad(
            [-8.0, 8.0],
            [-8.0, 8.0],
            10.0,
            Material3D::unlit(Color::rgba(255, 0, 0, 128)),
        );
        let image = draw(&ortho_scene(vec![glass, behind]));
        assert_eq!(pixel(&image, 32, 32), [128, 0, 127, 255]);
    }

    #[test]
    fn wireframes_draw_their_edges_only() {
        let node = Node3D::new(
            Geometry3D::Cube { size: 32.0 },
            Material3D::wireframe(Color::rgb(0, 255, 0), 2.0),
        );
        let image = draw(&ortho_scene(vec![node]));
        assert_eq!(pixel(&image, 16, 32), [0, 255, 0, 255]);
        assert_eq!(pixel(&image, 47, 32), [0, 255, 0, 255]);
        assert_eq!(pixel(&image, 24, 40), [0; 4]);
    }

    /// A floor seen from above, a small cube over it, and the light under test.
    fn shadow_scene(light: Scene3DLight) -> Scene3D {
        let mut camera = Scene3DCamera::orthographic(
            Vec3::new(0.0, 500.0, 0.0),
            Vec3::new(0.0, 0.0, 0.0),
            SIZE as f32 / 2.0,
        );
        camera.up = Vec3::new(0.0, 0.0, 1.0);
        let mut scene = Scene3D::new().with_camera(camera);
        let matte = |color| Material3D::Pbr(PbrMaterial::new(color, 0.0, 1.0));
        scene.add_node(Node3D::new(
            Geometry3D::Plane {
                width: 64.0,
                height: 64.0,
                subdivisions: 1,
            },
            matte(Color::WHITE),
        ));
        scene.add_node(
            Node3D::new(Geometry3D::Cube { size: 10.0 }, matte(Color::WHITE))
                .with_transform(Transform3D::from_translation(Vec3::new(0.0, 20.0, 0.0))),
        );
        scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.2));
        scene.add_light(light);
        scene
    }

    /// Pixels of `with` that differ from the unshadowed rendering, by column and row.
    fn shadowed_pixels(mut light: Scene3DLight) -> Vec<(u32, u32)> {
        light.casts_shadows = false;
        let lit = draw(&shadow_scene(light));
        light.casts_shadows = true;
        let shadowed = draw(&shadow_scene(light));
        let mut out = Vec::new();
        for y in 0..SIZE {
            for x in 0..SIZE {
                let (a, b) = (pixel(&lit, x, y), pixel(&shadowed, x, y));
                assert!(b[0] <= a[0], "a shadow cannot add light at {x},{y}");
                if a != b {
                    out.push((x, y));
                }
            }
        }
        out
    }

    #[test]
    fn a_directional_light_casts_a_shadow_beside_the_occluder() {
        // The light travels towards +X, which is screen left for this camera.
        let light = Scene3DLight::directional(Vec3::new(1.0, -1.0, 0.0), Color::WHITE, 1.0);
        let shadowed = shadowed_pixels(light);
        assert!(shadowed.contains(&(12, 32)), "{shadowed:?}");
        for &(x, y) in &shadowed {
            assert!(x <= 24 && (26..=38).contains(&y), "acne at {x},{y}");
        }
    }

    #[test]
    fn point_and_spot_lights_cast_a_shadow_around_the_occluder() {
        let point = Scene3DLight::point(Vec3::new(0.0, 60.0, 0.0), Color::WHITE, 2.0, 500.0);
        let spot = Scene3DLight::spot(
            Vec3::new(0.0, 60.0, 0.0),
            Vec3::new(0.0, -1.0, 0.0),
            Color::WHITE,
            2.0,
            500.0,
            50.0,
            60.0,
        );
        for light in [point, spot] {
            let shadowed = shadowed_pixels(light);
            assert!(shadowed.contains(&(25, 32)), "{light:?}: {shadowed:?}");
            assert!(shadowed.contains(&(38, 32)), "{light:?}: {shadowed:?}");
            for &(x, y) in &shadowed {
                assert!(
                    (22..=42).contains(&x) && (22..=42).contains(&y),
                    "{light:?}: acne at {x},{y}"
                );
            }
        }
    }

    #[test]
    fn output_does_not_depend_on_scheduling() {
        let node = Node3D::new(
            Geometry3D::Sphere {
                radius: 6.0,
                rings: 8,
                sectors: 12,
            },
            Material3D::pbr(Color::rgb(200, 120, 40), 0.5, 0.4),
        )
        .with_instancing(InstancingBuffer::grid_3d(4, 4, 2, 14.0));
        let mut scene = ortho_scene(vec![node]);
        scene.add_light(Scene3DLight::default());
        let config = Viewport3D::full(200, 300);
        let frame = prepare(&scene, &config);
        let first = render(&frame);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .expect("pool");
        assert!(first == pool.install(|| render(&frame)));
    }
}
