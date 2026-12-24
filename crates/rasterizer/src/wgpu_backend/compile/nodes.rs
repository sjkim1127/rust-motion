//! Scene compilation entry points: turns a scene tree into GPU draw commands.

use super::*;

#[cfg(test)]
pub(crate) fn compile_scene(scene: &Scene, font: &TinySkiaBackend) -> Option<Vec<DrawCommand>> {
    // Only the support predicate and tests use this, so any ordinary canvas will do.
    compile_scene_with_path_mask(scene, font, (4096, 4096)).map(|(commands, _, _)| commands)
}

pub(crate) fn compile_scene_with_path_mask(
    scene: &Scene,
    font: &TinySkiaBackend,
    canvas: (u32, u32),
) -> Option<(Vec<DrawCommand>, Option<GpuPathMask>, u64)> {
    let compiled = compile_scene_once(scene, font, canvas);
    // A text atlas that ran out of packing space never frees it by itself, so
    // every later frame with new text would fall back to the CPU. Frames
    // compile one at a time per backend, so resetting between attempts cannot
    // invalidate entries of another compiled frame; retry once on a clean
    // atlas.
    if compiled.is_some() || !font.reset_exhausted_text_atlas() {
        return compiled;
    }
    let mut compiled = compile_scene_once(scene, font, canvas);
    // A single frame with more text than the atlas holds (dense text at 4K,
    // say) fails even on a clean atlas. Grow it, up to the device limit, rather
    // than rendering every such frame on the CPU.
    while compiled.is_none() && font.grow_exhausted_text_atlas() {
        compiled = compile_scene_once(scene, font, canvas);
    }
    compiled
}

fn compile_scene_once(
    scene: &Scene,
    font: &TinySkiaBackend,
    canvas: (u32, u32),
) -> Option<(Vec<DrawCommand>, Option<GpuPathMask>, u64)> {
    let mut commands = Vec::new();
    let mut path_mask = None;
    let mut asset_decode_ns = 0u64;
    compile_nodes(
        &scene.nodes,
        Transform::identity(),
        1.0,
        &mut commands,
        font,
        canvas,
        &mut path_mask,
        &mut asset_decode_ns,
    )?;
    if scene.nodes.iter().any(|node| {
        matches!(
            node,
            SceneNode::Layer { blend_mode, .. }
                if crate::render_ir::gpu_blend_mode_code(*blend_mode)
                    .is_some_and(|code| code != 0)
        )
    }) {
        for command in &mut commands {
            command.instance_mut().kind_data[3] |= 2;
        }
    }
    Some((commands, path_mask, asset_decode_ns))
}

