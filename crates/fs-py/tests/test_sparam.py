"""S-parameters of a run and Touchstone files (`fastspice.SParams`)."""
from __future__ import annotations

import math

import fastspice
import pytest

PAD = """* T pad, unequal reference impedances
V1 a 0 AC 1 Rser=50
V2 b 0 Rser={z2}
R1 a m 30
R2 m b 70
C3 m 0 1n
R3 m 0 200
.net V1 V2
{extra}
.ac dec 5 1k 100meg
.end
"""


def deck(tmp_path, z2=75, extra=""):
    p = tmp_path / "pad.net"
    p.write_text(PAD.format(z2=z2, extra=extra))
    return p


def flat(x):
    return [complex(z) for m in x for r in m for z in r]


def test_result_and_file(tmp_path):
    r = fastspice.run(deck(tmp_path), vectors="all")
    sp = r.sparam
    assert list(r.sparams) == ["v1"]
    assert (sp.n, sp.z0, sp.ports) == (2, [50.0, 75.0], ["v1", "v2"])
    f = [complex(x).real for x in r.vectors["frequency"]]
    assert list(sp.f) == f and len(f) > 20
    # the layout: s[k][i-1][j-1] is Sij; Z and H as the engine's own vectors
    for name, m in (("S", sp.s), ("Z", sp.z), ("Y", sp.y), ("H", sp.h)):
        for i in (1, 2):
            for j in (1, 2):
                v = r.vectors[f"{name}{i}{j}(v1)"]
                assert [complex(x) for x in v] == [complex(m[k][i - 1][j - 1])
                                                   for k in range(len(f))], (name, i, j)
    # different impedances: version 2, and the same bits back
    p = tmp_path / "x.s2p"
    with pytest.warns(UserWarning, match="version 2"):
        sp.write(p)
    q = fastspice.SParams.read(p)
    assert flat(q.s) == flat(sp.s) and list(q.f) == f and q.z0 == [50.0, 75.0]


def test_steps_and_errors(tmp_path):
    p = deck(tmp_path, "{z}", ".step param z list 50 60")
    r = fastspice.run(p, vectors="all")
    assert [s.sparam.z0 for s in r.steps] == [[50.0, 50.0], [50.0, 60.0]]
    with pytest.raises(ValueError, match="steps"):
        r.sparam
    with pytest.raises(ValueError, match="vectors"):
        fastspice.run(deck(tmp_path), vectors=["V(b)"]).sparam
    q = tmp_path / "rc.net"
    q.write_text("* rc\nV1 a 0 AC 1\nR1 a b 1k\nC1 b 0 1n\n.ac dec 5 1k 1meg\n.end\n")
    r = fastspice.run(q, vectors="all")
    assert r.sparams == {}
    with pytest.raises(ValueError, match="no network"):
        r.sparam


def test_own_data(tmp_path):
    s = [[[0.5 + 0.25j]], [[1 / 3 - 0.1j]]]
    p = fastspice.SParams([1e3, 2e3], s, 75)
    assert abs(complex(p.z[0][0][0]) - 75 * (1.5 + 0.25j) / (0.5 - 0.25j)) < 1e-12
    p.write(tmp_path / "y.s1p", "ma")
    q = fastspice.SParams.read(tmp_path / "y.s1p")
    assert all(math.isclose(abs(a - b), 0, abs_tol=1e-15) for a, b in zip(flat(q.s), flat(s)))
    with pytest.raises(ValueError, match="shape"):
        fastspice.SParams([1e3], s)
    with pytest.raises(ValueError):
        p.h
    with pytest.raises(ValueError, match="format"):
        p.write(tmp_path / "y.s1p", "xy")


LNA = """# GHZ S MA R 50
1 0.9 -30 6 150 0.1 60 0.8 -20
2 0.3 -120 3 80 0.05 50 0.4 -60
1 0.8 0.5 40 0.3
2 1.0 0.4 90 0.2
"""


def near(a, b, tol):
    a, b = flat(a.s), flat(b.s)
    assert len(a) == len(b) and all(abs(x - y) <= tol for x, y in zip(a, b))


