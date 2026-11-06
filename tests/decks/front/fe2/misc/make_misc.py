#!/usr/bin/env python3
"""Write the fe2 miscellaneous probe decks into this directory. All synthetic.

  python3 tests/decks/front/fe2/misc/make_misc.py
  local-lt.sh 'python3 scripts/ltspice_capture.py tests/decks/front/fe2/misc tests/fixtures/ltspice/front/fe2/misc'

- vd_*: VDMOS model parameters seen in vendor switch models: the noise selectors `nlev`,
  `gdsnoi`, the `noiseless` flag, and `L`/`W` (does L scale anything?); vd_is*: `Is=0` (the body
  diode of vendor switch models; logs only, evidence for the VDMOS owner).
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent

BASE = "Kp=16m Vto=1.25 mtriode=1.25 Cgs=1.08p Ksubthres=50m RD=0.6 RS=0.6"
CKT = (
    "V1 g 0 PULSE(0 5 10n 20n 20n 200n 500n)\nV2 d0 0 3\nR1 d0 d 1k\nM1 d g 0 0 N\n"
    "V3 g2 0 2\nV4 d2 0 0.5\nM2 d2 g2 0 0 N\n"
)
MEAS = (
    ".meas tran vdmax MAX V(d)\n.meas tran vdavg AVG V(d)\n.meas tran id2 FIND I(V4) AT=1u\n"
    ".options plotwinsize=0 numdgt=15\n"
)
D = {
    "vd_base": BASE,
    "vd_nlev": BASE + " nlev=3 gdsnoi=2",
    "vd_noiseless": BASE + " noiseless",
    "vd_l4u": BASE + " L=4u",
    "vd_l2": BASE + " L=2",
    "vd_w2": BASE + " W=2",
    "vd_lw": BASE + " L=2 W=3",
}
for name, model in D.items():
    (HERE / f"{name}.net").write_text(
        f"* VDMOS model parameter probe: {model}\n{CKT}.model N VDMOS({model})\n"
        f".tran 0 1u 0 1n\n{MEAS}.end\n"
    )

# vd_is*: Is=0 on a VDMOS (the vendor switch models): body diode absent? Forward-bias the body
# diode (Vds < 0, gate off) and read the drain current; compare with a tiny Is.
# gate tied to the drain so the channel stays off in inverse mode (Vgd = 0)
BODY = "V2 d 0 -1\nM1 d d 0 0 N\n"
for name, extra in {
    "vd_is0_body": "Is=0",
    "vd_is_tiny_body": "Is=1e-40",
    "vd_is0_cjo_body": "Is=0 Cjo=1n",
    "vd_isdef_body": "",
}.items():
    (HERE / f"{name}.net").write_text(
        f"* VDMOS body diode with {extra}\n{BODY}.model N VDMOS(Kp=16m Vto=1.25 {extra})\n"
        ".op\n.meas op id FIND I(V2)\n.options numdgt=15\n.end\n"
    )
