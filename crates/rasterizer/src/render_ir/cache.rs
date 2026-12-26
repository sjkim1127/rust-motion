//! Temporal execution-plan caching and adaptive CPU/GPU scheduling policy.
//!
//! Caches lowered [`ExecutionPlan`] values only under complete canonical keys
//! (serialized scene bytes including parameters and asset paths, target
//! dimensions, color space, device generation, and backend lowering options),
//! with strict entry and byte budgets and LRU eviction. JSON writes NaN and both
//! infinities as `null`, so a plan is reused only if its scene also compares equal.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::lower::{lower_scene_to_plan, LowerOptions};
use super::types::{CapabilityFlags, ColorSpace, PassOp};
use super::validate::{ExecutionPlan, GraphValidationError};
use crate::backend::FrameConfig;
use crate::scene::Scene;

/// Default maximum number of cached [`ExecutionPlan`] entries.
pub(crate) const DEFAULT_PLAN_CACHE_MAX_ENTRIES: usize = 64;
/// Default maximum total memory budget for cached keys and estimated plans.
pub(crate) const DEFAULT_PLAN_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;
/// Default maximum byte budget for pooled GPU DAG intermediate textures.
pub(crate) const DEFAULT_DAG_TEXTURE_POOL_MAX_BYTES: u64 = 128 * 1024 * 1024;

/// Deterministic override for CPU vs GPU backend selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ExecutionPolicy {
    /// Use the default GPU path, switching to CPU only when opted in and
    /// measured end-to-end timings show CPU is faster beyond hysteresis.
    #[default]
    Auto,
    /// Always prefer the GPU executor (subject to capability/strict rules).
    ForceGpu,
    /// Always route execution to the CPU reference renderer.
    ForceCpu,
}

/// Backend recommendation produced by [`AdaptiveScheduler`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectedBackend {
    Gpu,
    Cpu,
}

/// Canonical key for an [`ExecutionPlan`]. Scenes that differ only in non-finite floats
/// share it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PlanCacheKey {
    width: u32,
    height: u32,
    color_space: ColorSpace,
    device_generation: u64,
    max_texture_dimension_2d: u32,
    capabilities: CapabilityFlags,
    msaa_samples: u32,
    scene_bytes: Vec<u8>,
}

impl PlanCacheKey {
    /// Build a complete canonical key. Returns `None` if the scene cannot be
    /// serialized or exceeds `max_scene_bytes`.
    pub(crate) fn from_scene(
        scene: &Scene,
        width: u32,
        height: u32,
        color_space: ColorSpace,
        device_generation: u64,
        opts: &LowerOptions,
        max_scene_bytes: usize,
    ) -> Option<Self> {
        let scene_bytes = serde_json::to_vec(scene).ok()?;
        if scene_bytes.len() > max_scene_bytes {
            return None;
        }
        Some(Self {
            width,
            height,
            color_space,
            device_generation,
            max_texture_dimension_2d: opts.max_texture_dimension_2d,
            capabilities: opts.capabilities,
            msaa_samples: opts.msaa_samples,
            scene_bytes,
        })
    }

    fn estimated_bytes(&self) -> usize {
        // Key bytes plus a conservative factor for the scene and ExecutionPlan copies.
        self.scene_bytes.len().saturating_mul(3).saturating_add(256)
    }
}

/// Snapshot of [`PlanCache`] telemetry counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlanCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub entries: usize,
    pub bytes: usize,
    pub max_entries: usize,
    pub max_bytes: usize,
}

struct CachedPlanEntry {
    plan: Arc<ExecutionPlan>,
    /// What the plan was lowered from.
    scene: Scene,
    bytes: usize,
}

/// Bounded LRU cache mapping complete [`PlanCacheKey`] values to lowered plans.
pub(crate) struct PlanCache {
    entries: HashMap<PlanCacheKey, CachedPlanEntry>,
    lru: VecDeque<PlanCacheKey>,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    device_generation: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl Default for PlanCache {
    fn default() -> Self {
        Self::new(DEFAULT_PLAN_CACHE_MAX_ENTRIES, DEFAULT_PLAN_CACHE_MAX_BYTES)
    }
}

impl PlanCache {
    pub(crate) fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            lru: VecDeque::new(),
            bytes: 0,
            max_entries,
            max_bytes,
            device_generation: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    pub(crate) fn device_generation(&self) -> u64 {
        self.device_generation
    }

