"""Pick the resistor that gets the capacitor closest to 0.5 V at 101 us."""

from pathlib import Path
from tempfile import TemporaryDirectory

import fastspice

template = (
    Path(__file__).resolve().parents[1] / "batch-simulation/nominal.net"
).read_text()
with TemporaryDirectory() as work:
    candidates = {}
    for ohms in range(1000, 2001, 10):
        path = Path(work) / f"r{ohms}.net"
        path.write_text(template.replace("R1 in out 1k", f"R1 in out {ohms}"))
        candidates[path] = ohms
    scores = []
    for ohms, result in zip(
        candidates.values(), fastspice.run_many(list(candidates), jobs=2)
    ):
        result.raise_for_error()
        volts = result.meas["vout"]
        scores.append((abs(volts - 0.5), ohms, volts))
    error, best, volts = min(scores)
    print(f"{best} ohms, {volts:.6f} V, error {error:.6f} V")
