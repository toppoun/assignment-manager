#!/usr/bin/env python3
"""Compare fault scenarios before and after Phase 3E-5E-5C, cycle by cycle.

    python docs/benchmarks/5e-5c/compare_cycles.py OUTPUT_DIR BEFORE.jsonl AFTER.jsonl

Both inputs are written by the `bench_faults` test. Writes two CSV files to
OUTPUT_DIR, which must not exist yet:

- `scenarios.csv`: one row per scenario, before and after. Scenarios that exist
  on one side only (the new budget scenarios) have the other side empty.
- `cycles.csv`: one row per cycle of the scenarios that 5E-5C is about
  (`local_state`, limits, budgets), after the change.

Only counts are compared; times are not recorded. The script also fails when a
scenario other than those expected to change differs in any count, so that an
unexplained change of requests with the budget disabled is not missed.
"""

import csv
import json
import pathlib
import sys

TOTALS = [
    "cycles",
    "settled_at",
    "steps",
    "notion_requests",
    "todoist_requests",
    "individual_gets",
    "writes_arrived",
    "writes_applied",
    "writes_duplicate",
    "final_unresolved",
]

# 5E-5C changes these on purpose: the local stage no longer stops on remote
# excess. Every other 5E-3 scenario must stay identical.
EXPECTED_CHANGES = {"revocation-and-update-limit"}

FOCUS = (
    "revocation",
    "baseline-and-revocation",
    "over-limit",
    "semester-start",
    "budget-",
)


def read(path):
    steps, summaries = {}, {}
    for line in pathlib.Path(path).read_text(encoding="utf-8").splitlines():
        record = json.loads(line)
        if record["record"] == "step":
            steps.setdefault(record["scenario"], []).append(record)
        elif record["record"] == "summary":
            if record["scenario"] in summaries:
                sys.exit(f"measured twice: {record['scenario']}")
            summaries[record["scenario"]] = record
    return steps, summaries


def blocks(summary):
    return ";".join(summary["blocks"])


def stopped_by(steps):
    return ";".join(
        f"{step['cycle']}:{step['step']}:{step['block'].split('(')[0]}"
        for step in steps
        if step["block"]
    )


def cycles(name, steps):
    rows = []
    by_cycle = {}
    for step in steps:
        by_cycle.setdefault(step["cycle"], {})[step["step"]] = step
    for cycle, pair in sorted(by_cycle.items()):
        preview, apply = pair.get("dry-run"), pair.get("apply")
        counts = (preview or {}).get("counts", {})
        candidates = sum(
            counts.get(kind, 0)
            for kind in ("create", "update", "complete_todoist", "complete_notion", "deferred")
        )
        rows.append(
            {
                "scenario": name,
                "cycle": cycle,
                "phase": preview and preview["phase"],
                "within_limits": preview and preview["within_limits"],
                "candidates": candidates,
                "selected": candidates - counts.get("deferred", 0),
                "deferred": counts.get("deferred", 0),
                "label_revocations": counts.get("label_revocation", 0),
                "baselines": counts.get("initialize_baseline", 0) + counts.get("update_baseline", 0),
                "applied": apply["writes_applied"] if apply else 0,
                "labels_revoked": apply["counts"].get("labels_revoked", 0) if apply else 0,
                "baseline_confirmed": apply["counts"].get("baseline_confirmed", 0) if apply else 0,
                "stop": apply and apply["block"] and apply["block"].split("(")[0],
                "notion_requests": sum(s["notion_requests"] for s in pair.values()),
                "todoist_requests": sum(s["todoist_requests"] for s in pair.values()),
                "commits": sum(s["commits"] for s in pair.values()),
                "duplicates": sum(s["writes_duplicate"] for s in pair.values()),
                "unresolved_after": (apply or preview)["unresolved"],
            }
        )
    return rows


def main(output, before_path, after_path):
    output = pathlib.Path(output)
    output.mkdir(parents=True, exist_ok=False)
    before_steps, before = read(before_path)
    after_steps, after = read(after_path)
    unexpected = []
    with open(output / "scenarios.csv", "w", newline="", encoding="utf-8") as file:
        names = sorted(set(before) | set(after))
        fields = ["scenario"] + [f"{side}_{name}" for name in TOTALS + ["stops"] for side in ("before", "after")]
        writer = csv.DictWriter(file, fieldnames=fields, lineterminator="\n")
        writer.writeheader()
        for name in names:
            row = {"scenario": name}
            for side, summaries, steps in (("before", before, before_steps), ("after", after, after_steps)):
                summary = summaries.get(name)
                for total in TOTALS:
                    row[f"{side}_{total}"] = summary and summary[total]
                row[f"{side}_stops"] = summary and stopped_by(steps[name])
            writer.writerow(row)
            if name in before and name in after and name not in EXPECTED_CHANGES:
                differs = [
                    total for total in TOTALS + ["stops"] if row[f"before_{total}"] != row[f"after_{total}"]
                ]
                if differs:
                    unexpected.append((name, differs))
    with open(output / "cycles.csv", "w", newline="", encoding="utf-8") as file:
        writer = None
        for name in sorted(after_steps):
            if not any(part in name for part in FOCUS):
                continue
            for row in cycles(name, after_steps[name]):
                if writer is None:
                    writer = csv.DictWriter(file, fieldnames=list(row), lineterminator="\n")
                    writer.writeheader()
                writer.writerow(row)
    if unexpected:
        sys.exit(f"unexpected differences: {unexpected}")


if __name__ == "__main__":
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    main(*sys.argv[1:])
