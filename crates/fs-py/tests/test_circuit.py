"""fastspice.Circuit: a netlist built by methods gives the bits of the same netlist typed by hand."""
import math
import os
import pickle
import re
import warnings

import numpy as np
import pytest

import fastspice
from fastspice import Circuit


def here(offset=0):
    import sys
    f = sys._getframe(1)
    return f"{f.f_code.co_filename}:{f.f_lineno + offset}"


def same(tmp_path, c, typed):
    p = tmp_path / "typed.net"
    p.write_text("* t\n" + typed.strip() + "\n.end\n", encoding="utf-8")
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        a, b = fastspice.run(c, vectors="all"), fastspice.run(p, vectors="all")
    equal(a, b)


def equal(a, b):
    assert list(a.vectors) == list(b.vectors) and a.vectors
    for k in a.vectors:
        assert np.array_equal(a.vectors[k], b.vectors[k], equal_nan=True), k
    assert a.meas == b.meas


def divider(name="divider"):
    c = Circuit(name)
    c.V("a", 0, 1)
    c.R("a", "b", 1e3)
    c.R("b", 0, 1e3)
    c.op()
    return c


# --- the parts and sources


def test_r_l_c_k(tmp_path):
    c = Circuit()
    c.V("a", 0, sin=(0, 1, 1e6), name="V1")
    l1 = c.L("a", 0, 1e-6, name="L1", Rser=0.1)
    c.L("b", 0, 4e-6, name="L2", Rser=0.1)
    c.K(l1, "L2", 0.9)
    c.R("b", 0, 50, name="R1", tc="1e-3,2e-6")
    c.C("b", 0, "100p", name="C1", Rser=1)
    c.tran(3e-6)
    assert str(c["K_L1_L2"]) == "K_L1_L2"
    same(tmp_path, c, """V1 a 0 SINE(0 1 1e6)\nL1 a 0 1e-6 Rser=0.1\nL2 b 0 4e-6 Rser=0.1\nK1 L1 L2 0.9
R1 b 0 50 tc=1e-3,2e-6\nC1 b 0 100p Rser=1\n.tran 0 3e-6 0""")


def test_d_q_j_m_s_z(tmp_path):
    c = Circuit()
    c.V("p", 0, 10, name="V1")
    c.V("g", 0, pulse=(0, 5, 0, 1e-7, 1e-7, 1e-6, 2e-6), name="V2")
    for m, kind, kw in [("DM", "D", dict(Is=1e-12)), ("QM", "NPN", dict(Bf=100, Cje="10p")),
                        ("JM", "NJF", dict(Vto=-2, Beta=1e-3)), ("MM", "VDMOS", dict(Vto=2, Kp=5)),
                        ("NM", "NMOS", dict(Vto=1, Kp=1e-4)), ("ZM", "NIGBT", dict(Kp=2, Vt=3)),
                        ("SM", "SW", dict(Ron=1, Roff=1e6, Vt=2.5))]:
        c.model(m, kind, **kw)
    for i in range(1, 8):
        c.R("p", f"d{i}", 1e3, name=f"R{i}")
    c.R("g", "bb", 1e4, name="Rb")
    c.D("d1", 0, "DM", name="D1")
    c.Q("d2", "bb", 0, "QM", name="Q1")
    c.J("d3", 0, 0, "JM", name="J1")
    c.M("d4", "g", 0, "MM", name="M1")
    c.M("d5", "g", 0, "NM", bulk=0, name="M2", W=1e-5, L=1e-6)
    c.S("d6", 0, "g", 0, "SM", name="S1")
    c.Z("d7", "g", 0, "ZM", name="Z1")
    c.tran(4e-6)
    loads = "\n".join(f"R{i} p d{i} 1000" for i in range(1, 8))
    same(tmp_path, c, f"""V1 p 0 10\nV2 g 0 PULSE(0 5 0 1e-7 1e-7 1e-6 2e-6)\n.model DM D(Is=1e-12)
.model QM NPN(Bf=100 Cje=10p)\n.model JM NJF(Vto=-2 Beta=1e-3)\n.model MM VDMOS(Vto=2 Kp=5)
.model NM NMOS(Vto=1 Kp=1e-4)\n.model ZM NIGBT(Kp=2 Vt=3)\n.model SM SW(Ron=1 Roff=1e6 Vt=2.5)\n{loads}
Rb g bb 1e4\nD1 d1 0 DM\nQ1 d2 bb 0 QM\nJ1 d3 0 0 JM\nM1 d4 g 0 0 MM\nM2 d5 g 0 0 NM W=1e-5 L=1e-6
S1 d6 0 g 0 SM\nZ1 d7 g 0 ZM\n.tran 0 4e-6 0""")


