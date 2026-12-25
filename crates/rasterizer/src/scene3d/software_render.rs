//! CPU Software rasterizer fallback for Scene3D (tiny-skia compatible).

use super::light::Scene3DLight;
use super::material::Material3D;
use super::scene::Scene3D;
use crate::mesh3d::{Mat4, Vec3};
use crate::scene::Color;
use std::borrow::Cow;
use tiny_skia::{Color as SkColor, FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

/// How far past the pixmap, in pixels, a face is still handed to tiny-skia as it is.
const GUARD_BAND: f64 = 4096.0;

/// Renders a [`Scene3D`] into a 2D `tiny-skia` pixmap with perspective projection,
/// face sorting, and lighting evaluation.
#[allow(clippy::too_many_arguments)]
pub fn render_scene3d_software(
    scene: &Scene3D,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    opacity: f32,
    pixmap: &mut Pixmap,
    transform: Transform,
) {
    if w <= 0.0 || h <= 0.0 || opacity <= 0.0 {
        return;
    }

    // 1. Draw solid background if configured
    if let super::scene::Scene3DBackground::Solid { color } = scene.background {
        let bg_color = SkColor::from_rgba8(
            color.r,
            color.g,
            color.b,
            (color.a as f32 * opacity).round() as u8,
        );
        let mut paint = Paint::default();
        paint.set_color(bg_color);
        let mut pb = PathBuilder::new();
        if let Some(rect) = Rect::from_xywh(x, y, w, h) {
            pb.push_rect(rect);
            if let Some(path) = pb.finish() {
                pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);
            }
        }
    }

    let items = scene.collect_render_items();
    let cam = &scene.camera;

    // Collect all projected faces across all meshes and instances
    struct ProjectedFace {
        depth: f32,
        points: Vec<(f32, f32)>,
        fill_color: Option<Color>,
        stroke_color: Option<Color>,
        stroke_width: f32,
    }

    let mut projected_faces: Vec<ProjectedFace> = Vec::new();

    for item in items {
        let mesh = item.geometry.to_mesh();
        if mesh.vertices.is_empty() || mesh.faces.is_empty() {
            continue;
        }

        let is_wireframe = matches!(item.material, Material3D::Wireframe(_));
        let wireframe_width = match item.material {
            Material3D::Wireframe(wf) => wf.line_width,
            _ => 1.0,
        };
        let is_double_sided = match item.material {
            Material3D::Pbr(pbr) => pbr.double_sided,
            _ => false,
        };

        // Determine list of model matrices (single or instanced)
        let model_matrices: Vec<(Mat4, Option<Color>)> = if let Some(inst) = item.instancing {
            inst.instances
                .iter()
                .map(|i| {
                    let local = i.position;
                    let local_mat =
                        Mat4::from_translation_rotation_scale(local, i.rotation, i.scale);
                    (item.world_matrix * local_mat, i.color_override)
                })
                .collect()
        } else {
            vec![(item.world_matrix, None)]
        };

        for (model_mat, color_override) in model_matrices {
            let base_color = color_override.unwrap_or_else(|| item.material.base_color());

            // Transform vertices to world space
            let world_vertices: Vec<Vec3> = mesh
                .vertices
                .iter()
                .map(|&v| model_mat.transform_point(v))
                .collect();

            // Project each vertex to sub-viewport [x, x+w] and [y, y+h]
            let mut screen_coords: Vec<Option<(f32, f32, f32)>> =
                Vec::with_capacity(world_vertices.len());
            for &wv in &world_vertices {
                if let Some((sx, sy, depth)) = cam.project_point(wv, w, h) {
                    screen_coords.push(Some((x + sx, y + sy, depth)));
                } else {
                    screen_coords.push(None);
                }
            }

            for face in &mesh.faces {
                if face.len() < 3 {
                    continue;
                }

                // Check if any vertex is clipped
                let mut face_pts = Vec::with_capacity(face.len());
                let mut avg_depth = 0.0f32;
                let mut clipped = false;

                for &idx in face {
                    match screen_coords[idx] {
                        Some((sx, sy, depth)) => {
                            face_pts.push((sx, sy));
                            avg_depth += depth;
                        }
                        None => {
                            clipped = true;
                            break;
                        }
                    }
                }

                if clipped {
                    continue;
                }
                avg_depth /= face.len() as f32;

                // Backface culling via world normal
                let v0 = world_vertices[face[0]];
                let v1 = world_vertices[face[1]];
                let v2 = world_vertices[face[2]];

                let edge1 = Vec3::new(v1.x - v0.x, v1.y - v0.y, v1.z - v0.z);
                let edge2 = Vec3::new(v2.x - v0.x, v2.y - v0.y, v2.z - v0.z);
                let normal = edge1.cross(edge2).normalize();

                let to_cam = Vec3::new(
                    cam.position.x - v0.x,
                    cam.position.y - v0.y,
                    cam.position.z - v0.z,
                )
                .normalize();

                let n_dot_v = normal.dot(to_cam);
                if !is_wireframe && !is_double_sided && n_dot_v <= 0.0 {
                    continue;
                }

                // Evaluate lighting
                let shaded_color = evaluate_face_color(base_color, normal, v0, &scene.lights);

                if is_wireframe {
                    projected_faces.push(ProjectedFace {
                        depth: avg_depth,
                        points: face_pts,
                        fill_color: None,
                        stroke_color: Some(shaded_color),
                        stroke_width: wireframe_width,
                    });
                } else {
                    projected_faces.push(ProjectedFace {
                        depth: avg_depth,
                        points: face_pts,
                        fill_color: Some(shaded_color),
                        stroke_color: Some(Color::rgba(0, 0, 0, 30)),
                        stroke_width: 0.5,
                    });
                }
            }
        }
    }

    // Sort descending by depth (Painter's algorithm: farthest rendered first)
    projected_faces.sort_by(|a, b| {
        b.depth
            .partial_cmp(&a.depth)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    // Draw all sorted faces
    for face in projected_faces {
        let points = clip_to_band(&face.points, transform, pixmap.width(), pixmap.height());
        if points.len() < 3 {
            continue;
        }
        let mut pb = PathBuilder::new();
        for (i, &(px, py)) in points.iter().enumerate() {
            if i == 0 {
                pb.move_to(px, py);
            } else {
                pb.line_to(px, py);
            }
        }
        pb.close();

        let Some(path) = pb.finish() else {
            continue;
        };

        // Fill
        if let Some(fill) = face.fill_color {
            let mut paint = Paint::default();
            paint.set_color(SkColor::from_rgba8(
                fill.r,
                fill.g,
                fill.b,
                (fill.a as f32 * opacity).round() as u8,
            ));
            pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);
        }

        // Stroke
        if let Some(stroke) = face.stroke_color {
            let mut paint = Paint::default();
            paint.set_color(SkColor::from_rgba8(
                stroke.r,
                stroke.g,
                stroke.b,
                (stroke.a as f32 * opacity).round() as u8,
            ));
            let sk_stroke = Stroke {
                width: face.stroke_width,
                ..Default::default()
            };
            pixmap.stroke_path(&path, &paint, &sk_stroke, transform, None);
        }
    }
}

/// `face`, cut to [`GUARD_BAND`] around a `width` by `height` pixmap. tiny-skia panics on a path
/// that reaches far outside the pixmap, and the unwinding can panic again, which ends the process.
///
/// `transform` maps the face to pixels, and the result is in the same coordinates as `face`. A face
/// inside the band is returned as it is.
fn clip_to_band(
    face: &[(f32, f32)],
    transform: Transform,
    width: u32,
    height: u32,
) -> Cow<'_, [(f32, f32)]> {
    let Transform {
        sx,
        kx,
        ky,
        sy,
        tx,
        ty,
    } = transform;
    let [sx, kx, ky, sy, tx, ty] = [sx, kx, ky, sy, tx, ty].map(f64::from);
    let right = f64::from(width) + GUARD_BAND;
    let bottom = f64::from(height) + GUARD_BAND;
    // Each side of the band as `a*x + b*y + c >= 0` on the face's own coordinates; the left-hand
    // side is the distance inside it, in pixels.
    let sides = [
        [sx, kx, tx + GUARD_BAND],
        [-sx, -kx, right - tx],
        [ky, sy, ty + GUARD_BAND],
        [-ky, -sy, bottom - ty],
    ];
    let widen = |(x, y): (f32, f32)| (f64::from(x), f64::from(y));
    let inside = |point: (f64, f64), slack: f64| {
        sides
            .iter()
            .all(|&side| distance_inside(side, point) >= -slack)
    };
    if face.iter().all(|&point| inside(widen(point), 0.0)) {
        return Cow::Borrowed(face);
    }
    let mut polygon: Vec<(f64, f64)> = face.iter().copied().map(widen).collect();
    for side in sides {
        polygon = clip_to_side(&polygon, side);
    }
    // A crossing is only as exact as the corners it lies between. Should a corner be so far away
    // that the result misses the band, the face is left out.
    if !polygon.iter().all(|&point| inside(point, GUARD_BAND)) {
        return Cow::Borrowed(&[]);
    }
    Cow::Owned(
        polygon
            .into_iter()
            .map(|(x, y)| (x as f32, y as f32))
            .collect(),
    )
}

