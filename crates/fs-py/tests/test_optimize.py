"""fastspice.optimize: the optimizer without files."""
import pytest

import fastspice

DECK = """* divider
.param Ra=10k
V1 in 0 5
R1 in out {Ra}
R2 out 0 1k
.op
.meas op v max V(out)
.meas op i max -I(V1)
.end
"""


@pytest.fixture
def deck(tmp_path):
    p = tmp_path / "a.cir"
    p.write_text(DECK)
    return p


PARAM = {"Ra": {"min": "1k", "max": 100e3, "start": 1e4, "series": "E24"},
         "R2": {"values": [1e3, 2e3, "3k"]}}


def test_finds_the_best_pair(deck, tmp_path):
    r = fastspice.optimize(deck, PARAM, {"v": {"min": 1.2}, "i": "minimize"}, jobs=2)
    pairs = [(5 / (a * 10 ** e + b), a * 10 ** e, b)
             for a in (1, 1.1, 1.2, 1.3, 1.5, 1.6, 1.8, 2, 2.2, 2.4, 2.7, 3, 3.3, 3.6, 3.9, 4.3,
                       4.7, 5.1, 5.6, 6.2, 6.8, 7.5, 8.2, 9.1)
             for e in (3, 4) for b in (1e3, 2e3, 3e3)
             if 5 * b / (a * 10 ** e + b) >= 1.2]
    i, a, b = min(pairs)
    assert r.ok and r.result == "met" and r.reason == "all_combinations"
    assert r.best == {"Ra": pytest.approx(a), "R2": b}
    assert r.goals["i"] == pytest.approx(i, rel=1e-6)
    assert r.runs == r.designs == 49 * 3
    assert "not proven" in str(r)
    assert [p.name for p in tmp_path.iterdir()] == ["a.cir"]  # no files


def test_jobs_change_nothing_and_conditions_count(deck):
    def go(jobs):
        return fastspice.optimize(deck, {"Ra": {"min": 1e3, "max": 1e5}}, {"v": {"max": 1.0}},
                                  condition={"V1": [4, 5, 6]}, jobs=jobs, seed=3)
    a, b = go(1), go(4)
    assert a.report == b.report
    assert a.ok and a.runs == 3 * a.report["designs_with_check"]
    assert a.report["goals"][0]["at"] == "V1=6"


def test_missed_limit(deck):
    r = fastspice.optimize(deck, PARAM, {"v": {"min": 4.5}})
    assert not r.ok and r.result == "missed" and r.best["R2"] == 3e3
    assert r.goals["v"] == pytest.approx(3.75)


def test_errors(deck, tmp_path):
    for param, goal, part in [
        ({"Rx": {"min": 1, "max": 2}}, {"v": "minimize"}, "Rx"),
        (PARAM, {"w": "minimize"}, "no .meas"),
        (PARAM, {}, "no goal"),
        ({"Ra": {"min": 1, "max": 2, "integer": 1}}, {"v": "minimize"}, "true or false"),
    ]:
        with pytest.raises(ValueError, match=part):
            fastspice.optimize(deck, param, goal)
    with pytest.raises(TypeError, match="Ra"):
        fastspice.optimize(deck, {"Ra": object()}, {"v": "minimize"})
    with pytest.raises(fastspice.StudyError) as e:
        fastspice.optimize(tmp_path / "no.cir", PARAM, {"v": "minimize"})
    assert e.value.exit_code == 4


def test_tolerance_check(deck, tmp_path):
    goal = {"v": {"min": 1.2}, "i": "minimize"}
    plain = fastspice.optimize(deck, PARAM, goal)
    r = fastspice.optimize(deck, PARAM, goal, tolerance={"R*": "5%"}, tolerance_runs=50, jobs=2)
    assert plain.ok and plain.tolerance is None and plain.report["tolerance"] is None
    assert r.best == plain.best and r.designs == plain.designs  # the check changes nothing
    t = r.tolerance
    assert isinstance(t, fastspice.TolResult)
    assert not r.ok and r.result == "met" and t.ok is False
    assert r.report["tolerance"]["status"] == "missed"
    assert r.report["tolerance"]["part"] in ("r1", "r2")
    assert "TOLERANCE CHECK MISSED" in str(r) and str(t) in str(r)
    assert t.yield_["boards"] == 50
    set_ = {k.lower(): v for k, v in t.runs[0]["set"]}
    assert set_["ra"] == r.best["Ra"]
    # a run of it again, with the values of the best design
    t.save_run(5, tmp_path / "x.raw")
    assert (tmp_path / "x.raw").is_file()
    # room for the tolerance
    r = fastspice.optimize(deck, PARAM, {"v": {"min": 1.0, "max": 4}}, tolerance={"R1": "0.1%"},
                           tolerance_runs=400, min_yield=0.99)
    assert r.ok and r.tolerance.ok
    # no design that meets the limits: no check
    r = fastspice.optimize(deck, PARAM, {"v": {"min": 4.5}}, tolerance={"R*": "5%"})
    assert r.result == "missed" and r.tolerance is None
    assert r.report["tolerance"]["status"] == "not_run"
    with pytest.raises(ValueError, match="R9"):
        fastspice.optimize(deck, PARAM, goal, tolerance={"R9": "5%"})


def test_real_parts_from_a_list(tmp_path):
    (tmp_path / "more.lib").write_text(".subckt big a b\nR1 a b 300\n.ends\n")
    p = tmp_path / "p.cir"
    p.write_text("* t\nV1 in 0 5\nR1 in out 1k\nX1 out 0 res\nX2 out 0 res r=2k\n"
                 ".subckt res a b params: r=1k\nR1 a b {r}\n.ends\n"
                 ".op\n.meas op v max V(out)\n.end\n")
    parts = {"r": [{"part": "res", "cost": 1}, {"part": "res r=2k", "cost": 2}, {"part": "open"},
                   {"part": "big", "file": str(tmp_path / "more.lib"), "cost": 4}]}
    param = {"X1": {"parts": "r"}, "X2": {"parts": "r"}}
    ohm = {"res": 1e3, "res r=2k": 2e3, "open": float("inf"), "big": 300}
    price = {"res": 1, "res r=2k": 2, "open": 0, "big": 4}

    def v(a, b):
        return 5 / (1 + 1e3 * (1 / ohm[a] + 1 / ohm[b]))
    # every pair, by hand
    cost, _ = min((price[a] + price[b], v(a, b)) for a in ohm for b in ohm if v(a, b) <= 1.4)
    goal = {"v": {"max": 1.4}, "total.cost": "minimize"}
    r = fastspice.optimize(p, param, goal, parts=parts, tolerance={"R1": "1%"}, tolerance_runs=20)
    assert r.goals["total.cost"] == cost and r.report["proven"] and "PROVEN" in str(r)
    assert r.goals["v"] == pytest.approx(v(r.best["X1"], r.best["X2"]), rel=1e-6)
    assert fastspice.optimize(p, param, {"v": {"max": 1.4}, "total": {"cost": "minimize"}},
                              parts=parts).best == r.best
    # a run of the check has the parts that were found
    r.tolerance.save_run(3, tmp_path / "x.raw")
    assert (tmp_path / "x.raw").is_file()
    none = fastspice.optimize(p, param, {"v": {"max": 0.5}}, parts=parts)
    assert none.result == "missed" and none.best == {} and not none.ok
