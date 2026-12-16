#!/usr/bin/env python3
"""Tests for compare.py, on made-up runs. Run: python3 -I scripts/foreman/compare_test.py"""

import importlib.util
import json
import random
import tempfile
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location("compare", Path(__file__).with_name("compare.py"))
compare = importlib.util.module_from_spec(spec)
spec.loader.exec_module(compare)
compare.RESAMPLES = 1000


def tokens(n):
    return {"prompt": n, "completion": 0}


def report(used=1000, verdict="verified_success", stop="finished", symbol=True):
    return {
        "verdict": verdict,
        "tests": {"a": "passed"},
        "gaming_flags": [],
        "stop": {"stop_reason": stop},
        "tokens": tokens(used),
        "agent_seconds": used / 100,
        "steps": 3,
        "diff_lines": 4,
        "symbol_tool": symbol,
    }


EVENTS = [
    {"event": "tool_call", "name": "symbol", "tokens": tokens(100)},
    {"event": "symbol_lookup", "seconds": 1, "tokens": tokens(0)},
    {"event": "tool_call", "name": "view_file", "tokens": tokens(200)},
    {"event": "tool_call", "name": "edit_file", "tokens": tokens(300)},
    {"event": "edit_applied", "tokens": tokens(300)},
    {"event": "tool_call", "name": "finish", "tokens": tokens(400)},
]


def made_up(rng, n, effect, passing=(1.0, 1.0), spread=0.5):
    """n runs a side of each of three tasks, with a known effect on cost."""
    runs = []
    for task, usual in [("a", 600_000), ("b", 1_500_000), ("c", 3_000_000)]:
        for side, times, rate in [("with", effect, passing[0]), ("without", 1, passing[1])]:
            for _ in range(n):
                used = int(usual * times * rng.lognormvariate(0, spread))
                verdict = "verified_success" if rng.random() < rate else "failed"
                runs.append(compare.Run(task, side, report(used, verdict), EVENTS))
    return runs


def result(runs):
    return compare.compare(runs, [], out=lambda _: None)


class Compare(unittest.TestCase):
    def test_reads_what_a_run_shows(self):
        run = compare.Run("a", "with", report(), EVENTS)
        self.assertEqual((run.calls_before_edit, run.tokens_before_edit), (2, 300))
        self.assertEqual((run.lookups, run.lookup_errors, run.calls["symbol"]), (1, 0, 1))
        self.assertTrue(run.passed)

    def test_finds_a_large_effect_either_way(self):
        rng = random.Random(1)
        self.assertEqual(result(made_up(rng, 10, 0.4)), "improved")
        self.assertEqual(result(made_up(rng, 10, 2.5)), "degraded")

    def test_fixes_matter_more_than_cost(self):
        rng = random.Random(2)
        self.assertEqual(result(made_up(rng, 10, 0.4, passing=(0.3, 1.0))), "degraded")
        self.assertEqual(result(made_up(rng, 10, 2.5, passing=(1.0, 0.3))), "improved")

    def test_tells_no_effect_from_not_knowing(self):
        rng = random.Random(3)
        self.assertEqual(result(made_up(rng, 10, 1, spread=0.05)), "no effect")
        self.assertEqual(result(made_up(rng, 3, 1, spread=0.8)), "can't tell")

    def test_seldom_claims_an_effect_that_is_not_there(self):
        rng = random.Random(4)
        compare.RESAMPLES = 300
        claimed = sum(result(made_up(rng, 10, 1)) in ("improved", "degraded") for _ in range(100))
        compare.RESAMPLES = 1000
        self.assertLessEqual(claimed, 20)

    def test_all_passing_is_not_proof_of_no_difference(self):
        diff, low, high = compare.pass_interval((10, 10), (10, 10))
        self.assertEqual(diff, 0)
        self.assertLess(low, -0.1)
        self.assertGreater(high, 0.1)

    def test_compares_releases_by_passes_then_by_finishing(self):
        def runs(passed, finished, n=30):
            return [
                compare.Run(
                    "a",
                    "without",
                    report(
                        verdict="verified_success" if i < passed else "failed",
                        stop="finished" if i < finished else "budget_exhausted",
                        symbol=False,
                    ),
                    EVENTS,
                )
                for i in range(n)
            ]

        def judge(now, before):
            return compare.compare_releases(runs(*now), runs(*before), [], out=lambda _: None)

        self.assertEqual(judge((29, 5), (19, 9)), "improved")
        self.assertEqual(judge((9, 30), (19, 9)), "degraded")
        self.assertEqual(judge((20, 22), (19, 9)), "improved")
        self.assertEqual(judge((20, 2), (19, 12)), "degraded")
        self.assertEqual(judge((20, 11), (19, 9)), "no clear difference")

    def test_loads_only_this_comparison_and_says_what_it_left_out(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            jobs = []

            def job(name, status="done", **fields):
                run = f"run{len(jobs)}"
                jobs.append({"name": name, "status": status, "run": run, "task_id": "t"})
                folder = tmp / "t" / run
                folder.mkdir(parents=True)
                (folder / f"{run}.report.json").write_text(json.dumps(report(**fields)))
                (folder / f"{run}.jsonl").write_text("".join(json.dumps(e) + "\n" for e in EVENTS))

            job("c1-r01-t1-1-with")
            job("c1-r01-t1-2-without", symbol=False)
            job("c1-r02-t1-1-without", symbol=False, verdict="not_verified", stop="harness_error")
            job("c1-r02-t1-2-with", status="pending")
            job("c11-r01-t1-1-with")
            job("other")
            status = tmp / "status.json"
            status.write_text(json.dumps({"tasks": jobs}))
            runs, left_out = compare.load("c1", status, tmp)
            self.assertEqual([r.side for r in runs], ["with", "without"])
            self.assertEqual(
                left_out,
                [
                    ("c1-r02-t1-1-without", "harness_error/not_verified"),
                    ("c1-r02-t1-2-with", "pending"),
                ],
            )
            with self.assertRaises(SystemExit):
                compare.load("c1", status, tmp, ["c1-r01-t1-1-with"])
            job("c1-r03-t1-1-with", symbol=False)
            status.write_text(json.dumps({"tasks": jobs}))
            with self.assertRaises(SystemExit):
                compare.load("c1", status, tmp)


if __name__ == "__main__":
    unittest.main()
