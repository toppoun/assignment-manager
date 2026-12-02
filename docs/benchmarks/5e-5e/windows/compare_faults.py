#!/usr/bin/env python3
"""Compare the fault scenarios of Phase 3E-5E-3 with a new run, side by side.

    python compare_faults.py OUTPUT.csv BASE_5E3.csv NEW_BASE.csv [NEW_OBSERVED.csv]

All inputs are made by docs/benchmarks/5e-3/summarize_faults.py. BASE_5E3 is the
5E-3 record (`fault-results.csv`), NEW_BASE the same condition run on the
current product (`AM_BENCH_VARIANT=base`), NEW_OBSERVED the run with a
permanently held completion candidate (`AM_BENCH_VARIANT=observed`), in which
completed bindings are observed in every cycle, so a fault is met in every
cycle instead of being skipped by dormancy.

The output has one row per scenario and completed count with the values of
every run, a `class` and a `count_check` column:

- `count_check` is `ok` when the totals satisfy `writes_applied <=
  writes_arrived` and no unresolved intent remains at the end. **That is all it
  says.** It is not a proof of the safety conditions: dry-run writes, writes
  beyond the reviewed plan, double application, budgets and limits are checked
  by the harness while it runs (`Session::step`) and by the regression tests,
  and a CSV cannot show them. A line that fails is listed on stderr.
- `class`: `same` (all counts of the 5E-3 record are unchanged), `changed`, or
  `new` (the scenario did not exist in 5E-3).

The script fails (exit status 1) when:

- a row key (scenario, completed) appears twice in any input;
- BASE and OBSERVED do not hold exactly the same keys;
- a scenario of the 5E-3 record is missing from BASE, or a scenario is not
  measured at both 100 and 1,000 completed bindings;
- a scenario that is not in the 5E-3 record is not declared in `NEW_SINCE_5E3`
  below (a scenario that is new on purpose is named there, so a typo or a
  lost row cannot pass as "new"), or a declared one is missing.

Times in the 5E-3 record come from the same machine but another day; they are
shown for reference only.
"""

import csv
import sys

COUNTS = [
    "cycles",
    "settled_at",
    "notion_requests",
    "todoist_requests",
    "individual_gets",
    "retries",
    "failed_responses",
    "writes_arrived",
    "writes_applied",
]
# Scenarios in which an unresolved intent may remain after the last cycle.
MAY_KEEP_INTENT = {"write-lost-before-apply", "write-lost-after-apply"}
# Scenarios that the 5E-3 record does not have, on purpose: the processing
# budgets of 5E-5C and the write-path, ancestor and section faults of 5E-5E.
NEW_SINCE_5E3 = {
    "budget-429-mid-apply",
    "budget-complete-6",
    "budget-external-change",
    "budget-mix",
    "budget-over-limit",
    "budget-revocation-and-update",
    "budget-semester-start",
    "budget-update-8",
    "budget-write-lost",
    "ancestor-429",
    "ancestor-503",
    "section-429",
    "section-503",
    "write-429-first",
    "write-429-mid",
    "write-precheck-429",
    "write-readback-503",
}
COMPLETED = {"100", "1000"}


def load(path):
    if not path:
        return {}
    rows = {}
    with open(path, encoding="utf-8", newline="") as source:
        for row in csv.DictReader(source):
            key = (row["scenario"], row["completed"])
            if key in rows:
                sys.exit(f"{path}: duplicate row {key}")
            rows[key] = row
    return rows


def main(output, old_path, new_path, observed_path=None):
    old, new, observed = load(old_path), load(new_path), load(observed_path)
    rows, problems = [], []
    if observed_path and set(new) != set(observed):
        for key in sorted(set(new) ^ set(observed)):
            problems.append(f"{key}: only in {'base' if key in new else 'observed'}")
    for key in sorted(set(old) - set(new)):
        problems.append(f"{key}: in the 5E-3 record but missing from base")
    old_names = {k[0] for k in old}
    for scenario in sorted({k[0] for k in new}):
        for completed in sorted(COMPLETED):
            if (scenario, completed) not in new:
                problems.append(f"{(scenario, completed)}: not measured")
        if scenario not in old_names and scenario not in NEW_SINCE_5E3:
            problems.append(f"{scenario}: not in the 5E-3 record and not declared new")
    for scenario in sorted(NEW_SINCE_5E3 - {k[0] for k in new}):
        problems.append(f"{scenario}: declared new but not measured")
    for key in sorted(set(new) | set(observed), key=lambda k: (int(k[1]), k[0])):
        scenario, completed = key
        a, b, c = old.get(key), new.get(key), observed.get(key)
        row = {"scenario": scenario, "completed": completed}
        for prefix, record in (("5e3", a), ("base", b), ("observed", c)):
            for field in COUNTS + ["max_step_ms", "blocks", "final_unresolved"]:
                row[f"{prefix}_{field}"] = record[field] if record else ""
        if a is None:
            row["class"] = "new"
        elif b is None:
            row["class"] = "not-measured"
        else:
            same = all(a[f] == b[f] for f in COUNTS) and a["blocks"] == b["blocks"]
            row["class"] = "same" if same else "changed"
        row["count_check"] = "ok"
        for label, record in (("base", b), ("observed", c)):
            if record is None or record["writes_arrived"] == "":
                continue
            applied, arrived = int(record["writes_applied"]), int(record["writes_arrived"])
            if applied > arrived:
                row["count_check"] = "FAILED"
                problems.append(f"{key} {label}: applied {applied} > arrived {arrived}")
            if record["final_unresolved"] not in ("0", "") and scenario not in MAY_KEEP_INTENT:
                row["count_check"] = "CHECK"
                problems.append(
                    f"{key} {label}: {record['final_unresolved']} unresolved intents remain"
                )
        rows.append(row)
    with open(output, "w", encoding="utf-8", newline="\n") as target:
        writer = csv.DictWriter(target, fieldnames=list(rows[0]), lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    print(f"{len(rows)} rows")
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    if len(sys.argv) not in (4, 5):
        sys.exit(__doc__)
    sys.exit(main(*sys.argv[1:]))
