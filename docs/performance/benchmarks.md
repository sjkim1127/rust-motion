# Benchmarks

Performance claims need a reproducible measurement: name the benchmark, its inputs, the machine,
the numbers before and after the change and their spread. Compare a change with the previous
commit or with the CPU reference renderer on the same machine, never with another machine.

## Micro-benchmarks

Every crate except `rust-motion-python` has a criterion suite in `benches/micro.rs`. Each suite
has one group, named after the crate, that times that crate's hot paths on fixed, seeded,
in-memory inputs. The python crate is a `cdylib` only, so a benchmark has nothing to link
against; the crates it wraps cover it. The rasterizer also keeps `render_bench` for whole frames.

```bash
cargo bench -p rust-motion-color --bench micro                  # one crate
cargo bench -p rust-motion-psd --bench micro -- rle_decode      # filter by name
cargo bench -p rust-motion-affinity --features synth --bench micro
```

Criterion stores results in `target/criterion` and compares each run with the previous one on
the same machine. To compare two commits, run the suite at the base commit with
`-- --save-baseline base`, then at the change with `-- --baseline base`.

CI only checks that the suites still build and run: the `Micro-benchmark smoke` step of
`Test (ubuntu-latest)` runs every benchmark once in a debug build, without timing. Hosted runners
are too noisy for timing.

## GPU benchmark

The `gpu_profile` example of `rust-motion-rasterizer` writes a JSON benchmark artifact:

```sh
cargo run --release -p rust-motion-rasterizer --features gpu --example gpu_profile -- \
    --resolutions 720p,1080p,4k --frames 30 --runs 3 --out gpu-bench.json
```

- **Scenes**: vector shapes, text, images, a GPU blur layer, a GPU color effect, GPU fractal noise, a bounded CPU island (`Scene3D`) and a whole-frame CPU fallback. `--scenes` picks a subset.
- **Runs**: each scene and resolution gets a cold run on fresh backends (GPU device creation is reported apart as `init_ms`), then `--runs` warm runs paired with the same inputs. Pairs alternate which backend goes first. The GPU side goes through `render_stream`, like `--backend gpu`. The CPU side renders frames in parallel on every core, like `--backend native`.
- **Per run**: wall-clock FPS, frame-time p50/p95, upload and readback bytes, GPU frame coverage, fallback categories, CPU island area, GPU execution time from timestamp queries when the adapter has them, and the full stage profile.
- **Stages**: `stages_p50_ms` gives the per-frame p50 of each host-side stage. `scene_compile` is turning the scene into draw lists or a pass plan, `encode_submit` is recording and submitting GPU commands, `cpu_render` is CPU fallback and island rendering, and `submission_wait` is waiting for the GPU. Stages of frames in flight overlap, so they need not add up to the frame interval.
- `--resolutions 8k` adds 7680×4320. It is not in the default set because the CPU reference is slow at that size.
- **Metadata**: commit, build profile, features, OS, architecture and adapter. Video encoding and hardware utilization are not measured, and the artifact says so.
- **Summary**: a case is called `gpu_faster` or `cpu_faster` only with at least three warm pairs whose FPS ranges are more than 5% apart. Otherwise it is `inconclusive`.

CI runs a short 720p pass on lavapipe and WARP and uploads it with the conformance artifacts. Those numbers check that the benchmark works; they say nothing about speed.

## GPU A/B

`benchmark.yml` builds the `gpu_profile` example at the branch and at a base commit (default
`origin/main`), runs both on one runner in alternating rounds, and writes a table of warm FPS for
the CPU reference and the GPU path with the change and round-to-round spread
(`scripts/ci/bench_compare.py`). The raw artifacts are uploaded.

Hosted runners have no GPU: the GPU column runs on lavapipe and measures CPU time. For GPU
claims, run `gpu_profile` on a hardware adapter and compare the two commits the same way:

```bash
python3 scripts/ci/bench_compare.py --base base-*.json --head head-*.json
```

Quote a speedup only with the artifacts that back it, and against the CPU reference or the
previous commit, not against another machine.

## Hardware validation (Google Colab NVIDIA Tesla T4)

Because GitHub-hosted CI runners have no hardware GPU, NVIDIA/Vulkan validation and disk
`PipelineCache` (`RMPC`) measurements were run on a Google Colab **Tesla T4** runtime
(Ubuntu 24.04.5, 2 vCPU, 12 GiB RAM, driver `580.82.07`, Vulkan `1.4.312`, commit `7dccc2c`).
L4 allocation timed out waiting on `/tun/m/assign` (>3 min), so these measurements are from T4.

