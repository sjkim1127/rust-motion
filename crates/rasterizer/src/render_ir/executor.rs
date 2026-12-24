//! Narrow backend execution contract and CPU reference executor.
//!
//! Backends implement [`RenderExecutor`] against [`ExecutionPlan`] without
//! exposing graphics-API types in the Render IR.

use super::types::*;
use super::validate::{ExecutionPlan, GraphValidationError};
use crate::backend::{FrameConfig, RasterError};
use crate::scene::SceneNode;
use crate::tiny_skia_backend::color_blend::{composite_custom_psd_blend, tiny_skia_blend_mode};
use crate::tiny_skia_backend::{svgpath_to_tiny_skia, TinySkiaBackend};
use image::RgbaImage;
use std::collections::BTreeMap;
use thiserror::Error;
use tiny_skia::{FillRule, Paint, Pixmap, PixmapPaint, Transform};

/// Capabilities exposed by a [`RenderExecutor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExecutorCapabilities {
    pub(crate) backend_name: &'static str,
    pub(crate) flags: CapabilityFlags,
    pub(crate) max_texture_dimension_2d: u32,
    pub(crate) supported_formats: Vec<PixelFormat>,
    pub(crate) supports_msaa: bool,
    pub(crate) supports_timestamp_queries: bool,
}

/// Execution telemetry returned by [`RenderExecutor::execute_plan`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ExecutionReport {
    pub(crate) backend_name: &'static str,
    pub(crate) passes_executed: usize,
    pub(crate) gpu_passes: usize,
    pub(crate) compute_passes: usize,
    pub(crate) cpu_island_passes: usize,
    pub(crate) cpu_island_pixels: u64,
    pub(crate) cpu_island_upload_bytes: u64,
    pub(crate) transient_pool_slots: usize,
    pub(crate) peak_transient_bytes: u64,
    pub(crate) fallback_reasons: Vec<String>,
}

/// Explicit errors returned by [`RenderExecutor`].
#[derive(Error, Debug)]
pub(crate) enum ExecutionError {
    #[error("render graph validation failed: {0}")]
    Validation(#[from] GraphValidationError),
    #[error("backend '{backend}' lacks capabilities for pass {pass}: {missing:?}")]
    UnsupportedCapability {
        backend: &'static str,
        pass: PassId,
        missing: Vec<&'static str>,
    },
    #[error("failed to allocate resource {resource}: {reason}")]
    ResourceAllocation {
        resource: ResourceId,
        reason: String,
    },
    #[error("pass {pass} execution failed: {reason}")]
    SubmissionFailed { pass: PassId, reason: String },
    #[error("GPU device lost: {0}")]
    DeviceLost(String),
    #[error("render cancelled")]
    Cancelled,
    #[error(transparent)]
    Raster(#[from] RasterError),
}

impl From<ExecutionError> for RasterError {
    fn from(err: ExecutionError) -> Self {
        match err {
            ExecutionError::Raster(r) => r,
            ExecutionError::Cancelled => RasterError::Cancelled,
            ExecutionError::DeviceLost(msg) => RasterError::Init(format!("GPU device lost: {msg}")),
            other => RasterError::Scene(other.to_string()),
        }
    }
}

/// Narrow, backend-independent execution contract over compiled [`ExecutionPlan`]s.
pub(crate) trait RenderExecutor: Send + Sync {
    fn capabilities(&self) -> ExecutorCapabilities;

    fn execute_plan(
        &self,
        plan: &ExecutionPlan,
        config: &FrameConfig,
    ) -> Result<(RgbaImage, ExecutionReport), ExecutionError>;
}

/// Deterministic CPU reference executor backed by [`TinySkiaBackend`].
pub(crate) struct CpuReferenceExecutor<'a> {
    backend: &'a TinySkiaBackend,
}

impl<'a> CpuReferenceExecutor<'a> {
    pub(crate) fn new(backend: &'a TinySkiaBackend) -> Self {
        Self { backend }
    }
}

enum CpuSurface {
    Color(Pixmap),
    Mask(Vec<u8>, u32, u32),
}

impl<'a> RenderExecutor for CpuReferenceExecutor<'a> {
    fn capabilities(&self) -> ExecutorCapabilities {
        ExecutorCapabilities {
            backend_name: "cpu_reference",
            flags: CapabilityFlags::RASTER_2D_ANALYTIC
                .union(CapabilityFlags::RASTER_2D_MESH)
                .union(CapabilityFlags::RASTER_2D_IMAGE)
                .union(CapabilityFlags::RASTER_2D_TEXT)
                .union(CapabilityFlags::BLEND_BASIC)
                .union(CapabilityFlags::BLEND_EXTENDED)
                .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
                .union(CapabilityFlags::PATH_MASK)
                .union(CapabilityFlags::SHADER_PASS)
                .union(CapabilityFlags::COMPUTE_PASS)
                .union(CapabilityFlags::EXTENDED_KERNELS)
                .union(CapabilityFlags::COPY_OP)
                .union(CapabilityFlags::CPU_ISLAND)
                .union(CapabilityFlags::RASTER_EXTENDED)
                .union(CapabilityFlags::PROCEDURAL_NOISE),
            max_texture_dimension_2d: u32::MAX,
            supported_formats: vec![
                PixelFormat::Rgba8Unorm,
                PixelFormat::Rgba8UnormSrgb,
                PixelFormat::R8Unorm,
            ],
            supports_msaa: false,
            supports_timestamp_queries: false,
        }
    }

    fn execute_plan(
        &self,
        plan: &ExecutionPlan,
        config: &FrameConfig,
    ) -> Result<(RgbaImage, ExecutionReport), ExecutionError> {
        let caps = self.capabilities();
        if let Err(GraphValidationError::MissingCapabilities { pass, missing }) =
            plan.check_capabilities(caps.flags)
        {
            return Err(ExecutionError::UnsupportedCapability {
                backend: caps.backend_name,
                pass,
                missing,
            });
        }

        let mut surfaces: BTreeMap<ResourceId, CpuSurface> = BTreeMap::new();
        for res in &plan.graph.resources {
            let surface = if res.format.is_mask() {
                let len = (res.width as usize)
                    .checked_mul(res.height as usize)
                    .ok_or_else(|| ExecutionError::ResourceAllocation {
                        resource: res.id,
                        reason: "mask buffer size overflow".into(),
                    })?;
                CpuSurface::Mask(vec![0u8; len], res.width, res.height)
            } else {
                let pixmap = Pixmap::new(res.width, res.height).ok_or_else(|| {
                    ExecutionError::ResourceAllocation {
                        resource: res.id,
                        reason: format!("invalid pixmap dimensions {}x{}", res.width, res.height),
                    }
                })?;
                CpuSurface::Color(pixmap)
            };
            surfaces.insert(res.id, surface);
        }

        let mut report = ExecutionReport {
            backend_name: caps.backend_name,
            passes_executed: 0,
            gpu_passes: 0,
            compute_passes: 0,
            cpu_island_passes: 0,
            cpu_island_pixels: 0,
            cpu_island_upload_bytes: 0,
            transient_pool_slots: plan.transient_pool_slots,
            peak_transient_bytes: plan.peak_transient_bytes,
            fallback_reasons: Vec::new(),
        };

        for &pid in &plan.pass_order {
            let pass = plan
                .graph
                .pass(pid)
                .expect("scheduled pass must exist in graph");
            let dst_id = pass.writes[0];

            match &pass.op {
                PassOp::PathMask { path_d, transform } => {
                    let path = svgpath_to_tiny_skia(path_d).ok_or_else(|| {
                        ExecutionError::SubmissionFailed {
                            pass: pid,
                            reason: "invalid SVG path in PathMask".into(),
                        }
                    })?;
                    let (w, h) = match surfaces.get(&dst_id) {
                        Some(CpuSurface::Mask(_, w, h)) => (*w, *h),
                        _ => {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "PathMask destination is not an R8 mask surface".into(),
                            })
                        }
                    };
                    let mut tmp =
                        Pixmap::new(w, h).ok_or_else(|| ExecutionError::ResourceAllocation {
                            resource: dst_id,
                            reason: "failed to allocate temporary mask pixmap".into(),
                        })?;
                    let mut paint = Paint::default();
                    paint.set_color(tiny_skia::Color::WHITE);
                    paint.anti_alias = true;
                    tmp.fill_path(
                        &path,
                        &paint,
                        FillRule::Winding,
                        transform.to_tiny_skia(),
                        None,
                    );
                    let mask_bytes = match surfaces.get_mut(&dst_id) {
                        Some(CpuSurface::Mask(bytes, _, _)) => bytes,
                        _ => unreachable!(),
                    };
                    for (dst_alpha, src_px) in mask_bytes.iter_mut().zip(tmp.data().chunks_exact(4))
                    {
                        *dst_alpha = src_px[3];
                    }
                }

                PassOp::Raster2D {
                    scene,
                    clear,
                    path_mask,
                } => {
                    let mask_snapshot = path_mask.and_then(|mid| match surfaces.get(&mid) {
                        Some(CpuSurface::Mask(bytes, w, h)) => Some((bytes.clone(), *w, *h)),
                        _ => None,
                    });

                    let dst = match surfaces.get_mut(&dst_id) {
                        Some(CpuSurface::Color(p)) => p,
                        _ => {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Raster2D destination is not a color surface".into(),
                            })
                        }
                    };

