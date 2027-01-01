"""A Circuit in Study, tolerance, optimize, emc, ddr, link, settle, load_state and with hosts=: the results of its
file, without the file, and those of the time of the call when the Circuit changes later."""
import dataclasses

import pytest

import fastspice
import test_emc
import test_state
import test_study_hosts as study_decks
from fastspice import Circuit
from test_hosts import undated, wheel_only  # noqa: (a fixture)

HOSTS = ["local?jobs=1", "local?jobs=2"]


def study(d, out, **how):
    return [dataclasses.asdict(r) for r in fastspice.Study(d, goals={"v": (None, 2.4)}, **how).run_batch(
        [{"R1": 9e3 + 10 * k} for k in range(8)] + [{"D1(IS)": 1e-12}])], None


def tolerance(d, out, **how):
    r = fastspice.tolerance(d, {"R*": "1%", "D1(IS)": "50%"}, {"v": {"min": 2.4}}, runs=20, starts=1,
                            alternative={"D1": {"low": {"model": "low", "file": str(out / "other.lib")}}}, **how)
    return (r.report, str(r), r.runs), [r.save_run]


def optimize(d, out, **how):
    r = fastspice.optimize(d, {"Ra": {"min": 1e3, "max": 1e5, "series": "E24"}}, {"v": {"max": 1.0}}, **how)
    return (r.report, str(r)), None


def emc(d, out):
    r = fastspice.emc(d, **test_emc.PLAN, jobs=2)
    return (r.report, str(r), r.runs), [r.save_run, r.save_deck]


CASES = {"study": (study, study_decks.DECK), "tolerance": (tolerance, study_decks.DECK),
         "optimize": (optimize, study_decks.DECK),
         "emc": (emc, (test_emc.EXAMPLES / "sensor.cir").read_text())}


@pytest.fixture
def both(tmp_path):
    (tmp_path / "parts.lib").write_text(".model dm D(IS=1e-14)\n")
    (tmp_path / "other.lib").write_text(".model low D(IS=1e-9)\n")

    def make(text):
        file = tmp_path / "a.net"  # the path that the Circuit has for the reader too
        file.write_text(text)
        return file, Circuit.load(file)
    return make


@pytest.mark.parametrize("case", CASES)
def test_a_circuit_is_its_file(case, both, tmp_path):
    what, text = CASES[case]
    file, c = both(text)
    a, again = what(file, tmp_path)
    for k, f in enumerate(again or ()):
        f(1, tmp_path / f"a{k}.out")
    file.unlink()
    b, again = what(c, tmp_path)
    assert a == b
    c.card("Rnew nowhere 0 {this is no value}")
    for k, f in enumerate(again or ()):
        f(1, tmp_path / f"b{k}.out")
        old, new = ((tmp_path / f"{x}{k}.out").read_bytes() for x in "ab")
        assert old == new or undated(old) == undated(new)  # the time in the header of a .raw
    assert not file.exists()


@pytest.mark.parametrize("case", ["study", "tolerance", "optimize"])
def test_on_hosts(case, both, tmp_path, cli):
    what, text = CASES[case]
    file, c = both(text)
    file.unlink()
    assert what(c, tmp_path)[0] == what(c, tmp_path, hosts=HOSTS, exe=str(cli))[0]


@pytest.mark.parametrize("exe", [True, False])
def test_run_many_on_hosts(both, tmp_path, cli, exe):
    file, c = both(study_decks.DECK)
    decks = [c, file, c.copy("b")]
    decks[2]["R1"].value = 5e3
    kw = dict(vectors="all", raw_dir=tmp_path)
    here = fastspice.run_many([c, decks[2]], vectors="all")
    kw = dict(kw, exe=str(cli)) if exe else kw
    there = fastspice.run_many([decks[0], decks[2]], hosts=HOSTS, estimates={"b": 2.0}, **kw)
    for a, b in zip(here, there):
        assert a.ok and b.ok and a.meas == b.meas and a.deck == b.deck and b.host
        assert all((a.vectors[k] == b.vectors[k]).all() for k in a.vectors)
    assert here[0].meas != here[1].meas and (tmp_path / "b.raw").exists()


def test_settle_and_load_state(both, tmp_path):
    file, c = both(test_state.BUCK)
    a = fastspice.settle(file)
    file.unlink()
    b = fastspice.settle(c)
    c.save(tmp_path / "x.net")
    b.save(tmp_path / "s.fst")
    s = fastspice.load_state(tmp_path / "s.fst", c)
    c["R1"].value = 1
    step = dict(params={"Vs": 11}, sources={"Vg": "PULSE(0 5 0 100n 100n 3u 10u)"})
    want = a.run(50e-6, **step).vectors
    for t in (b, s):
        got = t.run(50e-6, **step).vectors
        assert all((want[k] == got[k]).all() for k in want)


@pytest.mark.parametrize("case", CASES)
def test_errors_name_the_python_line(case, both, tmp_path):
    what, text = CASES[case]
    _, c = both(text)
    c.D("a", 0, "NOPE")
    line = "test_circuit_studies.py:%d" % (test_errors_name_the_python_line.__code__.co_firstlineno + 4)
    with pytest.raises(Exception, match="NOPE") as e:
        what(c, tmp_path)
    assert str(e.value).count("made at") == 1 and line in str(e.value)
