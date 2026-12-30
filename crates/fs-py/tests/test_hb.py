"""Harmonic balance in Python: `Result.hb`, `hb_steps`, `sidebands`, and `.net ... hb` as `SParams`."""
from __future__ import annotations

import cmath
import json
import math
import re
import warnings

import fastspice
import pytest
from conftest import ROOT

HB = ROOT / "tests" / "decks" / "hb"
EXAMPLES = ROOT / "docs" / "examples" / "hb"


def run(tmp_path, text, **kw):
    p = tmp_path / "t.net"
    p.write_text(text)
    return fastspice.run(p, vectors="all", **kw)


@pytest.fixture(params=["numpy", "lists"])
def arrays(request, monkeypatch):
    """Both ways the package keeps vectors."""
    if request.param == "lists":
        from fastspice import _api, _hb, _sparam
        for m in (_api, _hb, _sparam):
            monkeypatch.setattr(m, "_np", None)


@pytest.mark.parametrize("deck", ["cf_poly2", "cf_poly3", "cf_diode2", "cf_rlc", "rf_ip3"])
def test_lines_against_the_reference(deck, arrays):
    want = json.loads((HB / "expect" / f"{deck}.json").read_text())
    sp = fastspice.run(HB / f"{deck}.net", vectors="all").hb
    assert sp.tones == want["tones"] and sp.solved and sp.names[0] == "DC"
    # every line has the frequency its index says
    for f, k in zip(sp.f, sp.index):
        assert float(f) == pytest.approx(sum(i * t for i, t in zip(k, sp.tones)), rel=1e-12)
    for signal, lines in want["lines"].items():
        top = max(math.hypot(re_, im) for _, re_, im, _ in lines)
        for f, re_, im, tol in lines:
            got = sp.phasor(signal, f)
            assert abs(got - complex(re_, im)) <= 2e-5 * top + 3 * tol, (signal, f)
            assert sp.amplitude(signal, f) == abs(got)
        assert sp.dc(signal) == sp.phasor(signal, 0).real == sp.phasor(signal, "DC").real


def test_a_line_by_frequency_index_and_name():
    sp = fastspice.run(HB / "cf_poly2.net", vectors="all").hb
    # 1 mA * 0.2 * 3/4 * 0.5^2 * 0.4 at 2 f1 - f2, into 1 kohm with 10 pF
    want = 1e-3 * 0.2 * 0.75 * 0.25 * 0.4 / abs(1e-3 + 2j * math.pi * 9e6 * 10e-12)
    i = sp.line("2f1-f2")
    assert (float(sp.f[i]), sp.index[i], sp.names[i]) == (9e6, (2, -1), "2f1-f2")
    for ref in ("2f1-f2", "2F1 - F2", "-f2+2f1", (2, -1), (-2, 1), 9e6, 9000000, "f2-2f1"):
        assert sp.line(ref) == i, ref
        assert sp.amplitude("v(OUT)", ref) == pytest.approx(want, rel=1e-5)
    assert "f2-f1" in sp.names and (-1, 1) in sp.index
    for ref, why in ((9.5e6, "no line at 9500000.0 Hz; the nearest"), ((4, 0), "no line"),
                     ((1,), "one index per tone"), ("2f3", "is no line"), ("", "is no line"),
                     ("f1f2", "is no line"), (float("nan"), "no line")):
        with pytest.raises(ValueError, match=why):
            sp.line(ref)
    with pytest.raises(ValueError, match="vectors"):
        sp["V(nope)"]


COMMON = """* tones with a common period: 2 f1 = f2, so both mixes are one line
V1 a 0 SINE(0 0.3 10Meg)
V2 b a SINE(0 0.2 20Meg)
B1 0 out I=1e-3*(V(b)+0.5*V(b)**2)
R1 out 0 1k
.hb 10Meg 20Meg order=4,2 maxorder=4
.end
"""


