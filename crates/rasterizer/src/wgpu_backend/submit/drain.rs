//! Readback and timing collection once a submitted frame has finished.

use super::*;

impl WgpuBackend {
    /// Finish the oldest pending stream frame, GPU or CPU, in submission order.
    pub(crate) fn drain_pending(
        &self,
        pending: PendingFrame,
        res: &GpuFrameResources,
        width: u32,
        height: u32,
        scratch: &mut Vec<u8>,
        sink: &mut dyn FrameSink,
    ) -> Result<(), RasterError> {
        match pending {
            PendingFrame::Gpu(in_flight) => {
                self.drain_slot(in_flight, res, width, height, scratch, sink)
            }
            PendingFrame::Cpu(cpu) => {
                let (img, render_ns) = cpu.rx.recv().map_err(|_| RasterError::Frame {
                    frame: cpu.frame_idx,
                    reason: "CPU fallback worker ended without a result".into(),
                })??;
                let enc_start = Instant::now();
                sink.consume(cpu.frame_idx, img.as_raw())?;
                if self.is_profiling_enabled() {
                    self.record_profile_sample(FrameProfileSample {
                        frame_idx: cpu.frame_idx,
                        scene_eval_ns: cpu.scene_eval_ns,
                        decode_ns: 0,
                        upload_ns: 0,
                        upload_bytes: 0,
                        compile_encode_ns: render_ns,
                        scene_compile_ns: 0,
                        encode_submit_ns: 0,
                        cpu_render_ns: render_ns,
                        submission_wait_ns: 0,
                        gpu_exec_ns: None,
                        readback_ns: 0,
                        readback_bytes: 0,
                        video_encode_ns: enc_start.elapsed().as_nanos() as u64,
                        total_frame_ns: cpu.frame_started.elapsed().as_nanos() as u64,
                        cpu_fallback: true,
                    });
                }
                Ok(())
            }
            PendingFrame::Island(mut island) => {
                // Its worker had not finished when the frame was due, so it
                // never got a ring slot; run it now and wait for the output.
                let islands = island.wait()?;
                let samples_before = self.profile_samples.lock().map(|s| s.len()).unwrap_or(0);
                let (img, _report) =
                    self.execute_general_dag_now(&island.plan, &island.cfg, Some(islands))?;
                sink.consume(island.frame_idx, img.as_raw())?;
                if self.is_profiling_enabled() {
                    if let Ok(mut samples) = self.profile_samples.lock() {
                        if samples.len() > samples_before {
                            if let Some(last) = samples.last_mut() {
                                last.frame_idx = island.frame_idx;
                                last.scene_eval_ns = island.scene_eval_ns;
                                last.scene_compile_ns += island.plan_compile_ns;
                                last.compile_encode_ns += island.plan_compile_ns;
                                last.total_frame_ns =
                                    island.frame_started.elapsed().as_nanos() as u64;
                            }
                        }
                    }
                }
                Ok(())
            }
        }
    }

    /// Deliver the oldest pending frame, then submit island frames whose
    /// workers have finished, now that a ring slot may be free.
    pub(crate) fn drain_front(
        &self,
        pending: &mut std::collections::VecDeque<PendingFrame>,
        res: &GpuFrameResources,
        width: u32,
        height: u32,
        scratch: &mut Vec<u8>,
        sink: &mut dyn FrameSink,
    ) -> Result<(), RasterError> {
        if let Some(front) = pending.pop_front() {
            self.drain_pending(front, res, width, height, scratch, sink)?;
        }
        self.submit_ready_islands(pending, res, width, height)
    }

