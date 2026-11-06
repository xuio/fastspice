#!/usr/bin/env python3
"""Write the SW-model probe decks into tests/decks/front/fe2/sw/: one deck per
question (static laws as `.dc` sweeps, transients through transitions, operating points). All
content is synthetic.

  python3 tests/decks/front/fe2/sw/make_sw.py
  local-lt.sh 'python3 scripts/ltspice_capture.py tests/decks/front/fe2/sw tests/fixtures/ltspice/front/fe2/sw'

Groups:
- l1_*: level 1 (default) `Ilimit`, `Vser` on hard (Vh >= 0) and smooth (Vh < 0) switches;
- l2_*: `level=2` (atan conductance law, tanh current limit, `Vser`/`oneway`/`epsilon`);
- px_*: other parameters (`Von`/`Voff`, `Lser`, `rload`, `epsilon` at level 1, edge values);
- tr_*: transients through transitions;
- op_*: operating points (state, all-zero sources).
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent

D: dict[str, str] = {}
OPT = ".options numdgt=15 plotwinsize=0\n"


def sweep_v(models: list[str], vcs: list[str], lo: str, hi: str, step: str, title: str) -> str:
    """Switches S<k> between node a and ground, control node c<k> at vcs[k], model M<k>; V1 swept."""
    s = f"* {title}\nV1 a 0 0\n"
    for k, (m, vc) in enumerate(zip(models, vcs), 1):
        s += f"Vc{k} c{k} 0 {vc}\nS{k} a 0 c{k} 0 M{k}\n.model M{k} SW({m})\n"
    return s + f".dc V1 {lo} {hi} {step}\n" + OPT + ".end\n"


def sweep_c(models: list[str], vas: list[str], lo: str, hi: str, step: str, title: str) -> str:
    """Switches S<k> from node a<k> (at vas[k]) to ground, all controlled by node c; Vc swept."""
    s = f"* {title}\nVc c 0 0\n"
    for k, (m, va) in enumerate(zip(models, vas), 1):
        s += f"V{k} a{k} 0 {va}\nS{k} a{k} 0 c 0 M{k}\n.model M{k} SW({m})\n"
    return s + f".dc Vc {lo} {hi} {step}\n" + OPT + ".end\n"


# ---------------------------------------------------------------- level 1
H = "Ron=10 Roff=100 Vt=0.5 Vh=0"
D["l1_ilim_v"] = sweep_v(
    [f"{H} Ilimit=12m", f"{H} Ilimit=12m", "Ron=10 Roff=100 Vt=0.5 Vh=0.1 Ilimit=12m"],
    ["1", "0", "1"], "-2", "2", "0.01", "hard switch Ilimit, on and off, sweep V")
D["l1_vser_v"] = sweep_v(
    [f"{H} Vser=0.3", f"{H} Vser=0.3", f"{H} Vser=-0.3"],
    ["1", "0", "1"], "-2", "2", "0.01", "hard switch Vser +-0.3, on and off, sweep V")
D["l1_vser_ilim_v"] = sweep_v(
    [f"{H} Vser=0.3 Ilimit=12m", f"{H} Vser=0.3 Ilimit=12m", f"{H} Vser=-0.3 Ilimit=12m"],
    ["1", "0", "1"], "-2", "2", "0.01", "hard switch Vser and Ilimit, sweep V")
SM = "Ron=10 Roff=1k Vt=0.5 Vh=-0.2"
D["l1_sm_ilim_c"] = sweep_c(
    [f"{SM} Ilimit=12m"] * 3 + [SM], ["1", "0.3", "-1", "1"], "0", "1", "0.005",
    "smooth switch Ilimit, sweep Vc at V = 1, 0.3, -1 (and without Ilimit)")
D["l1_sm_ilim_v"] = sweep_v(
    [f"{SM} Ilimit=12m"] * 3, ["0.5", "0.6", "0.3"], "-2", "2", "0.01",
    "smooth switch Ilimit, sweep V at Vc = 0.5, 0.6, 0.3")
D["l1_sm_vser_c"] = sweep_c(
    [f"{SM} Vser=0.3"] * 4 + [f"{SM} Vser=-0.3"], ["1", "0.3", "-1", "0", "1"], "0", "1", "0.005",
    "smooth switch Vser, sweep Vc at V = 1, 0.3, -1, 0 (and Vser -0.3)")
D["l1_sm_vser_v"] = sweep_v(
    [f"{SM} Vser=0.3"] * 3 + [f"{SM} Vser=-0.3"], ["0.5", "1", "0", "0.5"], "-2", "2", "0.01",
    "smooth switch Vser, sweep V at Vc = 0.5, 1, 0")
D["l1_sm_vser_ilim_v"] = sweep_v(
    [f"{SM} Vser=0.3 Ilimit=12m"] * 3, ["0.5", "1", "0"], "-2", "2", "0.01",
    "smooth switch Vser and Ilimit, sweep V at Vc = 0.5, 1, 0")

# ---------------------------------------------------------------- level 2
L2 = "level=2 Ron=10 Roff=1Meg Vt=0.5"
D["l2_c"] = sweep_c(
    [f"{L2} Vh=-0.2", f"{L2} Vh=0.2", f"{L2} Vh=-0.2 Ilimit=1k", f"{L2} Vh=-0.2 Ilimit=12m"],
    ["1", "1", "1", "1"], "-1", "2", "0.01",
    "level 2 conductance law, sweep Vc at V = 1 (Vh -0.2, +0.2, Ilimit 1k, 12m)")
D["l2_v"] = sweep_v(
    [f"{L2} Vh=-0.2", f"{L2} Vh=-0.2 Ilimit=12m", "level=2 Ron=10m Roff=1Meg Vt=0.5 Vh=-0.2",
     "level=2 Vt=0.5 Vh=-0.2"],
    ["1", "1", "3", "3"], "-3", "3", "0.01",
    "level 2 current law, sweep V (default Ilimit, 12m, Ron 10m, default Ron/Roff)")
D["l2_vser_v"] = sweep_v(
    [f"{L2} Vh=-0.2 Vser=0.3", f"{L2} Vh=-0.2 Vser=-0.3", f"{L2} Vh=-0.2 Vser=0.3 Ilimit=12m",
     f"{L2} Vh=-0.2 Vser=0.3"],
    ["1", "1", "1", "0"], "-2", "2", "0.01", "level 2 Vser, sweep V")
D["l2_oneway_v"] = sweep_v(
    [f"{L2} Vh=-0.2 oneway", f"{L2} Vh=-0.2 oneway Ilimit=12m", f"{L2} Vh=-0.2 oneway Vser=0.3"],
    ["1", "1", "1"], "-2", "2", "0.01", "level 2 oneway flag, sweep V")
D["l2_eps_v"] = sweep_v(
    [f"{L2} Vh=-0.2 epsilon=0.25", f"{L2} Vh=-0.2 epsilon=0.25 oneway",
     f"{L2} Vh=-0.2 epsilon=0.25 Vser=0.3", f"{L2} Vh=-0.2 epsilon=0.25 Ilimit=12m"],
    ["1", "1", "1", "1"], "-2", "2", "0.01", "level 2 epsilon, sweep V")

# ---------------------------------------------------------------- other parameters
D["px_vonvoff_c"] = sweep_c(
    ["Ron=10 Roff=1k Von=0.7 Voff=0.3", "Ron=10 Roff=1k Von=0.3 Voff=0.7", "Ron=10 Roff=1k Von=0.5",
     "Ron=10 Roff=1k Von=0.7 Voff=0.3 Vt=0.2 Vh=0.1"],
    ["1", "1", "1", "1"], "0", "1", "0.005", "SW with PSpice Von/Voff, sweep Vc")
D["px_rload_c"] = sweep_c(
    ["Ron=10 Roff=1k Vt=0.5 rload=50", "Ron=10 Roff=1k Vt=0.5 Vh=-0.2 rload=50"],
    ["1", "1"], "0", "1", "0.01", "SW rload, sweep Vc")
D["px_ilim_edge_v"] = sweep_v(
    [f"{H} Ilimit=0", f"{H} Ilimit=-12m", f"{L2} Vh=-0.2 Ilimit=0", f"{L2} Vh=-0.2 Ilimit=-12m"],
    ["1", "1", "1", "1"], "-2", "2", "0.1", "Ilimit zero and negative, level 1 and 2")
D["px_l1_oneway_v"] = sweep_v(
    [f"{H} oneway", f"{SM} oneway"], ["1", "0.5"], "-2", "2", "0.1", "oneway flag at level 1")
D["px_level3_v"] = sweep_v([f"level=3 {H}"], ["1"], "-2", "2", "0.1", "level=3")

# ---------------------------------------------------------------- round 2
D["l1_vser_hyst_v"] = sweep_v(
    ["Ron=10 Roff=100 Vt=0.5 Vh=0.1 Vser=0.3"] * 2 + ["Ron=10 Roff=100 Vt=0.5 Vh=0.1 Vser=0.3 Ilimit=12m"],
    ["1", "0", "1"], "-2", "2", "0.01", "hysteresis switch Vser, sweep V")
D["l1_sm_vser_lowroff_v"] = sweep_v(
    ["Ron=1 Roff=20 Vt=0.5 Vh=-0.2 Vser=0.3 Ilimit=12m"] * 3, ["1", "0", "0.5"], "-2", "2", "0.01",
    "smooth switch Vser and Ilimit, low Roff: is the blocking direction limited?")
D["l2_def_c"] = sweep_c(
    ["level=2 Vt=0.5 Vh=-0.2", "level=2 Ron=10 Vt=0.5 Vh=-0.2", "level=2 Roff=1Meg Vt=0.5 Vh=-0.2",
     "level=2 Ron=10 Roff=1Meg Vh=-0.2", "level=2 Ron=10 Roff=1Meg Vt=0.5 Vh=-3"],
    ["1m"] * 5, "-5", "5", "0.05", "level 2 defaults (Ron, Roff, Vt), sweep Vc at V = 1 mV")
D["l2_vserneg_v"] = sweep_v(
    [f"{L2} Vh=-0.2 Vser=-0.3 oneway", f"{L2} Vh=-0.2 Vser=-0.3 epsilon=0.25", f"{L2} Vh=-0.2 epsilon=-0.25",
     f"{L2} Vh=-0.2 epsilon=-0.25 oneway"],
    ["1", "1", "1", "1"], "-2", "2", "0.01", "level 2 negative Vser with oneway/epsilon, negative epsilon")
D["l2_eps_big_v"] = sweep_v(
    [f"{L2} Vh=-0.2 epsilon=1 Ilimit=5m", f"{L2} Vh=-0.2 epsilon=1m", f"{L2} Vh=-0.2 epsilon=1 Ilimit=5m Vser=0.3"],
    ["1", "1", "1"], "-3", "3", "0.01", "level 2 epsilon wide with a low limit, and narrow")
D["l2_lser_v"] = sweep_v([f"{L2} Vh=-0.2 Lser=1u", f"{L2} Vh=-0.2 rload=50", f"{L2} Vh=-0.2 noiseless"],
                         ["1", "1", "1"], "-1", "1", "0.1", "level 2 with Lser, rload, noiseless")
D["px_vonvoff2_c"] = sweep_c(
    ["Ron=10 Roff=1k Vt=0.2 Vh=0.1 Von=0.7 Voff=0.3", "Ron=10 Roff=1k Voff=0.3", "Ron=10 Roff=1k Von=0.5 Voff=0.5",
     "Ron=10 Roff=1k Von=0.7 Vt=0.2", "Ron=10 Roff=1k Von=0.7 Voff=0.3 Vh=0.1", "Ron=10 Roff=1k Von=0.7 Voff=0.3 Ilimit=12m"],
    ["1"] * 6, "0", "1", "0.005", "SW with Von/Voff mixed with Vt/Vh, sweep Vc")
D["px_noiseless_c"] = sweep_c(["Ron=10 Roff=1k Vt=0.5 noiseless", "Ron=10 Roff=1k Vt=0.5 Vh=-0.2 Lser=0"],
                              ["1", "1"], "0", "1", "0.1", "level 1 noiseless flag, Lser=0")

# ---------------------------------------------------------------- round 3
D["l2_gmin_c"] = sweep_c(
    ["level=2 Vt=0.5 Vh=-0.2", "Vt=0.5 Vh=-0.2 Ron=10"], ["1m", "1m"], "-2", "3", "0.05",
    "level 2 defaults and gmin with gmin = 1e-10 (level 1 default Roff for comparison)").replace(
        ".dc", ".options gmin=1e-10\n.dc")
D["l2_vonvoff_c"] = sweep_c(
    ["level=2 Ron=10 Roff=1Meg Von=0.7 Voff=0.3", "level=2 Ron=10 Roff=1Meg Von=0.3 Voff=0.7",
     "level=2 Ron=10 Roff=1Meg Von=0.7 Voff=0.3 Vt=0.5 Vh=-0.2"],
    ["1", "1", "1"], "-1", "2", "0.01", "level 2 with Von/Voff")
D["px_level15_v"] = sweep_v([f"level=1.5 {H}"], ["1"], "-1", "1", "0.5", "level=1.5 with Vh = 0")
D["px_level0_v"] = sweep_v([f"level=0 {H}"], ["1"], "-1", "1", "0.5", "level=0")

# ---------------------------------------------------------------- W / CSW


def sweep_w(models: list[str], ictl: list[str], lo: str, hi: str, step: str, title: str) -> str:
    """W switches W<k> from node a to ground, controlled by the current of Vs<k> (I<k> into it); V1 swept."""
    s = f"* {title}\nV1 a 0 0\n"
    for k, (m, ic) in enumerate(zip(models, ictl), 1):
        s += f"I{k} 0 x{k} {ic}\nVs{k} x{k} 0 0\nW{k} a 0 Vs{k} M{k}\n.model M{k} CSW({m})\n"
    return s + f".dc V1 {lo} {hi} {step}\n" + OPT + ".end\n"


CH = "Ron=10 Roff=100 It=0.5m Ih=0"
CSM = "Ron=10 Roff=1k It=0.5m Ih=-0.2m"
D["w_ilim_vser_v"] = sweep_w(
    [f"{CH} Ilimit=12m", f"{CH} Ilimit=12m", f"{CH} Vser=0.3", f"{CH} Vser=0.3 Ilimit=12m"],
    ["1m", "0", "1m", "0"], "-2", "2", "0.01", "CSW Ilimit and Vser, hard, sweep V")
D["w_sm_v"] = sweep_w(
    [f"{CSM} Ilimit=12m", f"{CSM} Vser=0.3", f"{CSM} Vser=0.3", f"{CSM} Vser=-0.3 Ilimit=12m"],
    ["0.6m", "0.5m", "1m", "0.5m"], "-2", "2", "0.01", "CSW smooth with Ilimit / Vser, sweep V")
D["w_l2_v"] = sweep_w(
    ["level=2 Ron=10 Roff=1Meg It=0.5m Ih=-0.2m", "level=2 Ron=10 Roff=1Meg It=0.5m Ih=-0.2m Ilimit=12m Vser=0.3",
     "level=2 Ron=10 Roff=1Meg It=0.5m Ih=-0.2m epsilon=0.25", "Ron=10 Roff=1k It=0.5m epsilon=0.25 oneway"],
    ["1m", "1m", "1m", "1m"], "-2", "2", "0.01", "CSW level 2, epsilon, oneway at level 1")

TR_OPT =".options numdgt=15 plotwinsize=0\n"


def tran(model: str, title: str, extra: str = "") -> str:
    """A 2 V sine through 10 ohm into the switch with 1 uF across it; triangle control 0 -> 1 -> 0."""
    return (
        f"* {title}\nV1 s 0 SIN(0 2 1k)\nR1 s a 10\nC1 a 0 1u\nS1 a 0 c 0 M\n"
        "Vc c 0 PWL(0 0 1m 1 2m 0)\n" + f".model M SW({model})\n" + extra
        + ".tran 0 2m 0 2u\n.save V(a) V(c) I(S1)\n" + TR_OPT + ".end\n"
    )


D["tr_hyst_ilim_vser"] = tran("Ron=10 Roff=1k Vt=0.5 Vh=0.1 Ilimit=50m Vser=0.3", "hysteresis, Ilimit, Vser, transient")
D["tr_hard_ilim"] = tran("Ron=1 Roff=1k Vt=0.5 Ilimit=50m", "sharp switch, Ilimit, transient")
D["tr_sm_vser_ilim"] = tran("Ron=10 Roff=1k Vt=0.5 Vh=-0.2 Ilimit=50m Vser=0.3", "smooth, Vser one-way, Ilimit, transient")
D["tr_l2"] = tran("level=2 Ron=1 Roff=1Meg Vt=0.5 Vh=-0.1 Ilimit=50m", "level 2, transient")
D["tr_l2_hyst"] = tran("level=2 Ron=1 Roff=1Meg Vt=0.5 Vh=0.1 Ilimit=50m", "level 2 with Vh > 0 (hysteresis?), transient")
D["tr_l2_eps_vser"] = tran("level=2 Ron=1 Roff=1Meg Vt=0.5 Vh=-0.1 Ilimit=50m epsilon=0.2 Vser=0.3",
                           "level 2 epsilon + Vser, transient")
D["tr_hard_ilim_rt6"] = tran("Ron=1 Roff=1k Vt=0.5 Ilimit=50m", "sharp switch, Ilimit, reltol 1e-6",
                             ".options reltol=1e-6\n")
D["tr_hard_plain"] =tran("Ron=1 Roff=1k Vt=0.5", "sharp switch without Ilimit (reference for tr_hard_ilim)")
D["tr_hyst_plain"] = tran("Ron=10 Roff=1k Vt=0.5 Vh=0.1", "hysteresis without Ilimit/Vser (reference)")
D["tr_ilim_ramp"] = (
    "* Ilimit in a transient: voltage ramp straight across on/off switches (no dynamics)\n"
    "V1 a 0 PWL(0 -2 1m 2 2m -2)\nV2 b 0 PWL(0 -2 1m 2 2m -2)\nV3 d 0 PWL(0 -2 1m 2 2m -2)\n"
    "Vc1 c1 0 1\nVc2 c2 0 0\nS1 a 0 c1 0 M1\nS2 b 0 c2 0 M2\nS3 d 0 c1 0 M3\n"
    ".model M1 SW(Ron=1 Roff=1k Vt=0.5 Ilimit=50m)\n.model M2 SW(Ron=1 Roff=10 Vt=0.5 Ilimit=50m)\n"
    ".model M3 SW(Ron=1 Roff=1k Vt=0.5 Vh=-0.2 Ilimit=50m Vser=0.3)\n"
    ".tran 0 2m 0 2u\n.save V(a) I(S1) I(S2) I(S3) I(V1) I(V2) I(V3)\n" + TR_OPT + ".end\n")
D["tr_lser"] =tran("Ron=10 Roff=1k Vt=0.5 Lser=100u", "Lser, transient")
D["tr_vser_zero"] = (
    "* Vser switch, every independent source zero at t = 0\nV1 s 0 PULSE(0 1 1u 1u 1u 5u 10u)\nR1 s a 100\n"
    "S1 a 0 s 0 M\n.model M SW(Ron=10 Roff=1k Vt=-0.5 Vser=0.3)\n.tran 0 20u 0 0.1u\n.save V(a) I(S1)\n"
    + TR_OPT + ".end\n")

# ---------------------------------------------------------------- operating points
D["op_vser_zero_off"] = (
    "* hard switch Vser, off, V = 0 with a nonzero control source\nVc c 0 -1\nV1 a 0 0\nS1 a 0 c 0 S\n"
    ".model S SW(Ron=10 Roff=1k Vt=0.5 Vh=0 Vser=0.3)\n.op\n" + OPT + ".end\n")
D["op_vser_allzero"] = (
    "* hard switch Vser, on (Vt below 0), all sources zero\nVc c 0 0\nV1 a 0 0\nS1 a 0 c 0 S\n"
    ".model S SW(Ron=10 Roff=1k Vt=-0.5 Vh=0 Vser=0.3)\n.op\n" + OPT + ".end\n")


def main() -> None:
    # Overwrite only the decks generated here, never other files in the folder.
    # A deck dropped from D is deleted by hand.
    for name, text in D.items():
        (HERE / f"{name}.net").write_bytes(text.encode("latin-1"))
    print(f"{len(D)} decks")


if __name__ == "__main__":
    main()