                    if let Some((mask_bytes, mw, mh)) = mask_snapshot {
                        if mw != dst.width() || mh != dst.height() {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "path mask dimensions do not match target".into(),
                            });
                        }
                        if let ClearOp::Clear(c) = clear {
                            dst.fill(c.to_tiny_skia_color());
                        }
                        let mut layer_pm =
                            Pixmap::new(dst.width(), dst.height()).ok_or_else(|| {
                                ExecutionError::ResourceAllocation {
                                    resource: dst_id,
                                    reason: "failed to allocate masked raster layer".into(),
                                }
                            })?;
                        self.backend.render_nodes_into_pixmap(
                            &mut layer_pm,
                            &scene.nodes,
                            config.fps,
                        )?;
                        for (px, &m) in layer_pm
                            .data_mut()
                            .chunks_exact_mut(4)
                            .zip(mask_bytes.iter())
                        {
                            if m == 0 {
                                px.fill(0);
                            } else if m < 255 {
                                let factor = u16::from(m);
                                px[0] = ((u16::from(px[0]) * factor + 127) / 255) as u8;
                                px[1] = ((u16::from(px[1]) * factor + 127) / 255) as u8;
                                px[2] = ((u16::from(px[2]) * factor + 127) / 255) as u8;
                                px[3] = ((u16::from(px[3]) * factor + 127) / 255) as u8;
                            }
                        }
                        dst.draw_pixmap(
                            0,
                            0,
                            layer_pm.as_ref(),
                            &PixmapPaint::default(),
                            Transform::identity(),
                            None,
                        );
                    } else {
                        match clear {
                            ClearOp::Clear(c) => dst.fill(c.to_tiny_skia_color()),
                            ClearOp::Load | ClearOp::DontCare => {}
                        }
                        self.backend
                            .render_nodes_into_pixmap(dst, &scene.nodes, config.fps)?;
                    }
                }

                PassOp::Composite {
                    source,
                    opacity,
                    blend_mode,
                    region,
                } => {
                    let src_clone = match surfaces.get(source) {
                        Some(CpuSurface::Color(p)) => p.clone(),
                        _ => {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Composite source is not a color surface".into(),
                            })
                        }
                    };
                    let dst = match surfaces.get_mut(&dst_id) {
                        Some(CpuSurface::Color(p)) => p,
                        _ => {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Composite destination is not a color surface".into(),
                            })
                        }
                    };

                    let (dx, dy) = match region {
                        Some(r) => (r.x.round() as i32, r.y.round() as i32),
                        None => (0, 0),
                    };
                    if let Some(sk_mode) = tiny_skia_blend_mode(*blend_mode) {
                        let paint = PixmapPaint {
                            opacity: *opacity,
                            blend_mode: sk_mode,
                            quality: tiny_skia::FilterQuality::Bilinear,
                        };
                        dst.draw_pixmap(
                            dx,
                            dy,
                            src_clone.as_ref(),
                            &paint,
                            Transform::identity(),
                            None,
                        );
                    } else {
                        composite_custom_psd_blend(
                            dst,
                            &src_clone,
                            blend_mode.to_color_blend_mode(),
                            *opacity,
                            dx,
                            dy,
                        );
                    }
                }

                PassOp::Copy { source, dst_origin } => {
                    let src_data = match surfaces.get(source) {
                        Some(CpuSurface::Color(p)) => {
                            (p.width(), p.height(), p.data().to_vec(), false)
                        }
                        Some(CpuSurface::Mask(bytes, w, h)) => (*w, *h, bytes.clone(), true),
                        None => {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Copy source missing".into(),
                            })
                        }
                    };
                    let (sw, sh, bytes, is_mask) = src_data;
                    match surfaces.get_mut(&dst_id) {
                        Some(CpuSurface::Color(dst)) if !is_mask => {
                            let dw = dst.width();
                            let dst_data = dst.data_mut();
                            for row in 0..sh {
                                let dst_row = dst_origin[1] + row;
                                let dst_offset = ((dst_row * dw + dst_origin[0]) * 4) as usize;
                                let src_offset = (row * sw * 4) as usize;
                                let row_bytes = (sw * 4) as usize;
                                dst_data[dst_offset..dst_offset + row_bytes]
                                    .copy_from_slice(&bytes[src_offset..src_offset + row_bytes]);
                            }
                        }
                        Some(CpuSurface::Mask(dst_bytes, dw, _)) if is_mask => {
                            let dw = *dw;
                            for row in 0..sh {
                                let dst_row = dst_origin[1] + row;
                                let dst_offset = (dst_row * dw + dst_origin[0]) as usize;
                                let src_offset = (row * sw) as usize;
                                let row_bytes = sw as usize;
                                dst_bytes[dst_offset..dst_offset + row_bytes]
                                    .copy_from_slice(&bytes[src_offset..src_offset + row_bytes]);
                            }
                        }
                        _ => {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Copy resource kind mismatch".into(),
                            })
                        }
                    }
                }

                PassOp::Shader {
                    x,
                    y,
                    w,
                    h,
                    source,
                    time,
                    params,
                    opacity,
                    clear,
                } => {
                    let dst = match surfaces.get_mut(&dst_id) {
                        Some(CpuSurface::Color(p)) => p,
                        _ => {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Shader destination is not a color surface".into(),
                            })
                        }
                    };
                    if let ClearOp::Clear(c) = clear {
                        dst.fill(c.to_tiny_skia_color());
                    }
                    let node = SceneNode::Shader {
                        x: *x,
                        y: *y,
                        w: *w,
                        h: *h,
                        source: source.clone(),
                        time: *time,
                        params: *params,
                        opacity: *opacity,
                    };
                    self.backend.render_nodes_into_pixmap(
                        dst,
                        std::slice::from_ref(&node),
                        config.fps,
                    )?;
                }

                PassOp::FractalNoise {
                    config: noise,
                    origin,
                    size,
                    transform,
                } => {
                    let dst = match surfaces.get_mut(&dst_id) {
                        Some(CpuSurface::Color(p)) => p,
                        _ => {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "FractalNoise destination is not a color surface".into(),
                            })
                        }
                    };
                    if let Some([sx, ky, kx, sy, tx, ty]) = *transform {
                        dst.fill(tiny_skia::Color::TRANSPARENT);
                        let noise_pm = crate::vfx::generate_fractal_noise_pixmap(
                            size[0].max(1),
                            size[1].max(1),
                            noise,
                        );
                        dst.draw_pixmap(
                            0,
                            0,
                            noise_pm.as_ref(),
                            &PixmapPaint::default(),
                            Transform::from_row(sx, ky, kx, sy, tx, ty),
                            None,
                        );
                    } else {
                        let dst_w = dst.width();
                        crate::vfx::write_fractal_noise_window(
                            dst.data_mut(),
                            dst_w,
                            noise,
                            *origin,
                            *size,
                        );
                    }
                }

                PassOp::CpuIsland {
                    scene,
                    bounds,
                    reason,
                } => {
                    let island_nodes = if let Some(b) = bounds {
                        vec![SceneNode::Group {
                            transform: crate::scene::Transform2D::translate(-b.x, -b.y),
                            opacity: 1.0,
                            children: scene.nodes.clone(),
                        }]
                    } else {
                        scene.nodes.clone()
                    };
                    let dst = match surfaces.get_mut(&dst_id) {
                        Some(CpuSurface::Color(p)) => p,
                        _ => {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "CpuIsland destination is not a color surface".into(),
                            })
                        }
                    };
                    let target_w = dst.width();
                    let target_h = dst.height();
                    dst.fill(tiny_skia::Color::TRANSPARENT);
                    self.backend
                        .render_nodes_into_pixmap(dst, &island_nodes, config.fps)?;
                    report.cpu_island_passes += 1;
                    report.cpu_island_pixels += u64::from(target_w) * u64::from(target_h);
                    report.fallback_reasons.push(reason.clone());
                }

                PassOp::Compute { kernel, params, .. } => {
                    if !matches!(
                        kernel.as_str(),
                        KERNEL_SEPARABLE_BOX_BLUR_H
                            | KERNEL_SEPARABLE_BOX_BLUR_V
                            | KERNEL_COLOR_MATRIX
                            | KERNEL_LUT_3D
                            | KERNEL_RESAMPLE
                            | KERNEL_APPLY_MASK
                            | KERNEL_SHADOW_TINT
                            | KERNEL_CHROMATIC_ABERRATION
                            | KERNEL_DISTORT
                            | KERNEL_GAUSSIAN_BLUR
                            | KERNEL_SHARPEN_COMBINE
                            | KERNEL_SURFACE_BLUR
                            | KERNEL_RADIAL_BLUR
                            | KERNEL_MOTION_BLUR
                            | KERNEL_LENS_CORRECTION
                            | KERNEL_DISPLACEMENT_MAP
                            | KERNEL_OPTICAL_GLOW_EXTRACT
                            | KERNEL_OPTICAL_GLOW_ACC
                            | KERNEL_OPTICAL_GLOW_BLEND
                            | KERNEL_FILM_GRAIN
                            | KERNEL_HALATION_EXTRACT
                            | KERNEL_HALATION_BLUR
                            | KERNEL_HALATION_BLEND
                    ) {
                        return Err(ExecutionError::UnsupportedCapability {
                            backend: caps.backend_name,
                            pass: pid,
                            missing: vec!["compute_kernel"],
                        });
                    }
                    let src_id = pass.reads.first().copied().ok_or_else(|| {
                        ExecutionError::SubmissionFailed {
                            pass: pid,
                            reason: "Compute pass requires at least one read resource".into(),
                        }
                    })?;
                    let src_snapshot = match surfaces.get(&src_id) {
                        Some(CpuSurface::Color(p)) => (p.width(), p.height(), p.data().to_vec()),
                        _ => {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Compute source must be a color surface".into(),
                            })
                        }
                    };
                    let mask_snapshot = if matches!(
                        kernel.as_str(),
                        KERNEL_APPLY_MASK
                            | KERNEL_SHARPEN_COMBINE
                            | KERNEL_OPTICAL_GLOW_ACC
                            | KERNEL_OPTICAL_GLOW_BLEND
                            | KERNEL_HALATION_BLEND
                    ) {
                        let mask_id = pass.reads.get(1).copied().ok_or_else(|| {
                            ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: format!("{kernel} requires a second read resource"),
                            }
                        })?;
                        match surfaces.get(&mask_id) {
                            Some(CpuSurface::Color(p)) => {
                                Some((p.width(), p.height(), p.data().to_vec()))
                            }
                            _ => {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: format!(
                                        "{kernel} second input must be a color surface"
                                    ),
                                })
                            }
                        }
                    } else {
                        None
                    };
                    let dst = match surfaces.get_mut(&dst_id) {
                        Some(CpuSurface::Color(p)) => p,
                        _ => {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Compute destination must be a color surface".into(),
                            })
                        }
                    };
                    let (sw, sh, src_bytes) = src_snapshot;
                    let dw = dst.width();
                    let dh = dst.height();
                    if kernel != KERNEL_RESAMPLE && (sw != dw || sh != dh) {
                        return Err(ExecutionError::SubmissionFailed {
                            pass: pid,
                            reason: "Compute source and destination dimensions must match".into(),
                        });
                    }
                    let w = sw as usize;
                    let h = sh as usize;
                    let out = dst.data_mut();
                    match kernel.as_str() {
                        KERNEL_SEPARABLE_BOX_BLUR_H => {
                            let radius = params.first().copied().unwrap_or(0.0).max(0.0) as usize;
                            let edge_repeat = params.get(1).copied().unwrap_or(0.0) >= 0.5;
                            separable_box_blur_h_cpu(&src_bytes, out, w, h, radius, edge_repeat);
                        }
                        KERNEL_SEPARABLE_BOX_BLUR_V => {
                            let radius = params.first().copied().unwrap_or(0.0).max(0.0) as usize;
                            let edge_repeat = params.get(1).copied().unwrap_or(0.0) >= 0.5;
                            separable_box_blur_v_cpu(&src_bytes, out, w, h, radius, edge_repeat);
                        }
                        KERNEL_APPLY_MASK => {
                            let Some((mw, mh, mask_bytes)) = mask_snapshot else {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "apply_mask requires a mask read resource".into(),
                                });
                            };
                            if mw != dw || mh != dh {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "apply_mask mask dimensions must match destination"
                                        .into(),
                                });
                            }
                            let mode = params
                                .first()
                                .copied()
                                .unwrap_or(0.0)
                                .round()
                                .clamp(0.0, 3.0) as u32;
                            for ((dst_px, src_px), m_px) in out
                                .chunks_exact_mut(4)
                                .zip(src_bytes.chunks_exact(4))
                                .zip(mask_bytes.chunks_exact(4))
                            {
                                let factor = match mode {
                                    1 => 1.0 - f32::from(m_px[3]) / 255.0,
                                    2 => {
                                        (0.2126 * f32::from(m_px[0])
                                            + 0.7152 * f32::from(m_px[1])
                                            + 0.0722 * f32::from(m_px[2]))
                                            / 255.0
                                    }
                                    3 => {
                                        if m_px[3] == 0 {
                                            1.0
                                        } else {
                                            (0.2126 * (255.0 - f32::from(m_px[0]))
                                                + 0.7152 * (255.0 - f32::from(m_px[1]))
                                                + 0.0722 * (255.0 - f32::from(m_px[2])))
                                                / 255.0
                                        }
                                    }
                                    _ => f32::from(m_px[3]) / 255.0,
                                }
                                .clamp(0.0, 1.0);
                                for c in 0..4 {
                                    dst_px[c] =
                                        (f32::from(src_px[c]) * factor).round().clamp(0.0, 255.0)
                                            as u8;
                                }
                            }
                        }
                        KERNEL_SHADOW_TINT => {
                            let cr = params.first().copied().unwrap_or(0.0).clamp(0.0, 1.0);
                            let cg = params.get(1).copied().unwrap_or(0.0).clamp(0.0, 1.0);
                            let cb = params.get(2).copied().unwrap_or(0.0).clamp(0.0, 1.0);
                            let ca = params.get(3).copied().unwrap_or(1.0).clamp(0.0, 1.0);
                            for (dst_px, src_px) in
                                out.chunks_exact_mut(4).zip(src_bytes.chunks_exact(4))
                            {
                                let alpha = (f32::from(src_px[3]) * ca).floor().clamp(0.0, 255.0);
                                dst_px[0] = (cr * alpha).floor().clamp(0.0, 255.0) as u8;
                                dst_px[1] = (cg * alpha).floor().clamp(0.0, 255.0) as u8;
                                dst_px[2] = (cb * alpha).floor().clamp(0.0, 255.0) as u8;
                                dst_px[3] = alpha as u8;
                            }
                        }
                        KERNEL_CHROMATIC_ABERRATION => {
                            let dx = params.first().copied().unwrap_or(0.0);
                            let dy = params.get(1).copied().unwrap_or(0.0);
                            let wi = w as i32;
                            let hi = h as i32;
                            let sample_ch = |x: f32, y: f32, ch: usize| -> f32 {
                                if x < 0.0 || x > (wi - 1) as f32 || y < 0.0 || y > (hi - 1) as f32
                                {
                                    return 0.0;
                                }
                                let x0 = x.floor() as i32;
                                let y0 = y.floor() as i32;
                                let x1 = (x0 + 1).min(wi - 1);
                                let y1 = (y0 + 1).min(hi - 1);
                                let fx = x - x.floor();
                                let fy = y - y.floor();
                                let p00 = f32::from(src_bytes[((y0 * wi + x0) * 4) as usize + ch]);
                                let p10 = f32::from(src_bytes[((y0 * wi + x1) * 4) as usize + ch]);
                                let p01 = f32::from(src_bytes[((y1 * wi + x0) * 4) as usize + ch]);
                                let p11 = f32::from(src_bytes[((y1 * wi + x1) * 4) as usize + ch]);
                                let top = p00 * (1.0 - fx) + p10 * fx;
                                let bot = p01 * (1.0 - fx) + p11 * fx;
                                top * (1.0 - fy) + bot * fy
                            };
                            for y in 0..h {
                                for x in 0..w {
                                    let idx = (y * w + x) * 4;
                                    let fx = x as f32;
                                    let fy = y as f32;
                                    let a_r = sample_ch(fx - dx, fy - dy, 3);
                                    let a_g = f32::from(src_bytes[idx + 3]);
                                    let a_b = sample_ch(fx + dx, fy + dy, 3);
                                    let alpha = a_r.max(a_g).max(a_b);
                                    if alpha <= 0.0 {
                                        out[idx..idx + 4].fill(0);
                                        continue;
                                    }
                                    out[idx] =
                                        sample_ch(fx - dx, fy - dy, 0).round().clamp(0.0, alpha)
                                            as u8;
                                    out[idx + 1] =
                                        f32::from(src_bytes[idx + 1]).round().clamp(0.0, alpha)
                                            as u8;
                                    out[idx + 2] =
                                        sample_ch(fx + dx, fy + dy, 2).round().clamp(0.0, alpha)
                                            as u8;
                                    out[idx + 3] = alpha.round().clamp(0.0, 255.0) as u8;
                                }
                            }
                        }
                        KERNEL_GAUSSIAN_BLUR => {
                            let sigma = params.first().copied().unwrap_or(0.0).max(0.0);
                            let vertical = params.get(1).copied().unwrap_or(0.0) >= 0.5;
                            let radius = if sigma < 0.05 {
                                0i32
                            } else {
                                (sigma * 3.0).ceil().clamp(0.0, 128.0) as i32
                            };
                            if radius == 0 || sigma < 0.05 {
                                out.copy_from_slice(&src_bytes);
                            } else {
                                let inv_2s2 = 0.5 / (sigma * sigma);
                                let weights: Vec<f32> = (-radius..=radius)
                                    .map(|i| (-(i * i) as f32 * inv_2s2).exp())
                                    .collect();
                                let wsum: f32 = weights.iter().sum();
                                let inv_wsum = 1.0 / wsum.max(1e-6);
                                let wi = w as i32;
                                let hi = h as i32;
                                for y in 0..hi {
                                    for x in 0..wi {
                                        let mut acc = [0.0f32; 4];
                                        for (k, i) in (-radius..=radius).enumerate() {
                                            let (sx, sy) =
                                                if vertical { (x, y + i) } else { (x + i, y) };
                                            if sx >= 0 && sx < wi && sy >= 0 && sy < hi {
                                                let wt = weights[k];
                                                let si = ((sy * wi + sx) * 4) as usize;
                                                for c in 0..4 {
                                                    acc[c] += f32::from(src_bytes[si + c]) * wt;
                                                }
                                            }
                                        }
                                        let di = ((y * wi + x) * 4) as usize;
                                        for c in 0..4 {
                                            out[di + c] =
                                                (acc[c] * inv_wsum).round().clamp(0.0, 255.0) as u8;
                                        }
                                    }
                                }
                            }
                        }
                        KERNEL_DISTORT | KERNEL_SURFACE_BLUR => {
                            let Some(mut tmp) = Pixmap::from_vec(
                                src_bytes.clone(),
                                tiny_skia::IntSize::from_wh(sw, sh).ok_or_else(|| {
                                    ExecutionError::SubmissionFailed {
                                        pass: pid,
                                        reason: "invalid compute surface size".into(),
                                    }
                                })?,
                            ) else {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "failed to wrap compute surface".into(),
                                });
                            };
                            let filter_params = match kernel.as_str() {
                                KERNEL_DISTORT => {
                                    let mode =
                                        params.first().copied().unwrap_or(0.0).round() as u32;
                                    let p0 = params.get(1).copied().unwrap_or(0.0);
                                    let p1 = params.get(2).copied().unwrap_or(0.0);
                                    match mode {
                                        1 => rust_motion_algo::FilterParams::Pinch {
                                            amount: p0 * 100.0,
                                        },
                                        2 => rust_motion_algo::FilterParams::Spherize {
                                            amount: p0 * 100.0,
                                            mode: rust_motion_algo::SpherizeMode::Normal,
                                        },
                                        3 => {
                                            let size = if p1 <= 8.0 {
                                                rust_motion_algo::RippleSize::Small
                                            } else if p1 <= 16.0 {
                                                rust_motion_algo::RippleSize::Medium
                                            } else {
                                                rust_motion_algo::RippleSize::Large
                                            };
                                            rust_motion_algo::FilterParams::Ripple {
                                                amount: p0 * 800.0 / p1.max(1.0),
                                                size,
                                            }
                                        }
                                        _ => rust_motion_algo::FilterParams::Twirl {
                                            angle: p0.to_degrees(),
                                        },
                                    }
                                }
                                _ => {
                                    let radius = params.first().copied().unwrap_or(0.0).max(0.0);
                                    let threshold =
                                        params.get(1).copied().unwrap_or(1e-4) * 255.0 / 2.5;
                                    rust_motion_algo::FilterParams::SurfaceBlur {
                                        radius,
                                        threshold,
                                    }
                                }
                            };
                            crate::tiny_skia_backend::filters::apply_photo_filter(
                                &mut tmp,
                                &filter_params,
                            )?;
                            out.copy_from_slice(tmp.data());
                        }
                        KERNEL_SHARPEN_COMBINE => {
                            let Some((bw, bh, blur_bytes)) = mask_snapshot else {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "sharpen_combine requires a blurred input".into(),
                                });
                            };
                            if bw != dw || bh != dh {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "sharpen_combine dimensions must match".into(),
                                });
                            }
                            let mode = params.first().copied().unwrap_or(0.0).round() as u32;
                            let p0 = params.get(1).copied().unwrap_or(0.0);
                            let p1 = params.get(2).copied().unwrap_or(0.0);
                            for ((dst_px, o_px), b_px) in out
                                .chunks_exact_mut(4)
                                .zip(src_bytes.chunks_exact(4))
                                .zip(blur_bytes.chunks_exact(4))
                            {
                                let a = f32::from(o_px[3]) / 255.0;
                                if a <= 0.0 {
                                    dst_px.fill(0);
                                    continue;
                                }
                                let ba = f32::from(b_px[3]) / 255.0;
                                for c in 0..3 {
                                    let o = (f32::from(o_px[c]) / 255.0 / a).clamp(0.0, 1.0);
                                    let b = if ba > 0.0 {
                                        (f32::from(b_px[c]) / 255.0 / ba).clamp(0.0, 1.0)
                                    } else {
                                        0.0
                                    };
                                    let d = o - b;
                                    let val = match mode {
                                        1 => 0.5 + d,
                                        2 => o + p0 * d * (1.0 - p1 * (-(d.abs() * 40.0)).exp()),
                                        _ => {
                                            if d.abs() + 1e-6 >= p1 {
                                                o + p0 * d
                                            } else {
                                                o
                                            }
                                        }
                                    }
                                    .clamp(0.0, 1.0);
                                    dst_px[c] = (val * a * 255.0).round().clamp(0.0, 255.0) as u8;
                                }
                                dst_px[3] = o_px[3];
                            }
                        }
                        KERNEL_COLOR_MATRIX => {
                            if params.len() < 12 {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "color_matrix requires 12 matrix floats".into(),
                                });
                            }
                            for (dst_px, src_px) in
                                out.chunks_exact_mut(4).zip(src_bytes.chunks_exact(4))
                            {
                                let r = f32::from(src_px[0]);
                                let g = f32::from(src_px[1]);
                                let b = f32::from(src_px[2]);
                                let a = f32::from(src_px[3]);
                                dst_px[0] =
                                    (params[0] * r + params[1] * g + params[2] * b + params[3] * a)
                                        .round()
                                        .clamp(0.0, a) as u8;
                                dst_px[1] =
                                    (params[4] * r + params[5] * g + params[6] * b + params[7] * a)
                                        .round()
                                        .clamp(0.0, a) as u8;
                                dst_px[2] = (params[8] * r
                                    + params[9] * g
                                    + params[10] * b
                                    + params[11] * a)
                                    .round()
                                    .clamp(0.0, a)
                                    as u8;
                                dst_px[3] = src_px[3];
                            }
                        }
                        KERNEL_LUT_3D => {
                            let decoded = decode_lut3d_params(params).map_err(|reason| {
                                ExecutionError::SubmissionFailed { pass: pid, reason }
                            })?;
                            let lut = crate::lut3d::Lut3d {
                                size: decoded.size,
                                domain_min: decoded.domain_min,
                                domain_max: decoded.domain_max,
                                data: decoded.data,
                                title: None,
                            };
                            out.copy_from_slice(&src_bytes);
                            let mut tmp = Pixmap::from_vec(
                                out.to_vec(),
                                tiny_skia::IntSize::from_wh(dw, dh).ok_or_else(|| {
                                    ExecutionError::SubmissionFailed {
                                        pass: pid,
                                        reason: "invalid lut_3d surface size".into(),
                                    }
                                })?,
                            )
                            .ok_or_else(|| {
                                ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "failed to build lut_3d pixmap".into(),
                                }
                            })?;
                            lut.apply_to_pixmap(&mut tmp, decoded.amount, decoded.tetrahedral);
                            out.copy_from_slice(tmp.data());
                        }
                        KERNEL_RESAMPLE => {
                            let mode = params.first().copied().unwrap_or(RESAMPLE_MODE_BILINEAR);
                            let bicubic = mode >= 0.5;
                            resample_rgba_cpu(&src_bytes, sw, sh, out, dw, dh, bicubic);
                        }
                        KERNEL_RADIAL_BLUR => {
                            let mut tmp = Pixmap::from_vec(
                                src_bytes.clone(),
                                tiny_skia::IntSize::from_wh(sw, sh).ok_or_else(|| {
                                    ExecutionError::SubmissionFailed {
                                        pass: pid,
                                        reason: "invalid radial_blur size".into(),
                                    }
                                })?,
                            )
                            .ok_or_else(|| {
                                ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "failed to wrap radial_blur surface".into(),
                                }
                            })?;
                            let amount = params.first().copied().unwrap_or(0.0).clamp(1.0, 100.0);
                            let spin = params.get(1).copied().unwrap_or(0.0) >= 0.5;
                            let center_x = params.get(2).copied().unwrap_or(0.5);
                            let center_y = params.get(3).copied().unwrap_or(0.5);
                            let method = if spin {
                                rust_motion_algo::RadialMethod::Spin
                            } else {
                                rust_motion_algo::RadialMethod::Zoom
                            };
                            crate::tiny_skia_backend::filters::apply_photo_filter(
                                &mut tmp,
                                &rust_motion_algo::FilterParams::RadialBlur {
                                    amount,
                                    method,
                                    quality: rust_motion_algo::RadialQuality::Good,
                                    center_x,
                                    center_y,
                                },
                            )?;
                            out.copy_from_slice(tmp.data());
                        }
                        KERNEL_MOTION_BLUR => {
                            let mut tmp = Pixmap::from_vec(
                                src_bytes.clone(),
                                tiny_skia::IntSize::from_wh(sw, sh).ok_or_else(|| {
                                    ExecutionError::SubmissionFailed {
                                        pass: pid,
                                        reason: "invalid motion_blur size".into(),
                                    }
                                })?,
                            )
                            .ok_or_else(|| {
                                ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "failed to wrap motion_blur surface".into(),
                                }
                            })?;
                            let dx = params.first().copied().unwrap_or(0.0);
                            let dy = params.get(1).copied().unwrap_or(0.0);
                            let samples = params.get(2).copied().unwrap_or(16.0).round() as u32;
                            let kernel_kind = params.get(3).copied().unwrap_or(0.0).round() as u32;
                            let length = (dx * dx + dy * dy).sqrt();
                            let angle_deg = dy.atan2(dx).to_degrees();
                            let kernel = match kernel_kind {
                                1 => crate::motion_blur::TemporalFilterKernel::Triangle,
                                2 => crate::motion_blur::TemporalFilterKernel::Gaussian,
                                _ => crate::motion_blur::TemporalFilterKernel::Box,
                            };
                            crate::motion_blur::apply_directional_motion_blur(
                                &mut tmp, angle_deg, length, samples, kernel,
                            )?;
                            out.copy_from_slice(tmp.data());
                        }
                        KERNEL_LENS_CORRECTION => {
                            let mut tmp = Pixmap::from_vec(
                                src_bytes.clone(),
                                tiny_skia::IntSize::from_wh(sw, sh).ok_or_else(|| {
                                    ExecutionError::SubmissionFailed {
                                        pass: pid,
                                        reason: "invalid lens_correction size".into(),
                                    }
                                })?,
                            )
                            .ok_or_else(|| {
                                ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "failed to wrap lens_correction surface".into(),
                                }
                            })?;
                            let distortion = [
                                params.first().copied().unwrap_or(0.0),
                                params.get(1).copied().unwrap_or(0.0),
                                params.get(2).copied().unwrap_or(0.0),
                                params.get(3).copied().unwrap_or(0.0),
                            ];
                            let vignette = [
                                params.get(4).copied().unwrap_or(0.0),
                                params.get(5).copied().unwrap_or(0.0),
                                params.get(6).copied().unwrap_or(0.0),
                            ];
                            let tca = [
                                params.get(7).copied().unwrap_or(0.0),
                                params.get(8).copied().unwrap_or(0.0),
                            ];
                            let center = [
                                params.get(9).copied().unwrap_or(0.5),
                                params.get(10).copied().unwrap_or(0.5),
                            ];
                            crate::lens_correction::apply_lens_correction(
                                &mut tmp, distortion, vignette, tca, center,
                            );
                            out.copy_from_slice(tmp.data());
                        }
                        KERNEL_DISPLACEMENT_MAP => {
                            let mut tmp = Pixmap::from_vec(
                                src_bytes.clone(),
                                tiny_skia::IntSize::from_wh(sw, sh).ok_or_else(|| {
                                    ExecutionError::SubmissionFailed {
                                        pass: pid,
                                        reason: "invalid displacement_map size".into(),
                                    }
                                })?,
                            )
                            .ok_or_else(|| {
                                ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "failed to wrap displacement_map surface".into(),
                                }
                            })?;
                            let map_w = params.first().copied().unwrap_or(0.0).max(0.0) as u32;
                            let map_h = params.get(1).copied().unwrap_or(0.0).max(0.0) as u32;
                            let ch_of = |v: f32| match v.round() as u32 {
                                1 => crate::vfx::DisplacementChannel::Green,
                                2 => crate::vfx::DisplacementChannel::Blue,
                                3 => crate::vfx::DisplacementChannel::Alpha,
                                4 => crate::vfx::DisplacementChannel::Luminance,
                                _ => crate::vfx::DisplacementChannel::Red,
                            };
                            let wrap_mode = if params.get(4).copied().unwrap_or(0.0) >= 0.5 {
                                crate::vfx::DisplacementWrap::Wrap
                            } else {
                                crate::vfx::DisplacementWrap::Clamp
                            };
                            let has_map = params.get(7).copied().unwrap_or(0.0) >= 0.5;
                            let map_source = if has_map && params.len() > DISPLACEMENT_HEADER_LEN {
                                let mut bytes = Vec::with_capacity(
                                    (params.len() - DISPLACEMENT_HEADER_LEN) * 2,
                                );
                                for &v in &params[DISPLACEMENT_HEADER_LEN..] {
                                    let u = v.clamp(0.0, 65535.0) as u16;
                                    bytes.push((u & 0xff) as u8);
                                    bytes.push((u >> 8) as u8);
                                }
                                Some(bytes)
                            } else {
                                None
                            };
                            crate::vfx::apply_displacement_map(
                                &mut tmp,
                                &crate::vfx::DisplacementMap {
                                    channel_x: ch_of(params.get(2).copied().unwrap_or(0.0)),
                                    channel_y: ch_of(params.get(3).copied().unwrap_or(0.0)),
                                    max_horizontal: params.get(5).copied().unwrap_or(0.0),
                                    max_vertical: params.get(6).copied().unwrap_or(0.0),
                                    wrap_mode,
                                    map_source,
                                    map_width: map_w,
                                    map_height: map_h,
                                },
                            )?;
                            out.copy_from_slice(tmp.data());
                        }
                        KERNEL_OPTICAL_GLOW_EXTRACT => {
                            let thresh_255 = params.first().copied().unwrap_or(0.5) * 255.0;
                            let knee = (255.0 - thresh_255).max(1e-4);
                            for (dst_px, src_px) in
                                out.chunks_exact_mut(4).zip(src_bytes.chunks_exact(4))
                            {
                                let a = f32::from(src_px[3]);
                                let luma = 0.2126 * f32::from(src_px[0])
                                    + 0.7152 * f32::from(src_px[1])
                                    + 0.0722 * f32::from(src_px[2]);
                                if a > 1.0 && luma > thresh_255 {
                                    let f = ((luma - thresh_255) / knee).clamp(0.0, 1.0);
                                    for c in 0..4 {
                                        dst_px[c] =
                                            (f32::from(src_px[c]) * f).round().clamp(0.0, 255.0)
                                                as u8;
                                    }
                                } else {
                                    dst_px.fill(0);
                                }
                            }
                        }
                        KERNEL_OPTICAL_GLOW_ACC => {
                            let Some((_, _, oct_bytes)) = mask_snapshot else {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "optical_glow_acc requires an octave input".into(),
                                });
                            };
                            let weight_half = params.first().copied().unwrap_or(1.0) * 0.5;
                            let init = params.get(1).copied().unwrap_or(0.0) >= 0.5;
                            for ((dst_px, prev_px), oct_px) in out
                                .chunks_exact_mut(4)
                                .zip(src_bytes.chunks_exact(4))
                                .zip(oct_bytes.chunks_exact(4))
                            {
                                for c in 0..4 {
                                    let base = if init { 0.0 } else { f32::from(prev_px[c]) };
                                    dst_px[c] = (base + f32::from(oct_px[c]) * weight_half)
                                        .round()
                                        .clamp(0.0, 255.0)
                                        as u8;
                                }
                            }
                        }
                        KERNEL_OPTICAL_GLOW_BLEND => {
                            let Some((_, _, glow_bytes)) = mask_snapshot else {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "optical_glow_blend requires a glow input".into(),
                                });
                            };
                            let intensity = params.first().copied().unwrap_or(1.0);
                            let screen = params.get(1).copied().unwrap_or(0.0) >= 0.5;
                            let tr = params.get(2).copied().unwrap_or(1.0);
                            let tg = params.get(3).copied().unwrap_or(1.0);
                            let tb = params.get(4).copied().unwrap_or(1.0);
                            let ta = params.get(5).copied().unwrap_or(1.0);
                            for ((dst_px, o_px), g_px) in out
                                .chunks_exact_mut(4)
                                .zip(src_bytes.chunks_exact(4))
                                .zip(glow_bytes.chunks_exact(4))
                            {
                                let gr = f32::from(g_px[0]) * 2.0 * tr * ta * intensity;
                                let gg = f32::from(g_px[1]) * 2.0 * tg * ta * intensity;
                                let gb = f32::from(g_px[2]) * 2.0 * tb * ta * intensity;
                                let ga = f32::from(g_px[3]) * 2.0 * ta * intensity;
                                if screen {
                                    let gr = gr.clamp(0.0, 255.0);
                                    let gg = gg.clamp(0.0, 255.0);
                                    let gb = gb.clamp(0.0, 255.0);
                                    dst_px[0] = (255.0
                                        - (255.0 - f32::from(o_px[0])) * (255.0 - gr) / 255.0)
                                        .round()
                                        .clamp(0.0, 255.0)
                                        as u8;
                                    dst_px[1] = (255.0
                                        - (255.0 - f32::from(o_px[1])) * (255.0 - gg) / 255.0)
                                        .round()
                                        .clamp(0.0, 255.0)
                                        as u8;
                                    dst_px[2] = (255.0
                                        - (255.0 - f32::from(o_px[2])) * (255.0 - gb) / 255.0)
                                        .round()
                                        .clamp(0.0, 255.0)
                                        as u8;
                                    dst_px[3] =
                                        (f32::from(o_px[3]) + ga).round().clamp(0.0, 255.0) as u8;
                                } else {
                                    dst_px[0] =
                                        (f32::from(o_px[0]) + gr).round().clamp(0.0, 255.0) as u8;
                                    dst_px[1] =
                                        (f32::from(o_px[1]) + gg).round().clamp(0.0, 255.0) as u8;
                                    dst_px[2] =
                                        (f32::from(o_px[2]) + gb).round().clamp(0.0, 255.0) as u8;
                                    dst_px[3] =
                                        (f32::from(o_px[3]) + ga).round().clamp(0.0, 255.0) as u8;
                                }
                            }
                        }
                        KERNEL_FILM_GRAIN => {
                            let mut tmp = Pixmap::from_vec(
                                src_bytes.clone(),
                                tiny_skia::IntSize::from_wh(sw, sh).ok_or_else(|| {
                                    ExecutionError::SubmissionFailed {
                                        pass: pid,
                                        reason: "invalid film_grain size".into(),
                                    }
                                })?,
                            )
                            .ok_or_else(|| {
                                ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "failed to wrap film_grain surface".into(),
                                }
                            })?;
                            crate::film_emulation::apply_film_emulation(
                                &mut tmp,
                                params.first().copied().unwrap_or(0.0),
                                params.get(1).copied().unwrap_or(25.0),
                                params.get(2).copied().unwrap_or(50.0),
                                params.get(3).copied().unwrap_or(0.0) as u32
                                    | ((params.get(4).copied().unwrap_or(0.0) as u32) << 16),
                                0.0,
                                1.0,
                                0.0,
                                [0; 4],
                            );
                            out.copy_from_slice(tmp.data());
                        }
                        KERNEL_HALATION_EXTRACT => {
                            let threshold = params.first().copied().unwrap_or(0.8).clamp(0.0, 1.0);
                            let denom = (1.0 - threshold).max(1e-4);
                            for (dst_px, src_px) in
                                out.chunks_exact_mut(4).zip(src_bytes.chunks_exact(4))
                            {
                                let a = f32::from(src_px[3]) / 255.0;
                                let mut h = 0.0;
                                if a > 0.0 {
                                    let r = (f32::from(src_px[0]) / 255.0) / a;
                                    let g = (f32::from(src_px[1]) / 255.0) / a;
                                    let b = (f32::from(src_px[2]) / 255.0) / a;
                                    let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                                    if lum > threshold {
                                        h = ((lum - threshold) / denom * a).clamp(0.0, 1.0);
                                    }
                                }
                                let b = (h * 255.0).round().clamp(0.0, 255.0) as u8;
                                dst_px.copy_from_slice(&[b, b, b, 255]);
                            }
                        }
                        KERNEL_HALATION_BLUR => {
                            let r = params.first().copied().unwrap_or(1.0).max(1.0).round() as i32;
                            let vertical = params.get(1).copied().unwrap_or(0.0) >= 0.5;
                            let wi = w as i32;
                            let hi = h as i32;
                            for y in 0..hi {
                                for x in 0..wi {
                                    let mut sum = 0.0f32;
                                    let mut count = 0u32;
                                    if !vertical {
                                        let x0 = (x - r).max(0);
                                        let x1 = (x + r).min(wi - 1);
                                        for sx in x0..=x1 {
                                            sum +=
                                                f32::from(src_bytes[((y * wi + sx) * 4) as usize]);
                                            count += 1;
                                        }
                                    } else {
                                        let y0 = (y - r).max(0);
                                        let y1 = (y + r).min(hi - 1);
                                        for sy in y0..=y1 {
                                            sum +=
                                                f32::from(src_bytes[((sy * wi + x) * 4) as usize]);
                                            count += 1;
                                        }
                                    }
                                    let v =
                                        (sum / count.max(1) as f32).round().clamp(0.0, 255.0) as u8;
                                    let di = ((y * wi + x) * 4) as usize;
                                    out[di..di + 4].copy_from_slice(&[v, v, v, 255]);
                                }
                            }
                        }
                        KERNEL_HALATION_BLEND => {
                            let Some((_, _, glow_bytes)) = mask_snapshot else {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "halation_blend requires a glow input".into(),
                                });
                            };
                            let intensity = params.first().copied().unwrap_or(0.0);
                            let tr = params.get(1).copied().unwrap_or(1.0);
                            let tg = params.get(2).copied().unwrap_or(0.25);
                            let tb = params.get(3).copied().unwrap_or(0.1);
                            for ((dst_px, o_px), g_px) in out
                                .chunks_exact_mut(4)
                                .zip(src_bytes.chunks_exact(4))
                                .zip(glow_bytes.chunks_exact(4))
                            {
                                let h = (f32::from(g_px[0]) / 255.0) * intensity;
                                let a = o_px[3];
                                if a == 0 || h <= 0.001 {
                                    dst_px.copy_from_slice(o_px);
                                    continue;
                                }
                                let af = f32::from(a) / 255.0;
                                dst_px[0] = (f32::from(o_px[0]) + h * tr * 255.0 * af)
                                    .round()
                                    .clamp(0.0, 255.0)
                                    as u8;
                                dst_px[1] = (f32::from(o_px[1]) + h * tg * 255.0 * af)
                                    .round()
                                    .clamp(0.0, 255.0)
                                    as u8;
                                dst_px[2] = (f32::from(o_px[2]) + h * tb * 255.0 * af)
                                    .round()
                                    .clamp(0.0, 255.0)
                                    as u8;
                                dst_px[3] = a;
                            }
                        }
                        _ => {
                            return Err(ExecutionError::UnsupportedCapability {
                                backend: caps.backend_name,
                                pass: pid,
                                missing: vec!["compute_kernel"],
                            });
                        }
                    }
                    report.compute_passes += 1;
                }
            }

            report.passes_executed += 1;
        }

        let out_id = plan
            .graph
            .output
            .ok_or(GraphValidationError::MissingOutput)?;
        let out_pixmap = match surfaces.remove(&out_id) {
            Some(CpuSurface::Color(p)) => p,
            _ => {
                return Err(ExecutionError::ResourceAllocation {
                    resource: out_id,
                    reason: "graph output is not a color surface".into(),
                })
            }
        };
        let w = out_pixmap.width();
        let h = out_pixmap.height();
        let image = RgbaImage::from_raw(w, h, out_pixmap.take()).ok_or_else(|| {
            RasterError::ImageEncode("Failed to assemble RgbaImage from CPU RenderGraph".into())
        })?;

        Ok((image, report))
    }
}

