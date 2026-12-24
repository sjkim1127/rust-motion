//! Narrow [`RenderExecutor`] implementation for [`WgpuBackend`].

use super::color::{has_photo_entry, variable_blur_levels, ColorKernel};
use super::*;
use crate::render_ir::color_ops::{CHANNEL_TABLE_LEN, POINT_OP_STRIDE};
use crate::render_ir::photo_ops::{
    CRYSTALLIZE_KIND, EXTRUDE_KIND, HISTOGRAM_KIND, LENS_BLUR_KIND, MATTE_KIND, MORPHOLOGY_KIND,
    MOSAIC_KIND, OIL_PAINT_KIND, REDUCE_NOISE_KIND, RELIGHT_KIND, SEPARABLE_BLUR_KIND,
    SHAPE_BLUR_KIND, SHARPEN_KIND, VARIABLE_BLUR_KIND,
};
use crate::render_ir::{
    decode_lut3d_params, lower_scene_to_plan, shader_inline_opacity_supported, CapabilityFlags,
    ClearOp, ExecutionError, ExecutionPlan, ExecutionReport, ExecutorCapabilities, LowerOptions,
    PassId, PassOp, PixelFormat, RenderExecutor, ResourceId, DISPLACEMENT_HEADER_LEN,
    KERNEL_APPLY_MASK, KERNEL_CHANNEL_TABLE, KERNEL_CHROMATIC_ABERRATION, KERNEL_COLOR_MATRIX,
    KERNEL_DISPLACEMENT_MAP, KERNEL_DISTORT, KERNEL_FILM_GRAIN, KERNEL_GAUSSIAN_BLUR,
    KERNEL_HALATION_BLEND, KERNEL_HALATION_BLUR, KERNEL_HALATION_EXTRACT, KERNEL_LENS_CORRECTION,
    KERNEL_LUT_3D, KERNEL_MOTION_BLUR, KERNEL_OPTICAL_GLOW_ACC, KERNEL_OPTICAL_GLOW_BLEND,
    KERNEL_OPTICAL_GLOW_EXTRACT, KERNEL_PHOTO_FILTER, KERNEL_POINT_COLOR, KERNEL_RADIAL_BLUR,
    KERNEL_RESAMPLE, KERNEL_SEPARABLE_BOX_BLUR_H, KERNEL_SEPARABLE_BOX_BLUR_V, KERNEL_SHADOW_TINT,
    KERNEL_SHARPEN_COMBINE, KERNEL_SURFACE_BLUR, RESAMPLE_MODE_BILINEAR,
};
use crate::scene::Color;
use tiny_skia::Pixmap;

impl WgpuBackend {
    /// Lower a 1.x [`Scene`] into a validated [`ExecutionPlan`] using this
    /// device's capability profile.
    pub(crate) fn compile_render_plan(
        &self,
        scene: &Scene,
        config: &FrameConfig,
    ) -> Result<ExecutionPlan, ExecutionError> {
        let caps = <Self as RenderExecutor>::capabilities(self);
        let opts = LowerOptions {
            max_texture_dimension_2d: caps.max_texture_dimension_2d,
            capabilities: caps.flags,
            msaa_samples: SAMPLE_COUNT,
        };
        Ok(lower_scene_to_plan(scene, config, &opts)?)
    }

    /// Look up or lower a validated [`ExecutionPlan`] in the temporal cache.
    pub(crate) fn compile_render_plan_cached(
        &self,
        scene: &Scene,
        config: &FrameConfig,
    ) -> Result<Arc<ExecutionPlan>, ExecutionError> {
        let caps = <Self as RenderExecutor>::capabilities(self);
        let opts = LowerOptions {
            max_texture_dimension_2d: caps.max_texture_dimension_2d,
            capabilities: caps.flags,
            msaa_samples: SAMPLE_COUNT,
        };
        let mut cache = self
            .plan_cache
            .lock()
            .map_err(|_| RasterError::Init("plan cache mutex poisoned".into()))?;
        Ok(cache.get_or_lower(scene, config, crate::render_ir::ColorSpace::Srgb, &opts)?)
    }

    fn execute_single_raster_with_optional_shaders(
        &self,
        scene: &Scene,
        explicit_path_mask: Option<GpuPathMask>,
        shader_suffix: Option<&[SceneNode]>,
        config: &FrameConfig,
        full_scene_for_fallback: Option<&Scene>,
    ) -> Result<(RgbaImage, usize, Option<String>), ExecutionError> {
        if config.width > self.ctx.max_texture_dimension_2d
            || config.height > self.ctx.max_texture_dimension_2d
        {
            let reason = "frame dimensions exceed the GPU texture limit";
            self.record_cpu_fallback(config.frame, reason)?;
            let fallback_scene = full_scene_for_fallback.unwrap_or(scene);
            let img = self.fallback.render_frame(fallback_scene, config)?;
            return Ok((img, 1, Some(reason.to_string())));
        }

        let is_profiling = self.is_profiling_enabled();
        let frame_started = Instant::now();
        let decode_before = if is_profiling {
            self.video_decode_ns.load(Ordering::Relaxed)
        } else {
            0
        };
        let upload_ns_before = if is_profiling {
            self.texture_upload_ns.load(Ordering::Relaxed)
                + self.text_atlas_upload_ns.load(Ordering::Relaxed)
        } else {
            0
        };
        let upload_bytes_before = if is_profiling {
            self.gpu_texture_upload_bytes.load(Ordering::Relaxed)
                + self.text_atlas_upload_bytes.load(Ordering::Relaxed)
        } else {
            0
        };

        let encode_start = if is_profiling {
            Some(Instant::now())
        } else {
            None
        };

        let compiled =
            compile_scene_with_path_mask(scene, &self.fallback, (config.width, config.height));
        let compile_done = encode_start.map(|_| Instant::now());
        let compiled = compiled.and_then(|(commands, compiled_mask, asset_decode_ns)| {
            let final_mask = match (compiled_mask, explicit_path_mask) {
                (Some(_), Some(_)) => return None,
                (Some(m), None) | (None, Some(m)) => Some(m),
                (None, None) => None,
            };
            Some((commands, final_mask, asset_decode_ns))
        });

        let Some((commands, path_mask, asset_decode_ns)) = compiled else {
            let fallback_scene = full_scene_for_fallback.unwrap_or(scene);
            let reason = gpu_fallback_reason(scene);
            if reason == "overlapping texture layer requires offscreen compositing" {
                let _ = self.offscreen_layer_slot(config.width, config.height);
            }
            self.record_cpu_fallback(config.frame, reason)?;
            let fb_start = if is_profiling {
                Some(Instant::now())
            } else {
                None
            };
            let img = self.fallback.render_frame(fallback_scene, config)?;
            let fb_render_ns = fb_start.map(|t| t.elapsed().as_nanos() as u64).unwrap_or(0);
            if is_profiling {
                let total_ns = frame_started.elapsed().as_nanos() as u64;
                self.record_profile_sample(FrameProfileSample {
                    frame_idx: config.frame,
                    scene_eval_ns: 0,
                    decode_ns: 0,
                    upload_ns: 0,
                    upload_bytes: 0,
                    compile_encode_ns: fb_render_ns,
                    scene_compile_ns: 0,
                    encode_submit_ns: 0,
                    cpu_render_ns: fb_render_ns,
                    submission_wait_ns: 0,
                    gpu_exec_ns: None,
                    readback_ns: 0,
                    readback_bytes: 0,
                    video_encode_ns: 0,
                    total_frame_ns: total_ns,
                    cpu_fallback: true,
                });
                self.last_session_wall_ns.store(total_ns, Ordering::Relaxed);
            }
            return Ok((img, 1, Some(reason.to_string())));
        };

        let width = config.width;
        let height = config.height;

        let resource = {
            let mut pool = self
                .frame_resources
                .lock()
                .map_err(|_| RasterError::Init("GPU resource pool mutex poisoned".into()))?;
            pool.entry((width, height))
                .or_insert_with(|| {
                    Arc::new(Mutex::new(GpuFrameResources::new(
                        &self.ctx.device,
                        width,
                        height,
                        self.ctx.supports_timestamp_queries,
                    )))
                })
                .clone()
        };
        let res = resource
            .lock()
            .map_err(|_| RasterError::Init("GPU frame resource mutex poisoned".into()))?;

        let slot_idx = 0;

        let submitted = self.submit_frame_to_slot(FrameSubmission {
            commands: &commands,
            path_mask: path_mask.as_ref(),
            width,
            height,
            sampling_fps: config.fps,
            slot: res.slot(&self.ctx.device, slot_idx),
            shader_suffix,
            readback: true,
            base: None,
        })?;
        let submission_index = submitted.submission_index;
        let rx = submitted.readback_rx;
        let query_rx = submitted.query_rx;
        let encode_total_ns = encode_start
            .map(|t| t.elapsed().as_nanos() as u64)
            .unwrap_or(0);

        let compile_total_ns = match (encode_start, compile_done) {
            (Some(start), Some(done)) => done.duration_since(start).as_nanos() as u64,
            _ => 0,
        };
        let (decode_ns, upload_ns, upload_bytes, compile_encode_ns) = if is_profiling {
            let decode_after = self.video_decode_ns.load(Ordering::Relaxed);
            let upload_ns_after = self.texture_upload_ns.load(Ordering::Relaxed)
                + self.text_atlas_upload_ns.load(Ordering::Relaxed);
            let upload_bytes_after = self.gpu_texture_upload_bytes.load(Ordering::Relaxed)
                + self.text_atlas_upload_bytes.load(Ordering::Relaxed);

            let video_decode_diff = decode_after.saturating_sub(decode_before);
            let dec_ns = video_decode_diff.saturating_add(asset_decode_ns);
            let upl_ns = upload_ns_after.saturating_sub(upload_ns_before);
            let upl_bytes = upload_bytes_after.saturating_sub(upload_bytes_before);
            let comp_enc_ns = encode_total_ns
                .saturating_sub(upl_ns)
                .saturating_sub(asset_decode_ns);
            (dec_ns, upl_ns, upl_bytes, comp_enc_ns)
        } else {
            (0, 0, 0, 0)
        };

        let gpu_submit_start = Instant::now();
        let mut out_pixels = None;
        let mut scratch = Vec::new();
        self.drain_slot(
            InFlight {
                frame_idx: config.frame,
                slot_idx,
                submission_index,
                rx: rx.expect("readback was requested for render_frame"),
                query_rx,
                frame_started,
                scene_eval_ns: 0,
                decode_ns,
                upload_ns,
                upload_bytes,
                compile_encode_ns,
                scene_compile_ns: compile_total_ns.saturating_sub(asset_decode_ns),
                encode_submit_ns: compile_encode_ns
                    .saturating_sub(compile_total_ns.saturating_sub(asset_decode_ns)),
                cpu_render_ns: 0,
                cpu_fallback: false,
            },
            &res,
            width,
            height,
            &mut scratch,
            &mut |_frame, pixels: &[u8]| {
                out_pixels = Some(pixels.to_vec());
                Ok(())
            },
        )?;

        let pixels = out_pixels.ok_or_else(|| {
            RasterError::ImageEncode("Failed to assemble RgbaImage from GPU readback".into())
        })?;
        let image = RgbaImage::from_raw(width, height, pixels).ok_or_else(|| {
            RasterError::ImageEncode("Failed to assemble RgbaImage from GPU readback".into())
        })?;
        if is_profiling {
            let total_frame_ns = frame_started.elapsed().as_nanos() as u64;
            self.last_session_wall_ns
                .store(total_frame_ns, Ordering::Relaxed);
        }
        self.gpu_submit_readback_ns.fetch_add(
            gpu_submit_start.elapsed().as_nanos() as u64,
            Ordering::Relaxed,
        );
        self.gpu_frame_count.fetch_add(1, Ordering::Relaxed);
        Ok((image, 0, None))
    }

