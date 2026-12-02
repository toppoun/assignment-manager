#!/usr/bin/env python3
"""Make the comparison baseline for another platform from the Windows results.

    python extract_baseline.py CONDITIONS.json RESULTS.csv OUTPUT.csv

Keeps the rows of RESULTS.csv (made by docs/benchmarks/5e-2/summarize.py) whose
condition is named in CONDITIONS.json. For macOS and Ubuntu, CONDITIONS.json is
`normal.json` (the 48 normal-scale conditions) or `control.json` (14
representative ones), and RESULTS.csv is `results-after.csv`. Refuses to
overwrite OUTPUT.csv, and fails when a named condition has no row or a row has
a duplicate key. The output is a baseline for requests, writes and commits
(`compare_perf.py --cross-platform`); its times belong to the Windows machine.
"""

import csv
import json
import os
import sys


def main(conditions, results, output):
    if os.path.exists(output):
        sys.exit(f"refusing to overwrite {output}")
    with open(conditions, encoding="utf-8-sig") as source:
        names = [c["name"] for c in json.load(source)]
    if len(set(names)) != len(names):
        sys.exit("a condition is named twice")
    keys, rows = set(), []
    with open(results, encoding="utf-8", newline="") as source:
        reader = csv.DictReader(source)
        for row in reader:
            key = (row["condition"], row["cycle"], row["step"])
            if key in keys:
                sys.exit(f"duplicate row {key}")
            keys.add(key)
            if row["condition"] in names:
                rows.append(row)
        fields = reader.fieldnames
    missing = set(names) - {row["condition"] for row in rows}
    if missing:
        sys.exit(f"no rows for {sorted(missing)}")
    with open(output, "w", encoding="utf-8", newline="\n") as target:
        writer = csv.DictWriter(target, fieldnames=fields, lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    print(f"{len(names)} conditions, {len(rows)} rows")


if __name__ == "__main__":
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    main(*sys.argv[1:])
