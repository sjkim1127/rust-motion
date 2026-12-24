//! The passes of Reduce Noise (`reduce_noise.wgsl`).

use super::color::ColorPipelines;
use super::planes::{Passes, PlanePipelines};
use crate::render_ir::photo_ops::REDUCE_NOISE_REACH;
use rust_motion_algo::gauss_box_weights;

const ENTRIES: [&str; 11] = [
    "cs_planes",
    "cs_blur_rows",
    "cs_blur_columns",
    "cs_light_moments",
    "cs_light_model",
    "cs_light_apply",
    "cs_colour_moments",
    "cs_colour_products",
    "cs_colour_model",
    "cs_colour_apply",
    "cs_finish",
];

pub(crate) fn pipelines(
    device: &wgpu::Device,
    cache: Option<&wgpu::PipelineCache>,
    layout: &wgpu::PipelineLayout,
    finish: &wgpu::PipelineLayout,
) -> PlanePipelines {
    let source = include_str!("reduce_noise.wgsl");
    PlanePipelines::new(device, cache, layout, finish, source, &ENTRIES)
}

/// The weights of a box blur of `radius`.
fn box_weights(radius: f32) -> Vec<f32> {
    let width = 2 * radius.max(0.0) as usize + 1;
    vec![1.0 / width as f32; width]
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn encode(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    pipelines: &ColorPipelines,
    reduce: &PlanePipelines,
    src_view: &wgpu::TextureView,
    dst_view: &wgpu::TextureView,
    [width, height]: [u32; 2],
    settings: &[f32],
) {
    let [_, blend, _, radius, colour, _, colour_radius, sharpen, _] = *settings else {
        return;
    };
    // A canvas at the limit of texture sizes gets a narrower margin.
    let limit = device.limits().max_texture_dimension_2d;
    let margin = REDUCE_NOISE_REACH.min(limit.saturating_sub(width.max(height)) / 2);
    let mut passes = Passes::new(
        device,
        encoder,
        pipelines,
        reduce,
        [width, height],
        [width + 2 * margin, height + 2 * margin],
    );
    let settings = passes.buffer(settings);
    let [mut planes, mut next, a, b, scratch, spare] = std::array::from_fn(|_| passes.plane());
    let domain = passes.domain;
    let rows_layout = &pipelines.level_bind_group_layout;
    passes.run(
        "cs_planes",
        rows_layout,
        &settings,
        src_view,
        &spare.view,
        &planes.view,
        domain,
    );
    if blend > 0.0 {
        let weights = box_weights(radius);
        passes.step("cs_light_moments", &settings, &planes, &spare, &a);
        passes.blur(&weights, &a, &scratch, &spare);
        passes.step("cs_light_model", &settings, &a, &spare, &b);
        passes.blur(&weights, &b, &scratch, &spare);
        passes.step("cs_light_apply", &settings, &planes, &b, &next);
        std::mem::swap(&mut planes, &mut next);
    }
    if colour > 0.0 {
        let weights = box_weights(colour_radius);
        passes.step("cs_colour_moments", &settings, &planes, &spare, &a);
        passes.blur(&weights, &a, &scratch, &spare);
        passes.step("cs_colour_products", &settings, &planes, &spare, &b);
        passes.blur(&weights, &b, &scratch, &spare);
        passes.step("cs_colour_model", &settings, &a, &b, &next);
        passes.blur(&weights, &next, &scratch, &spare);
        passes.step("cs_colour_apply", &settings, &planes, &next, &a);
        planes = a;
    }
    if sharpen > 0.0 {
        passes.step("cs_light_moments", &settings, &planes, &spare, &next);
        passes.blur(&gauss_box_weights(1.0), &next, &scratch, &spare);
    }
    passes.run(
        "cs_finish",
        &pipelines.sharpen_bind_group_layout,
        &settings,
        &planes.view,
        &next.view,
        dst_view,
        [width, height],
    );
}