    fn execute_shader_passes(
        &self,
        nodes: &[SceneNode],
        config: &FrameConfig,
    ) -> Result<RgbaImage, ExecutionError> {
        let scene = Scene {
            nodes: nodes.to_vec(),
        };
        let all_direct = nodes.iter().all(|node| {
            matches!(
                node,
                SceneNode::Shader { x, y, w, h, source, opacity, .. }
                if *opacity >= 0.0
                    && *opacity <= 1.0
                    && shader_inline_opacity_supported(source)
                    && *x >= 0.0
                    && *y >= 0.0
                    && *w > 0.0
                    && *h > 0.0
                    && *x + *w <= config.width as f32
                    && *y + *h <= config.height as f32
            )
        });
        let image = if all_direct {
            self.render_shader_layers_direct(&scene, config)?
        } else {
            self.render_shader_layers(&scene, config)?
        };
        self.gpu_frame_count.fetch_add(1, Ordering::Relaxed);
        Ok(image)
    }

    fn execute_general_dag(
        &self,
        plan: &ExecutionPlan,
        config: &FrameConfig,
        defer_readback: bool,
        mut islands: Option<PrerenderedIslands>,
    ) -> Result<(DagOutput, ExecutionReport), ExecutionError> {
        struct GpuSurface {
            texture: wgpu::Texture,
            view: wgpu::TextureView,
            width: u32,
            height: u32,
        }
        enum Surface {
            GpuTexture(GpuSurface),
            Mask(Box<GpuPathMask>),
        }

        let is_profiling = self.is_profiling_enabled();
        let dag_start = Instant::now();
        // Islands rendered ahead on a worker count as this frame's CPU time,
        // but not as time spent here.
        let prerendered_ns = islands.as_ref().map_or(0, |i| i.cpu_render_ns);
        let mut cpu_render_ns = 0u64;
        let mut surfaces: std::collections::BTreeMap<ResourceId, Surface> =
            std::collections::BTreeMap::new();
        // Every pass writes all of its target, except a copy, which writes
        // only the source's rectangle. A pooled texture first written by a
        // copy must be cleared, or the rest of it shows an earlier frame.
        let mut first_writers = std::collections::BTreeMap::new();
        for &pid in &plan.pass_order {
            if let Some(pass) = plan.graph.pass(pid) {
                for &written in &pass.writes {
                    first_writers.entry(written).or_insert(&pass.op);
                }
            }
        }
        let mut clears = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("dag_texture_clears"),
            });
        for res in &plan.graph.resources {
            if res.format.is_color() {
                let needs_clear = matches!(first_writers.get(&res.id), Some(PassOp::Copy { .. }));
                let (texture, view) = self.acquire_dag_texture(
                    res.width,
                    res.height,
                    &res.label,
                    needs_clear.then_some(&mut clears),
                );
                surfaces.insert(
                    res.id,
                    Surface::GpuTexture(GpuSurface {
                        texture,
                        view,
                        width: res.width,
                        height: res.height,
                    }),
                );
            }
        }

        self.ctx.queue.submit(Some(clears.finish()));

        // GPU-only passes are submitted back to back without waiting: the queue
        // executes submissions in order, so a later pass sees the earlier pass's
        // output. The only host synchronization is the final readback (and CPU
        // islands, which write to the queue rather than read from it).
        let mut gpu_passes = 0usize;
        let mut compute_passes = 0usize;
        let mut cpu_island_passes = 0usize;
        let mut cpu_island_pixels = 0u64;
        let mut cpu_island_upload_bytes = 0u64;
        let mut fallback_reasons = Vec::new();

        for &pid in &plan.pass_order {
            let pass = plan
                .graph
                .pass(pid)
                .expect("scheduled pass must exist in graph");
            let dst_id = pass.writes[0];

            match &pass.op {
                PassOp::PathMask { path_d, transform } => {
                    let mask =
                        gpu_path_mask_from_svg(path_d, transform.to_tiny_skia(), Color::WHITE)
                            .ok_or_else(|| ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "failed to tessellate PathMask SVG path".into(),
                            })?;
                    surfaces.insert(dst_id, Surface::Mask(Box::new(mask)));
                    gpu_passes += 1;
                }

                PassOp::Raster2D {
                    scene,
                    clear,
                    path_mask,
                } => {
                    let explicit_mask = path_mask.and_then(|mid| match surfaces.remove(&mid) {
                        Some(Surface::Mask(mask)) => Some(*mask),
                        _ => None,
                    });
                    let (dst_w, dst_h) = match surfaces.get(&dst_id) {
                        Some(Surface::GpuTexture(s)) => (s.width, s.height),
                        _ => {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Raster2D target is not a color surface".into(),
                            })
                        }
                    };

                    // Prepend clear color if non-transparent Clear is requested.
                    let effective_scene = match clear {
                        ClearOp::Clear(c) if c.a > 0 => {
                            let mut nodes = vec![SceneNode::Rect {
                                x: 0.0,
                                y: 0.0,
                                w: dst_w as f32,
                                h: dst_h as f32,
                                fill: *c,
                                stroke: None,
                                stroke_width: 0.0,
                                corner_radius: 0.0,
                            }];
                            nodes.extend(scene.nodes.iter().cloned());
                            Scene { nodes }
                        }
                        _ => scene.clone(),
                    };

                    let compiled = compile_scene_with_path_mask(
                        &effective_scene,
                        &self.fallback,
                        (config.width, config.height),
                    )
                    .and_then(|(cmds, mask, _)| {
                        let final_mask = match (mask, explicit_mask) {
                            (Some(_), Some(_)) => return None,
                            (Some(m), None) | (None, Some(m)) => Some(m),
                            (None, None) => None,
                        };
                        Some((cmds, final_mask))
                    });

                    if let Some((commands, final_mask)) = compiled {
                        let slot_arc = self.offscreen_layer_slot(dst_w, dst_h);
                        let slot = slot_arc.lock().map_err(|_| {
                            RasterError::Init("GPU layer resource mutex poisoned".into())
                        })?;
                        let Some(Surface::GpuTexture(dst_surf)) = surfaces.get(&dst_id) else {
                            unreachable!();
                        };
                        // Blend draws over earlier passes must see their
                        // result, so they start from the destination and
                        // replace it instead of being composited over it.
                        let base = (matches!(clear, ClearOp::Load)
                            && commands.iter().any(|c| c.instance().kind_data[2] != 0))
                        .then_some(&dst_surf.view);
                        self.submit_frame_to_slot(FrameSubmission {
                            commands: &commands,
                            path_mask: final_mask.as_ref(),
                            width: dst_w,
                            height: dst_h,
                            sampling_fps: config.fps,
                            slot: &slot,
                            shader_suffix: None,
                            readback: false,
                            base,
                        })?;

                        match (clear, base) {
                            (ClearOp::Clear(_) | ClearOp::DontCare, _)
                            | (ClearOp::Load, Some(_)) => {
                                let mut encoder = self.ctx.device.create_command_encoder(
                                    &wgpu::CommandEncoderDescriptor {
                                        label: Some("raster2d_copy_to_surface"),
                                    },
                                );
                                encoder.copy_texture_to_texture(
                                    slot.texture.as_image_copy(),
                                    dst_surf.texture.as_image_copy(),
                                    wgpu::Extent3d {
                                        width: dst_w,
                                        height: dst_h,
                                        depth_or_array_layers: 1,
                                    },
                                );
                                self.ctx.queue.submit(Some(encoder.finish()));
                            }
                            (ClearOp::Load, None) => {
                                self.composite_external_texture_view(
                                    &slot.texture_view,
                                    &dst_surf.view,
                                    Some(&dst_surf.texture),
                                    dst_w,
                                    dst_h,
                                    None,
                                    1.0,
                                    true,
                                    crate::scene::BlendMode::Normal,
                                )?;
                            }
                        }
                        gpu_passes += 1;
                    } else {
                        // Local pass-level CPU fallback if compile_scene_with_path_mask declines.
                        let reason = gpu_fallback_reason(&effective_scene);
                        self.check_cpu_island(config.frame, reason)?;
                        let img = self.fallback.render_frame(
                            &effective_scene,
                            &FrameConfig::new(dst_w, dst_h, config.frame, config.fps),
                        )?;
                        let pixels = img.into_raw();
                        let upload_bytes = pixels.len() as u64;
                        let (tmp_tex, tmp_view) =
                            self.upload_rgba_texture(dst_w, dst_h, &pixels, "raster_cpu_fallback");
                        let Some(Surface::GpuTexture(dst_surf)) = surfaces.get(&dst_id) else {
                            unreachable!();
                        };
                        match clear {
                            ClearOp::Clear(_) | ClearOp::DontCare => {
                                let mut encoder = self.ctx.device.create_command_encoder(
                                    &wgpu::CommandEncoderDescriptor {
                                        label: Some("raster_cpu_fallback_copy"),
                                    },
                                );
                                encoder.copy_texture_to_texture(
                                    tmp_tex.as_image_copy(),
                                    dst_surf.texture.as_image_copy(),
                                    wgpu::Extent3d {
                                        width: dst_w,
                                        height: dst_h,
                                        depth_or_array_layers: 1,
                                    },
                                );
                                self.ctx.queue.submit(Some(encoder.finish()));
                            }
                            ClearOp::Load => {
                                self.composite_external_texture_view(
                                    &tmp_view,
                                    &dst_surf.view,
                                    Some(&dst_surf.texture),
                                    dst_w,
                                    dst_h,
                                    None,
                                    1.0,
                                    true,
                                    crate::scene::BlendMode::Normal,
                                )?;
                            }
                        }
                        cpu_island_passes += 1;
                        cpu_island_pixels += u64::from(dst_w) * u64::from(dst_h);
                        cpu_island_upload_bytes += upload_bytes;
                        fallback_reasons.push(reason.to_string());
                    }
                }

                PassOp::Compute { kernel, params, .. } => {
                    if !matches!(
                        kernel.as_str(),
                        KERNEL_SEPARABLE_BOX_BLUR_H
                            | KERNEL_SEPARABLE_BOX_BLUR_V
                            | KERNEL_COLOR_MATRIX
                            | KERNEL_LUT_3D
                            | KERNEL_CHANNEL_TABLE
                            | KERNEL_POINT_COLOR
                            | KERNEL_PHOTO_FILTER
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
                            backend: "wgpu",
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
                    let (src_surf, dst_surf) = match (surfaces.get(&src_id), surfaces.get(&dst_id))
                    {
                        (Some(Surface::GpuTexture(s)), Some(Surface::GpuTexture(d))) => (s, d),
                        _ => {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Compute pass requires color texture resources".into(),
                            })
                        }
                    };
                    if kernel != KERNEL_RESAMPLE
                        && (src_surf.width != dst_surf.width || src_surf.height != dst_surf.height)
                    {
                        return Err(ExecutionError::SubmissionFailed {
                            pass: pid,
                            reason: "Compute source and destination dimensions must match".into(),
                        });
                    }
                    let mut encoder =
                        self.ctx
                            .device
                            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                label: Some("compute_pass_encoder"),
                            });
                    match kernel.as_str() {
                        KERNEL_SEPARABLE_BOX_BLUR_H | KERNEL_SEPARABLE_BOX_BLUR_V => {
                            let radius = params.first().copied().unwrap_or(0.0).max(0.0) as u32;
                            let edge_repeat = params.get(1).copied().unwrap_or(0.0) >= 0.5;
                            let vertical = kernel == KERNEL_SEPARABLE_BOX_BLUR_V;
                            self.encode_box_blur_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                radius,
                                vertical,
                                edge_repeat,
                            );
                        }
                        KERNEL_APPLY_MASK => {
                            let mask_id = pass.reads.get(1).copied().ok_or_else(|| {
                                ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "apply_mask requires a mask read resource".into(),
                                }
                            })?;
                            let Some(Surface::GpuTexture(mask_surf)) = surfaces.get(&mask_id)
                            else {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "apply_mask mask must be a color texture resource"
                                        .into(),
                                });
                            };
                            if mask_surf.width != dst_surf.width
                                || mask_surf.height != dst_surf.height
                            {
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
                            self.encode_apply_mask_compute(
                                &mut encoder,
                                &src_surf.view,
                                &mask_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                mode,
                            );
                        }
                        KERNEL_SHADOW_TINT => {
                            let color = [
                                params.first().copied().unwrap_or(0.0),
                                params.get(1).copied().unwrap_or(0.0),
                                params.get(2).copied().unwrap_or(0.0),
                                params.get(3).copied().unwrap_or(1.0),
                            ];
                            self.encode_shadow_tint_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                color,
                            );
                        }
                        KERNEL_CHROMATIC_ABERRATION => {
                            let dx = params.first().copied().unwrap_or(0.0);
                            let dy = params.get(1).copied().unwrap_or(0.0);
                            self.encode_chromatic_aberration_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                dx,
                                dy,
                            );
                        }
                        KERNEL_DISTORT => {
                            let mode = params
                                .first()
                                .copied()
                                .unwrap_or(0.0)
                                .round()
                                .clamp(0.0, 3.0) as u32;
                            let p0 = params.get(1).copied().unwrap_or(0.0);
                            let p1 = params.get(2).copied().unwrap_or(0.0);
                            self.encode_distort_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                mode,
                                p0,
                                p1,
                            );
                        }
                        KERNEL_GAUSSIAN_BLUR => {
                            let sigma = params.first().copied().unwrap_or(0.0).max(0.0);
                            let vertical = params.get(1).copied().unwrap_or(0.0) >= 0.5;
                            self.encode_gaussian_blur_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                sigma,
                                vertical,
                            );
                        }
                        KERNEL_SURFACE_BLUR => {
                            let radius =
                                params.first().copied().unwrap_or(0.0).max(0.0).round() as u32;
                            let threshold = params.get(1).copied().unwrap_or(1e-4).max(1e-4);
                            self.encode_surface_blur_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                radius,
                                threshold,
                            );
                        }
                        KERNEL_SHARPEN_COMBINE => {
                            let blur_id = pass.reads.get(1).copied().ok_or_else(|| {
                                ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "sharpen_combine requires a blurred read resource"
                                        .into(),
                                }
                            })?;
                            let Some(Surface::GpuTexture(blur_surf)) = surfaces.get(&blur_id)
                            else {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "sharpen_combine blur must be a color texture".into(),
                                });
                            };
                            if blur_surf.width != dst_surf.width
                                || blur_surf.height != dst_surf.height
                            {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason:
                                        "sharpen_combine blur dimensions must match destination"
                                            .into(),
                                });
                            }
                            let mode = params
                                .first()
                                .copied()
                                .unwrap_or(0.0)
                                .round()
                                .clamp(0.0, 2.0) as u32;
                            let p0 = params.get(1).copied().unwrap_or(0.0);
                            let p1 = params.get(2).copied().unwrap_or(0.0);
                            self.encode_sharpen_combine_compute(
                                &mut encoder,
                                &src_surf.view,
                                &blur_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                mode,
                                p0,
                                p1,
                            );
                        }
                        KERNEL_COLOR_MATRIX => {
                            let Some(matrix_slice) = params.get(..12) else {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "color_matrix requires 12 float parameters".into(),
                                });
                            };
                            let Ok(matrix): Result<[f32; 12], _> = matrix_slice.try_into() else {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "color_matrix requires 12 float parameters".into(),
                                });
                            };
                            self.encode_color_matrix_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                &matrix,
                            );
                        }
                        KERNEL_LUT_3D => {
                            let lut = decode_lut3d_params(params).map_err(|reason| {
                                ExecutionError::SubmissionFailed { pass: pid, reason }
                            })?;
                            self.encode_lut3d_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                &lut,
                            );
                        }
                        KERNEL_CHANNEL_TABLE | KERNEL_POINT_COLOR | KERNEL_PHOTO_FILTER => {
                            let (color_kernel, complete) = match kernel.as_str() {
                                KERNEL_CHANNEL_TABLE => {
                                    (ColorKernel::ChannelTable, params.len() == CHANNEL_TABLE_LEN)
                                }
                                KERNEL_POINT_COLOR => (
                                    ColorKernel::PointColor,
                                    params.first().is_some_and(|count| {
                                        params.len() > *count as usize * POINT_OP_STRIDE
                                    }),
                                ),
                                _ if params.first() == Some(&SEPARABLE_BLUR_KIND) => (
                                    ColorKernel::SeparableBlur,
                                    // Two arrays follow: the weights and their sums.
                                    params.get(1).is_some_and(|reach| {
                                        params.len() == 4 * *reach as usize + 5
                                    }),
                                ),
                                _ if params.first() == Some(&MOSAIC_KIND) => {
                                    (ColorKernel::Mosaic, params.len() == 2)
                                }
                                _ if params.first() == Some(&MORPHOLOGY_KIND) => (
                                    ColorKernel::Morphology,
                                    params
                                        .get(2)
                                        .is_some_and(|reach| params.len() == *reach as usize + 4),
                                ),
                                _ if params.first() == Some(&SHARPEN_KIND) => (
                                    ColorKernel::Sharpen,
                                    // The values of a blur, then three settings.
                                    params.get(1).is_some_and(|reach| {
                                        params.len() == 4 * *reach as usize + 8
                                    }),
                                ),
                                _ if params.first() == Some(&HISTOGRAM_KIND) => (
                                    ColorKernel::Histogram,
                                    params.get(2).is_some_and(|reach| {
                                        let table = if params[1] == 2.0 { 512 } else { 0 };
                                        params.len() == *reach as usize + 5 + table
                                    }),
                                ),
                                _ if params.first() == Some(&SHAPE_BLUR_KIND) => (
                                    ColorKernel::ShapeBlur,
                                    params.get(1).is_some_and(|spans| {
                                        params.len() == 3 * *spans as usize + 3
                                    }),
                                ),
                                _ if params.first() == Some(&VARIABLE_BLUR_KIND) => (
                                    ColorKernel::VariableBlur,
                                    variable_blur_levels(params).is_some(),
                                ),
                                _ if params.first() == Some(&RELIGHT_KIND) => {
                                    (ColorKernel::Relight, params.len() == 10)
                                }
                                _ if params.first() == Some(&REDUCE_NOISE_KIND) => {
                                    (ColorKernel::ReduceNoise, params.len() == 9)
                                }
                                _ if params.first() == Some(&MATTE_KIND) => {
                                    (ColorKernel::Matte, params.len() == 2)
                                }
                                _ if params.first() == Some(&OIL_PAINT_KIND) => {
                                    (ColorKernel::OilPaint, params.len() == 18)
                                }
                                _ if params.first() == Some(&LENS_BLUR_KIND) => {
                                    (ColorKernel::LensBlur, params.len() > 35)
                                }
                                _ if params.first() == Some(&EXTRUDE_KIND) => {
                                    (ColorKernel::Extrude, params.len() == 7)
                                }
                                _ if params.first() == Some(&CRYSTALLIZE_KIND) => {
                                    (ColorKernel::Crystallize, params.len() == 4)
                                }
                                _ => (
                                    ColorKernel::PhotoFilter,
                                    params.first().is_some_and(|kind| has_photo_entry(*kind)),
                                ),
                            };
                            if !complete {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "colour kernel parameters are truncated".into(),
                                });
                            }
                            self.encode_color_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                color_kernel,
                                params,
                            );
                        }
                        KERNEL_RESAMPLE => {
                            let bicubic =
                                params.first().copied().unwrap_or(RESAMPLE_MODE_BILINEAR) >= 0.5;
                            self.encode_resample_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                dst_surf.width,
                                dst_surf.height,
                                bicubic,
                            );
                        }
                        KERNEL_RADIAL_BLUR => {
                            let amount = params.first().copied().unwrap_or(0.0);
                            let spin = params.get(1).copied().unwrap_or(0.0) >= 0.5;
                            let center_x = params.get(2).copied().unwrap_or(0.5);
                            let center_y = params.get(3).copied().unwrap_or(0.5);
                            self.encode_radial_blur_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                amount,
                                spin,
                                center_x,
                                center_y,
                            );
                        }
                        KERNEL_MOTION_BLUR => {
                            let dx_total = params.first().copied().unwrap_or(0.0);
                            let dy_total = params.get(1).copied().unwrap_or(0.0);
                            let samples = params.get(2).copied().unwrap_or(16.0).round() as u32;
                            let kernel_kind = params.get(3).copied().unwrap_or(0.0).round() as u32;
                            self.encode_motion_blur_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                dx_total,
                                dy_total,
                                samples,
                                kernel_kind,
                            );
                        }
                        KERNEL_LENS_CORRECTION => {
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
                            self.encode_lens_correction_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                distortion,
                                vignette,
                                tca,
                                center,
                            );
                        }
                        KERNEL_DISPLACEMENT_MAP => {
                            let map_w = params.first().copied().unwrap_or(0.0).max(0.0) as u32;
                            let map_h = params.get(1).copied().unwrap_or(0.0).max(0.0) as u32;
                            let ch_x = params.get(2).copied().unwrap_or(0.0).round() as u32;
                            let ch_y = params.get(3).copied().unwrap_or(0.0).round() as u32;
                            let wrap = params.get(4).copied().unwrap_or(0.0).round() as u32;
                            let max_h = params.get(5).copied().unwrap_or(0.0);
                            let max_v = params.get(6).copied().unwrap_or(0.0);
                            let has_map = params.get(7).copied().unwrap_or(0.0) >= 0.5;
                            let mut map_words = Vec::new();
                            if has_map && params.len() > DISPLACEMENT_HEADER_LEN {
                                let pairs = &params[DISPLACEMENT_HEADER_LEN..];
                                map_words.reserve(pairs.len() / 2);
                                for chunk in pairs.chunks_exact(2) {
                                    let lo = chunk[0].clamp(0.0, 65535.0) as u32;
                                    let hi = chunk[1].clamp(0.0, 65535.0) as u32;
                                    map_words.push(lo | (hi << 16));
                                }
                            }
                            self.encode_displacement_map_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                map_w,
                                map_h,
                                ch_x,
                                ch_y,
                                wrap,
                                max_h,
                                max_v,
                                &map_words,
                            );
                        }
                        KERNEL_OPTICAL_GLOW_EXTRACT => {
                            let threshold = params.first().copied().unwrap_or(0.5);
                            self.encode_optical_glow_extract_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                threshold,
                            );
                        }
                        KERNEL_OPTICAL_GLOW_ACC => {
                            let oct_id = pass.reads.get(1).copied().ok_or_else(|| {
                                ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "optical_glow_acc requires an octave read resource"
                                        .into(),
                                }
                            })?;
                            let Some(Surface::GpuTexture(oct_surf)) = surfaces.get(&oct_id) else {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "optical_glow_acc octave must be a color texture"
                                        .into(),
                                });
                            };
                            let weight = params.first().copied().unwrap_or(1.0);
                            let init = params.get(1).copied().unwrap_or(0.0) >= 0.5;
                            self.encode_optical_glow_acc_compute(
                                &mut encoder,
                                &src_surf.view,
                                &oct_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                weight,
                                init,
                            );
                        }
                        KERNEL_OPTICAL_GLOW_BLEND => {
                            let glow_id = pass.reads.get(1).copied().ok_or_else(|| {
                                ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "optical_glow_blend requires a glow read resource"
                                        .into(),
                                }
                            })?;
                            let Some(Surface::GpuTexture(glow_surf)) = surfaces.get(&glow_id)
                            else {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "optical_glow_blend glow must be a color texture"
                                        .into(),
                                });
                            };
                            let intensity = params.first().copied().unwrap_or(1.0);
                            let blend_screen = params.get(1).copied().unwrap_or(0.0) >= 0.5;
                            let tint = [
                                params.get(2).copied().unwrap_or(1.0),
                                params.get(3).copied().unwrap_or(1.0),
                                params.get(4).copied().unwrap_or(1.0),
                                params.get(5).copied().unwrap_or(1.0),
                            ];
                            self.encode_optical_glow_blend_compute(
                                &mut encoder,
                                &src_surf.view,
                                &glow_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                intensity,
                                blend_screen,
                                tint,
                            );
                        }
                        KERNEL_FILM_GRAIN => {
                            let amount = params.first().copied().unwrap_or(0.0);
                            let size = params.get(1).copied().unwrap_or(25.0);
                            let roughness = params.get(2).copied().unwrap_or(50.0);
                            let half = |i: usize| params.get(i).copied().unwrap_or(0.0) as u32;
                            let seed = half(3) | (half(4) << 16);
                            self.encode_film_grain_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                amount,
                                size,
                                roughness,
                                seed,
                            );
                        }
                        KERNEL_HALATION_EXTRACT => {
                            let threshold = params.first().copied().unwrap_or(0.8);
                            self.encode_halation_extract_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                threshold,
                            );
                        }
                        KERNEL_HALATION_BLUR => {
                            let radius =
                                params.first().copied().unwrap_or(1.0).max(1.0).round() as u32;
                            let vertical = params.get(1).copied().unwrap_or(0.0) >= 0.5;
                            self.encode_halation_blur_compute(
                                &mut encoder,
                                &src_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                radius,
                                vertical,
                            );
                        }
                        KERNEL_HALATION_BLEND => {
                            let glow_id = pass.reads.get(1).copied().ok_or_else(|| {
                                ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "halation_blend requires a glow read resource".into(),
                                }
                            })?;
                            let Some(Surface::GpuTexture(glow_surf)) = surfaces.get(&glow_id)
                            else {
                                return Err(ExecutionError::SubmissionFailed {
                                    pass: pid,
                                    reason: "halation_blend glow must be a color texture".into(),
                                });
                            };
                            let intensity = params.first().copied().unwrap_or(0.0);
                            let tint = [
                                params.get(1).copied().unwrap_or(1.0),
                                params.get(2).copied().unwrap_or(0.25),
                                params.get(3).copied().unwrap_or(0.1),
                                params.get(4).copied().unwrap_or(1.0),
                            ];
                            self.encode_halation_blend_compute(
                                &mut encoder,
                                &src_surf.view,
                                &glow_surf.view,
                                &dst_surf.view,
                                src_surf.width,
                                src_surf.height,
                                intensity,
                                tint,
                            );
                        }
                        _ => {
                            return Err(ExecutionError::UnsupportedCapability {
                                backend: "wgpu",
                                pass: pid,
                                missing: vec!["compute_kernel"],
                            });
                        }
                    }
                    self.ctx.queue.submit(Some(encoder.finish()));

                    self.compute_pass_count.fetch_add(1, Ordering::Relaxed);
                    compute_passes += 1;
                    gpu_passes += 1;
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
                    let shader_scene = Scene { nodes: vec![node] };
                    let rendered = if *opacity >= 0.0
                        && *opacity <= 1.0
                        && *x >= 0.0
                        && *y >= 0.0
                        && *w > 0.0
                        && *h > 0.0
                        && *x + *w <= config.width as f32
                        && *y + *h <= config.height as f32
                        && shader_inline_opacity_supported(source)
                    {
                        self.render_shader_layers_direct(&shader_scene, config)?
                    } else {
                        self.render_shader_layers(&shader_scene, config)?
                    };
                    let Some(Surface::GpuTexture(dst_surf)) = surfaces.get(&dst_id) else {
                        return Err(ExecutionError::SubmissionFailed {
                            pass: pid,
                            reason: "Shader destination missing".into(),
                        });
                    };
                    let (tmp_tex, tmp_view) = self.upload_rgba_texture(
                        rendered.width(),
                        rendered.height(),
                        rendered.as_raw(),
                        "shader_segment_tex",
                    );
                    match clear {
                        ClearOp::Clear(_) | ClearOp::DontCare => {
                            let mut encoder = self.ctx.device.create_command_encoder(
                                &wgpu::CommandEncoderDescriptor {
                                    label: Some("shader_segment_copy"),
                                },
                            );
                            encoder.copy_texture_to_texture(
                                tmp_tex.as_image_copy(),
                                dst_surf.texture.as_image_copy(),
                                wgpu::Extent3d {
                                    width: dst_surf.width,
                                    height: dst_surf.height,
                                    depth_or_array_layers: 1,
                                },
                            );
                            self.ctx.queue.submit(Some(encoder.finish()));
                        }
                        ClearOp::Load => {
                            self.composite_external_texture_view(
                                &tmp_view,
                                &dst_surf.view,
                                Some(&dst_surf.texture),
                                dst_surf.width,
                                dst_surf.height,
                                None,
                                1.0,
                                false,
                                crate::scene::BlendMode::Normal,
                            )?;
                        }
                    }
                    gpu_passes += 1;
                }

                PassOp::Composite {
                    source,
                    opacity,
                    blend_mode,
                    region,
                } => {
                    let (src_surf, dst_surf) = match (surfaces.get(source), surfaces.get(&dst_id)) {
                        (Some(Surface::GpuTexture(s)), Some(Surface::GpuTexture(d))) => (s, d),
                        _ => {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Composite source/destination missing".into(),
                            })
                        }
                    };
                    self.composite_external_texture_view(
                        &src_surf.view,
                        &dst_surf.view,
                        Some(&dst_surf.texture),
                        dst_surf.width,
                        dst_surf.height,
                        *region,
                        *opacity,
                        true,
                        *blend_mode,
                    )?;

                    gpu_passes += 1;
                }

                PassOp::Copy { source, dst_origin } => {
                    let (src_surf, dst_surf) = match (surfaces.get(source), surfaces.get(&dst_id)) {
                        (Some(Surface::GpuTexture(s)), Some(Surface::GpuTexture(d))) => (s, d),
                        _ => {
                            return Err(ExecutionError::SubmissionFailed {
                                pass: pid,
                                reason: "Copy source/destination missing".into(),
                            })
                        }
                    };
                    let mut encoder =
                        self.ctx
                            .device
                            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                label: Some("copy_pass_encoder"),
                            });
                    encoder.copy_texture_to_texture(
                        src_surf.texture.as_image_copy(),
                        wgpu::ImageCopyTexture {
                            texture: &dst_surf.texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: dst_origin[0],
                                y: dst_origin[1],
                                z: 0,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::Extent3d {
                            width: src_surf.width,
                            height: src_surf.height,
                            depth_or_array_layers: 1,
                        },
                    );
                    self.ctx.queue.submit(Some(encoder.finish()));

                    gpu_passes += 1;
                }

                PassOp::FractalNoise {
                    config: noise,
                    origin,
                    size,
                    transform,
                } => {
                    let Some(Surface::GpuTexture(dst_surf)) = surfaces.get(&dst_id) else {
                        return Err(ExecutionError::SubmissionFailed {
                            pass: pid,
                            reason: "FractalNoise destination missing".into(),
                        });
                    };
                    let mut encoder =
                        self.ctx
                            .device
                            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                label: Some("fractal_noise_encoder"),
                            });
                    self.encode_fractal_noise(
                        &mut encoder,
                        &dst_surf.view,
                        dst_surf.width,
                        dst_surf.height,
                        noise,
                        *origin,
                        *size,
                        *transform,
                    );
                    self.ctx.queue.submit(Some(encoder.finish()));

                    self.compute_pass_count.fetch_add(1, Ordering::Relaxed);
                    compute_passes += 1;
                    gpu_passes += 1;
                }

                PassOp::CpuIsland {
                    scene,
                    bounds,
                    reason,
                } => {
                    self.check_cpu_island(config.frame, reason)?;
                    let Some(Surface::GpuTexture(dst_surf)) = surfaces.get(&dst_id) else {
                        return Err(ExecutionError::SubmissionFailed {
                            pass: pid,
                            reason: "CpuIsland destination missing".into(),
                        });
                    };
                    let island_w = dst_surf.width;
                    let island_h = dst_surf.height;
                    let ready = islands.as_mut().and_then(|islands| islands.take(pid));
                    let pixels = match ready {
                        Some(pixels) => pixels,
                        None => {
                            let job =
                                IslandJob::new(pid, scene, bounds.as_ref(), island_w, island_h);
                            let island_start = Instant::now();
                            let pixels = job.render(&self.fallback, config.fps)?;
                            cpu_render_ns += island_start.elapsed().as_nanos() as u64;
                            pixels
                        }
                    };
                    let upload_bytes = pixels.len() as u64;
                    self.ctx.queue.write_texture(
                        dst_surf.texture.as_image_copy(),
                        &pixels,
                        wgpu::ImageDataLayout {
                            offset: 0,
                            bytes_per_row: Some(island_w * 4),
                            rows_per_image: Some(island_h),
                        },
                        wgpu::Extent3d {
                            width: island_w,
                            height: island_h,
                            depth_or_array_layers: 1,
                        },
                    );
                    cpu_island_passes += 1;
                    cpu_island_pixels += u64::from(island_w) * u64::from(island_h);
                    cpu_island_upload_bytes += upload_bytes;
                    fallback_reasons.push(reason.clone());
                }
            }
        }

        if cpu_island_passes > 0 {
            self.cpu_island_frames.fetch_add(1, Ordering::Relaxed);
            self.cpu_island_pixels
                .fetch_add(cpu_island_pixels, Ordering::Relaxed);
            self.cpu_island_upload_bytes
                .fetch_add(cpu_island_upload_bytes, Ordering::Relaxed);
            if gpu_passes > 0 {
                if let Some(first_reason) = fallback_reasons.first() {
                    if let Ok(mut last) = self.last_cpu_fallback_reason.lock() {
                        *last = Some(first_reason.clone());
                    }
                }
            }
        }
        if gpu_passes > 0 {
            self.gpu_frame_count.fetch_add(1, Ordering::Relaxed);
        } else if cpu_island_passes > 0 {
            if let Some(first_reason) = fallback_reasons.first() {
                self.record_cpu_fallback(config.frame, first_reason.as_str())?;
            }
        }

        let out_id = plan
            .graph
            .output
            .ok_or(crate::render_ir::GraphValidationError::MissingOutput)?;
        let out_surf = match surfaces.remove(&out_id) {
            Some(Surface::GpuTexture(s)) => s,
            _ => {
                return Err(ExecutionError::ResourceAllocation {
                    resource: out_id,
                    reason: "graph output is not a color surface".into(),
                })
            }
        };
        // Every pass is submitted, so the other surfaces can serve the next
        // frame.
        for surface in std::mem::take(&mut surfaces).into_values() {
            if let Surface::GpuTexture(s) = surface {
                self.release_dag_texture(s.width, s.height, s.texture, s.view);
            }
        }
        let encode_submit_ns =
            (dag_start.elapsed().as_nanos() as u64).saturating_sub(cpu_render_ns);
        let cpu_render_ns = cpu_render_ns + prerendered_ns;
        let report = ExecutionReport {
            backend_name: "wgpu",
            passes_executed: plan.pass_order.len(),
            gpu_passes,
            compute_passes,
            cpu_island_passes,
            cpu_island_pixels,
            cpu_island_upload_bytes,
            transient_pool_slots: plan.transient_pool_slots,
            peak_transient_bytes: plan.peak_transient_bytes,
            fallback_reasons,
        };
        if defer_readback {
            // The caller copies the output out and waits for it later, so this
            // frame's GPU work overlaps the next frame's CPU work.
            return Ok((
                DagOutput::Deferred(DeferredDagFrame {
                    texture: out_surf.texture,
                    view: out_surf.view,
                    width: out_surf.width,
                    height: out_surf.height,
                    encode_submit_ns,
                    cpu_render_ns,
                    upload_bytes: cpu_island_upload_bytes,
                    cpu_fallback: gpu_passes == 0 && cpu_island_passes > 0,
                }),
                report,
            ));
        }
        let (out_img, readback) =
            self.readback_texture(&out_surf.texture, out_surf.width, out_surf.height)?;
        let readback_bytes = u64::from(out_surf.width) * u64::from(out_surf.height) * 4;
        self.release_dag_texture(
            out_surf.width,
            out_surf.height,
            out_surf.texture,
            out_surf.view,
        );
        if is_profiling {
            let total_frame_ns = dag_start.elapsed().as_nanos() as u64;
            self.record_profile_sample(FrameProfileSample {
                frame_idx: config.frame,
                scene_eval_ns: 0,
                decode_ns: 0,
                upload_ns: 0,
                upload_bytes: cpu_island_upload_bytes,
                compile_encode_ns: encode_submit_ns,
                scene_compile_ns: 0,
                encode_submit_ns,
                cpu_render_ns,
                submission_wait_ns: readback.wait_ns,
                gpu_exec_ns: None,
                readback_ns: readback.copy_ns,
                readback_bytes,
                video_encode_ns: 0,
                total_frame_ns,
                cpu_fallback: gpu_passes == 0 && cpu_island_passes > 0,
            });
            self.last_session_wall_ns
                .store(total_frame_ns, Ordering::Relaxed);
        }

        Ok((DagOutput::Image(out_img), report))
    }

    /// Run `plan` without waiting for its output when it takes the general
    /// multi-pass path: the output texture is returned for the caller to read
    /// back later. Returns `None`, doing nothing, for plans that take one of
    /// the single-pass fast paths; run those with
    /// [`RenderExecutor::execute_plan`].
    ///
    /// `islands` holds CPU islands already rendered by [`IslandJob::render`];
    /// islands it lacks are rendered here.
    pub(crate) fn submit_plan_deferred(
        &self,
        plan: &ExecutionPlan,
        config: &FrameConfig,
        islands: Option<PrerenderedIslands>,
    ) -> Result<Option<(DeferredDagFrame, ExecutionReport)>, ExecutionError> {
        self.check_plan_capabilities(plan)?;
        if !plan_uses_general_dag(plan) {
            return Ok(None);
        }
        match self.execute_general_dag(plan, config, true, islands)? {
            (DagOutput::Deferred(frame), report) => Ok(Some((frame, report))),
            (DagOutput::Image(_), _) => unreachable!("deferred readback returns the texture"),
        }
    }

    fn check_plan_capabilities(&self, plan: &ExecutionPlan) -> Result<(), ExecutionError> {
        let caps = <Self as RenderExecutor>::capabilities(self);
        if let Err(crate::render_ir::GraphValidationError::MissingCapabilities { pass, missing }) =
            plan.check_capabilities(caps.flags)
        {
            return Err(ExecutionError::UnsupportedCapability {
                backend: caps.backend_name,
                pass,
                missing,
            });
        }
        Ok(())
    }

    /// Run the general multi-pass path and wait for its output.
    pub(crate) fn execute_general_dag_now(
        &self,
        plan: &ExecutionPlan,
        config: &FrameConfig,
        islands: Option<PrerenderedIslands>,
    ) -> Result<(RgbaImage, ExecutionReport), ExecutionError> {
        match self.execute_general_dag(plan, config, false, islands)? {
            (DagOutput::Image(image), report) => Ok((image, report)),
            (DagOutput::Deferred(_), _) => unreachable!("immediate readback returns the image"),
        }
    }
}

