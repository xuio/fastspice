#!/usr/bin/env python3
"""Write the OP probes into this directory: what DC conductance LTspice sees at
a node whose only connections are a PHASEDET pump output (a current output), capacitors and
sense inputs. One deck per question; each deck repeats its circuit once per test current
`Itest<k>` into node `q<k>` (both signs, several decades), so V(q<k>) = I/G reads the node's
total conductance while it stays inside the clamp band. All content is synthetic.

  python3 tests/decks/front/opfloat/make_opfloat.py
  local-lt.sh 'python3 scripts/ltspice_capture.py tests/decks/front/opfloat tests/fixtures/ltspice/front/opfloat'
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent
D: dict[str, str] = {}

SRC = "Va a 0 0\nVb b 0 0\nVe e 0 1\n"
PD = "A1 a b e 0 0 0 q 0 PHASEDET Iout=.5u"
ITEST = ["-1e-24", "1e-24", "1e-23", "1e-22", "1e-20", "1e-15"]


def deck(name: str, title: str, body: str, extra: str = "") -> None:
    """`body` uses nodes q, o and instance names ending in a letter; copy k renames them to
    q<k>, o<k> and <name><k>; the sources a, b, e are shared."""
    out = [f"* opfloat probe {name}: {title}"]
    src = [ln for ln in body.splitlines() if ln.split()[0] in ("Va", "Vb", "Ve")]
    rest = [ln for ln in body.splitlines() if ln not in src]
    out += src
    for k, i in enumerate(ITEST, 1):
        for ln in rest:
            t = ln.split()
            t[0] += str(k)
            t = [t[0]] + [f"{w}{k}" if w in ("q", "o") else w for w in t[1:]]
            out.append(" ".join(t))
        out.append(f"Itest{k} 0 q{k} {i}")
    D[name] = "\n".join(out) + "\n" + extra + ".op\n.end\n"


deck("of_pd_full", "pump clamped to [0, 2.4] with Cout, a series-R capacitor and an OTA sense input",
     SRC + PD + " Vhigh=2.4 Vlow=0 Ref=.5 Cout=6p\nC1 q 0 50p Rser=250K\n"
     "A2 0 q 0 0 0 0 o 0 OTA G=10u Rout=100K Vlow=.64 Vhigh=1.83 Linear\nRo o 0 1k\n")
deck("of_pd_c", "pump clamped to [0, 2.4] with Cout and a series-R capacitor",
     SRC + PD + " Vhigh=2.4 Vlow=0 Cout=6p\nC1 q 0 50p Rser=250K\n")
deck("of_pd_cout", "pump clamped to [0, 2.4], only its Cout",
     SRC + PD + " Vhigh=2.4 Vlow=0 Cout=6p\n")
deck("of_pd_none", "pump clamped to [0, 2.4], nothing else on the node",
     SRC + PD + " Vhigh=2.4 Vlow=0\n")
deck("of_pd_band", "pump clamped to [-1, 2.4] (0 inside the band) with a series-R capacitor",
     SRC + PD + " Vhigh=2.4 Vlow=-1 Cout=6p\nC1 q 0 50p Rser=250K\n")
deck("of_pd_noclamp", "pump without clamps with a series-R capacitor",
     SRC + PD + " Cout=6p\nC1 q 0 50p Rser=250K\n")
deck("of_pd_off", "disabled pump (enable low) clamped to [0, 2.4] with a series-R capacitor",
     SRC.replace("Ve e 0 1", "Ve e 0 0") + PD + " Vhigh=2.4 Vlow=0 Cout=6p\nC1 q 0 50p Rser=250K\n")
for g in ("1e-9", "1e-15"):
    deck(f"of_pd_gmin{g[-2:].lstrip('-')}", f"pump clamped to [0, 2.4] with .options gmin={g}",
         SRC + PD + " Vhigh=2.4 Vlow=0 Cout=6p\nC1 q 0 50p Rser=250K\n", f".options gmin={g}\n")
# the shunt in the transient: a 1 nA step into 1 pF from 1 ms; with 1e-10 S the node settles
# to 10 V with tau = 10 ms (clamps far outside)
D["of_pd_tran"] = (
    "* opfloat probe of_pd_tran: pump output shunt in the transient (1 nA step into 1 pF)\n"
    + SRC + "A1 a b e 0 0 0 q 0 PHASEDET Iout=.5u Vhigh=100 Vlow=-100\nC1 q 0 1p\n"
    "Itest 0 q PULSE(0 1n 1m 1u 1u 1)\n.tran 0 50m 0 100u\n.save V(q)\n"
    ".meas tran v11 FIND V(q) AT=11m\n.meas tran v41 FIND V(q) AT=41m\n.end\n"
)
deck("of_c_rser", "reference: only a series-R capacitor", "C1 q 0 50p Rser=250K\n")
deck("of_c", "reference: only a capacitor", "C1 q 0 50p\n")
deck("of_ota_in", "reference: a capacitor and an OTA sense input",
     "C1 q 0 50p Rser=250K\nA2 0 q 0 0 0 0 o 0 OTA G=10u Rout=100K Linear\nRo o 0 1k\n")


def main() -> None:
    for p in HERE.glob("of_*.net"):
        p.unlink()
    for k, v in D.items():
        (HERE / f"{k}.net").write_text(v)
    print(f"{len(D)} decks")


if __name__ == "__main__":
    main()