def test_t_e_g_f_h_b(tmp_path):
    c = Circuit()
    v = c.V("a", 0, pulse=(0, 1, 1e-9, 1e-9, 1e-9, 2e-8, 5e-8), name="V1")
    c.R("a", "b", 50, name="R1")
    c.T("b", 0, "e", 0, name="T1", Z0=50, Td=5e-9)
    c.R("e", 0, 60, name="R2")
    c.E("x1", 0, "e", 0, 10, name="E1")
    c.G("x2", 0, "e", 0, 1e-3, name="G1")
    c.F("x3", 0, v, 2, name="F1")
    c.H("x4", 0, "V1", 5, name="H1")
    c.B("x5", 0, V=f"V(e)*I({v})", name="B1")
    for i in range(1, 6):
        c.R(f"x{i}", 0, 1e3, name=f"Rx{i}")
    c.tran(1e-7)
    loads = "\n".join(f"Rx{i} x{i} 0 1000" for i in range(1, 6))
    same(tmp_path, c, f"""V1 a 0 PULSE(0 1 1e-9 1e-9 1e-9 2e-8 5e-8)\nR1 a b 50\nT1 b 0 e 0 Z0=50 Td=5e-9
R2 e 0 60\nE1 x1 0 e 0 10\nG1 x2 0 e 0 1e-3\nF1 x3 0 V1 2\nH1 x4 0 V1 5\nB1 x5 0 V=V(e)*I(V1)\n{loads}
.tran 0 1e-7 0""")


def test_subcircuit_param_and_a_raw_line(tmp_path):
    c = Circuit()
    c.V("a", 0, 1, name="V1")
    c.param(k=3)
    c.param(k=2)  # takes the place of the first
    c.card(".func f(x) {x*2}")
    s = c.subckt("S", "p", "q", r=1e3)
    s.R("p", "m", "{r*k}", name="R1")
    s.R("m", "q", "{f(r)}", name="R2")
    c.X("a", 0, s, name="X1")
    c.X("a", 0, "S", name="X2", r=500)
    c.op()
    same(tmp_path, c, """V1 a 0 1\n.param k=2\n.func f(x) {x*2}\n.subckt S p q params: r=1000\nR1 p m {r*k}
R2 m q {f(r)}\n.ends\nX1 a 0 S\nX2 a 0 S r=500\n.op""")


T = np.arange(1000) * 1e-9
WAVES = [
    (dict(pulse=(0, 1, 0, 1e-7, 1e-7, 1e-6, 2e-6)), "PULSE(0 1 0 1e-7 1e-7 1e-6 2e-6)"),
    (dict(sin=(0, 1, 1e6)), "SINE(0 1 1e6)"),
    (dict(exp=(0, 1, 1e-7, 1e-7, 1e-6, 2e-7)), "EXP(0 1 1e-7 1e-7 1e-6 2e-7)"),
    (dict(pwl=([0, 1e-6, 2e-6], [0, 1, 0])), "PWL(0 0 1e-6 1 2e-6 0)"),
    (dict(value="SFFM(0 1 1meg 2 100k)", Rser=1), "SFFM(0 1 1meg 2 100k) Rser=1"),
    (dict(pwl=(T, np.sin(T * 6e7))), None),
    (dict(pwl=(T.astype("f4"), np.sin(T * 6e7).astype("f4"))), None),
    (dict(pwl=(np.array([0, 1]), np.array([0, 5]))), "PWL(0 0 1 5)"),
]


@pytest.mark.parametrize("letter", "VI")
@pytest.mark.parametrize("wave", range(len(WAVES)))
def test_sources(tmp_path, letter, wave):
    kw, text = WAVES[wave]
    if letter == "I" and "Rser" in kw:
        kw, text = dict(value=kw["value"]), text.split(" Rser")[0]
    text = text or "PWL(" + " ".join(f"{float(t)!r} {float(v)!r}" for t, v in zip(*kw["pwl"])) + ")"
    c = Circuit()
    getattr(c, letter)("a", 0, name=letter + "1", **kw)
    c.R("a", 0, np.int64(50), name="R1")
    c.tran(4e-6)
    same(tmp_path, c, f"{letter}1 a 0 {text}\nR1 a 0 50\n.tran 0 4e-6 0")