/// Output of the general multi-pass path.
enum DagOutput {
    Image(RgbaImage),
    Deferred(DeferredDagFrame),
}

/// A multi-pass frame whose GPU work is submitted but not yet read back.
pub(crate) struct DeferredDagFrame {
    /// The graph output. The queue keeps it alive until submitted work that
    /// uses it completes, so a copy encoded later is safe.
    pub(crate) texture: wgpu::Texture,
    pub(crate) view: wgpu::TextureView,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) encode_submit_ns: u64,
    pub(crate) cpu_render_ns: u64,
    pub(crate) upload_bytes: u64,
    pub(crate) cpu_fallback: bool,
}

/// A bounded CPU island of a plan, with what it needs to render away from
/// the GPU: on a worker thread, while the stream goes on with other frames.
pub(crate) struct IslandJob {
    pass: PassId,
    nodes: Vec<SceneNode>,
    width: u32,
    height: u32,
}

impl IslandJob {
    fn new(
        pass: PassId,
        scene: &crate::scene::Scene,
        bounds: Option<&crate::render_ir::RectBounds>,
        width: u32,
        height: u32,
    ) -> Self {
        // A bounded island renders into a texture the size of its bounds.
        let nodes = match bounds {
            Some(b) => vec![SceneNode::Group {
                transform: crate::scene::Transform2D::translate(-b.x, -b.y),
                opacity: 1.0,
                children: scene.nodes.clone(),
            }],
            None => scene.nodes.clone(),
        };
        Self {
            pass,
            nodes,
            width,
            height,
        }
    }

