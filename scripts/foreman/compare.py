#!/usr/bin/env python3
"""Compare runs with and without the `symbol` tool, staged by stage-compare.sh.

    python3 -I scripts/foreman/compare.py NAME [--status FILE] [--runs DIR]

Reads the queue's status.json and each run's exported report and log, and
changes nothing. The rules that turn the numbers into a result were set before
any comparison ran; docs/implementation/build-plan/stage-5-libreoffice.md
explains them. Standard library only.

A run's text comes from the model, so only numbers and fixed words are printed.
"""

import argparse
import json
import math
import random
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

NAME = re.compile(r"-r(\d\d)-t(\d)-([12])-(with|without)$")
# A cost this much lower or higher, at most, doesn't matter.
SAME = (0.8, 1.25)
LEVEL = 0.95
RESAMPLES = 10_000
# Ends that say nothing about Qwen: the run has to be repeated.
BROKEN = {"harness_error", "not_verified"}


class Run:
    """What one run shows about the tool."""

    def __init__(self, task, side, report, events):
        self.task = task
        self.side = side
        self.passed = report["verdict"] == "verified_success" and not report["gaming_flags"]
        self.verdict = report["verdict"]
        self.stop = report["stop"]["stop_reason"]
        self.tokens = report["tokens"]["prompt"] + report["tokens"]["completion"]
        self.minutes = report["agent_seconds"] / 60
        self.requests = report["steps"]
        self.diff_lines = report["diff_lines"] or 0
        calls = [e for e in events if e["event"] == "tool_call"]
        self.calls = Counter(e["name"] for e in calls)
        # The work of finding the place to change.
        edits = [e for e in events if e["event"] == "edit_applied"]
        self.calls_before_edit = None
        self.tokens_before_edit = None
        if edits:
            before = events[: events.index(edits[0])]
            self.calls_before_edit = sum(e["event"] == "tool_call" for e in before) - 1
            spent = edits[0]["tokens"]
            self.tokens_before_edit = spent["prompt"] + spent["completion"]
        lookups = [e for e in events if e["event"] == "symbol_lookup"]
        self.lookups = len(lookups)
        self.lookup_errors = sum("error" in e for e in lookups)


def quantile(values, q):
    values = sorted(values)
    place = q * (len(values) - 1)
    low = math.floor(place)
    high = min(low + 1, len(values) - 1)
    return values[low] + (values[high] - values[low]) * (place - low)


def median(values):
    return quantile(values, 0.5) if values else None


def mean(values):
    return sum(values) / len(values)


def cells(runs, value):
    """{task: {side: [value]}}, for the tasks with runs on both sides."""
    found = defaultdict(lambda: {"with": [], "without": []})
    for r in runs:
        v = value(r)
        if v is not None:
            found[r.task][r.side].append(v)
    return {t: s for t, s in sorted(found.items()) if s["with"] and s["without"]}


def ratio(table):
    """The typical cost with the tool, as a share of that without it.

    Tasks differ far more than runs of one task, so the two sides are
    compared within each task, then averaged.
    """
    return math.exp(
        mean(
            [
                mean([math.log(v) for v in s["with"]]) - mean([math.log(v) for v in s["without"]])
                for s in table.values()
            ]
        )
    )


def ratio_interval(table, rng):
    """A bootstrap interval for `ratio`, drawing runs within task and side."""
    drawn = []
    for _ in range(RESAMPLES):
        drawn.append(
            ratio(
                {
                    t: {side: rng.choices(v, k=len(v)) for side, v in s.items()}
                    for t, s in table.items()
                }
            )
        )
    tail = (1 - LEVEL) / 2
    return quantile(drawn, tail), quantile(drawn, 1 - tail)


def wilson(passed, total, z):
    share = passed / total
    middle = (share + z * z / (2 * total)) / (1 + z * z / total)
    half = z * math.sqrt(share * (1 - share) / total + z * z / (4 * total * total))
    half /= 1 + z * z / total
    return share, max(0.0, middle - half), min(1.0, middle + half)


def pass_interval(with_, without):
    """Newcombe's interval for the difference between two pass rates.

    Unlike a bootstrap, it stays honest when every run passed.
    """
    z = 1.959963984540054  # as LEVEL
    a, a_low, a_high = wilson(*with_, z)
    b, b_low, b_high = wilson(*without, z)
    low = (a - b) - math.sqrt((a - a_low) ** 2 + (b_high - b) ** 2)
    high = (a - b) + math.sqrt((a_high - a) ** 2 + (b - b_low) ** 2)
    return a - b, low, high


def judge_passes(low, high):
    if low > 0:
        return "improved"
    if high < 0:
        return "degraded"
    return "no clear difference"


def judge_cost(low, high):
    """What an interval for the cost ratio allows us to say."""
    if SAME[0] <= low and high <= SAME[1]:
        return "no effect"
    if high < 1:
        return "improved"
    if low > 1:
        return "degraded"
    return "can't tell"


def overall(passes, cost):
    """Fixes come first; cost decides only when they don't."""
    if passes != "no clear difference":
        return passes, "pass rate"
    return cost, "tokens"


