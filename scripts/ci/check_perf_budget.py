#!/usr/bin/env python3
"""Verify deterministic performance and memory budgets against benchmark artifacts.

Avoids wall-clock flakiness by checking deterministic counters (retired CPU instructions,
page reclaims, peak memory footprint, upload bytes, GPU coverage, CPU fallbacks, CPU
islands) and optional hardware timestamp / per-stage frame-budget limits.

Supported inputs:
  - `gpu_profile` JSON artifacts (`schema: "rust-motion.gpu-bench/1"`)
  - CLI `RUST_MOTION_JSON=1` output (optionally paired with `/usr/bin/time -l` stderr via
    `--time-log`)

Example:
    python3 scripts/ci/check_perf_budget.py --budget budget.json --gpu-profile bench.json
    python3 scripts/ci/check_perf_budget.py --budget budget.json --cli-log render.log --time-log render.log
"""

from __future__ import annotations

import argparse
import json
import re
from pathlib import Path
from typing import Any


def parse_time_log(text: str) -> dict[str, int]:
    """Extract deterministic resource counters from macOS `/usr/bin/time -l` output."""
    patterns = {
        "instructions_retired": r"(\d+)\s+instructions retired",
        "cycles_elapsed": r"(\d+)\s+cycles elapsed",
        "page_reclaims": r"(\d+)\s+page reclaims",
        "max_rss_bytes": r"(\d+)\s+maximum resident set size",
        "peak_memory_bytes": r"(\d+)\s+peak memory footprint",
    }
    out: dict[str, int] = {}
    for key, pattern in patterns.items():
        match = re.search(pattern, text)
        if match:
            out[key] = int(match.group(1))
    return out


def extract_cli_json(text: str) -> dict[str, Any]:
    """Return the final top-level JSON object containing `"ok": true` from a CLI log."""
    for line in reversed(text.splitlines()):
        stripped = line.strip()
        if not (stripped.startswith("{") and stripped.endswith("}")):
            continue
        try:
            obj = json.loads(stripped)
        except json.JSONDecodeError:
            continue
        if isinstance(obj, dict) and obj.get("ok") is True and "frames" in obj:
            return obj
    raise SystemExit("CLI log does not contain a successful RUST_MOTION_JSON=1 result line")


def _check_max(
    failures: list[str],
    rows: list[tuple[str, str, str, str]],
    label: str,
    actual: float,
    limit: float,
    unit: str = "",
) -> None:
    passed = actual <= limit
    status = "PASS" if passed else "FAIL"
    suffix = f" {unit}" if unit else ""
    rows.append((label, f"{actual:.2f}{suffix}", f"<= {limit:.2f}{suffix}", status))
    if not passed:
        failures.append(f"{label}: {actual:.2f}{suffix} exceeds budget {limit:.2f}{suffix}")


def _check_min(
    failures: list[str],
    rows: list[tuple[str, str, str, str]],
    label: str,
    actual: float,
    limit: float,
    unit: str = "",
) -> None:
    passed = actual >= limit
    status = "PASS" if passed else "FAIL"
    suffix = f" {unit}" if unit else ""
    rows.append((label, f"{actual:.4f}{suffix}", f">= {limit:.4f}{suffix}", status))
    if not passed:
        failures.append(f"{label}: {actual:.4f}{suffix} below budget {limit:.4f}{suffix}")


