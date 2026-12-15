#!/usr/bin/env python3
"""Validate a rust-motion.gpu-bench/2 artifact and recompute its summary.

    python3 benchmarks/check_gpu_bench.py target/gpu-bench.json
    python3 benchmarks/check_gpu_bench.py target/gpu-bench.json --require-hardware

Checks the schema, provenance, cold/warm layout, per-run frame accounting,
coverage gates, parity and strict-GPU reports, and recomputes every summary
statistic and verdict from the raw runs. Exits non-zero if anything disagrees.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from pathlib import Path

SCHEMA = "rust-motion.gpu-bench/2"
MAX_PARITY_MEAN = 8.0
MAX_PARITY_OUTLIER_FRACTION = 0.10
MIN_PAIRS_FOR_VERDICT = 5
VERDICT_MARGIN = 0.05
# Two-sided 95% Student-t critical values for 1..30 degrees of freedom; >30 uses 2.042.
T_TABLE = [
    12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228,
    2.201, 2.179, 2.160, 2.145, 2.131, 2.120, 2.110, 2.101, 2.093, 2.086,
    2.080, 2.074, 2.069, 2.064, 2.060, 2.056, 2.052, 2.048, 2.045, 2.042,
]
EXPECTED_PATHS = {
    "gpu_only",
    "gpu_with_island",
    "cpu_fallback_texture_limit",
    "cpu_fallback_offscreen_composite",
    "cpu_fallback_unsupported_content",
    "cpu_fallback_other",
}


def close(a: float, b: float, tol: float = 1e-6) -> bool:
    return math.isclose(a, b, rel_tol=tol, abs_tol=tol)


def median(values: list[float]) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    n = len(ordered)
    if n % 2 == 1:
        return ordered[n // 2]
    return (ordered[n // 2 - 1] + ordered[n // 2]) / 2.0


def t_critical_95(df: int) -> float:
    if df <= 0:
        return math.inf
    if df <= 30:
        return T_TABLE[df - 1]
    return 2.042


def recompute_summary(runs: list[dict], width: int, height: int) -> dict:
    warm_cpu = [r for r in runs if r["phase"] == "warm" and r["backend"] == "cpu"]
    warm_gpu = [r for r in runs if r["phase"] == "warm" and r["backend"] == "wgpu"]
    cpu_fps = sorted(float(r["fps"]) for r in warm_cpu)
    gpu_fps = sorted(float(r["fps"]) for r in warm_gpu)

    def fps_range(values: list[float]) -> dict:
        return {"min": values[0], "median": values[len(values) // 2], "max": values[-1]}

    cpu_by_run = {int(r["run"]): float(r["fps"]) for r in warm_cpu}
    gpu_by_run = {int(r["run"]): float(r["fps"]) for r in warm_gpu}
    paired = [
        gpu_by_run[i] / cpu_by_run[i]
        for i in sorted(set(cpu_by_run) & set(gpu_by_run))
    ]
    logs = [math.log(ratio) for ratio in paired]
    log_mean = sum(logs) / len(logs) if logs else 0.0
    geomean = math.exp(log_mean)
    ci95 = None
    if len(logs) >= 2:
        variance = sum((x - log_mean) ** 2 for x in logs) / (len(logs) - 1)
        half = t_critical_95(len(logs) - 1) * math.sqrt(variance) / math.sqrt(len(logs))
        ci95 = [math.exp(log_mean - half), math.exp(log_mean + half)]

    verdict = "inconclusive"
    if len(paired) >= MIN_PAIRS_FOR_VERDICT and ci95 is not None:
        if ci95[0] > 1.0 + VERDICT_MARGIN:
            verdict = "gpu_faster"
        elif ci95[1] < 1.0 / (1.0 + VERDICT_MARGIN):
            verdict = "cpu_faster"

    gpu_frames = sum(int(r["gpu"]["gpu_frames"]) for r in warm_gpu)
    fallback_frames = sum(int(r["gpu"]["cpu_fallback_frames"]) for r in warm_gpu)
    island_pixels = sum(int(r["gpu"]["cpu_island_pixels"]) for r in warm_gpu)
    total_pixels = max(
        1, sum(int(r["frames"]) * width * height for r in warm_gpu)
    )
    return {
        "cpu_warm_fps": fps_range(cpu_fps),
        "gpu_warm_fps": fps_range(gpu_fps),
        "median_speedup": (gpu_fps[len(gpu_fps) // 2] / cpu_fps[len(cpu_fps) // 2]),
        "paired_speedups": paired,
        "median_paired_speedup": median(paired),
        "speedup_geomean": geomean,
        "speedup_ci95": ci95,
        "gpu_frame_coverage": gpu_frames / max(1, gpu_frames + fallback_frames),
        "cpu_island_pixel_share": island_pixels / total_pixels,
        "verdict": verdict,
    }


def check_run_accounting(
    run: dict, expected_path: str, frames: int, failures: list[str], label: str
) -> None:
    if int(run.get("frames", -1)) != frames:
        failures.append(f"{label}: frames {run.get('frames')} != {frames}")
    wall_ms = float(run.get("wall_ms", 0.0))
    if wall_ms <= 0.0:
        failures.append(f"{label}: wall_ms must be positive")
    else:
        expected_fps = frames * 1000.0 / wall_ms
        if not close(float(run.get("fps", 0.0)), expected_fps, 1e-4):
            failures.append(
                f"{label}: fps {run.get('fps')} != frames*1000/wall_ms {expected_fps}"
            )
    if run.get("backend") != "wgpu":
        return
    gpu = run.get("gpu")
    if not isinstance(gpu, dict):
        failures.append(f"{label}: missing GPU telemetry")
        return
    gpu_frames = int(gpu.get("gpu_frames", -1))
    fallback = int(gpu.get("cpu_fallback_frames", -1))
    breakdown = gpu.get("fallback") or {}
    breakdown_total = sum(int(breakdown.get(k, 0)) for k in ("texture_limit", "offscreen_composite", "unsupported_content"))
    islands = int(gpu.get("cpu_island_frames", -1))
    if gpu_frames < 0 or fallback < 0 or gpu_frames + fallback != frames:
        failures.append(
            f"{label}: gpu_frames {gpu_frames} + cpu_fallback_frames {fallback} != {frames}"
        )
    if breakdown_total != fallback:
        failures.append(
            f"{label}: fallback breakdown total {breakdown_total} != cpu_fallback_frames {fallback}"
        )
    coverage = float(gpu.get("gpu_frame_coverage", -1.0))
    expected_coverage = gpu_frames / max(1, gpu_frames + fallback)
    if not close(coverage, expected_coverage, 1e-6):
        failures.append(f"{label}: gpu_frame_coverage {coverage} != {expected_coverage}")

    if expected_path == "gpu_only":
        if gpu_frames != frames or fallback != 0 or breakdown_total != 0 or islands != 0:
            failures.append(
                f"{label}: expected gpu_only, got gpu_frames={gpu_frames}, "
                f"fallback={fallback}, breakdown={breakdown_total}, islands={islands}"
            )
    elif expected_path == "gpu_with_island":
        if gpu_frames != frames or fallback != 0 or breakdown_total != 0 or islands <= 0:
            failures.append(
                f"{label}: expected gpu_with_island, got gpu_frames={gpu_frames}, "
                f"fallback={fallback}, breakdown={breakdown_total}, islands={islands}"
            )
    elif expected_path.startswith("cpu_fallback_"):
        category = expected_path.removeprefix("cpu_fallback_")
        category_count = int(breakdown.get(category, 0)) if category != "other" else fallback
        if gpu_frames != 0 or fallback != frames or breakdown_total != frames or category_count != frames:
            failures.append(
                f"{label}: expected all frames to fall back as {category}, got "
                f"gpu_frames={gpu_frames}, fallback={fallback}, breakdown={breakdown}"
            )


def validate_case(case: dict, metadata: dict, errors: list[str]) -> dict:
    scene = case.get("scene", "?")
    resolution = case.get("resolution", "?")
    prefix = f"{scene} @ {resolution}"
    failures: list[str] = []

    for key in ("scene", "description", "expected_path", "resolution", "width", "height", "runs", "summary", "gates"):
        if key not in case:
            failures.append(f"missing case field {key!r}")
    if failures:
        errors.extend(f"{prefix}: {f}" for f in failures)
        return {"scene": scene, "resolution": resolution, "failed": True}

    expected_path = case["expected_path"]
    if expected_path not in EXPECTED_PATHS:
        failures.append(f"unknown expected_path {expected_path!r}")
    width = int(case["width"])
    height = int(case["height"])
    frames = int(metadata.get("frames_per_run", 0))
    warm_runs = int(metadata.get("warm_runs", 0))
    runs = case["runs"]
    if not isinstance(runs, list) or not runs:
        failures.append("runs must be a non-empty list")
    else:
        cold_cpu = [r for r in runs if r.get("phase") == "cold" and r.get("backend") == "cpu"]
        cold_gpu = [r for r in runs if r.get("phase") == "cold" and r.get("backend") == "wgpu"]
        warm = [r for r in runs if r.get("phase") == "warm"]
        if len(cold_cpu) != 1 or len(cold_gpu) != 1:
            failures.append(
                f"expected one cold CPU and one cold GPU run, got {len(cold_cpu)} and {len(cold_gpu)}"
            )
        if cold_gpu:
            init_ms = cold_gpu[0].get("init_ms")
            if not isinstance(init_ms, (int, float)) or init_ms < 0:
                failures.append("cold GPU run must record non-negative init_ms")
        if len(warm) != 2 * warm_runs:
            failures.append(f"expected {2 * warm_runs} warm runs, got {len(warm)}")
        for run_index in range(warm_runs):
            pair = [r for r in warm if int(r.get("run", -1)) == run_index]
            backends = sorted(str(r.get("backend")) for r in pair)
            if backends != ["cpu", "wgpu"]:
                failures.append(f"warm run {run_index}: expected one CPU and one GPU run, got {backends}")
                continue
            gpu_run = next(r for r in pair if r["backend"] == "wgpu")
            expected_gpu_order = 0 if run_index % 2 == 0 else 1
            if int(gpu_run.get("order_in_pair", -1)) != expected_gpu_order:
                failures.append(
                    f"warm run {run_index}: GPU order_in_pair {gpu_run.get('order_in_pair')} "
                    f"!= {expected_gpu_order}"
                )
        for index, run in enumerate(runs):
            label = f"run[{index}] {run.get('backend')}/{run.get('phase')}/{run.get('run')}"
            try:
                check_run_accounting(run, expected_path, frames, failures, label)
            except (KeyError, TypeError, ValueError) as error:
                failures.append(f"{label}: malformed run ({error})")

    gates = case.get("gates")
    if isinstance(gates, dict):
        for key in ("coverage_passed", "parity_passed", "strict_gpu_passed", "passed"):
            if gates.get(key) is not True:
                failures.append(f"gate {key} is not true")
        if gates.get("failures") != []:
            failures.append(f"gate failures not empty: {gates.get('failures')!r}")
        parity = gates.get("parity")
        if not isinstance(parity, dict) or parity.get("passed") is not True:
            failures.append("parity gate missing or not passed")
        elif not parity.get("frames"):
            failures.append("parity gate checked no frames")
        else:
            tolerance_mean = float(parity.get("tolerance_mean_abs_diff", -1.0))
            tolerance_outliers = float(parity.get("tolerance_outlier_fraction", -1.0))
            outlier_above = int(parity.get("tolerance_outlier_above", -1))
            if not (0.0 < tolerance_mean <= MAX_PARITY_MEAN):
                failures.append(
                    f"parity tolerance mean {tolerance_mean} outside (0, {MAX_PARITY_MEAN}]"
                )
            if not (0.0 <= tolerance_outliers <= MAX_PARITY_OUTLIER_FRACTION):
                failures.append(
                    f"parity tolerance outlier fraction {tolerance_outliers} outside "
                    f"[0, {MAX_PARITY_OUTLIER_FRACTION}]"
                )
            if not (2 <= outlier_above <= 32):
                failures.append(f"parity tolerance outlier channel {outlier_above} outside [2, 32]")
            worst = max(float(f.get("mean_abs_diff", math.inf)) for f in parity["frames"])
            worst_outliers = max(
                float(f.get("outlier_fraction", math.inf)) for f in parity["frames"]
            )
            if worst > tolerance_mean + 1e-9:
                failures.append(f"parity worst mean abs diff {worst} exceeds {tolerance_mean}")
            if worst_outliers > tolerance_outliers + 1e-9:
                failures.append(
                    f"parity worst outlier fraction {worst_outliers} exceeds {tolerance_outliers}"
                )
            if not close(float(parity.get("worst_mean_abs_diff", -1.0)), worst, 1e-6):
                failures.append("parity worst_mean_abs_diff does not match sampled frames")
            if not close(
                float(parity.get("worst_outlier_fraction", -1.0)), worst_outliers, 1e-6
            ):
                failures.append("parity worst_outlier_fraction does not match sampled frames")
            for frame in parity["frames"]:
                if float(frame.get("mean_abs_diff", math.inf)) > tolerance_mean + 1e-9:
                    failures.append(f"parity frame {frame.get('frame')} mean exceeds tolerance")
                if (
                    float(frame.get("outlier_fraction", math.inf))
                    > tolerance_outliers + 1e-9
                ):
                    failures.append(
                        f"parity frame {frame.get('frame')} outlier fraction exceeds tolerance"
                    )
        strict = gates.get("strict_gpu")
        if not isinstance(strict, dict) or strict.get("passed") is not True:
            failures.append("strict GPU gate missing or not passed")
        elif not strict.get("expected") or not strict.get("observed"):
            failures.append("strict GPU gate missing expected/observed outcome")
    else:
        failures.append("gates missing")

    summary = case.get("summary")
    if isinstance(summary, dict) and runs:
        try:
            expected = recompute_summary(runs, width, height)
            for key in (
                "median_speedup",
                "median_paired_speedup",
                "speedup_geomean",
                "gpu_frame_coverage",
                "cpu_island_pixel_share",
            ):
                if not close(float(summary.get(key, -math.inf)), float(expected[key]), 1e-5):
                    failures.append(
                        f"summary.{key} {summary.get(key)} != recomputed {expected[key]}"
                    )
            for key in ("cpu_warm_fps", "gpu_warm_fps"):
                actual_range = summary.get(key) or {}
                for stat in ("min", "median", "max"):
                    if not close(
                        float(actual_range.get(stat, -math.inf)),
                        float(expected[key][stat]),
                        1e-5,
                    ):
                        failures.append(
                            f"summary.{key}.{stat} {actual_range.get(stat)} != "
                            f"recomputed {expected[key][stat]}"
                        )
            actual_pairs = summary.get("paired_speedups")
            if not isinstance(actual_pairs, list) or len(actual_pairs) != len(expected["paired_speedups"]):
                failures.append("summary.paired_speedups length mismatch")
            else:
                for i, (a, b) in enumerate(zip(actual_pairs, expected["paired_speedups"])):
                    if not close(float(a), float(b), 1e-5):
                        failures.append(f"summary.paired_speedups[{i}] {a} != {b}")
            actual_ci = summary.get("speedup_ci95")
            expected_ci = expected["speedup_ci95"]
            if expected_ci is None:
                if actual_ci is not None:
                    failures.append("summary.speedup_ci95 should be null with fewer than two pairs")
            elif not isinstance(actual_ci, list) or len(actual_ci) != 2:
                failures.append("summary.speedup_ci95 missing or malformed")
            else:
                for i in range(2):
                    if not close(float(actual_ci[i]), float(expected_ci[i]), 1e-4):
                        failures.append(
                            f"summary.speedup_ci95[{i}] {actual_ci[i]} != {expected_ci[i]}"
                        )
            if summary.get("verdict") != expected["verdict"]:
                failures.append(
                    f"summary.verdict {summary.get('verdict')!r} != recomputed {expected['verdict']!r}"
                )
        except (KeyError, TypeError, ValueError, ZeroDivisionError) as error:
            failures.append(f"could not recompute summary ({error})")
    else:
        failures.append("summary missing or malformed")

    errors.extend(f"{prefix}: {failure}" for failure in failures)
    summary = summary if isinstance(summary, dict) else {}
    return {
        "scene": scene,
        "resolution": resolution,
        "cpu_fps": (summary.get("cpu_warm_fps") or {}).get("median", 0.0),
        "gpu_fps": (summary.get("gpu_warm_fps") or {}).get("median", 0.0),
        "speedup": summary.get("median_speedup", 0.0),
        "coverage": summary.get("gpu_frame_coverage", 0.0),
        "verdict": summary.get("verdict", "?"),
        "failed": bool(failures),
    }


def validate(artifact: dict, require_hardware: bool) -> tuple[list[str], list[str], list[dict]]:
    errors: list[str] = []
    warnings: list[str] = []
    if not isinstance(artifact, dict):
        return ["artifact root must be a JSON object"], warnings, []
    metadata = artifact.get("metadata")
    if not isinstance(metadata, dict):
        return ["missing metadata object"], warnings, []
    if metadata.get("schema") != SCHEMA:
        errors.append(f"schema {metadata.get('schema')!r} != {SCHEMA!r}")
    required_metadata = [
        "commit", "crate_version", "build_profile", "features", "os", "arch",
        "cpu_threads", "adapter", "frames_per_run", "warm_runs", "fps",
        "frame_times_scope", "gpu_path", "cpu_reference", "encode",
        "hardware_utilization", "hardware_utilization_note",
    ]
    for key in required_metadata:
        if key not in metadata:
            errors.append(f"metadata missing {key!r}")
    adapter = metadata.get("adapter") if isinstance(metadata.get("adapter"), dict) else {}
    if not adapter.get("name"):
        errors.append("metadata.adapter.name is missing")
    is_software = adapter.get("is_software")
    if is_software is True:
        warnings.append("software adapter: performance numbers are not hardware claims")
    if metadata.get("build_profile") != "release":
        warnings.append(
            f"build_profile is {metadata.get('build_profile')!r}; use --release for representative numbers"
        )
    warm_runs = metadata.get("warm_runs", 0)
    if isinstance(warm_runs, int) and warm_runs < MIN_PAIRS_FOR_VERDICT:
        warnings.append(
            f"only {warm_runs} warm pair(s); verdicts stay inconclusive below {MIN_PAIRS_FOR_VERDICT}"
        )
    if require_hardware:
        if is_software is not False:
            errors.append("--require-hardware: adapter is missing or software")
        if metadata.get("build_profile") != "release":
            errors.append("--require-hardware: build_profile must be 'release'")
        if not isinstance(warm_runs, int) or warm_runs < MIN_PAIRS_FOR_VERDICT:
            errors.append(
                f"--require-hardware: need at least {MIN_PAIRS_FOR_VERDICT} warm pairs, got {warm_runs}"
            )

    if artifact.get("all_gates_passed") is not True:
        errors.append("all_gates_passed is not true")
    cases = artifact.get("cases")
    if not isinstance(cases, list) or not cases:
        errors.append("cases must be a non-empty list")
        return errors, warnings, []
    seen = set()
    rows = []
    for case in cases:
        if not isinstance(case, dict):
            errors.append("case entry is not an object")
            continue
        key = (case.get("scene"), case.get("resolution"))
        if key in seen:
            errors.append(f"duplicate case {key}")
        seen.add(key)
        rows.append(validate_case(case, metadata, errors))
    return errors, warnings, rows


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("artifact", type=Path)
    parser.add_argument(
        "--require-hardware",
        action="store_true",
        help="require a hardware adapter, release build and at least five warm pairs",
    )
    parser.add_argument("--quiet", action="store_true", help="only print errors and warnings")
    args = parser.parse_args()
    try:
        artifact = json.loads(args.artifact.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        print(f"error: cannot read {args.artifact}: {error}", file=sys.stderr)
        return 1
    errors, warnings, rows = validate(artifact, args.require_hardware)
    for warning in warnings:
        print(f"warning: {warning}", file=sys.stderr)
    if not args.quiet and rows:
        print(f"{'scene':<27} {'res':>6} {'cpu fps':>9} {'gpu fps':>9} {'x':>6} {'coverage':>8}  verdict")
        for row in rows:
            print(
                f"{str(row['scene']):<27} {str(row['resolution']):>6} "
                f"{float(row['cpu_fps']):>9.1f} {float(row['gpu_fps']):>9.1f} "
                f"{float(row['speedup']):>6.2f} {float(row['coverage']) * 100:>7.1f}%  "
                f"{row['verdict']}"
            )
    if errors:
        for error in errors:
            print(f"error: {error}", file=sys.stderr)
        return 1
    print(f"OK: {len(rows)} case(s) passed gates and summary recomputation")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