    /// Submit the GPU passes of island frames whose islands are rendered,
    /// oldest first, while ring slots are free. Each keeps its queue position,
    /// so frames are still delivered in order.
    pub(crate) fn submit_ready_islands(
        &self,
        pending: &mut std::collections::VecDeque<PendingFrame>,
        res: &GpuFrameResources,
        width: u32,
        height: u32,
    ) -> Result<(), RasterError> {
        for idx in 0..pending.len() {
            let Some(slot_idx) = free_ring_slot(pending) else {
                return Ok(());
            };
            let ready = match &mut pending[idx] {
                PendingFrame::Island(island) => island.is_ready(),
                _ => false,
            };
            if !ready {
                continue;
            }
            let Some(PendingFrame::Island(mut island)) = pending.remove(idx) else {
                unreachable!("checked above");
            };
            let islands = island.wait()?;
            let meta = DagFrameMeta {
                frame_idx: island.frame_idx,
                frame_started: island.frame_started,
                scene_eval_ns: island.scene_eval_ns,
                plan_compile_ns: island.plan_compile_ns,
            };
            let in_flight = self.submit_dag_frame(
                &island.plan,
                &island.cfg,
                Some(islands),
                res,
                slot_idx,
                width,
                height,
                meta,
            )?;
            pending.insert(idx, PendingFrame::Gpu(in_flight));
        }
        Ok(())
    }