fn catmull_rom_weight(d: f32) -> f32 {
    let t = d.abs();
    if t < 1.0 {
        (1.5 * t - 2.5) * t * t + 1.0
    } else if t < 2.0 {
        ((-0.5 * t + 2.5) * t - 4.0) * t + 2.0
    } else {
        0.0
    }
}

/// CPU reference implementation matching the `cs_resample` WGSL compute kernel.
fn resample_rgba_cpu(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    bicubic: bool,
) {
    let load_clamped = |x: i32, y: i32| -> [f32; 4] {
        let cx = x.clamp(0, src_w as i32 - 1) as usize;
        let cy = y.clamp(0, src_h as i32 - 1) as usize;
        let idx = (cy * src_w as usize + cx) * 4;
        [
            f32::from(src[idx]),
            f32::from(src[idx + 1]),
            f32::from(src[idx + 2]),
            f32::from(src[idx + 3]),
        ]
    };

    for dy in 0..dst_h {
        let sy = (dy as f32 + 0.5) * (src_h as f32 / dst_h as f32) - 0.5;
        let cy = sy.clamp(0.0, (src_h - 1) as f32);
        let y0 = cy.floor() as i32;
        let fy = cy - y0 as f32;
        for dx in 0..dst_w {
            let sx = (dx as f32 + 0.5) * (src_w as f32 / dst_w as f32) - 0.5;
            let cx = sx.clamp(0.0, (src_w - 1) as f32);
            let x0 = cx.floor() as i32;
            let fx = cx - x0 as f32;

            let val = if bicubic {
                let mut acc = [0.0f32; 4];
                for j in -1..=2 {
                    let wy = catmull_rom_weight(j as f32 - fy);
                    for i in -1..=2 {
                        let wx = catmull_rom_weight(i as f32 - fx);
                        let p = load_clamped(x0 + i, y0 + j);
                        let w = wx * wy;
                        for c in 0..4 {
                            acc[c] += p[c] * w;
                        }
                    }
                }
                acc
            } else {
                let p00 = load_clamped(x0, y0);
                let p10 = load_clamped(x0 + 1, y0);
                let p01 = load_clamped(x0, y0 + 1);
                let p11 = load_clamped(x0 + 1, y0 + 1);
                let mut out_px = [0.0f32; 4];
                for c in 0..4 {
                    let top = p00[c] + (p10[c] - p00[c]) * fx;
                    let bot = p01[c] + (p11[c] - p01[c]) * fx;
                    out_px[c] = top + (bot - top) * fy;
                }
                out_px
            };

            let a = val[3].clamp(0.0, 255.0).round();
            let di = ((dy * dst_w + dx) * 4) as usize;
            dst[di] = val[0].clamp(0.0, a).round() as u8;
            dst[di + 1] = val[1].clamp(0.0, a).round() as u8;
            dst[di + 2] = val[2].clamp(0.0, a).round() as u8;
            dst[di + 3] = a as u8;
        }
    }
}