def check_gpu_profile(
    artifact: dict[str, Any],
    budget: dict[str, Any],
) -> tuple[list[tuple[str, str, str, str]], list[str]]:
    if artifact.get("metadata", {}).get("schema") != "rust-motion.gpu-bench/1":
        raise SystemExit("not a gpu_profile artifact (expected schema rust-motion.gpu-bench/1)")

    rows: list[tuple[str, str, str, str]] = []
    failures: list[str] = []
    defaults = budget.get("defaults", {})
    per_scene = budget.get("scenes", {})

    for case in artifact.get("cases", []):
        scene = case["scene"]
        resolution = case["resolution"]
        key = f"{scene}@{resolution}"
        rule = {**defaults, **per_scene.get(scene, {}), **per_scene.get(key, {})}
        if not rule:
            continue

        cold_gpu = [r for r in case.get("runs", []) if r.get("phase") == "cold" and r.get("backend") == "wgpu"]
        warm_gpu = [r for r in case.get("runs", []) if r.get("phase") == "warm" and r.get("backend") == "wgpu"]
        if cold_gpu:
            g = cold_gpu[0].get("gpu") or {}
            if "max_cold_upload_bytes" in rule:
                _check_max(
                    failures,
                    rows,
                    f"{key} cold.upload_bytes",
                    float(g.get("upload_bytes", 0)),
                    float(rule["max_cold_upload_bytes"]),
                    "B",
                )
            if "max_cold_cpu_fallback_frames" in rule:
                _check_max(
                    failures,
                    rows,
                    f"{key} cold.cpu_fallback_frames",
                    float(g.get("cpu_fallback_frames", 0)),
                    float(rule["max_cold_cpu_fallback_frames"]),
                )

        if warm_gpu:
            worst_fallback = max((r.get("gpu") or {}).get("cpu_fallback_frames", 0) for r in warm_gpu)
            worst_islands = max((r.get("gpu") or {}).get("cpu_island_frames", 0) for r in warm_gpu)
            min_cov = min((r.get("gpu") or {}).get("gpu_frame_coverage", 1.0) for r in warm_gpu)
            if "max_cpu_fallback_frames" in rule:
                _check_max(
                    failures,
                    rows,
                    f"{key} warm.cpu_fallback_frames",
                    float(worst_fallback),
                    float(rule["max_cpu_fallback_frames"]),
                )
            if "max_cpu_island_frames" in rule:
                _check_max(
                    failures,
                    rows,
                    f"{key} warm.cpu_island_frames",
                    float(worst_islands),
                    float(rule["max_cpu_island_frames"]),
                )
            if "min_gpu_frame_coverage" in rule:
                _check_min(
                    failures,
                    rows,
                    f"{key} warm.gpu_frame_coverage",
                    float(min_cov),
                    float(rule["min_gpu_frame_coverage"]),
                )
            gpu_execs = [
                r["gpu"]["gpu_exec_p50_ms"]
                for r in warm_gpu
                if (r.get("gpu") or {}).get("gpu_exec_p50_ms") is not None
            ]
            if gpu_execs and "max_gpu_exec_p50_ms" in rule:
                _check_max(
                    failures,
                    rows,
                    f"{key} warm.gpu_exec_p50_ms",
                    float(max(gpu_execs)),
                    float(rule["max_gpu_exec_p50_ms"]),
                    "ms",
                )
    return rows, failures


