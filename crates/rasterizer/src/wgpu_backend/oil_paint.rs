//! The passes of Oil Paint (`oil_paint.wgsl`).

use super::color::ColorPipelines;
use super::planes::{Passes, Plane, PlanePipelines};
use crate::render_ir::photo_ops::OIL_PAINT_REACH;
use rust_motion_algo::gauss_box_radii;

const ENTRIES: [&str; 7] = [
    "cs_premultiplied",
    "cs_box_rows",
    "cs_box_columns",
    "cs_tensor",
    "cs_tangent",
    "cs_strokes",
    "cs_finish",
];

pub(crate) fn pipelines(
    device: &wgpu::Device,
    cache: Option<&wgpu::PipelineCache>,
    layout: &wgpu::PipelineLayout,
    finish: &wgpu::PipelineLayout,
) -> PlanePipelines {
    let source = include_str!("oil_paint.wgsl");
    PlanePipelines::new(device, cache, layout, finish, source, &ENTRIES)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn encode(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    pipelines: &ColorPipelines,
    oil: &PlanePipelines,
    src_view: &wgpu::TextureView,
    dst_view: &wgpu::TextureView,
    [width, height]: [u32; 2],
    settings: &[f32],
) {
    let (Some(&clean), Some(&tensor)) = (settings.get(1), settings.get(2)) else {
        return;
    };
    // A canvas at the limit of texture sizes gets a narrower margin.
    let limit = device.limits().max_texture_dimension_2d;
    let margin = OIL_PAINT_REACH.min(limit.saturating_sub(width.max(height)) / 2);
    let domain = [width + 2 * margin, height + 2 * margin];
    let mut passes = Passes::new(device, encoder, pipelines, oil, [width, height], domain);
    // Every byte as the `f32` the CPU reads it as, after the settings.
    let mut all = settings.to_vec();
    all.extend((0..=255_u8).map(|byte| f32::from(byte) / 255.0));
    let settings = passes.buffer(&all);
    let [mut colour, mut field, mut scratch, strokes, spare] =
        std::array::from_fn(|_| passes.plane());
    passes.run(
        "cs_premultiplied",
        &pipelines.level_bind_group_layout,
        &settings,
        src_view,
        &spare.view,
        &colour.view,
        domain,
    );
    blur(&mut passes, clean, &mut colour, &mut scratch, &spare);
    passes.step("cs_tensor", &settings, &colour, &spare, &field);
    blur(&mut passes, tensor, &mut field, &mut scratch, &spare);
    passes.step("cs_tangent", &settings, &field, &spare, &scratch);
    passes.step("cs_strokes", &settings, &colour, &scratch, &strokes);
    passes.run(
        "cs_finish",
        &pipelines.sharpen_bind_group_layout,
        &settings,
        &strokes.view,
        src_view,
        dst_view,
        [width, height],
    );
}

/// The three box blurs along the rows and three along the columns that
/// `rust_motion_algo` takes for a Gaussian, each rounded to `f32` as it is
/// there. Below a sigma of 0.3 the plane stays as it is.
fn blur(
    passes: &mut Passes<'_>,
    sigma: f32,
    plane: &mut Plane,
    scratch: &mut Plane,
    unused: &Plane,
) {
    if sigma < 0.3 {
        return;
    }
    let radii = gauss_box_radii(sigma);
    for entry in ["cs_box_rows", "cs_box_columns"] {
        for radius in radii.into_iter().filter(|&radius| radius > 0) {
            let values = passes.buffer(&[radius as f32, 0.0]);
            passes.step(entry, &values, plane, unused, scratch);
            std::mem::swap(plane, scratch);
        }
    }
}
