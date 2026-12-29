#!/usr/bin/env python3
"""The median and the range of each case and setup in results/local.csv."""
import collections, csv, statistics
from pathlib import Path

d = collections.defaultdict(list)
bad = collections.Counter()
for r in csv.DictReader(open(Path(__file__).parent / "results/local.csv")):
    k = (r["case"], r["it"], r["setup"])
    d[k].append(float(r["seconds"]))
    bad[k] += r["exit"] != "0"
for k, v in sorted(d.items()):
    print(f"{k[0]:10} it={k[1]:3} {k[2]:8} n={len(v)} median={statistics.median(v):7.2f} range={min(v):.2f}-{max(v):.2f} failed={bad[k]}")
