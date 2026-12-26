"""Fail on simulation errors and check measurements against the analytic RC response."""

from math import exp, isclose
from pathlib import Path

import fastspice

folder = Path(__file__).resolve().parents[1] / "batch-simulation"
for name, ohms in [("nominal", 1000), ("slow", 2000)]:
    result = fastspice.run(folder / f"{name}.net")
    expected = 1 - exp(-100e-6 / (ohms * 100e-9))
    actual = result.meas["vout"]
    if not isclose(actual, expected, abs_tol=0.0001):
        raise SystemExit(f"{name} failed: {actual} V, expected {expected} V")
    print(f"PASS {name} {actual:.6f} V")