    /// The island jobs of `plan`, in pass order. Empty when it has none.
    pub(crate) fn from_plan(plan: &ExecutionPlan) -> Vec<Self> {
        plan.pass_order
            .iter()
            .filter_map(|pid| plan.graph.pass(*pid))
            .filter_map(|pass| {
                let PassOp::CpuIsland { scene, bounds, .. } = &pass.op else {
                    return None;
                };
                let dst = plan
                    .graph
                    .resources
                    .iter()
                    .find(|r| r.id == pass.writes[0])?;
                Some(Self::new(
                    pass.id,
                    scene,
                    bounds.as_ref(),
                    dst.width,
                    dst.height,
                ))
            })
            .collect()
    }

    /// Render the island to premultiplied RGBA pixels.
    pub(crate) fn render(&self, cpu: &TinySkiaBackend, fps: f64) -> Result<Vec<u8>, RasterError> {
        let mut pixmap =
            Pixmap::new(self.width, self.height).ok_or_else(|| RasterError::Frame {
                frame: 0,
                reason: format!("invalid CPU island size {}x{}", self.width, self.height),
            })?;
        cpu.render_nodes_into_pixmap(&mut pixmap, &self.nodes, fps)?;
        Ok(pixmap.take())
    }

    /// Render every job, as a worker thread does for a frame.
    pub(crate) fn render_all(
        jobs: &[Self],
        cpu: &TinySkiaBackend,
        fps: f64,
    ) -> Result<PrerenderedIslands, RasterError> {
        let started = Instant::now();
        let pixels = jobs
            .iter()
            .map(|job| Ok((job.pass, job.render(cpu, fps)?)))
            .collect::<Result<_, RasterError>>()?;
        Ok(PrerenderedIslands {
            pixels,
            cpu_render_ns: started.elapsed().as_nanos() as u64,
        })
    }
}

