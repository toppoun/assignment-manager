#!/usr/bin/env python3
"""Summarize a before/after compare CSV made by compare_perf.py.

    python ba_summary.py [--rows N] COMPARE.csv [COMPARE.csv ...]

Exit status 1 on an empty file, a duplicated (condition, cycle, step) row, or,
with `--rows N`, a file that does not have exactly N rows. A condition or step
that is missing from one side is not visible here: `compare_perf.py` lists it
and exits 1 before this file is made, so pass `--rows` (39 for `control.json`)
to also catch a file that was cut short.

Rows (condition, cycle, step) are split by whether the Todoist request count
changed. `p50_ratio` is after / before on the same machine. Times from
different runs are not mixed: each file is summarized on its own.
"""
import csv
import statistics
import sys


def main(path, expected=None):
    rows = list(csv.DictReader(open(path, encoding="utf-8", newline="")))
    keys = [(r["condition"], r["cycle"], r["step"]) for r in rows]
    if not rows:
        sys.exit(f"{path}: no rows")
    if len(set(keys)) != len(keys):
        sys.exit(f"{path}: duplicate (condition, cycle, step) rows")
    if expected is not None and len(rows) != expected:
        sys.exit(f"{path}: {len(rows)} rows, expected {expected}")
    same, fewer = [], []
    for row in rows:
        if row["step"] == "status" or not row["p50_ratio"]:
            continue
        ratio = float(row["p50_ratio"])
        (same if row["todoist_old"] == row["todoist_new"] else fewer).append(ratio)
    print(path)
    for label, values in (("same-requests", same), ("fewer-todoist-requests", fewer)):
        if values:
            print(f"  {label}: n={len(values)} median={statistics.median(values):.3f} "
                  f"min={min(values):.3f} max={max(values):.3f}")
    todoist = (sum(int(r["todoist_old"]) for r in rows if r["step"] != "status"),
               sum(int(r["todoist_new"]) for r in rows if r["step"] != "status"))
    print(f"  todoist requests (non-status steps) before={todoist[0]} after={todoist[1]}")


args, expected = sys.argv[1:], None
if args[:1] == ["--rows"]:
    expected, args = int(args[1]), args[2:]
if not args:
    sys.exit(__doc__)
for p in args:
    main(p, expected)
