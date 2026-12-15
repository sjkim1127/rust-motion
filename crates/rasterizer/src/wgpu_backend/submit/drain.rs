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
        }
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
            let slot = &res.slots[in_flight.slot_idx];
            if matches!(in_flight.rx.try_recv(), Ok(Ok(()))) {
                slot.readback.unmap();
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

        let slot = &res.slots[in_flight.slot_idx];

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
        let slice = slot.readback.slice(..);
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
        slot.readback.unmap();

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
