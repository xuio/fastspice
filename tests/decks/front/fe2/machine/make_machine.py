#!/usr/bin/env python3
"""Probe decks for LTspice `.machine` state machines.

One deck per question. Run with `python3 make_machine.py` (writes `*.net` next to this file),
then capture LTspice 17.2.4:

  python3 scripts/ltspice_capture.py tests/decks/front/fe2/machine tests/fixtures/ltspice/front/fe2/machine

`engine/` holds fastspice-only decks (LTspice never finishes them; no fixtures).
Synthetic decks only.
"""
from pathlib import Path

D = Path(__file__).resolve().parent
RAMP = "V1 in 0 PWL(0 0 1m 1 2m 0)\n"
TRAN = ".tran 2m\n.options plotwinsize=0\n.end\n"


def M(states, rules, outs, hdr=".machine"):
    s = hdr + "\n"
    s += "".join(".state %s %s\n" % x for x in states)
    s += "".join(".rule %s\n" % r for r in rules)
    s += "".join(".output %s\n" % o for o in outs)
    return s + ".endmachine\n"


def R(n, r="1k"):
    return "".join("R%d o%d 0 %s\n" % (k, k, r) for k in range(1, n + 1))


S2 = [("s0", 0), ("s1", 1)]
S3 = [("s0", 0), ("s1", 1), ("s2", 2)]
S4 = [("s0", 0), ("s1", 1), ("s2", 2), ("s3", 3)]
HYST = ["s0 s1 V(in) > .5", "s1 s0 V(in) < .3"]
decks = {}

# --- basics, output drive ---------------------------------------------------------------------
decks["m01_basic"] = "* m01 two states with hysteresis, output state into 1k\n" + RAMP + R(1) + \
    M(S2, HYST, ["(o1) state"]) + TRAN
decks["m02_loads"] = "* m02 output drive: 1 ohm, 1k pull-up, 1meg, 1 ohm pull-up\n" + RAMP + \
    "V5 vp 0 5\nR1 o1 0 1\nR2 o2 vp 1k\nR3 o3 0 1meg\nR4 o4 vp 1\n" + \
    M(S2, HYST, ["(o1) state", "(o2) state", "(o3) state", "(o4) state"]) + TRAN
decks["m03_sum"] = "* m03 two outputs on one node, two machines on one node\n" + RAMP + R(3) + \
    M([("s1", 3), ("s0", 0)], ["s0 s1 V(in) > .5", "s1 s0 V(in) < .3"],
      ["(o1) state", "(o1) state+10", "(o3) state"]) + \
    M([("a0", 0), ("a1", 1)], ["a0 a1 V(in) > .5", "a1 a0 V(in) < .3"], ["(o2) state"]) + \
    M([("b0", 100), ("b1", 200)], ["b0 b1 V(in) > .5", "b1 b0 V(in) < .3"], ["(o2) state"]) + TRAN
decks["m09_pair"] = "* m09 output node pairs\n" + RAMP + "V2 b 0 2\nR1 a b 1k\nR2 c 0 1k\nR3 c d 1k\nV3 d 0 0\n" + \
    M(S2, HYST, ["(a,b) state", "(0,c) 1"]) + TRAN
decks["m10_hiz"] = "* m10 1G load, capacitor only, RC load\n" + RAMP + "R1 o1 0 1G\nC2 o2 0 1u\nR3 o3 0 1k\nC3 o3 0 1u\n" + \
    M([("s0", 1), ("s1", 2)], HYST, ["(o1) state", "(o2) state", "(o3) state"]) + TRAN
vals = ["3", "7", "0.1", "1e-3", "123.456", "-2.5"]
decks["m21_scale"] = "* m21 output scale (double raw)\n" + RAMP + R(6) + \
    "".join("R%d p%d 0 1\n" % (k + 10, k) for k in range(1, 7)) + \
    M([("s0", 0)], [], ["(o%d) %s" % (k + 1, v) for k, v in enumerate(vals)] +
      ["(p%d) %s" % (k + 1, v) for k, v in enumerate(vals)]) + \
    ".tran 1m\n.options plotwinsize=0 numdgt=15\n.end\n"