    pub(crate) fn set_limits(&mut self, max_entries: usize, max_bytes: usize) {
        self.max_entries = max_entries;
        self.max_bytes = max_bytes;
        self.evict_to_budget();
    }

    /// Clear all cached plans and advance the device generation (for edits or
    /// device-lost recovery).
    pub(crate) fn invalidate_and_advance_generation(&mut self) {
        self.entries.clear();
        self.lru.clear();
        self.bytes = 0;
        self.device_generation = self.device_generation.wrapping_add(1);
    }

    /// Clear all cached plans without advancing the device generation.
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.lru.clear();
        self.bytes = 0;
    }

    pub(crate) fn stats(&self) -> PlanCacheStats {
        PlanCacheStats {
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
            entries: self.entries.len(),
            bytes: self.bytes,
            max_entries: self.max_entries,
            max_bytes: self.max_bytes,
        }
    }

    /// Look up the cached plan of `scene` under its key, updating LRU recency on hit.
    fn get(&mut self, key: &PlanCacheKey, scene: &Scene) -> Option<Arc<ExecutionPlan>> {
        if key.device_generation != self.device_generation {
            self.misses = self.misses.saturating_add(1);
            return None;
        }
        let plan = self
            .entries
            .get(key)
            .filter(|entry| entry.scene == *scene)
            .map(|entry| Arc::clone(&entry.plan));
        if plan.is_some() {
            self.hits = self.hits.saturating_add(1);
            self.touch(key);
        } else {
            self.misses = self.misses.saturating_add(1);
        }
        plan
    }

    /// Insert a lowered plan, evicting oldest entries to stay within budgets.
    fn insert(&mut self, key: PlanCacheKey, scene: &Scene, plan: Arc<ExecutionPlan>) {
        if self.max_entries == 0 || self.max_bytes == 0 {
            return;
        }
        if key.device_generation != self.device_generation {
            return;
        }
        let entry_bytes = key.estimated_bytes();
        if entry_bytes > self.max_bytes {
            return;
        }
        if let Some(prev) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(prev.bytes);
            self.lru.retain(|k| k != &key);
        }
        self.bytes = self.bytes.saturating_add(entry_bytes);
        self.lru.push_back(key.clone());
        self.entries.insert(
            key,
            CachedPlanEntry {
                plan,
                scene: scene.clone(),
                bytes: entry_bytes,
            },
        );
        self.evict_to_budget();
    }

    /// Retrieve a cached plan or lower `scene` on a miss.
    pub(crate) fn get_or_lower(
        &mut self,
        scene: &Scene,
        config: &FrameConfig,
        color_space: ColorSpace,
        opts: &LowerOptions,
    ) -> Result<Arc<ExecutionPlan>, GraphValidationError> {
        let max_scene_bytes = self.max_bytes / 3;
        if let Some(key) = (self.max_entries > 0 && max_scene_bytes > 0)
            .then(|| {
                PlanCacheKey::from_scene(
                    scene,
                    config.width,
                    config.height,
                    color_space,
                    self.device_generation,
                    opts,
                    max_scene_bytes,
                )
            })
            .flatten()
        {
            if let Some(hit) = self.get(&key, scene) {
                return Ok(hit);
            }
            let plan = Arc::new(lower_scene_to_plan(scene, config, opts)?);
            self.insert(key, scene, Arc::clone(&plan));
            return Ok(plan);
        }
        self.misses = self.misses.saturating_add(1);
        Ok(Arc::new(lower_scene_to_plan(scene, config, opts)?))
    }

    fn touch(&mut self, key: &PlanCacheKey) {
        if self.lru.back() == Some(key) {
            return;
        }
        if let Some(pos) = self.lru.iter().position(|k| k == key) {
            if let Some(item) = self.lru.remove(pos) {
                self.lru.push_back(item);
            }
        }
    }

    fn evict_to_budget(&mut self) {
        while self.entries.len() > self.max_entries || self.bytes > self.max_bytes {
            let Some(oldest) = self.lru.pop_front() else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(removed.bytes);
                self.evictions = self.evictions.saturating_add(1);
            }
        }
    }
}

