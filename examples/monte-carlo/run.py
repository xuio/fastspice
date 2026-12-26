"""Sample independent uniform resistor (±5%) and capacitor (±10%) tolerances."""

from pathlib import Path
from random import Random
from statistics import mean
from tempfile import TemporaryDirectory

import fastspice

template = (
    Path(__file__).resolve().parents[1] / "batch-simulation/nominal.net"
).read_text()
rng = Random(42)
with TemporaryDirectory() as work:
    paths = []
    for i in range(100):
        path = Path(work) / f"trial{i}.net"
        text = template.replace("1k", str(rng.uniform(950, 1050)))
        path.write_text(text.replace("100n", f"{rng.uniform(90, 110)}n"))
        paths.append(path)
    results = fastspice.run_many(paths, jobs=2, raise_on_error=True)
    volts = [r.meas["vout"] for r in results]
    print(
        f"Mean {mean(volts):.4f} V, {sum(0.60 <= v <= 0.65 for v in volts)}/100 within limits"
    )
