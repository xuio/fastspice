#!/usr/bin/env python3
"""Generate tests/decks/devprobe/bsim4_bb_*.net: LTspice black-box probes of model-set binning (name.1, name.2, ...). Synthetic card a
(from tests/decks/devprobe/bsim4_bin.net, no vendor data); each bin is marked by its vth0, so Id
at VG=0.8 V names the bin. One deck per case (an unresolved bin is fatal for the whole deck)."""
import re, sys
from pathlib import Path
W = Path(__file__).resolve().parents[3]; out = W / "tests/decks/devprobe"
src = (W / "tests/decks/devprobe/bsim4_bin.net").read_text().splitlines()
card = next(l for l in src if l.startswith(".model nb.1 "))
body = card.split(None, 3)[3]
body = re.sub(r"\b(lmin|lmax|wmin|wmax|vth0)=\S+\s*", "", body).strip()
VTH = {1: 0.45, 2: 0.40, 3: 0.38, 4: 0.33}

def model(name, k, kind="nmos", **rng):
    r = " ".join(f"{a}={v}" for a, v in rng.items())
    b = body
    for a in rng:
        b = re.sub(rf"\b{a}=\S+\s*", "", b)
    return f".model {name} {kind} {b.strip()} vth0={VTH[k]} {r}".rstrip()

STD = [("nb.1", 1, dict(lmin="40n", lmax="100n", wmin="0.1u", wmax="100u")),
       ("nb.2", 2, dict(lmin="100n", lmax="1u", wmin="0.1u", wmax="100u")),
       ("nb.3", 3, dict(lmin="1u", lmax="20u", wmin="0.1u", wmax="100u"))]

def deck(name, what, insts, models, extra=""):
    lines = [f"* BSIM4 binning probe ({what}); synthetic card", "VG g 0 0.8", "VD d 0 1"]
    lines += [f"m{i+1} d g 0 0 {x}" for i, x in enumerate(insts)]
    lines += [model(*m[:2], **m[2]) if len(m) == 3 else model(m[0], m[1], m[3], **m[2]) for m in models]
    lines += [extra] if extra else []
    lines += [".save " + " ".join(f"Id(m{i+1})" for i in range(len(insts))),
              ".dc VD 1 1 1", ".options plotwinsize=0 numdgt=15", ".end", ""]
    (out / f"bsim4_bb_{name}.net").write_text("\n".join(lines))

# reference: every bin's card as a plain model (Id per vth0 marker), same geometry as the cases
deck("ref", "plain cards per bin marker", [f"r{k} W=1u L=0.5u" for k in (1, 2, 3, 4)] +
     [f"r{k} W=1u L=50n" for k in (1, 2, 3, 4)] + [f"r{k} W=1u L=5u" for k in (1, 2, 3, 4)],
     [(f"r{k}", k, {}) for k in (1, 2, 3, 4)])
# boundaries (each alone: a miss is fatal)
for tag, inst in [("l_eq_100n", "W=1u L=100n"), ("l_eq_1u", "W=1u L=1u"), ("l_eq_40n", "W=1u L=40n"),
                  ("l_eq_20u", "W=1u L=20u"), ("w_eq_wmin", "W=0.1u L=0.5u"), ("w_eq_wmax", "W=100u L=0.5u")]:
    deck(tag, f"instance at a bin boundary: {inst}", [f"nb {inst}"], STD)
# drawn L or L+XL: card xl=-15n; with xl=+60n L=45n is bin 1 drawn, bin 2 effective (105n)
deck("xl", "drawn L vs L+XL (xl=+60n, L=45n)", ["nb W=1u L=45n"],
     [(n, k, dict(r, xl="60n")) for n, k, r in STD])
# W per finger (NF) or total: W bins 0.1u..1u (bin 1), 1u..100u (bin 2); W=2u NF=4
WB = [("nw.1", 1, dict(lmin="10n", lmax="20u", wmin="0.1u", wmax="1u")),
      ("nw.2", 2, dict(lmin="10n", lmax="20u", wmin="1u", wmax="100u"))]
deck("nf", "W total or per finger (W=2u NF=4)", ["nw W=2u L=0.5u NF=4"], WB)
deck("nf1", "W bins, NF=1 control (W=2u)", ["nw W=2u L=0.5u"], WB)
# overlapping bins: which wins (file order vs index)? nb.2 [100n,1u] written before nb.1 [40n,1u]
deck("overlap", "overlapping bins, nb.2 first in the file", ["nb W=1u L=0.5u"],
     [("nb.2", 2, dict(lmin="100n", lmax="1u", wmin="0.1u", wmax="100u")),
      ("nb.1", 1, dict(lmin="40n", lmax="1u", wmin="0.1u", wmax="100u"))])
