#!/usr/bin/env python3
"""Run optimization tests with the project's Make configuration and score them."""

import argparse
import json
import math
import os
from pathlib import Path
import subprocess
import tempfile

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
        cases[case_id] = {"case_id": case_id, "cycles": cycles} if submission_row else row
    if submission_row:
        data = {"source": "OJ leaderboard", "cases": list(cases.values())}
    return data, cases


def print_scores(cases, baseline, runs):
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
    print(f"{'Testcase':<{width}}  {'Rust cycles':>14}  {'Your cycles':>14}  {'Ratio':>10}")
    ratios = []
    for case_id in labels:
        reference, actual = baseline[case_id]["cycles"], totals[case_id]
        ratio = reference / actual
        ratios.append(ratio)
        print(f"{case_id:<{width}}  {reference:>14,}  {actual:>14,}  {ratio:>10.6f}")
    score = math.exp(math.fsum(map(math.log, ratios)) / len(ratios))
    print(f"Final geomean ({len(ratios)}/{len(baseline)} baseline testcases): {score:.6f}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, default=DEFAULT_BASELINE)
    parser.add_argument("--filter", default=os.environ.get("FILTER", "official:optimization"))
    parser.add_argument("--import-baseline", type=Path, metavar="JSON",
                        help="save an OJ leaderboard response, submission row, or baseline export and exit")
    args = parser.parse_args()
    try:
        if args.import_baseline is not None:
            data, baseline = read_baseline(args.import_baseline)
            data = {key: value for key, value in data.items() if key not in ("builds", "variants")}
            args.baseline.parent.mkdir(parents=True, exist_ok=True)
            args.baseline.write_text(json.dumps(data, indent=2) + "\n")
            print(f"Saved Rust baseline for {len(baseline)} testcases to {args.baseline}")
            return 0

        data, baseline = read_baseline(args.baseline)
        cases = [case for case in select(discover(ROOT / "tests"), args.filter) if case.optimization]
        if not cases:
            raise ValueError("no optimization testcases match the filter")
        missing = [case.label for case in cases if case.label not in baseline]
        if missing:
            raise ValueError("baseline is missing " + ", ".join(missing))

        output = ROOT / "target/tests"
        output.mkdir(parents=True, exist_ok=True)
        output = Path(tempfile.mkdtemp(prefix="score-", dir=output))
        print(f"Baseline: {data.get('source', 'OJ Rust reference')} ({args.baseline})", flush=True)
        result = subprocess.run(
            ["make", "-f", "Makefile", "-f", "-", "score-optimization"],
            input=".PHONY: score-optimization\nscore-optimization:\n"
                  '\t@$(PYTHON) scripts/test.py --stage optimization --output-dir "$$RX_SCORE_OUTPUT"\n',
            text=True,
            cwd=ROOT,
            env={**os.environ, "FILTER": args.filter, "RX_SCORE_OUTPUT": str(output)},
        )
        if result.returncode:
            return result.returncode
        reports = list(output.glob("run-*/optimization-cycles.json"))
        if len(reports) != 1:
            raise ValueError("missing cycle report; check the {profile} placeholder in RUN")
        print_scores(cases, baseline, json.loads(reports[0].read_text())["runs"])
        return 0
    except (OSError, TestError, ValueError) as error:
        parser.exit(2, f"error: {error}\n")


if __name__ == "__main__":
    raise SystemExit(main())
