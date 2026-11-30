#!/usr/bin/env python3
"""Summarize benchmark JSON Lines into one CSV row per condition, cycle and step.

    python docs/benchmarks/5e-2/summarize.py OUTPUT.csv INPUT.jsonl...

Warmup samples and samples with any anomaly are left out of the numbers; the
anomaly count of each condition is reported and listed on stderr. Times are in
milliseconds, memory in MiB. Percentiles use the nearest rank, and p95 is empty
below 20 samples. `min_ms`, `p25_ms` and `p75_ms` show the spread of the
samples. `outside_server_p50_ms` is the elapsed time less the server's time for
the same sample; it is not the client's own processing time. The Notion query
column is empty for records written before the server time was split.
"""

import csv
import json
import sys


def rank(values, percent):
    ordered = sorted(values)
    return ordered[-(-len(ordered) * percent // 100) - 1]


def same(values):
    """A count that must not vary between samples; show every value if it does."""
    distinct = sorted(set(values))
    return distinct[0] if len(distinct) == 1 else "|".join(map(str, distinct))


def main(output, inputs):
    groups, seeds, anomalies = {}, {}, []
    for path in inputs:
        with open(path, encoding="utf-8") as lines:
            for line in lines:
                record = json.loads(line)
                if record["record"] == "condition":
                    seeds[record["spec"]["name"]] = record
                elif record["record"] == "anomaly":
                    anomalies.append(record)
                elif (
                    record["record"] == "step"
                    and not record["warmup"]
                    and record["validation"] != "failed"
                ):
                    key = (record["name"], record["cycle"], record["step"])
                    groups.setdefault(key, []).append(record)

    rows = []
    for (name, cycle, step), records in groups.items():
        elapsed = [r["outcome"]["elapsed_us"] / 1000 for r in records]
        busy = [r["traffic"]["server_busy_us"] / 1000 for r in records]
        memory = [r["outcome"]["peak_memory_bytes"] / 1048576 for r in records]
        outside = [e - b for e, b in zip(elapsed, busy)]
        query = [
            r["traffic"]["server_busy_by_endpoint_us"].get(
                "POST /v1/data_sources/{id}/query", 0
            )
            / 1000
            for r in records
            if "server_busy_by_endpoint_us" in r["traffic"]
        ]

        def traffic(field):
            return same([r["traffic"][field] for r in records])

        seed = seeds[name]
        rows.append(
            {
                "condition": name,
                "cycle": cycle,
                "step": step,
                "samples": len(records),
                "invalid_samples": sum(
                    1 for a in anomalies if a["name"] == name and not a["warmup"]
                ),
                "notion": traffic("notion_requests"),
                "todoist": traffic("todoist_requests"),
                "connections_max": max(r["traffic"]["connections"] for r in records),
                "captures": traffic("captures"),
                "observations": traffic("single_observations"),
                "individual_gets": traffic("individual_gets"),
                "writes_applied": traffic("writes_applied"),
                "commits": same([r["commits"] for r in records]),
                "min_ms": round(min(elapsed), 1),
                "p25_ms": round(rank(elapsed, 25), 1),
                "p50_ms": round(rank(elapsed, 50), 1),
                "p75_ms": round(rank(elapsed, 75), 1),
                "p95_ms": round(rank(elapsed, 95), 1) if len(elapsed) >= 20 else "",
                "max_ms": round(max(elapsed), 1),
                "server_busy_p50_ms": round(rank(busy, 50), 1),
                "notion_query_busy_p50_ms": round(rank(query, 50), 1) if query else "",
                "outside_server_p50_ms": round(rank(outside, 50), 1),
                "memory_p50_mib": round(rank(memory, 50), 1),
                "memory_max_mib": round(max(memory), 1),
                "journal_seen_max_bytes": max(
                    r["journal_sampled_max_bytes"] for r in records
                ),
                "db_seed_bytes": seed["database"]["bytes"],
                "db_after_max_bytes": max(r["database_after"]["bytes"] for r in records),
                "seed_intents": seed["database"]["intents"]["intents"],
            }
        )

    with open(output, "w", encoding="utf-8", newline="\n") as target:
        writer = csv.DictWriter(target, fieldnames=list(rows[0]), lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    print(f"{len(seeds)} conditions, {len(rows)} rows, {len(anomalies)} anomalies")
    for anomaly in anomalies:
        print(json.dumps(anomaly, ensure_ascii=False), file=sys.stderr)


if __name__ == "__main__":
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    main(sys.argv[1], sys.argv[2:])
