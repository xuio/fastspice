"""fastspice.tolerance: the tolerance study without files."""
import json
import os
import subprocess

import pytest

import fastspice

DECK = """* divider
V1 in 0 5
R1 in out 10k
R2 out 0 10k
.op
.meas op v max V(out)
.end
"""


@pytest.fixture
def deck(tmp_path):
    p = tmp_path / "a.cir"
    p.write_text(DECK)
    return p


TOL = {"V1": "2%", "R*": {"tol": "1%"}}
GOAL = {"v": {"min": 2.46, "max": 2.54}}


def test_divider(deck, tmp_path):
    r = fastspice.tolerance(deck, TOL, GOAL, runs=200, jobs=2)
    assert r.ok is False and 0.5 < r.yield_["value"] < 1
    assert len(r.failed) == 200 - r.yield_["good"]
    q = {x["name"]: x["share"] for x in r.budget["v"]["quantities"]}
    assert q["v1"] == pytest.approx(8 / 9, abs=0.05)
    assert r.budget["v"]["explained"] == pytest.approx(1, abs=1e-3)
    lo, hi = r.worst["v"]
    assert lo["value"] == pytest.approx(4.9 * 0.99 / 2)
    assert hi["value"] == pytest.approx(5.1 * 1.01 / 2)
    assert "YIELD" in str(r) and "worst found" in str(r)
    assert [p.name for p in tmp_path.iterdir()] == ["a.cir"]  # no files
    # every run as a row
    t = r.table()
    assert len(t) == len(r.runs) == r.report["runs"]
    x = t[hi["run"]]
    assert x["v"] == hi["value"] and x["v1"] == pytest.approx(5.1) and x["r1"] == 9900
    # one run again, with waveforms
    bad = r.failed[0]["run"]
    r.save_run(bad, tmp_path / "bad.raw")
    assert (tmp_path / "bad.raw").exists() and "v:" in (tmp_path / "bad.log").read_text()
    with pytest.raises(ValueError, match="no run"):
        r.save_run(10**6, tmp_path / "x.raw")


def test_same_as_the_command_line(deck, tmp_path):
    a = fastspice.tolerance(deck, TOL, GOAL, runs=30, seed=4, jobs=1, min_yield=0.9)
    b = fastspice.tolerance(deck, TOL, GOAL, runs=30, seed=4, jobs=3, min_yield=0.9)
    assert a.report == b.report and a.runs == b.runs
    exe = os.environ.get("FS_BIN_EXE_fastspice")
    if not exe:
        pytest.skip("no fastspice binary")
    (tmp_path / "s.toml").write_text(
        'deck = "a.cir"\nruns = 30\nseed = 4\n[tolerance]\nV1 = "2%"\n"R*" = "1%"\n'
        '[goal]\nv = { min = 2.46, max = 2.54 }\n[yield]\nmin = 0.9\n')
    p = subprocess.run([exe, "tol", "s.toml", "--json"], cwd=tmp_path, capture_output=True)
    c = json.loads(p.stdout)
    assert p.returncode == (0 if a.ok else 7)
    assert {**c, "source": ""} == {**a.report, "source": ""}
    lines = (tmp_path / "s.runs.jsonl").read_text().splitlines()[1:]
    assert [json.loads(x) for x in lines] == a.runs


def test_groups_alternatives_and_one_part_of_the_study(deck):
    r = fastspice.tolerance(
        deck, {"V1": "0.1%"}, GOAL, runs=20, only="mc",
        group={"pair": {"parts": ["R1", "R2"], "tol": "5%", "ratio": "0.1%"}},
        alternative={"R2": {"11k": {"value": "11k"}}})
    assert r.ok and r.yield_["good"] == 20 and r.budget["v"] is None and r.worst["v"] == []
    a, = r.alternatives
    assert a["name"] == "R2=11k" and a["good_only_in_deck"] == 20
    assert a["goals"][0]["difference"] == pytest.approx(5 * 11 / 21 - 2.5, abs=1e-3)


@pytest.mark.parametrize("folder", [".", "boards", "other"])
def test_model_file_from_any_folder(tmp_path, monkeypatch, folder):
    """Paths count from the current folder; a file only beside the deck is found as its .lib cards are."""
    for d in ("boards", "other"):
        (tmp_path / d).mkdir()
    (tmp_path / "boards/a.cir").write_text(
        DECK.replace(".op", "D1 out 0 dm\n.model dm D(IS=1e-14)\n.op"))
    (tmp_path / "boards/low.lib").write_text(".model low D(IS=1e-9)\n")
    monkeypatch.chdir(tmp_path / folder)
    near = os.path.relpath(tmp_path / "boards")
    got = [
        fastspice.tolerance(os.path.join(near, "a.cir"), {"R*": "1%"}, runs=20, only="mc", jobs=2,
                            alternative={"D1": {"low": {"model": "low", "file": file}}}).alternatives
        for file in (os.path.join(near, "low.lib"), "low.lib", str(tmp_path / "boards/low.lib"))]
    assert got[0][0]["name"] == "D1=low" and got[0] == got[1] == got[2]


def test_errors(deck, tmp_path):
    for kw, part in [
        ({"tolerance": {"Rx": "1%"}}, "Rx"),
        ({"tolerance": {}}, "nothing varies"),
        ({"tolerance": TOL, "goal": {"w": {"max": 1}}}, "no .meas"),
        ({"tolerance": TOL, "only": "all"}, "budget, worst or mc"),
        ({"tolerance": TOL, "min_yield": 0.9}, "goal"),
    ]:
        with pytest.raises(ValueError, match=part):
            fastspice.tolerance(deck, **kw)
    with pytest.raises(fastspice.StudyError) as e:
        fastspice.tolerance(tmp_path / "no.cir", TOL)
    assert e.value.exit_code == 4
