//! Layers, groups and track mattes nested in any way, drawn as the CPU
//! reference draws them: a layer that composites gets a surface of its own, and
//! everything else is drawn straight onto the surface below it.

use super::*;
use crate::scene::{MaskMode, TrackMatteMode, Transform2D};

/// Whether the single-pass rasterizer draws `node` as the CPU reference does.
///
/// The rasterizer applies a layer's opacity, blend mode, clip and mask to each
/// instance it draws. That is the layer's effect only when nothing the layer
/// draws overlaps, and only for the shapes and masks it knows.
pub(super) fn inline_exact(node: &SceneNode) -> bool {
    inline(node, true, true)
}

/// `aligned`: no group above rotates, shears or stretches unevenly, so a
/// rectangle or circle mask keeps its shape. `opaque`: no group above fades,
/// which would isolate a layer as its own opacity does.
fn inline(node: &SceneNode, aligned: bool, opaque: bool) -> bool {
    match node {
        SceneNode::Group {
            transform,
            opacity,
            children,
        }
        | SceneNode::NullObject {
            transform,
            opacity,
            children,
            ..
        } => {
            let aligned =
                aligned && transform.rotate_deg == 0.0 && transform.scale_x == transform.scale_y;
            let opaque = opaque && *opacity == 1.0;
            children.iter().all(|child| inline(child, aligned, opaque))
        }
        SceneNode::Layer {
            opacity,
            blend_mode,
            clip,
            mask,
            mask_mode,
            filters,
            shadow,
            children,
        } => {
            // A layer's content is drawn at full opacity, then faded as a whole.
            if !children.iter().all(|child| inline(child, aligned, true)) {
                return false;
            }
            // The noise passes composite their surroundings themselves.
            if nodes_contain_fractal_noise(children) {
                return true;
            }
            let faded = !opaque
                || *opacity < 1.0
                || filters
                    .iter()
                    .any(|f| matches!(f, SceneFilter::Opacity { amount } if *amount < 1.0));
            let blended = *blend_mode != BlendMode::Normal;
            if !faded && !blended && clip.is_none() && mask.is_none() {
                return true;
            }
            let clip_inline = match clip {
                None => true,
                Some(ClipRegion::Rect { .. }) => aligned,
                Some(ClipRegion::Path { .. }) => !blended && mask.is_none(),
            };
            let mask_inline = match mask.as_deref() {
                // The raster pass reads the mode even without a mask.
                None => matches!(mask_mode, MaskMode::Alpha | MaskMode::Luminance),
                Some(
                    [SceneNode::Path {
                        fill,
                        stroke,
                        stroke_width,
                        ..
                    }],
                ) => {
                    // The path mask is either the fill or the outline.
                    (fill.is_some() && stroke.is_none() && *stroke_width == 0.0
                        || fill.is_none() && stroke.is_some() && *stroke_width > 0.0)
                        && matches!(blend_mode, BlendMode::Normal | BlendMode::Multiply)
                        && gpu_inline_blend_children(children)
                }
                Some(mask) => {
                    aligned
                        && (1..=4).contains(&mask.len())
                        && mask.iter().all(|node| is_mask_shape(node, *mask_mode))
                }
            };
            // The CPU reference clamps each opacity in the content before the
            // layer fades it; one instance has only the product.
            if faded && !children.iter().all(at_most_opaque) {
                return false;
            }
            let drawable = (!faded && !blended)
                || gpu_inline_blend_children(children)
                || (!blended
                    && gpu_normal_texture_layer_supported(children, Transform::identity()));
            shadow.is_none() && clip_inline && mask_inline && drawable && single_coverage(children)
        }
        _ => true,
    }
}

/// Whether no opacity in `node` is above one.
fn at_most_opaque(node: &SceneNode) -> bool {
    match node {
        SceneNode::Group {
            opacity, children, ..
        }
        | SceneNode::NullObject {
            opacity, children, ..
        }
        | SceneNode::Layer {
            opacity, children, ..
        } => *opacity <= 1.0 && children.iter().all(at_most_opaque),
        SceneNode::Path { opacity, .. }
        | SceneNode::VectorShape { opacity, .. }
        | SceneNode::Image { opacity, .. }
        | SceneNode::Video { opacity, .. }
        | SceneNode::Gif { opacity, .. }
        | SceneNode::Lottie { opacity, .. }
        | SceneNode::Emoji { opacity, .. }
        | SceneNode::AudioVisualizer { opacity, .. }
        | SceneNode::AnimatedStroke { opacity, .. }
        | SceneNode::Scene3D { opacity, .. }
        | SceneNode::FractalNoise { opacity, .. }
        | SceneNode::Shader { opacity, .. } => *opacity <= 1.0,
        _ => true,
    }
}

