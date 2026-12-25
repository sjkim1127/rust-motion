use super::compute::GpuComputePipelines;
use super::errors::DeviceErrors;
use super::pipeline::*;
use super::types::*;
use crate::backend::RasterError;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const PIPELINE_CACHE_MAGIC: &[u8; 8] = b"RMPC\x01\x00\x00\x00";
const MAX_PIPELINE_CACHE_BYTES: usize = 64 * 1024 * 1024;

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn pipeline_cache_file_path(adapter_key: &str) -> Option<PathBuf> {
    let base = if let Ok(custom) = std::env::var("RUST_MOTION_GPU_CACHE_DIR") {
        let trimmed = custom.trim();
        if trimmed.is_empty() {
            return None;
        }
        PathBuf::from(trimmed)
    } else if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        let trimmed = xdg.trim();
        if trimmed.is_empty() {
            return None;
        }
        PathBuf::from(trimmed).join("rust-motion").join("gpu")
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home)
            .join(".cache")
            .join("rust-motion")
            .join("gpu")
    } else if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join("rust-motion").join("gpu")
    } else {
        return None;
    };
    let safe_key: String = adapter_key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    Some(base.join(format!("{safe_key}.wgpu-cache")))
}

fn encode_pipeline_cache_file(adapter_key: &str, payload: &[u8]) -> Vec<u8> {
    let key_bytes = adapter_key.as_bytes();
    let checksum = fnv1a_64(payload);
    let mut out = Vec::with_capacity(8 + 4 + key_bytes.len() + 8 + payload.len());
    out.extend_from_slice(PIPELINE_CACHE_MAGIC);
    out.extend_from_slice(&(key_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(key_bytes);
    out.extend_from_slice(&checksum.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn decode_pipeline_cache_file<'a>(bytes: &'a [u8], expected_key: &str) -> Option<&'a [u8]> {
    if bytes.len() > MAX_PIPELINE_CACHE_BYTES || bytes.len() < 8 + 4 + 8 {
        return None;
    }
    if &bytes[..8] != PIPELINE_CACHE_MAGIC {
        return None;
    }
    let key_len = u32::from_le_bytes(bytes[8..12].try_into().ok()?) as usize;
    let key_end = 12usize.checked_add(key_len)?;
    let sum_end = key_end.checked_add(8)?;
    if sum_end > bytes.len() {
        return None;
    }
    if &bytes[12..key_end] != expected_key.as_bytes() {
        return None;
    }
    let expected_sum = u64::from_le_bytes(bytes[key_end..sum_end].try_into().ok()?);
    let payload = &bytes[sum_end..];
    if fnv1a_64(payload) != expected_sum {
        return None;
    }
    Some(payload)
}

fn save_pipeline_cache(path: &std::path::Path, adapter_key: &str, cache: &wgpu::PipelineCache) {
    let Some(data) = cache.get_data() else {
        return;
    };
    if data.is_empty() || data.len() > MAX_PIPELINE_CACHE_BYTES {
        return;
    }
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let encoded = encode_pipeline_cache_file(adapter_key, &data);
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    if std::fs::write(&tmp, encoded).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// GPU render context: device, queue, pipeline, and bind group layouts.
pub(crate) struct GpuContext {
    pub(crate) device: Arc<wgpu::Device>,
    pub(crate) queue: Arc<wgpu::Queue>,
    pub(crate) errors: Arc<DeviceErrors>,
    shader_analytic: wgpu::ShaderModule,
    shader_mesh: OnceLock<wgpu::ShaderModule>,
    shader_image: OnceLock<wgpu::ShaderModule>,
    shader_text: OnceLock<wgpu::ShaderModule>,
    pipeline_layout: wgpu::PipelineLayout,
    pipeline_cache: Option<wgpu::PipelineCache>,
    pipeline_cache_path: Option<(PathBuf, String)>,
    pub(crate) pipeline: wgpu::RenderPipeline,
    mesh_pipeline: OnceLock<wgpu::RenderPipeline>,
    image_pipeline: OnceLock<wgpu::RenderPipeline>,
    /// Single-sample pipeline used when compositing a resolved offscreen
    /// layer texture into the resolved frame target.
    image_composite_pipeline: OnceLock<wgpu::RenderPipeline>,
    premultiplied_composite_pipeline: OnceLock<wgpu::RenderPipeline>,
    /// Copies an earlier pass's result into the multisampled frame pass, so
    /// that blend draws see it.
    premultiplied_load_pipeline: OnceLock<wgpu::RenderPipeline>,
    premultiplied_blend_composite_pipeline: OnceLock<wgpu::RenderPipeline>,
    path_mask_pipeline: OnceLock<wgpu::RenderPipeline>,
    text_pipeline: OnceLock<wgpu::RenderPipeline>,
    pub(crate) compute: GpuComputePipelines,
    _dummy_image_texture: wgpu::Texture,
    /// 1x1 texture, also bound as the backdrop when no draw reads one.
    pub(crate) dummy_image_view: wgpu::TextureView,
    pub(crate) default_sampler: wgpu::Sampler,
    /// Shared bilinear sampler reused by uploaded images and videos.
    pub(crate) linear_sampler: wgpu::Sampler,
    pub(crate) dummy_image_bg: wgpu::BindGroup,
    _default_path_mask_texture: wgpu::Texture,
    _default_path_mask_view: wgpu::TextureView,
    _default_path_mask_sampler: wgpu::Sampler,
    pub(crate) default_path_mask_bg: wgpu::BindGroup,
    screen_pipeline: OnceLock<wgpu::RenderPipeline>,
    screen_mesh_pipeline: OnceLock<wgpu::RenderPipeline>,
    screen_image_pipeline: OnceLock<wgpu::RenderPipeline>,
    screen_text_pipeline: OnceLock<wgpu::RenderPipeline>,
    /// Separable backdrop blend modes (`3..=11`): blended in the shader
    /// against a destination copy.
    backdrop_blend_pipeline: OnceLock<wgpu::RenderPipeline>,
    backdrop_blend_mesh_pipeline: OnceLock<wgpu::RenderPipeline>,
    backdrop_blend_image_pipeline: OnceLock<wgpu::RenderPipeline>,
    backdrop_blend_text_pipeline: OnceLock<wgpu::RenderPipeline>,
    pub(crate) globals_layout: wgpu::BindGroupLayout,
    pub(crate) instance_layout: wgpu::BindGroupLayout,
    pub(crate) image_layout: wgpu::BindGroupLayout,
    pub(crate) path_mask_layout: wgpu::BindGroupLayout,
    pub(crate) adapter_info: super::adapter::GpuAdapterInfo,
    pub(crate) max_texture_dimension_2d: u32,
    pub(crate) supports_timestamp_queries: bool,
    pub(crate) timestamp_period: f32,
    device_lost: Arc<AtomicBool>,
    device_lost_reason: Arc<Mutex<Option<String>>>,
}

impl GpuContext {
    pub(crate) fn new() -> Result<Self, RasterError> {
        pollster::block_on(Self::new_async())
    }

    async fn new_async() -> Result<Self, RasterError> {
        let instance = super::adapter::create_instance();
        let adapter = super::adapter::request_adapter(&instance).await?;
        let adapter_info = super::adapter::GpuAdapterInfo::from_wgpu(&adapter.get_info());
        tracing::info!(
            adapter = %adapter_info.name,
            backend = %adapter_info.backend,
            device_type = %adapter_info.device_type,
            driver = %adapter_info.driver,
            "selected GPU adapter"
        );
        if adapter_info.is_software {
            tracing::warn!(
                adapter = %adapter_info.name,
                "GPU adapter renders on the CPU; the native backend is usually faster"
            );
        }

        let limits = adapter.limits();
        let max_texture_dimension_2d = limits.max_texture_dimension_2d;

        let adapter_features = adapter.features();
        let supports_timestamp_queries = adapter_features.contains(wgpu::Features::TIMESTAMP_QUERY);
        let supports_pipeline_cache = adapter_features.contains(wgpu::Features::PIPELINE_CACHE);
        let mut required_features = wgpu::Features::empty();
        if supports_timestamp_queries {
            required_features |= wgpu::Features::TIMESTAMP_QUERY;
        }
        if supports_pipeline_cache {
            required_features |= wgpu::Features::PIPELINE_CACHE;
        }

        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("rust-motion-rasterizer"),
                    required_features,
                    required_limits: limits,
                    memory_hints: Default::default(),
                },
                None,
            )
            .await
            .map_err(|e| RasterError::Init(format!("GPU device creation failed: {e}")))?;

        // wgpu's own handler panics, which would take the process with it.
        let errors = Arc::new(DeviceErrors::default());
        {
            let errors = Arc::clone(&errors);
            device.on_uncaptured_error(Box::new(move |error| {
                tracing::error!(%error, "GPU error");
                errors.record(error.to_string());
            }));
        }

        let device_lost = Arc::new(AtomicBool::new(false));
        let device_lost_reason = Arc::new(Mutex::new(None::<String>));
        {
            let lost_flag = Arc::clone(&device_lost);
            let lost_reason = Arc::clone(&device_lost_reason);
            device.set_device_lost_callback(move |reason, message| match reason {
                wgpu::DeviceLostReason::Dropped | wgpu::DeviceLostReason::ReplacedCallback => {}
                _ => {
                    let formatted = if message.is_empty() {
                        format!("{reason:?}")
                    } else {
                        format!("{reason:?}: {message}")
                    };
                    tracing::error!(reason = %formatted, "GPU device lost");
                    if let Ok(mut guard) = lost_reason.lock() {
                        if guard.is_none() {
                            *guard = Some(formatted);
                        }
                    }
                    lost_flag.store(true, Ordering::Release);
                }
            });
        }

        let (pipeline_cache, pipeline_cache_path) = if supports_pipeline_cache {
            if let Some(key) = wgpu::util::pipeline_cache_key(&adapter.get_info()) {
                let path = pipeline_cache_file_path(&key);
                let cached_bytes = path.as_deref().and_then(|p| {
                    let meta = std::fs::metadata(p).ok()?;
                    if meta.len() > MAX_PIPELINE_CACHE_BYTES as u64 {
                        return None;
                    }
                    std::fs::read(p).ok()
                });
                let validated_payload = cached_bytes
                    .as_deref()
                    .and_then(|bytes| decode_pipeline_cache_file(bytes, &key));
                // SAFETY: `supports_pipeline_cache` confirms `PIPELINE_CACHE` is enabled on
                // `device`. Any initial `data` comes solely from a previous
                // `PipelineCache::get_data()` saved by this crate, verified for magic, version,
                // exact `wgpu::util::pipeline_cache_key` match, and FNV-1a checksum. `fallback: true`
                // instructs wgpu to silently ignore incompatible or driver-rejected cache data.
                let cache = unsafe {
                    device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                        label: Some("rust_motion_pipeline_cache"),
                        data: validated_payload,
                        fallback: true,
                    })
                };
                (Some(cache), path.map(|p| (p, key)))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };

        // Pipeline and shader creation reports problems as validation errors,
        // which wgpu turns into a panic unless captured. Capture them so an
        // adapter that cannot run the renderer is a normal init failure the
        // caller can fall back from.
        device.push_error_scope(wgpu::ErrorFilter::Validation);

        let timestamp_period = if supports_timestamp_queries {
            queue.get_timestamp_period()
        } else {
            1.0
        };

        let analytic_source = format!("{SHADER_COMMON}\n{SHADER_ANALYTIC_ENTRY}");
        let shader_analytic = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_analytic_shader"),
            source: wgpu::ShaderSource::Wgsl(analytic_source.into()),
        });

        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                // Destination copy read by the backdrop-blended pipelines.
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
            ],
        });

        let instance_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("instance_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let image_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("image_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let path_mask_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("path_mask_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pipeline_layout"),
            bind_group_layouts: &[
                &globals_layout,
                &instance_layout,
                &image_layout,
                &path_mask_layout,
            ],
            push_constant_ranges: &[],
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rust_motion_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader_analytic,
                entry_point: "vs_main",
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader_analytic,
                entry_point: "fs_main",
                targets: &[Some(wgpu::ColorTargetState {
                    format: RENDER_FORMAT,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: SAMPLE_COUNT,
                ..Default::default()
            },
            multiview: None,
            cache: pipeline_cache.as_ref(),
        });

        let compute = GpuComputePipelines::new();

        let dummy_image_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dummy_image_texture"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            dummy_image_texture.as_image_copy(),
            &[0, 0, 0, 0],
            wgpu::ImageDataLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let dummy_image_view =
            dummy_image_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let dummy_image_sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shared_linear_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let dummy_image_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("dummy_image_bg"),
            layout: &image_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&dummy_image_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&dummy_image_sampler),
                },
            ],
        });

        let default_path_mask_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("default_path_mask_texture"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            default_path_mask_texture.as_image_copy(),
            &[255],
            wgpu::ImageDataLayout {
                offset: 0,
                bytes_per_row: Some(1),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let default_path_mask_view =
            default_path_mask_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let default_path_mask_sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let default_path_mask_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("default_path_mask_bg"),
            layout: &path_mask_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&default_path_mask_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&default_path_mask_sampler),
                },
            ],
        });

        if let Some(error) = device.pop_error_scope().await {
            return Err(RasterError::Init(format!(
                "GPU adapter '{}' ({}) cannot run the renderer: {error}",
                adapter_info.name, adapter_info.backend
            )));
        }

        // Out-of-memory and internal errors are not caught by the scope above.
        if let Err(error) = errors.check() {
            return Err(RasterError::Init(format!(
                "GPU adapter '{}' ({}) cannot run the renderer: {error}",
                adapter_info.name, adapter_info.backend
            )));
        }

        Ok(Self {
            errors,
            device: Arc::new(device),
            queue: Arc::new(queue),
            shader_analytic,
            shader_mesh: OnceLock::new(),
            shader_image: OnceLock::new(),
            shader_text: OnceLock::new(),
            pipeline_layout,
            pipeline_cache,
            pipeline_cache_path,
            pipeline,
            mesh_pipeline: OnceLock::new(),
            image_pipeline: OnceLock::new(),
            image_composite_pipeline: OnceLock::new(),
            premultiplied_composite_pipeline: OnceLock::new(),
            premultiplied_load_pipeline: OnceLock::new(),
            premultiplied_blend_composite_pipeline: OnceLock::new(),
            path_mask_pipeline: OnceLock::new(),
            text_pipeline: OnceLock::new(),
            compute,
            _dummy_image_texture: dummy_image_texture,
            dummy_image_view,
            default_sampler: dummy_image_sampler,
            linear_sampler,
            dummy_image_bg,
            _default_path_mask_texture: default_path_mask_texture,
            _default_path_mask_view: default_path_mask_view,
            _default_path_mask_sampler: default_path_mask_sampler,
            default_path_mask_bg,
            screen_pipeline: OnceLock::new(),
            screen_mesh_pipeline: OnceLock::new(),
            screen_image_pipeline: OnceLock::new(),
            screen_text_pipeline: OnceLock::new(),
            backdrop_blend_pipeline: OnceLock::new(),
            backdrop_blend_mesh_pipeline: OnceLock::new(),
            backdrop_blend_image_pipeline: OnceLock::new(),
            backdrop_blend_text_pipeline: OnceLock::new(),
            globals_layout,
            instance_layout,
            image_layout,
            path_mask_layout,
            adapter_info,
            max_texture_dimension_2d,
            supports_timestamp_queries,
            timestamp_period,
            device_lost,
            device_lost_reason,
        })
    }

    pub(crate) fn is_device_lost(&self) -> bool {
        self.device_lost.load(Ordering::Acquire)
    }

    pub(crate) fn device_lost_reason(&self) -> Option<String> {
        self.device_lost_reason
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
    }

    #[cfg(test)]
    pub(crate) fn mark_device_lost_for_test(&self) {
        self.device_lost.store(true, Ordering::Release);
    }

    pub(crate) fn ensure_device_alive(&self) -> Result<(), RasterError> {
        if self.is_device_lost() {
            let reason = self
                .device_lost_reason()
                .unwrap_or_else(|| "unknown reason".to_string());
            return Err(RasterError::Gpu(format!("device lost ({reason})")));
        }
        Ok(())
    }

    pub(crate) fn pipeline_cache(&self) -> Option<&wgpu::PipelineCache> {
        self.pipeline_cache.as_ref()
    }

    fn shader_mesh(&self) -> &wgpu::ShaderModule {
        self.shader_mesh.get_or_init(|| {
            let source = format!("{SHADER_COMMON}\n{SHADER_MESH_ENTRY}");
            self.device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("rust_motion_mesh_shader"),
                    source: wgpu::ShaderSource::Wgsl(source.into()),
                })
        })
    }

    fn shader_image(&self) -> &wgpu::ShaderModule {
        self.shader_image.get_or_init(|| {
            let source = format!("{SHADER_COMMON}\n{SHADER_IMAGE_ENTRY}");
            self.device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("rust_motion_image_shader"),
                    source: wgpu::ShaderSource::Wgsl(source.into()),
                })
        })
    }

    fn shader_text(&self) -> &wgpu::ShaderModule {
        self.shader_text.get_or_init(|| {
            let source = format!("{SHADER_COMMON}\n{SHADER_TEXT_ENTRY}");
            self.device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("rust_motion_text_shader"),
                    source: wgpu::ShaderSource::Wgsl(source.into()),
                })
        })
    }

    fn shader_for_slot(&self, slot: DrawPipelineSlot) -> &wgpu::ShaderModule {
        match slot {
            DrawPipelineSlot::Analytic => &self.shader_analytic,
            DrawPipelineSlot::Mesh => self.shader_mesh(),
            DrawPipelineSlot::Image => self.shader_image(),
            DrawPipelineSlot::Text => self.shader_text(),
        }
    }

    fn create_blend_pipeline(
        &self,
        label: &'static str,
        entry_point: &'static str,
        slot: DrawPipelineSlot,
        blend: wgpu::BlendState,
    ) -> wgpu::RenderPipeline {
        let mesh = matches!(slot, DrawPipelineSlot::Mesh);
        let module = self.shader_for_slot(slot);
        self.device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&self.pipeline_layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: if mesh { "vs_mesh" } else { "vs_main" },
                    buffers: if mesh {
                        &[wgpu::VertexBufferLayout {
                            array_stride: std::mem::size_of::<GpuVertex>() as u64,
                            step_mode: wgpu::VertexStepMode::Vertex,
                            attributes: &MESH_ATTRIBUTES,
                        }]
                    } else {
                        &[]
                    },
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point,
                    targets: &[Some(wgpu::ColorTargetState {
                        format: RENDER_FORMAT,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: if mesh {
                    wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        ..Default::default()
                    }
                } else {
                    wgpu::PrimitiveState::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: SAMPLE_COUNT,
                    ..Default::default()
                },
                multiview: None,
                cache: self.pipeline_cache.as_ref(),
            })
    }

    pub(crate) fn image_composite_pipeline(&self) -> &wgpu::RenderPipeline {
        self.image_composite_pipeline.get_or_init(|| {
            let module = self.shader_image();
            self.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("rust_motion_image_composite_pipeline"),
                    layout: Some(&self.pipeline_layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: "vs_main",
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module,
                        entry_point: "fs_image",
                        targets: &[Some(wgpu::ColorTargetState {
                            format: RENDER_FORMAT,
                            blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview: None,
                    cache: self.pipeline_cache.as_ref(),
                })
        })
    }

    pub(crate) fn premultiplied_composite_pipeline(&self) -> &wgpu::RenderPipeline {
        self.premultiplied_composite_pipeline.get_or_init(|| {
            let module = self.shader_image();
            self.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("rust_motion_premultiplied_composite_pipeline"),
                    layout: Some(&self.pipeline_layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: "vs_main",
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module,
                        entry_point: "fs_premultiplied_image",
                        targets: &[Some(wgpu::ColorTargetState {
                            format: RENDER_FORMAT,
                            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview: None,
                    cache: self.pipeline_cache.as_ref(),
                })
        })
    }

    pub(crate) fn premultiplied_load_pipeline(&self) -> &wgpu::RenderPipeline {
        self.premultiplied_load_pipeline.get_or_init(|| {
            let module = self.shader_image();
            self.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("rust_motion_premultiplied_load_pipeline"),
                    layout: Some(&self.pipeline_layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: "vs_main",
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module,
                        entry_point: "fs_premultiplied_image",
                        targets: &[Some(wgpu::ColorTargetState {
                            format: RENDER_FORMAT,
                            blend: Some(wgpu::BlendState::REPLACE),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState {
                        count: SAMPLE_COUNT,
                        ..Default::default()
                    },
                    multiview: None,
                    cache: self.pipeline_cache.as_ref(),
                })
        })
    }

    pub(crate) fn premultiplied_blend_composite_pipeline(&self) -> &wgpu::RenderPipeline {
        self.premultiplied_blend_composite_pipeline.get_or_init(|| {
            let module = self.shader_image();
            self.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("rust_motion_premultiplied_blend_composite_pipeline"),
                    layout: Some(&self.pipeline_layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: "vs_main",
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module,
                        entry_point: "fs_premultiplied_blend",
                        targets: &[Some(wgpu::ColorTargetState {
                            format: RENDER_FORMAT,
                            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview: None,
                    cache: self.pipeline_cache.as_ref(),
                })
        })
    }

    pub(crate) fn path_mask_pipeline(&self) -> &wgpu::RenderPipeline {
        self.path_mask_pipeline.get_or_init(|| {
            let module = self.shader_mesh();
            self.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("rust_motion_path_mask_pipeline"),
                    layout: Some(&self.pipeline_layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: "vs_mesh",
                        buffers: &[wgpu::VertexBufferLayout {
                            array_stride: std::mem::size_of::<GpuVertex>() as u64,
                            step_mode: wgpu::VertexStepMode::Vertex,
                            attributes: &MESH_ATTRIBUTES,
                        }],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module,
                        entry_point: "fs_solid",
                        targets: &[Some(wgpu::ColorTargetState {
                            format: wgpu::TextureFormat::R8Unorm,
                            blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::RED,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        ..Default::default()
                    },
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview: None,
                    cache: self.pipeline_cache.as_ref(),
                })
        })
    }

    /// Return the pipeline for a draw's blend code (`2`=screen,
    /// `1` and `3..=25`=backdrop blend, otherwise normal alpha blending).
    /// `Multiply` uses the backdrop shader so transparent/translucent
    /// destinations keep the W3C `Sc * (1 - Da)` term.
    pub(crate) fn blend_pipeline(
        &self,
        blend_code: u32,
        slot: DrawPipelineSlot,
    ) -> &wgpu::RenderPipeline {
        // Premultiplied screen: src + dst - src * dst = src * (1 - dst) + dst.
        let screen = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::OneMinusDst,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent::OVER,
        };
        // Backdrop-blended modes compute the blend in the shader from a copy
        // of the destination and return a premultiplied source-over color.
        let backdrop_blend = wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING;

        match (blend_code, slot) {
            (2, DrawPipelineSlot::Analytic) => self.screen_pipeline.get_or_init(|| {
                self.create_blend_pipeline("rust_motion_screen_pipeline", "fs_main", slot, screen)
            }),
            (2, DrawPipelineSlot::Mesh) => self.screen_mesh_pipeline.get_or_init(|| {
                self.create_blend_pipeline(
                    "rust_motion_screen_mesh_pipeline",
                    "fs_solid",
                    slot,
                    screen,
                )
            }),
            (2, DrawPipelineSlot::Image) => self.screen_image_pipeline.get_or_init(|| {
                self.create_blend_pipeline(
                    "rust_motion_screen_image_pipeline",
                    "fs_image",
                    slot,
                    screen,
                )
            }),
            (2, DrawPipelineSlot::Text) => self.screen_text_pipeline.get_or_init(|| {
                self.create_blend_pipeline(
                    "rust_motion_screen_text_pipeline",
                    "fs_text",
                    slot,
                    screen,
                )
            }),
            (1 | 3..=25, DrawPipelineSlot::Analytic) => {
                self.backdrop_blend_pipeline.get_or_init(|| {
                    self.create_blend_pipeline(
                        "rust_motion_backdrop_blend_pipeline",
                        "fs_main",
                        slot,
                        backdrop_blend,
                    )
                })
            }
            (1 | 3..=25, DrawPipelineSlot::Mesh) => {
                self.backdrop_blend_mesh_pipeline.get_or_init(|| {
                    self.create_blend_pipeline(
                        "rust_motion_backdrop_blend_mesh_pipeline",
                        "fs_solid",
                        slot,
                        backdrop_blend,
                    )
                })
            }
            (1 | 3..=25, DrawPipelineSlot::Image) => {
                self.backdrop_blend_image_pipeline.get_or_init(|| {
                    self.create_blend_pipeline(
                        "rust_motion_backdrop_blend_image_pipeline",
                        "fs_image",
                        slot,
                        backdrop_blend,
                    )
                })
            }
            (1 | 3..=25, DrawPipelineSlot::Text) => {
                self.backdrop_blend_text_pipeline.get_or_init(|| {
                    self.create_blend_pipeline(
                        "rust_motion_backdrop_blend_text_pipeline",
                        "fs_text",
                        slot,
                        backdrop_blend,
                    )
                })
            }
            (_, DrawPipelineSlot::Analytic) => &self.pipeline,
            (_, DrawPipelineSlot::Mesh) => self.mesh_pipeline.get_or_init(|| {
                self.create_blend_pipeline(
                    "rust_motion_mesh_pipeline",
                    "fs_solid",
                    slot,
                    wgpu::BlendState::ALPHA_BLENDING,
                )
            }),
            (_, DrawPipelineSlot::Image) => self.image_pipeline.get_or_init(|| {
                self.create_blend_pipeline(
                    "rust_motion_image_pipeline",
                    "fs_image",
                    slot,
                    wgpu::BlendState::ALPHA_BLENDING,
                )
            }),
            (_, DrawPipelineSlot::Text) => self.text_pipeline.get_or_init(|| {
                self.create_blend_pipeline(
                    "rust_motion_text_pipeline",
                    "fs_text",
                    slot,
                    wgpu::BlendState::ALPHA_BLENDING,
                )
            }),
        }
    }
}

impl Drop for GpuContext {
    fn drop(&mut self) {
        if self.is_device_lost() {
            return;
        }
        if let (Some(cache), Some((path, key))) = (&self.pipeline_cache, &self.pipeline_cache_path)
        {
            save_pipeline_cache(path, key, cache);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum DrawPipelineSlot {
    Analytic,
    Mesh,
    Image,
    Text,
}

#[cfg(test)]
mod pipeline_cache_tests {
    use super::*;

    #[test]
    fn pipeline_cache_envelope_round_trips_and_rejects_corruption() {
        let payload = b"fake-wgpu-cache-bytes-1234";
        let encoded = encode_pipeline_cache_file("vulkan-adapter-key", payload);
        assert_eq!(
            decode_pipeline_cache_file(&encoded, "vulkan-adapter-key"),
            Some(payload.as_slice())
        );
        assert_eq!(
            decode_pipeline_cache_file(&encoded, "different-adapter-key"),
            None
        );
        let mut flipped = encoded.clone();
        *flipped.last_mut().unwrap() ^= 1;
        assert_eq!(
            decode_pipeline_cache_file(&flipped, "vulkan-adapter-key"),
            None
        );
        assert_eq!(
            decode_pipeline_cache_file(&encoded[..encoded.len() - 1], "vulkan-adapter-key"),
            None
        );
    }
}
