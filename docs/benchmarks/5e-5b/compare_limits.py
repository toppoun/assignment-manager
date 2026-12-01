#!/usr/bin/env python3
"""Compare rate limit scenarios before and after Phase 3E-5E-5B.

    python docs/benchmarks/5e-5b/compare_limits.py OUTPUT.csv BEFORE_DIR AFTER_DIR

BEFORE_DIR holds `5e5b-before-*.jsonl`, AFTER_DIR `5e5b-after-*.jsonl`, both written
by the `bench_faults` test. Only counts are compared; times are not recorded.
An existing output is not overwritten.

`first_*` describes the first step of a scenario that received a failure, which
is where a rate limit is met. Totals cover whole scenarios, whose numbers of
steps differ when a command is now stopped, so they are not savings by
themselves.
"""

import csv
import json
import pathlib
import sys

TOTALS = [
    "steps",
    "notion_requests",
    "todoist_requests",
    "individual_gets",
    "failed_responses",
    "writes_arrived",
    "writes_applied",
    "writes_duplicate",
    "settled_at",
    "final_unresolved",
]


def read(directory, pattern):
    rows = {}
    for path in sorted(pathlib.Path(directory).glob(pattern)):
        first = {}
        for line in path.read_text(encoding="utf-8").splitlines():
            record = json.loads(line)
            if record["record"] == "step":
                key = (record["scenario"], record["completed"])
                if record["failed_responses"] and key not in first:
                    first[key] = record
            elif record["record"] == "summary":
                key = (record["scenario"], record["completed"])
                if key in rows:
                    sys.exit(f"measured twice: {key}")
                row = {name: record[name] for name in TOTALS}
                step = first.get(key)
                row["first_step"] = step and f"{step['cycle']}:{step['step']}"
                for name in ("individual_gets", "todoist_requests", "notion_requests", "failed_responses"):
                    row[f"first_{name}"] = step and step[name]
                rows[key] = row
    return rows


def main(output, before_dir, after_dir):
    before = read(before_dir, "5e5b-before-*.jsonl")
    after = read(after_dir, "5e5b-after-*.jsonl")
    names = [
        "first_step",
        "first_individual_gets",
        "first_todoist_requests",
        "first_notion_requests",
        "first_failed_responses",
        *TOTALS,
    ]
    fields = ["scenario", "completed"]
    for name in names:
        fields += [f"{name}_before", f"{name}_after"]
    with open(output, "x", encoding="utf-8", newline="") as target:
        writer = csv.DictWriter(target, fields, lineterminator="\n")
        writer.writeheader()
        for key in sorted(set(before) | set(after)):
            row = {"scenario": key[0], "completed": key[1]}
            for name in names:
                for side, rows in (("before", before), ("after", after)):
                    # A scenario measured on one side only stays blank there.
                    row[f"{name}_{side}"] = rows.get(key, {}).get(name)
            writer.writerow(row)
    only = sorted(set(before) ^ set(after))
    print(f"rows {len(set(before) | set(after))}, on one side only: {only}")
    both = set(before) & set(after)
    print("applied differs:", sorted(k for k in both if before[k]["writes_applied"] != after[k]["writes_applied"]))
    print("duplicates after:", sum(row["writes_duplicate"] for row in after.values()))
    print("unresolved after:", sorted(k for k, row in after.items() if row["final_unresolved"]))


if __name__ == "__main__":
    main(*sys.argv[1:4])