/// CPU islands of one frame, rendered ahead by [`IslandJob::render_all`].
pub(crate) struct PrerenderedIslands {
    pixels: Vec<(PassId, Vec<u8>)>,
    cpu_render_ns: u64,
}

impl PrerenderedIslands {
    fn take(&mut self, pass: PassId) -> Option<Vec<u8>> {
        let idx = self.pixels.iter().position(|(id, _)| *id == pass)?;
        Some(self.pixels.swap_remove(idx).1)
    }
}

/// Whether [`RenderExecutor::execute_plan`] runs `plan` on the general
/// multi-pass path rather than one of its single-pass fast paths. It depends
/// only on the plan's shape, so the stream can decide up front whether a
/// frame's readback can be deferred. `execute_plan` routes by this same
/// function, so the two cannot disagree.
pub(crate) fn plan_uses_general_dag(plan: &ExecutionPlan) -> bool {
    let passes: Vec<&_> = plan
        .pass_order
        .iter()
        .filter_map(|pid| plan.graph.pass(*pid))
        .collect();
    let is_shader = |op: &PassOp| matches!(op, PassOp::Shader { .. });
    // Fast path 1: a single full-frame CPU island.
    if let [pass] = passes.as_slice() {
        if matches!(pass.op, PassOp::CpuIsland { bounds: None, .. }) {
            return false;
        }
    }
    // Fast path 2: only shader passes.
    if !passes.is_empty() && passes.iter().all(|p| is_shader(&p.op)) {
        return false;
    }
    // Fast path 3: a base raster, a layer raster and a normal composite of it.
    if let [p0, p1, p2] = passes.as_slice() {
        if let (
            PassOp::Raster2D {
                path_mask: None, ..
            },
            PassOp::Raster2D {
                path_mask: None, ..
            },
            PassOp::Composite {
                source,
                blend_mode: crate::scene::BlendMode::Normal,
                region: None,
                ..
            },
        ) = (&p0.op, &p1.op, &p2.op)
        {
            if p1.writes.first() == Some(source) && p0.writes.first() == p2.writes.first() {
                return false;
            }
        }
    }
    // Fast path 4: one raster pass, optionally followed by shader passes.
    if let Some((first, rest)) = passes.split_first() {
        if matches!(
            first.op,
            PassOp::Raster2D {
                path_mask: None,
                ..
            }
        ) && rest.iter().all(|p| is_shader(&p.op))
        {
            return false;
        }
    }
    // Fast path 5: a path mask feeding one raster pass.
    if let [p0, p1] = passes.as_slice() {
        if let (
            PassOp::PathMask { .. },
            PassOp::Raster2D {
                path_mask: Some(mask_id),
                ..
            },
        ) = (&p0.op, &p1.op)
        {
            if p0.writes.first() == Some(mask_id) {
                return false;
            }
        }
    }
    true
}