def test_direct_value_and_ac_with_a_phase(tmp_path):
    c = Circuit()
    c.V("a", 0, 2, ac=(1, 90), name="V1")
    c.R("a", "b", 1e3, name="R1")
    c.C("b", 0, 1e-9, name="C1")
    c.ac("dec", 5, 1e3, 1e6)
    same(tmp_path, c, "V1 a 0 2 AC 1 90\nR1 a b 1e3\nC1 b 0 1e-9\n.ac dec 5 1e3 1e6")
    with pytest.raises(ValueError, match="3 times and 2 values"):
        c.V("q", 0, pwl=([0, 1, 2], [0, 1]))


def test_numbers():
    c = Circuit()
    for i, (v, text) in enumerate([(5e-6, "5e-06"), (1 / 3, "0.3333333333333333"), (np.float64(0.1), "0.1"),
                                   (np.int32(7), "7"), (10**9, "1000000000"), ("4.7k", "4.7k"),
                                   ("{R*2}", "{R*2}"), ("4.7\u00b5", "4.7u"), ("4.7\u03bc", "4.7u")]):
        c.R("a", i, v)
        assert f"R_a_{i} a {i} {text}\n" in str(c)
    for v in (math.nan, math.inf, -math.inf, None, True, 1j):
        with pytest.raises(ValueError):
            c.R("a", "z", v)
    assert "R_a_z" not in c


# --- names


def snubber(c, node):
    mid = c.node(f"{node}_snub")
    c.R(node, mid, 10)
    c.C(mid, 0, 1e-9)


def test_automatic_names_stay_in_every_variant():
    def names(first, second):
        c = divider()
        if first:
            snubber(c, "a")
        if second:
            snubber(c, "b")
        c.R("b", 0, 50)
        return {str(p) for p in c}
    full = names(1, 1)
    assert {"R_a_a_snub", "C_b_snub_0", "R_b_0", "R_b_0_2"} <= full
    assert all(names(*v) <= full for v in ((0, 0), (0, 1), (1, 0)))
    c = Circuit()
    assert [c.node("x"), c.node("x"), c.node("X")] == ["x", "x_2", "X_3"]


def test_signs_in_names():
    c = Circuit()
    c.V("+5V", 0, 5)
    c.R("+5V", "x.1", 1e3)
    c.R("x.1", 0, 1e3)
    c.R("a*b", "x_1", 1)
    c.R("a*b", 0, 1)
    c.R("x_1", 0, 1e3)
    c.R("N$1/2", "\u00fc", 1)
    c.R("N$1/2", "\u00fc", 1)
    c.R("\u00fc", 0, 1)
    c.op()
    r = fastspice.run(c, vectors="all")
    assert {f"i({p})".lower() for p in c} <= {k.lower() for k in r.vectors}
    assert "R_x_1_0_2" in c and "R_x_1_0" in c
    for n in ("", " ", "a b", "a;b", "a(b", "a=b", 'a"b', "a,b", "a\u00a0b", "$", "a:b", "*a", "[a", "a\tb"):
        with pytest.raises(ValueError, match="is no name of a node"):
            c.R(n, 0, 1)
    for n in ("L1", "R 1", "R.1", "R(1", "", "r;"):
        with pytest.raises(ValueError):
            c.R("a", 0, 1, name=n)


def test_a_name_that_is_taken_says_where():
    c = Circuit()
    c.R("a", 0, 5, name="R1"); at = here()
    with pytest.raises(ValueError, match="there is a part r1 already") as e:
        c.R("b", 0, 5, name="r1")
    assert at.rsplit(os.sep, 1)[1] in str(e.value)


