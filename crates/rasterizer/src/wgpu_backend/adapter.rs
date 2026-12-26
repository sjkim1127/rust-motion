//! GPU adapter selection and diagnostics.

use crate::backend::RasterError;
use serde::{Deserialize, Serialize};
use std::sync::{Mutex, PoisonError};

/// Description of the adapter wgpu selected, for diagnostics and policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuAdapterInfo {
    /// Adapter name reported by the driver.
    pub name: String,
    /// Graphics API in use: `metal`, `vulkan`, `dx12` or `gl`.
    pub backend: String,
    /// `discrete`, `integrated`, `virtual` or `software` (or `other`).
    pub device_type: String,
    /// Driver name and version, when the driver reports one.
    pub driver: String,
    /// True when the adapter renders on the CPU (llvmpipe/lavapipe, WARP,
    /// SwiftShader). Such an adapter exercises the GPU code path but is not
    /// faster than the CPU rasterizer.
    pub is_software: bool,
}

impl GpuAdapterInfo {
    pub(crate) fn from_wgpu(info: &wgpu::AdapterInfo) -> Self {
        let device_type = match info.device_type {
            wgpu::DeviceType::DiscreteGpu => "discrete",
            wgpu::DeviceType::IntegratedGpu => "integrated",
            wgpu::DeviceType::VirtualGpu => "virtual",
            wgpu::DeviceType::Cpu => "software",
            wgpu::DeviceType::Other => "other",
        };
        let backend = match info.backend {
            wgpu::Backend::Metal => "metal",
            wgpu::Backend::Vulkan => "vulkan",
            wgpu::Backend::Dx12 => "dx12",
            wgpu::Backend::Gl => "gl",
            wgpu::Backend::BrowserWebGpu => "webgpu",
            wgpu::Backend::Empty => "none",
        };
        let driver = match (info.driver.is_empty(), info.driver_info.is_empty()) {
            (true, true) => String::new(),
            (false, true) => info.driver.clone(),
            (true, false) => info.driver_info.clone(),
            (false, false) => format!("{} {}", info.driver, info.driver_info),
        };
        Self {
            name: info.name.clone(),
            backend: backend.to_string(),
            device_type: device_type.to_string(),
            driver,
            is_software: info.device_type == wgpu::DeviceType::Cpu,
        }
    }
}

/// Create a wgpu instance for the rasterizer.
///
/// Only the primary APIs (Metal on macOS, Vulkan and DX12 on Windows, Vulkan on
/// Linux) are considered by default: the OpenGL backend lacks the storage
/// buffers in vertex shaders and compute shaders the renderer needs. The
/// `WGPU_BACKEND` environment variable (for example `vulkan`, `dx12`, `metal`)
/// overrides the default.
pub(crate) fn create_instance() -> wgpu::Instance {
    let backends = wgpu::util::backend_bits_from_env().unwrap_or(wgpu::Backends::PRIMARY);
    create_instance_for(backends)
}

/// A new instance for `backends`. The rasterizer creates all of its instances
/// here.
///
/// NVIDIA's Vulkan driver (580.82 on Linux) can crash the process when threads
/// load and unload it: two creating instances at once, or one exiting after the
/// last instance was dropped. Creation therefore takes a lock, and the first
/// instance of each backend set is kept, so the driver stays loaded. Each caller
/// still gets its own instance: wgpu 22 can pair a device with another device's
/// queue when threads share one.
pub(crate) fn create_instance_for(backends: wgpu::Backends) -> wgpu::Instance {
    static KEPT: Mutex<Vec<(wgpu::Backends, wgpu::Instance)>> = Mutex::new(Vec::new());
    let create = || {
        wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            ..Default::default()
        })
    };
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    if !kept.iter().any(|(of, _)| *of == backends) {
        kept.push((backends, create()));
    }
    create()
}

/// Request an adapter and reject ones that cannot run the renderer.
pub(crate) async fn request_adapter(
    instance: &wgpu::Instance,
) -> Result<wgpu::Adapter, RasterError> {
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::util::power_preference_from_env()
                .unwrap_or(wgpu::PowerPreference::HighPerformance),
            compatible_surface: None,
            force_fallback_adapter: false,
        })
        .await
        .ok_or_else(|| {
            RasterError::Init(
                "No GPU adapter found (looked for Metal, Vulkan and DX12). Install a GPU \
                 driver or use --backend native."
                    .into(),
            )
        })?;
    let required = wgpu::DownlevelFlags::COMPUTE_SHADERS | wgpu::DownlevelFlags::VERTEX_STORAGE;
    let flags = adapter.get_downlevel_capabilities().flags;
    if !flags.contains(required) {
        let info = GpuAdapterInfo::from_wgpu(&adapter.get_info());
        return Err(RasterError::Init(format!(
            "GPU adapter '{}' ({}) lacks compute shaders or vertex-stage storage buffers",
            info.name, info.backend
        )));
    }
    Ok(adapter)
}

/// Find out which adapter the GPU backend would use without creating a device.
///
/// Fails with the same error `WgpuBackend::new` would report when no usable
/// adapter exists.
pub fn probe_gpu_adapter() -> Result<GpuAdapterInfo, RasterError> {
    pollster::block_on(async {
        let instance = create_instance();
        let adapter = request_adapter(&instance).await?;
        Ok(GpuAdapterInfo::from_wgpu(&adapter.get_info()))
    })
}
