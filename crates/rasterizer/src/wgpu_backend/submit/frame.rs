//! Frame submission: records and submits the command buffers for one frame.

use super::*;

impl WgpuBackend {
    pub(crate) fn submit_frame_to_slot(
        &self,
        submission: FrameSubmission<'_>,
    ) -> Result<SubmittedFrame, RasterError> {
        let readback = submission.readback;
        let slot = submission.slot;
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame_encoder"),
            });
        self.encode_frame_to_slot(submission, &mut encoder)?;
        let submission_index = self.ctx.queue.submit(Some(encoder.finish()));
        let query_rx = if self.is_profiling_enabled() && readback {
            if let Some(readback_buf) = &slot.query_readback_buffer {
                let (tx, rx) = std::sync::mpsc::channel();
                readback_buf
                    .slice(..)
                    .map_async(wgpu::MapMode::Read, move |result| {
                        let _ = tx.send(result);
                    });
                Some(rx)
            } else {
                None
            }
        } else {
            None
        };
        let rx = if readback {
            let (tx, rx) = std::sync::mpsc::channel();
            slot.readback
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    let _ = tx.send(result);
                });
            Some(rx)
        } else {
            None
        };
        Ok(SubmittedFrame {
            submission_index,
            readback_rx: rx,
            query_rx,
        })
    }

    /// Encode one frame into `encoder` without submitting it. The caller owns
    /// ordering and submission, which lets the multi-pass executor batch
    /// several passes into a single queue submission.
    pub(crate) fn encode_frame_to_slot(
        &self,
        submission: FrameSubmission<'_>,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<(), RasterError> {
        let commands = submission.commands;
        let path_mask = submission.path_mask;
        let width = submission.width;
        let height = submission.height;
        let sampling_fps = submission.sampling_fps;
        let slot = submission.slot;
        let shader_suffix = submission.shader_suffix;
        let readback = submission.readback;
        let device = &self.ctx.device;
        let queue = &self.ctx.queue;
        let target_texture = submission.target_texture.unwrap_or(&slot.texture);
        let target_view = submission.target_view.unwrap_or(&slot.texture_view);

        // Globals uniform: reuse the per-slot buffer and bind group rather than
        // creating and binding a new uniform buffer every frame.
        let globals_data: [f32; 4] = [width as f32, height as f32, 0.0, 0.0];
        queue.write_buffer(&slot.globals_buffer, 0, bytemuck_cast(&globals_data));
        // Darken/lighten draws read the frame as it was before them, so the
        // frame is split into passes and the resolved target is copied here
        // before each run of such draws. Reuse the per-slot backdrop texture.
        let segments = backdrop_segments(commands);
        let needs_backdrop = segments.iter().any(|(_, reads)| *reads);
        let mut backdrop_guard = needs_backdrop.then(|| slot.backdrop_state.borrow_mut());
        if let Some(guard) = backdrop_guard.as_mut() {
            if guard.is_none() {
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("backdrop_texture"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: RENDER_FORMAT,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("backdrop_globals_bg"),
                    layout: &self.ctx.globals_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: slot.globals_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                    ],
                });
                **guard = Some(GpuBackdropSlot {
                    _texture: texture,
                    _view: view,
                    bind_group,
                });
            }
        }
        let globals_bg = match backdrop_guard.as_ref() {
            Some(guard) => &guard.as_ref().expect("backdrop initialized").bind_group,
            None => &slot.globals_bind_group,
        };

        let mut all_instances: Vec<GpuInstance> = commands.iter().map(|c| *c.instance()).collect();
        let mut image_resources = Vec::with_capacity(commands.len());
        let atlas_snapshot = self.fallback.take_text_atlas_snapshot();
        let atlas_resource = self.gpu_text_atlas(&atlas_snapshot);
        for (index, command) in commands.iter().enumerate() {
            let (source, fit) = match command {
                DrawCommand::Image { src, fit, .. } => (self.gpu_image(src)?, *fit),
                DrawCommand::Video {
                    src,
                    time,
                    looped,
                    fit,
                    ..
                } => (self.gpu_video(src, *time, sampling_fps, *looped)?, *fit),
                DrawCommand::Lottie { key, image, .. } => {
                    (self.gpu_pixels(key, image)?, ImageFit::Contain)
                }
                DrawCommand::Gif {
                    key, image, fit, ..
                } => (self.gpu_pixels(key, image)?, *fit),
                DrawCommand::Emoji { key, image, .. } => {
                    (self.gpu_pixels(key, image)?, ImageFit::Fill)
                }
                DrawCommand::AudioVisualizer { key, image, .. } => {
                    (self.gpu_pixels(key, image)?, ImageFit::Fill)
                }
                DrawCommand::Text { entry, .. } => {
                    all_instances[index].params[0] = entry.x as f32 / atlas_snapshot.width as f32;
                    all_instances[index].params[1] = entry.y as f32 / atlas_snapshot.height as f32;
                    all_instances[index].params[2] =
                        (entry.x + entry.width) as f32 / atlas_snapshot.width as f32;
                    all_instances[index].params[3] =
                        (entry.y + entry.height) as f32 / atlas_snapshot.height as f32;
                    image_resources.push(None);
                    continue;
                }
                _ => {
                    image_resources.push(None);
                    continue;
                }
            };
            let placement = image_placement(
                fit,
                source.width as f32,
                source.height as f32,
                all_instances[index].shape_bounds[0],
                all_instances[index].shape_bounds[1],
                all_instances[index].shape_bounds[2],
                all_instances[index].shape_bounds[3],
            )
            .ok_or_else(|| RasterError::ImageAsset {
                path: "video/image".into(),
                reason: "invalid image placement dimensions".into(),
            })?;
            all_instances[index].bounds = placement.destination;
            all_instances[index].shape_bounds = placement.destination;
            all_instances[index].params[0..4].copy_from_slice(&placement.source_uv);

            image_resources.push(Some(source));
        }

        let path_mask_instance_index = all_instances.len() as u32;
        if let Some(path_mask) = path_mask {
            all_instances.push(path_mask.instance);
        }

        if !all_instances.is_empty() {
            let bytes = bytemuck_cast(&all_instances);
            let needed = bytes.len();
            let mut guard = slot.instance_state.borrow_mut();
            let reallocate = guard.as_ref().is_none_or(|state| state.capacity < needed);
            if reallocate {
                let capacity = needed.max(256).next_power_of_two();
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("instances_storage_buf"),
                    size: capacity as u64,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("instances_bg"),
                    layout: &self.ctx.instance_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
                    }],
                });
                *guard = Some(GpuInstanceBuffer {
                    buffer,
                    bind_group,
                    capacity,
                });
            }
            let state = guard.as_mut().expect("instance buffer allocated");
            queue.write_buffer(&state.buffer, 0, bytes);
            let instance_bg = &guard
                .as_ref()
                .expect("instance buffer allocated")
                .bind_group;

            let dummy_image_bg = &self.ctx.dummy_image_bg;
            let default_path_mask_bg = &self.ctx.default_path_mask_bg;

            let owned_path_mask = if path_mask.is_some() {
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("path_mask_texture"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R8Unorm,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
                let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("path_mask_bg"),
                    layout: &self.ctx.path_mask_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&sampler),
                        },
                    ],
                });
                Some((view, bg))
            } else {
                None
            };
            let path_mask_bg = owned_path_mask
                .as_ref()
                .map(|(_, bg)| bg)
                .unwrap_or(default_path_mask_bg);

            let mesh_buffers: Vec<Option<(wgpu::Buffer, wgpu::Buffer)>> = commands
                .iter()
                .map(|cmd| match cmd {
                    DrawCommand::Mesh {
                        vertices, indices, ..
                    } => {
                        let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("path_vertices"),
                            contents: bytemuck_cast(vertices),
                            usage: wgpu::BufferUsages::VERTEX,
                        });
                        let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("path_indices"),
                            contents: bytemuck_cast(indices),
                            usage: wgpu::BufferUsages::INDEX,
                        });
                        Some((vb, ib))
                    }
                    DrawCommand::Analytic { .. }
                    | DrawCommand::Image { .. }
                    | DrawCommand::Video { .. }
                    | DrawCommand::Lottie { .. }
                    | DrawCommand::Gif { .. }
                    | DrawCommand::Emoji { .. }
                    | DrawCommand::AudioVisualizer { .. }
                    | DrawCommand::Text { .. } => None,
                })
                .collect();

            let path_mask_buffers = path_mask.map(|mask| {
                let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("path_mask_vertices"),
                    contents: bytemuck_cast(&mask.vertices),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("path_mask_indices"),
                    contents: bytemuck_cast(&mask.indices),
                    usage: wgpu::BufferUsages::INDEX,
                });
                (vertex_buffer, index_buffer)
            });

            if let (Some(mask), Some((vertex_buffer, index_buffer)), Some((path_mask_view, _))) = (
                path_mask,
                path_mask_buffers.as_ref(),
                owned_path_mask.as_ref(),
            ) {
                let mut mask_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("path_mask_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: path_mask_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                mask_pass.set_pipeline(&self.ctx.path_mask_pipeline);
                mask_pass.set_bind_group(0, &globals_bg, &[]);
                mask_pass.set_bind_group(1, &instance_bg, &[]);
                mask_pass.set_bind_group(2, dummy_image_bg, &[]);
                mask_pass.set_bind_group(3, default_path_mask_bg, &[]);
                mask_pass.set_vertex_buffer(0, vertex_buffer.slice(..));
                mask_pass.set_index_buffer(index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                mask_pass.draw_indexed(
                    0..mask.indices.len() as u32,
                    0,
                    path_mask_instance_index..path_mask_instance_index + 1,
                );
            }

            let last_segment = segments.len() - 1;
            for (segment_index, (range, reads_backdrop)) in segments.iter().enumerate() {
                if *reads_backdrop {
                    let backdrop_texture = &backdrop_guard
                        .as_ref()
                        .expect("backdrop allocated for its segments")
                        .as_ref()
                        .expect("backdrop initialized")
                        ._texture;
                    encoder.copy_texture_to_texture(
                        target_texture.as_image_copy(),
                        backdrop_texture.as_image_copy(),
                        wgpu::Extent3d {
                            width,
                            height,
                            depth_or_array_layers: 1,
                        },
                    );
                }
                let timestamp_writes = if self.is_profiling_enabled() {
                    slot.query_set
                        .as_ref()
                        .map(|qs| wgpu::RenderPassTimestampWrites {
                            query_set: qs,
                            beginning_of_pass_write_index: (segment_index == 0).then_some(0),
                            end_of_pass_write_index: (segment_index == last_segment).then_some(1),
                        })
                } else {
                    None
                };

                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("frame_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &slot.msaa_view,
                        resolve_target: Some(target_view),
                        ops: wgpu::Operations {
                            load: if segment_index == 0 {
                                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                            } else {
                                wgpu::LoadOp::Load
                            },
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes,
                    occlusion_query_set: None,
                });

                pass.set_bind_group(0, &globals_bg, &[]);
                pass.set_bind_group(1, &instance_bg, &[]);
                pass.set_bind_group(2, dummy_image_bg, &[]);
                pass.set_bind_group(3, path_mask_bg, &[]);

                let end = range.end;
                let mut i = range.start;
                while i < end {
                    match &commands[i] {
                        DrawCommand::Analytic { .. } => {
                            let start = i;
                            while i < end
                                && matches!(commands[i], DrawCommand::Analytic { .. })
                                && commands[i].instance().kind_data[2]
                                    == commands[start].instance().kind_data[2]
                            {
                                i += 1;
                            }
                            let pipeline = match commands[start].instance().kind_data[2] {
                                1 => &self.ctx.multiply_pipeline,
                                2 => &self.ctx.screen_pipeline,
                                3 | 4 => &self.ctx.backdrop_blend_pipeline,
                                _ => &self.ctx.pipeline,
                            };
                            pass.set_pipeline(pipeline);
                            pass.draw(0..6, start as u32..i as u32);
                        }
                        DrawCommand::Mesh { indices, .. } => {
                            let (vb, ib) =
                                mesh_buffers[i].as_ref().expect("mesh buffers allocated");
                            let pipeline = match commands[i].instance().kind_data[2] {
                                1 => &self.ctx.multiply_mesh_pipeline,
                                2 => &self.ctx.screen_mesh_pipeline,
                                3 | 4 => &self.ctx.backdrop_blend_mesh_pipeline,
                                _ => &self.ctx.mesh_pipeline,
                            };
                            pass.set_pipeline(pipeline);
                            pass.set_vertex_buffer(0, vb.slice(..));
                            pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                            pass.draw_indexed(0..indices.len() as u32, 0, i as u32..i as u32 + 1);
                            i += 1;
                        }
                        DrawCommand::Image { .. }
                        | DrawCommand::Video { .. }
                        | DrawCommand::Lottie { .. }
                        | DrawCommand::Gif { .. }
                        | DrawCommand::Emoji { .. }
                        | DrawCommand::AudioVisualizer { .. }
                        | DrawCommand::Text { .. } => {
                            if matches!(commands[i], DrawCommand::Text { .. }) {
                                let pipeline = match commands[i].instance().kind_data[2] {
                                    1 => &self.ctx.multiply_text_pipeline,
                                    2 => &self.ctx.screen_text_pipeline,
                                    3 | 4 => &self.ctx.backdrop_blend_text_pipeline,
                                    _ => &self.ctx.text_pipeline,
                                };
                                pass.set_pipeline(pipeline);
                                pass.set_bind_group(2, &atlas_resource.bind_group, &[]);
                            } else {
                                let pipeline = match commands[i].instance().kind_data[2] {
                                    1 => &self.ctx.multiply_image_pipeline,
                                    2 => &self.ctx.screen_image_pipeline,
                                    3 | 4 => &self.ctx.backdrop_blend_image_pipeline,
                                    _ => &self.ctx.image_pipeline,
                                };
                                pass.set_pipeline(pipeline);
                                pass.set_bind_group(
                                    2,
                                    &image_resources[i]
                                        .as_ref()
                                        .expect("image resource")
                                        .bind_group,
                                    &[],
                                );
                            }
                            pass.draw(0..6, i as u32..i as u32 + 1);
                            i += 1;
                        }
                    }
                }
            }
        } else {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clear_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &slot.msaa_view,
                    resolve_target: Some(target_view),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
        }

        if let Some(shader_nodes) = shader_suffix {
            for node in shader_nodes {
                let SceneNode::Shader {
                    x,
                    y,
                    w,
                    h,
                    source,
                    time,
                    params,
                    opacity,
                } = node
                else {
                    return Err(RasterError::Scene(
                        "GPU shader suffix contains a non-shader node".into(),
                    ));
                };
                if ![*x, *y, *w, *h, *time, *opacity]
                    .iter()
                    .all(|value| value.is_finite())
                    || !(*opacity >= 0.0 && *opacity <= 1.0)
                    || *x < 0.0
                    || *y < 0.0
                    || *w <= 0.0
                    || *h <= 0.0
                    || *x + *w > width as f32
                    || *y + *h > height as f32
                {
                    return Err(RasterError::Scene(
                        "invalid GPU shader suffix region".into(),
                    ));
                }
                let shader_source = shader_source_with_opacity(source, *opacity);
                self.shader_runner.render_into_region(
                    encoder,
                    target_view,
                    crate::shader::ShaderRenderRegion {
                        target_width: width,
                        target_height: height,
                        x: *x,
                        y: *y,
                        width: *w,
                        height: *h,
                    },
                    crate::shader::ShaderRenderParams {
                        time: *time,
                        params: *params,
                        source: &shader_source,
                        load: wgpu::LoadOp::Load,
                    },
                )?;
            }
        }

        if readback {
            encoder.copy_texture_to_buffer(
                target_texture.as_image_copy(),
                wgpu::ImageCopyBuffer {
                    buffer: &slot.readback,
                    layout: wgpu::ImageDataLayout {
                        offset: 0,
                        bytes_per_row: Some(slot.bytes_per_row),
                        rows_per_image: Some(height),
                    },
                },
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
        }

        let has_queries = if self.is_profiling_enabled() && readback {
            if let (Some(qs), Some(resolve_buf), Some(readback_buf)) = (
                &slot.query_set,
                &slot.query_resolve_buffer,
                &slot.query_readback_buffer,
            ) {
                encoder.resolve_query_set(qs, 0..2, resolve_buf, 0);
                encoder.copy_buffer_to_buffer(resolve_buf, 0, readback_buf, 0, 16);
                Some(readback_buf)
            } else {
                None
            }
        } else {
            None
        };

        let _ = has_queries;
        Ok(())
    }
}