BREAKS = ("\n", "\r", "\r\n", "\v", "\f", "\x85", "\u2028", ";", " $ ")
PLACES = {
    "value": lambda c, x: c.R("a", 0, x), "parameter": lambda c, x: c.R("a", 0, 1, tc=x),
    "key": lambda c, x: c.R("a", 0, 1, **{x: 1}), "node": lambda c, x: c.R(x, 0, 1),
    "node()": lambda c, x: c.node(x), "name": lambda c, x: c.R("a", 0, 1, name="R" + x),
    "model of a part": lambda c, x: c.D("a", 0, x), "coil": lambda c, x: c.K("L1", x, 1),
    "name of K": lambda c, x: c.K("L1", "L2", 1, name="K" + x), "F": lambda c, x: c.F("a", 0, x, 1),
    "model": lambda c, x: c.model(x, "D"), "kind": lambda c, x: c.model("m", x),
    "model value": lambda c, x: c.model("m", "D", Is=x), "model key": lambda c, x: c.model("m", "D", **{x: 1}),
    "param": lambda c, x: c.param(a=x), "param key": lambda c, x: c.param({x: 1}),
    "lib": lambda c, x: c.lib(x), "include": lambda c, x: c.include(x),
    "option": lambda c, x: c.options(a=x), "option key": lambda c, x: c.options({x: 1}),
    "ic": lambda c, x: c.ic(a=x), "ic node": lambda c, x: c.ic({x: 1}),
    "meas": lambda c, x: c.meas(a=x), "meas key": lambda c, x: c.meas({x: "MAX V(a)"}),
    "tran": lambda c, x: c.tran(x), "tran word": lambda c, x: c.tran(1, x),
    "ac": lambda c, x: c.ac("dec", x, 1, 1), "ac sweep": lambda c, x: c.ac(x, 1, 1, 1),
    "V": lambda c, x: c.V("a", 0, x), "pulse": lambda c, x: c.V("a", 0, pulse=(0, x)),
    "sin": lambda c, x: c.V("a", 0, sin=(0, x)), "exp": lambda c, x: c.V("a", 0, exp=(0, x)),
    "pwl": lambda c, x: c.V("a", 0, pwl=([0], [x])), "ac=": lambda c, x: c.V("a", 0, ac=x),
    "V key": lambda c, x: c.V("a", 0, 1, **{x: 1}), "subckt": lambda c, x: c.subckt(x, "a"),
    "pin": lambda c, x: c.subckt("s", x), "subckt value": lambda c, x: c.subckt("s", "a", r=x),
    "copy": lambda c, x: c.copy(x), "title": lambda c, x: Circuit(x),
    "value later": lambda c, x: setattr(c["R9"], "value", x),
    "model later": lambda c, x: setattr(c["D9"], "model", x),
    "key later": lambda c, x: (c["R9"].params.update({x: 1}), str(c)),
    "parameter later": lambda c, x: (c["R9"].params.update(tc=x), str(c)),
}


@pytest.mark.parametrize("place", PLACES)
def test_no_second_line_and_no_comment(place):
    for br in BREAKS:
        c = Circuit()
        c.R("q", 0, 1, name="R9")
        c.D("q", 0, "DM", name="D9")
        with pytest.raises(ValueError) as e:
            PLACES[place](c, f"1{br}R99 a 0 1")
        assert len(str(e.value).splitlines()) == 1


def test_card():
    c = Circuit()
    for bad in ("+ Rser=1", "R1 a 0 1\n.END\nR2 a 0 1", " \n", ""):
        with pytest.raises(ValueError, match="card"):
            c.card(bad)
    c.card("R1 a 0 1\n+ tc=1m\n")
    assert str(c) == "* circuit\nR1 a 0 1\n+ tc=1m\n.end\n"


# --- copies and changes


def test_copy_and_change():
    c = divider()
    s = c.subckt("S", "p")
    s.R("p", 0, 1)
    c.param(x=1)
    c.meas(m="MAX V(b)")
    text = str(c)
    v = c.copy("v")
    v["R_a_b"].value = 5
    v["R_a_b"].params["tc"] = 1e-3
    v.param(x=2)
    v.meas(m="MIN V(b)")
    v.tran(1)
    v.remove("R_b_0")
    next(x for x in v._items if str(x) == "S").R("p", 0, 2)
    assert str(c) == text
    assert str(v) == """* v
V_a_0 a 0 1
R_a_b a b 5 tc=0.001
.tran 0 1 0
.subckt S p
R_p_0 p 0 1
R_p_0_2 p 0 2
.ends S
.param x=2
.meas m MIN V(b)
.end
"""
    assert str(pickle.loads(pickle.dumps(v))) == str(v)
    with pytest.raises(KeyError, match="no part R9"):
        v.remove("R_a_b", "R9")
    assert "r_A_b" in v
    with pytest.raises(KeyError, match="stands for every use"):
        v["x1.r3"]


