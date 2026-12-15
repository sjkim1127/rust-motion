#!/usr/bin/env python3
"""Compare `gpu_profile` benchmark artifacts of a base and a head commit.

Prints a Markdown table of warm median FPS per scene and resolution, for the CPU reference
(`TinySkiaBackend`) and the GPU path, with the change from base to head. Scenes that only one
side has are listed but not compared. Each side may be given several artifacts (repeated rounds);
their medians are averaged.

    python3 scripts/ci/bench_compare.py --base base-*.json --head head-*.json

Throughput on shared CI runners is noisy: read the change of each side next to its run-to-run
spread, and never compare absolute numbers across machines. On a software adapter the GPU numbers
measure the CPU running the GPU path, not a GPU.
"""

from __future__ import annotations

import argparse
import json
import statistics
from pathlib import Path


def load(paths: list[str]) -> tuple[dict, dict[tuple[str, str], dict[str, list[float]]]]:
    """Metadata of the first artifact, and warm median FPS per (scene, resolution) and side."""
    metadata: dict = {}
    cases: dict[tuple[str, str], dict[str, list[float]]] = {}
    for path in paths:
        doc = json.loads(Path(path).read_text())
        if doc.get("metadata", {}).get("schema") != "rust-motion.gpu-bench/1":
            raise SystemExit(f"{path}: not a gpu_profile artifact (schema rust-motion.gpu-bench/1)")
        metadata = metadata or doc["metadata"]
        for case in doc["cases"]:
            summary = case["summary"]
            sides = cases.setdefault((case["scene"], case["resolution"]), {"cpu": [], "gpu": []})
            sides["cpu"].append(summary["cpu_warm_fps"]["median"])
            sides["gpu"].append(summary["gpu_warm_fps"]["median"])
    return metadata, cases


def fmt_change(base: list[float], head: list[float]) -> str:
    if not base or not head:
        return "n/a"
    b, h = statistics.mean(base), statistics.mean(head)
    spread = ""
    if len(base) > 1 and len(head) > 1:
        lo, hi = min(base + head), max(base + head)
        spread = f" (rounds {lo:.1f}–{hi:.1f})"
    return f"{b:.1f} → {h:.1f}, {(h / b - 1) * 100:+.1f}%{spread}"


def describe(metadata: dict) -> str:
    commit = metadata.get("commit", {})
    adapter = metadata.get("adapter") or {}
    software = " (software adapter)" if adapter.get("is_software") else ""
    return (
        f"`{str(commit.get('sha', '?'))[:10]}`{' dirty' if commit.get('dirty') else ''}, "
        f"{adapter.get('name', 'no adapter')}{software}, {metadata.get('cpu_threads', '?')} CPU threads"
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base", nargs="+", required=True, help="artifacts of the base commit")
    parser.add_argument("--head", nargs="+", required=True, help="artifacts of the head commit")
    args = parser.parse_args()

    base_meta, base = load(args.base)
    head_meta, head = load(args.head)

    print("### gpu_profile: base vs head\n")
    print(f"- base: {describe(base_meta)}")
    print(f"- head: {describe(head_meta)}")
    if (head_meta.get("adapter") or {}).get("is_software"):
        print("- The GPU column ran on a software adapter: it measures CPU time, not a GPU.")
    print()
    print("| scene | resolution | CPU reference fps | GPU path fps |")
    print("|---|---|---|---|")
    for key in sorted(base.keys() & head.keys()):
        scene, resolution = key
        cpu = fmt_change(base[key]["cpu"], head[key]["cpu"])
        gpu = fmt_change(base[key]["gpu"], head[key]["gpu"])
        print(f"| {scene} | {resolution} | {cpu} | {gpu} |")
    only_base = sorted({scene for scene, _ in base.keys() - head.keys()})
    only_head = sorted({scene for scene, _ in head.keys() - base.keys()})
    if only_base or only_head:
        print()
        if only_base:
            print(f"Only in base: {', '.join(only_base)}.")
        if only_head:
            print(f"Only in head: {', '.join(only_head)}.")


if __name__ == "__main__":
    main()
