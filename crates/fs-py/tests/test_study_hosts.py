"""hosts= of Study, tolerance and optimize: several workers give the numbers of one."""
import dataclasses

import pytest

import fastspice

from test_hosts import wheel_only  # noqa: (a fixture)

DECK = """* clamp
.param Ra=10k
V1 in 0 5
R1 in out {Ra}
R2 out 0 10k
D1 out k dm
R3 k 0 100k
.lib parts.lib
.tran 1u
.meas tran v find V(out) at 0.5u
.meas tran i max -I(V1)
.end
"""
TWO = ["local?jobs=1", "local?jobs=2"]


@pytest.fixture
def deck(tmp_path):
    (tmp_path / "parts.lib").write_text(".model dm D(IS=1e-14)\n")
    (tmp_path / "other.lib").write_text(".model low D(IS=1e-9)\n")
    p = tmp_path / "a.cir"
    p.write_text(DECK)
    return p


def study(deck, **how):
    s = fastspice.Study(deck, goals={"v": (None, 2.4)}, **how)
    runs = [{"R1": 9e3 + 10 * k} for k in range(40)] + [{"V1": "4.7"}, {"D1(IS)": 1e-12}]
    # twice: the connections stay
    return [[dataclasses.asdict(r) for r in s.run_batch(b)] for b in (runs, runs[::-1])]


def tolerance(deck, **how):
    r = fastspice.tolerance(
        deck, {"R*": "1%", "D1(IS)": "50%"}, {"v": {"min": 2.4}}, runs=40, seed=7, starts=1,
        alternative={"D1": {"low": {"model": "low", "file": str(deck.parent / "other.lib")}}},
        **how)
    return r.report, str(r), r.runs


def optimize(deck, **how):
    r = fastspice.optimize(
        deck, {"Ra": {"min": 1e3, "max": 1e5, "series": "E24"}, "R2": {"values": [1e3, 1e4]}},
        {"v": {"max": 1.0}, "i": "minimize"}, seed=3, condition={"V1": [4, 5]}, **how)
    return r.report, str(r)


@pytest.mark.parametrize("what", [study, tolerance, optimize])
def test_two_workers_give_the_numbers_of_one(what, deck, cli, capfd):
    want = repr(what(deck, jobs=1))
    capfd.readouterr()
    assert repr(what(deck, hosts=TWO, exe=str(cli))) == want
    ends = [ln for ln in capfd.readouterr().err.splitlines() if " run(s), " in ln]
    assert len(ends) == 2, "both took part"
    assert repr(what(deck, hosts="local", exe=str(cli))) == want


@pytest.mark.parametrize("what", [study, tolerance, optimize])
def test_without_the_program(what, deck, wheel_only):  # noqa:
    want = repr(what(deck, jobs=1))
    assert repr(what(deck, hosts=TWO)) == want


def test_wrong_input(deck, cli, wheel_only):  # noqa:
    for what in (study, tolerance, optimize):
        with pytest.raises(ValueError, match="jobs"):
            what(deck, jobs=2, hosts="local", exe=str(cli))
        with pytest.raises(ValueError, match="hosts="):
            what(deck, exe=str(cli))
        with pytest.raises(ValueError, match="qos= needs exe="):
            what(deck, hosts="local?qos=background")
    s = fastspice.Study(deck, hosts="local", exe=str(cli))
    with pytest.raises(ValueError, match="did you mean r1"):
        s.run_batch([{}, {"R11": 1}])
    assert s.run_batch([{}])[0].ok