def test_tools(tmp_path):
    (tmp_path / "lna.s2p").write_text(LNA)
    amp = fastspice.SParams.read(tmp_path / "lna.s2p")
    cable = fastspice.SParams([1e9, 2e9], [[[0.1, 0.6 - 0.5j], [0.6 - 0.5j, 0.05j]]] * 2, 60)
    # de-embedding undoes a chain and embedding; renormalizing goes there and back
    chain = cable.cascade(amp).cascade(cable.flip())
    assert chain.z0 == [60, 60]
    near(chain.deembed({1: cable, 2: cable}).renormalize(50), amp, 1e-12)
    both = {(1, 2): (fastspice.SParams([1e9, 2e9], [[[0, 0.1, 0.8, 0], [0.1, 0, 0, 0.7],
                                                    [0.8, 0, 0, 0.1], [0, 0.7, 0.1, 0]]] * 2),
                     (1, 2), (3, 4))}
    near(amp.embed(both).deembed(both), amp, 1e-12)
    near(amp.renormalize([20, 130]).renormalize(50), amp, 1e-14)
    # the same numbers and names as the command line
    q = amp.quantities(gs=0.2j)
    cli = fastspice.analyze("sparam", tmp_path / "lna.s2p", gs="0.2,90")["runs"][0]
    assert list(q) == list(cli["data"])
    for k in ("K", "S21_db", "CL_r"):
        assert [float(x) for x in q[k]] == cli["data"][k]
    n = amp.noise(circles=[1.5])
    assert [float(x) for x in n["NFmin_db"]] == [0.8, 1.0] and float(n["CN1.5dB_r"][0]) > 0
    assert list(amp.noise_f) == [1e9, 2e9] and list(amp.nfmin) == [0.8, 1.0]
    assert abs(complex(amp.gopt[1]) - 0.4j) < 1e-15 and list(amp.nf) == list(n["NF_db"])
    assert cable.noise() is None and cable.nf is None
    # the noise block survives a file, and a change of the reference impedance
    amp.renormalize(75).write(tmp_path / "b.s2p")
    b = fastspice.SParams.read(tmp_path / "b.s2p").renormalize(50).noise()
    assert abs(float(b["Gopt_mag"][0]) - 0.5) < 1e-14 and abs(float(b["Rn_ohm"][0]) - 15) < 1e-12
    # checks: an amplifier is not passive
    c = amp.check()
    assert not c["ok"] and c["list"][0]["name"] == "passivity"
    assert amp.check(require=["passivity"], passivity=100)["ok"]
    assert cable.check(require="reciprocity")["ok"]
    for bad in (lambda: amp.check(foo=1), lambda: amp.deembed({3: cable}),
                lambda: amp.deembed({(1, 2): cable}), lambda: amp.quantities(gs=1),
                lambda: amp.mixed("1"), lambda: amp.select([3])):
        with pytest.raises(ValueError):
            bad()


def test_mixed_mode(tmp_path):
    t = 0.6 - 0.7j
    pair = fastspice.SParams([1e9], [[[0, 0, t, 0], [0, 0, 0, t], [t, 0, 0, 0], [0, t, 0, 0]]])
    m = pair.mixed("1-2,3-4")
    assert (m.modes, m.z0) == (["d1", "d2", "c1", "c2"], [100, 100, 25, 25])
    assert abs(complex(m.s[0][1][0]) - t) < 1e-15
    with pytest.warns(UserWarning, match="version 2"):
        m.write(tmp_path / "m.s4p")
    r = fastspice.SParams.read(tmp_path / "m.s4p")
    assert r.modes == m.modes and flat(r.s) == flat(m.s)
    near(r.single_ended(), pair, 1e-15)
    # other references are those of the lines, before or after the modes
    n = m.renormalize(75)
    assert n.z0 == [150, 150, 37.5, 37.5]
    near(n, pair.renormalize(75).mixed("1-2,3-4"), 1e-14)
    d = m.select("d1,d2")
    assert (d.modes, d.ports, d.z0) == (None, ["d1", "d2"], [100, 100])
    with pytest.raises(ValueError):
        m.flip()