impl RenderExecutor for WgpuBackend {
    fn capabilities(&self) -> ExecutorCapabilities {
        let mut flags = CapabilityFlags::RASTER_2D_ANALYTIC
            .union(CapabilityFlags::RASTER_2D_MESH)
            .union(CapabilityFlags::RASTER_2D_IMAGE)
            .union(CapabilityFlags::RASTER_2D_TEXT)
            .union(CapabilityFlags::BLEND_BASIC)
            .union(CapabilityFlags::OFFSCREEN_COMPOSITE)
            .union(CapabilityFlags::PATH_MASK)
            .union(CapabilityFlags::SHADER_PASS)
            .union(CapabilityFlags::COMPUTE_PASS)
            .union(CapabilityFlags::EXTENDED_KERNELS)
            .union(CapabilityFlags::COLOR_KERNELS)
            .union(CapabilityFlags::COPY_OP)
            .union(CapabilityFlags::CPU_ISLAND)
            .union(CapabilityFlags::PROCEDURAL_NOISE);
        if self.ctx.supports_timestamp_queries {
            flags = flags.union(CapabilityFlags::TIMESTAMP_QUERY);
        }
        ExecutorCapabilities {
            backend_name: "wgpu",
            flags,
            max_texture_dimension_2d: self.ctx.max_texture_dimension_2d,
            supported_formats: vec![PixelFormat::Rgba8Unorm, PixelFormat::R8Unorm],
            supports_msaa: true,
            supports_timestamp_queries: self.ctx.supports_timestamp_queries,
        }
    }

