#!/usr/bin/env python3
"""Summarize the JSON Lines of `bench_faults` (Phase 3E-5E-3) into a CSV.

Usage: python summarize_faults.py OUT.csv INPUT.jsonl [INPUT.jsonl ...]

One row per scenario and completed-binding count. The values come from the
`summary` records; `dry_run_*` and `apply_*` are the largest values of one step.
Refuses to overwrite an existing output file.
"""

import csv
import json
import os
import sys

COLUMNS = [
    "scenario", "completed", "cycles", "settled_at", "steps",
    "notion_requests", "todoist_requests", "individual_gets", "retries",
    "failed_responses", "writes_arrived", "writes_applied", "writes_duplicate",
    "elapsed_ms", "max_dry_run_requests", "max_apply_requests",
    "max_step_ms", "blocks", "final_held", "final_unresolved",
]


def main() -> int:
    if len(sys.argv) < 3:
        print(__doc__, file=sys.stderr)
        return 2
    out = sys.argv[1]
    if os.path.exists(out):
        print(f"refusing to overwrite {out}", file=sys.stderr)
        return 1
    rows, steps = [], {}
    for path in sys.argv[2:]:
        with open(path, encoding="utf-8") as handle:
            for line in handle:
                record = json.loads(line)
                key = (record.get("scenario"), record.get("completed"))
                if record["record"] == "step":
                    steps.setdefault(key, []).append(record)
                elif record["record"] == "summary":
                    rows.append(record)
                elif record["record"] == "skipped":
                    rows.append({**record, "blocks": ["skipped: " + record["reason"]]})
    with open(out, "w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, COLUMNS, extrasaction="ignore", lineterminator="\n")
        writer.writeheader()
        for row in rows:
            own = steps.get((row["scenario"], row["completed"]), [])
            total = lambda r: r["notion_requests"] + r["todoist_requests"]
            row = dict(row)
            row["max_dry_run_requests"] = max(
                (total(r) for r in own if r["step"] == "dry-run"), default="")
            row["max_apply_requests"] = max(
                (total(r) for r in own if r["step"] == "apply"), default="")
            row["max_step_ms"] = max((round(r["elapsed_ms"], 1) for r in own), default="")
            if isinstance(row.get("elapsed_ms"), float):
                row["elapsed_ms"] = round(row["elapsed_ms"], 1)
            row["blocks"] = " | ".join(row.get("blocks") or [])
            row["final_held"] = json.dumps(row.get("final_held") or {}, sort_keys=True)
            writer.writerow(row)
    print(f"{len(rows)} rows")
    return 0


if __name__ == "__main__":
    sys.exit(main())
