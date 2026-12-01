#!/usr/bin/env python3
"""Compare the request counts of benchmark JSON Lines with the 5E-2 baseline.

    python docs/benchmarks/5e-5a/compare_counts.py OUTPUT.csv INPUT.jsonl...

Only counts are compared. Times of a single sample are not recorded. The
baseline is read and never written; an existing output is not overwritten.

`status` steps send no request, so they are checked for presence and left out of
the CSV. A step on one side only is an error: it is never counted as a saving.
"""

import csv
import json
import pathlib
import sys

BASELINE = pathlib.Path(__file__).parent.parent / "5e-2" / "results-r2.csv"


def main(output, inputs):
    with open(BASELINE, encoding="utf-8", newline="") as source:
        baseline = {
            (row["condition"], row["cycle"], row["step"]): row
            for row in csv.DictReader(source)
        }
    rows, seen, status_steps = [], set(), 0
    for path in inputs:
        with open(path, encoding="utf-8") as lines:
            for line in lines:
                record = json.loads(line)
                if record["record"] != "step":
                    continue
                key = (record["name"], str(record["cycle"]), record["step"])
                if key not in baseline or key in seen:
                    sys.exit(f"no single baseline step for {key}")
                seen.add(key)
                before = baseline[key]
                traffic = record["traffic"]
                if key[2] == "status":
                    status_steps += 1
                    sent = traffic["todoist_requests"] + traffic["notion_requests"]
                    if sent or int(before["todoist"]) + int(before["notion"]):
                        sys.exit(f"a status step sent requests: {key}")
                    continue
                rows.append(
                    {
                        "condition": key[0],
                        "cycle": key[1],
                        "step": key[2],
                        "validation": record["validation"],
                        "dormancy": record["outcome"].get("dormancy"),
                        "todoist_v5": before["todoist"],
                        "todoist_v6": traffic["todoist_requests"],
                        "individual_gets_v5": before["individual_gets"],
                        "individual_gets_v6": traffic["individual_gets"],
                        "notion_v5": before["notion"],
                        "notion_v6": traffic["notion_requests"],
                        "writes_v5": before["writes_applied"],
                        "writes_v6": traffic["writes_applied"],
                    }
                )
    conditions = {key[0] for key in seen}
    missing = sorted(key for key in baseline if key[0] in conditions and key not in seen)
    if missing:
        sys.exit(f"baseline steps without a counterpart: {missing}")
    rows.sort(key=lambda row: (row["condition"], row["cycle"], row["step"] != "dry-run"))
    with open(output, "x", encoding="utf-8", newline="") as target:
        writer = csv.DictWriter(target, list(rows[0]), lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    changed = {r["condition"] for r in rows if str(r["todoist_v6"]) != r["todoist_v5"]}
    print(f"steps {len(seen)} = compared {len(rows)} + status {status_steps}")
    print(f"conditions {len(conditions)} of {len({key[0] for key in baseline})}")
    print(f"conditions with fewer or more Todoist requests: {len(changed)}")
    print(f"notion differences: {sum(str(r['notion_v6']) != r['notion_v5'] for r in rows)}")
    print(f"write differences: {sum(str(r['writes_v6']) != r['writes_v5'] for r in rows)}")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2:])
