#!/usr/bin/env python3
"""Write the front-end/output parity probe decks (8, D17) into
tests/decks/front/parity/: one deck per question, so a construct LTspice rejects fails only its
own deck.

  python3 tests/decks/front/make_parity.py
  <remote runner> 'python3 scripts/ltspice_capture.py tests/decks/front/parity tests/fixtures/ltspice/front/parity'
  <remote runner> --pull tests/fixtures/ltspice/front/parity

Groups:
- ctx_<e>_{p,b,bp,op}: the same constant expression in `.param` (+ `.meas PARAM`), as a B-source
  constant (`.tran`, `.op`) and as a B source reading the `.param` (two evaluation contexts, F6);
- var_*: variable divisors in B sources and `.meas` (`.tran` double/float32, `.op`);
- stp_*: a stepped divisor in `.param` and B sources;
- ndg_<v>: the `numdgt` threshold for double-precision `.raw` and `.meas` (D17 revised);
- syn_*: `&& || ?: !=` and `method=` spellings in B sources, `.param` and `.meas`;
- sx_*: SIMetrix-dialect cards (synthetic, own content);
- mp_*: `.param`/`.func` visibility in `.meas` across `.step`.
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE / "parity"

CTX = {
    "div0": "1/0",
    "ndiv0": "-1/0",
    "zdz": "0/0",
    "ln30": "log(1e-30)",
    "lg30": "log10(1e-30)",
    "lnneg": "ln(-1)",
    "ln0": "ln(0)",
    "sqrtn": "sqrt(-4)",
    "powh": "(-2)**0.5",
    "pow2": "(-2)**2",
    "powfn": "pow(-2,0.5)",
    "pwrn": "pwr(-2,0.5)",
    "pwrs0": "pwrs(0,-1)",
    "exp500": "exp(500)",
    "exp1k": "exp(1000)",
    "mulbig": "1e200*1e10",
    "acosh05": "acosh(0.5)",
    "asin2": "asin(2)",
    "divsmall": "1/1e-300",
}

TRAN = ".tran 0 1u 0 0.1u\n"
OPTS = ".options plotwinsize=0 numdgt=15\n"


def ctx_decks() -> dict[str, str]:
    d = {}
    for k, e in CTX.items():
        d[f"ctx_{k}_p"] = (
            f"* ctx {k}: {e} in .param and .meas\n.param p={e}\nV1 one 0 1\nR1 one 0 1k\n"
            + TRAN
            + f".meas tran mp param p\n.meas tran mc param {e}\n"
            f".meas tran mf find {e} at=0.5u\n" + OPTS + ".end\n"
        )
        d[f"ctx_{k}_b"] = (
            f"* ctx {k}: {e} as a B-source constant (.tran)\nB1 b 0 V={e}\nR1 b 0 1k\n"
            + TRAN
            + ".meas tran mb find V(b) at=0.5u\n" + OPTS + ".end\n"
        )
        d[f"ctx_{k}_bp"] = (
            f"* ctx {k}: B source reading .param p={e} (.tran)\n.param p={e}\nB1 b 0 V=p\n"
            "R1 b 0 1k\n" + TRAN + ".meas tran mb find V(b) at=0.5u\n" + OPTS + ".end\n"
        )
        d[f"ctx_{k}_op"] = (
            f"* ctx {k}: {e} as a B-source constant (.op)\nB1 b 0 V={e}\nR1 b 0 1k\n.op\n"
            + OPTS + ".end\n"
        )
    # non-finite .param values used inside B-source expressions
    for k, b in {"q0": "q*0", "qneg": "-q", "qsub": "q-q", "qinv": "1/q", "qlt": "q>1"}.items():
        d[f"ctx_inf_{k}"] = (
            f"* ctx: .param q=1/0 used as B1 V={b}\n.param q=1/0\nB1 b 0 V={b}\nR1 b 0 1k\n"
            + TRAN + ".meas tran mb find V(b) at=0.5u\n" + OPTS + ".end\n"
        )
    return d


VAR_BODY = """Vz z 0 0
Vn n 0 -1
B1 b1 0 V=1/V(z)
B2 b2 0 V=V(n)/V(z)
B3 b3 0 V=V(z)/V(z)
R1 b1 0 1k
R2 b2 0 1k
R3 b3 0 1k
"""
VAR_MEAS = """.meas tran m1 find V(b1) at=0.5u
.meas tran m2 find V(b2) at=0.5u
.meas tran m3 find V(b3) at=0.5u
.meas tran d1 find 1/V(z) at=0.5u
.meas tran d2 find V(n)/V(z) at=0.5u
.meas tran d3 find V(z)/V(z) at=0.5u
.meas tran e1 param 1/V(z)
.meas tran mz find V(z) at=0.5u
.meas tran q1 param 1/mz
.meas tran q2 param -1/mz
.meas tran q3 param mz/mz
.meas tran x1 max V(b1)
.meas tran x2 avg V(b2)
"""


def var_decks() -> dict[str, str]:
    return {
        "var_tran": "* variable divisors, .tran, numdgt=15\n" + VAR_BODY + TRAN + VAR_MEAS + OPTS
        + ".end\n",
        "var_tran32": "* variable divisors, .tran, default float32 raw\n" + VAR_BODY + TRAN
        + VAR_MEAS + ".options plotwinsize=0\n.end\n",
        "var_op": "* variable divisors, .op\n" + VAR_BODY + ".op\n" + OPTS + ".end\n",
        "stp_div": "* stepped divisor in .param and B sources\n.param z=1\n.param q=1/z\n"
        "B1 b1 0 V=1/z\nB2 b2 0 V=q\nR1 b1 0 1k\nR2 b2 0 1k\n" + TRAN
        + ".meas tran m1 find V(b1) at=0.5u\n.meas tran m2 find V(b2) at=0.5u\n"
        ".meas tran mq param q\n.meas tran mz param 1/z\n"
        ".step param z list 0 1 -0\n" + OPTS + ".end\n",
    }


NDG = ["none", "0", "1", "6", "6.5", "6.9", "7", "8", "15", "16", "20", "-7", "100"]


def ndg_decks() -> dict[str, str]:
    d = {}
    for v in NDG:
        opt = "" if v == "none" else f" numdgt={v}"
        name = "ndg_" + v.replace(".", "p").replace("-", "m")
        d[name] = (
            f"* numdgt={v}: double raw and .meas?\nV1 x 0 SINE(1000 1u 1k)\nR1 x 0 1k\n"
            ".tran 0 1m 0 1u\n.meas tran f1 find V(x)-1000 at 0.25m\n"
            ".meas tran f2 find V(x) at 0.25m\n"
            f".options plotwinsize=0{opt}\n.end\n"
        )
    return d


SYN_B = {
    "andand": "V(a)&&V(a)",
    "oror": "V(a)||V(a)",
    "and": "V(a)&V(a)",
    "tern": "V(a)>0.5?2:3",
    "tern_c": "1?2:3",
    "tern_prec": "V(a)<0.5?2:3+10",
    "tern_nest": "V(a)>0.8?1:V(a)>0.5?2:3",
    "tern_sp": "V(a)>0.5 ? 2 : 3",
    "ne_id": "pi!=V(a)",
    "ne_id_sp": "pi != V(a)",
    "ne_par": "(pi)!=V(a)",
    "ne_num": "2!=V(a)",
    "ne_p": "p1!=V(a)",
    "ne_neg": "-(pi!=V(a))",
    "ne_vv": "V(a)!=pi",
    "ltgt_id": "pi<>V(a)",
    "eq_id": "pi==V(a)",
    "lt_id": "pi<V(a)",
    "gt_id": "pi>V(a)",
    "ge_id": "pi>=V(a)",
    "not_id": "!p1",
    "eq1_id": "p1=V(a)",
}
SYN_P = {
    "andand": "1&&1",
    "oror": "0||1",
    "and": "1&1",
    "tern": "1?2:3",
    "tern_prec": "0.3>0.5?2:3+10",
    "ne_id": "pi!=3",
    "ne_num": "2!=3",
}
METHODS = ["modtrap", "modified", "trap", "gear", "Gear", "euler", "TRAP"]


def syn_decks() -> dict[str, str]:
    d = {}
    for k, e in SYN_B.items():
        d[f"syn_b_{k}"] = (
            f"* syntax in a B source: {e}\n.param p1=0.7\nV1 a 0 0.7\nB1 o 0 V={e}\nR1 o 0 1k\n"
            + TRAN + ".meas tran mo find V(o) at=0.5u\n" + OPTS + ".end\n"
        )
    for k, e in SYN_P.items():
        d[f"syn_p_{k}"] = (
            f"* syntax in .param: {e}\n.param q={e}\nV1 a 0 1\nR1 a 0 1k\n" + TRAN
            + ".meas tran mq param q\n" + OPTS + ".end\n"
        )
        d[f"syn_m_{k}"] = (
            f"* syntax in .meas: {e}\nV1 a 0 1\nR1 a 0 1k\n" + TRAN
            + f".meas tran mq param {e}\n" + OPTS + ".end\n"
        )
    for m in METHODS:
        d[f"syn_meth_{m.lower()}{'_uc' if m != m.lower() else ''}"] = (
            f"* .options method={m}\nV1 a 0 PULSE(0 1 0 1u 1u 2u 5u)\nR1 a b 1k\nC1 b 0 1n\n"
            f".tran 0 20u\n.meas tran mb find V(b) at=10u\n.options plotwinsize=0 method={m}\n.end\n"
        )
    return d


def sx_decks() -> dict[str, str]:
    r = "V1 a 0 1\nR1 a 0 1k\n"
    tail = TRAN + ".meas tran ma find I(R1) at=0.5u\n.options plotwinsize=0\n.end\n"
    return {
        "sx_simulator": "* SIMetrix .SIMULATOR blocks\n.SIMULATOR SIMPLIS\nR9 a 0 2k\n"
        ".SIMULATOR DEFAULT\n" + r + tail,
        "sx_nodemap": "* SIMetrix .NODE_MAP in a subcircuit\n.subckt sub p n\n.NODE_MAP P p\n"
        "R2 p n 2k\n.ends\nX1 a 0 sub\n" + r + tail,
        "sx_var": "* SIMetrix .VAR\n.VAR k1=2\n" + r + tail,
        "sx_if": "* SIMetrix .IF in a subcircuit\n.subckt sub p n\n.IF (1)\nR2 p n 2k\n.ENDIF\n"
        ".ends\nX1 a 0 sub\n" + r + tail,
        "sx_assoc": "* SIMetrix *# comment\n*#ASSOC Category=\"x\" Symbol=y\n" + r + tail,
    }


def mp_decks() -> dict[str, str]:
    return {
        "mp_step": "* .param/.func in .meas across .step\n.param a=2\n.param b=a*3\n"
        ".func f(x)=x*a+b\nV1 n 0 1\nR1 n 0 1k\n" + TRAN
        + ".meas tran m1 param b\n.meas tran m2 param f(2)\n.meas tran m3 param a\n"
        ".meas tran m4 find V(n)*{b} at 0.5u\n.meas tran m5 param b+m1\n"
        ".step param a list 1 2\n.options plotwinsize=0\n.end\n",
        "mp_sub": "* subcircuit .param is not visible to .meas\n.param g=5\n.subckt s p\n"
        ".param g=7\n.param h=9\nR1 p 0 {g}k\n.ends\nX1 n s\nV1 n 0 1\n" + TRAN
        + ".meas tran m1 param g\n.meas tran m2 param h\n.options plotwinsize=0\n.end\n",
    }


# round 2: number parsing, .param substitution into B sources, folding of constant
# sub-expressions next to run-time operands, built-in names, more syntax
LITS = [
    "0.1", "0.3", "1e-12", "1e-15", "1e-300", "1e300", "1e200", "0.333333333333333",
    "1.5707963267949", "1.4142135623731", "3.14159265358979", "2.2u", "4.7k", "1e-6", "1e22",
    "1e23", "1.23456789012345e-5", "5u", "1meg", "9007199254740993", "0.1e1", "100e-3",
    "123456789.123456789", "1e-5", "7e-9", "6.02214e23", "2.5e-10", "1.6e-19",
]
SUBS = [
    "1/3", "pi", "sqrt(2)", "1e-300/3", "2/3*1e-12", "123456.789012345678", "1/7*1e5",
    "exp(1)", "1e15/3", "2**0.5*1e-9",
]
MIX = {
    "zinf": "V(z)*(1/0)",
    "divexp": "V(one)/exp(500)",
    "divinf": "V(one)/(1/0)",
    "divexp1k": "V(one)/exp(1000)",
    "nan": "V(one)+0/0",
    "pwrs": "V(one)/pwrs(0,-1)",
    "ln": "V(one)*log(1e-30)",
    "if": "if(V(one)>0.5,1/0,2)",
    "ifexp": "if(V(one)>0.5,V(one)/exp(500),2)",
    "sqrt": "V(one)+sqrt(-4)",
    "powh": "V(one)+(-2)**0.5",
    "acosh": "V(one)+acosh(0.5)",
}
SYN2_B = {
    "id_sp_eq": "p1 =V(a)",
    "id_eq_sp": "p1= V(a)",
    "id_sp_eq_sp": "p1 = V(a)",
    "v_eq_id": "V(a)=p1",
    "v_ne_id": "V(a)!=p1",
    "num_eq": "2=V(a)",
    "par_eq": "(p1)=V(a)",
    "id_eqeq": "p1==V(a)",
    "id_sp_ne": "p1 !=V(a)",
    "id_le": "p1<=V(a)",
    "fn_ne": "abs(p1)!=V(a)",
    "time_ne": "time!=V(a)",
}
MEAS_W = {
    "exp": "find exp(1000*V(one)) at=0.5u",
    "log": "find log(V(z)) at=0.5u",
    "sqrt": "find sqrt(-V(one)) at=0.5u",
    "ovf": "find V(one)*1e300*1e300 at=0.5u",
    "ndiv": "find -1/V(z) at=0.5u",
    "zz5": "find V(z)/V(z)*5 at=0.5u",
    "zdz1": "find (V(z)+0)/V(z)+1 at=0.5u",
    "povf": "param 1e300*1e300",
    "pzz": "param 0/0+1",
    "big": "find V(one)*1e300 at=0.5u",
    "pow": "find (-V(one))**0.5 at=0.5u",
    "max": "max 1/V(z)",
}


def r2_decks() -> dict[str, str]:
    d = {}
    b = "".join(f"B{i} n{i} 0 V={x}\nR{i} n{i} 0 1\n" for i, x in enumerate(LITS))
    d["num_b"] = "* B-source literal parsing (raw values)\n" + b + ".op\n" + OPTS + ".end\n"
    v = "".join(f"V{i} n{i} 0 {x}\nVb{i} m{i} 0 {{{x}}}\n" for i, x in enumerate(LITS))
    d["num_v"] = "* V-source literal parsing, plain and braced\n" + v + ".op\n" + OPTS + ".end\n"
    s = "".join(f".param s{i}={x}\nB{i} n{i} 0 V=s{i}\nR{i} n{i} 0 1\nV{i} m{i} 0 {{s{i}}}\n"
                for i, x in enumerate(SUBS))
    d["sub_b"] = "* .param values entering B sources and V sources\n" + s + ".op\n" + OPTS + ".end\n"
    for k, e in MIX.items():
        d[f"mix_{k}"] = (
            f"* constant sub-expression next to a run-time operand: {e}\nVz z 0 0\nVo one 0 1\n"
            f"B1 b 0 V={e}\nR1 b 0 1k\n.op\n" + OPTS + ".end\n"
        )
    d["mix_param"] = (
        "* .param p=exp(500) divided at run time\n.param p=exp(500)\nVo one 0 1\n"
        "B1 b 0 V=V(one)/p\nR1 b 0 1k\n.op\n" + OPTS + ".end\n"
    )
    for k in ["e", "k", "pi", "q", "temp", "time"]:
        d[f"shd_{k}"] = (
            f"* .param {k}=5: B source and .meas\n.param {k}=5\nB1 b 0 V={k}\nR1 b 0 1k\n" + TRAN
            + f".meas tran mb find V(b) at=0.5u\n.meas tran mp param {k}\n" + OPTS + ".end\n"
        )
    for k, e in SYN2_B.items():
        d[f"syn2_b_{k}"] = (
            f"* syntax in a B source: {e}\n.param p1=0.7\nV1 a 0 0.7\nB1 o 0 V={e}\nR1 o 0 1k\n"
            + TRAN + ".meas tran mo find V(o) at=0.5u\n" + OPTS + ".end\n"
        )
    for k, e in SYN_P.items():
        d[f"syn2_p_{k}"] = (
            f"* syntax in .param: {e}\n.param pq={e}\nV1 a 0 1\nR1 a 0 1k\n" + TRAN
            + ".meas tran mq param pq\n" + OPTS + ".end\n"
        )
    for k, e in MEAS_W.items():
        d[f"mw_{k}"] = (
            f"* .meas on waveforms: {e}\nVz z 0 0\nVo one 0 1\n" + TRAN
            + f".meas tran mw {e}\n" + OPTS + ".end\n"
        )
    return d


EXPS = ["1e-22", "1e-23", "1e-24", "1e-25", "1e-26", "1e-28", "1e-30", "3e-30", "1e-35", "1e-40",
        "1e-50", "1e-100", "1e-150", "1e-200", "1e-250", "1e-307", "1e24", "1e25", "1e30", "1e40",
        "1e50", "1e100", "1e150", "1e250", "1e308", "1.5e-30", "2.2e-33", "47e-27"]


def r3_decks() -> dict[str, str]:
    d = {}
    b = "".join(f"B{i} n{i} 0 V={x}\nR{i} n{i} 0 1\n" for i, x in enumerate(EXPS))
    d["num_exp"] = "* B-source literal parsing, exponent range\n" + b + ".op\n" + OPTS + ".end\n"
    d["sub_chain"] = (
        "* .param substitution precision: chains, direct braces, step, subcircuit, .func\n"
        ".param a=1/3\n.param b=a*3\n.param c={a}\n.func f(x)=x*3\n.step param s list 0.1 0.7\n"
        "V1 n1 0 {1/3}\nV2 n2 0 {b}\nV3 n3 0 {a*3}\nV4 n4 0 {c}\nV5 n5 0 {s}\nV6 n6 0 {f(a)}\n"
        "V7 n7 0 {f(1/3)}\nB8 n8 0 V=a*3\nR8 n8 0 1\nB9 n9 0 V=f(a)\nR9 n9 0 1\n"
        ".subckt sb p params: r=1\nVs p 0 {r}\n.ends\nX1 n10 sb params: r={1/3}\nX2 n11 sb params: r={a}\n"
        "B12 n12 0 V={a}\nR12 n12 0 1\nB13 n13 0 V=s\nR13 n13 0 1\n"
        ".op\n" + OPTS + ".end\n"
    )
    d["sub_where"] = (
        "* where are values rounded to 15 digits: per .param, per use, per instance value?\n"
        ".param a=1/3\n.param b=a*3-1\n.param c=(1/3)*3-1\n.func g(x)=x*3-1\n"
        "V1 n1 0 {b}\nV2 n2 0 {c}\nV3 n3 0 {a*3-1}\nB4 n4 0 V=b\nR4 n4 0 1\n"
        "V5 n5 0 1\nR5 n5 0 {1/3}\nV6 n6 0 {g(1/3)}\nV7 n7 0 {g(a)}\n"
        ".subckt sb p params: r=1\nVs p 0 {r*3-1}\n.ends\nX1 n8 sb params: r={1/3}\n"
        "X2 n9 sb params: r=0.333333333333333333\nV10 n10 0 {(a-0.333333333333333)*1e16}\n"
        "B11 n11 0 V=(a-0.333333333333333)*1e16\nR11 n11 0 1\n"
        ".op\n" + OPTS + ".end\n"
    )
    d["sub_dev"] = (
        "* 15-digit hand-over for other device values: R, I source, E gain, PULSE argument\n"
        "V1 n1 0 PULSE({1/3} 1 1 1 1 1)\nV2 n2 0 1\nR2 n2 0 {1/3}\nI3 0 n3 {1/3}\nR3 n3 0 1\n"
        "E4 n4 0 n2 0 {1/3}\nR5 n2 0 0.333333333333333333\n"
        ".op\n" + OPTS + ".end\n"
    )
    return d


def main() -> None:
    OUT.mkdir(exist_ok=True)
    for f in OUT.glob("*.net"):
        f.unlink()
    decks = {}
    for g in (ctx_decks, var_decks, ndg_decks, syn_decks, sx_decks, mp_decks, r2_decks, r3_decks):
        decks.update(g())
    for name, text in sorted(decks.items()):
        (OUT / f"{name}.net").write_text(text)
    print(f"{len(decks)} decks in {OUT}")


if __name__ == "__main__":
    main()