/// Whether the rasterizer reads `node` as a mask shape.
fn is_mask_shape(node: &SceneNode, mode: MaskMode) -> bool {
    let grey = |fill: &Color| fill.r == fill.g && fill.g == fill.b;
    match (node, mode) {
        (
            SceneNode::Rect {
                fill, stroke: None, ..
            }
            | SceneNode::Circle {
                fill, stroke: None, ..
            },
            MaskMode::Luminance,
        ) => grey(fill),
        (
            SceneNode::Rect { stroke: None, .. } | SceneNode::Circle { stroke: None, .. },
            MaskMode::Alpha,
        ) => true,
        (
            SceneNode::LinearGradient { stops, .. } | SceneNode::RadialGradient { stops, .. },
            MaskMode::Alpha | MaskMode::Luminance,
        ) => (2..=4).contains(&stops.len()),
        _ => false,
    }
}

/// How many path clips and path masks `nodes` use. One raster pass holds one.
pub(super) fn path_masks(nodes: &[SceneNode]) -> usize {
    nodes
        .iter()
        .map(|node| match node {
            SceneNode::Group { children, .. } | SceneNode::NullObject { children, .. } => {
                path_masks(children)
            }
            SceneNode::Layer {
                clip,
                mask,
                children,
                ..
            } => {
                let clipped = matches!(clip, Some(ClipRegion::Path { .. }));
                let masked = mask
                    .as_deref()
                    .is_some_and(|mask| mask.iter().any(|n| matches!(n, SceneNode::Path { .. })));
                usize::from(clipped) + usize::from(masked) + path_masks(children)
            }
            _ => 0,
        })
        .sum()
}

/// Whether no pixel is painted twice by `nodes`.
fn single_coverage(nodes: &[SceneNode]) -> bool {
    match nodes {
        [] => true,
        [SceneNode::Group { children, .. } | SceneNode::NullObject { children, .. }] => {
            single_coverage(children)
        }
        [SceneNode::Layer { .. } | SceneNode::TrackMatte { .. }] => false,
        [SceneNode::Path { fill, stroke, .. }] => fill.is_none() || stroke.is_none(),
        [_] => true,
        many => {
            let Some(boxes) = many.iter().map(ink_box).collect::<Option<Vec<_>>>() else {
                return false;
            };
            boxes.iter().enumerate().all(|(index, a)| {
                boxes[index + 1..]
                    .iter()
                    .all(|b| a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1])
            })
        }
    }
}

/// The corners of the box `node` paints in, when its geometry alone gives it.
fn ink_box(node: &SceneNode) -> Option<[f32; 4]> {
    let spread = |stroke: &Option<Color>, width: f32| stroke.map_or(0.0, |_| width.max(0.0) * 0.5);
    let (x, y, w, h, pad) = match node {
        SceneNode::Rect {
            x,
            y,
            w,
            h,
            stroke,
            stroke_width,
            ..
        } => (*x, *y, *w, *h, spread(stroke, *stroke_width)),
        SceneNode::Circle {
            cx,
            cy,
            r,
            stroke,
            stroke_width,
            ..
        } => (
            cx - r,
            cy - r,
            r * 2.0,
            r * 2.0,
            spread(stroke, *stroke_width),
        ),
        SceneNode::LinearGradient { x, y, w, h, .. }
        | SceneNode::Image { x, y, w, h, .. }
        | SceneNode::Video { x, y, w, h, .. }
        | SceneNode::Lottie { x, y, w, h, .. } => (*x, *y, *w, *h, 0.0),
        SceneNode::RadialGradient { cx, cy, r, .. } => (cx - r, cy - r, r * 2.0, r * 2.0, 0.0),
        _ => return None,
    };
    Some([x - pad, y - pad, x + w + pad, y + h + pad])
}

