#!/usr/bin/env python3
"""Write the probe decks LTspice 17.2.4 semantics of the stateful B-source
functions `ddt()`, `sdt()`/`idt()`, `delay()`, `absdelay()` (M2, 4.6). One deck per
question; every deck keeps all points in double precision (`plotwinsize=0 numdgt=15`), so the
raw time points and values can be compared with closed forms and with integration rules applied
to LTspice's own time points. All content is synthetic.

  python3 tests/decks/front/fe2/sdt/make_sdt.py
  local-lt.sh 'python3 scripts/ltspice_capture.py tests/decks/front/fe2/sdt tests/fixtures/ltspice/front/fe2/sdt'

Groups:
- idt_*/sdt_*: integral: forms (1-3 arguments), OP value, integration rule, reset;
- ddt_*: derivative: OP value, rule, discontinuous input;
- dl_*/adl_*: delay()/absdelay(): pre-delay value, interpolation, breakpoints, step cap, td forms;
- lte_*: do the states limit the time step (LTE)? (point counts against a reference deck);
- gr_*: the same under `method=gear`;
- use_*: E/G VALUE=, nesting, if(), several calls, subcircuits, .step.
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent
OPT = ".options plotwinsize=0 numdgt=15\n"

D: dict[str, str] = {}


def deck(name: str, title: str, body: str, tran: str = ".tran 1m", extra: str = "") -> None:
    D[name] = f"* {title}\n{body}{tran}\n{extra}{OPT}.end\n"


# ---------------------------------------------------------------- idt / sdt
deck("idt_one", "idt(1): ramp; OP value", "B1 y 0 V=idt(1)\nR1 y 0 1k\n")
deck("idt_t2", "idt(time^2) with time inside the expression: rule vs t^3/3",
     "B1 y 0 V=1e9*idt(time*time)\nR1 y 0 1k\n")
deck("idt_node_t2", "idt(V(a)) with V(a) = time^2 from a B source (Newton unknown)",
     "B2 a 0 V=1e6*time*time\nR2 a 0 1k\nB1 y 0 V=1e3*idt(V(a))\nR1 y 0 1k\n")
deck("idt_sin", "idt(sin) through a node",
     "B2 a 0 V=sin(2*pi*1k*time)\nR2 a 0 1k\nB1 y 0 V=1e3*idt(V(a))\nR1 y 0 1k\n")
deck("idt_ic", "idt(1, 0.5): ic as OP value", "B1 y 0 V=idt(1, 0.5)\nR1 y 0 1k\n")
deck("idt_ic_node", "idt(1, V(c)): ic from a node", "V2 c 0 0.25\nB1 y 0 V=idt(1, V(c))\nR1 y 0 1k\n")
deck("idt_rst", "idt(1e3, 0.2, V(r)): reset by a pulse (high 0.3m..0.4m)",
     "V2 r 0 PULSE(0 1 0.3m 1n 1n 0.1m)\nB1 y 0 V=idt(1e3, 0.2, V(r))\nR1 y 0 1k\n")
deck("idt_rst_lvl", "reset threshold: V(r) ramps 0..1 over 1 ms; where does the reset start?",
     "V2 r 0 PWL(0 0 1m 1)\nB1 y 0 V=idt(1e3, 0.2, V(r))\nR1 y 0 1k\n")
deck("idt_rst_op", "reset true at the OP", "V2 r 0 PULSE(1 0 0.3m 1n 1n 1)\nB1 y 0 V=idt(1e3, 0.2, V(r))\nR1 y 0 1k\n")
deck("sdt_one", "sdt(1)", "B1 y 0 V=sdt(1)\nR1 y 0 1k\n")
deck("sdt_ic", "sdt(1, 0.5)", "B1 y 0 V=sdt(1, 0.5)\nR1 y 0 1k\n")
deck("sdt_rst", "sdt(1e3, 0.2, V(r))", "V2 r 0 PULSE(0 1 0.3m 1n 1n 0.1m)\nB1 y 0 V=sdt(1e3, 0.2, V(r))\nR1 y 0 1k\n")
deck("idt_op", "idt at .op", "B1 y 0 V=idt(1, 0.5)\nR1 y 0 1k\nB2 z 0 V=idt(V(y))\nR2 z 0 1k\n", tran=".op")
deck("idt_step", "idt(V(a)) of a step: trap vs BE at the corner",
     "V2 a 0 PULSE(0 1 0.3m 1u 1u 1)\nB1 y 0 V=1e3*idt(V(a))\nR1 y 0 1k\n")

# ---------------------------------------------------------------- ddt
deck("ddt_t2", "ddt(time^2)", "B1 y 0 V=1e-3*ddt(1e6*time*time)\nR1 y 0 1k\n")
deck("ddt_t3", "ddt(time^3)", "B1 y 0 V=ddt(1e9*time*time*time)\nR1 y 0 1k\n")
deck("ddt_node_t3", "ddt(V(a)), V(a) = time^3",
     "B2 a 0 V=1e9*time*time*time\nR2 a 0 1k\nB1 y 0 V=1e-3*ddt(V(a))\nR1 y 0 1k\n")
deck("ddt_sin", "ddt(V(a)) of a sine", "B2 a 0 V=sin(2*pi*1k*time)\nR2 a 0 1k\nB1 y 0 V=1e-3*ddt(V(a))\nR1 y 0 1k\n")
deck("ddt_step", "ddt of a step (1 us edge)", "V2 a 0 PULSE(0 1 0.3m 1u 1u 1)\nB1 y 0 V=1e-6*ddt(V(a))\nR1 y 0 1k\n")
deck("ddt_op", "ddt at the OP", "V2 a 0 2\nB1 y 0 V=1+ddt(V(a))\nR1 y 0 1k\nB2 z 0 V=1+ddt(time)\nR2 z 0 1k\n", tran=".op")
deck("ddt_time", "ddt(time) = 1", "B1 y 0 V=ddt(time)\nR1 y 0 1k\n")

# ---------------------------------------------------------------- delay / absdelay
COS = "B2 a 0 V=cos(2*pi*1k*time)\nR2 a 0 1k\n"
deck("dl_cos", "delay(V(a), 0.1m): pre-delay value and interpolation", COS + "B1 y 0 V=delay(V(a), 0.1m)\nR1 y 0 1k\n")
deck("adl_cos", "absdelay(V(a), 0.1m)", COS + "B1 y 0 V=absdelay(V(a), 0.1m)\nR1 y 0 1k\n")
deck("dl_ramp", "delay of a ramp 1+1e3*t (linear interpolation exact)",
     "B2 a 0 V=1+1e3*time\nR2 a 0 1k\nB1 y 0 V=delay(V(a), 0.1m)\nR1 y 0 1k\n")
deck("dl_pwl", "delay of a PWL corner at 0.3m: a point at 0.4m?",
     "V2 a 0 PWL(0 0 0.3m 1 0.6m 0)\nB1 y 0 V=delay(V(a), 0.1m)\nR1 y 0 1k\n")
deck("dl_pwl_ref", "reference: the PWL alone", "V2 a 0 PWL(0 0 0.3m 1 0.6m 0)\nR2 a 0 1k\n")
deck("dl_small", "delay 1u with maxstep 10u: step capped at td?",
     COS + "B1 y 0 V=delay(V(a), 1u)\nR1 y 0 1k\n", tran=".tran 0 1m 0 10u")
deck("dl_small_ref", "reference for dl_small without delay", COS + "B1 y 0 V=V(a)\nR1 y 0 1k\n", tran=".tran 0 1m 0 10u")
deck("dl_var", "variable td: delay(V(a), V(td)), td ramps 0.1m..0.2m",
     COS + "V3 td 0 PWL(0 0.1m 1m 0.2m)\nB1 y 0 V=delay(V(a), V(td))\nR1 y 0 1k\n")
deck("dl_varc", "td from a constant node: delay(V(a), V(td))",
     COS + "V3 td 0 0.1m\nB1 y 0 V=delay(V(a), V(td))\nR1 y 0 1k\n")
deck("dl_tmax", "delay(V(a), 0.1m, 0.2m)", COS + "B1 y 0 V=delay(V(a), 0.1m, 0.2m)\nR1 y 0 1k\n")
deck("dl_zero", "delay(V(a), 0)", COS + "B1 y 0 V=delay(V(a), 0)\nR1 y 0 1k\n")
deck("dl_neg", "delay(V(a), -0.1m)", COS + "B1 y 0 V=delay(V(a), -0.1m)\nR1 y 0 1k\n")
deck("dl_op", "delay at .op", "V2 a 0 2\nB1 y 0 V=delay(V(a), 0.1m)\nR1 y 0 1k\n", tran=".op")
deck("dl_step", "delay of a step: edge shape", "V2 a 0 PULSE(0 1 0.3m 1u 1u 1)\nB1 y 0 V=delay(V(a), 0.1m)\nR1 y 0 1k\n")

# ---------------------------------------------------------------- LTE participation
SIN = "B2 a 0 V=sin(2*pi*1k*time)\nR2 a 0 1k\n"
deck("lte_ref", "reference: B sine only", SIN)
deck("lte_idt", "B sine + idt of it", SIN + "B1 y 0 V=idt(V(a))\nR1 y 0 1k\n")
deck("lte_ddt", "B sine + ddt of it", SIN + "B1 y 0 V=ddt(V(a))\nR1 y 0 1k\n")
deck("lte_dl", "B sine + delay of it", SIN + "B1 y 0 V=delay(V(a), 0.1m)\nR1 y 0 1k\n")
deck("lte_idt_t3", "idt(time^2) alone: t^3/3 has a trap LTE", "B1 y 0 V=1e9*idt(time*time)\nR1 y 0 1k\n")
deck("lte_t3_ref", "reference: 1e9*time^3/3 directly", "B1 y 0 V=1e9*time*time*time/3\nR1 y 0 1k\n")

# ---------------------------------------------------------------- gear
GEAR = ".options method=gear\n"
deck("gr_idt_t2", "gear: idt(time^2)", "B1 y 0 V=1e9*idt(time*time)\nR1 y 0 1k\n", extra=GEAR)
deck("gr_ddt_t3", "gear: ddt(time^3)", "B1 y 0 V=ddt(1e9*time*time*time)\nR1 y 0 1k\n", extra=GEAR)
deck("gr_ddt_step", "gear: ddt of a step", "V2 a 0 PULSE(0 1 0.3m 1u 1u 1)\nB1 y 0 V=1e-6*ddt(V(a))\nR1 y 0 1k\n", extra=GEAR)

# ---------------------------------------------------------------- uses
deck("use_e", "E VALUE={idt(V(a))}", SIN + "E1 y 0 VALUE={1e3*idt(V(a))}\nR1 y 0 1k\n")
deck("use_g", "G VALUE={ddt(V(a))}", SIN + "G1 0 y VALUE={1e-3*ddt(V(a))}\nR1 y 0 1k\n")
deck("use_nest", "ddt(idt(x)) and idt(ddt(x))", SIN + "B1 y 0 V=ddt(idt(V(a)))\nR1 y 0 1k\nB3 z 0 V=idt(ddt(V(a)))\nR3 z 0 1k\n")
deck("use_if", "idt inside if(): integrates while not selected?",
     "V2 s 0 PULSE(0 1 0.3m 1n 1n 0.3m)\nB1 y 0 V=if(V(s)>0.5, idt(1e3), -1)\nR1 y 0 1k\n")
deck("use_multi", "several calls in one source", SIN + "B1 y 0 V=1e3*idt(V(a))+1e-3*ddt(V(a))+delay(V(a),0.1m)\nR1 y 0 1k\n")
deck("use_sub", "idt inside a subcircuit, two instances",
     SIN + ".subckt integ in out k=1\nB1 out 0 V={k}*idt(V(in))\nR1 out 0 1k\n.ends\nX1 a y integ k=1e3\nX2 a z integ k=2e3\n")
deck("use_step", ".step over the integrand gain", "B1 y 0 V=idt({k})\nR1 y 0 1k\n.step param k list 1 2\n")
deck("use_i", "B I= with idt: current into a resistor", SIN + "B1 0 y I=1e-3*idt(V(a))\nR1 y 0 1k\n")


# ---------------------------------------------------------------- round 2: the one-step lag
# idt_one/idt_ic report the integral up to the previous point on some rows ("lag"). Is it a
# Newton artifact (linear decks converge without re-evaluating the source)?
DIODE = "V9 d 0 SINE(0 1 3k)\nD9 d e dd\n.model dd D\nR9 e 0 1k\n"
deck("lag_ic_diode", "idt(1, 0.5) next to a decoupled diode (Newton iterates every step)",
     DIODE + "B1 y 0 V=idt(1, 0.5)\nR1 y 0 1k\n")
deck("lag_one_diode", "idt(1) next to a decoupled diode", DIODE + "B1 y 0 V=idt(1)\nR1 y 0 1k\n")
deck("lag_ic_tight", "idt(1, 0.5) with tight tolerances",
     "B1 y 0 V=idt(1, 0.5)\nR1 y 0 1k\n", extra=".options reltol=1e-6 vntol=1e-12 abstol=1e-15\n")
deck("lag_ic_time", "idt(1+0*time, 0.5)", "B1 y 0 V=idt(1+0*time, 0.5)\nR1 y 0 1k\n")
deck("lag_ic_node", "idt(V(one), 0.5), V(one) = 1 from a source", "V2 one 0 1\nB1 y 0 V=idt(V(one), 0.5)\nR1 y 0 1k\n")
deck("lag_self", "implicit: y = idt(1e4*(1 - V(y))) (y' = 1e4 (1 - y))", "B1 y 0 V=idt(1e4*(1-V(y)))\nR1 y 0 1k\n")
deck("lag_self_diode", "implicit idt next to a diode", DIODE + "B1 y 0 V=idt(1e4*(1-V(y)))\nR1 y 0 1k\n")
deck("lag_ddt_self", "implicit ddt: y = 1 - 1e-4*ddt(V(y))", "B1 y 0 V=1-1e-4*ddt(V(y))\nR1 y 0 1k\n")
deck("lag_big", "idt(1e6)", "B1 y 0 V=idt(1e6)\nR1 y 0 1k\n")
deck("lag_sin_diode", "idt(sin) through a node next to a diode",
     DIODE + "B2 a 0 V=sin(2*pi*1k*time)\nR2 a 0 1k\nB1 y 0 V=1e3*idt(V(a))\nR1 y 0 1k\n")
deck("use_if_per", "idt in if() with a periodic select: hold or integrate the gap?",
     "V2 s 0 PULSE(0 1 0.2m 1n 1n 0.2m 0.4m)\nB1 y 0 V=if(V(s)>0.5, idt(1e3), -1)\nR1 y 0 1k\n")
deck("use_if_ddt", "ddt in if() with a periodic select: history across the gap?",
     "V2 s 0 PULSE(0 1 0.2m 1n 1n 0.2m 0.4m)\nB2 a 0 V=1e3*time\nR2 a 0 1k\nB1 y 0 V=if(V(s)>0.5, ddt(V(a)*V(a)), -1)\nR1 y 0 1k\n")


# ---------------------------------------------------------------- round 3: step limits
# With Tmax = tstop nothing but LTE (and device limits) bounds the step: do idt/ddt states take
# part in the LTE, and how does delay() cap the step (dl_small: h = td/20)?
COSB = "B2 a 0 V=cos(2*pi*1k*time)\nR2 a 0 1k\n"
BIG = ".tran 0 1m 0 1m"
deck("lteh_ref", "no limit: B cosine only", COSB, tran=BIG)
deck("lteh_idt", "idt of the cosine", COSB + "B1 y 0 V=idt(V(a))\nR1 y 0 1k\n", tran=BIG)
deck("lteh_ddt", "ddt of the cosine", COSB + "B1 y 0 V=ddt(V(a))\nR1 y 0 1k\n", tran=BIG)
deck("lteh_cap", "reference: a capacitor driven by the cosine", COSB + "R1 a y 1k\nC1 y 0 100n\n", tran=BIG)
for td in ("10u", "33u", "100u"):
    deck(f"dlh_{td}", f"delay(V(a), {td}) step cap", COSB + f"B1 y 0 V=delay(V(a), {td})\nR1 y 0 1k\n", tran=BIG)
deck("dlh_abs", "absdelay(V(a), 10u) step cap", COSB + "B1 y 0 V=absdelay(V(a), 10u)\nR1 y 0 1k\n", tran=BIG)
deck("dlh_tmax", "delay(V(a), 10u, 1m): third argument and the cap", COSB + "B1 y 0 V=delay(V(a), 10u, 1m)\nR1 y 0 1k\n", tran=BIG)
deck("dlh_var", "variable td 10u from a source node", COSB + "V3 td 0 10u\nB1 y 0 V=delay(V(a), V(td))\nR1 y 0 1k\n", tran=BIG)
deck("dlh_varr", "variable td ramping 10u..40u", COSB + "V3 td 0 PWL(0 10u 1m 40u)\nB1 y 0 V=delay(V(a), V(td))\nR1 y 0 1k\n", tran=BIG)
deck("dlh_vtmax", "variable td with tmax 50u", COSB + "V3 td 0 PWL(0 10u 1m 40u)\nB1 y 0 V=delay(V(a), V(td), 50u)\nR1 y 0 1k\n", tran=BIG)
deck("dlh_two", "two delays 10u and 40u", COSB + "B1 y 0 V=delay(V(a), 10u)+delay(V(a), 40u)\nR1 y 0 1k\n", tran=BIG)
deck("dlh_if", "delay in an if() arm that is never selected",
     COSB + "V3 s 0 0\nB1 y 0 V=if(V(s)>0.5, delay(V(a), 10u), 0)\nR1 y 0 1k\n", tran=BIG)
deck("dlh_pexp", "td from a parameter expression", COSB + ".param tp=5u\nB1 y 0 V=delay(V(a), 2*tp)\nR1 y 0 1k\n", tran=BIG)
deck("dlh_const", "delay of a constant", "B1 y 0 V=delay(1, 10u)\nR1 y 0 1k\n", tran=BIG)
deck("dlh_time", "delay(time, 10u)", "B1 y 0 V=delay(time, 10u)\nR1 y 0 1k\n", tran=BIG)
deck("dlh_e", "E VALUE={delay(V(a), 10u)}", COSB + "E1 y 0 VALUE={delay(V(a), 10u)}\nR1 y 0 1k\n", tran=BIG)

# ddt() limits the step (lteh_ddt: 3300 points vs 27): scaling with amplitude, frequency,
# reltol, the load, and the method
for tag, amp, f in (("a1m", "1m", "1k"), ("a1k", "1k", "1k"), ("f10k", "1", "10k"), ("f100", "1", "100")):
    deck(f"ddth_{tag}", f"ddt of {amp}*cos(2*pi*{f}*time)",
         f"B2 a 0 V={amp}*cos(2*pi*{f}*time)\nR2 a 0 1k\nB1 y 0 V=ddt(V(a))\nR1 y 0 1k\n", tran=BIG)
deck("ddth_out1m", "ddt output scaled by 1m", COSB + "B1 y 0 V=1m*ddt(V(a))\nR1 y 0 1k\n", tran=BIG)
deck("ddth_rt2", "ddt with reltol=1e-2", COSB + "B1 y 0 V=ddt(V(a))\nR1 y 0 1k\n", tran=BIG, extra=".options reltol=1e-2\n")
deck("ddth_rt4", "ddt with reltol=1e-4", COSB + "B1 y 0 V=ddt(V(a))\nR1 y 0 1k\n", tran=BIG, extra=".options reltol=1e-4\n")
deck("ddth_tr5", "ddt with trtol=5", COSB + "B1 y 0 V=ddt(V(a))\nR1 y 0 1k\n", tran=BIG, extra=".options trtol=5\n")
deck("ddth_gear", "ddt with gear", COSB + "B1 y 0 V=ddt(V(a))\nR1 y 0 1k\n", tran=BIG, extra=GEAR)
deck("ddth_time2", "ddt(time*time*1e6): constant second derivative", "B1 y 0 V=ddt(1e6*time*time)\nR1 y 0 1k\n", tran=BIG)
deck("ddth_time", "ddt(time): no curvature", "B1 y 0 V=ddt(time)\nR1 y 0 1k\n", tran=BIG)
deck("ddth_i", "ddt in a B I= source", COSB + "B1 0 y I=ddt(V(a))\nR1 y 0 1k\n", tran=BIG)
deck("ddth_if", "ddt in an unselected if() arm", COSB + "V3 s 0 0\nB1 y 0 V=if(V(s)>0.5, ddt(V(a)), 0)\nR1 y 0 1k\n", tran=BIG)
deck("ddth_cmp", "ddt inside a comparison only", COSB + "B1 y 0 V=ddt(V(a))>1k\nR1 y 0 1k\n", tran=BIG)

# is the step limit of the ddt decks a generic B-source output rule (no ddt at all)?
deck("slew_ramp", "B source V=2e6*time (no ddt)", "B1 y 0 V=2e6*time\nR1 y 0 1k\n", tran=BIG)
deck("slew_cos", "B source V=6283*cos(2*pi*1k*time) (no ddt)", "B1 y 0 V=6283*cos(2*pi*1k*time)\nR1 y 0 1k\n", tran=BIG)
deck("slew_node", "B source V=6283*V(a) of a cosine node (no ddt)", COSB + "B1 y 0 V=6283*V(a)\nR1 y 0 1k\n", tran=BIG)
deck("slew_pwl", "V source PWL ramp to 2000 V", "V1 y 0 PWL(0 0 1m 2000)\nR1 y 0 1k\n", tran=BIG)
deck("slew_ramp_i", "B source I=2e6*time into 1k", "B1 0 y I=2e6*time\nR1 y 0 1k\n", tran=BIG)

# ---------------------------------------------------------------- round 4: delay edge cases
deck("use_if_dl", "delay in if() with a periodic select: history recorded only while selected?",
     "V2 s 0 PULSE(0 1 0.2m 1n 1n 0.2m 0.4m)\n" + COSB + "B1 y 0 V=if(V(s)>0.5, delay(V(a), 50u), -1)\nR1 y 0 1k\n")
deck("dlz_var0", "variable td crossing zero (20u .. -20u)",
     COSB + "V3 td 0 PWL(0 20u 1m -20u)\nB1 y 0 V=delay(V(a), V(td))\nR1 y 0 1k\n")
deck("dlz_tmaxs", "delay(V(a), 100u, 50u): td above the third argument", COSB + "B1 y 0 V=delay(V(a), 100u, 50u)\nR1 y 0 1k\n")
deck("dlz_big", "td beyond tstop: delay(V(a), 2m)", COSB + "B1 y 0 V=delay(V(a), 2m)\nR1 y 0 1k\n")
deck("dlz_negv", "negative td from a node: delay(V(a), -10u*V(one))",
     COSB + "V3 one 0 1\nB1 y 0 V=delay(V(a), -10u*V(one))\nR1 y 0 1k\n")
deck("dlz_zerov", "zero td from a node", COSB + "V3 z 0 0\nB1 y 0 V=delay(V(a), V(z))\nR1 y 0 1k\n")
deck("dlz_selfvar", "td depending on the delayed node itself: delay(V(a), 10u*(2+V(a)))",
     COSB + "B1 y 0 V=delay(V(a), 10u*(2+V(a)))\nR1 y 0 1k\n")
deck("dlz_fb", "delay in a loop: y = 1 - 0.5*delay(V(y), 50u)", "B1 y 0 V=1-0.5*delay(V(y), 50u)\nR1 y 0 1k\n")
deck("dlz_sub", "delay inside a subcircuit (two instances, td parameter)",
     COSB + ".subckt dl in out td=1u\nB1 out 0 V=delay(V(in), {td})\nR1 out 0 1k\n.ends\nX1 a y dl td=50u\nX2 a z dl td=100u\n")
deck("dlz_step", ".step over td", COSB + "B1 y 0 V=delay(V(a), {td})\nR1 y 0 1k\n.step param td list 50u 100u\n")
deck("dlz_g", "G VALUE={delay(...)}", COSB + "G1 0 y VALUE={1m*delay(V(a), 50u)}\nR1 y 0 1k\n")
deck("dlz_pwl", "delay of a pulse train (logic use)",
     "V2 a 0 PULSE(0 1 10u 10n 10n 20u 50u)\nR2 a 0 1k\nB1 y 0 V=delay(V(a), 3u)\nR1 y 0 1k\n", tran=".tran 0 200u")

# ---------------------------------------------------------------- round 5: implicit loops
TIGHT = ".options reltol=1e-6 vntol=1e-12 abstol=1e-15\n"
deck("lag_self_tight", "implicit idt with tight tolerances", "B1 y 0 V=idt(1e4*(1-V(y)))\nR1 y 0 1k\n", extra=TIGHT)
deck("lag_ddt_drv", "implicit ddt, driven: y = V(a) - 1e-4*ddt(V(y)) (RC low-pass, BE)",
     COSB + "B1 y 0 V=V(a)-1e-4*ddt(V(y))\nR1 y 0 1k\n")
deck("lag_ddt_drv_tight", "implicit ddt, driven, tight tolerances",
     COSB + "B1 y 0 V=V(a)-1e-4*ddt(V(y))\nR1 y 0 1k\n", extra=TIGHT)
deck("first_gear", "first steps, no output smoothing (gear), tight: idt(1e3, 0.5) and idt(1e9*time)",
     "B1 y 0 V=idt(1e3, 0.5)\nR1 y 0 1k\nB2 z 0 V=idt(1e9*time)\nR2 z 0 1k\nB3 w 0 V=ddt(1e9*time*time)\nR3 w 0 1k\n",
     extra=GEAR + TIGHT)



def main() -> None:
    for name, text in sorted(D.items()):
        (HERE / f"{name}.net").write_text(text)
    print(f"{len(D)} decks")


if __name__ == "__main__":
    main()
