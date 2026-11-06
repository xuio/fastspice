#!/usr/bin/env python3
"""Print raw rows of a probe run (/<name>/<name>.raw) inside time windows.

    python3 tests/decks/devprobe/show_raw.py wave_pulse 'v(p4),v(p8)' 99e-6:112e-6 395e-6:410e-6
"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from run_probes import OUT, read_raw  # noqa: E402

name, cols = sys.argv[1], sys.argv[2].split(",")
r = read_raw(OUT / name / f"{name}.raw")
ix = [r["names"].index(c) for c in cols]
for w in sys.argv[3:]:
    a, b = (float(x) for x in w.split(":"))
    print(f"-- {a:g}..{b:g}  ({', '.join(cols)})")
    for row in r["rows"]:
        if a <= row[0] <= b:
            print(f"{row[0]:.10e} " + " ".join(f"{row[k]:.12g}" for k in ix))
