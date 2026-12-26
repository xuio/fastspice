"""Screen a directory and emit one JSON record per candidate, even for bad inputs."""

import json
import math
import sys
from pathlib import Path

import fastspice

folder = (
    Path(sys.argv[1])
    if len(sys.argv) > 1
    else Path(__file__).resolve().parents[1] / "batch-simulation"
)
paths = sorted(folder.glob("*.net"))
if not paths:
    raise SystemExit(f"No .net files in {folder}")
failed = False
for path, result in zip(
    paths, fastspice.run_many(paths, jobs=2, timeout=30, notices="summary")
):
    volts = result.meas.get("vout")
    valid = result.ok and isinstance(volts, (int, float)) and math.isfinite(volts)
    if not valid:
        status = "declined" if result.exit_code == 3 else "error"
        failed = True
    else:
        status = "keep" if 0.60 <= volts <= 0.65 else "reject"
    print(
        json.dumps(
            {
                "deck": path.name,
                "status": status,
                "volts": volts if valid else None,
                "code": result.exit_code,
                "declines": result.decline_keys,
                "reason": None
                if valid
                else result.message or "Need a finite scalar vout",
            },
            allow_nan=False,
        )
    )
sys.exit(int(failed))
