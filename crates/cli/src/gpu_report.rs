//! GPU availability reporting for `doctor` and `inspect backends`.

use serde::{Deserialize, Serialize};

/// Whether the GPU backend is compiled in and has a usable adapter.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GpuCheck {
    /// The binary was built with the `gpu` feature.
    pub compiled: bool,
    /// An adapter that can run the renderer was found.
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    /// Graphics API: `metal`, `vulkan` or `dx12`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    /// The adapter renders on the CPU, so `--backend auto` will not pick it.
    #[serde(default)]
    pub software: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl GpuCheck {
    /// One line for human-readable output.
    pub fn summary(&self) -> String {
        if !self.compiled {
            return "not compiled in (rebuild with --features gpu)".into();
        }
        match (&self.adapter, &self.error) {
            (Some(name), _) => format!(
                "{name} ({}, {}){}",
                self.api.as_deref().unwrap_or("?"),
                self.device_type.as_deref().unwrap_or("?"),
                if self.software {
                    " - software renderer, not used by --backend auto"
                } else {
                    ""
                }
            ),
            (None, Some(error)) => format!("unavailable: {error}"),
            (None, None) => "unavailable".into(),
        }
    }
}

/// Probe the GPU without rendering anything.
#[cfg(feature = "gpu")]
pub fn check_gpu() -> GpuCheck {
    match rust_motion_rasterizer::probe_gpu_adapter() {
        Ok(info) => GpuCheck {
            compiled: true,
            available: true,
            adapter: Some(info.name),
            api: Some(info.backend),
            device_type: Some(info.device_type),
            driver: Some(info.driver).filter(|driver| !driver.is_empty()),
            software: info.is_software,
            error: None,
        },
        Err(error) => GpuCheck {
            compiled: true,
            error: Some(error.to_string()),
            ..GpuCheck::default()
        },
    }
}

#[cfg(not(feature = "gpu"))]
pub fn check_gpu() -> GpuCheck {
    GpuCheck::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_explains_why_the_gpu_is_not_used() {
        assert!(GpuCheck::default().summary().contains("--features gpu"));
        let missing = GpuCheck {
            compiled: true,
            error: Some("No GPU adapter found".into()),
            ..GpuCheck::default()
        };
        assert!(missing.summary().starts_with("unavailable: No GPU"));
        let software = GpuCheck {
            compiled: true,
            available: true,
            adapter: Some("llvmpipe".into()),
            api: Some("vulkan".into()),
            device_type: Some("software".into()),
            software: true,
            ..GpuCheck::default()
        };
        assert!(software.summary().contains("software renderer"));
    }

    #[test]
    fn check_matches_the_build_configuration() {
        let check = check_gpu();
        assert_eq!(check.compiled, cfg!(feature = "gpu"));
        // Whether an adapter exists depends on the machine; the report must be
        // self-consistent either way.
        assert_eq!(check.available, check.adapter.is_some());
    }
}
