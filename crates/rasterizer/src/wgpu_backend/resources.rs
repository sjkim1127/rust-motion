use super::types::*;
use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) const RING_BUFFER_SIZE: usize = 2;

/// A single buffered set of GPU render resources (MSAA texture, resolve target, readback buffer).
pub(crate) struct GpuFrameSlot {
    /// Allocated lazily so offscreen layers that resolve directly into a DAG
    /// surface do not reserve an unused duplicate resolve texture.
    resolve: OnceLock<(wgpu::Texture, wgpu::TextureView)>,
    width: u32,
    height: u32,
    pub(crate) _msaa_texture: wgpu::Texture,
    pub(crate) msaa_view: wgpu::TextureView,
    /// Allocated lazily so offscreen layers and GPU-native (`readback: false`)
    /// streams do not reserve an unused full-frame `MAP_READ` staging buffer.
    readback: OnceLock<wgpu::Buffer>,
    readback_size: u64,
    pub(crate) bytes_per_row: u32,
    pub(crate) query_set: Option<wgpu::QuerySet>,
    pub(crate) query_resolve_buffer: Option<wgpu::Buffer>,
    pub(crate) query_readback_buffer: Option<wgpu::Buffer>,
}

impl GpuFrameSlot {
    /// Return the resolved single-sample texture and view, allocating on first use.
    pub(crate) fn resolve(&self, device: &wgpu::Device) -> &(wgpu::Texture, wgpu::TextureView) {
        self.resolve.get_or_init(|| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("gpu_resolve_texture"),
                size: wgpu::Extent3d {
                    width: self.width,
                    height: self.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: RENDER_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            (texture, view)
        })
    }

    /// Return the resolved texture only if one has already been allocated.
    #[cfg(test)]
    pub(crate) fn existing_resolve(&self) -> Option<&(wgpu::Texture, wgpu::TextureView)> {
        self.resolve.get()
    }

    /// Return the staging readback buffer, allocating it on first CPU readback.
    pub(crate) fn readback(&self, device: &wgpu::Device) -> &wgpu::Buffer {
        self.readback.get_or_init(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gpu_readback_buffer"),
                size: self.readback_size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            })
        })
    }

    /// Return the staging readback buffer only if one has already been allocated.
    pub(crate) fn existing_readback(&self) -> Option<&wgpu::Buffer> {
        self.readback.get()
    }

    pub(crate) fn new(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        supports_timestamps: bool,
    ) -> Self {
        let bytes_per_row = align_to_256(width * 4);

        let msaa_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gpu_msaa_texture"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: SAMPLE_COUNT,
            dimension: wgpu::TextureDimension::D2,
            format: RENDER_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let msaa_view = msaa_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let readback_size = u64::from(bytes_per_row) * u64::from(height);

        let (query_set, query_resolve_buffer, query_readback_buffer) = if supports_timestamps {
            let qs = device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("gpu_frame_slot_timestamp_query_set"),
                count: 2,
                ty: wgpu::QueryType::Timestamp,
            });
            let resolve = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gpu_query_resolve_buffer"),
                size: 16,
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gpu_query_readback_buffer"),
                size: 16,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            (Some(qs), Some(resolve), Some(readback))
        } else {
            (None, None, None)
        };

        Self {
            resolve: OnceLock::new(),
            width,
            height,
            _msaa_texture: msaa_texture,
            msaa_view,
            readback: OnceLock::new(),
            readback_size,
            bytes_per_row,
            query_set,
            query_resolve_buffer,
            query_readback_buffer,
        }
    }
}

/// Double-buffered GPU ring buffer per resolution.
///
/// Slots are allocated lazily so single-frame renders only allocate slot 0
/// (halving cold-start VRAM and buffer creation), while streaming allocates
/// slot 1 when frame N+1 overlaps frame N's readback.
pub(crate) struct GpuFrameResources {
    slots: [OnceLock<GpuFrameSlot>; RING_BUFFER_SIZE],
    width: u32,
    height: u32,
    supports_timestamps: bool,
    pub(crate) active_index: usize,
}

impl GpuFrameResources {
    pub(crate) fn new(
        _device: &wgpu::Device,
        width: u32,
        height: u32,
        supports_timestamps: bool,
    ) -> Self {
        Self {
            slots: [OnceLock::new(), OnceLock::new()],
            width,
            height,
            supports_timestamps,
            active_index: 0,
        }
    }

    /// Return slot `idx`, creating its textures and readback buffers on first use.
    pub(crate) fn slot(&self, device: &wgpu::Device, idx: usize) -> &GpuFrameSlot {
        self.slots[idx].get_or_init(|| {
            GpuFrameSlot::new(device, self.width, self.height, self.supports_timestamps)
        })
    }

    /// Return an already-initialized slot without triggering allocation.
    pub(crate) fn existing_slot(&self, idx: usize) -> Option<&GpuFrameSlot> {
        self.slots[idx].get()
    }
}