def test_noise(tmp_path):
    p = deck(tmp_path)
    text = p.read_text()
    assert fastspice.run(p, vectors="all").sparam.nf is None
    p.write_text(text.replace(".net V1 V2", ".net V1 V2 noise=1"))
    r = fastspice.run(p, vectors="all")
    sp = r.sparam
    assert list(sp.noise_f) == list(sp.f)
    for name, v in (("NF", sp.nf), ("NFmin", sp.nfmin), ("Rn", sp.rn), ("Gopt", sp.gopt)):
        assert [complex(x) for x in r.vectors[f"{name}(v1)"]] == [complex(x) for x in v], name
    # a file keeps the parameters; the noise figure at 50 ohm follows from them
    with pytest.warns(UserWarning, match="version 2"):
        sp.write(tmp_path / "n.s2p")
    q = fastspice.SParams.read(tmp_path / "n.s2p")
    assert list(q.nfmin) == list(sp.nfmin)
    for a, b in ((q.nf, sp.nf), (q.rn, sp.rn), (q.gopt, sp.gopt)):
        assert len(a) == len(b) and all(abs(x - y) < 1e-7 * (1 + abs(y)) for x, y in zip(a, b))
    # isolated ports: no noise parameters, a file without a noise block
    p.write_text("* t\nV1 a 0 AC 1 Rser=50\nV2 b 0 Rser=50\nR1 a 0 30\nR2 b 0 70\n"
                 ".net V1 V2 noise=1\n.ac lin 2 1k 2k\n.end\n")
    sp = fastspice.run(p, vectors="all").sparam
    assert all(math.isinf(x) for x in sp.nf) and all(math.isnan(x) for x in sp.rn)
    sp.write(tmp_path / "i.s2p")
    assert fastspice.SParams.read(tmp_path / "i.s2p").nf is None


def test_impossible_noise(tmp_path):
    # NFmin = -1 dB and Rn < 0; the noise figure was -1.798 dB for a source of 0.5
    (tmp_path / "b.s2p").write_text("# MHZ S RI R 50\n1000 0 0 2 0 0 0 0 0\n1000 -1.0 0 0 -0.1\n")
    with pytest.warns(UserWarning, match="no real two-port"):
        sp = fastspice.SParams.read(tmp_path / "b.s2p")
    assert math.isnan(sp.nf[0]) and math.isnan(sp.noise(gs=0.5)["NF_db"][0])


def test_noise_next_to_a_shunt(tmp_path):
    # A 32 ohm shunt behind 1 nH at 1 Hz, F = 1 + 64/32 for 64 ohm; NFmin, Gopt and Rn do not hold it
    p = tmp_path / "s.net"
    p.write_text("* t\nV1 a 0 AC 1 Rser=64\nV2 b 0 Rser=64\nL1 a b 1n Rser=0\nR1 b 0 32\n.temp 16.85\n"
                 ".net V1 V2 noise=1\n.ac lin 2 1 2\n.end\n")
    sp = fastspice.run(p, vectors="all").sparam
    want = 10 * math.log10(3)
    assert all(abs(x - want) < 1e-5 for x in sp.nf)
    assert all(abs(x - want) < 1e-5 for x in sp.noise()["NF_db"])
    assert all(math.isnan(x) for x in sp.noise(gs=0.5)["NF_db"])
    with pytest.warns(UserWarning, match="left out"):
        sp.write(tmp_path / "s.s2p")
    assert fastspice.SParams.read(tmp_path / "s.s2p").nf is None


def test_impedance_along_a_line(tmp_path):
    """50 ohm, then 75 ohm at the end of a 1 ns line: r = 0.2 from 2 ns on."""
    p = tmp_path / "line.net"
    p.write_text("* line\nV1 a 0 AC 1 Rser=50\nT1 a 0 b 0 Z0=50 Td=1n\nR1 b 0 75\n.net V1\n"
                 ".ac lin 500 10meg 5g\n.end\n")
    sp = fastspice.run(p, vectors="all").sparam
    d = sp.tdr(1, tol=0.2, speed=1.5e8)
    ohm = dict(zip(d["data"]["t_s"], d["data"]["ohm"]))
    assert abs(min(ohm.items(), key=lambda x: abs(x[0] - 1e-9))[1] - 50) < 0.1
    assert abs(d["data"]["ohm"][-1] - 75) < 0.1
    assert not d["ok"] and len(d["places"]) == 1
    at = d["places"][0]["from_s"]
    assert abs(at - 2e-9) < d["rise_s"]
    assert sp.tdr(target=50, tol=0.6)["ok"]
    with pytest.raises(ValueError, match="shortest edge"):
        sp.tdr(rise=1e-12)