def test_mixes_that_meet_are_one_line(tmp_path):
    sp = run(tmp_path, COMMON).hb
    f = [float(x) for x in sp.f]
    assert f == sorted(set(f)) and len(f) == len(sp.index)
    assert sp.line("2f1") == sp.line("f2") == sp.line(20e6)
    assert sp.line("2f1-f2") == 0
    # f2 itself and the square of f1 (cosine reference: sin^2 = 1/2 - cos/2)
    want = 0.2 * -1j - 0.5 * 0.3**2 / 2
    assert abs(sp.phasor("V(out)", "f2") - want) < 1e-6
    t, v = sp.waveform("V(out)")
    assert float(t[-1]) == pytest.approx(1e-7, rel=1e-12)
    for x, y in list(zip(t, v))[::37]:
        u = 0.3 * math.sin(2e7 * math.pi * x) + 0.2 * math.sin(4e7 * math.pi * x)
        assert float(y) == pytest.approx(u + 0.5 * u * u, abs=2e-6)


def test_waveform_of_two_tones(arrays):
    sp = fastspice.run(HB / "cf_poly2.net", vectors="all").hb
    t, v = sp.waveform("V(a)")
    assert sp.period() == pytest.approx(1e-6) and len(t) >= 257
    for x, y in list(zip(t, v))[::29]:
        want = 0.1 + 0.5 * math.sin(2e7 * math.pi * x) + 0.4 * math.sin(2.2e7 * math.pi * x)
        assert float(y) == pytest.approx(want, abs=1e-6)
    # own times, and the difference of two nodes
    at = [0.0, 1.23e-8, 5e-7]
    _, a = sp.waveform("V(a)", at)
    _, m = sp.waveform("V(m)", at)
    x = [complex(p) - complex(q) for p, q in zip(sp["V(a)"], sp["V(m)"])]
    _, d = sp.waveform(x, at)
    assert [float(q) for q in d] == pytest.approx([float(p) - float(q) for p, q in zip(a, m)])
    t, v = sp.waveform("V(a)", start=1e-7, stop=2e-7, points=11)
    assert len(v) == 11 and float(t[0]) == 1e-7
    for bad in (dict(stop=-1.0), dict(points=1), dict(stop=1.0), dict(t=[0.0], points=3)):
        with pytest.raises(ValueError):
            sp.waveform("V(a)", **bad)


def test_waveform_is_that_of_the_wave_file(tmp_path, cli):
    """The sum over the lines against `.hb ... wave`, which the engine writes."""
    from conftest import run_cli
    text = (HB / "cf_poly2.net").read_text().replace("maxorder=3", "maxorder=3 wave")
    deck = tmp_path / "w.net"
    deck.write_text(text)
    out = run_cli(cli, deck, tmp_path / "out", "--raw-double")
    raw = fastspice._native._read_raw(str(out.deck.with_suffix(".wave.raw")))
    cols = {n: memoryview(b).cast("d").tolist() for n, _, b in raw["plots"][0]}
    sp = fastspice.run(deck, vectors="all").hb
    _, v = sp.waveform("V(out)", cols["time"])
    assert [float(x) for x in v] == pytest.approx(cols["V(out)"], abs=1e-12)


def test_no_common_period(tmp_path):
    sp = run(tmp_path, "* t\nV1 a 0 SINE(0 1 1Meg)\nV2 b a SINE(0 1 1.4142135623Meg)\n"
             "R1 b 0 1k\n.hb 1Meg 1.4142135623Meg order=2\n.end\n").hb
    assert sp.period() is None
    with pytest.raises(ValueError, match="no common period"):
        sp.waveform("V(b)")
    assert len(sp.waveform("V(b)", stop=1e-6)[0]) >= 257