### Vulkan ICD setup on Colab Ubuntu 24.04

The Colab container mounts `/usr/lib64-nvidia/libGLX_nvidia.so.0` without exporting a usable
`vkCreateInstance` entry point, while `/usr/lib64-nvidia/libEGL_nvidia.so.0` exposes Vulkan 1.4.
Point the loader at `libEGL_nvidia.so.0`:

```bash
apt-get install -y vulkan-tools libvulkan1 libvulkan-dev pkg-config build-essential
mkdir -p /etc/vulkan/icd.d
cat > /etc/vulkan/icd.d/nvidia_icd.json <<'ICD'
{
    "file_format_version" : "1.0.1",
    "ICD": {
        "library_path": "/usr/lib64-nvidia/libEGL_nvidia.so.0",
        "api_version" : "1.4.312"
    }
}
ICD
export LD_LIBRARY_PATH=/usr/lib64-nvidia
export VK_ICD_FILENAMES=/etc/vulkan/icd.d/nvidia_icd.json
vulkaninfo --summary
```

### Correctness checks (`RUST_MOTION_REQUIRE_GPU=1`)

- `cargo test --locked -p rust-motion-rasterizer --features gpu --test conformance`: **3 passed, 0 failed** (`12.91s`)
- `cargo test --locked -p rust-motion-rasterizer --features gpu --test gpu_cpu_parity`: **4 passed, 0 failed** (`5.30s`)
- Key WGPU unit tests (`pipeline_cache_envelope_round_trips_and_rejects_corruption`,
  `device_lost_marks_backend_and_returns_error`, `dag_texture_pool_enforces_byte_budget`,
  `gpu_separable_blend_modes_match_cpu`, `plan_cache_handles_sequential_reverse_and_random_access`):
  **5 passed, 0 failed** (`1.56s`)

### Vulkan `PipelineCache` (`RMPC`) cold-start measurements

Measured with release `gpu_profile --resolutions 1080p --frames 5 --runs 1`,
`__GL_SHADER_DISK_CACHE=0`, and 5 fresh processes per mode (cache cleared before each cold run,
reusing `wgpu_pipeline_cache_vulkan_4318_7864.wgpu-cache` = `233,255 bytes` for warm-cache runs):

| Scene (`cold_wall_ms`) | No disk cache (median, range) | Reused `RMPC` cache (median, range) | Speedup |
|---|---:|---:|---:|
| `media_images` | `202.61 ms` (`199.78–312.60`) | `28.93 ms` (`28.30–30.39`) | `7.00×` |
| `text_80` | `250.52 ms` (`241.22–384.25`) | `98.22 ms` (`96.95–145.55`) | `2.55×` |
| `vfx_blur_layer` | `102.25 ms` (`100.36–130.95`) | `40.00 ms` (`39.19–55.05`) | `2.56×` |
| `vector_grid` | `25.11 ms` (`21.97–25.77`) | `25.21 ms` (`24.34–30.45`) | `1.00×` (eager analytic PSO only) |

Device creation (`init_ms`) remained `181–193 ms` in both modes (`VkDevice` fixed overhead); the
speedup comes from skipping lazy PSO driver compilation on the first frame.

### Paired throughput on Tesla T4 vs 2 vCPU (`1080p`, 20 frames × 3 runs, 100.0% GPU coverage)

| Scene | CPU (2 vCPU) | Tesla T4 (Vulkan) | Speedup | Verdict |
|---|---:|---:|---:|---|
| `media_images` | `5.7 fps` (`4.5–7.1`) | `182.9 fps` (`182.3–868.4`) | `31.86×` | `gpu_faster` |
| `vector_grid` | `35.7 fps` (`35.2–36.7`) | `823.4 fps` (`806.6–825.0`) | `23.09×` | `gpu_faster` |
| `text_80` | `54.3 fps` (`53.7–56.6`) | `773.4 fps` (`738.7–828.1`) | `14.23×` | `gpu_faster` |
| `vfx_blur_layer` | `14.7 fps` (`8.1–14.8`) | `167.7 fps` (`51.5–456.4`) | `11.42×` | `gpu_faster` |