pub(crate) fn compile_nodes(
    nodes: &[SceneNode],
    transform: Transform,
    opacity: f32,
    output: &mut Vec<DrawCommand>,
    font: &TinySkiaBackend,
    canvas: (u32, u32),
    path_mask: &mut Option<GpuPathMask>,
    asset_decode_ns: &mut u64,
) -> Option<()> {
    for node in nodes {
        match node {
            // A clip that covers nothing hides the whole layer, as on the CPU.
            SceneNode::Layer {
                clip: Some(crate::scene::ClipRegion::Rect { x, y, w, h, .. }),
                ..
            } if [*x, *y, *w, *h].iter().all(|v| v.is_finite()) && (*w <= 0.0 || *h <= 0.0) => {}

            SceneNode::Rect {
                x,
                y,
                w,
                h,
                fill,
                stroke,
                stroke_width,
                corner_radius,
            } => {
                if tiny_skia::Rect::from_xywh(*x, *y, *w, *h).is_none() {
                    continue;
                }
                let active_stroke = stroke.filter(|_| *stroke_width > 0.0);
                let expansion = active_stroke
                    .map(|_| stroke_width * 0.5 + 1.0)
                    .unwrap_or(0.0);
                let mut instance = GpuInstance::solid(*fill, opacity, transform);
                instance.kind_data[0] = 0;
                instance.bounds = [
                    x - expansion,
                    y - expansion,
                    w + expansion * 2.0,
                    h + expansion * 2.0,
                ];
                instance.shape_bounds = [*x, *y, *w, *h];
                instance.color2 = color_to_f32(active_stroke.unwrap_or(*fill));
                instance.params[0] = *corner_radius;
                instance.params[1] = active_stroke.map(|_| *stroke_width).unwrap_or(0.0);
                output.push(DrawCommand::Analytic { instance });
            }

            SceneNode::Circle {
                cx,
                cy,
                r,
                fill,
                stroke,
                stroke_width,
            } => {
                // The CPU path of a negative radius is the same circle.
                let r = &r.abs();
                let active_stroke = stroke.filter(|_| *stroke_width > 0.0);
                let expansion = active_stroke
                    .map(|_| stroke_width * 0.5 + 1.0)
                    .unwrap_or(0.0);
                let mut instance = GpuInstance::solid(*fill, opacity, transform);
                instance.kind_data[0] = 1;
                instance.bounds = [
                    cx - r - expansion,
                    cy - r - expansion,
                    r * 2.0 + expansion * 2.0,
                    r * 2.0 + expansion * 2.0,
                ];
                instance.shape_bounds = [cx - r, cy - r, r * 2.0, r * 2.0];
                instance.color2 = color_to_f32(active_stroke.unwrap_or(*fill));
                instance.params[1] = active_stroke.map(|_| *stroke_width).unwrap_or(0.0);
                output.push(DrawCommand::Analytic { instance });
            }

            SceneNode::Path {
                d,
                fill,
                stroke,
                stroke_width,
                opacity: node_opacity,
            } => {
                // Nothing drawable, as in an empty path: the CPU skips it.
                let Some(path) = svgpath_to_tiny_skia(d) else {
                    continue;
                };
                let combined_opacity = opacity * node_opacity;
                if let Some(fill) = fill {
                    output.push(mesh_command(&path, *fill, combined_opacity, transform)?);
                }
                if let Some(stroke) = stroke.filter(|_| *stroke_width > 0.0) {
                    // A stroke with no outline, as of a single point, draws nothing.
                    if let Some(stroked) = path.stroke(
                        &Stroke {
                            width: *stroke_width,
                            ..Default::default()
                        },
                        transform
                            .get_scale()
                            .0
                            .max(transform.get_scale().1)
                            .max(1.0),
                    ) {
                        output.push(mesh_command(&stroked, stroke, combined_opacity, transform)?);
                    }
                }
            }

            SceneNode::VectorShape {
                path,
                fill,
                stroke_color,
                stroke_width,
                opacity: node_opacity,
            } => {
                if !node_opacity.is_finite() || !stroke_width.is_finite() {
                    return None;
                }
                let combined_opacity = (opacity * node_opacity).min(1.0);
                if combined_opacity <= 0.0 {
                    continue;
                }
                // The CPU fades fill and stroke together; two meshes would
                // each fade on their own.
                let faded_together = combined_opacity < 1.0
                    && fill.is_some()
                    && stroke_color.is_some()
                    && *stroke_width > 0.0;
                if crate::render_ir::doc_path_is_gpu_compatible(path) && !faded_together {
                    // Non-inverted Combine/Join paths (NonZero or EvenOdd) tessellate
                    // directly into GPU triangle meshes with zero CPU rasterization.
                    let sk_path = crate::render_ir::doc_path_to_tiny_skia(path)?;
                    let fill_rule = match path.fill_rule {
                        rust_motion_doc::FillRule::NonZero => lyon_tessellation::FillRule::NonZero,
                        rust_motion_doc::FillRule::EvenOdd => lyon_tessellation::FillRule::EvenOdd,
                    };
                    if let Some(fill) = fill {
                        output.push(mesh_command_with_rule(
                            &sk_path,
                            *fill,
                            combined_opacity,
                            transform,
                            fill_rule,
                        )?);
                    }
                    if let Some(stroke) = stroke_color.filter(|_| *stroke_width > 0.0) {
                        // A stroke with no outline, as of a single point, draws nothing.
                        if let Some(stroked) = sk_path.stroke(
                            &Stroke {
                                width: *stroke_width,
                                miter_limit: rust_motion_doc::ShapeStroke::default().miter_limit,
                                ..Default::default()
                            },
                            transform
                                .get_scale()
                                .0
                                .max(transform.get_scale().1)
                                .max(1.0),
                        ) {
                            output.push(mesh_command(
                                &stroked,
                                stroke,
                                combined_opacity,
                                transform,
                            )?);
                        }
                    }
                } else {
                    // Boolean, inverted and faded shapes: rasterize tightly with
                    // `rust_motion_vector::CompiledShape`, as the CPU reference
                    // does, and upload as a cached RGBA patch.
                    let clip_rect = rust_motion_geom::Rect::from_xywh(0, 0, canvas.0, canvas.1);
                    let shape = rust_motion_doc::ShapeLayer {
                        path: path.clone(),
                        fill: fill.map(|c| {
                            rust_motion_doc::Fill::Solid(rust_motion_color::Color::rgba(
                                c.r as f32 / 255.0,
                                c.g as f32 / 255.0,
                                c.b as f32 / 255.0,
                                c.a as f32 / 255.0,
                            ))
                        }),
                        stroke: stroke_color.filter(|_| *stroke_width > 0.0).map(|sc| {
                            rust_motion_doc::ShapeStroke {
                                width: *stroke_width,
                                paint: rust_motion_doc::Fill::Solid(
                                    rust_motion_color::Color::rgba(
                                        sc.r as f32 / 255.0,
                                        sc.g as f32 / 255.0,
                                        sc.b as f32 / 255.0,
                                        sc.a as f32 / 255.0,
                                    ),
                                ),
                                ..Default::default()
                            }
                        }),
                        live: None,
                        cache: None,
                        psd_raw: None,
                    };
                    let compiled = rust_motion_vector::CompiledShape::new(
                        &shape,
                        rust_motion_vector::DEFAULT_TOLERANCE,
                        clip_rect,
                    );
                    let Some(bounds) = compiled.bounds() else {
                        continue;
                    };
                    let r = bounds.intersect(&clip_rect);
                    if r.is_empty() {
                        continue;
                    }
                    let rw = r.width();
                    let rh = r.height();
                    if rw == 0 || rh == 0 {
                        continue;
                    }
                    let surface = compiled.render(rust_motion_color::PixelFormat::RGBA8, clip_rect);
                    let mut buf = vec![[0u8; 4]; rw as usize * rh as usize];
                    surface.read_rgba8_into(r, &mut buf);
                    let mut raw = Vec::with_capacity(buf.len() * 4);
                    for px in buf {
                        raw.extend_from_slice(&px);
                    }
                    let image = std::sync::Arc::new(image::RgbaImage::from_raw(rw, rh, raw)?);

                    // Deterministic FNV-1a cache key covering geometry, fill, and stroke.
                    let mut hash = 0xcbf29ce484222325u64;
                    let mut mix = |bytes: &[u8]| {
                        for &b in bytes {
                            hash ^= u64::from(b);
                            hash = hash.wrapping_mul(0x100000001b3);
                        }
                    };
                    mix(&serde_json::to_vec(path).ok()?);
                    mix(&serde_json::to_vec(fill).ok()?);
                    mix(&serde_json::to_vec(stroke_color).ok()?);
                    mix(&stroke_width.to_bits().to_le_bytes());
                    mix(&canvas.0.to_le_bytes());
                    mix(&canvas.1.to_le_bytes());

                    let mut instance =
                        GpuInstance::solid(Color::WHITE, combined_opacity, transform);
                    instance.kind_data[0] = 5;
                    instance.bounds = [r.x0 as f32, r.y0 as f32, rw as f32, rh as f32];
                    instance.shape_bounds = instance.bounds;
                    instance.params = [0.0, 0.0, 1.0, 1.0];
                    output.push(DrawCommand::AnimatedStroke {
                        instance,
                        key: format!("vector-shape:{hash:016x}:{rw}x{rh}"),
                        image,
                    });
                }
            }

            SceneNode::LinearGradient {
                x,
                y,
                w,
                h,
                angle_deg,
                stops,
            } => {
                if stops.is_empty() || tiny_skia::Rect::from_xywh(*x, *y, *w, *h).is_none() {
                    continue;
                }
                for mut instance in gradient_instances(stops, opacity, transform)? {
                    instance.kind_data[0] = 2;
                    instance.bounds = [*x, *y, *w, *h];
                    instance.shape_bounds = instance.bounds;
                    instance.params[2] = *angle_deg;
                    output.push(DrawCommand::Analytic { instance });
                }
            }

            SceneNode::RadialGradient { cx, cy, r, stops } => {
                if stops.is_empty() {
                    continue;
                }
                for mut instance in gradient_instances(stops, opacity, transform)? {
                    instance.kind_data[0] = 3;
                    instance.bounds = [cx - r, cy - r, r * 2.0, r * 2.0];
                    instance.shape_bounds = instance.bounds;
                    output.push(DrawCommand::Analytic { instance });
                }
            }

            SceneNode::Image {
                src,
                x,
                y,
                w,
                h,
                fit,
                opacity: node_opacity,
            } => {
                if ![*x, *y, *w, *h, *node_opacity]
                    .iter()
                    .all(|value| value.is_finite())
                {
                    return None;
                }
                if *w <= 0.0 || *h <= 0.0 {
                    continue;
                }
                let mut instance =
                    GpuInstance::solid(Color::WHITE, opacity * *node_opacity, transform);
                instance.kind_data[0] = 5;
                instance.bounds = [*x, *y, *w, *h];
                instance.shape_bounds = instance.bounds;
                instance.params = [0.0, 0.0, 1.0, 1.0];
                output.push(DrawCommand::Image {
                    instance,
                    src: src.clone(),
                    fit: *fit,
                });
            }

            SceneNode::Video {
                src,
                time,
                looped,
                x,
                y,
                w,
                h,
                fit,
                opacity: node_opacity,
                interpolation,
                time_remap,
            } => {
                let time = time_remap.as_ref().map_or(*time, |curve| curve.eval(*time));
                if ![*x, *y, *w, *h, *node_opacity]
                    .iter()
                    .all(|value| value.is_finite())
                    || !time.is_finite()
                    || time < 0.0
                {
                    return None;
                }
                if *w <= 0.0 || *h <= 0.0 {
                    continue;
                }
                let mut instance =
                    GpuInstance::solid(Color::WHITE, opacity * *node_opacity, transform);
                instance.kind_data[0] = 5;
                instance.bounds = [*x, *y, *w, *h];
                instance.shape_bounds = instance.bounds;
                instance.params = [0.0, 0.0, 1.0, 1.0];
                output.push(DrawCommand::Video {
                    instance,
                    src: src.clone(),
                    time,
                    looped: *looped,
                    interpolation: *interpolation,
                    fit: *fit,
                });
            }

            SceneNode::Lottie {
                src,
                time,
                x,
                y,
                w,
                h,
                playback_rate,
                loop_behavior,
                opacity: node_opacity,
            } => {
                if ![*x, *y, *w, *h, *playback_rate, *node_opacity]
                    .iter()
                    .all(|value| value.is_finite())
                    || !time.is_finite()
                {
                    return None;
                }
                if *w <= 0.0 || *h <= 0.0 {
                    continue;
                }
                let playback_time = *time * f64::from(*playback_rate);
                let target_w = w.round().max(1.0) as u32;
                let target_h = h.round().max(1.0) as u32;
                let t_start = std::time::Instant::now();
                let image = font
                    .lottie_frame(src, playback_time, target_w, target_h, *loop_behavior)
                    .ok()?;
                *asset_decode_ns += t_start.elapsed().as_nanos() as u64;
                let mut instance =
                    GpuInstance::solid(Color::WHITE, opacity * *node_opacity, transform);
                instance.kind_data[0] = 5;
                instance.bounds = [*x, *y, *w, *h];
                instance.shape_bounds = instance.bounds;
                instance.params = [0.0, 0.0, 1.0, 1.0];
                let key = format!(
                    "lottie:{src}:{playback_time:.9}:{loop_behavior:?}:{target_w}x{target_h}"
                );
                output.push(DrawCommand::Lottie {
                    instance,
                    key,
                    image,
                });
            }

            SceneNode::Gif {
                src,
                time,
                x,
                y,
                w,
                h,
                playback_rate,
                loop_behavior,
                fit,
                opacity: node_opacity,
            } => {
                if ![*x, *y, *w, *h, *node_opacity, *playback_rate]
                    .iter()
                    .all(|value| value.is_finite())
                    || !time.is_finite()
                {
                    return None;
                }
                if *w <= 0.0 || *h <= 0.0 {
                    continue;
                }
                let playback_time = *time * f64::from(*playback_rate);
                let t_start = std::time::Instant::now();
                let frame_res = font.gif_frame_with_index(src, playback_time, *loop_behavior);
                *asset_decode_ns += t_start.elapsed().as_nanos() as u64;
                // No frame, as after a GIF played once: the CPU draws nothing.
                let Some((frame_index, image)) = frame_res.ok()? else {
                    continue;
                };
                let mut instance =
                    GpuInstance::solid(Color::WHITE, opacity * *node_opacity, transform);
                instance.kind_data[0] = 5;
                instance.bounds = [*x, *y, *w, *h];
                instance.shape_bounds = instance.bounds;
                instance.params = [0.0, 0.0, 1.0, 1.0];
                let key = format!("gif:{src}:{frame_index}");
                output.push(DrawCommand::Gif {
                    instance,
                    key,
                    image,
                    fit: *fit,
                });
            }

            SceneNode::Text {
                x,
                y,
                content,
                font_size,
                color,
                font_sources,
                font_weight,
            } => {
                if ![*x, *y, *font_size].iter().all(|v| v.is_finite()) {
                    return None;
                }
                if content.is_empty() || *font_size <= 0.0 {
                    continue;
                }
                if content.chars().any(crate::emoji::is_emoji_char) {
                    if !font.font_sources_readable(font_sources) {
                        return None;
                    }
                    let runs = crate::tiny_skia_backend::render_node::split_emoji_runs(
                        content,
                        (*x, *y),
                        *font_size,
                        *color,
                        *font_weight,
                        font_sources,
                    );
                    compile_nodes(
                        &runs,
                        transform,
                        opacity,
                        output,
                        font,
                        canvas,
                        path_mask,
                        asset_decode_ns,
                    )?;
                    continue;
                }
                let t_start = std::time::Instant::now();
                let rendered =
                    font.rasterize_text(content, *font_size, *font_weight, font_sources)?;
                *asset_decode_ns += t_start.elapsed().as_nanos() as u64;
                let mut instance = GpuInstance::solid(*color, opacity, transform);
                instance.kind_data[0] = 6;
                instance.bounds = [
                    *x,
                    *y - rendered.baseline as f32,
                    rendered.width as f32,
                    rendered.height as f32,
                ];
                instance.shape_bounds = instance.bounds;
                let key = format!(
                    "{}:{}:{}:{:?}",
                    content,
                    font_size.to_bits(),
                    font_weight,
                    font_sources
                );
                let entry = font.text_atlas_entry(&key)?;
                output.push(DrawCommand::Text { instance, entry });
            }

            SceneNode::Group {
                transform: group_transform,
                opacity: group_opacity,
                children,
            }
            | SceneNode::NullObject {
                transform: group_transform,
                opacity: group_opacity,
                children,
                ..
            } => {
                let next_transform = transform.pre_concat(group_transform.to_tiny_skia());
                if !next_transform.is_finite() || !group_opacity.is_finite() {
                    return None;
                }
                compile_nodes(
                    children,
                    next_transform,
                    opacity * group_opacity,
                    output,
                    font,
                    canvas,
                    path_mask,
                    asset_decode_ns,
                )?;
            }

            SceneNode::Layer {
                opacity: layer_opacity,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: Some(crate::scene::ClipRegion::Path { d }),
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters,
                shadow: None,
                children,
                ..
            } if path_mask.is_none()
                && gpu_layer_effects(filters, *layer_opacity).is_some()
                && gpu_path_mask_from_svg(d, transform, Color::WHITE).is_some() =>
            {
                let (filter_opacity, brightness, grayscale, contrast, saturation, invert, hue) =
                    gpu_layer_effects(filters, 1.0)?;
                let start = output.len();
                compile_nodes(
                    children,
                    transform,
                    crate::render_ir::layer_opacity(opacity, *layer_opacity) * filter_opacity,
                    output,
                    font,
                    canvas,
                    path_mask,
                    asset_decode_ns,
                )?;
                *path_mask = gpu_path_mask_from_svg(d, transform, Color::WHITE);
                for command in &mut output[start..] {
                    let instance = command.instance_mut();
                    instance.kind_data[3] = 1;
                    instance.brightness[0] *= brightness;
                    instance.grayscale[0] = 1.0 - (1.0 - instance.grayscale[0]) * (1.0 - grayscale);
                    instance.contrast[0] *= contrast;
                    instance.saturation[0] *= saturation;
                    instance.invert[0] = invert;
                    instance.hue[0] = hue;
                    if let Some(tint) = gpu_tint(filters) {
                        instance.tint = tint;
                    }
                    if let Some((primary, secondary)) = gpu_duotone(filters) {
                        instance.duotone_primary = primary;
                        instance.duotone_secondary = secondary;
                    }
                    if let Some((grading, grading_tint)) = gpu_color_grading(filters) {
                        instance.grading = grading;
                        instance.grading_tint = grading_tint;
                    }
                    if let Some(vignette) = gpu_vignette(filters) {
                        instance.vignette = vignette;
                    }
                }
            }

            SceneNode::Layer {
                opacity: layer_opacity,
                clip: None,
                mask: Some(mask_nodes),
                blend_mode,
                mask_mode,
                filters,
                shadow: None,
                children,
                ..
            } if path_mask.is_none()
                && mask_nodes.len() == 1
                && matches!(mask_nodes.first(), Some(SceneNode::Path { .. }))
                && (*mask_mode == crate::scene::MaskMode::Alpha
                    || *mask_mode == crate::scene::MaskMode::Luminance)
                && matches!(
                    blend_mode,
                    crate::scene::BlendMode::Normal | crate::scene::BlendMode::Multiply
                )
                && (matches!(blend_mode, crate::scene::BlendMode::Normal)
                    || gpu_blend_layer_filters_supported(filters))
                && gpu_blend_children_supported(children)
                && gpu_layer_effects(filters, *layer_opacity).is_some()
                && mask_nodes.first().is_some_and(|first| {
                    gpu_path_mask_from_node(first, transform, *mask_mode).is_some()
                }) =>
            {
                let (filter_opacity, brightness, grayscale, contrast, saturation, invert, hue) =
                    gpu_layer_effects(filters, 1.0)?;
                let first_mask = mask_nodes.first()?;
                let start = output.len();
                compile_nodes(
                    children,
                    transform,
                    crate::render_ir::layer_opacity(opacity, *layer_opacity) * filter_opacity,
                    output,
                    font,
                    canvas,
                    path_mask,
                    asset_decode_ns,
                )?;
                *path_mask = gpu_path_mask_from_node(first_mask, transform, *mask_mode);
                for command in &mut output[start..] {
                    let instance = command.instance_mut();
                    instance.kind_data[3] = 1;
                    instance.kind_data[2] = match blend_mode {
                        crate::scene::BlendMode::Multiply => 1,
                        crate::scene::BlendMode::Normal => 0,
                        _ => return None,
                    };
                    instance.brightness[0] *= brightness;
                    instance.grayscale[0] = 1.0 - (1.0 - instance.grayscale[0]) * (1.0 - grayscale);
                    instance.contrast[0] *= contrast;
                    instance.saturation[0] *= saturation;
                    instance.invert[0] = invert;
                    instance.hue[0] = hue;
                    if let Some(tint) = gpu_tint(filters) {
                        instance.tint = tint;
                    }
                    if let Some((primary, secondary)) = gpu_duotone(filters) {
                        instance.duotone_primary = primary;
                        instance.duotone_secondary = secondary;
                    }
                    if let Some((grading, grading_tint)) = gpu_color_grading(filters) {
                        instance.grading = grading;
                        instance.grading_tint = grading_tint;
                    }
                    if let Some(vignette) = gpu_vignette(filters) {
                        instance.vignette = vignette;
                    }
                }
            }

            // A layer with no offscreen-only effect is semantically just a
            // group of GPU instances. Keep opacity and brightness filters on
            // the GPU while preserving child order; complex layers still take
            // the fallback path below so their compositing semantics remain exact.
            SceneNode::Layer {
                opacity: layer_opacity,
                blend_mode,
                clip,
                mask,
                mask_mode,
                filters,
                shadow: None,
                children,
                ..
            } if gpu_layer_effects(filters, *layer_opacity).is_some()
                && crate::render_ir::gpu_blend_mode_code(*blend_mode).is_some()
                && ((matches!(blend_mode, crate::scene::BlendMode::Normal)
                    && (*layer_opacity >= 1.0
                        || gpu_normal_texture_layer_supported(children, transform)
                        || gpu_blend_children_supported(children)))
                    || (!matches!(blend_mode, crate::scene::BlendMode::Normal)
                        && gpu_blend_layer_filters_supported(filters)
                        && gpu_blend_children_supported(children)))
                && (*mask_mode == crate::scene::MaskMode::Alpha
                    || *mask_mode == crate::scene::MaskMode::Luminance)
                && clip
                    .as_ref()
                    .is_none_or(|c| gpu_clip_mask_info(c, transform).is_some())
                && (mask.is_none()
                    || gpu_mask_shapes(mask.as_deref().unwrap_or(&[]), transform, *mask_mode)
                        .is_some()) =>
            {
                let (filter_opacity, brightness, grayscale, contrast, saturation, invert, hue) =
                    gpu_layer_effects(filters, 1.0)?;
                let mask_info = mask
                    .as_deref()
                    .and_then(|nodes| gpu_mask_shapes(nodes, transform, *mask_mode));
                let mask_info = match (
                    mask_info,
                    clip.as_ref()
                        .and_then(|value| gpu_clip_mask_info(value, transform)),
                ) {
                    (Some(mask_info), Some(clip_info)) => merge_gpu_mask_info(mask_info, clip_info),
                    (Some(mask_info), None) => Some(mask_info),
                    (None, Some(clip_info)) => Some(clip_info),
                    (None, None) => None,
                };
                let start = output.len();
                compile_nodes(
                    children,
                    transform,
                    crate::render_ir::layer_opacity(opacity, *layer_opacity) * filter_opacity,
                    output,
                    font,
                    canvas,
                    path_mask,
                    asset_decode_ns,
                )?;
                let blend_code = crate::render_ir::gpu_blend_mode_code(*blend_mode).unwrap_or(0);
                for command in &mut output[start..] {
                    let instance = command.instance_mut();
                    instance.kind_data[2] = blend_code;
                    instance.brightness[0] *= brightness;
                    instance.grayscale[0] = 1.0 - (1.0 - instance.grayscale[0]) * (1.0 - grayscale);
                    instance.contrast[0] *= contrast;
                    instance.saturation[0] *= saturation;
                    instance.invert[0] = invert;
                    instance.hue[0] = hue;
                    if let Some(tint) = gpu_tint(filters) {
                        instance.tint = tint;
                    }
                    if let Some((primary, secondary)) = gpu_duotone(filters) {
                        instance.duotone_primary = primary;
                        instance.duotone_secondary = secondary;
                    }
                    if let Some((grading, grading_tint)) = gpu_color_grading(filters) {
                        instance.grading = grading;
                        instance.grading_tint = grading_tint;
                    }
                    if let Some(vignette) = gpu_vignette(filters) {
                        instance.vignette = vignette;
                    }
                    if let Some(mask_info) = mask_info {
                        apply_gpu_mask_info(instance, mask_info);
                    }
                }
            }

            SceneNode::Layer {
                opacity: layer_opacity,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: Some(clip),
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters,
                shadow: None,
                children,
                ..
            } if gpu_layer_effects(filters, *layer_opacity).is_some()
                && gpu_clip_mask_info(clip, transform).is_some() =>
            {
                let (filter_opacity, brightness, grayscale, contrast, saturation, invert, hue) =
                    gpu_layer_effects(filters, 1.0)?;
                let mask_info = gpu_clip_mask_info(clip, transform);
                let start = output.len();
                compile_nodes(
                    children,
                    transform,
                    crate::render_ir::layer_opacity(opacity, *layer_opacity) * filter_opacity,
                    output,
                    font,
                    canvas,
                    path_mask,
                    asset_decode_ns,
                )?;
                for command in &mut output[start..] {
                    let instance = command.instance_mut();
                    instance.brightness[0] *= brightness;
                    instance.grayscale[0] = 1.0 - (1.0 - instance.grayscale[0]) * (1.0 - grayscale);
                    instance.contrast[0] *= contrast;
                    instance.saturation[0] *= saturation;
                    instance.invert[0] = invert;
                    instance.hue[0] = hue;
                    if let Some(tint) = gpu_tint(filters) {
                        instance.tint = tint;
                    }
                    if let Some((primary, secondary)) = gpu_duotone(filters) {
                        instance.duotone_primary = primary;
                        instance.duotone_secondary = secondary;
                    }
                    if let Some((grading, grading_tint)) = gpu_color_grading(filters) {
                        instance.grading = grading;
                        instance.grading_tint = grading_tint;
                    }
                    if let Some(vignette) = gpu_vignette(filters) {
                        instance.vignette = vignette;
                    }
                    if let Some(mask_info) = mask_info {
                        apply_gpu_mask_info(instance, mask_info);
                    }
                }
            }

            SceneNode::Emoji {
                emoji,
                x,
                y,
                size,
                opacity: node_opacity,
            } => {
                if ![*x, *y, *size, *node_opacity]
                    .iter()
                    .all(|value| value.is_finite())
                {
                    return None;
                }
                if *size <= 0.0 {
                    continue;
                }
                let size_px = size.round().clamp(8.0, 1024.0) as u32;
                let Some(image) = crate::emoji::render_emoji(emoji, size_px) else {
                    continue;
                };
                let mut instance =
                    GpuInstance::solid(Color::WHITE, opacity * *node_opacity, transform);
                instance.kind_data[0] = 5;
                instance.bounds = [*x, *y, *size, *size];
                instance.shape_bounds = instance.bounds;
                instance.params = [0.0, 0.0, 1.0, 1.0];
                output.push(DrawCommand::Emoji {
                    instance,
                    key: format!("emoji:{emoji}:{size_px}"),
                    image,
                });
            }

            SceneNode::AudioVisualizer {
                src,
                x,
                y,
                width,
                height,
                color,
                style,
                time,
                opacity: node_opacity,
            } => {
                if ![*x, *y, *width, *height, *node_opacity]
                    .iter()
                    .all(|value| value.is_finite())
                    || !time.is_finite()
                {
                    return None;
                }
                let combined_opacity = opacity * *node_opacity;
                if combined_opacity <= 0.0 || *width <= 0.0 || *height <= 0.0 {
                    continue;
                }
                // The CPU draws the outlines straight onto the canvas, fading
                // each, so the picture is drawn there too and placed as it is.
                let color = color.with_opacity(combined_opacity);
                let picture = font
                    .audio_visualizer_picture(
                        src, *x, *y, *width, *height, color, style, *time, transform, canvas,
                    )
                    .ok()?;
                let Some((left, top, image)) = picture else {
                    continue;
                };
                let mut instance = GpuInstance::solid(Color::WHITE, 1.0, Transform::identity());
                instance.kind_data[0] = 5;
                instance.bounds = [
                    left as f32,
                    top as f32,
                    image.width() as f32,
                    image.height() as f32,
                ];
                instance.shape_bounds = instance.bounds;
                instance.params = [0.0, 0.0, 1.0, 1.0];
                output.push(DrawCommand::AudioVisualizer {
                    instance,
                    key: format!(
                        "audio-visualizer:{src}:{time:?}:{color:?}:{style:?}:{:?}:{transform:?}:{canvas:?}",
                        [*x, *y, *width, *height]
                    ),
                    image: std::sync::Arc::new(image),
                });
            }

            SceneNode::AnimatedStroke {
                stroke,
                progress,
                color,
                opacity: node_opacity,
            } => {
                if !progress.is_finite() || !node_opacity.is_finite() {
                    return None;
                }
                let combined_opacity = opacity * *node_opacity;
                if combined_opacity <= 0.0 || *progress <= 0.0 || stroke.points.is_empty() {
                    continue;
                }
                let pts = crate::tiny_skia_backend::render_node::interpolate_stroke_progress(
                    &stroke.points,
                    *progress,
                );
                if pts.is_empty() {
                    continue;
                }
                let mut brush = stroke.brush.clone();
                if let Some(c) = color {
                    brush.color = [
                        c.r as f32 / 255.0,
                        c.g as f32 / 255.0,
                        c.b as f32 / 255.0,
                        c.a as f32 / 255.0,
                    ];
                }
                let mut surface =
                    rust_motion_raster::Surface::new(rust_motion_color::PixelFormat::RGBA8);
                let damage =
                    rust_motion_paint::render_stroke(&mut surface, &brush, &pts, None, false, 1.0);
                if damage.is_empty() {
                    continue;
                }
                let rw = damage.width();
                let rh = damage.height();
                if rw == 0 || rh == 0 {
                    continue;
                }
                let mut buf = vec![[0u8; 4]; rw as usize * rh as usize];
                surface.read_rgba8_into(damage, &mut buf);
                let mut raw = Vec::with_capacity(buf.len() * 4);
                for px in buf {
                    raw.extend_from_slice(&px);
                }
                let image = std::sync::Arc::new(image::RgbaImage::from_raw(rw, rh, raw)?);

                // Deterministic FNV-1a cache key covering stroke data, progress, and color override.
                let mut hash = 0xcbf29ce484222325u64;
                let mut mix = |bytes: &[u8]| {
                    for &b in bytes {
                        hash ^= u64::from(b);
                        hash = hash.wrapping_mul(0x100000001b3);
                    }
                };
                mix(&progress.clamp(0.0, 1.0).to_bits().to_le_bytes());
                if let Some(c) = color {
                    mix(&[1, c.r, c.g, c.b, c.a]);
                } else {
                    mix(&[0]);
                }
                let stroke_bytes = serde_json::to_vec(stroke).ok()?;
                mix(&stroke_bytes);

                let mut instance = GpuInstance::solid(Color::WHITE, combined_opacity, transform);
                instance.kind_data[0] = 5;
                instance.bounds = [damage.x0 as f32, damage.y0 as f32, rw as f32, rh as f32];
                instance.shape_bounds = instance.bounds;
                instance.params = [0.0, 0.0, 1.0, 1.0];
                output.push(DrawCommand::AnimatedStroke {
                    instance,
                    key: format!("animated-stroke:{hash:016x}:{rw}x{rh}"),
                    image,
                });
            }

            SceneNode::Scene3D {
                x,
                y,
                w,
                h,
                scene: scene3d,
                opacity: node_opacity,
            } => {
                if ![*x, *y, *w, *h, *node_opacity]
                    .iter()
                    .all(|v| v.is_finite())
                {
                    return None;
                }
                if *w <= 0.0 || *h <= 0.0 {
                    continue;
                }
                let combined_opacity = opacity * node_opacity;
                if combined_opacity <= 0.0 {
                    continue;
                }
                if let crate::scene3d::Scene3DBackground::Solid { color } = scene3d.background {
                    let mut bg = GpuInstance::solid(color, combined_opacity, transform);
                    bg.kind_data[0] = 0;
                    bg.bounds = [*x, *y, *w, *h];
                    bg.shape_bounds = bg.bounds;
                    output.push(DrawCommand::Analytic { instance: bg });
                }
                let items = scene3d.collect_render_items();
                let cam = &scene3d.camera;
                struct ProjectedFace {
                    depth: f32,
                    points: Vec<(f32, f32)>,
                    fill_color: Option<Color>,
                    stroke_color: Option<Color>,
                    stroke_width: f32,
                }
                let mut faces: Vec<ProjectedFace> = Vec::new();
                for item in items {
                    let mesh = item.geometry.to_mesh();
                    if mesh.vertices.is_empty() || mesh.faces.is_empty() {
                        continue;
                    }
                    let is_wireframe =
                        matches!(item.material, crate::scene3d::Material3D::Wireframe(_));
                    let wireframe_width = match item.material {
                        crate::scene3d::Material3D::Wireframe(wf) => wf.line_width,
                        _ => 1.0,
                    };
                    let is_double_sided = match item.material {
                        crate::scene3d::Material3D::Pbr(pbr) => pbr.double_sided,
                        _ => false,
                    };
                    let model_matrices: Vec<(crate::mesh3d::Mat4, Option<Color>)> =
                        if let Some(inst) = item.instancing {
                            inst.instances
                                .iter()
                                .map(|i| {
                                    let local_mat =
                                        crate::mesh3d::Mat4::from_translation_rotation_scale(
                                            i.position, i.rotation, i.scale,
                                        );
                                    (item.world_matrix * local_mat, i.color_override)
                                })
                                .collect()
                        } else {
                            vec![(item.world_matrix, None)]
                        };
                    for (model_mat, color_override) in model_matrices {
                        let base_color =
                            color_override.unwrap_or_else(|| item.material.base_color());
                        let world_verts: Vec<crate::mesh3d::Vec3> = mesh
                            .vertices
                            .iter()
                            .map(|&v| model_mat.transform_point(v))
                            .collect();
                        let screen_coords: Vec<Option<(f32, f32, f32)>> = world_verts
                            .iter()
                            .map(|&wv| {
                                cam.project_point(wv, *w, *h)
                                    .map(|(sx, sy, d)| (*x + sx, *y + sy, d))
                            })
                            .collect();
                        for face in &mesh.faces {
                            if face.len() < 3 {
                                continue;
                            }
                            let mut pts = Vec::with_capacity(face.len());
                            let mut avg_depth = 0.0_f32;
                            let mut clipped = false;
                            for &idx in face {
                                match screen_coords.get(idx).copied().flatten() {
                                    Some((sx, sy, depth)) => {
                                        pts.push((sx, sy));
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
                            let v0 = world_verts[face[0]];
                            let v1 = world_verts[face[1]];
                            let v2 = world_verts[face[2]];
                            let e1 =
                                crate::mesh3d::Vec3::new(v1.x - v0.x, v1.y - v0.y, v1.z - v0.z);
                            let e2 =
                                crate::mesh3d::Vec3::new(v2.x - v0.x, v2.y - v0.y, v2.z - v0.z);
                            let normal = e1.cross(e2).normalize();
                            let to_cam = crate::mesh3d::Vec3::new(
                                cam.position.x - v0.x,
                                cam.position.y - v0.y,
                                cam.position.z - v0.z,
                            )
                            .normalize();
                            if !is_wireframe && !is_double_sided && normal.dot(to_cam) <= 0.0 {
                                continue;
                            }
                            let shaded = crate::scene3d::software_render::evaluate_face_color(
                                base_color,
                                normal,
                                v0,
                                &scene3d.lights,
                            );
                            if is_wireframe {
                                faces.push(ProjectedFace {
                                    depth: avg_depth,
                                    points: pts,
                                    fill_color: None,
                                    stroke_color: Some(shaded),
                                    stroke_width: wireframe_width,
                                });
                            } else {
                                faces.push(ProjectedFace {
                                    depth: avg_depth,
                                    points: pts,
                                    fill_color: Some(shaded),
                                    stroke_color: Some(Color::rgba(0, 0, 0, 30)),
                                    stroke_width: 0.5,
                                });
                            }
                        }
                    }
                }
                faces.sort_by(|a, b| b.depth.total_cmp(&a.depth));
                let stroke_res = transform
                    .get_scale()
                    .0
                    .max(transform.get_scale().1)
                    .max(1.0);
                for face in faces {
                    if let Some(fill) = face.fill_color {
                        let mut vertices = Vec::with_capacity(face.points.len());
                        let mut indices = Vec::with_capacity((face.points.len() - 2) * 3);
                        for &(px, py) in &face.points {
                            vertices.push(GpuVertex { position: [px, py] });
                        }
                        for i in 1..face.points.len() - 1 {
                            indices.push(0);
                            indices.push(i as u32);
                            indices.push((i + 1) as u32);
                        }
                        output.push(DrawCommand::Mesh {
                            instance: GpuInstance::solid(fill, combined_opacity, transform),
                            vertices,
                            indices,
                        });
                    }
                    if let Some(stroke_col) = face.stroke_color.filter(|_| face.stroke_width > 0.0)
                    {
                        let mut pb = tiny_skia::PathBuilder::new();
                        for (i, &(px, py)) in face.points.iter().enumerate() {
                            if i == 0 {
                                pb.move_to(px, py);
                            } else {
                                pb.line_to(px, py);
                            }
                        }
                        pb.close();
                        if let Some(path) = pb.finish() {
                            if let Some(stroked) = path.stroke(
                                &Stroke {
                                    width: face.stroke_width,
                                    ..Default::default()
                                },
                                stroke_res,
                            ) {
                                if let Some(cmd) =
                                    mesh_command(&stroked, stroke_col, combined_opacity, transform)
                                {
                                    output.push(cmd);
                                }
                            }
                        }
                    }
                }
            }

            SceneNode::Audio { .. } => {}
            SceneNode::Shader {
                x,
                y,
                w,
                h,
                source,
                time,
                params,
                opacity: node_opacity,
            } => {
                if ![*x, *y, *w, *h, *time, *node_opacity]
                    .iter()
                    .all(|value| value.is_finite())
                {
                    return None;
                }
                let combined_opacity = opacity * node_opacity;
                if combined_opacity <= 0.0 || *w <= 0.0 || *h <= 0.0 {
                    continue;
                }
                let mut instance = GpuInstance::solid(Color::WHITE, combined_opacity, transform);
                instance.kind_data[0] = 5;
                instance.bounds = [*x, *y, *w, *h];
                instance.shape_bounds = instance.bounds;
                instance.params = [0.0, 0.0, 1.0, 1.0];
                output.push(DrawCommand::Shader {
                    instance,
                    source: source.clone(),
                    time: *time,
                    params: *params,
                    size: (w.round().max(1.0) as u32, h.round().max(1.0) as u32),
                });
            }

            SceneNode::Layer { .. } => return None,
            _ => return None,
        }
    }
    Some(())
}