def check_cli_run(
    cli_json: dict[str, Any],
    time_counters: dict[str, int],
    budget: dict[str, Any],
) -> tuple[list[tuple[str, str, str, str]], list[str]]:
    rows: list[tuple[str, str, str, str]] = []
    failures: list[str] = []
    frames = max(int(cli_json.get("frames", 0)), 1)
    gpu = cli_json.get("gpu") or {}
    profile = cli_json.get("profile") or {}

    if "max_cpu_fallback_frames" in budget:
        _check_max(
            failures,
            rows,
            "cli.cpu_fallback_frames",
            float(gpu.get("cpu_fallback_frames", 0)),
            float(budget["max_cpu_fallback_frames"]),
        )
    if "min_gpu_frame_coverage" in budget and gpu:
        gpu_frames = int(gpu.get("gpu_frames", 0))
        fb_frames = int(gpu.get("cpu_fallback_frames", 0))
        cov = gpu_frames / max(gpu_frames + fb_frames, 1)
        _check_min(failures, rows, "cli.gpu_frame_coverage", cov, float(budget["min_gpu_frame_coverage"]))

    if "instructions_retired" in time_counters and "max_instructions_per_frame" in budget:
        _check_max(
            failures,
            rows,
            "cli.instructions_per_frame",
            time_counters["instructions_retired"] / frames,
            float(budget["max_instructions_per_frame"]),
            "inst",
        )
    if "cycles_elapsed" in time_counters and "max_cycles_per_frame" in budget:
        _check_max(
            failures,
            rows,
            "cli.cycles_per_frame",
            time_counters["cycles_elapsed"] / frames,
            float(budget["max_cycles_per_frame"]),
            "cyc",
        )
    if "page_reclaims" in time_counters and "max_page_reclaims_per_frame" in budget:
        _check_max(
            failures,
            rows,
            "cli.page_reclaims_per_frame",
            time_counters["page_reclaims"] / frames,
            float(budget["max_page_reclaims_per_frame"]),
        )
    if "peak_memory_bytes" in time_counters and "max_peak_memory_bytes" in budget:
        _check_max(
            failures,
            rows,
            "cli.peak_memory_bytes",
            float(time_counters["peak_memory_bytes"]),
            float(budget["max_peak_memory_bytes"]),
            "B",
        )

    stage_limits = budget.get("max_stage_p99_ms", {})
    for stage, limit in stage_limits.items():
        if stage in profile and isinstance(profile[stage], dict) and "p99_ms" in profile[stage]:
            _check_max(
                failures,
                rows,
                f"cli.stage.{stage}.p99_ms",
                float(profile[stage]["p99_ms"]),
                float(limit),
                "ms",
            )
    if "frame_budget_ms" in budget and isinstance(profile.get("total_frame"), dict):
        _check_max(
            failures,
            rows,
            "cli.total_frame.p99_ms",
            float(profile["total_frame"]["p99_ms"]),
            float(budget["frame_budget_ms"]),
            "ms",
        )
    return rows, failures


def print_table(rows: list[tuple[str, str, str, str]]) -> None:
    if not rows:
        print("No matching budget rules evaluated.")
        return
    print("| metric | actual | budget | status |")
    print("|---|---:|---:|---|")
    for metric, actual, limit, status in rows:
        print(f"| {metric} | {actual} | {limit} | {status} |")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--budget", required=True, help="JSON file describing performance/memory budgets")
    parser.add_argument("--gpu-profile", help="gpu_profile JSON artifact path")
    parser.add_argument("--cli-log", help="log file containing a RUST_MOTION_JSON=1 result line")
    parser.add_argument("--time-log", help="log file containing `/usr/bin/time -l` stderr counters")
    args = parser.parse_args()

    if not args.gpu_profile and not args.cli_log:
        raise SystemExit("provide at least one of --gpu-profile or --cli-log")

    budget = json.loads(Path(args.budget).read_text(encoding="utf-8"))
    all_rows: list[tuple[str, str, str, str]] = []
    all_failures: list[str] = []

    if args.gpu_profile:
        artifact = json.loads(Path(args.gpu_profile).read_text(encoding="utf-8"))
        rows, failures = check_gpu_profile(artifact, budget.get("gpu_profile", {}))
        all_rows.extend(rows)
        all_failures.extend(failures)

    if args.cli_log:
        cli_text = Path(args.cli_log).read_text(encoding="utf-8")
        cli_json = extract_cli_json(cli_text)
        time_text = Path(args.time_log).read_text(encoding="utf-8") if args.time_log else cli_text
        counters = parse_time_log(time_text)
        rows, failures = check_cli_run(cli_json, counters, budget.get("cli", {}))
        all_rows.extend(rows)
        all_failures.extend(failures)

    print_table(all_rows)
    if all_failures:
        print()
        for failure in all_failures:
            print(f"BUDGET VIOLATION: {failure}")
        raise SystemExit(1)


if __name__ == "__main__":
    main()