def test_levels(tmp_path):
    sp = run(tmp_path, "* t\nV1 a 0 2 SINE(2 1 1Meg)\nR1 a 0 50\n.hb 1Meg order=3\n.end\n").hb
    assert sp.dbv("V(a)", "f1") == pytest.approx(-3.0103, abs=1e-4)
    assert sp.dbv("V(a)", 0) == pytest.approx(6.0206, abs=1e-4)
    # 1 V peak at 50 ohm is 10 mW
    assert sp.dbm("V(a)", "f1", z=50) == pytest.approx(10, abs=1e-9)
    assert sp.dbm("P(R1)", 1e6) == pytest.approx(10, abs=1e-9)
    assert sp.dbm("P(R1)", "DC") == pytest.approx(10 * math.log10(80), abs=1e-9)
    every = sp.dbm("V(a)", z=50)
    assert float(every[1]) == sp.dbm("V(a)", "f1", z=50) and len(every) == len(sp)
    assert math.isnan(sp.dbm("P(V1)")[1])
    with pytest.raises(ValueError, match="delivers"):
        sp.dbm("P(V1)", "f1")
    with pytest.raises(ValueError, match="resistance"):
        sp.dbm("V(a)", "f1")
    with pytest.raises(ValueError, match="(?i)v\\(nope\\).*vectors"):
        sp.dbm("V(nope)", "f1", z=50)
    with pytest.raises(ValueError, match="resistance"):
        sp.dbm("V(a)")
    assert [r["name"] for r in sp.table("V(a)")] == ["DC", "f1"]
    assert sp.table("V(a)")[1]["phase_deg"] == pytest.approx(-90)


def test_measures_are_those_of_meas_hb():
    """Every number bit for bit as the `.meas hb` cards of the two examples."""
    r = fastspice.run(EXAMPLES / "amp_ip3.cir", vectors="all")
    s = r.hb_steps
    assert len(s) == 2 and [p.params for p in s] == [{"pin": -40.0}, {"pin": -30.0}]
    tones = (100e6, 101e6)
    with warnings.catch_warnings():
        warnings.simplefilter("error")  # two levels: the slope is checked, nothing to say
        assert list(s.ip3("P(RL)", tones)) == r.meas["oip3"]
        assert list(s.ip3("P(RL)", ("f1", "f2"), input="-P(V1)")) == r.meas["iip3"]
        assert list(s.ip2("P(RL)")) == r.meas["oip2"]
        assert list(s.gain("P(RL)", "f1", "-P(V1)")) == r.meas["gain"]
    # one level cannot show the slope: said, as the card does
    with pytest.warns(UserWarning, match="slope not checked"):
        assert s[0].ip3("P(RL)", tones) == r.meas["oip3"][0]
    r = fastspice.run(EXAMPLES / "amp_p1db.cir", vectors="all")
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        s = r.hb_steps
        assert list(s.thd("V(out)", "f1")) == r.meas["dist"]
        assert list(s.dbm("P(RL)", 100e6)) == r.meas["pout"]
        assert list(s.gain("V(out)", "f1", "V(s)")) == r.meas["gain"]
        assert list(s.p1db("P(RL)", "f1", "-P(V1)")) == r.meas["p1"]
        assert r.steps[3].hb.thd("V(out)", "f1") == r.meas["dist"][3]
        with pytest.raises(ValueError, match="not reached"):
            fastspice.HbSteps(s[:5]).p1db("P(RL)", "f1", "-P(V1)")
    with pytest.raises(ValueError, match="stepped"):
        r.hb


def test_power_through_a_worker_result(tmp_path):
    """`P(name)` also needs the names of the currents: they are in the result of `vectors=` runs."""
    r = run(tmp_path, "* t\nV1 a 0 SINE(0 1 1Meg)\nR1 a 0 50\n.hb 1Meg order=3\n.end\n")
    assert r.hb.dbm("P(R1)", "f1") == pytest.approx(10, abs=1e-9)
    with pytest.raises(ValueError, match="P\\(R9\\)|r9"):
        r.hb.dbm("P(R9)", "f1")


def test_warnings_of_the_run_reach_python(tmp_path):
    clip = ("* hard clipping\nV1 a 0 SINE(0 5 1Meg)\nR1 a b 100\nD1 b 0 DX\nD2 0 b DX\n"
            ".model DX D(IS=1e-14)\n.hb 1Meg order=5\n.end\n")
    r = run(tmp_path, clip)
    assert any(n["severity"] == "warning" and "too few harmonics" in n["message"]
               for n in r.notices)
    with pytest.warns(UserWarning, match="too few harmonics"):
        sp = r.hb
    assert sp.solved and len(sp.warnings) == 1
    assert any("lines above the order" in m for m in sp.notices)
    assert all(m.startswith("NOTICE: .hb: ") for m in sp.notices)
    # the same line is one notice of the run
    assert sum("too few harmonics" in n["message"] for n in r.notices) == 1
    with pytest.warns(UserWarning, match="^the run itself .*the value is an estimate"):
        assert 0 < sp.thd("V(b)", "f1") < 1