fn distance_inside([a, b, c]: [f64; 3], (x, y): (f64, f64)) -> f64 {
    a * x + b * y + c
}

/// The part of `polygon` on the inner side of `side` (Sutherland-Hodgman).
fn clip_to_side(polygon: &[(f64, f64)], side: [f64; 3]) -> Vec<(f64, f64)> {
    let mut kept = Vec::with_capacity(polygon.len() + 1);
    let Some(&last) = polygon.last() else {
        return kept;
    };
    let mut from = (last, distance_inside(side, last));
    for &point in polygon {
        let to = (point, distance_inside(side, point));
        if (from.1 >= 0.0) != (to.1 >= 0.0) {
            // Step from the nearer corner: the step is short, so the crossing stays accurate
            // however far away the other corner is.
            let (near, far) = if from.1.abs() <= to.1.abs() {
                (from, to)
            } else {
                (to, from)
            };
            let t = near.1 / (near.1 - far.1);
            kept.push((
                near.0 .0 + (far.0 .0 - near.0 .0) * t,
                near.0 .1 + (far.0 .1 - near.0 .1) * t,
            ));
        }
        if to.1 >= 0.0 {
            kept.push(point);
        }
        from = to;
    }
    kept
}

pub(crate) fn evaluate_face_color(
    base_color: Color,
    normal: Vec3,
    point: Vec3,
    lights: &[Scene3DLight],
) -> Color {
    if lights.is_empty() {
        return base_color;
    }

    let mut r_acc = 0.0f32;
    let mut g_acc = 0.0f32;
    let mut b_acc = 0.0f32;

    let base_r = base_color.r as f32 / 255.0;
    let base_g = base_color.g as f32 / 255.0;
    let base_b = base_color.b as f32 / 255.0;

    for light in lights {
        match light.light_type {
            super::light::Light3DType::Ambient => {
                let factor = light.intensity;
                r_acc += base_r * (light.color.r as f32 / 255.0) * factor;
                g_acc += base_g * (light.color.g as f32 / 255.0) * factor;
                b_acc += base_b * (light.color.b as f32 / 255.0) * factor;
            }
            super::light::Light3DType::Directional => {
                let l = (-light.direction).normalize();
                let n_dot_l = normal.dot(l).max(0.0);
                let factor = n_dot_l * light.intensity;
                r_acc += base_r * (light.color.r as f32 / 255.0) * factor;
                g_acc += base_g * (light.color.g as f32 / 255.0) * factor;
                b_acc += base_b * (light.color.b as f32 / 255.0) * factor;
            }
            super::light::Light3DType::Point => {
                let to_light = Vec3::new(
                    light.position.x - point.x,
                    light.position.y - point.y,
                    light.position.z - point.z,
                );
                let dist = to_light.length();
                if dist > light.range {
                    continue;
                }
                let l = to_light.normalize();
                let n_dot_l = normal.dot(l).max(0.0);
                let atten = (1.0 - (dist / light.range.max(1.0)))
                    .max(0.0)
                    .powf(light.decay);
                let factor = n_dot_l * light.intensity * atten;
                r_acc += base_r * (light.color.r as f32 / 255.0) * factor;
                g_acc += base_g * (light.color.g as f32 / 255.0) * factor;
                b_acc += base_b * (light.color.b as f32 / 255.0) * factor;
            }
            super::light::Light3DType::Spot => {
                let to_light = Vec3::new(
                    light.position.x - point.x,
                    light.position.y - point.y,
                    light.position.z - point.z,
                );
                let dist = to_light.length();
                if dist > light.range {
                    continue;
                }
                let l = to_light.normalize();
                let spot_cos = (-l).dot(light.direction.normalize());
                let outer_cos = light.outer_cone_angle_deg.to_radians().cos();
                let inner_cos = light.inner_cone_angle_deg.to_radians().cos();

                if spot_cos < outer_cos {
                    continue;
                }
                let spot_factor = if inner_cos > outer_cos {
                    ((spot_cos - outer_cos) / (inner_cos - outer_cos)).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let n_dot_l = normal.dot(l).max(0.0);
                let atten = (1.0 - (dist / light.range.max(1.0)))
                    .max(0.0)
                    .powf(light.decay);
                let factor = n_dot_l * light.intensity * atten * spot_factor;
                r_acc += base_r * (light.color.r as f32 / 255.0) * factor;
                g_acc += base_g * (light.color.g as f32 / 255.0) * factor;
                b_acc += base_b * (light.color.b as f32 / 255.0) * factor;
            }
        }
    }

    Color::rgba(
        (r_acc.clamp(0.0, 1.0) * 255.0).round() as u8,
        (g_acc.clamp(0.0, 1.0) * 255.0).round() as u8,
        (b_acc.clamp(0.0, 1.0) * 255.0).round() as u8,
        base_color.a,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Twice the area inside `polygon`.
    fn double_area(polygon: &[(f32, f32)]) -> f64 {
        let next = polygon.iter().cycle().skip(1);
        polygon
            .iter()
            .zip(next)
            .map(|(a, b)| f64::from(a.0) * f64::from(b.1) - f64::from(b.0) * f64::from(a.1))
            .sum::<f64>()
            .abs()
    }

    #[test]
    fn a_face_inside_the_band_is_left_alone() {
        let face = [(-4096.0, 0.0), (4196.0, 50.0), (10.0, 4196.0)];

        let cut = clip_to_band(&face, Transform::identity(), 100, 100);

        assert!(matches!(cut, Cow::Borrowed(kept) if kept == face));
    }

    #[test]
    fn a_face_that_covers_the_band_is_cut_to_it() {
        let face = [(-1e9, -1e9), (1e9, -1e9), (0.0, 1e9)];

        let cut = clip_to_band(&face, Transform::identity(), 640, 360);

        let band = 2.0 * (640.0 + 2.0 * GUARD_BAND) * (360.0 + 2.0 * GUARD_BAND);
        assert!((double_area(&cut) - band).abs() < 1.0, "{cut:?}");
    }

    #[test]
    fn a_face_is_cut_to_the_band_in_pixels_however_far_it_reaches() {
        // Turned, scaled and moved: the band is around the pixels, not the face's coordinates.
        let transform = Transform::from_row(2.0, 0.5, -0.5, 2.0, 30.0, -40.0);
        for far in [1e5_f32, 1e9, 1e20, 3e38] {
            for (x, y) in [
                (far, far),
                (-far, far),
                (far, -far),
                (-far, -far),
                (0.0, far),
            ] {
                let face = [(0.0, 0.0), (100.0, 10.0), (x, y)];

                for &(px, py) in clip_to_band(&face, transform, 640, 360).iter() {
                    let [px, py] = [px, py].map(f64::from);
                    let device = (2.0 * px - 0.5 * py + 30.0, 0.5 * px + 2.0 * py - 40.0);
                    let slack = GUARD_BAND + 1.0;
                    assert!(
                        (-slack..=640.0 + slack).contains(&device.0)
                            && (-slack..=360.0 + slack).contains(&device.1),
                        "({x}, {y}): {device:?}"
                    );
                }
            }
        }
    }
}