def test_cut():
    c = Circuit()
    c.M("d", "g", 0, "MM", name="M1")
    c.M("d", "g", 0, "NM", bulk="b", name="M2")
    c.X("d", "g", "S", name="X1")
    c.V("d", 0, 1, name="V1")
    assert c.cut("M1.d") == ("d", "M1_d")
    c.L(*c.cut("M1.S"), 1e-9, name="L1")
    assert c["M1"].nodes == ("M1_d", "g", "M1_S", "M1_S")  # the bulk goes with the source
    assert c["L1"].nodes == ("0", "M1_S")
    c.cut("M2.s")
    assert c["M2"].nodes == ("d", "g", "M2_s", "b")
    assert c.cut("X1.2") == ("g", "X1_2")
    assert c.cut("V1.+") == ("d", "V1_p")
    for bad in ("M1.x", "X1.3", "R1", "V1.1"):
        with pytest.raises((ValueError, KeyError)):
            c.cut(bad)


# --- what the reader finds, with the line in Python


def test_errors_name_the_python_line():
    def block(c):
        c.D("b", 0, "NOPE"); return here()
    c = divider()
    at = block(c)
    r = fastspice.run_many([c, divider()])
    assert [x.ok for x in r] == [False, True]
    assert r[0].declines[0]["python"] == at and f"made at {at}" in r[0].message
    assert not fastspice.plan(c) and fastspice.plan(c).declines[0]["python"] == at
    with pytest.raises(fastspice.ParseError, match="model NOPE not found") as e:
        fastspice.run(c)
    assert f"    made at {at}" in str(e.value).splitlines()


@pytest.mark.parametrize("make, key", [
    (lambda c, s: c.X("a", 0, "NOPE"), "lt:elem:X:unresolved"),
    (lambda c, s: c.X("a", 0, s), "lt:elem:X:ports"),
    (lambda c, s: c.B("b", 0, I="V(zz)"), "lt:expr:unknown-node"),
    (lambda c, s: c.K("L1", "L2", 1), "lt:elem:control-unresolved"),
    (lambda c, s: c.R("a", 0, 1, foo=1), "lt:elem:R:foo"),
    (lambda c, s: c.lib("nothere.lib"), "lt:include:missing"),
    (lambda c, s: c.card("* one\n* two\nD9 a 0 NOPE"), "lt:model:unresolved:D"),
    (lambda c, s: s.D("p", 0, "NOPE"), "lt:model:unresolved:D"),
])
def test_every_kind_of_finding(make, key):
    c = divider()
    s = c.subckt("S", "p")
    s.R("p", 0, 1)
    c.X("a", s)
    make(c, s); at = here()
    c.R("a", 0, 1e6)
    r = fastspice.run(c, raise_on_error=False)
    assert key in r.decline_keys
    made = make.__code__
    assert {f.get("python") for f in r.declines} == {f"{made.co_filename}:{made.co_firstlineno}"}, at


def said(c):
    with warnings.catch_warnings(record=True) as w:
        warnings.simplefilter("always")
        fastspice.run(c, raise_on_error=False); at = here()
    assert all(f"{x.filename}:{x.lineno}" == at for x in w)
    return [str(x.message) for x in w]


def test_nodes_with_one_connection(tmp_path):
    c = divider()
    for i in range(7):
        c.C(f"q{i}", 0, 1e-9)
    (w,) = said(c)
    assert "q0 (C_q0_0, test_circuit.py:" in w and "q5" not in w and "and 2 more" in w
    for name in (lambda c: c.meas(p="MAX V(Q)"), lambda c: c.card(".save V(q)"),
                 lambda c: c.card("R77 q 0 1k"), lambda c: c.R("b", 0, "{1k+V(q)*0}")):
        c = divider()
        c.C("q", 0, 1e-9)
        name(c)
        assert not said(c)
    c = Circuit()
    c.V("a", 0, 1)
    c.card("R1 a 0 1k")
    assert not said(c)  # ground
    c = divider()
    s = c.subckt("P", "x", "y", "z")
    s.R("x", "y", 1e3)
    s.R("z", 0, 1e3)
    x = c.X("a", None, None, s)
    assert x.nodes == ("a", "nc", "nc_2") and not said(c)
    c = divider()
    snubber(c, "b")
    c.remove("C_b_snub_0")
    assert "b_snub (R_b_b_snub" in said(c)[0]
    c.save(tmp_path / "f.net")
    assert not said(tmp_path / "f.net")