    /// Submit a general multi-pass frame and queue the copy of its output
    /// into ring slot `slot_idx`, to be read back when drained.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn submit_dag_frame(
        &self,
        plan: &crate::render_ir::ExecutionPlan,
        cfg: &FrameConfig,
        islands: Option<super::executor::PrerenderedIslands>,
        res: &GpuFrameResources,
        slot_idx: usize,
        width: u32,
        height: u32,
        meta: DagFrameMeta,
    ) -> Result<InFlight, RasterError> {
        let (dag, _report) = self
            .submit_plan_deferred(plan, cfg, islands)?
            .expect("the caller checked plan_uses_general_dag");
        let copy_start = self.is_profiling_enabled().then(Instant::now);
        let slot = res.slot(&self.ctx.device, slot_idx);
        let readback = slot.readback(&self.ctx.device);
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("multi_pass_readback_copy"),
            });
        encoder.copy_texture_to_buffer(
            dag.texture.as_image_copy(),
            wgpu::ImageCopyBuffer {
                buffer: readback,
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
        let submission_index = self.ctx.queue.submit([encoder.finish()]);
        self.release_dag_texture(dag.width, dag.height, dag.texture, dag.view);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = tx.send(result);
            });
        let encode_submit_ns = dag.encode_submit_ns
            + copy_start
                .map(|t| t.elapsed().as_nanos() as u64)
                .unwrap_or(0);
        Ok(InFlight {
            frame_idx: meta.frame_idx,
            slot_idx,
            submission_index,
            rx,
            query_rx: None,
            frame_started: meta.frame_started,
            scene_eval_ns: meta.scene_eval_ns,
            decode_ns: 0,
            upload_ns: 0,
            upload_bytes: dag.upload_bytes,
            compile_encode_ns: meta.plan_compile_ns + encode_submit_ns,
            scene_compile_ns: meta.plan_compile_ns,
            encode_submit_ns,
            cpu_render_ns: dag.cpu_render_ns,
            cpu_fallback: dag.cpu_fallback,
        })
    }

    /// Release frames a stream will not deliver: wait for their GPU work and
    /// unmap their ring buffers so the slots can be used again. CPU frames
    /// need nothing; their workers ended with the stream's thread scope.
    pub(crate) fn abandon_pending(
        &self,
        pending: impl IntoIterator<Item = PendingFrame>,
        res: &GpuFrameResources,
    ) {
        self.ctx.device.poll(wgpu::Maintain::Wait);
        for frame in pending {
            let PendingFrame::Gpu(in_flight) = frame else {
                continue;
            };
            let Some(slot) = res.existing_slot(in_flight.slot_idx) else {
                continue;
            };
            if let Some(readback) = slot.existing_readback() {
                if matches!(in_flight.rx.try_recv(), Ok(Ok(()))) {
                    readback.unmap();
                }
            }
            if let (Some(query_rx), Some(buffer)) =
                (in_flight.query_rx, slot.query_readback_buffer.as_ref())
            {
                if matches!(query_rx.try_recv(), Ok(Ok(()))) {
                    buffer.unmap();
                }
            }
        }
    }

    #[allow(clippy::type_complexity)]
    pub(crate) fn drain_slot(
        &self,
        in_flight: InFlight,
        res: &GpuFrameResources,
        width: u32,
        height: u32,
        scratch: &mut Vec<u8>,
        sink: &mut dyn FrameSink,
    ) -> Result<(), RasterError> {
        let is_profiling = self.is_profiling_enabled();

        let fence_start = if is_profiling {
            Some(Instant::now())
        } else {
            None
        };
        self.ctx
            .device
            .poll(wgpu::Maintain::wait_for(in_flight.submission_index));
        let submission_wait_ns = fence_start
            .map(|t| t.elapsed().as_nanos() as u64)
            .unwrap_or(0);

        let slot = res.slot(&self.ctx.device, in_flight.slot_idx);

        let gpu_exec_ns = if is_profiling {
            if let Some(query_rx) = in_flight.query_rx {
                if let Ok(Ok(())) = query_rx.recv() {
                    if let Some(ref q_buf) = slot.query_readback_buffer {
                        let slice = q_buf.slice(..);
                        let q_data = slice.get_mapped_range();
                        let t0 = u64::from_ne_bytes(q_data[0..8].try_into().unwrap_or_default());
                        let t1 = u64::from_ne_bytes(q_data[8..16].try_into().unwrap_or_default());
                        drop(q_data);
                        q_buf.unmap();
                        if t1 >= t0 && t0 > 0 {
                            let ticks = t1 - t0;
                            Some((ticks as f64 * self.ctx.timestamp_period as f64) as u64)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let readback_start = if is_profiling {
            Some(Instant::now())
        } else {
            None
        };

        in_flight
            .rx
            .recv()
            .map_err(|_| RasterError::Frame {
                frame: in_flight.frame_idx,
                reason: "GPU readback channel error".into(),
            })?
            .map_err(|e| RasterError::Frame {
                frame: in_flight.frame_idx,
                reason: format!("GPU map error: {e:?}"),
            })?;

        let bytes_per_row = slot.bytes_per_row;
        let expected_row_bytes = (width * 4) as usize;
        let total_bytes = expected_row_bytes * height as usize;
        let readback = slot.readback(&self.ctx.device);
        let slice = readback.slice(..);
        let data = slice.get_mapped_range();

        let encode_start = if is_profiling {
            Some(Instant::now())
        } else {
            None
        };
        let res = if bytes_per_row as usize == expected_row_bytes {
            sink.consume(in_flight.frame_idx, &data[..total_bytes])
        } else {
            scratch.clear();
            scratch.reserve_exact(total_bytes);
            for row in 0..height {
                let start = (row * bytes_per_row) as usize;
                let end = start + expected_row_bytes;
                scratch.extend_from_slice(&data[start..end]);
            }
            sink.consume(in_flight.frame_idx, scratch)
        };
        let video_encode_ns = encode_start
            .map(|t| t.elapsed().as_nanos() as u64)
            .unwrap_or(0);

        drop(data);
        readback.unmap();

        if is_profiling {
            let readback_total_ns = readback_start
                .map(|t| t.elapsed().as_nanos() as u64)
                .unwrap_or(0);
            let readback_ns = readback_total_ns.saturating_sub(video_encode_ns);
            let total_frame_ns = in_flight.frame_started.elapsed().as_nanos() as u64;
            self.record_profile_sample(FrameProfileSample {
                frame_idx: in_flight.frame_idx,
                scene_eval_ns: in_flight.scene_eval_ns,
                decode_ns: in_flight.decode_ns,
                upload_ns: in_flight.upload_ns,
                upload_bytes: in_flight.upload_bytes,
                compile_encode_ns: in_flight.compile_encode_ns,
                scene_compile_ns: in_flight.scene_compile_ns,
                encode_submit_ns: in_flight.encode_submit_ns,
                cpu_render_ns: in_flight.cpu_render_ns,
                submission_wait_ns,
                gpu_exec_ns,
                readback_ns,
                readback_bytes: total_bytes as u64,
                video_encode_ns,
                total_frame_ns,
                cpu_fallback: in_flight.cpu_fallback,
            });
        }

        res
    }
}
