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
use super::shading::{shade, shade_rgba8, ShadowDepth};
use rayon::prelude::*;

/// Sample positions of 4× MSAA inside a pixel, in 1/256 pixel.
const SAMPLES: [(i64, i64); 4] = [(96, 32), (224, 96), (32, 160), (160, 224)];
const CENTER: (i64, i64) = (128, 128);
const BAND_ROWS: usize = 16;

use std::cell::RefCell;
use std::sync::{Arc, Mutex, OnceLock};
use tiny_skia::{IntSize, PixmapMut, PixmapPaint, PixmapRef, Transform};

/// Maximum per-thread scratch buffer size retained between frames (24 MiB total of samples).
const MAX_SCRATCH_SAMPLES: usize = 2 * 1024 * 1024;
/// Maximum memory retained by the shadow map cache (64 MiB).
const MAX_SHADOW_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// Skip caching shadow maps whose exact key exceeds 4 MiB.
const MAX_SHADOW_KEY_BYTES: usize = 4 * 1024 * 1024;
const NO_TRIANGLE: u32 = u32::MAX;
const SHADED_SAMPLE: u32 = u32::MAX - 1;

#[derive(Default)]
struct BandScratch {
    color: Vec<[u8; 4]>,
    depth: Vec<f32>,
    tri_id: Vec<u32>,
    row: Vec<u8>,
}

thread_local! {
    static BAND_SCRATCH: RefCell<BandScratch> = RefCell::new(BandScratch::default());
}

/// Draw the frame as premultiplied sRGB RGBA8 rows of `width × height` pixels.
pub(crate) fn render(frame: &Scene3DFrame) -> Vec<u8> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let mut out = vec![0u8; width * height * 4];
    if width == 0 || height == 0 {
        return out;
    }
    let shadows = ShadowMaps::render(frame);
    let triangles = assemble_frame(frame);
    let bins = bin_triangles(&triangles, height);

    out.par_chunks_mut(width * BAND_ROWS * 4)
        .zip(bins.par_iter())
        .enumerate()
        .for_each(|(band, (pixels, bin))| {
            if bin.is_empty() {
                let clear = u32::from_ne_bytes(frame.clear);
                for chunk in pixels.chunks_exact_mut(4) {
                    chunk.copy_from_slice(&clear.to_ne_bytes());
                }
                return;
            }
            let rows = pixels.len() / (width * 4);
            render_band(frame, &shadows, &triangles, bin, band, width, rows, |t| {
                t.resolve(pixels);
            });
        });
    out
}

/// Composite the frame (with opacity 1.0) directly onto `dst` at `(origin_x, origin_y)`
/// in parallel row bands, avoiding the full-frame off-screen buffer and single-threaded blend.
pub(crate) fn render_into(
    frame: &Scene3DFrame,
    dst: &mut [u8],
    dst_width: usize,
    origin_x: usize,
    origin_y: usize,
) {
    let (width, height) = (frame.width as usize, frame.height as usize);
    if width == 0 || height == 0 {
        return;
    }
    let dst_stride = dst_width * 4;
    let start = origin_y * dst_stride;
    let end = start + height * dst_stride;
    let dst_region = &mut dst[start..end];
    let x_start = origin_x * 4;
    let x_end = x_start + width * 4;

    let shadows = ShadowMaps::render(frame);
    let triangles = assemble_frame(frame);
    let bins = bin_triangles(&triangles, height);

    dst_region
        .par_chunks_mut(dst_stride * BAND_ROWS)
        .zip(bins.par_iter())
        .enumerate()
        .for_each(|(band, (band_dst, bin))| {
            if bin.is_empty() {
                match frame.clear[3] {
                    0 => {}
                    255 => {
                        for row_dst in band_dst.chunks_exact_mut(dst_stride) {
                            for chunk in row_dst[x_start..x_end].chunks_exact_mut(4) {
                                chunk.copy_from_slice(&frame.clear);
                            }
                        }
                    }
                    _ => {
                        BAND_SCRATCH.with(|cell| {
                            let scratch = &mut *cell.borrow_mut();
                            let row_bytes = width * 4;
                            scratch.row.clear();
                            scratch.row.resize(row_bytes, 0);
                            for chunk in scratch.row.chunks_exact_mut(4) {
                                chunk.copy_from_slice(&frame.clear);
                            }
                            let src = PixmapRef::from_bytes(&scratch.row, width as u32, 1)
                                .expect("valid row");
                            let paint = PixmapPaint::default();
                            for row_dst in band_dst.chunks_exact_mut(dst_stride) {
                                let mut dst_row = PixmapMut::from_bytes(
                                    &mut row_dst[x_start..x_end],
                                    width as u32,
                                    1,
                                )
                                .expect("valid dst row");
                                dst_row.draw_pixmap(0, 0, src, &paint, Transform::identity(), None);
                            }
                        });
                    }
                }
                return;
            }
            let rows = band_dst.len() / dst_stride;
            render_band_into(
                frame, &shadows, &triangles, bin, band, width, rows, band_dst, dst_stride, x_start,
                x_end,
            );
        });
}

fn bin_triangles(triangles: &[Triangle], height: usize) -> Vec<Vec<u32>> {
    let mut bins = vec![Vec::new(); height.div_ceil(BAND_ROWS)];
    let last_row = height as i64 - 1;
    for (index, triangle) in triangles.iter().enumerate() {
        let (top, bottom) = triangle.rows();
        let first = top.clamp(0, last_row) as usize / BAND_ROWS;
        let last = bottom.clamp(0, last_row) as usize / BAND_ROWS;
        for bin in &mut bins[first..=last] {
            bin.push(index as u32);
        }
    }
    bins
}