def test_another_simulator_is_refused():
    with pytest.raises(ValueError, match="another simulator"):
        fastspice.run(divider("my PSpice test"))
    c = divider()
    c.card(".control\nrun\n.endc")
    with pytest.raises(ValueError, match="another simulator"):
        str(fastspice.plan(c))


# --- decks from memory


@pytest.fixture
def board(tmp_path):
    (tmp_path / "models").mkdir()
    (tmp_path / "models" / "d.lib").write_text(".model DX D(Is=1e-12 Rs=0.1)\n")

    def make(name="board", folder=tmp_path, r=1e3):
        c = Circuit(name, folder)
        c.lib("models/d.lib")
        c.V("a", 0, sin=(0, 5, 1e3))
        c.R("a", "b", r)
        c.D("b", 0, "DX")
        c.tran(2e-3)
        c.meas(m="MAX V(b)")
        return c
    return make


def test_memory_is_the_saved_file(board, tmp_path, monkeypatch):
    before = sorted(os.listdir(tmp_path))
    monkeypatch.chdir(tmp_path)
    c = board("rc 4.7/x", ".")
    monkeypatch.chdir("models")  # the folder counts from when the circuit was made
    r = fastspice.run(c, vectors="all")
    assert r.deck == "rc 4.7/x" and sorted(os.listdir(tmp_path)) == before
    c.save(tmp_path / "s.net")
    equal(r, fastspice.run(tmp_path / "s.net", vectors="all"))
    p, q = fastspice.plan(c), fastspice.plan(tmp_path / "s.net")
    assert (p.structure_hash, p.content_hash) == (q.structure_hash, q.content_hash)
    assert p.inputs[1]["path"].endswith("d.lib")


def test_run_many_circuits_and_files(board, tmp_path):
    board("file").save(tmp_path / "file.net")
    out = tmp_path / "raw"
    out.mkdir()
    decks = [board(f"v{r}", r=r) for r in (10, 20, 30)] + [tmp_path / "file.net"]
    a = fastspice.run_many(iter(decks), jobs=1, vectors="all", raw_dir=out)
    b = fastspice.run_many(decks, jobs=4, vectors="all")
    for x, y in zip(a, b):
        equal(x, y)
    assert [os.path.basename(x.raw_path) for x in a] == ["v10.raw", "v20.raw", "v30.raw", "file.raw"]
    assert sorted(os.listdir(tmp_path)) == ["file.net", "models", "raw"]
    with pytest.raises(ValueError, match="same .raw"):
        fastspice.run_many([board(), board()], raw_dir=out)


def test_save_into_another_folder(board, tmp_path):
    away = tmp_path / "away"
    away.mkdir()
    c = board()
    c.save(away / "c.net")
    assert fastspice.run(away / "c.net").meas == fastspice.run(c).meas
    c.card('.include "models/d.lib"')
    c.save(tmp_path / "c.net")
    with pytest.raises(ValueError, match="not found: models.d.lib"):
        c.save(away / "d.net")
    assert not (away / "d.net").exists()


# --- decks from files


DECK = """board \u00e9
* supply
.param Rl=5 k = {Rl*2} ; load
.options reltol=1e-3 plotwinsize=0
Vin vin 0 24 AC 1 Rser=1m ; input
C_in vin 0 10u

L1 vin sw 5n
+ Rser=1m $ the loop
* between
+ Cpar=1p
R1 sw d R=10m
M1 d g 0 0 FET m=1
Vg g 0 PULSE(10 0 100n 5n 5n 1u 2u)
B1 x 0 V=V(d) * k
Rx x 0 {Rl}
.subckt cell p
R1 p 0 1k
.ends
X1 d cell
.model FET VDMOS(Vto=3 Kp=80)
.ic V(x)=1 V(d)=2
.meas tran peak MAX V(d)
.tran 0 300n 0 1n
.end
Rnot a deck
"""