# suffix forms
deck("suffix_alpha", "non-numeric suffixes nb.a nb.b", ["nb W=1u L=0.5u", "nb W=1u L=50n"],
     [("nb.a", 1, dict(lmin="40n", lmax="100n", wmin="0.1u", wmax="100u")),
      ("nb.b", 2, dict(lmin="100n", lmax="1u", wmin="0.1u", wmax="100u"))])
# a plain card of the same name next to the set
deck("plain_and_set", "plain .model nb plus nb.1..3", ["nb W=1u L=0.5u"],
     [("nb", 4, {})] + STD)
# a single bin card referenced by its full name
deck("full_name", "instance names nb.2 directly", ["nb.2 W=1u L=5u"], STD)
# only lmin/lmax given (wmin/wmax defaults)
deck("l_only", "bins with lmin/lmax only", ["nb W=1u L=0.5u", "nb W=50u L=50n"],
     [(n, k, dict(lmin=r["lmin"], lmax=r["lmax"])) for n, k, r in STD])
# --- second batch: references at the case geometries, definition-order cases
geo = ["W=1u L=100n", "W=1u L=1u", "W=1u L=40n", "W=1u L=20u", "W=0.1u L=0.5u", "W=100u L=0.5u"]
deck("ref2", "plain cards per bin marker at the boundary geometries",
     [f"r{k} {g}" for g in geo for k in (1, 2, 3)] + [f"x{k} W=1u L=45n" for k in (1, 2)] +
     [f"r{k} W=2u L=0.5u NF=4" for k in (1, 2)] + [f"r{k} W=2u L=0.5u" for k in (1, 2)],
     [(f"r{k}", k, {}) for k in (1, 2, 3)] + [(f"x{k}", k, dict(xl="60n")) for k in (1, 2)])
deck("order_fwd", "overlapping bins, nb.1 first in the file", ["nb W=1u L=0.5u"],
     [("nb.1", 1, dict(lmin="40n", lmax="1u", wmin="0.1u", wmax="100u")),
      ("nb.2", 2, dict(lmin="100n", lmax="1u", wmin="0.1u", wmax="100u"))])
deck("order_names", "overlapping bins nb.7 (vth0 0.40) before nb.3 (vth0 0.45)", ["nb W=1u L=0.5u"],
     [("nb.7", 2, dict(lmin="100n", lmax="1u", wmin="0.1u", wmax="100u")),
      ("nb.3", 1, dict(lmin="40n", lmax="1u", wmin="0.1u", wmax="100u"))])
deck("plain_last", "nb.1..3 then a plain .model nb", ["nb W=1u L=0.5u"], STD + [("nb", 4, {})])
deck("plain_only_miss", "plain .model nb plus nb.1..3, L outside every bin", ["nb W=1u L=30u"],
     [("nb", 4, {})] + STD)
# BSIM3 (level 8) with a set: information only (does LTspice bin other levels?)
b3 = "level=8 tox=4e-9 vth0={} u0=0.04 lint=0 wint=0"
lines = ["* binning probe (BSIM3 level 8 set, info); synthetic card", "VG g 0 0.8", "VD d 0 1",
         "m1 d g 0 0 n3 W=1u L=0.5u", "m2 d g 0 0 n3 W=1u L=5u",
         f".model n3.1 nmos {b3.format(0.45)} lmin=0.1u lmax=1u wmin=0.1u wmax=100u",
         f".model n3.2 nmos {b3.format(0.30)} lmin=1u lmax=20u wmin=0.1u wmax=100u",
         ".save Id(m1) Id(m2)", ".dc VD 1 1 1", ".options plotwinsize=0 numdgt=15", ".end", ""]
(out / "bsim4_bb_bsim3.net").write_text("\n".join(lines))
lines = ["* binning probe (BSIM3 level 8 plain references for bb_bsim3); synthetic card",
         "VG g 0 0.8", "VD d 0 1", "m1 d g 0 0 p1 W=1u L=0.5u", "m2 d g 0 0 p2 W=1u L=5u",
         "m3 d g 0 0 p2 W=1u L=0.5u", "m4 d g 0 0 p1 W=1u L=5u",
         f".model p1 nmos {b3.format(0.45)}", f".model p2 nmos {b3.format(0.30)}",
         ".save Id(m1) Id(m2) Id(m3) Id(m4)", ".dc VD 1 1 1", ".options plotwinsize=0 numdgt=15", ".end", ""]
(out / "bsim4_bb_bsim3_ref.net").write_text("\n".join(lines))
print(len(list(out.glob("bsim4_bb_*.net"))), "decks")
