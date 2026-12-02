#!/usr/bin/env python3
"""Compare a new run of the 5E-2 conditions with the 5E-2 baseline (r2).

    python compare_perf.py [options] BASELINE.csv NEW.csv OUTPUT.csv

Options:

    --samples N     every compared row must have exactly N samples in NEW
                    (20 for the 48 normal conditions, 5 for the 11 stress
                    conditions). Default: not checked, but the two files'
                    sample counts are always listed in the output.
    --subset        BASELINE may have rows that NEW lacks (a platform run of
                    only the representative conditions). Rows only in NEW
                    are still an error.
    --cross-platform  NEW comes from another machine or OS. Requests, writes
                    and commits must still match, but the final database size
                    and journal size are not required to (file sizes differ
                    between machines), and times are shown without any check.

Both inputs are CSV files made by docs/benchmarks/5e-2/summarize.py. The output
has one row per condition, cycle and step, with the baseline and the new value
side by side. A step present on only one side, a different number of Notion
requests or writes, more Todoist requests, more commits or a changed final
database size is listed on stderr and the exit status is 1. Times are
milliseconds on one machine; they are not compared across machines. Samples
below 20 have no p95.
"""

import csv
import sys

COUNTS = [
    "notion",
    "todoist",
    "captures",
    "observations",
    "individual_gets",
    "writes_applied",
    "commits",
]
TIMES = ["p50_ms", "p95_ms", "max_ms"]
OTHER = ["memory_max_mib", "db_after_max_bytes", "journal_seen_max_bytes"]


def load(path):
    rows = {}
    with open(path, encoding="utf-8", newline="") as source:
        for row in csv.DictReader(source):
            key = (row["condition"], row["cycle"], row["step"])
            if key in rows:
                sys.exit(f"{path}: duplicate row {key}")
            rows[key] = row
    return rows


def number(value):
    try:
        return float(value)
    except ValueError:
        return None


def main(baseline, new, output, samples=None, subset=False, cross=False):
    old, now = load(baseline), load(new)
    problems = []
    for key in sorted(set(old) ^ set(now)):
        if key in old and subset:
            continue
        problems.append(f"{key}: only in {'baseline' if key in old else 'new'}")
    rows = []
    for key in sorted(set(old) & set(now), key=lambda k: (k[0], int(k[1]), k[2])):
        a, b = old[key], now[key]
        row = {"condition": key[0], "cycle": key[1], "step": key[2]}
        row["samples_old"], row["samples_new"] = a["samples"], b["samples"]
        for field in COUNTS + TIMES + OTHER:
            row[f"{field}_old"], row[f"{field}_new"] = a[field], b[field]
        x, y = number(a["p50_ms"]), number(b["p50_ms"])
        row["p50_ratio"] = round(y / x, 3) if x and y is not None else ""
        rows.append(row)
        label = "/".join(key)
        if samples is not None and int(b["samples"]) != samples:
            problems.append(f"{label}: {b['samples']} samples, expected {samples}")
        if a["invalid_samples"] != "0":
            problems.append(f"{label}: baseline has {a['invalid_samples']} invalid samples")
        if b["invalid_samples"] != "0":
            problems.append(f"{label}: {b['invalid_samples']} invalid samples")
        if a["notion"] != b["notion"]:
            problems.append(f"{label}: notion {a['notion']} -> {b['notion']}")
        if a["writes_applied"] != b["writes_applied"]:
            problems.append(f"{label}: writes {a['writes_applied']} -> {b['writes_applied']}")
        if number(b["todoist"]) is None or number(a["todoist"]) is None:
            if a["todoist"] != b["todoist"]:
                problems.append(f"{label}: todoist varies {a['todoist']} -> {b['todoist']}")
        elif number(b["todoist"]) > number(a["todoist"]):
            problems.append(f"{label}: todoist {a['todoist']} -> {b['todoist']} (increase)")
        if not cross and a["journal_seen_max_bytes"] != b["journal_seen_max_bytes"]:
            problems.append(
                f"{label}: journal lower bound {a['journal_seen_max_bytes']} -> "
                f"{b['journal_seen_max_bytes']}"
            )
        if a["commits"] != b["commits"]:
            problems.append(f"{label}: commits {a['commits']} -> {b['commits']}")
        if not cross and a["db_after_max_bytes"] != b["db_after_max_bytes"]:
            problems.append(
                f"{label}: db_after {a['db_after_max_bytes']} -> {b['db_after_max_bytes']}"
            )
    with open(output, "w", encoding="utf-8", newline="\n") as target:
        writer = csv.DictWriter(target, fieldnames=list(rows[0]), lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    print(f"{len(rows)} rows compared, {len(problems)} differences")
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    args, samples, subset, cross = sys.argv[1:], None, False, False
    while args and args[0].startswith("--"):
        flag = args.pop(0)
        if flag == "--samples" and args:
            samples = int(args.pop(0))
        elif flag == "--subset":
            subset = True
        elif flag == "--cross-platform":
            cross = True
        else:
            sys.exit(__doc__)
    if len(args) != 3:
        sys.exit(__doc__)
    sys.exit(main(*args, samples=samples, subset=subset, cross=cross))