@pytest.mark.parametrize("enc", ["utf-8", "latin-1", "utf-8-sig", "utf-16"])
@pytest.mark.parametrize("eol", ["\n", "\r\n"])
def test_load_and_save_keep_every_byte(tmp_path, enc, eol):
    raw = DECK.replace("\n", eol).encode(enc)
    (tmp_path / "a.net").write_bytes(raw)
    c = Circuit.load(tmp_path / "a.net")
    c.save(tmp_path / "b.net")
    assert (tmp_path / "b.net").read_bytes() == raw
    assert c.name == "a" and c.copy().name == "a" and str(pickle.loads(pickle.dumps(c))) == str(c)
    equal(fastspice.run(c, vectors="all"), fastspice.run(tmp_path / "a.net", vectors="all"))
    c["R1"].value = "20m"
    c.R("d", 0, "1\u03a9", name="R\u03a9")
    if enc != "utf-8":
        c.remove("R\u03a9")
    c.save(tmp_path / "b.net")
    new = raw.decode(enc).replace("R=10m", "R=20m")
    if enc == "utf-8":
        new = new.replace(".end" + eol, "R\u03a9 d 0 1\u03a9" + eol + ".end" + eol)
    assert (tmp_path / "b.net").read_bytes().decode(enc) == new


def test_only_what_changes_is_written_anew(tmp_path):
    (tmp_path / "a.net").write_text(DECK, encoding="utf-8")
    c = Circuit.load(tmp_path / "a.net", "strays")
    assert (c["l1"].value, c["Vin"].value, c["R1"].value) == ("5n", "24 AC 1", "10m")
    assert (c["M1"].model, c["M1"].nodes, c["X1"].model) == ("FET", ("d", "g", "0", "0"), "cell")
    assert c["L1"].params == {"Rser": "1m", "Cpar": "1p"} and c["B1"].params == {"V": "V(d) * k"}
    v = c.copy()
    v.param(Rl=7)
    v.options(reltol=1e-4)
    v["Vin"].value = 12
    v.remove("C_in")
    v["L1"].params["Rser"] = 2e-3
    del v["L1"].params["Cpar"]
    v["M1"].params["m"] = 2
    v.L(*v.cut("M1.d"), 5e-9, name="L_lead")
    v.model("FET", "VDMOS", Vto=2)
    v.ic(d=3)
    v.meas(peak="MAX V(M1_d)")
    v.tran(400e-9)
    new = DECK
    for a, b in [("Rl=5 k = {Rl*2} ; load", "Rl=7 k={Rl*2} ; load"), ("reltol=1e-3", "reltol=0.0001"),
                 ("0 24 AC 1 R", "0 12 R"), ("C_in vin 0 10u\n", ""),
                 ("5n\n+ Rser=1m $ the loop\n* between\n+ Cpar=1p", "5n Rser=0.002\n$ the loop\n* between"),
                 ("M1 d g 0 0 FET m=1", "M1 M1_d g 0 0 FET m=2"), ("Vto=3 Kp=80", "Vto=2"), ("V(d)=2", "V(d)=3"),
                 ("tran peak MAX V(d)", "peak MAX V(M1_d)"), (".tran 0 300n 0 1n", ".tran 0 4e-07 0"),
                 ("\n.end\n", "\nL_lead d M1_d 5e-09\n.end\n")]:
        assert new.count(a) == 1, a
        new = new.replace(a, b)
    assert str(v) == new and str(c) == DECK
    (tmp_path / "b.net").write_text(new, encoding="utf-8")
    equal(fastspice.run(v, vectors="all"), fastspice.run(tmp_path / "b.net", vectors="all"))


def test_what_a_loaded_deck_refuses(tmp_path):
    (tmp_path / "in.inc").write_text("Rin a 0 1\n")
    (tmp_path / "a.net").write_text("* t\n.inc in.inc\nV1 a 0 1\nB1 b 0 V=V(b)*0+V(a)\nB2 q 0 V=1\nR1 b 0 1k\n"
                                    "E1 y 0 VALUE={V(a)}\n.op\n.end\n")
    c = Circuit.load(tmp_path / "a.net")
    with pytest.raises(KeyError, match="in the file in.inc"):
        c["Rin"]
    with pytest.raises(ValueError, match="there is a part Rin already"):
        c.R("a", 0, 1, name="Rin")
    with pytest.raises(KeyError, match="inside a subcircuit"):
        c["X1.R1"]
    with pytest.raises(ValueError, match=r"B1 reads V\(b\) itself"):
        c.cut("B1.+")
    with pytest.raises(ValueError, match="E1 has no value of its own on its card"):
        c["E1"].value = 5
    assert c.node("a") == "a_2"
    c.C("typo", 0, 1e-9)
    (w,) = said(c)
    assert "typo" in w and "q" not in w  # q of the deck stays silent
    c["R1"].params["foo"] = 1; at = here()
    (f,) = [f for f in fastspice.plan(c).declines if "foo" in f["key"]]
    assert f["loc"].endswith("a.net:6") and "python" not in f, at
    for raw in (b"", b"t\nR1 a 0 1", b"t\nR1 a 0 1\n.end"):
        (tmp_path / "b.net").write_bytes(raw)
        c = Circuit.load(tmp_path / "b.net")
        c.V("a", 0, 1, name="V1")
        c.op()
        assert fastspice.run(c, vectors="all", raise_on_error=False).ok == bool(raw)
    with pytest.raises(FileNotFoundError):
        Circuit.load(tmp_path / "none.net")