    fn execute_plan(
        &self,
        plan: &ExecutionPlan,
        config: &FrameConfig,
    ) -> Result<(RgbaImage, ExecutionReport), ExecutionError> {
        self.ctx.ensure_device_alive()?;
        let caps = <Self as RenderExecutor>::capabilities(self);
        self.check_plan_capabilities(plan)?;
        // The fast paths below cover exactly the shapes this rejects.
        if plan_uses_general_dag(plan) {
            return self.execute_general_dag_now(plan, config, None);
        }

        let ordered_passes: Vec<&_> = plan
            .pass_order
            .iter()
            .filter_map(|pid| plan.graph.pass(*pid))
            .collect();

        // Fast path 1: single full-frame CpuIsland pass.
        if let [pass] = ordered_passes.as_slice() {
            if let PassOp::CpuIsland {
                scene,
                bounds: None,
                reason,
            } = &pass.op
            {
                self.record_cpu_fallback(config.frame, reason.as_str())?;
                let is_profiling = self.is_profiling_enabled();
                let frame_started = Instant::now();
                let fb_start = if is_profiling {
                    Some(Instant::now())
                } else {
                    None
                };
                let img = self.fallback.render_frame(scene, config)?;
                let fb_render_ns = fb_start.map(|t| t.elapsed().as_nanos() as u64).unwrap_or(0);
                if is_profiling {
                    let total_ns = frame_started.elapsed().as_nanos() as u64;
                    self.record_profile_sample(FrameProfileSample {
                        frame_idx: config.frame,
                        scene_eval_ns: 0,
                        decode_ns: 0,
                        upload_ns: 0,
                        upload_bytes: 0,
                        compile_encode_ns: fb_render_ns,
                        scene_compile_ns: 0,
                        encode_submit_ns: 0,
                        cpu_render_ns: fb_render_ns,
                        submission_wait_ns: 0,
                        gpu_exec_ns: None,
                        readback_ns: 0,
                        readback_bytes: 0,
                        video_encode_ns: 0,
                        total_frame_ns: total_ns,
                        cpu_fallback: true,
                    });
                    self.last_session_wall_ns.store(total_ns, Ordering::Relaxed);
                }
                let pixels = u64::from(config.width) * u64::from(config.height);
                return Ok((
                    img,
                    ExecutionReport {
                        backend_name: caps.backend_name,
                        passes_executed: 1,
                        gpu_passes: 0,
                        compute_passes: 0,
                        cpu_island_passes: 1,
                        cpu_island_pixels: pixels,
                        cpu_island_upload_bytes: 0,
                        transient_pool_slots: plan.transient_pool_slots,
                        peak_transient_bytes: plan.peak_transient_bytes,
                        fallback_reasons: vec![reason.clone()],
                    },
                ));
            }
        }

        // Fast path 2: pure Shader passes targeting output.
        if !ordered_passes.is_empty()
            && ordered_passes
                .iter()
                .all(|p| matches!(p.op, PassOp::Shader { .. }))
        {
            let shader_nodes: Vec<SceneNode> = ordered_passes
                .iter()
                .map(|p| match &p.op {
                    PassOp::Shader {
                        x,
                        y,
                        w,
                        h,
                        source,
                        time,
                        params,
                        opacity,
                        ..
                    } => SceneNode::Shader {
                        x: *x,
                        y: *y,
                        w: *w,
                        h: *h,
                        source: source.clone(),
                        time: *time,
                        params: *params,
                        opacity: *opacity,
                    },
                    _ => unreachable!(),
                })
                .collect();
            let img = self.execute_shader_passes(&shader_nodes, config)?;
            return Ok((
                img,
                ExecutionReport {
                    backend_name: caps.backend_name,
                    passes_executed: ordered_passes.len(),
                    gpu_passes: ordered_passes.len(),
                    compute_passes: 0,
                    cpu_island_passes: 0,
                    cpu_island_pixels: 0,
                    cpu_island_upload_bytes: 0,
                    transient_pool_slots: plan.transient_pool_slots,
                    peak_transient_bytes: plan.peak_transient_bytes,
                    fallback_reasons: Vec::new(),
                },
            ));
        }

        // Fast path 3: 3-pass trailing overlap texture layer composite.
        if let [p0, p1, p2] = ordered_passes.as_slice() {
            if let (
                PassOp::Raster2D {
                    scene: base_scene,
                    path_mask: None,
                    ..
                },
                PassOp::Raster2D {
                    scene: layer_scene,
                    path_mask: None,
                    ..
                },
                PassOp::Composite {
                    source,
                    opacity,
                    blend_mode: crate::scene::BlendMode::Normal,
                    region: None,
                },
            ) = (&p0.op, &p1.op, &p2.op)
            {
                if p1.writes.first() == Some(source) && p0.writes.first() == p2.writes.first() {
                    if let Ok(img) = self.render_trailing_overlap_layer(
                        base_scene,
                        layer_scene,
                        *opacity,
                        config,
                    ) {
                        return Ok((
                            img,
                            ExecutionReport {
                                backend_name: caps.backend_name,
                                passes_executed: 3,
                                gpu_passes: 3,
                                compute_passes: 0,
                                cpu_island_passes: 0,
                                cpu_island_pixels: 0,
                                cpu_island_upload_bytes: 0,
                                transient_pool_slots: plan.transient_pool_slots,
                                peak_transient_bytes: plan.peak_transient_bytes,
                                fallback_reasons: Vec::new(),
                            },
                        ));
                    }
                    let mut combined_nodes = base_scene.nodes.clone();
                    combined_nodes.push(SceneNode::Layer {
                        opacity: *opacity,
                        blend_mode: crate::scene::BlendMode::Normal,
                        clip: None,
                        mask: None,
                        mask_mode: crate::scene::MaskMode::Alpha,
                        filters: Vec::new(),
                        shadow: None,
                        children: layer_scene.nodes.clone(),
                    });
                    let combined_scene = Scene {
                        nodes: combined_nodes,
                    };
                    let reason = gpu_fallback_reason(&combined_scene);
                    if reason == "overlapping texture layer requires offscreen compositing" {
                        let _ = self.offscreen_layer_slot(config.width, config.height);
                    }
                    self.record_cpu_fallback(config.frame, reason)?;
                    let img = self.fallback.render_frame(&combined_scene, config)?;
                    return Ok((
                        img,
                        ExecutionReport {
                            backend_name: caps.backend_name,
                            passes_executed: 3,
                            gpu_passes: 0,
                            compute_passes: 0,
                            cpu_island_passes: 1,
                            cpu_island_pixels: u64::from(config.width) * u64::from(config.height),
                            cpu_island_upload_bytes: 0,
                            transient_pool_slots: plan.transient_pool_slots,
                            peak_transient_bytes: plan.peak_transient_bytes,
                            fallback_reasons: vec![reason.to_string()],
                        },
                    ));
                }
            }
        }

        // Fast path 4: single Raster2D pass (+ optional trailing inline-opacity Shader suffix).
        if let Some((first, rest)) = ordered_passes.split_first() {
            if let PassOp::Raster2D {
                scene,
                path_mask: None,
                ..
            } = &first.op
            {
                if rest.iter().all(|p| matches!(p.op, PassOp::Shader { .. })) {
                    let shader_nodes: Vec<SceneNode> = rest
                        .iter()
                        .map(|p| match &p.op {
                            PassOp::Shader {
                                x,
                                y,
                                w,
                                h,
                                source,
                                time,
                                params,
                                opacity,
                                ..
                            } => SceneNode::Shader {
                                x: *x,
                                y: *y,
                                w: *w,
                                h: *h,
                                source: source.clone(),
                                time: *time,
                                params: *params,
                                opacity: *opacity,
                            },
                            _ => unreachable!(),
                        })
                        .collect();
                    let full_scene = if shader_nodes.is_empty() {
                        None
                    } else {
                        let mut nodes = scene.nodes.clone();
                        nodes.extend(shader_nodes.iter().cloned());
                        Some(Scene { nodes })
                    };
                    let suffix = (!shader_nodes.is_empty()).then_some(shader_nodes.as_slice());
                    let (img, islands, reason) = self.execute_single_raster_with_optional_shaders(
                        scene,
                        None,
                        suffix,
                        config,
                        full_scene.as_ref(),
                    )?;
                    return Ok((
                        img,
                        ExecutionReport {
                            backend_name: caps.backend_name,
                            passes_executed: ordered_passes.len(),
                            gpu_passes: if islands == 0 {
                                ordered_passes.len()
                            } else {
                                0
                            },
                            compute_passes: 0,
                            cpu_island_passes: islands,
                            cpu_island_pixels: if islands > 0 {
                                u64::from(config.width) * u64::from(config.height)
                            } else {
                                0
                            },
                            cpu_island_upload_bytes: 0,
                            transient_pool_slots: plan.transient_pool_slots,
                            peak_transient_bytes: plan.peak_transient_bytes,
                            fallback_reasons: reason.into_iter().collect(),
                        },
                    ));
                }
            }
        }

        // Fast path 5: explicit PathMask -> Raster2D two-pass graph.
        if let [p0, p1] = ordered_passes.as_slice() {
            if let (
                PassOp::PathMask { path_d, transform },
                PassOp::Raster2D {
                    scene,
                    path_mask: Some(mask_id),
                    ..
                },
            ) = (&p0.op, &p1.op)
            {
                if p0.writes.first() == Some(mask_id) {
                    let mask =
                        gpu_path_mask_from_svg(path_d, transform.to_tiny_skia(), Color::WHITE)
                            .ok_or_else(|| ExecutionError::SubmissionFailed {
                                pass: PassId(p0.id.0),
                                reason: "failed to tessellate PathMask SVG path".into(),
                            })?;
                    let (img, islands, reason) = self.execute_single_raster_with_optional_shaders(
                        scene,
                        Some(mask),
                        None,
                        config,
                        None,
                    )?;
                    return Ok((
                        img,
                        ExecutionReport {
                            backend_name: caps.backend_name,
                            passes_executed: 2,
                            gpu_passes: if islands == 0 { 2 } else { 0 },
                            compute_passes: 0,
                            cpu_island_passes: islands,
                            cpu_island_pixels: if islands > 0 {
                                u64::from(config.width) * u64::from(config.height)
                            } else {
                                0
                            },
                            cpu_island_upload_bytes: 0,
                            transient_pool_slots: plan.transient_pool_slots,
                            peak_transient_bytes: plan.peak_transient_bytes,
                            fallback_reasons: reason.into_iter().collect(),
                        },
                    ));
                }
            }
        }

        // Not reached while `plan_uses_general_dag` mirrors the fast paths
        // (a test checks it); the general path is correct for any plan.
        self.execute_general_dag_now(plan, config, None)
    }
}
