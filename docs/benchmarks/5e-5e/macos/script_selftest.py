#!/usr/bin/env python3
"""Self-test of the comparison scripts' input checks (synthetic mutations).

    python3 -B docs/benchmarks/5e-5e/macos/script_selftest.py

Uses the committed macOS and Windows CSV files only; writes to a
temporary directory. Each case must be rejected (exit status 1 or an error
exit), and the clean inputs must be accepted.
"""
import csv
import pathlib
import subprocess
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
WIN = HERE.parent / "windows"
E3 = HERE.parents[1] / "5e-3" / "fault-results.csv"
BASE, OBS = HERE / "faults/base-100.csv", HERE / "faults/observed-100.csv"


def run(*args):
    return subprocess.run([sys.executable, "-B", *map(str, args)], capture_output=True, text=True).returncode


def rows(path):
    with open(path, encoding="utf-8", newline="") as f:
        r = csv.DictReader(f)
        return r.fieldnames, list(r)


def write(path, header, data):
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        w = csv.DictWriter(f, fieldnames=header, lineterminator="\n")
        w.writeheader()
        w.writerows(data)


class Checks(unittest.TestCase):
    def setUp(self):
        self.tmp = pathlib.Path(tempfile.mkdtemp())
        self.n = 0

    def out(self):
        self.n += 1
        return self.tmp / f"out{self.n}.csv"

    def faults(self, base, obs, *flags):
        return run(WIN / "compare_faults.py", *flags, self.out(), E3, base, obs)

    def test_compare_faults(self):
        h, b = rows(BASE)
        _, o = rows(OBS)
        good_b, good_o = self.tmp / "b.csv", self.tmp / "o.csv"
        write(good_b, h, b), write(good_o, h, o)
        self.assertEqual(self.faults(good_b, good_o, "--completed", "100"), 0)
        # default still demands both counts
        self.assertEqual(self.faults(good_b, good_o), 1)
        # wrong count in the data
        extra = dict(b[0], completed="1000")
        write(good_b, h, b + [extra])
        self.assertEqual(self.faults(good_b, good_o, "--completed", "100"), 1)
        # duplicate row
        write(good_b, h, b + [b[0]])
        self.assertNotEqual(self.faults(good_b, good_o, "--completed", "100"), 0)
        # a scenario missing from base
        write(good_b, h, b[1:])
        self.assertEqual(self.faults(good_b, good_o, "--completed", "100"), 1)
        # base and observed do not correspond
        write(good_b, h, b)
        write(good_o, h, o[1:])
        self.assertEqual(self.faults(good_b, good_o, "--completed", "100"), 1)
        # an unsupported count
        self.assertNotEqual(self.faults(good_b, good_o, "--completed", "7"), 0)

    def test_platform_fault_compare(self):
        h, b = rows(BASE)
        _, o = rows(OBS)
        wb, wo = WIN / "fault-results-base.csv", WIN / "fault-results-observed.csv"
        nb = HERE / "faults/fault-results-base-100.csv"
        no = HERE / "faults/fault-results-observed-100.csv"
        self.assertEqual(run(HERE / "platform_fault_compare.py", self.tmp / "d1", wb, wo, nb, no), 0)
        bad = self.tmp / "bad.csv"
        h2, r2 = rows(nb)
        write(bad, h2, r2 + [r2[0]])  # duplicate
        self.assertNotEqual(run(HERE / "platform_fault_compare.py", self.tmp / "d2", wb, wo, bad, no), 0)
        write(bad, h2, r2[1:])  # missing scenario
        self.assertEqual(run(HERE / "platform_fault_compare.py", self.tmp / "d3", wb, wo, bad, no), 1)
        changed = [dict(r) for r in r2]
        changed[0]["todoist_requests"] = str(int(changed[0]["todoist_requests"]) + 1)
        write(bad, h2, changed)  # a different count
        self.assertEqual(run(HERE / "platform_fault_compare.py", self.tmp / "d4", wb, wo, bad, no), 1)
        write(bad, h2, r2 + [dict(r2[0], completed="1000", scenario="x")])  # unasked count
        self.assertEqual(run(HERE / "platform_fault_compare.py", self.tmp / "d5", wb, wo, bad, no), 1)

    def test_ba_summary(self):
        good = HERE / "time-before-after-1.compare.csv"
        self.assertEqual(run(HERE / "ba_summary.py", "--rows", "39", good), 0)
        self.assertNotEqual(run(HERE / "ba_summary.py", "--rows", "40", good), 0)
        h, r = rows(good)
        bad = self.tmp / "dup.csv"
        write(bad, h, r + [r[0]])
        self.assertNotEqual(run(HERE / "ba_summary.py", bad), 0)
        write(bad, h, [])
        self.assertNotEqual(run(HERE / "ba_summary.py", bad), 0)


if __name__ == "__main__":
    unittest.main()