/// Whether [`Tree::draw`] draws `node` as the CPU reference does.
pub(super) fn supported(node: &SceneNode, opts: &LowerOptions) -> bool {
    let all = |nodes: &[SceneNode]| nodes.iter().all(|node| supported(node, opts));
    if !opts.capabilities.contains(
        CapabilityFlags::COMPUTE_PASS
            .union(CapabilityFlags::EXTENDED_KERNELS)
            .union(CapabilityFlags::OFFSCREEN_COMPOSITE),
    ) {
        return false;
    }
    match node {
        SceneNode::Group {
            transform,
            opacity,
            children,
        }
        | SceneNode::NullObject {
            transform,
            opacity,
            children,
            ..
        } => transform.to_tiny_skia().is_finite() && opacity.is_finite() && all(children),
        SceneNode::Layer {
            opacity,
            blend_mode,
            clip,
            mask,
            filters,
            shadow,
            children,
            ..
        } => {
            opacity.is_finite()
                && composite_mode(*blend_mode).is_some()
                && layer_filters(filters, opts).is_some()
                && shadow_parts(shadow.as_ref(), opts).is_some()
                && clip.as_ref().is_none_or(|c| clip_to_mask_node(c).is_some())
                && mask.as_deref().is_none_or(all)
                && all(children)
        }
        SceneNode::TrackMatte { target, matte, .. } => {
            supported(target, opts) && supported(matte, opts)
        }
        SceneNode::FractalNoise {
            x,
            y,
            w,
            h,
            opacity,
            ..
        } => {
            opts.capabilities
                .contains(CapabilityFlags::PROCEDURAL_NOISE)
                && [*x, *y, *w, *h, *opacity].iter().all(|v| v.is_finite())
        }
        SceneNode::Shader { .. } => false,
        leaf => required_capabilities_for_nodes(std::slice::from_ref(leaf))
            .missing(opts.capabilities)
            .is_empty(),
    }
}

/// The blend mode a layer composites with. The CPU reference composites a
/// Pass Through layer like a Normal one.
fn composite_mode(mode: BlendMode) -> Option<BlendMode> {
    match mode {
        BlendMode::PassThrough => Some(BlendMode::Normal),
        _ => gpu_blend_mode_code(mode).map(|_| mode),
    }
}

/// The opacity hoisted out of a layer's filters and the filters ready to run.
fn layer_filters(
    filters: &[SceneFilter],
    opts: &LowerOptions,
) -> Option<(f32, Vec<GpuLayerFilter>)> {
    let (opacity, mut filters) = parse_gpu_layer_filters(filters, opts)?;
    fill_color_params(&mut filters)?;
    Some((opacity, filters))
}

/// Whether `node` draws straight onto the surface below it, in one raster pass
/// with its neighbours.
fn is_flat(node: &SceneNode) -> bool {
    match node {
        SceneNode::Group { children, .. } | SceneNode::NullObject { children, .. } => {
            children.iter().all(is_flat)
        }
        SceneNode::Layer { .. } | SceneNode::TrackMatte { .. } => false,
        _ => true,
    }
}

/// `nodes` under the groups they are nested in, outermost first.
fn wrap(nodes: Vec<SceneNode>, groups: &[Transform2D], opacity: f32) -> Vec<SceneNode> {
    let inner = if opacity == 1.0 {
        nodes
    } else {
        vec![SceneNode::Group {
            transform: Transform2D::default(),
            opacity,
            children: nodes,
        }]
    };
    groups.iter().rev().fold(inner, |children, transform| {
        vec![SceneNode::Group {
            transform: *transform,
            opacity: 1.0,
            children,
        }]
    })
}

/// Emits the passes that draw a subtree.
pub(super) struct Tree<'a> {
    pub(super) graph: &'a mut RenderGraph,
    pub(super) opts: &'a LowerOptions,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) msaa: u32,
    pub(super) next_res_id: &'a mut u32,
    pub(super) next_pass_id: &'a mut u32,
}