/// Coarse workload signature for adaptive CPU vs GPU cost tracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WorkloadSignature {
    pub width: u32,
    pub height: u32,
    pub pass_bucket: u8,
    pub has_cpu_island: bool,
    pub has_compute: bool,
}

impl WorkloadSignature {
    /// Classify a lowered [`ExecutionPlan`] into a reusable workload bucket.
    pub(crate) fn from_plan(plan: &ExecutionPlan) -> Self {
        let pass_count = plan.pass_order.len();
        let pass_bucket = match pass_count {
            0..=1 => 0,
            2..=4 => 1,
            5..=12 => 2,
            _ => 3,
        };
        let mut has_cpu_island = false;
        let mut has_compute = false;
        for pid in &plan.pass_order {
            if let Some(pass) = plan.graph.pass(*pid) {
                match pass.op {
                    PassOp::CpuIsland { .. } => has_cpu_island = true,
                    PassOp::Compute { .. } => has_compute = true,
                    _ => {}
                }
            }
        }
        Self {
            width: plan.graph.width,
            height: plan.graph.height,
            pass_bucket,
            has_cpu_island,
            has_compute,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct TimingEstimate {
    ewma_ns: f64,
    samples: u32,
}

impl TimingEstimate {
    fn record(&mut self, duration_ns: u64) {
        let sample = duration_ns as f64;
        if self.samples == 0 {
            self.ewma_ns = sample;
        } else {
            // Smooth recent runs without losing responsiveness to workload shifts.
            const ALPHA: f64 = 0.35;
            self.ewma_ns = ALPHA * sample + (1.0 - ALPHA) * self.ewma_ns;
        }
        self.samples = self.samples.saturating_add(1);
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct WorkloadTimings {
    gpu: TimingEstimate,
    cpu: TimingEstimate,
}

/// Measured end-to-end cost tracker that selects CPU vs GPU with hysteresis.
pub(crate) struct AdaptiveScheduler {
    policy: ExecutionPolicy,
    adaptive_enabled: bool,
    min_samples: u32,
    /// Relative margin required to switch away from the GPU default (e.g. 1.15 = 15% faster).
    hysteresis_ratio: f64,
    timings: HashMap<WorkloadSignature, WorkloadTimings>,
}

impl Default for AdaptiveScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl AdaptiveScheduler {
    pub(crate) fn new() -> Self {
        Self {
            policy: ExecutionPolicy::Auto,
            adaptive_enabled: false,
            min_samples: 3,
            hysteresis_ratio: 1.15,
            timings: HashMap::new(),
        }
    }

    pub(crate) fn policy(&self) -> ExecutionPolicy {
        self.policy
    }

    pub(crate) fn set_policy(&mut self, policy: ExecutionPolicy) {
        self.policy = policy;
    }

    pub(crate) fn set_adaptive_enabled(&mut self, enabled: bool) {
        self.adaptive_enabled = enabled;
    }

    pub(crate) fn is_adaptive_enabled(&self) -> bool {
        self.adaptive_enabled
    }

    pub(crate) fn record_sample(
        &mut self,
        sig: WorkloadSignature,
        backend: SelectedBackend,
        elapsed_ns: u64,
    ) {
        let entry = self.timings.entry(sig).or_default();
        match backend {
            SelectedBackend::Gpu => entry.gpu.record(elapsed_ns),
            SelectedBackend::Cpu => entry.cpu.record(elapsed_ns),
        }
    }

    pub(crate) fn recommend(&self, sig: WorkloadSignature) -> SelectedBackend {
        match self.policy {
            ExecutionPolicy::ForceGpu => SelectedBackend::Gpu,
            ExecutionPolicy::ForceCpu => SelectedBackend::Cpu,
            ExecutionPolicy::Auto => {
                if !self.adaptive_enabled {
                    return SelectedBackend::Gpu;
                }
                let Some(entry) = self.timings.get(&sig) else {
                    return SelectedBackend::Gpu;
                };
                if entry.gpu.samples < self.min_samples || entry.cpu.samples < self.min_samples {
                    return SelectedBackend::Gpu;
                }
                if entry.cpu.ewma_ns * self.hysteresis_ratio < entry.gpu.ewma_ns {
                    SelectedBackend::Cpu
                } else {
                    SelectedBackend::Gpu
                }
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        self.timings.clear();
    }
}