/// Exact unsigned division by `kernel` via multiply-shift (exact for `sum <= 255 * kernel`
/// and `kernel <= 257`, falls back to integer division for larger radii).
#[inline]
fn box_blur_div(sum: u32, kernel: u32, recip: Option<u64>) -> u8 {
    match recip {
        Some(r) => ((u64::from(sum) * r) >> 32) as u8,
        None => (sum / kernel) as u8,
    }
}

/// O(W*H) horizontal separable box blur matching `KERNEL_SEPARABLE_BOX_BLUR_H`.
fn separable_box_blur_h_cpu(
    src: &[u8],
    dst: &mut [u8],
    w: usize,
    h: usize,
    radius: usize,
    edge_repeat: bool,
) {
    if radius == 0 || w == 0 || h == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let kernel = (radius * 2 + 1) as u32;
    let recip = (kernel <= 257).then(|| (1u64 << 32).div_ceil(u64::from(kernel)));
    let row_bytes = w * 4;
    let r = radius as isize;
    let wi = w as isize;
    for y in 0..h {
        let src_row = &src[y * row_bytes..(y + 1) * row_bytes];
        let dst_row = &mut dst[y * row_bytes..(y + 1) * row_bytes];
        let tap = |x: isize| -> [u32; 4] {
            let idx = if x < 0 || x >= wi {
                if !edge_repeat {
                    return [0; 4];
                }
                x.clamp(0, wi - 1) as usize
            } else {
                x as usize
            };
            let i = idx * 4;
            [
                u32::from(src_row[i]),
                u32::from(src_row[i + 1]),
                u32::from(src_row[i + 2]),
                u32::from(src_row[i + 3]),
            ]
        };
        let mut sums = [0u32; 4];
        for sx in -r..=r {
            let p = tap(sx);
            for c in 0..4 {
                sums[c] += p[c];
            }
        }
        for x in 0..w {
            let o = x * 4;
            dst_row[o] = box_blur_div(sums[0], kernel, recip);
            dst_row[o + 1] = box_blur_div(sums[1], kernel, recip);
            dst_row[o + 2] = box_blur_div(sums[2], kernel, recip);
            dst_row[o + 3] = box_blur_div(sums[3], kernel, recip);
            let xi = x as isize;
            let add = tap(xi + r + 1);
            let rem = tap(xi - r);
            for c in 0..4 {
                sums[c] = sums[c] + add[c] - rem[c];
            }
        }
    }
}

