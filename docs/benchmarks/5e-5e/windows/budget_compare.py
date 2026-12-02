#!/usr/bin/env python3
"""Per-cycle record of the processing-budget scenarios, with and without budget.

    python budget_compare.py [--completed 100[,1000]] OUTPUT_DIR FAULTS.jsonl [FAULTS.jsonl ...]

`--completed LIST` names the completed counts the run must hold (default
`100,1000`, the Windows run; a platform run of 100 only passes `--completed
100`). Every expected scenario must be present at every named count, and a
`budget-*`/`nobudget-*` summary at any other count is an error (nothing is
dropped silently).

Inputs are written by the `bench_faults` test (several files are merged, and a
scenario measured twice is an error). Writes two CSV files to OUTPUT_DIR, which
must not exist yet:

- `budget-cycles.csv`: one row per cycle of each `budget-*` and `nobudget-*`
  scenario: candidates, selected, deferred, applied, requests, time.
- `budget-totals.csv`: one row per scenario and completed count: cycles to
  settle, total and largest-apply requests, largest step time, applied writes.

The script fails (exit status 1) when a cycle selects more of a kind than its
budget allows, applies more than it selected, applies a command twice outside a
recovery, leaves an unresolved intent, or when an expected scenario is missing
at 100 or 1,000 completed bindings (`EXPECTED`).

What this proves, and what it does not. It checks **counts**: per kind
(create, update, Todoist completion, Notion completion) the number selected in
each dry-run against the budget, and the total number applied against the total
selected. An apply's result counts statuses, not kinds, so a per-kind count of
what was applied is not available here. It cannot tell **which** candidates
were selected, deferred or applied (page-ID order, the fixed selection, no
refill): `bench/budget_tests.rs` checks that in the regular regression. A
budget is a limit on the work of one apply, not a reduction of the total number
of requests; the totals show both.
"""

import csv
import json
import pathlib
import sys

# The budget of each scenario by kind of candidate in the dry-run's counts.
BUDGETS = {
    "budget-semester-start": {"create": 20},
    "budget-update-8": {"update": 3},
    "budget-complete-6": {"complete_todoist": 2},
    "budget-mix": {"create": 1, "update": 1, "complete_todoist": 1, "complete_notion": 1},
    "budget-revocation-and-update": {"update": 2},
}
# Scenarios that must be present, each at both completed counts.
EXPECTED = {
    "budget-semester-start", "budget-update-8", "budget-complete-6", "budget-mix",
    "budget-revocation-and-update", "budget-over-limit", "budget-external-change",
    "budget-429-mid-apply", "budget-write-lost",
}
COMPLETED = (100, 1000)
KINDS = ["create", "update", "complete_todoist", "complete_notion"]


def read(paths):
    steps, summaries = {}, {}
    for path in paths:
        for line in pathlib.Path(path).read_text(encoding="utf-8").splitlines():
            record = json.loads(line)
            key = (record.get("scenario"), record.get("completed"))
            if record["record"] == "step":
                steps.setdefault(key, []).append(record)
            elif record["record"] == "summary":
                if key in summaries:
                    sys.exit(f"measured twice: {key}")
                summaries[key] = record
    return steps, summaries