UNSOLVED = """* x^2 - x + a sin = 0 has a solution up to a = 1/4 only
V1 in 0 SINE(0 {a} 1Meg)
B1 out 0 I=V(out)*V(out)-V(out)+V(in)
.step param a list 0.1 0.3
.hb 1Meg order=31
.end
"""


def test_a_point_without_a_solution(tmp_path):
    r = run(tmp_path, UNSOLVED)
    assert r.ok and r.exit_code == 1
    with pytest.warns(UserWarning, match="no solution at"):
        s = r.hb_steps
    assert [p.solved for p in s] == [True, False]
    assert cmath.isnan(s[1].phasor("V(out)", "f1"))
    assert "NO SOLUTION" in repr(s[1]) and "1 without" in repr(s)
    with pytest.warns(UserWarning, match="no value"):
        v = s.dbm("V(out)", "f1", z=50)
    assert v[0] == v[0] and v[1] != v[1]


def test_sidebands_of_ac():
    r = fastspice.run(HB / "ss_mixer.net", vectors="all")
    sb = r.sidebands
    assert (sb.kind, sb.tones, sb.input) == ("ac", [1e8], (0,))
    assert "V(out)" in sb.signals and sb.sidebands("v(out)") == [(0,), (1,), (-1,)]
    assert list(sb.get("V(out)", -1)) == list(r.vectors["V(out@-1)"]) == list(sb["V(out)"][(-1,)])
    assert list(sb.get("V(out)")) == list(r.vectors["V(out)"])
    i = [float(f) for f in sb.f].index(111e6)
    assert complex(sb.get("V(out)", "-1")[i]) == pytest.approx(r.meas["conv"], rel=1e-6)
    assert float(sb.frequency(-1)[i]) == pytest.approx(11e6)
    with pytest.raises(ValueError, match="fs_hbside"):
        sb.get("V(out)", 2)
    with pytest.raises(ValueError, match="one index per tone"):
        sb.get("V(out)", (1, 1))
    with pytest.raises(ValueError, match="sidebands"):
        r.hb


def test_sidebands_of_noise():
    r = fastspice.run(HB / "nz_mixer.net", vectors="all")
    sb = r.sidebands
    assert (sb.kind, sb.input) == ("noise", (1,))
    i = [float(f) for f in sb.f].index(min((float(f) for f in sb.f), key=lambda f: abs(f - 1e6)))
    assert float(sb.get("gain", -1)[i]) == pytest.approx(r.meas["image"], rel=1e-5)
    assert list(sb.get("gain")) == list(sb.get("gain", 1)) == list(r.vectors["gain"])
    assert float(sb.frequency(1)[0]) == pytest.approx(1e8 + 100)
    assert float(sb.get("V(nfssb)")[i]) == pytest.approx(r.meas["nf"], rel=1e-5)


def test_noise_too_close_to_an_oscillator(tmp_path):
    """Where strong flicker noise leaves the noise unknown there is NaN, in the vectors and in `.meas`."""
    r = run(tmp_path, """* flicker noise pulls the frequency
C1 t 0 1n
L1 t m 1u Rser=0
R9 m 0 100
C9 m 0 1u
B1 t 0 I=-1.2e-2*V(t)-2e-3*V(t)**2+3e-3*V(t)**3
V2 y 0 5
R2 y m 1Meg
D1 m 0 DX
.model DX D(IS=1e-9 N=2 KF=1e-3 AF=1)
.hb 5Meg osc=V(t) order=15
.noise V(t) V2 dec 5 1 1Meg hb
.meas noise big MAX V(ssb)
.meas noise all INTEG V(onoise)
.meas noise far MAX V(ssb) FROM 100k TO 1Meg
.end
""")
    ssb = [float(v) for v in r.vectors["V(ssb)"]]
    assert math.isnan(ssb[0]) and math.isfinite(ssb[-1])
    assert math.isnan(r.meas["big"]) and math.isnan(r.meas["all"])
    assert r.meas["far"] == pytest.approx(max(v for v, f in zip(ssb, r.vectors["frequency"]) if f > 99e3))
    assert any("these rows are NaN" in m for m in r.steps[0].messages)
    # the noise beside one line: no sidebands
    with pytest.raises(ValueError, match="no sidebands"):
        r.sidebands