pub(crate) struct InFlight {
    pub(crate) frame_idx: u32,
    pub(crate) slot_idx: usize,
    pub(crate) submission_index: wgpu::SubmissionIndex,
    pub(crate) rx: std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
    pub(crate) query_rx: Option<std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>>,
    pub(crate) frame_started: std::time::Instant,
    pub(crate) scene_eval_ns: u64,
    pub(crate) decode_ns: u64,
    pub(crate) upload_ns: u64,
    pub(crate) upload_bytes: u64,
    pub(crate) compile_encode_ns: u64,
    pub(crate) scene_compile_ns: u64,
    pub(crate) encode_submit_ns: u64,
    /// CPU island time of a multi-pass frame; zero for single-pass frames.
    pub(crate) cpu_render_ns: u64,
    /// A multi-pass frame made only of CPU islands.
    pub(crate) cpu_fallback: bool,
}

/// A frame rendered by the CPU fallback on a worker thread. The stream keeps
/// these in submission order alongside GPU frames so output order is unchanged
/// while several fallback frames render in parallel.
pub(crate) struct PendingCpuFrame {
    pub(crate) frame_idx: u32,
    pub(crate) rx:
        std::sync::mpsc::Receiver<Result<(image::RgbaImage, u64), crate::backend::RasterError>>,
    pub(crate) frame_started: std::time::Instant,
    pub(crate) scene_eval_ns: u64,
}

/// A multi-pass frame whose CPU islands render on a worker thread. Once they
/// are ready the stream submits its GPU passes and it becomes a
/// [`PendingFrame::Gpu`] in the same queue position.
pub(crate) struct PendingIslandFrame {
    pub(crate) frame_idx: u32,
    pub(crate) plan: crate::render_ir::ExecutionPlan,
    pub(crate) cfg: crate::backend::FrameConfig,
    pub(crate) rx: std::sync::mpsc::Receiver<
        Result<super::executor::PrerenderedIslands, crate::backend::RasterError>,
    >,
    /// The worker's result once received.
    pub(crate) ready:
        Option<Result<super::executor::PrerenderedIslands, crate::backend::RasterError>>,
    pub(crate) frame_started: std::time::Instant,
    pub(crate) scene_eval_ns: u64,
    pub(crate) plan_compile_ns: u64,
}

impl PendingIslandFrame {
    /// Whether the islands rendered successfully, without waiting.
    pub(crate) fn is_ready(&mut self) -> bool {
        if self.ready.is_none() {
            match self.rx.try_recv() {
                Ok(result) => self.ready = Some(result),
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.ready = Some(Err(self.worker_gone()));
                }
            }
        }
        matches!(self.ready, Some(Ok(_)))
    }

    /// The rendered islands, waiting for the worker if needed.
    pub(crate) fn wait(
        &mut self,
    ) -> Result<super::executor::PrerenderedIslands, crate::backend::RasterError> {
        match self.ready.take() {
            Some(result) => result,
            None => self.rx.recv().unwrap_or_else(|_| Err(self.worker_gone())),
        }
    }

    fn worker_gone(&self) -> crate::backend::RasterError {
        crate::backend::RasterError::Frame {
            frame: self.frame_idx,
            reason: "CPU island worker ended without a result".into(),
        }
    }
}

pub(crate) enum PendingFrame {
    Gpu(InFlight),
    Cpu(PendingCpuFrame),
    Island(Box<PendingIslandFrame>),
}

impl PendingFrame {
    /// Ring slot of a frame submitted to the GPU.
    pub(crate) fn ring_slot(&self) -> Option<usize> {
        match self {
            Self::Gpu(in_flight) => Some(in_flight.slot_idx),
            Self::Cpu(_) | Self::Island(_) => None,
        }
    }
}

/// What the stream knows about a frame before the executor runs it.
pub(crate) struct DagFrameMeta {
    pub(crate) frame_idx: u32,
    pub(crate) frame_started: std::time::Instant,
    pub(crate) scene_eval_ns: u64,
    pub(crate) plan_compile_ns: u64,
}

/// Number of frames in `pending` that hold a ring slot.
pub(crate) fn gpu_in_flight(pending: &std::collections::VecDeque<PendingFrame>) -> usize {
    pending.iter().filter(|p| p.ring_slot().is_some()).count()
}

/// A ring slot no submitted frame in `pending` uses. Frames can take slots out
/// of queue order (an island frame is submitted when its worker finishes), so
/// slots are chosen by use rather than in rotation.
pub(crate) fn free_ring_slot(pending: &std::collections::VecDeque<PendingFrame>) -> Option<usize> {
    (0..RING_BUFFER_SIZE).find(|slot| !pending.iter().any(|p| p.ring_slot() == Some(*slot)))
}

pub(crate) type GpuResourcePool = Mutex<HashMap<(u32, u32), Arc<Mutex<GpuFrameResources>>>>;
pub(crate) type GpuLayerResourcePool = Mutex<HashMap<(u32, u32), Arc<Mutex<GpuFrameSlot>>>>;

