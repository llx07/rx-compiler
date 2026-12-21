#!/usr/bin/env python3
"""Run optimization tests with the project's Make configuration and score them."""

import argparse
from datetime import datetime, timezone
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from test import TestError, discover, select

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_BASELINE = Path(__file__).with_name("optimization-baseline.json").resolve()


def read_baseline(path):
    data = json.loads(path.read_text())
    if isinstance(data, dict) and "baseline" in data:
        if data.get("status") != "ready":
            raise ValueError("the OJ leaderboard has no active baseline")
        data = data["baseline"]
    if not isinstance(data, dict) or not isinstance(data.get("cases"), list) or not data["cases"]:
        raise ValueError("expected an OJ leaderboard response, submission row, or baseline export")

    submission_row = "submission_id" in data and "score" in data
    cases = {}
    for row in data["cases"]:
        if not isinstance(row, dict):
            raise ValueError("invalid baseline testcase")
        case_id = row.get("case_id")
        cycles = row.get("baseline_cycles" if submission_row else "cycles")
        if not isinstance(case_id, str) or not case_id.endswith("@optimization"):
            raise ValueError(f"invalid optimization testcase ID: {case_id!r}")
        if case_id in cases or type(cycles) is not int or cycles <= 0:
            raise ValueError(f"duplicate testcase or invalid baseline cycles: {case_id}")
        cases[case_id] = cycles
    source = "OJ leaderboard" if submission_row else data.get("source", "OJ Rust reference")
    return source, cases


def format_scores(cases, baseline, runs):
    totals = {case.label: 0 for case in cases}
    inputs = {case.label: len(case.io) for case in cases}
    for row in runs:
        case_id = row["testcase"]
        if row["cycles"] <= 0:
            raise ValueError(f"nonpositive cycle count for {case_id}")
        totals[case_id] += row["cycles"]
        inputs[case_id] -= 1
    incomplete = [case_id for case_id, remaining in inputs.items() if remaining]
    if incomplete:
        raise ValueError("missing cycle measurements for " + ", ".join(incomplete))

    labels = [case.label for case in cases]
    width = max(len("Testcase"), *(len(label) for label in labels))
    lines = [f"{'Testcase':<{width}}  {'Rust cycles':>14}  {'Your cycles':>14}  {'Ratio':>10}"]
    ratios = []
    for case_id in labels:
        reference, actual = baseline[case_id], totals[case_id]
        ratio = reference / actual
        ratios.append(ratio)
        lines.append(f"{case_id:<{width}}  {reference:>14,}  {actual:>14,}  {ratio:>10.6f}")
    score = math.exp(math.fsum(map(math.log, ratios)) / len(ratios))
    lines.append(f"Final geomean ({len(ratios)}/{len(baseline)} baseline testcases): {score:.6f}")
    return "\n".join(lines)


def open_record(commit, tag):
    directory = ROOT / "target/scores"
    directory.mkdir(parents=True, exist_ok=True)
    tag = "".join(c if c.isalnum() or c in "_-" else "-" for c in tag[:40]) or "score"
    while True:
        now = datetime.now(timezone.utc)
        path = directory / f"{now:%m%d-%H%M%S}-{commit[:4]}-{tag}.txt"
        try:
            return path.open("x", encoding="utf-8")
        except FileExistsError:
            time.sleep(1 - now.microsecond / 1_000_000)


def run_score(args, record):
    source, baseline = read_baseline(args.baseline)
    cases = [case for case in select(discover(ROOT / "tests"), args.filter) if case.optimization]
    if not cases:
        raise ValueError("no optimization testcases match the filter")
    missing = [case.label for case in cases if case.label not in baseline]
    if missing:
        raise ValueError("baseline is missing " + ", ".join(missing))

    output = ROOT / "target/tests"
    output.mkdir(parents=True, exist_ok=True)
    output = Path(tempfile.mkdtemp(prefix="score-", dir=output))
    header = f"Baseline: {source} ({args.baseline})"
    print(header, flush=True)
    print(header, file=record, flush=True)
    result = subprocess.run(
        ["make", "-f", "Makefile", "-f", "-", "score-optimization"],
        input=".PHONY: score-optimization\nscore-optimization:\n"
              '\t@$(PYTHON) scripts/test.py --stage optimization --output-dir "$$RX_SCORE_OUTPUT"\n',
        text=True,
        cwd=ROOT,
        env={**os.environ, "FILTER": args.filter, "RX_SCORE_OUTPUT": str(output)},
    )
    if result.returncode:
        message = f"optimization test command exited with code {result.returncode}"
        print(f"error: {message}", file=record)
        print(f"error: {message}", file=sys.stderr)
        return result.returncode
    reports = list(output.glob("run-*/optimization-cycles.json"))
    if len(reports) != 1:
        raise ValueError("missing cycle report; check the {profile} placeholder in RUN")
    scores = format_scores(cases, baseline, json.loads(reports[0].read_text())["runs"])
    print(scores, file=record, flush=True)
    print(scores)
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, default=DEFAULT_BASELINE)
    parser.add_argument("--filter", default=os.environ.get("FILTER", "official:optimization"))
    parser.add_argument("--tag", help="label for the score record (defaults to the commit message's first line)")
    args = parser.parse_args()
    try:
        commit, _, message = subprocess.check_output(
            ["git", "show", "-s", "--no-show-signature", "--no-notes", "--format=%H%n%B", "HEAD"],
            cwd=ROOT, text=True,
            encoding="utf-8", errors="replace",
        ).partition("\n")
        tag = message.partition("\n")[0] if args.tag is None else args.tag
        with open_record(commit, tag) as record:
            print(f"Score record: {record.name}", flush=True)
            print(f"Commit: {commit}", file=record, flush=True)
            try:
                status = subprocess.check_output(
                    ["git", "status", "--porcelain", "--untracked-files=all"],
                    cwd=ROOT, text=True,
                ).rstrip("\n")
                print(f"Worktree:\n{status or 'clean'}", file=record, flush=True)
                return run_score(args, record)
            except (OSError, subprocess.CalledProcessError, TestError, ValueError, KeyError) as error:
                print(f"error: {error}", file=record)
                raise
            except KeyboardInterrupt:
                print("error: scoring interrupted", file=record)
                parser.exit(130, "error: scoring interrupted\n")
    except (OSError, subprocess.CalledProcessError, TestError, ValueError, KeyError) as error:
        parser.exit(2, f"error: {error}\n")


if __name__ == "__main__":
    raise SystemExit(main())