# --- initial state, OP, analyses -----------------------------------------------------------------
decks["m04_init"] = "* m04 initial state and the t=0 evaluation\n" + RAMP + R(6) + \
    M([("x", 5), ("y", 7)], ["x y V(in) > .5"], ["(o1) state"]) + \
    M([("y", 7), ("x", 5)], ["x y V(in) > .5"], ["(o2) state"]) + \
    M([("p", 2), ("q", 3)], [], ["(o3) state"]) + \
    M([("p", 2), ("q", 3)], ["* q V(in) < .5"], ["(o4) state"]) + \
    M([("p", 2), ("q", 3), ("r", 4)], ["p q V(in) < .5", "q r V(in) < .5"], ["(o5) state"]) + \
    M([("z", 0), ("w", 9)], ["z w V(in) < .5"], ["(o6) state"]) + TRAN
decks["m05_op"] = "* m05 .op: outputs are 0\nV1 in 0 1\nR1 o1 0 1k\nR2 o2 0 1k\n" + \
    M([("x", 5), ("y", 7)], ["x y V(in) > .5"], ["(o1) state"]) + \
    M([("x", 5), ("y", 7)], [], ["(o2) state+V(in)"]) + ".op\n.end\n"
decks["m18_uic"] = "* m18 uic\n" + RAMP + R(2) + \
    M([("x", 5), ("y", 7)], ["x y V(in) > .5"], ["(o1) state"]) + \
    M([("p", 2), ("q", 3)], ["* q V(in) < .5"], ["(o2) state"]) + ".tran 0 2m 0 uic\n.options plotwinsize=0\n.end\n"
decks["m19_step"] = "* m19 .step of a parameter in a rule and an output\n.param th=.5\n.step param th list .4 .6\n" + RAMP + R(1) + \
    M(S2, ["s0 s1 V(in) > {th}", "s1 s0 V(in) < .3"], ["(o1) state*{th}"]) + \
    ".meas tran tup when V(o1)=0.1 rise=1\n" + TRAN
decks["m22_dc"] = "* m22 .dc: outputs are 0\nV1 in 0 0\n" + R(2) + \
    M([("s0", 1), ("s1", 2)], ["s0 s1 V(in) > .5"], ["(o1) state", "(o2) V(in)"]) + ".dc V1 0 1 0.25\n.end\n"
decks["m23_ac"] = "* m23 .ac: no small-signal contribution\nV1 in 0 0 ac 1\nR9 in o1 1k\n" + R(1) + \
    M([("s0", 1), ("s1", 2)], ["s0 s1 V(in) > .5"], ["(o1) state+V(in)"]) + ".ac dec 1 1k 10k\n.end\n"
decks["m24_opstart"] = "* m24 first point after the OP\nV1 in 0 0.7\n" + R(2) + \
    M([("s0", 1), ("s1", 2)], ["s0 s1 V(in) > .5"], ["(o1) state", "(o2) V(in)*V(o1)"]) + \
    ".tran 1u\n.options plotwinsize=0 numdgt=15\n.end\n"

# --- rule evaluation -----------------------------------------------------------------------------
decks["m06_prio"] = "* m06 rule priority\n" + RAMP + R(4) + \
    M(S3, ["s0 s1 V(in) > .5", "s0 s2 V(in) > .5"], ["(o1) state"]) + \
    M(S3, ["s0 s2 V(in) > .5", "s0 s1 V(in) > .5"], ["(o2) state"]) + \
    M(S3, ["s0 s1 V(in) > .5", "* s2 V(in) > .5"], ["(o3) state"]) + \
    M(S3, ["* s2 V(in) > .5", "s0 s1 V(in) > .5"], ["(o4) state"]) + TRAN
decks["m07_chain"] = "* m07 chained transitions: one per point\n" + RAMP + R(1) + \
    M(S4, ["s0 s1 V(in) > .5", "s1 s2 V(in) > .5", "s2 s3 V(in) > .5"], ["(o1) state"]) + TRAN