def test_warnings_of_the_small_signal_and_the_ports(tmp_path):
    clip = ("* hard clipping\nV1 a 0 SINE(0 5 1Meg) AC 1\nR1 a b 100\nD1 b 0 DX\nD2 0 b DX\n"
            ".model DX D(IS=1e-14)\n.hb 1Meg order=5\n.ac lin 2 100k 200k hb\n.end\n")
    with pytest.warns(UserWarning, match="too few harmonics"):
        sb = run(tmp_path, clip).sidebands
    assert sb.warnings
    ports = ("* the same between ports\nV1 a 0 TONE(1Meg dbm=25) Rser=50\nR1 a b 10\nD1 b 0 DX\n"
             "D2 0 b DX\nV2 b 0 TONE(1Meg dbm=-20) Rser=50\n.model DX D(IS=1e-14)\n"
             ".net V1 V2 hb\n.hb 1Meg order=3\n.end\n")
    r = run(tmp_path, ports)
    with pytest.warns(UserWarning, match=r"^\.net hb: too few harmonics"):
        assert r.sparam.large_signal


def test_large_signal_sparams(tmp_path):
    r = fastspice.run(HB / "ls_mixer.net", vectors="all")
    assert len(r.steps) == 3
    sp = r.steps[1].sparam
    assert (sp.n, sp.z0, sp.ports, list(sp.f)) == (2, [50.0, 50.0], ["v1", "v2"], [110e6])
    assert complex(sp.s[0][1][0]) == complex(r.steps[1].vectors["S21(v1)"][0])
    assert "large-signal" in sp.large_signal[0]
    assert "port 1 v1: driven alone with -10 dBm at 110000000 Hz" in sp.large_signal
    assert "different frequencies" in sp.large_signal[3]
    # the algebra of linear networks is wrong with them: said
    with pytest.warns(UserWarning, match="large-signal"):
        sp.renormalize(75)
    with pytest.warns(UserWarning, match="large-signal"):
        sp.cascade(sp)
    sp.write(tmp_path / "x.s2p")
    with pytest.warns(UserWarning, match="large-signal"):
        q = fastspice.SParams.read(tmp_path / "x.s2p")
    assert q.large_signal == sp.large_signal
    with pytest.raises(ValueError, match="no .hb analysis"):
        r.steps[0].hb


def test_other_runs_have_no_lines(tmp_path):
    r = run(tmp_path, "* rc\nV1 a 0 AC 1\nR1 a b 1k\nC1 b 0 1n\n.ac dec 5 1k 1meg\n.end\n")
    for what in ("hb", "sidebands"):
        with pytest.raises(ValueError, match="no "):
            getattr(r, what)
    r = fastspice.run(HB / "cf_poly2.net", vectors=["V(out)"])
    with pytest.raises(ValueError, match="vectors=\"all\""):
        r.hb


def test_every_public_deck_names_its_lines():
    """The log line against the rows of every small `.hb` deck."""
    n = 0
    for p in sorted(HB.glob("cf_*.net")) + [HB / "src_tone.net", HB / "rf_blocker.net"]:
        r = fastspice.run(p, vectors="all", raise_on_error=False)
        assert r.ok, (p.name, r.message)
        for st in r.steps:
            line = [m for m in st.messages if m.startswith(".hb: tones ")]
            assert len(line) == 1 and re.search(r", lines 0(:0)* ", line[0]), p.name
            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                sp = st.hb
            for f, k in zip(sp.f, sp.index):
                f1 = sum(i * t for i, t in zip(k, sp.tones))
                assert abs(float(f) - f1) <= 1e-12 * sum(abs(i) * t for i, t in zip(k, sp.tones))
            n += 1
    assert n >= 10
