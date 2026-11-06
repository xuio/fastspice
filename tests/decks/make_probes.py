#!/usr/bin/env python3
"""Write LTspice probe decks for the B-source operator and function set (layer 4):
one deck per operator/function so a syntax LTspice rejects fails only its own deck.
`python3 tests/decks/make_probes.py` rewrites tests/decks/probes/expr/.

Each deck evaluates the expression in a B source on three sine inputs and measures AVG and a
FIND, so the fixtures (tests/fixtures/ltspice/probes/expr/) give LTspice's run-time values.
"""
from pathlib import Path

OPS = {
    "oror": "V(a)||V(b)", "or": "V(a)|V(b)", "xor": "V(a)^V(b)", "andand": "V(a)&&V(b)", "and": "V(a)&V(b)",
    "lt": "V(a)<V(b)", "gt": "V(a)>V(b)", "le": "V(a)<=V(b)", "ge": "V(a)>=V(b)", "eq": "V(a)==V(b)",
    "ne": "V(a)!=V(b)", "add": "V(a)+V(b)", "sub": "V(a)-V(b)", "mul": "V(a)*V(b)", "div": "V(a)/V(b)",
    "pow": "V(a)**V(b)", "neg": "-V(a)", "plus": "+V(a)", "not": "!V(a)", "negpow": "-V(a)**2",
    "powneg": "V(a)**(-V(b))", "notnot": "!(!V(a))", "subneg": "V(a)-(-V(b))", "nested_cmp": "(V(a)<V(b))<V(b)",
    "pi": "pi*V(a)", "time": "time*1k", "e_num": "1e-3*V(a)", "si": "4.7k*V(a)*1m", "plainneg": "-0.5*V(a)",
    "andnot": "V(a)&!V(b)", "xorchain": "V(a)^V(b)^V(a)", "ternary": "V(a)>0.5?V(b):1",
    "powchain": "V(b)**V(b)**0.5", "unary_minus_lit": "V(a)*-2",
    "ne_paren": "-(pi!=V(a))", "ne_fn": "atan(V(a))!=sin(V(b))", "eq_paren": "-(pi==V(a))",
    "ge_paren": "u(V(a))>=V(b)", "le_paren": "(V(a)>V(b))<=V(b)", "ne_cmp": "(V(a)!=V(b))<=V(c)",
}
FUNCS = {
    "abs": "abs(V(a))", "acos": "acos(V(c))", "acosh": "acosh(V(b)+1)", "asin": "asin(V(c))",
    "asinh": "asinh(V(a))", "atan": "atan(V(a))", "atan2": "atan2(V(a),V(b))", "atanh": "atanh(V(c))",
    "buf": "buf(V(a))", "ceil": "ceil(V(a))", "cos": "cos(V(a))", "cosh": "cosh(V(a))", "exp": "exp(V(a))",
    "floor": "floor(V(a))", "hypot": "hypot(V(a),V(b))", "if": "if(V(a),V(b),1)", "int": "int(V(a))",
    "inv": "inv(V(a))", "limit": "limit(V(a),0,1)", "limit_rev": "limit(V(a),1,0)", "ln": "ln(V(b))",
    "log": "log(V(b))", "log10": "log10(V(b))", "max": "max(V(a),V(b))", "min": "min(V(a),V(b))",
    "pow": "pow(V(a),V(b))", "pwr": "pwr(V(a),V(b))", "pwrs": "pwrs(V(a),V(b))", "round": "round(V(a))",
    "sgn": "sgn(V(a))", "sin": "sin(V(a))", "sinh": "sinh(V(a))", "sqrt": "sqrt(V(b))",
    "table": "table(V(a),-1,0,0,1,2,3)", "tan": "tan(V(c))", "tanh": "tanh(V(a))", "u": "u(V(a))",
    "uramp": "uramp(V(a))", "vdiff": "V(a,b)", "ivsrc": "I(V1)*1k", "param": "p1*V(a)",
    # domain edges at run time (probe F6): what LTspice does with sqrt(<0), log(<=0), x/0
    "edge_sqrt": "sqrt(V(a))", "edge_log": "log(V(a))", "edge_div": "1/V(c)", "edge_pow": "pow(V(a),0.5)",
    "edge_acos": "acos(V(a))",
}
# waveform argument-count probes (F3): which trailing arguments may be omitted
WAVES = {
    "pulse2": "PULSE(0 1)", "pulse3": "PULSE(0 1 10u)", "pulse4": "PULSE(0 1 10u 1u)",
    "pulse5": "PULSE(0 1 10u 1u 1u)", "pulse6": "PULSE(0 1 10u 1u 1u 50u)",
    "sin2": "SIN(0 1)", "sin3": "SIN(0 1 1k)", "exp2": "EXP(0 1)", "exp3": "EXP(0 1 10u)",
    "exp4": "EXP(0 1 10u 20u)", "exp5": "EXP(0 1 10u 20u 500u)",
}


def main():
    d = Path(__file__).resolve().parent / "probes" / "expr"
    d.mkdir(parents=True, exist_ok=True)
    allx = {**{"op_" + k: v for k, v in OPS.items()}, **{"fn_" + k: v for k, v in FUNCS.items()}}
    for k, v in allx.items():
        (d / f"{k}.net").write_text(f"""* probe {k}: B1 V={v}
V1 a 0 SIN(0.3 1.2 1k)
V2 b 0 SIN(1.5 0.7 700)
V3 c 0 SIN(0 0.8 1.3k)
R1 a 0 1k
.param p1=1.5
B1 o 0 V={v}
R2 o 0 1k
.meas tran r1 AVG V(o)
.meas tran r2 FIND V(o) AT=0.37m
.meas tran r3 MAX V(o)
.options plotwinsize=0
.tran 0 2m
.end
""")
    w = d.parent / "wave"
    w.mkdir(parents=True, exist_ok=True)
    for k, v in WAVES.items():
        (w / f"{k}.net").write_text(f"""* probe wave {k}: V1 {v}
V1 a 0 {v}
R1 a 0 1k
.meas tran r1 AVG V(a)
.meas tran r2 FIND V(a) AT=0.37m
.meas tran r3 MAX V(a)
.options plotwinsize=0
.tran 0 2m
.end
""")
    print(f"{len(allx)} expression and {len(WAVES)} waveform probe decks")


if __name__ == "__main__":
    main()
