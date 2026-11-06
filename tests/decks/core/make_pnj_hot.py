#!/usr/bin/env python3
"""pn-junction limiting with vcrit < vt: a diode whose Is(T) exceeds
vt/sqrt(2) (Is = 1.6036e-8 at 27 C, 0.41 A at 200 C, ~3.8 kA at 400 C), the OP with the junction
across a small voltage (pnj_hot_m10m/p1m/p300m) and through 1 kOhm (pnj_hot_r400).
LTspice fixtures: tests/fixtures/ltspice/core/pnj_hot_*.{log,raw} (scripts/ltspice_capture.py)."""
from pathlib import Path

HERE = Path(__file__).parent
MODEL = ".model DX D(Is=1.6036e-8)\n"
OPTS = ".options plotwinsize=0 numdgt=15\n"
DECKS = {
    "pnj_hot_m10m": "V1 a 0 -10m\nD1 a 0 DX\n.temp 200\n",
    "pnj_hot_p1m": "V1 a 0 1m\nD1 a 0 DX\n.temp 200\n",
    "pnj_hot_p300m": "V1 a 0 300m\nD1 a 0 DX\n.temp 200\n",
    "pnj_hot_r400": "V1 b 0 -1\nR1 b a 1k\nD1 a 0 DX\n.temp 400\n",
}
for name, body in DECKS.items():
    (HERE / f"{name}.net").write_text(f"* {name}: pnjlim with vcrit < vt\n{body}{MODEL}.op\n{OPTS}.end\n")