/// Splits the draw list into runs that do or do not read the destination
/// copy. A reading run also ends before a draw that overlaps one already in
/// it, so a darken layer drawn over another sees that layer's result. A frame
/// never starts with a reading run: the copy would see the previous frame, so
/// an empty clearing run goes first.
fn backdrop_segments(commands: &[DrawCommand]) -> Vec<(std::ops::Range<usize>, bool)> {
    let reads = |command: &DrawCommand| matches!(command.instance().kind_data[2], 3 | 4);
    let mut segments: Vec<(std::ops::Range<usize>, bool)> = Vec::new();
    let mut drawn: Vec<[f32; 4]> = Vec::new();
    for (index, command) in commands.iter().enumerate() {
        let reading = reads(command);
        let area = reading.then(|| device_bounds(command));
        let overlaps = area.is_some_and(|a| drawn.iter().any(|d| rects_overlap(a, *d)));
        match segments.last_mut() {
            Some((range, last)) if *last == reading && !overlaps => range.end = index + 1,
            _ => {
                if segments.is_empty() && reading {
                    segments.push((0..0, false));
                }
                segments.push((index..index + 1, reading));
                drawn.clear();
            }
        }
        if let Some(area) = area {
            drawn.push(area);
        }
    }
    if segments.is_empty() {
        segments.push((0..0, false));
    }
    segments
}

/// Frame-space bounding box `[min_x, min_y, max_x, max_y]` of a draw. Every
/// fragment of a draw lies inside its quad or mesh, so no padding is needed.
fn device_bounds(command: &DrawCommand) -> [f32; 4] {
    let instance = command.instance();
    let [x, y, w, h] = instance.bounds;
    let corners = [[x, y], [x + w, y], [x, y + h], [x + w, y + h]];
    let points: Box<dyn Iterator<Item = [f32; 2]>> = match command {
        DrawCommand::Mesh { vertices, .. } => Box::new(vertices.iter().map(|v| v.position)),
        _ => Box::new(corners.into_iter()),
    };
    let (tx, ty) = (instance.transform_x, instance.transform_y);
    let mut area = [
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    ];
    for [px, py] in points {
        let fx = tx[0] * px + tx[1] * py + tx[2];
        let fy = ty[0] * px + ty[1] * py + ty[2];
        area = [
            area[0].min(fx),
            area[1].min(fy),
            area[2].max(fx),
            area[3].max(fy),
        ];
    }
    area
}

fn rects_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    // A box with no points (an empty mesh) is all infinities and overlaps nothing.
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}
