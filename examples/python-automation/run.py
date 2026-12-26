"""Extract measurements and one waveform, retaining the input order."""

from pathlib import Path

import fastspice

paths = sorted((Path(__file__).resolve().parents[1] / "batch-simulation").glob("*.net"))
results = fastspice.run_many(paths, jobs=2, vectors=["time", "V(out)"], timeout=30)
for path, result in zip(paths, results):
    result.raise_for_error()
    print(
        path.name, round(result.meas["vout"], 4), len(result.vectors["time"]), "samples"
    )
