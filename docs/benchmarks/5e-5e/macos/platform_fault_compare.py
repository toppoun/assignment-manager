#!/usr/bin/env python3
"""Compare a platform run of the fault scenarios (completed = 100) with Windows.

    python platform_fault_compare.py OUT_DIR WIN_BASE.csv WIN_OBSERVED.csv NEW_BASE.csv NEW_OBSERVED.csv

All inputs are made by docs/benchmarks/5e-3/summarize_faults.py. WIN_* are the
Windows records of 5E-5E (`fault-results-base.csv`, `fault-results-observed.csv`,
both completed counts); only their rows with completed = 100 are used.

`bench_faults` without `AM_BENCH_ONLY` also runs the four `nobudget-*`
scenarios, which the Windows base and observed CSVs do not hold (Windows
measured them in a separate run). They are therefore set aside **by name and
count**: exactly the four expected `nobudget-*` rows must be present at 100, and
they are written to `nobudget-100.csv`. Nothing else is removed.

Written to OUT_DIR (which must not exist yet):

- `base-100.csv`, `observed-100.csv`: the new rows without `nobudget-*`, in the
  format `compare_faults.py --completed 100` reads.
- `nobudget-100.csv`: the four `nobudget-*` rows of the base run.
- `windows-comparison.csv`: per scenario and variant, the counts of both sides.

Counts compared for equality (times are never compared across machines):
cycles, settled_at, steps, notion_requests, todoist_requests, individual_gets,
retries, failed_responses, writes_arrived, writes_applied, writes_duplicate,
max_dry_run_requests, max_apply_requests, blocks, final_held, final_unresolved.

Exit status 1 when the scenario sets differ, a row is duplicated, or any
compared count differs.
"""
import csv
import pathlib
import sys

EQUAL = [
    "cycles", "settled_at", "steps", "notion_requests", "todoist_requests",
    "individual_gets", "retries", "failed_responses", "writes_arrived",
    "writes_applied", "writes_duplicate", "max_dry_run_requests",
    "max_apply_requests", "blocks", "final_held", "final_unresolved",
]
NOBUDGET = {"nobudget-semester-start", "nobudget-update-8", "nobudget-complete-6", "nobudget-mix"}


def load(path, completed="100"):
    rows, header = {}, None
    with open(path, encoding="utf-8", newline="") as source:
        reader = csv.DictReader(source)
        header = reader.fieldnames
        for row in reader:
            if row["completed"] != completed:
                continue
            if row["scenario"] in rows:
                sys.exit(f"{path}: duplicate scenario {row['scenario']}")
            rows[row["scenario"]] = row
    return header, rows


def write(path, header, rows):
    with open(path, "w", encoding="utf-8", newline="\n") as target:
        writer = csv.DictWriter(target, fieldnames=header, lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def main(out, win_base, win_observed, new_base, new_observed):
    out = pathlib.Path(out)
    out.mkdir(parents=True)
    problems, comparison = [], []
    # Rows at other completed counts in the new files are an error, not dropped.
    for path in (new_base, new_observed):
        with open(path, encoding="utf-8", newline="") as source:
            others = {r["completed"] for r in csv.DictReader(source)} - {"100"}
        if others:
            problems.append(f"{path}: rows at completed {sorted(others)} were not asked for")
    for label, win_path, new_path in (("base", win_base, new_base), ("observed", win_observed, new_observed)):
        _, win = load(win_path)
        header, new = load(new_path)
        held = {k: v for k, v in new.items() if k.startswith("nobudget-")}
        if label == "base":
            if set(held) != NOBUDGET:
                problems.append(f"nobudget scenarios are {sorted(held)}, expected {sorted(NOBUDGET)}")
            write(out / "nobudget-100.csv", header, [held[k] for k in sorted(held)])
        elif set(held) != NOBUDGET:
            problems.append(f"observed: nobudget scenarios are {sorted(held)}")
        kept = {k: v for k, v in new.items() if k not in held}
        write(out / f"{label}-100.csv", header, [kept[k] for k in sorted(kept)])
        for name in sorted(set(win) ^ set(kept)):
            problems.append(f"{label} {name}: only in {'windows' if name in win else 'this run'}")
        for name in sorted(set(win) & set(kept)):
            a, b = win[name], kept[name]
            diff = [f for f in EQUAL if a[f] != b[f]]
            row = {"variant": label, "scenario": name, "match": "yes" if not diff else "NO"}
            for f in EQUAL:
                row[f"{f}_windows"], row[f"{f}_macos"] = a[f], b[f]
            comparison.append(row)
            if diff:
                problems.append(f"{label} {name}: differs in {diff}")
    write(out / "windows-comparison.csv", list(comparison[0]), comparison)
    matched = sum(r["match"] == "yes" for r in comparison)
    print(f"{len(comparison)} scenario rows compared, {matched} identical, {len(problems)} problems")
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    if len(sys.argv) != 6:
        sys.exit(__doc__)
    sys.exit(main(*sys.argv[1:]))