#[allow(clippy::too_many_arguments)]
fn render_band(
    frame: &Scene3DFrame,
    shadows: &ShadowMaps,
    triangles: &[Triangle],
    bin: &[u32],
    band: usize,
    width: usize,
    rows: usize,
    finish: impl FnOnce(&Target<'_>),
) {
    let sample_count = width * rows * 4;
    BAND_SCRATCH.with(|cell| {
        let scratch = &mut *cell.borrow_mut();
        scratch.color.clear();
        scratch.color.resize(sample_count, frame.clear);
        scratch.depth.clear();
        scratch.depth.resize(sample_count, 0.0);
        scratch.tri_id.clear();
        scratch.tri_id.resize(sample_count, NO_TRIANGLE);
        let mut target = Target {
            top: (band * BAND_ROWS) as i64,
            width,
            rows,
            color: &mut scratch.color[..sample_count],
            depth: &mut scratch.depth[..sample_count],
            tri_id: &mut scratch.tri_id[..sample_count],
        };
        let mut flushed = false;
        let mut min_x = width;
        let mut max_x = 0usize;
        let mut min_y = rows;
        let mut max_y = 0usize;
        for &index in bin {
            let t = &triangles[index as usize];
            let is_blend = match t.paint {
                Paint::Surface { blend, .. } | Paint::Line { blend, .. } => blend,
            };
            if is_blend && !flushed {
                target.shade_deferred_range(frame, shadows, triangles, min_x, max_x, min_y, max_y);
                flushed = true;
            }
            if !flushed {
                if let Some((bx0, bx1, by0, by1)) = target.draw_opaque(frame, shadows, index, t) {
                    min_x = min_x.min(bx0);
                    max_x = max_x.max(bx1);
                    min_y = min_y.min(by0);
                    max_y = max_y.max(by1);
                }
            } else {
                target.draw_blend(frame, shadows, t);
            }
        }
        if !flushed {
            target.shade_deferred_range(frame, shadows, triangles, min_x, max_x, min_y, max_y);
        }
        finish(&target);
        if scratch.color.capacity() > MAX_SCRATCH_SAMPLES {
            scratch.color = Vec::new();
            scratch.depth = Vec::new();
            scratch.tri_id = Vec::new();
            scratch.row = Vec::new();
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn render_band_into(
    frame: &Scene3DFrame,
    shadows: &ShadowMaps,
    triangles: &[Triangle],
    bin: &[u32],
    band: usize,
    width: usize,
    rows: usize,
    band_dst: &mut [u8],
    dst_stride: usize,
    x_start: usize,
    x_end: usize,
) {
    let sample_count = width * rows * 4;
    let has_blend = bin
        .iter()
        .any(|&index| match triangles[index as usize].paint {
            Paint::Surface { blend, .. } | Paint::Line { blend, .. } => blend,
        });
    BAND_SCRATCH.with(|cell| {
        let scratch = &mut *cell.borrow_mut();
        scratch.depth.clear();
        scratch.depth.resize(sample_count, 0.0);
        scratch.tri_id.clear();
        scratch.tri_id.resize(sample_count, NO_TRIANGLE);
        // On opaque-only bands with transparent clear, untouched pixels never need color
        // buffer writes or clears at all.
        let skip_color_clear = !has_blend && frame.clear[3] == 0;
        if skip_color_clear {
            if scratch.color.len() < sample_count {
                scratch.color.resize(sample_count, [0; 4]);
            }
        } else {
            scratch.color.clear();
            scratch.color.resize(sample_count, frame.clear);
        }
        let mut target = Target {
            top: (band * BAND_ROWS) as i64,
            width,
            rows,
            color: &mut scratch.color[..sample_count],
            depth: &mut scratch.depth[..sample_count],
            tri_id: &mut scratch.tri_id[..sample_count],
        };
        let mut flushed = false;
        let mut min_x = width;
        let mut max_x = 0usize;
        let mut min_y = rows;
        let mut max_y = 0usize;
        for &index in bin {
            let t = &triangles[index as usize];
            let is_blend = match t.paint {
                Paint::Surface { blend, .. } | Paint::Line { blend, .. } => blend,
            };
            if is_blend && !flushed {
                target.shade_deferred_range(frame, shadows, triangles, min_x, max_x, min_y, max_y);
                flushed = true;
            }
            if !flushed {
                if let Some((bx0, bx1, by0, by1)) = target.draw_opaque(frame, shadows, index, t) {
                    min_x = min_x.min(bx0);
                    max_x = max_x.max(bx1);
                    min_y = min_y.min(by0);
                    max_y = max_y.max(by1);
                }
            } else {
                target.draw_blend(frame, shadows, t);
            }
        }
        if !flushed {
            if skip_color_clear {
                // Fast opaque-only resolve directly into destination without touching `color`
                // for deferred surface samples or empty pixels.
                if min_x <= max_x && min_y <= max_y {
                    let row_bytes = width * 4;
                    scratch.row.resize(row_bytes, 0);
                    let paint = PixmapPaint::default();
                    let src_size = IntSize::from_wh(width as u32, 1);
                    let top = target.top;
                    for (row_idx, row_dst) in band_dst
                        .chunks_exact_mut(dst_stride)
                        .enumerate()
                        .skip(min_y)
                        .take(max_y - min_y + 1)
                    {
                        let py = top + row_idx as i64;
                        let dst_slice = &mut row_dst[x_start..x_end];
                        let row_px = row_idx * width;
                        let mut has_partial = false;
                        let mut shade_cursor = ShadeCursor::empty();
                        for col in min_x..=max_x {
                            let base = (row_px + col) * 4;
                            let t0 = target.tri_id[base];
                            let t1 = target.tri_id[base + 1];
                            let t2 = target.tri_id[base + 2];
                            let t3 = target.tri_id[base + 3];
                            if (t0 & t1 & t2 & t3) == NO_TRIANGLE {
                                continue;
                            }
                            let px = col as i64;
                            let resolved = if t0 < SHADED_SAMPLE && t0 == t1 && t0 == t2 && t0 == t3
                            {
                                shade_cursor.shade(frame, shadows, triangles, t0, px, py)
                            } else {
                                let ids = [t0, t1, t2, t3];
                                let mut samples = [[0u8; 4]; 4];
                                for s in 0..4 {
                                    let id = ids[s];
                                    if id == NO_TRIANGLE {
                                        continue;
                                    } else if id == SHADED_SAMPLE {
                                        samples[s] = target.color[base + s];
                                    } else if let Some(prev) =
                                        ids[..s].iter().position(|&pid| pid == id)
                                    {
                                        samples[s] = samples[prev];
                                    } else {
                                        samples[s] = shade_cursor
                                            .shade(frame, shadows, triangles, id, px, py);
                                    }
                                }
                                [
                                    ((u32::from(samples[0][0])
                                        + u32::from(samples[1][0])
                                        + u32::from(samples[2][0])
                                        + u32::from(samples[3][0])
                                        + 2)
                                        / 4) as u8,
                                    ((u32::from(samples[0][1])
                                        + u32::from(samples[1][1])
                                        + u32::from(samples[2][1])
                                        + u32::from(samples[3][1])
                                        + 2)
                                        / 4) as u8,
                                    ((u32::from(samples[0][2])
                                        + u32::from(samples[1][2])
                                        + u32::from(samples[2][2])
                                        + u32::from(samples[3][2])
                                        + 2)
                                        / 4) as u8,
                                    ((u32::from(samples[0][3])
                                        + u32::from(samples[1][3])
                                        + u32::from(samples[2][3])
                                        + u32::from(samples[3][3])
                                        + 2)
                                        / 4) as u8,
                                ]
                            };
                            match resolved[3] {
                                0 => {}
                                255 => dst_slice[col * 4..col * 4 + 4].copy_from_slice(&resolved),
                                _ => {
                                    if !has_partial {
                                        scratch.row[..row_bytes].fill(0);
                                        has_partial = true;
                                    }
                                    scratch.row[col * 4..col * 4 + 4].copy_from_slice(&resolved);
                                }
                            }
                        }
                        if has_partial && src_size.is_some() {
                            let src =
                                PixmapRef::from_bytes(&scratch.row[..row_bytes], width as u32, 1)
                                    .expect("valid row");
                            let mut dst_row = PixmapMut::from_bytes(dst_slice, width as u32, 1)
                                .expect("valid dst row");
                            dst_row.draw_pixmap(0, 0, src, &paint, Transform::identity(), None);
                        }
                    }
                }
                if scratch.color.capacity() > MAX_SCRATCH_SAMPLES {
                    scratch.color = Vec::new();
                    scratch.depth = Vec::new();
                    scratch.tri_id = Vec::new();
                    scratch.row = Vec::new();
                }
                return;
            }
            target.shade_deferred_range(frame, shadows, triangles, min_x, max_x, min_y, max_y);
        }
        let row_bytes = width * 4;
        scratch.row.resize(row_bytes, 0);
        let paint = PixmapPaint::default();
        let src_size = IntSize::from_wh(width as u32, 1);
        for (row_idx, row_dst) in band_dst.chunks_exact_mut(dst_stride).enumerate() {
            let dst_slice = &mut row_dst[x_start..x_end];
            let sample_row = &target.color[row_idx * width * 4..(row_idx + 1) * width * 4];
            let mut has_partial = false;
            for (dst_px, samples) in dst_slice
                .chunks_exact_mut(4)
                .zip(sample_row.chunks_exact(4))
            {
                let (s0, s1, s2, s3) = (samples[0], samples[1], samples[2], samples[3]);
                let resolved = if s0 == s1 && s0 == s2 && s0 == s3 {
                    s0
                } else {
                    [
                        ((u32::from(s0[0])
                            + u32::from(s1[0])
                            + u32::from(s2[0])
                            + u32::from(s3[0])
                            + 2)
                            / 4) as u8,
                        ((u32::from(s0[1])
                            + u32::from(s1[1])
                            + u32::from(s2[1])
                            + u32::from(s3[1])
                            + 2)
                            / 4) as u8,
                        ((u32::from(s0[2])
                            + u32::from(s1[2])
                            + u32::from(s2[2])
                            + u32::from(s3[2])
                            + 2)
                            / 4) as u8,
                        ((u32::from(s0[3])
                            + u32::from(s1[3])
                            + u32::from(s2[3])
                            + u32::from(s3[3])
                            + 2)
                            / 4) as u8,
                    ]
                };
                match resolved[3] {
                    0 => {}
                    255 => dst_px.copy_from_slice(&resolved),
                    _ => has_partial = true,
                }
            }
            if has_partial && src_size.is_some() {
                for (out_px, samples) in scratch.row[..row_bytes]
                    .chunks_exact_mut(4)
                    .zip(sample_row.chunks_exact(4))
                {
                    let (s0, s1, s2, s3) = (samples[0], samples[1], samples[2], samples[3]);
                    let resolved = if s0 == s1 && s0 == s2 && s0 == s3 {
                        s0
                    } else {
                        [
                            ((u32::from(s0[0])
                                + u32::from(s1[0])
                                + u32::from(s2[0])
                                + u32::from(s3[0])
                                + 2)
                                / 4) as u8,
                            ((u32::from(s0[1])
                                + u32::from(s1[1])
                                + u32::from(s2[1])
                                + u32::from(s3[1])
                                + 2)
                                / 4) as u8,
                            ((u32::from(s0[2])
                                + u32::from(s1[2])
                                + u32::from(s2[2])
                                + u32::from(s3[2])
                                + 2)
                                / 4) as u8,
                            ((u32::from(s0[3])
                                + u32::from(s1[3])
                                + u32::from(s2[3])
                                + u32::from(s3[3])
                                + 2)
                                / 4) as u8,
                        ]
                    };
                    if resolved[3] > 0 && resolved[3] < 255 {
                        out_px.copy_from_slice(&resolved);
                    } else {
                        out_px.copy_from_slice(&[0; 4]);
                    }
                }
                let src = PixmapRef::from_bytes(&scratch.row[..row_bytes], width as u32, 1)
                    .expect("valid row");
                let mut dst_row =
                    PixmapMut::from_bytes(dst_slice, width as u32, 1).expect("valid dst row");
                dst_row.draw_pixmap(0, 0, src, &paint, Transform::identity(), None);
            }
        }
        if scratch.color.capacity() > MAX_SCRATCH_SAMPLES {
            scratch.color = Vec::new();
            scratch.depth = Vec::new();
            scratch.tri_id = Vec::new();
            scratch.row = Vec::new();
        }
    });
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
        // Fast path: triangle is completely inside all six frustum planes.
        if distances.iter().all(|d| d.iter().all(|&v| v >= 0.0)) {
            if let Some(triangle) = setup(triangle, size, cull, mirrored, &paint) {
                sink(triangle);
            }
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
    /// Step for moving +1 pixel in X (`-dy * 256`) and +1 pixel in Y (`dx * 256`).
    step_x: [i64; 3],
    step_y: [i64; 3],
    /// Offset from sample 0 `(96, 32)` to each MSAA sample.
    sample_off: [[i64; 3]; 4],
    /// Offset from sample 0 `(96, 32)` to the pixel centre `(128, 128)`.
    center_off: [i64; 3],
    /// Loosest offset across the four MSAA samples for exact row-span clipping.
    span_off: [i64; 3],
    area: f32,
}

impl Edges {
    fn new(t: &Triangle) -> Self {
        let (x, y) = (t.x, t.y);
        let mut dx = [0; 3];
        let mut dy = [0; 3];
        let mut c = [0; 3];
        let mut min = [0; 3];
        let mut step_x = [0; 3];
        let mut step_y = [0; 3];
        let mut sample_off = [[0; 3]; 4];
        let mut center_off = [0; 3];
        let mut span_off = [0; 3];
        for i in 0..3 {
            let (j, k) = ((i + 1) % 3, (i + 2) % 3);
            let (edx, edy) = (x[k] - x[j], y[k] - y[j]);
            let top_left = (edy == 0 && edx > 0) || edy < 0;
            dx[i] = edx;
            dy[i] = edy;
            c[i] = edy * x[j] - edx * y[j];
            min[i] = i64::from(!top_left);
            step_x[i] = -edy << 8;
            step_y[i] = edx << 8;
            for (s, &(sx, sy)) in SAMPLES.iter().enumerate() {
                sample_off[s][i] = edx * (sy - SAMPLES[0].1) - edy * (sx - SAMPLES[0].0);
            }
            center_off[i] = edx * (CENTER.1 - SAMPLES[0].1) - edy * (CENTER.0 - SAMPLES[0].0);
            let max_sx = if edy >= 0 { 32 } else { 224 };
            let max_sy = if edx >= 0 { 224 } else { 32 };
            span_off[i] = edx * (max_sy - SAMPLES[0].1) - edy * (max_sx - SAMPLES[0].0);
        }
        Edges {
            dx,
            dy,
            c,
            min,
            step_x,
            step_y,
            sample_off,
            center_off,
            span_off,
            area: ((x[1] - x[0]) * (y[2] - y[0]) - (x[2] - x[0]) * (y[1] - y[0])) as f32,
        }
    }

    #[inline(always)]
    fn at(&self, x: i64, y: i64) -> [i64; 3] {
        [
            self.dx[0] * y - self.dy[0] * x + self.c[0],
            self.dx[1] * y - self.dy[1] * x + self.c[1],
            self.dx[2] * y - self.dy[2] * x + self.c[2],
        ]
    }

    #[inline(always)]
    fn covers(&self, e: [i64; 3]) -> bool {
        e[0] >= self.min[0] && e[1] >= self.min[1] && e[2] >= self.min[2]
    }

    /// Screen-space interpolation of a per-vertex value.
    #[inline(always)]
    fn interpolate(&self, e: [i64; 3], values: [f32; 3]) -> f32 {
        (e[0] as f32 * values[0] + e[1] as f32 * values[1] + e[2] as f32 * values[2]) / self.area
    }

    /// Narrow `[0, max_k]` on a scanline where `e_s0` is evaluated at `(x0, py)` sample 0,
    /// keeping every column where at least one MSAA sample can be covered.
    #[inline(always)]
    fn row_span(&self, e_s0: [i64; 3], max_k: i64) -> Option<(i64, i64)> {
        let mut lo = 0i64;
        let mut hi = max_k;
        for i in 0..3 {
            let e = e_s0[i] + self.span_off[i];
            let step = self.step_x[i];
            let m = self.min[i];
            if step == 0 {
                if e < m {
                    return None;
                }
            } else if step > 0 {
                if e < m {
                    let k = (m - e - 1) / step + 1;
                    if k > lo {
                        lo = k;
                    }
                }
            } else {
                if e < m {
                    return None;
                }
                let k = (e - m) / (-step);
                if k < hi {
                    hi = k;
                }
            }
            if lo > hi {
                return None;
            }
        }
        Some((lo, hi))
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
struct Target<'a> {
    top: i64,
    width: usize,
    rows: usize,
    color: &'a mut [[u8; 4]],
    depth: &'a mut [f32],
    tri_id: &'a mut [u32],
}

impl Target<'_> {
    /// Rasterize an opaque surface or line into the depth/visibility buffer.
    ///
    /// Surfaces whose pixel centre has positive perspective weight defer shading
    /// until all opaque primitives have resolved visibility, avoiding wasted shading
    /// on occluded geometry.
    fn draw_opaque(
        &mut self,
        frame: &Scene3DFrame,
        shadows: &ShadowMaps,
        tri_index: u32,
        t: &Triangle,
    ) -> Option<(usize, usize, usize, usize)> {
        let edges = Edges::new(t);
        let [x0, x1, y0, y1] = pixel_bounds(
            t,
            0,
            self.width as i64,
            self.top,
            self.top + self.rows as i64,
        );
        if x0 > x1 || y0 > y1 {
            return None;
        }
        let max_k = x1 - x0;
        let mut e_row = edges.at((x0 << 8) + SAMPLES[0].0, (y0 << 8) + SAMPLES[0].1);
        let mut out_x0 = self.width;
        let mut out_x1 = 0usize;
        let mut out_y0 = self.rows;
        let mut out_y1 = 0usize;
        match t.paint {
            Paint::Line { color, .. } => {
                let q = color.map(quantize);
                for py in y0..=y1 {
                    if let Some((k0, k1)) = edges.row_span(e_row, max_k) {
                        let ry = (py - self.top) as usize;
                        let row_base = ry * self.width;
                        let mut e_s0 = [
                            e_row[0] + k0 * edges.step_x[0],
                            e_row[1] + k0 * edges.step_x[1],
                            e_row[2] + k0 * edges.step_x[2],
                        ];
                        let mut px = (x0 + k0) as usize;
                        let px_end = (x0 + k1) as usize;
                        let mut row_hit = false;
                        while px <= px_end {
                            let base = (row_base + px) * 4;
                            for s in 0..4 {
                                let e = [
                                    e_s0[0] + edges.sample_off[s][0],
                                    e_s0[1] + edges.sample_off[s][1],
                                    e_s0[2] + edges.sample_off[s][2],
                                ];
                                if edges.covers(e) {
                                    let z = edges.interpolate(e, t.z);
                                    if z >= self.depth[base + s] {
                                        self.depth[base + s] = z;
                                        self.color[base + s] = q;
                                        self.tri_id[base + s] = SHADED_SAMPLE;
                                        out_x0 = out_x0.min(px);
                                        out_x1 = out_x1.max(px);
                                        row_hit = true;
                                    }
                                }
                            }
                            e_s0[0] += edges.step_x[0];
                            e_s0[1] += edges.step_x[1];
                            e_s0[2] += edges.step_x[2];
                            px += 1;
                        }
                        if row_hit {
                            out_y0 = out_y0.min(ry);
                            out_y1 = out_y1.max(ry);
                        }
                    }
                    e_row[0] += edges.step_y[0];
                    e_row[1] += edges.step_y[1];
                    e_row[2] += edges.step_y[2];
                }
            }
            Paint::Surface { material, back, .. } => {
                for py in y0..=y1 {
                    if let Some((k0, k1)) = edges.row_span(e_row, max_k) {
                        let ry = (py - self.top) as usize;
                        let row_base = ry * self.width;
                        let mut e_s0 = [
                            e_row[0] + k0 * edges.step_x[0],
                            e_row[1] + k0 * edges.step_x[1],
                            e_row[2] + k0 * edges.step_x[2],
                        ];
                        let mut px = (x0 + k0) as usize;
                        let px_end = (x0 + k1) as usize;
                        let mut row_hit = false;
                        while px <= px_end {
                            let base = (row_base + px) * 4;
                            let mut pass = 0u32;
                            let mut first = [0; 3];
                            for s in 0..4 {
                                let e = [
                                    e_s0[0] + edges.sample_off[s][0],
                                    e_s0[1] + edges.sample_off[s][1],
                                    e_s0[2] + edges.sample_off[s][2],
                                ];
                                if !edges.covers(e) {
                                    continue;
                                }
                                let z = edges.interpolate(e, t.z);
                                if z > self.depth[base + s] {
                                    if pass == 0 {
                                        first = e;
                                    }
                                    pass |= 1 << s;
                                    self.depth[base + s] = z;
                                }
                            }
                            if pass != 0 {
                                out_x0 = out_x0.min(px);
                                out_x1 = out_x1.max(px);
                                row_hit = true;
                                let center = [
                                    e_s0[0] + edges.center_off[0],
                                    e_s0[1] + edges.center_off[1],
                                    e_s0[2] + edges.center_off[2],
                                ];
                                // `edges.area` is strictly positive after `setup` orientation, so
                                // multiplying through preserves the sign test without three divides.
                                let w_sum = center[0] as f32 * t.inv_w[0]
                                    + center[1] as f32 * t.inv_w[1]
                                    + center[2] as f32 * t.inv_w[2];
                                if w_sum > 0.0 {
                                    if pass == 0b1111 {
                                        self.tri_id[base..base + 4].fill(tri_index);
                                    } else {
                                        for s in 0..4 {
                                            if pass & (1 << s) != 0 {
                                                self.tri_id[base + s] = tri_index;
                                            }
                                        }
                                    }
                                } else {
                                    let attr = attributes(t, &edges, center, first);
                                    let sign = if back { -1.0 } else { 1.0 };
                                    let q = shade_rgba8(
                                        frame,
                                        shadows,
                                        &frame.materials[material as usize],
                                        [attr[0], attr[1], attr[2]],
                                        [attr[3] * sign, attr[4] * sign, attr[5] * sign],
                                    );
                                    for s in 0..4 {
                                        if pass & (1 << s) != 0 {
                                            self.color[base + s] = q;
                                            self.tri_id[base + s] = SHADED_SAMPLE;
                                        }
                                    }
                                }
                            }
                            e_s0[0] += edges.step_x[0];
                            e_s0[1] += edges.step_x[1];
                            e_s0[2] += edges.step_x[2];
                            px += 1;
                        }
                        if row_hit {
                            out_y0 = out_y0.min(ry);
                            out_y1 = out_y1.max(ry);
                        }
                    }
                    e_row[0] += edges.step_y[0];
                    e_row[1] += edges.step_y[1];
                    e_row[2] += edges.step_y[2];
                }
            }
        }
        (out_x0 <= out_x1 && out_y0 <= out_y1).then_some((out_x0, out_x1, out_y0, out_y1))
    }

    /// Shade all surviving opaque surface samples in the touched sub-rectangle of the band.
    #[allow(clippy::too_many_arguments)]
    fn shade_deferred_range(
        &mut self,
        frame: &Scene3DFrame,
        shadows: &ShadowMaps,
        triangles: &[Triangle],
        min_x: usize,
        max_x: usize,
        min_y: usize,
        max_y: usize,
    ) {
        if min_x > max_x || min_y > max_y {
            return;
        }
        let width = self.width;
        let top = self.top;
        for row in min_y..=max_y {
            let py = top + row as i64;
            let row_px = row * width;
            let mut shade_cursor = ShadeCursor::empty();
            for col in min_x..=max_x {
                let base = (row_px + col) * 4;
                let t0 = self.tri_id[base];
                let t1 = self.tri_id[base + 1];
                let t2 = self.tri_id[base + 2];
                let t3 = self.tri_id[base + 3];
                if (t0 & t1 & t2 & t3) == NO_TRIANGLE {
                    continue;
                }
                let px = col as i64;
                if t0 < SHADED_SAMPLE && t0 == t1 && t0 == t2 && t0 == t3 {
                    let q = shade_cursor.shade(frame, shadows, triangles, t0, px, py);
                    self.color[base..base + 4].fill(q);
                    continue;
                }
                let ids = [t0, t1, t2, t3];
                for s in 0..4 {
                    let id = ids[s];
                    if id >= SHADED_SAMPLE {
                        continue;
                    }
                    if ids[..s].contains(&id) {
                        continue;
                    }
                    let q = shade_cursor.shade(frame, shadows, triangles, id, px, py);
                    for k in s..4 {
                        if ids[k] == id {
                            self.color[base + k] = q;
                        }
                    }
                }
            }
        }
    }

    /// Rasterize a transparent surface or line over the already-shaded opaque buffers.
    fn draw_blend(&mut self, frame: &Scene3DFrame, shadows: &ShadowMaps, t: &Triangle) {
        let edges = Edges::new(t);
        let [x0, x1, y0, y1] = pixel_bounds(
            t,
            0,
            self.width as i64,
            self.top,
            self.top + self.rows as i64,
        );
        if x0 > x1 || y0 > y1 {
            return;
        }
        let is_line = matches!(t.paint, Paint::Line { .. });
        let max_k = x1 - x0;
        let mut e_row = edges.at((x0 << 8) + SAMPLES[0].0, (y0 << 8) + SAMPLES[0].1);
        for py in y0..=y1 {
            if let Some((k0, k1)) = edges.row_span(e_row, max_k) {
                let row_base = (py - self.top) as usize * self.width;
                let mut e_s0 = [
                    e_row[0] + k0 * edges.step_x[0],
                    e_row[1] + k0 * edges.step_x[1],
                    e_row[2] + k0 * edges.step_x[2],
                ];
                let mut px = (x0 + k0) as usize;
                let px_end = (x0 + k1) as usize;
                while px <= px_end {
                    let base = (row_base + px) * 4;
                    let mut pass = 0u32;
                    let mut first = [0; 3];
                    for s in 0..4 {
                        let e = [
                            e_s0[0] + edges.sample_off[s][0],
                            e_s0[1] + edges.sample_off[s][1],
                            e_s0[2] + edges.sample_off[s][2],
                        ];
                        if !edges.covers(e) {
                            continue;
                        }
                        let z = edges.interpolate(e, t.z);
                        let stored = self.depth[base + s];
                        let visible = if is_line { z >= stored } else { z > stored };
                        if visible {
                            if pass == 0 {
                                first = e;
                            }
                            pass |= 1 << s;
                        }
                    }
                    if pass != 0 {
                        let color = match t.paint {
                            Paint::Line { color, .. } => color,
                            Paint::Surface { material, back, .. } => {
                                let center = [
                                    e_s0[0] + edges.center_off[0],
                                    e_s0[1] + edges.center_off[1],
                                    e_s0[2] + edges.center_off[2],
                                ];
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
                        let keep = 1.0 - color[3];
                        for s in 0..4 {
                            if pass & (1 << s) != 0 {
                                let slot = &mut self.color[base + s];
                                *slot = [
                                    quantize(color[0] + f32::from(slot[0]) / 255.0 * keep),
                                    quantize(color[1] + f32::from(slot[1]) / 255.0 * keep),
                                    quantize(color[2] + f32::from(slot[2]) / 255.0 * keep),
                                    quantize(color[3] + f32::from(slot[3]) / 255.0 * keep),
                                ];
                            }
                        }
                    }
                    e_s0[0] += edges.step_x[0];
                    e_s0[1] += edges.step_x[1];
                    e_s0[2] += edges.step_x[2];
                    px += 1;
                }
            }
            e_row[0] += edges.step_y[0];
            e_row[1] += edges.step_y[1];
            e_row[2] += edges.step_y[2];
        }
    }

    fn resolve(&self, pixels: &mut [u8]) {
        for (pixel, samples) in pixels.chunks_exact_mut(4).zip(self.color.chunks_exact(4)) {
            let (s0, s1, s2, s3) = (samples[0], samples[1], samples[2], samples[3]);
            if s0 == s1 && s0 == s2 && s0 == s3 {
                pixel.copy_from_slice(&s0);
            } else {
                for i in 0..4 {
                    let sum =
                        u32::from(s0[i]) + u32::from(s1[i]) + u32::from(s2[i]) + u32::from(s3[i]);
                    pixel[i] = ((sum + 2) / 4) as u8;
                }
            }
        }
    }
}

/// Reuses edge setup and steps pixel-centre edge values across consecutive pixels of the
/// same triangle on a scanline.
struct ShadeCursor {
    tri_id: u32,
    px: i64,
    py: i64,
    area: f32,
    dx: [i64; 3],
    dy: [i64; 3],
    c: [i64; 3],
    e: [i64; 3],
}

impl ShadeCursor {
    #[inline(always)]
    fn empty() -> Self {
        Self {
            tri_id: NO_TRIANGLE,
            px: 0,
            py: 0,
            area: 1.0,
            dx: [0; 3],
            dy: [0; 3],
            c: [0; 3],
            e: [0; 3],
        }
    }

    #[inline(always)]
    fn shade(
        &mut self,
        frame: &Scene3DFrame,
        shadows: &ShadowMaps,
        triangles: &[Triangle],
        tri_id: u32,
        px: i64,
        py: i64,
    ) -> [u8; 4] {
        let t = &triangles[tri_id as usize];
        let Paint::Surface { material, back, .. } = t.paint else {
            unreachable!("only opaque surfaces are deferred");
        };
        if self.tri_id != tri_id || self.py != py {
            let (x, y) = (t.x, t.y);
            self.area = ((x[1] - x[0]) * (y[2] - y[0]) - (x[2] - x[0]) * (y[1] - y[0])) as f32;
            let cx = (px << 8) + CENTER.0;
            let cy = (py << 8) + CENTER.1;
            for i in 0..3 {
                let (j, k) = ((i + 1) % 3, (i + 2) % 3);
                let (edx, edy) = (x[k] - x[j], y[k] - y[j]);
                let ec = edy * x[j] - edx * y[j];
                self.dx[i] = edx;
                self.dy[i] = edy;
                self.c[i] = ec;
                self.e[i] = edx * cy - edy * cx + ec;
            }
            self.tri_id = tri_id;
            self.px = px;
            self.py = py;
        } else if self.px != px {
            let step = (px - self.px) << 8;
            self.e[0] -= self.dy[0] * step;
            self.e[1] -= self.dy[1] * step;
            self.e[2] -= self.dy[2] * step;
            self.px = px;
        }
        let q = [
            self.e[0] as f32 / self.area * t.inv_w[0],
            self.e[1] as f32 / self.area * t.inv_w[1],
            self.e[2] as f32 / self.area * t.inv_w[2],
        ];
        let sum = q[0] + q[1] + q[2];
        let attr: [f32; 6] = std::array::from_fn(|k| {
            (q[0] * t.attr[0][k] + q[1] * t.attr[1][k] + q[2] * t.attr[2][k]) / sum
        });
        let sign = if back { -1.0 } else { 1.0 };
        shade_rgba8(
            frame,
            shadows,
            &frame.materials[material as usize],
            [attr[0], attr[1], attr[2]],
            [attr[3] * sign, attr[4] * sign, attr[5] * sign],
        )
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
    layers: Arc<Vec<Vec<f32>>>,
}

/// Exact, collision-free key for the shadow maps of a frame.
#[derive(PartialEq, Eq)]
struct ShadowKey {
    shadow_size: u32,
    view_proj_bits: Vec<u32>,
    batch_headers: Vec<u32>,
    /// Packed `position` bits, relative indices, and `model` matrix bits of shadow casters.
    geometry_bits: Vec<u32>,
}

impl ShadowKey {
    fn from_frame(frame: &Scene3DFrame) -> Option<Self> {
        let mut geom_words = 0usize;
        for batch in frame.opaque.iter().filter(|b| b.casts_shadow) {
            geom_words += batch.vertex_count as usize * 3
                + batch.index_count as usize
                + batch.instance_count as usize * 16;
            if geom_words * 4 > MAX_SHADOW_KEY_BYTES {
                return None;
            }
        }
        let mut view_proj_bits = Vec::with_capacity(frame.shadow_views.len() * 16);
        for view in &frame.shadow_views {
            for col in &view.view_proj {
                for &v in col {
                    view_proj_bits.push(v.to_bits());
                }
            }
        }
        let mut batch_headers = Vec::new();
        let mut geometry_bits = Vec::with_capacity(geom_words);
        for batch in frame.opaque.iter().filter(|b| b.casts_shadow) {
            batch_headers.extend_from_slice(&[
                batch.vertex_count,
                batch.index_count,
                batch.instance_count,
                u32::from(batch.mirrored),
            ]);
            let first_v = batch.first_vertex as usize;
            let verts = &frame.vertices[first_v..][..batch.vertex_count as usize];
            for v in verts {
                geometry_bits.extend_from_slice(&[
                    v.position[0].to_bits(),
                    v.position[1].to_bits(),
                    v.position[2].to_bits(),
                ]);
            }
            let idxs = &frame.indices[batch.first_index as usize..][..batch.index_count as usize];
            for &idx in idxs {
                geometry_bits.push(idx - batch.first_vertex);
            }
            let insts =
                &frame.instances[batch.first_instance as usize..][..batch.instance_count as usize];
            for inst in insts {
                for col in &inst.model {
                    for &v in col {
                        geometry_bits.push(v.to_bits());
                    }
                }
            }
        }
        Some(Self {
            shadow_size: frame.shadow_size,
            view_proj_bits,
            batch_headers,
            geometry_bits,
        })
    }

    fn key_bytes(&self) -> usize {
        (self.view_proj_bits.len() + self.batch_headers.len() + self.geometry_bits.len()) * 4
    }
}

#[derive(Default)]
struct ShadowCache {
    entries: Vec<(ShadowKey, Arc<Vec<Vec<f32>>>, usize)>,
    total_bytes: usize,
}

fn global_shadow_cache() -> &'static Mutex<ShadowCache> {
    static CACHE: OnceLock<Mutex<ShadowCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(ShadowCache::default()))
}

impl ShadowDepth for ShadowMaps {
    #[inline(always)]
    fn load(&self, layer: u32, x: u32, y: u32) -> f32 {
        self.layers[layer as usize][y as usize * self.size + x as usize]
    }

    #[inline(always)]
    fn count_lit_3x3(&self, layer: u32, cx: i32, cy: i32, last: i32, reference: f32) -> u32 {
        let data = &self.layers[layer as usize];
        let size = self.size;
        if cx >= 1 && cx < last && cy >= 1 && cy < last {
            let x0 = (cx - 1) as usize;
            let r0 = (cy - 1) as usize * size + x0;
            let r1 = r0 + size;
            let r2 = r1 + size;
            let a = &data[r0..r0 + 3];
            let b = &data[r1..r1 + 3];
            let c = &data[r2..r2 + 3];
            u32::from(reference >= a[0])
                + u32::from(reference >= a[1])
                + u32::from(reference >= a[2])
                + u32::from(reference >= b[0])
                + u32::from(reference >= b[1])
                + u32::from(reference >= b[2])
                + u32::from(reference >= c[0])
                + u32::from(reference >= c[1])
                + u32::from(reference >= c[2])
        } else {
            let mut lit = 0u32;
            for dy in -1..=1 {
                let row = (cy + dy).clamp(0, last) as usize * size;
                for dx in -1..=1 {
                    let x = (cx + dx).clamp(0, last) as usize;
                    lit += u32::from(reference >= data[row + x]);
                }
            }
            lit
        }
    }
}

impl ShadowCache {
    fn insert_bounded(
        &mut self,
        key: ShadowKey,
        layers: Arc<Vec<Vec<f32>>>,
        entry_bytes: usize,
        limit: usize,
    ) {
        if entry_bytes > limit {
            return;
        }
        while !self.entries.is_empty() && self.total_bytes + entry_bytes > limit {
            let evicted = self.entries.remove(0);
            self.total_bytes = self.total_bytes.saturating_sub(evicted.2);
        }
        self.total_bytes += entry_bytes;
        self.entries.push((key, layers, entry_bytes));
    }
}

impl ShadowMaps {
    fn render(frame: &Scene3DFrame) -> Self {
        let size = frame.shadow_size as usize;
        if frame.shadow_views.is_empty() || size == 0 {
            return ShadowMaps {
                size,
                layers: Arc::new(Vec::new()),
            };
        }
        let map_bytes = frame.shadow_views.len() * size * size * std::mem::size_of::<f32>();
        let key = if map_bytes <= MAX_SHADOW_CACHE_BYTES {
            ShadowKey::from_frame(frame)
        } else {
            None
        };
        if let Some(ref k) = key {
            let mut cache = global_shadow_cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = cache.entries.iter().position(|(ek, _, _)| ek == k) {
                let entry = cache.entries.remove(pos);
                let layers = Arc::clone(&entry.1);
                cache.entries.push(entry);
                return ShadowMaps { size, layers };
            }
        }
        let layers = Arc::new(Self::render_uncached(frame, size));
        if let Some(k) = key {
            let entry_bytes = map_bytes + k.key_bytes();
            let mut cache = global_shadow_cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            cache.insert_bounded(k, Arc::clone(&layers), entry_bytes, MAX_SHADOW_CACHE_BYTES);
        }
        ShadowMaps { size, layers }
    }

    fn render_uncached(frame: &Scene3DFrame, size: usize) -> Vec<Vec<f32>> {
        frame
            .shadow_views
            .par_iter()
            .map(|view| {
                let pixels = [size as f32; 2];
                let mut depth = vec![0.0f32; size * size];
                let mut transformed = Vec::new();
                let mut clipper = ShadowClipper::default();
                for batch in frame.opaque.iter().filter(|b| b.casts_shadow) {
                    let first_vertex = batch.first_vertex as usize;
                    let vertices = &frame.vertices[first_vertex..][..batch.vertex_count as usize];
                    let indices =
                        &frame.indices[batch.first_index as usize..][..batch.index_count as usize];
                    let instances = &frame.instances[batch.first_instance as usize..]
                        [..batch.instance_count as usize];
                    transformed.reserve(vertices.len().saturating_sub(transformed.capacity()));
                    for instance in instances {
                        transformed.clear();
                        transformed.extend(
                            vertices
                                .iter()
                                .map(|v| vertex_stage_shadow(v, instance, &view.view_proj)),
                        );
                        for tri in indices.chunks_exact(3) {
                            let corners = [
                                transformed[tri[0] as usize - first_vertex],
                                transformed[tri[1] as usize - first_vertex],
                                transformed[tri[2] as usize - first_vertex],
                            ];
                            clipper.emit_depth(corners, pixels, &mut depth, size);
                        }
                    }
                }
                depth
            })
            .collect()
    }
}

/// Depth-only vertex transform for shadow views (skips normal matrix and normalisation).
#[inline(always)]
fn vertex_stage_shadow(
    vertex: &Vertex3D,
    instance: &InstanceData,
    view_proj: &[[f32; 4]; 4],
) -> [f32; 4] {
    let p = vertex.position;
    let m = &instance.model;
    let wx = m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0];
    let wy = m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1];
    let wz = m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2];
    [
        view_proj[0][0] * wx + view_proj[1][0] * wy + view_proj[2][0] * wz + view_proj[3][0],
        view_proj[0][1] * wx + view_proj[1][1] * wy + view_proj[2][1] * wz + view_proj[3][1],
        view_proj[0][2] * wx + view_proj[1][2] * wy + view_proj[2][2] * wz + view_proj[3][2],
        view_proj[0][3] * wx + view_proj[1][3] * wy + view_proj[2][3] * wz + view_proj[3][3],
    ]
}

#[derive(Default)]
struct ShadowClipper {
    polygon: Vec<[f32; 4]>,
    next: Vec<[f32; 4]>,
}

impl ShadowClipper {
    fn emit_depth(
        &mut self,
        triangle: [[f32; 4]; 3],
        size_f: [f32; 2],
        depth: &mut [f32],
        size: usize,
    ) {
        if !triangle.iter().all(|v| v.iter().all(|c| c.is_finite())) {
            return;
        }
        let distances = triangle.map(planes);
        if (0..6).any(|p| distances.iter().all(|d| d[p] < 0.0)) {
            return;
        }
        if distances.iter().all(|d| d.iter().all(|&v| v >= 0.0)) {
            setup_and_draw_depth(triangle, size_f, depth, size);
            return;
        }
        self.polygon.clear();
        self.polygon.extend_from_slice(&triangle);
        for plane in 0..6 {
            if distances.iter().all(|d| d[plane] >= 0.0) {
                continue;
            }
            self.next.clear();
            for i in 0..self.polygon.len() {
                let a = self.polygon[i];
                let b = self.polygon[(i + 1) % self.polygon.len()];
                let (da, db) = (planes(a)[plane], planes(b)[plane]);
                if da >= 0.0 {
                    self.next.push(a);
                }
                if (da >= 0.0) != (db >= 0.0) {
                    let t = da / (da - db);
                    self.next.push([
                        a[0] + (b[0] - a[0]) * t,
                        a[1] + (b[1] - a[1]) * t,
                        a[2] + (b[2] - a[2]) * t,
                        a[3] + (b[3] - a[3]) * t,
                    ]);
                }
            }
            std::mem::swap(&mut self.polygon, &mut self.next);
        }
        for i in 1..self.polygon.len().saturating_sub(1) {
            setup_and_draw_depth(
                [self.polygon[0], self.polygon[i], self.polygon[i + 1]],
                size_f,
                depth,
                size,
            );
        }
    }
}

/// Project, snap, orient and rasterize one depth-only shadow triangle.
fn setup_and_draw_depth(v: [[f32; 4]; 3], size_f: [f32; 2], depth: &mut [f32], size: usize) {
    if v.iter().any(|v| v[3] <= 0.0) {
        return;
    }
    let mut x = [0i64; 3];
    let mut y = [0i64; 3];
    let mut z = [0.0f32; 3];
    for i in 0..3 {
        let inv_w = 1.0 / v[i][3];
        let nx = (v[i][0] * inv_w).clamp(-1.0, 1.0);
        let ny = (v[i][1] * inv_w).clamp(-1.0, 1.0);
        let nz = (v[i][2] * inv_w).clamp(0.0, 1.0);
        x[i] = (((nx * 0.5 + 0.5) * size_f[0]) * 256.0).round() as i64;
        y[i] = (((0.5 - ny * 0.5) * size_f[1]) * 256.0).round() as i64;
        z[i] = nz;
    }
    let area = (x[1] - x[0]) * (y[2] - y[0]) - (x[2] - x[0]) * (y[1] - y[0]);
    if area == 0 {
        return;
    }
    if area < 0 {
        x.swap(1, 2);
        y.swap(1, 2);
        z.swap(1, 2);
    }
    let area_f = area.unsigned_abs() as f32;
    let min_x = x[0].min(x[1]).min(x[2]);
    let max_x = x[0].max(x[1]).max(x[2]);
    let min_y = y[0].min(y[1]).min(y[2]);
    let max_y = y[0].max(y[1]).max(y[2]);
    let last = size as i64 - 1;
    let x0 = (min_x >> 8).max(0);
    let x1 = (max_x >> 8).min(last);
    let y0 = (min_y >> 8).max(0);
    let y1 = (max_y >> 8).min(last);
    if x0 > x1 || y0 > y1 {
        return;
    }
    let mut step_x = [0i64; 3];
    let mut step_y = [0i64; 3];
    let mut min_e = [0i64; 3];
    let mut e_row = [0i64; 3];
    let sx = (x0 << 8) + CENTER.0;
    let sy = (y0 << 8) + CENTER.1;
    for i in 0..3 {
        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
        let (dx, dy) = (x[k] - x[j], y[k] - y[j]);
        let top_left = (dy == 0 && dx > 0) || dy < 0;
        let c = dy * x[j] - dx * y[j];
        min_e[i] = i64::from(!top_left);
        step_x[i] = -dy << 8;
        step_y[i] = dx << 8;
        e_row[i] = dx * sy - dy * sx + c;
    }
    let max_k = x1 - x0;
    for py in y0..=y1 {
        let mut lo = 0i64;
        let mut hi = max_k;
        let mut empty = false;
        for i in 0..3 {
            let e = e_row[i];
            let step = step_x[i];
            let m = min_e[i];
            if step == 0 {
                if e < m {
                    empty = true;
                    break;
                }
            } else if step > 0 {
                if e < m {
                    let k = (m - e - 1) / step + 1;
                    if k > lo {
                        lo = k;
                    }
                }
            } else {
                if e < m {
                    empty = true;
                    break;
                }
                let k = (e - m) / (-step);
                if k < hi {
                    hi = k;
                }
            }
            if lo > hi {
                empty = true;
                break;
            }
        }
        if !empty {
            let row = &mut depth[py as usize * size..(py as usize + 1) * size];
            let mut e0 = e_row[0] + lo * step_x[0];
            let mut e1 = e_row[1] + lo * step_x[1];
            let mut e2 = e_row[2] + lo * step_x[2];
            for px in (x0 + lo) as usize..=(x0 + hi) as usize {
                let d = (e0 as f32 * z[0] + e1 as f32 * z[1] + e2 as f32 * z[2]) / area_f;
                let slot = &mut row[px];
                if d > *slot {
                    *slot = d;
                }
                e0 += step_x[0];
                e1 += step_x[1];
                e2 += step_x[2];
            }
        }
        e_row[0] += step_y[0];
        e_row[1] += step_y[1];
        e_row[2] += step_y[2];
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

    #[test]
    fn shadow_cache_reuses_for_camera_moves_and_invalidates_on_scene_changes() {
        let floor = Node3D::new(
            Geometry3D::Plane {
                width: 80.0,
                height: 80.0,
                subdivisions: 1,
            },
            Material3D::pbr(Color::WHITE, 0.0, 1.0),
        );
        let box_a = Node3D::new(
            Geometry3D::Cube { size: 12.0 },
            Material3D::pbr(Color::rgb(200, 100, 60), 0.0, 0.8),
        )
        .with_transform(Transform3D::from_translation(Vec3::new(-10.0, 15.0, 0.0)));
        let mut light = Scene3DLight::directional(Vec3::new(0.4, -1.0, 0.0), Color::WHITE, 1.0);
        light.casts_shadows = true;

        let mut s1 = Scene3D::new().with_camera(Scene3DCamera::perspective(
            Vec3::new(0.0, 60.0, 120.0),
            Vec3::new(0.0, 0.0, 0.0),
            45.0,
        ));
        s1.add_node(floor.clone());
        s1.add_node(box_a.clone());
        s1.add_light(light);
        let f1 = prepare(&s1, &Viewport3D::full(64, 64));
        let sm1 = ShadowMaps::render(&f1);

        // Moving the camera must hit the exact same cached shadow maps.
        let mut s2 = s1.clone();
        s2.camera =
            Scene3DCamera::perspective(Vec3::new(40.0, 70.0, 90.0), Vec3::new(0.0, 0.0, 0.0), 45.0);
        let f2 = prepare(&s2, &Viewport3D::full(64, 64));
        let sm2 = ShadowMaps::render(&f2);
        assert!(Arc::ptr_eq(&sm1.layers, &sm2.layers));

        // Moving an occluder must invalidate and produce a different shadow map.
        let mut s3 = s1.clone();
        s3.nodes[1] = box_a
            .clone()
            .with_transform(Transform3D::from_translation(Vec3::new(15.0, 15.0, 0.0)));
        let f3 = prepare(&s3, &Viewport3D::full(64, 64));
        let sm3 = ShadowMaps::render(&f3);
        assert!(!Arc::ptr_eq(&sm1.layers, &sm3.layers));
        assert_ne!(*sm1.layers, *sm3.layers);
        assert_eq!(
            sm3.layers.as_ref(),
            &ShadowMaps::render_uncached(&f3, sm3.size)
        );

        // Changing light direction must invalidate.
        let mut s4 = s1.clone();
        s4.lights[0].direction = Vec3::new(-0.4, -1.0, 0.0);
        let f4 = prepare(&s4, &Viewport3D::full(64, 64));
        let sm4 = ShadowMaps::render(&f4);
        assert!(!Arc::ptr_eq(&sm1.layers, &sm4.layers));
        assert_eq!(
            sm4.layers.as_ref(),
            &ShadowMaps::render_uncached(&f4, sm4.size)
        );

        // Cache byte accounting stays within its hard cap.
        let cache = global_shadow_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(cache.total_bytes <= MAX_SHADOW_CACHE_BYTES);
    }

    #[test]
    fn shadow_cache_enforces_byte_limit_with_lru_eviction() {
        let mut cache = ShadowCache::default();
        let key = |id: u32| ShadowKey {
            shadow_size: id,
            view_proj_bits: Vec::new(),
            batch_headers: Vec::new(),
            geometry_bits: Vec::new(),
        };
        let empty = || Arc::new(Vec::new());
        cache.insert_bounded(key(1), empty(), 40, 100);
        cache.insert_bounded(key(2), empty(), 40, 100);
        assert_eq!(cache.total_bytes, 80);
        assert_eq!(cache.entries.len(), 2);
        // Inserting 40 more evicts key(1) first.
        cache.insert_bounded(key(3), empty(), 40, 100);
        assert_eq!(cache.total_bytes, 80);
        assert_eq!(
            cache
                .entries
                .iter()
                .map(|(k, _, _)| k.shadow_size)
                .collect::<Vec<_>>(),
            vec![2, 3]
        );
        // Entries larger than the limit are never inserted.
        cache.insert_bounded(key(4), empty(), 101, 100);
        assert_eq!(cache.total_bytes, 80);
        assert_eq!(cache.entries.len(), 2);
    }

    #[test]
    fn direct_composite_matches_draw_pixmap_bit_for_bit() {
        let mut scene = Scene3D::new().with_camera(Scene3DCamera::perspective(
            Vec3::new(30.0, 40.0, 140.0),
            Vec3::new(0.0, 0.0, 0.0),
            45.0,
        ));
        scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.35));
        scene.add_light(Scene3DLight::directional(
            Vec3::new(-0.4, -1.0, -0.5),
            Color::WHITE,
            1.0,
        ));
        scene.add_node(Node3D::new(
            Geometry3D::Sphere {
                radius: 24.0,
                rings: 12,
                sectors: 16,
            },
            Material3D::pbr(Color::rgba(220, 100, 60, 255), 0.2, 0.4),
        ));
        scene.add_node(
            Node3D::new(
                Geometry3D::Sphere {
                    radius: 30.0,
                    rings: 12,
                    sectors: 16,
                },
                Material3D::pbr(Color::rgba(60, 160, 255, 110), 0.1, 0.2),
            )
            .with_transform(Transform3D::from_translation(Vec3::new(14.0, 8.0, 18.0))),
        );
        let vp = Viewport3D::full(96, 80);
        let frame = prepare(&scene, &vp);

        let mut base = tiny_skia::Pixmap::new(160, 140).expect("base");
        for (i, px) in base.data_mut().chunks_exact_mut(4).enumerate() {
            let r = (i * 3) as u8;
            let g = (i * 7) as u8;
            let b = (i * 11) as u8;
            px.copy_from_slice(&[r / 2, g / 2, b / 2, 180]);
        }

        let mut via_draw_pixmap = base.clone();
        let rendered = tiny_skia::Pixmap::from_vec(
            render(&frame),
            tiny_skia::IntSize::from_wh(vp.crop_width, vp.crop_height).expect("size"),
        )
        .expect("pixmap");
        via_draw_pixmap.draw_pixmap(
            23,
            17,
            rendered.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            tiny_skia::Transform::identity(),
            None,
        );

        let mut via_direct = base;
        let w = via_direct.width() as usize;
        render_into(&frame, via_direct.data_mut(), w, 23, 17);

        assert_eq!(via_direct.data(), via_draw_pixmap.data());
    }
}
