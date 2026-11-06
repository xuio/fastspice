#!/usr/bin/env python3
"""Generate the B-source boolean-operator probe decks.

One deck per operator family; every probe is a B source `V=<expr>` loaded by 1k, operands are
node voltages of fixed sources (c0=0, c1=1, c2=2, c3=3, ch=0.5, c03=0.3, c07=0.7, cm1=-1) so no
constant folding hides the run-time semantics. Probes that start with `k` use literal constants.
Each precedence probe is chosen so that the two candidate groupings give different values.
The `.meas` deck goes to tests/decks/meas/bool1.net (checked by fs-out meas_vs_ltspice).
Comparisons at the last ulp (`0.3*3 == 0.9`) are left out: LTspice's operating point puts
V(c03) at 0.30000000000000004, so they test the solver's last bit, not the operators.
Run: python3 make_exprbool.py  (writes the decks next to this script).
"""
import os

SRC = [("c0", "0"), ("c1", "1"), ("c2", "2"), ("c3", "3"), ("ch", "0.5"), ("c03", "0.3"),
       ("c07", "0.7"), ("cm1", "-1")]


def v(n):
    return f"V({n})"


DECKS = {
    "xor": [
        ("x11", "V(c1)^V(c1)"), ("x10", "V(c1)^V(c0)"), ("x23", "V(c2)^V(c3)"),
        ("x03", "V(c03)^V(c0)"), ("x07", "V(c07)^V(c0)"), ("xh", "V(ch)^V(c0)"),
        ("xm1", "V(cm1)^V(c0)"),
        ("xand", "V(c1)^V(c1)&V(c0)"), ("xor", "V(c1)|V(c1)^V(c1)"),
        ("xeq", "V(c0)^V(c3)==V(c3)"), ("xlt", "V(c1)^V(c2)<V(c3)"),
        ("xadd", "V(c1)^V(c1)+V(c1)"), ("xmul", "V(c2)^V(c0)*V(c3)"),
        ("xneg", "-V(c1)^V(c0)"), ("xpow", "V(c2)^V(c2)**V(c0)"),
        ("xg79", "V(c3)^V(c1)&-V(c0)==V(c3)"),
        ("xoa", "V(c1)|V(c0)&V(c0)"), ("xae", "V(c1)^V(c0)&V(c0)"), ("xoxo", "V(c0)|V(c1)^V(c1)|V(c0)"),
        ("kxand", "1^1&0"), ("kxeq", "0^3==3"), ("kx23", "2^3"),
    ],
    "and": [
        ("a11", "V(c1)&V(c1)"), ("a03", "V(c03)&V(c1)"), ("a07", "V(c07)&V(c1)"),
        ("ah", "V(ch)&V(c1)"), ("am1", "V(cm1)&V(c1)"), ("a23", "V(c2)&V(c3)"),
        ("aeq", "V(c2)&V(c3)==V(c3)"), ("aor", "V(c0)&V(c0)|V(c1)"),
        ("aneg", "V(c1)&-V(c1)"), ("agt", "V(c1)&V(c3)>V(c2)"),
        ("aadd", "V(c0)&V(c0)+V(c1)"),
        ("o03", "V(c03)|V(c0)"), ("o07", "V(c07)|V(c0)"), ("oeq", "V(c0)|V(c3)==V(c3)"),
        ("kaeq", "2&3==3"),
    ],
    "not": [
        ("n0", "!V(c0)"), ("n1", "!V(c1)"), ("n03", "!V(c03)"), ("n07", "!V(c07)"),
        ("nh", "!V(ch)"), ("nm1", "!V(cm1)"), ("n3", "!V(c3)"),
        ("nmul", "!V(c0)*V(c3)"), ("nadd", "!V(c0)+V(c1)"), ("nlt", "!V(c0)<V(c2)"),
        ("nneg", "!-V(c1)"), ("nand", "!V(c1)&V(c0)"),
        ("ne10", "V(c1)!=V(c0)"), ("ne11", "V(c1)!=V(c1)"),
        ("npow", "!V(c0)**V(c2)"), ("kn", "!0*3"),
    ],
    "inv": [(f"i{n}", f"inv(V({n}))") for n, _ in SRC]
    + [(f"b{n}", f"buf(V({n}))") for n, _ in SRC]
    + [("iand", "inv(V(c1)&!V(c1))"), ("imul", "inv(V(c0))*V(c3)")],
    "eq": [
        ("e11", "V(c1)==V(c1)"), ("e10", "V(c1)==V(c0)"),
        ("ech", "V(c3)==V(c3)==V(c1)"), ("ltch", "V(c3)<V(c2)<V(c1)"),
        ("eadd", "V(c3)==V(c1)+V(c2)"), ("ne", "V(c1)<>V(c0)"),
        ("etern", "V(c1)==V(c1)?V(c3):V(c2)"), ("eor", "V(c0)==V(c1)|V(c1)"),
        ("eneg", "-V(c1)==V(cm1)"), ("keadd", "3==1+2"),
    ],
    # the same groupings in .param context (`V={qX}` reads the parameter)
    "param": [
        ("qxand", "1^1&0"), ("qxor", "1|1^1"), ("qxeq", "0^3==3"), ("qx23", "2^3"),
        ("qxpow", "2^2**0"), ("qxmul", "2^0*3"), ("qaeq", "2&3==3"), ("qaor", "0&0|1"), ("qoa", "1|0&0"), ("qxa", "1^0&0"),
        ("qech", "3==3==1"), ("qx03", "0.3^0"),
        ("qa03", "0.3&1"),
    ],
}


# the groupings in `.meas` expressions (FIND ... AT, and PARAM on constants)
MEAS = [
    ("mxoa", "FIND V(c1)|V(c0)&V(c0) AT 0.5u"), ("mxae", "FIND V(c1)^V(c0)&V(c0) AT 0.5u"),
    ("mxor", "FIND V(c1)|V(c1)^V(c1) AT 0.5u"), ("mxand", "FIND V(c1)^V(c1)&V(c0) AT 0.5u"),
    ("mg79", "FIND V(c3)^V(c1)&-V(c0)==V(c3) AT 0.5u"), ("maor", "FIND V(c0)&V(c0)|V(c1) AT 0.5u"),
    ("mpoa", "PARAM 1|0&0"), ("mpxa", "PARAM 1^0&0"), ("mpxo", "PARAM 1|1^1"),
]


def meas_deck():
    out = ["* .meas boolean probes (wfind1, make_exprbool.py)"]
    out += [f"V{n} {n} 0 {val}" for n, val in SRC]
    out += [f".meas tran {k} {e}" for k, e in MEAS]
    out += [".tran 1u", ".options plotwinsize=0 numdgt=15", ".end", ""]
    return "\n".join(out)


def deck(name, probes):
    out = [f"* B-source boolean probes: {name} (wfind1, make_exprbool.py)"]
    for n, val in SRC:
        out.append(f"V{n} {n} 0 {val}")
    for p, e in probes:
        if name == "param":
            out.append(f".param {p}={e}")
            e = "{" + p + "}"
        out.append(f"B{p} p{p} 0 V={e}")
        out.append(f"R{p} p{p} 0 1k")
    out += [".op", ".options plotwinsize=0 numdgt=15", ".end", ""]
    return "\n".join(out)


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    for name, probes in DECKS.items():
        with open(os.path.join(here, f"bool_{name}.net"), "w") as f:
            f.write(deck(name, probes))
    with open(os.path.join(here, "../../meas/bool1.net"), "w") as f:
        f.write(meas_deck())


if __name__ == "__main__":
    main()
