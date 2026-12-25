import unittest

import check_perf_budget as cpb


def sample_gpu_profile(cold_upload=0, fallback=0, coverage=1.0, gpu_exec=2.0):
    return {
        "metadata": {"schema": "rust-motion.gpu-bench/1"},
        "cases": [
            {
                "scene": "vector_grid",
                "resolution": "1080p",
                "runs": [
                    {
                        "phase": "cold",
                        "backend": "wgpu",
                        "gpu": {
                            "upload_bytes": cold_upload,
                            "cpu_fallback_frames": 0,
                        },
                    },
                    {
                        "phase": "warm",
                        "backend": "wgpu",
                        "gpu": {
                            "cpu_fallback_frames": fallback,
                            "cpu_island_frames": 0,
                            "gpu_frame_coverage": coverage,
                            "gpu_exec_p50_ms": gpu_exec,
                        },
                    },
                ],
            }
        ],
    }


class BudgetCheckTests(unittest.TestCase):
    def test_gpu_profile_passes_within_budget(self):
        budget = {
            "defaults": {"max_cpu_fallback_frames": 0, "min_gpu_frame_coverage": 1.0},
            "scenes": {"vector_grid": {"max_cold_upload_bytes": 0, "max_gpu_exec_p50_ms": 3.0}},
        }
        rows, failures = cpb.check_gpu_profile(sample_gpu_profile(), budget)
        self.assertEqual(failures, [])
        self.assertTrue(len(rows) >= 4)

    def test_gpu_profile_reports_upload_and_fallback_violations(self):
        budget = {
            "defaults": {"max_cpu_fallback_frames": 0, "min_gpu_frame_coverage": 1.0},
            "scenes": {"vector_grid": {"max_cold_upload_bytes": 0}},
        }
        _, failures = cpb.check_gpu_profile(
            sample_gpu_profile(cold_upload=4 * 1024 * 1024, fallback=2, coverage=0.5),
            budget,
        )
        self.assertEqual(len(failures), 3)

    def test_cli_log_parsing_and_deterministic_budget(self):
        log = """
INFO starting
{"ok":true,"frames":100,"gpu":{"gpu_frames":100,"cpu_fallback_frames":0},"profile":{"total_frame":{"p99_ms":12.5},"scene_eval":{"p99_ms":0.6}}}
       1200000000  instructions retired
        500000000  cycles elapsed
             1300  page reclaims
        250000000  peak memory footprint
"""
        cli_json = cpb.extract_cli_json(log)
        counters = cpb.parse_time_log(log)
        _, failures = cpb.check_cli_run(
            cli_json,
            counters,
            {
                "max_cpu_fallback_frames": 0,
                "min_gpu_frame_coverage": 1.0,
                "max_instructions_per_frame": 15_000_000,
                "max_cycles_per_frame": 6_000_000,
                "max_page_reclaims_per_frame": 15,
                "max_peak_memory_bytes": 300_000_000,
                "frame_budget_ms": 16.67,
                "max_stage_p99_ms": {"scene_eval": 1.0},
            },
        )
        self.assertEqual(failures, [])

        _, bad = cpb.check_cli_run(
            cli_json,
            counters,
            {"max_instructions_per_frame": 10_000_000, "frame_budget_ms": 8.33},
        )
        self.assertEqual(len(bad), 2)


if __name__ == "__main__":
    unittest.main()