def main(output, inputs, completed_counts=COMPLETED):
    out = pathlib.Path(output)
    out.mkdir(parents=True)
    steps, summaries = read(inputs)
    problems, cycle_rows, total_rows = [], [], []
    for scenario in sorted(EXPECTED):
        for completed in completed_counts:
            if (scenario, completed) not in summaries:
                problems.append(f"{(scenario, completed)}: expected but missing")
    for key in sorted(summaries, key=lambda k: (int(k[1]), k[0])):
        scenario, completed = key
        if not scenario.startswith(("budget-", "nobudget-")):
            continue
        if completed not in completed_counts:
            problems.append(f"{key}: measured at a completed count that was not asked for")
            continue
        records = steps[key]
        budget = BUDGETS.get(scenario, {})
        selected_by_cycle = {}
        for record in records:
            cycle, counts = record["cycle"], record["counts"]
            if record["step"] == "dry-run":
                selected = {k: counts.get(k, 0) for k in KINDS}
                deferred = counts.get("deferred", 0)
                selected_by_cycle[cycle] = sum(selected.values())
                # A `local_state` cycle only lists the candidates; nothing is
                # selected or written in it.
                for kind, limit in budget.items():
                    if record["phase"] == "new_writes" and selected[kind] > limit:
                        problems.append(f"{key} cycle {cycle}: {kind} {selected[kind]} > {limit}")
                cycle_rows.append(
                    {
                        "scenario": scenario,
                        "completed": completed,
                        "cycle": cycle,
                        "phase": record["phase"],
                        "selected_create": selected["create"],
                        "selected_update": selected["update"],
                        "selected_complete_todoist": selected["complete_todoist"],
                        "selected_complete_notion": selected["complete_notion"],
                        "deferred": deferred,
                        "dormant_capture": record["dormancy"],
                        "dry_run_todoist_requests": record["todoist_requests"],
                        "apply_writes_applied": "",
                        "apply_todoist_requests": "",
                        "apply_ms": "",
                        "block": "",
                    }
                )
            else:
                row = cycle_rows[-1]
                if row["cycle"] != cycle or row["scenario"] != scenario:
                    problems.append(f"{key}: apply without its dry-run at cycle {cycle}")
                    continue
                row["apply_writes_applied"] = record["writes_applied"]
                row["apply_todoist_requests"] = record["todoist_requests"]
                row["apply_ms"] = round(record["elapsed_ms"], 1)
                row["block"] = record["block"] or ""
                if record["writes_applied"] > selected_by_cycle.get(cycle, 0):
                    problems.append(f"{key} cycle {cycle}: applied more than selected")
            if record["writes_duplicate"] and record["phase"] != "recovery":
                problems.append(f"{key} cycle {cycle}: a command was sent twice")
        applies = [r for r in records if r["step"] == "apply"]
        summary = summaries[key]
        if summary["final_unresolved"]:
            problems.append(f"{key}: unresolved intents remain")
        total_rows.append(
            {
                "scenario": scenario,
                "completed": completed,
                "cycles": summary["cycles"],
                "settled_at": summary["settled_at"],
                "applies": len(applies),
                "writes_applied": summary["writes_applied"],
                "notion_requests": summary["notion_requests"],
                "todoist_requests": summary["todoist_requests"],
                "max_apply_requests": max(
                    (r["notion_requests"] + r["todoist_requests"] for r in applies), default=""
                ),
                "max_apply_writes": max((r["writes_applied"] for r in applies), default=""),
                "max_step_ms": round(max(r["elapsed_ms"] for r in records), 1),
                "sum_step_ms": round(sum(r["elapsed_ms"] for r in records), 1),
                "final_unresolved": summary["final_unresolved"],
            }
        )
    for name, rows in (("budget-cycles.csv", cycle_rows), ("budget-totals.csv", total_rows)):
        with open(out / name, "w", encoding="utf-8", newline="\n") as target:
            writer = csv.DictWriter(target, fieldnames=list(rows[0]), lineterminator="\n")
            writer.writeheader()
            writer.writerows(rows)
    print(f"{len(cycle_rows)} cycles, {len(total_rows)} scenarios, {len(problems)} problems")
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    args, counts = sys.argv[1:], COMPLETED
    if args[:1] == ["--completed"]:
        if len(args) < 2:
            sys.exit(__doc__)
        try:
            counts = tuple(int(n) for n in args[1].split(","))
        except ValueError:
            sys.exit(f"--completed: not a list of integers: {args[1]}")
        if not counts or not set(counts) <= {100, 1000, 5000}:
            sys.exit(f"--completed: unsupported {args[1]}")
        args = args[2:]
    if len(args) < 2:
        sys.exit(__doc__)
    sys.exit(main(args[0], args[1:], counts))