decks["m11_star_self"] = "* m11 a true * rule into the current state blocks the others\n" + RAMP + R(1) + \
    M(S4, ["* s1 V(in) > .5", "s1 s2 V(in) > .7"], ["(o1) state"]) + TRAN
decks["m12_star_order"] = "* m12 two * rules\n" + RAMP + R(2) + \
    M(S4, ["* s1 V(in) > .5", "* s2 V(in) > .5"], ["(o1) state"]) + \
    M(S4, ["* s2 V(in) > .5", "* s1 V(in) > .5"], ["(o2) state"]) + TRAN
decks["m15_samevalue"] = "* m15 transitions between states of equal value\n" + RAMP + R(1) + \
    M([("a", 0), ("b", 0), ("c", 1)], ["a b V(in) > .5", "b c V(in) > .8"], ["(o1) state"]) + TRAN
decks["m16_currents"] = "* m16 I() and V(a,b) in conditions and outputs\n" + RAMP + \
    "V2 x 0 PWL(0 0 2m 2)\nRx x y 1k\nV3 y 0 0.5\n" + R(2) + \
    M(S3, ["s0 s1 I(Rx) > .5m", "s1 s2 V(x,y) > 1.2"], ["(o1) state", "(o2) I(Rx)*1k"]) + TRAN
decks["m29_selfrule"] = "* m29 an explicit self rule blocks the later ones\n" + RAMP + R(1) + \
    M(S3, ["s0 s1 V(in) > .5", "s1 s1 V(in) > .6", "s1 s2 V(in) > .7"], ["(o1) state"]) + TRAN
decks["m30_time"] = "* m30 time and state in rules, time in an output\n" + RAMP + R(2) + \
    M(S3, ["s0 s1 time > .3m", "s1 s2 state > .5 & V(in) > .6"], ["(o1) state", "(o2) time*1k"]) + TRAN
decks["m31_truth"] = "* m31 truth of plain values in rules\n" + RAMP + R(3) + \
    M(S2, ["s0 s1 V(in)"], ["(o1) state"]) + \
    M(S2, ["s0 s1 V(in)*1.25"], ["(o2) state"]) + \
    M(S2, ["s0 s1 buf(V(in)*2)"], ["(o3) state"]) + TRAN

# --- outputs ---------------------------------------------------------------------------------------
decks["m08_analog"] = "* m08 analog outputs are evaluated at accepted points\n" + RAMP + R(4) + \
    M(S2, HYST, ["(o1) V(in)*2", "(o2) if(state==1, V(in), 0)", "(o3) state*V(in)", "(o4) 3"]) + TRAN
decks["m25_outdisc"] = "* m25 an output discontinuity without a state change\n" + RAMP + R(1) + \
    M([("s0", 0)], [], ["(o1) V(in) > .5"]) + TRAN
decks["m27_nostates"] = "* m27 a machine without states\n" + RAMP + R(1) + M([], [], ["(o1) V(in)"]) + TRAN

# --- step control (tripdt and the default resolution) --------------------------------------------
for k, hdr in [("m13a_pos1u", ".machine 1u"), ("m13b_tripdt1u", ".machine tripdt=1u"),
               ("m13c_pos10n", ".machine 10n"), ("m13d_pos100f", ".machine 1e-13")]:
    decks[k] = "* %s time argument %s\n" % (k, hdr) + RAMP + R(1) + M(S2, HYST, ["(o1) state"], hdr) + TRAN
for k, ts in [("t1", 2e-6), ("t2", 2e-4), ("t3", 2e-2), ("t4", 2e-1), ("t5", 2.0), ("t6", 20.0)]:
    decks["m20" + k] = "* m20%s default resolution at tstop %g\nV1 in 0 PWL(0 0 %g 1 %g 0)\n" % (k, ts, ts / 2, ts) + \
        R(1) + M(S2, HYST, ["(o1) state"]) + ".tran %g\n.options plotwinsize=0\n.end\n" % ts
