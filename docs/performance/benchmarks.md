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