def test_load_a_schematic(tmp_path):
    (tmp_path / "a.asc").write_text(
        "Version 4\nSHEET 1 880 680\nWIRE 96 96 0 96\nWIRE 256 96 176 96\nFLAG 0 176 0\n"
        "FLAG 256 160 0\nFLAG 256 96 out\nSYMBOL voltage 0 80 R0\nSYMATTR InstName V1\n"
        "SYMATTR Value PULSE(0 1 0 1u 1u 1m 2m)\nSYMBOL res 192 80 R90\nSYMATTR InstName R1\n"
        "SYMATTR Value 1k\nSYMBOL cap 240 96 R0\nSYMATTR InstName C1\nSYMATTR Value 100n\n"
        "TEXT 0 300 Left 2 !.tran 1m\\n.meas tran top MAX V(out)\n")
    c = Circuit.load(tmp_path / "a.asc")
    assert fastspice.run(c).meas == fastspice.run(tmp_path / "a.asc").meas
    c["R1"].value = "2k"
    c.save(tmp_path / "b.net")
    assert fastspice.run(c).meas["top"] < fastspice.run(tmp_path / "a.asc").meas["top"]
    assert Circuit.load(tmp_path / "b.net")["R1"].value == "2k"


def test_guide(tmp_path, monkeypatch):
    guide = os.path.join(os.path.dirname(__file__), "..", "..", "..", "docs", "USER-GUIDE.md")
    with open(guide, encoding="utf-8") as f:
        section = f.read().split("### 8.3 ")[1].split("\n## ")[0]
    monkeypatch.chdir(tmp_path)
    with open("leg.net", "w") as f:
        f.write(re.search(r"```text\n(\* leg.net.*?)```", section, re.S)[1])
    ns = {}
    for code in re.findall(r"```python\n(.*?)```", section, re.S):
        exec(compile(code, "guide.py", "exec"), ns)
    peaks = [r.meas["peak"] for r in fastspice.run_many(ns["variants"])]
    assert max(peaks[1:]) < peaks[0]
    ripple = [r.meas["ripple"] for r in fastspice.run_many(ns["converter"](n) for n in (1, 2, 4))]
    assert ripple[2] < 0.1 * ripple[1] < 0.1 * ripple[0]  # at a duty of 1/4 the ripple of 4 phases cancels
    assert os.path.exists("four.net")


def test_the_python_line_in_a_folder_behind_a_link(tmp_path):
    (tmp_path / "real").mkdir()
    try:
        (tmp_path / "link").symlink_to(tmp_path / "real", target_is_directory=True)
    except OSError:
        pytest.skip("no links here")
    c = Circuit("a", folder=tmp_path / "link")
    c.V("a", 0, 1)
    c.D("a", 0, "NOPE")
    c.op()
    c.save(tmp_path / "link" / "a.net")
    with pytest.raises(fastspice.ParseError, match="NOPE(.|\n)*made at .*test_circuit.py:"):
        fastspice.run(c)


def test_an_s_parameter_part_wired_by_port_names(tmp_path):
    rows = "".join(f"{f} 0 0 1 0 1 0 0 0\n" for f in range(5))
    (tmp_path / "t.s2p").write_text("! Port1: IN\n! Port2: U1 VDD\n# GHz S RI R 50\n" + rows)

    def part(x):
        c = Circuit("t", folder=tmp_path)
        c.V("a", 0, 1)
        c.R("b", 0, 1e3)
        c.card('.snp T "t.s2p"\nX1 ' + x)
        c.op()
        return c
    equal(fastspice.run(part('T "U1 VDD"=b in=a'), vectors="all"), fastspice.run(part("a b T"), vectors="all"))
    with pytest.raises(fastspice.ParseError, match="without a node"):
        fastspice.run(part("T in=a"))