pub(crate) struct GpuImageResource {
    pub(crate) _texture: wgpu::Texture,
    pub(crate) _view: wgpu::TextureView,
    pub(crate) bind_group: wgpu::BindGroup,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

#[allow(dead_code)]
pub(crate) struct GpuExternalTexture {
    pub(crate) _sampler: wgpu::Sampler,
    pub(crate) bind_group: wgpu::BindGroup,
}

pub(crate) struct GpuImageCacheState {
    pub(crate) images: HashMap<String, Arc<GpuImageResource>>,
    pub(crate) lru: std::collections::VecDeque<String>,
    pub(crate) bytes: usize,
    pub(crate) max_bytes: usize,
}

pub(crate) struct GpuTextAtlasResource {
    pub(crate) _texture: wgpu::Texture,
    pub(crate) _view: wgpu::TextureView,
    pub(crate) _sampler: wgpu::Sampler,
    pub(crate) bind_group: wgpu::BindGroup,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) generation: AtomicU64,
}

pub(crate) type GpuImageCache = Mutex<GpuImageCacheState>;

impl GpuImageCacheState {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self {
            images: HashMap::new(),
            lru: std::collections::VecDeque::new(),
            bytes: 0,
            max_bytes: max_bytes.max(1),
        }
    }

    /// Drop every cached texture while keeping the byte budget.
    pub(crate) fn clear(&mut self) {
        *self = Self::new(self.max_bytes);
    }

    pub(crate) fn trim_to_budget(&mut self) {
        while self.bytes > self.max_bytes {
            let Some(oldest) = self.lru.pop_front() else {
                break;
            };
            if let Some(evicted) = self.images.remove(&oldest) {
                self.bytes = self
                    .bytes
                    .saturating_sub(evicted.width as usize * evicted.height as usize * 4);
            }
        }
    }
}

/// Byte-budgeted LRU pool for general multi-pass DAG intermediate textures.
pub(crate) struct DagTexturePool {
    entries: HashMap<(u32, u32), Vec<(wgpu::Texture, wgpu::TextureView)>>,
    lru: std::collections::VecDeque<(u32, u32)>,
    bytes: u64,
    max_bytes: u64,
    evictions: u64,
}

impl DagTexturePool {
    const MAX_POOLED_PER_SIZE: usize = 8;

    pub(crate) fn new(max_bytes: u64) -> Self {
        Self {
            entries: HashMap::new(),
            lru: std::collections::VecDeque::new(),
            bytes: 0,
            max_bytes: max_bytes.max(1),
            evictions: 0,
        }
    }

    pub(crate) fn set_max_bytes(&mut self, max_bytes: u64) {
        self.max_bytes = max_bytes.max(1);
        self.trim_to_budget();
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }

    pub(crate) fn evictions(&self) -> u64 {
        self.evictions
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.lru.clear();
        self.bytes = 0;
    }

    fn texture_bytes(width: u32, height: u32) -> u64 {
        u64::from(width) * u64::from(height) * 4
    }

    pub(crate) fn pop(
        &mut self,
        width: u32,
        height: u32,
    ) -> Option<(wgpu::Texture, wgpu::TextureView)> {
        let key = (width, height);
        let tex = self.entries.get_mut(&key).and_then(Vec::pop)?;
        let size = Self::texture_bytes(width, height);
        self.bytes = self.bytes.saturating_sub(size);
        if self.entries.get(&key).is_some_and(Vec::is_empty) {
            self.entries.remove(&key);
            self.lru.retain(|k| k != &key);
        } else {
            self.touch(key);
        }
        Some(tex)
    }

    pub(crate) fn push(
        &mut self,
        width: u32,
        height: u32,
        texture: wgpu::Texture,
        view: wgpu::TextureView,
    ) {
        let size = Self::texture_bytes(width, height);
        if size > self.max_bytes {
            return;
        }
        let key = (width, height);
        let list = self.entries.entry(key).or_default();
        if list.len() >= Self::MAX_POOLED_PER_SIZE {
            return;
        }
        list.push((texture, view));
        self.bytes = self.bytes.saturating_add(size);
        self.touch(key);
        self.trim_to_budget();
    }

    fn touch(&mut self, key: (u32, u32)) {
        if self.lru.back() == Some(&key) {
            return;
        }
        if let Some(pos) = self.lru.iter().position(|k| k == &key) {
            self.lru.remove(pos);
        }
        self.lru.push_back(key);
    }

    fn trim_to_budget(&mut self) {
        while self.bytes > self.max_bytes {
            let Some(&oldest_key) = self.lru.front() else {
                break;
            };
            let removed = self.entries.get_mut(&oldest_key).and_then(Vec::pop);
            if removed.is_some() {
                self.bytes = self
                    .bytes
                    .saturating_sub(Self::texture_bytes(oldest_key.0, oldest_key.1));
                self.evictions = self.evictions.saturating_add(1);
            }
            if self.entries.get(&oldest_key).is_none_or(Vec::is_empty) {
                self.entries.remove(&oldest_key);
                self.lru.pop_front();
            }
        }
    }
}