decks["m20s1"] = "* m20s1 steep input\nV1 in 0 PWL(0 0 0.1m 1 2m 1)\n" + R(1) + M(S2, HYST, ["(o1) state"]) + TRAN
decks["m20s2"] = "* m20s2 with tmax\n" + RAMP + R(1) + M(S2, HYST, ["(o1) state"]) + ".tran 0 2m 0 10u\n.options plotwinsize=0\n.end\n"

# --- structure and corpus forms --------------------------------------------------------------------
decks["m17_subckt"] = "* m17 machines in subcircuits\n" + RAMP + "X1 in o1 0 sub1\nX2 in o2 0 sub1\nRb o2 0 1k\n" + \
    ".subckt sub1 i o g\nR1 o g 1k\n" + \
    M(S2, ["s0 s1 V(i,g) > .5", "s1 s0 V(i) < .3"], ["(o) state"]) + ".ends\n" + TRAN
decks["m32_forms"] = """* m32 forms seen in vendor models
.param th=0.5 tv=3
""" + RAMP + "X1 in 0 o1 o2 o3 o4 o5 o6 o7 o8 fsub\n" + R(8) + """.subckt fsub i g p1 p2 p3 p4 p5 p6 p7 p8
.machine tripdt={th*1u}
.state s0 {tv-3} ; zero
.state s1 1
.state S2 {tv}
.rule s0 s1 (V(i,g) > .5)
.rule s1 s2 V(i) > .7 & V(i) < .8
.rule * S0 V(i) < .3
.output (p1) Table(state, 0,0, 1,10, 3,-5)
.output (p2, g) if(state==1, V(i), 0)
.output (p3) STATE<>0
.output (p4) !state
.output (p5) (state > .5) & (state < 1.5)
.output (p6) {tv}*state
.output (p7) state == 3 | V(i) > .9
.output (p8,g) buf(V(i)*2)*inv(state)
.endmachine
.ends
""" + TRAN
decks["m33_osc"] = """* m33 relaxation oscillator: output current into C, comparisons in the rules
C1 c 0 1u
R1 c 0 100k
.machine
.state up 1
.state dn -1
.rule up dn V(c) > 0.8
.rule dn up V(c) < 0.2
.output (c) state
.endmachine
.tran 10m
.options plotwinsize=0
.end
"""
decks["m34_rpar"] = """* m34 corpus-style load: C with Rpar, an A-device reading the output
""" + RAMP + """C1 o1 0 1p Rpar=1k
A1 o1 0 0 0 0 0 q 0 BUF
R2 q 0 1k
.machine 2n
.state LOW 0
.state HIGH 1
.rule * LOW V(in) < 0.3
.rule LOW HIGH V(in) > 0.6
.output (o1) STATE
.endmachine
""" + TRAN

decks["m35_tilde"] = "* m35 ~ in an output (vendor form ~(state & V(x)))\n" + RAMP + R(2) + \
    M(S2, HYST, ["(o1) ~(state & V(in))", "(o2) ~state"]) + TRAN

# --- refusals (LTspice's verdict) ----------------------------------------------------------------
decks["m26_unknown_state"] = "* m26 unknown state name in a rule (LTspice: fatal)\n" + RAMP + R(1) + \
    M(S2, ["s0 s9 V(in) > .5"], ["(o1) state"]) + TRAN
decks["m28_dup_state"] = "* m28 duplicate state name (declined)\n" + RAMP + R(1) + \
    M([("s0", 0), ("s1", 1), ("s1", 2)], ["s0 s1 V(in) > .5"], ["(o1) state"]) + TRAN

# fastspice-only (LTspice crawls at its time resolution forever)
engine = {
    "x_chatter": "* x_chatter a machine toggling at every point (chatter guard)\n" + RAMP + R(1) +
    M(S2, ["s0 s1 V(in) > .5", "s1 s0 V(in) > .5"], ["(o1) state"]) + TRAN,
}

for k, v in decks.items():
    (D / (k + ".net")).write_text(v)
(D / "engine").mkdir(exist_ok=True)
for k, v in engine.items():
    (D / "engine" / (k + ".net")).write_text(v)
print(len(decks), "decks,", len(engine), "engine decks")