impl Tree<'_> {
    /// Draws `nodes`, transformed by `groups` and faded by `opacity`, onto
    /// `target`, whose last writer is `after`. Returns the last pass.
    ///
    /// Every node must be [`supported`].
    pub(super) fn draw(
        &mut self,
        nodes: &[SceneNode],
        groups: &[Transform2D],
        opacity: f32,
        target: ResourceId,
        mut after: PassId,
    ) -> PassId {
        let mut flat = Vec::new();
        for node in nodes {
            if is_flat(node) {
                flat.push(node.clone());
                continue;
            }
            after = self.flush(&mut flat, groups, opacity, target, after);
            after = match node {
                SceneNode::Group {
                    transform,
                    opacity: own,
                    children,
                }
                | SceneNode::NullObject {
                    transform,
                    opacity: own,
                    children,
                    ..
                } => {
                    let mut inner = groups.to_vec();
                    inner.push(*transform);
                    self.draw(children, &inner, opacity * own, target, after)
                }
                SceneNode::TrackMatte {
                    target: subject,
                    matte,
                    mode,
                } => self.track_matte(subject, matte, *mode, groups, opacity, target, after),
                layer => self.layer(layer, groups, opacity, target, after),
            };
        }
        self.flush(&mut flat, groups, opacity, target, after)
    }

    fn flush(
        &mut self,
        flat: &mut Vec<SceneNode>,
        groups: &[Transform2D],
        opacity: f32,
        target: ResourceId,
        after: PassId,
    ) -> PassId {
        if flat.is_empty() || opacity <= 0.0 {
            flat.clear();
            return after;
        }
        let links: Vec<GroupLink> = groups
            .iter()
            .map(|transform| (*transform, 1.0))
            .chain((opacity != 1.0).then_some((Transform2D::default(), opacity)))
            .collect();
        emit_nodes_with_noise_into(
            self.graph,
            &std::mem::take(flat),
            &links,
            target,
            after,
            self.width,
            self.height,
            self.msaa,
            self.next_res_id,
            self.next_pass_id,
        )
    }

    /// A new transparent surface holding `nodes`, and its last pass.
    fn surface(
        &mut self,
        nodes: &[SceneNode],
        groups: &[Transform2D],
        opacity: f32,
        label: &str,
    ) -> (ResourceId, PassId) {
        let surface = self.graph.add_resource(color_output_desc(
            ResourceId(*self.next_res_id),
            label,
            self.width,
            self.height,
            self.msaa,
            ResourceLifetime::Transient,
            TextureUsage::SAMPLED,
        ));
        *self.next_res_id += 1;
        let cleared = emit_scene_into(
            self.graph,
            &[],
            &[],
            surface,
            label,
            self.width,
            self.height,
            self.msaa,
            self.next_res_id,
            self.next_pass_id,
        );
        (surface, self.draw(nodes, groups, opacity, surface, cleared))
    }

    fn effects(
        &mut self,
        effects: LayerEffects,
        content: (ResourceId, PassId),
        target: ResourceId,
        after: PassId,
    ) -> PassId {
        emit_layer_effects(
            self.graph,
            effects,
            content,
            target,
            Some(after),
            self.width,
            self.height,
            self.msaa,
            self.next_res_id,
            self.next_pass_id,
        )
    }

    fn layer(
        &mut self,
        node: &SceneNode,
        groups: &[Transform2D],
        inherited: f32,
        target: ResourceId,
        after: PassId,
    ) -> PassId {
        let SceneNode::Layer {
            opacity,
            blend_mode,
            clip,
            mask,
            mask_mode,
            filters,
            shadow,
            children,
        } = node
        else {
            return after;
        };
        let effective = layer_opacity(inherited, *opacity);
        if effective <= 0.0 {
            return after;
        }
        let plain = filters.is_empty()
            && shadow.is_none()
            && clip.is_none()
            && mask.is_none()
            && *blend_mode == BlendMode::Normal
            && inherited == 1.0
            && *opacity == 1.0;
        if plain {
            return self.draw(children, groups, 1.0, target, after);
        }
        // `supported` has checked that all of these exist.
        let (Some(blend_mode), Some((filter_opacity, filters)), Some(shadow)) = (
            composite_mode(*blend_mode),
            layer_filters(filters, self.opts),
            shadow_parts(shadow.as_ref(), self.opts),
        ) else {
            return after;
        };
        let clip = match clip.as_ref().map(clip_to_mask_node) {
            None => None,
            Some(Some(ClipMaskNode::Node(node))) => wrap(vec![*node], groups, 1.0).pop(),
            Some(Some(ClipMaskNode::Empty) | None) => return after,
        };
        let content = self.surface(children, groups, 1.0, "layer_content");
        let mask = mask.as_deref().map(|nodes| {
            let (surface, drawn) = self.surface(nodes, groups, 1.0, "layer_mask");
            (surface, drawn, mask_mode_code(*mask_mode))
        });
        let effects = LayerEffects {
            filters,
            clip,
            mask,
            shadow,
            opacity: effective * filter_opacity,
            blend_mode,
        };
        self.effects(effects, content, target, after)
    }

    #[allow(clippy::too_many_arguments)]
    fn track_matte(
        &mut self,
        subject: &SceneNode,
        matte: &SceneNode,
        mode: TrackMatteMode,
        groups: &[Transform2D],
        opacity: f32,
        target: ResourceId,
        after: PassId,
    ) -> PassId {
        if opacity <= 0.0 {
            return after;
        }
        let content = self.surface(
            std::slice::from_ref(subject),
            groups,
            opacity,
            "matte_target",
        );
        let (surface, drawn) =
            self.surface(std::slice::from_ref(matte), groups, 1.0, "track_matte");
        let effects = LayerEffects {
            filters: Vec::new(),
            clip: None,
            mask: Some((surface, drawn, matte_mode_code(mode))),
            shadow: None,
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
        };
        self.effects(effects, content, target, after)
    }
}