def load(name, status, runs_dir):
    """The finished runs, and why each other one is left out."""
    runs, left_out = [], []
    jobs = [t for t in json.loads(status.read_text())["tasks"]]
    for job in jobs:
        match = NAME.search(job["name"])
        if not match or job["name"][: match.start()] != name:
            continue
        side = match[4]
        if job["status"] != "done" or not job.get("run") or not job.get("task_id"):
            left_out.append((job["name"], job["status"]))
            continue
        base = runs_dir / job["task_id"] / job["run"] / job["run"]
        report = json.loads(Path(f"{base}.report.json").read_text())
        if (report["symbol_tool"] is True) != (side == "with"):
            sys.exit(f"{job['name']}: the report says symbol_tool is {report['symbol_tool']}")
        ends = {report["verdict"], report["stop"]["stop_reason"]}
        if ends & BROKEN:
            left_out.append((job["name"], "/".join(sorted(ends & BROKEN))))
            continue
        with open(f"{base}.jsonl", encoding="utf-8") as log:
            events = [json.loads(line) for line in log]
        runs.append(Run(job["task_id"], side, report, events))
    return runs, left_out


def show(value):
    if value is None:
        return "-"
    if value >= 10_000:
        return f"{value / 1000:,.0f}k"
    return f"{value:.1f}" if value % 1 else f"{value:.0f}"


def compare(runs, left_out, out=print):
    rng = random.Random(0)  # the same runs always give the same result
    by_side = {s: [r for r in runs if r.side == s] for s in ("with", "without")}
    if not by_side["with"] or not by_side["without"]:
        out("not enough finished runs on both sides")
        return None
    out(f"{'':34}{'with':>10}{'without':>10}")

    def row(label, value):
        out(f"{label:34}" + "".join(f"{show(value(by_side[s])):>10}" for s in by_side))

    row("runs", len)
    row("passed the final check", lambda rs: sum(r.passed for r in rs))
    out("medians:")
    for label, value in [
        ("tokens", lambda r: r.tokens),
        ("minutes", lambda r: r.minutes),
        ("requests", lambda r: r.requests),
        ("tool calls before the first edit", lambda r: r.calls_before_edit),
        ("tokens before the first edit", lambda r: r.tokens_before_edit),
        ("text searches", lambda r: r.calls["search"]),
        ("files viewed", lambda r: r.calls["view_file"]),
        ("shell commands", lambda r: r.calls["shell"]),
        ("lines changed", lambda r: r.diff_lines),
    ]:
        row(f"  {label}", lambda rs, v=value: median([x for r in rs if (x := v(r)) is not None]))
    given = by_side["with"]
    used = [r for r in given if r.lookups]
    out(
        f"symbol: used in {len(used)} of {len(given)} runs that had it, "
        f"{sum(r.lookups for r in given)} lookups, {sum(r.lookup_errors for r in given)} failed"
    )

    out("\nby task:")
    for task in sorted({r.task for r in runs}):
        for side, rs in by_side.items():
            mine = [r for r in rs if r.task == task]
            if mine:
                out(
                    f"  {task:20} {side:8} {sum(r.passed for r in mine)}/{len(mine)} passed, "
                    f"median {show(median([r.tokens for r in mine]))} tokens"
                )
    ends = Counter((r.side, r.verdict, r.stop) for r in runs if not r.passed)
    for (side, verdict, stop), n in sorted(ends.items()):
        out(f"  not passed, {side}: {n} x {verdict} ({stop})")
    for name, why in left_out:
        out(f"  LEFT OUT {name}: {why}")

    counted = [(sum(r.passed for r in by_side[s]), len(by_side[s])) for s in ("with", "without")]
    diff, low, high = pass_interval(*counted)
    passes = judge_passes(low, high)
    out(f"\npass rate: {diff:+.0%} with symbol (95% interval {low:+.0%} to {high:+.0%}): {passes}")
    results = {}
    for label, value in [("tokens", lambda r: r.tokens), ("time", lambda r: r.minutes)]:
        table = cells(runs, value)
        if not table:
            out(f"{label}: no task has runs on both sides")
            results[label] = "can't tell"
            continue
        low, high = ratio_interval(table, rng)
        results[label] = judge_cost(low, high)
        out(
            f"{label}: {ratio(table):.2f} times as much with symbol "
            f"(95% interval {low:.2f} to {high:.2f}): {results[label]}"
        )
    result, why = overall(passes, results["tokens"])
    out(f"\nRESULT: {result} (decided by {why})")
    if left_out:
        out(f"{len(left_out)} run(s) left out: finish or repeat them before relying on this")
    if len(used) * 2 < len(given):
        out("Qwen used symbol in fewer than half its runs, so this mostly measures offering it")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    parser.add_argument("name")
    parser.add_argument("--status", type=Path, default="/home/quarry-export/queue/status.json")
    parser.add_argument("--runs", type=Path, default="/home/quarry-export/runs")
    args = parser.parse_args()
    runs, left_out = load(args.name, args.status, args.runs)
    if not runs and not left_out:
        sys.exit(f"no runs named {args.name}-r*")
    compare(runs, left_out)


if __name__ == "__main__":
    main()