/// O(W*H) row-major vertical separable box blur matching `KERNEL_SEPARABLE_BOX_BLUR_V`.
fn separable_box_blur_v_cpu(
    src: &[u8],
    dst: &mut [u8],
    w: usize,
    h: usize,
    radius: usize,
    edge_repeat: bool,
) {
    if radius == 0 || w == 0 || h == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let kernel = (radius * 2 + 1) as u32;
    let recip = (kernel <= 257).then(|| (1u64 << 32).div_ceil(u64::from(kernel)));
    let row_bytes = w * 4;
    let r = radius as isize;
    let hi = h as isize;
    let row_of = |sy: isize| -> Option<&[u8]> {
        if sy < 0 || sy >= hi {
            if !edge_repeat {
                return None;
            }
            let cy = sy.clamp(0, hi - 1) as usize;
            Some(&src[cy * row_bytes..(cy + 1) * row_bytes])
        } else {
            let cy = sy as usize;
            Some(&src[cy * row_bytes..(cy + 1) * row_bytes])
        }
    };
    let mut sums = vec![[0u32; 4]; w];
    for sy in -r..=r {
        if let Some(src_row) = row_of(sy) {
            for x in 0..w {
                let o = x * 4;
                sums[x][0] += u32::from(src_row[o]);
                sums[x][1] += u32::from(src_row[o + 1]);
                sums[x][2] += u32::from(src_row[o + 2]);
                sums[x][3] += u32::from(src_row[o + 3]);
            }
        }
    }
    for y in 0..h {
        let dst_row = &mut dst[y * row_bytes..(y + 1) * row_bytes];
        for x in 0..w {
            let o = x * 4;
            dst_row[o] = box_blur_div(sums[x][0], kernel, recip);
            dst_row[o + 1] = box_blur_div(sums[x][1], kernel, recip);
            dst_row[o + 2] = box_blur_div(sums[x][2], kernel, recip);
            dst_row[o + 3] = box_blur_div(sums[x][3], kernel, recip);
        }
        if y + 1 < h {
            let yi = y as isize;
            if let Some(rem_row) = row_of(yi - r) {
                for x in 0..w {
                    let o = x * 4;
                    sums[x][0] -= u32::from(rem_row[o]);
                    sums[x][1] -= u32::from(rem_row[o + 1]);
                    sums[x][2] -= u32::from(rem_row[o + 2]);
                    sums[x][3] -= u32::from(rem_row[o + 3]);
                }
            }
            if let Some(add_row) = row_of(yi + r + 1) {
                for x in 0..w {
                    let o = x * 4;
                    sums[x][0] += u32::from(add_row[o]);
                    sums[x][1] += u32::from(add_row[o + 1]);
                    sums[x][2] += u32::from(add_row[o + 2]);
                    sums[x][3] += u32::from(add_row[o + 3]);
                }
            }
        }
    }
}
