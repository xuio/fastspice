"""fastspice.emc: an EMC test plan without files."""
import json
import subprocess

import pytest

import fastspice
from conftest import ROOT

EXAMPLES = ROOT / "docs" / "examples" / "emc"

# the plan docs/examples/emc/sensor.toml as Python data
CARDS = ["Iemc_i 0 sig PWL({emc_t0} 0 {emc_t0+1u} {emc_level*emc_sign} "
         "{emc_t0+9u} {emc_level*emc_sign} {emc_t0+10u} 0)"]
PLAN = dict(
    port={"sensor": {"wires": ["sig"], "outside": ["Vs", "Rs"], "kind": "signal"}},
    passed={"reading": {"signal": "V(adc)", "min": 2.0, "max": 3.0}},
    test={"current": {"type": "own", "cards": CARDS, "length": "10u",
                      "levels": ["0.1m", "1m", "10m"], "needed": "1m", "find": "lowest"}},
    variant={"filter": {"C1": "100n"}},
)


@pytest.fixture
def deck(tmp_path):
    p = tmp_path / "sensor.cir"
    p.write_bytes((EXAMPLES / "sensor.cir").read_bytes())
    return p


def test_a_sensor(deck, tmp_path):
    r = fastspice.emc(deck, **PLAN, jobs=3, html=tmp_path / "r.html")
    assert r.ok is False and r.word == "FAIL"
    bad, = r.failed
    row = bad["rows"][bad["worst"]]
    # 0.5 V / 1 kohm, found within 5 %
    assert row["passes_to"] <= 0.5e-3 < row["fails_from"] <= 1.05 * row["passes_to"]
    assert [t["word"] for t in r.tests if t["variant"] == "filter"] == ["PASS"]
    assert "FAILED" in str(r) and r.not_covered
    assert "<svg" in (tmp_path / "r.html").read_text(encoding="utf-8")
    assert sorted(p.name for p in tmp_path.iterdir()) == ["r.html", "sensor.cir"]  # no journal
    t = r.table()
    assert [(x["variant"], x["word"]) for x in t] == [(None, "FAIL"), ("filter", "PASS")]
    # a run of the search again, with waveforms and as a deck
    n = row["run"]
    r.save_run(n, tmp_path / "bad.raw")
    assert (tmp_path / "bad.raw").exists() and (tmp_path / "bad.log").exists()
    r.save_deck(n, tmp_path / "bad.cir")
    assert "Iemc_i" in (tmp_path / "bad.cir").read_text()
    with pytest.raises(ValueError, match="no run"):
        r.save_run(10**6, tmp_path / "x.raw")
    with pytest.raises(fastspice.StudyError):
        r.save_deck(n, deck)  # not over the board


def test_same_as_the_command_line(deck, tmp_path, cli):
    (tmp_path / "sensor.toml").write_bytes((EXAMPLES / "sensor.toml").read_bytes())
    a = fastspice.emc(deck, **PLAN, jobs=1)
    b = fastspice.emc(tmp_path / "sensor.toml", jobs=4)
    names = {"plan": "", "deck": ""}
    assert {**a.report, **names} == {**b.report, **names} and a.runs == b.runs
    p = subprocess.run([cli, "emc", "sensor.toml", "--json"], cwd=tmp_path, capture_output=True)
    assert p.returncode == 7 and json.loads(p.stdout) == b.report
    lines = (tmp_path / "sensor.runs.jsonl").read_text().splitlines()[1:]
    assert [json.loads(x) for x in lines] == b.runs


def test_tuning(deck, tmp_path):
    whole = fastspice.emc(deck, **PLAN)
    a, b = (fastspice.emc(deck, **PLAN, tune=x) for x in (True, whole))
    assert a.ok is b.ok is False
    assert [x.report["tune"]["sorted"] for x in (a, b)] == [False, True]
    n = b.report["tune"]["fail"]
    assert b.runs[-1] == whole.runs[n] and len(b.runs) < len(whole.runs)
    # a result that ended early hands on the order it was given
    c = fastspice.emc(deck, **PLAN, tune=b)
    assert c.report == b.report
    b.save_run(n, tmp_path / "bad.raw")
    assert (tmp_path / "bad.raw").exists()
    deck.write_text(deck.read_text().replace("1p", "100n"))
    good = {**PLAN, "variant": None}
    r = fastspice.emc(deck, **good, tune=c)
    assert r.ok is True and r.report["tune"]["fail"] is None
    assert r.tests == fastspice.emc(deck, **good).tests


def test_parts_of_a_plan(deck):
    r = fastspice.emc(deck, **PLAN, only="current", at="sensor", condition={"temp": [0, 50]})
    assert {x["condition"] for x in r.runs} == {0, 1}
    quiet = {**PLAN, "passed": {"reading": {"signal": "V(adc)", "min": 2.6}}}
    r = fastspice.emc(deck, **quiet)
    assert r.ok is False and r.report["broken"] and not r.failed


def test_a_preset(deck):
    r = fastspice.emc(deck, **PLAN, preset="61000-6-1", leave_out=["surge"], only="current")
    kinds = {(x["type"], x["place"]) for x in r.left_out}
    assert ("esd", "enclosure") in kinds and ("", "AC supply") in kinds
    assert not any("UNCONFIRMED" in n for n in r.notices)
    with pytest.raises(ValueError, match="there are 61000-6-1"):
        fastspice.emc(deck, **PLAN, preset="x")


def test_wrong_plans(deck, tmp_path):
    for change, why in [
        ({"port": None}, "no .port.NAME."),
        ({"test": {"brust": {"levels": [1]}}}, "did you mean burst"),
        ({"passed": None}, "nothing says what must not happen"),
        ({"only": "x"}, "no such test"),
        ({"jobs": 0}, "at least 1"),
    ]:
        with pytest.raises(ValueError, match=why):
            fastspice.emc(deck, **{**PLAN, **change})
    with pytest.raises(ValueError, match="is a plan file: passed belongs into it"):
        fastspice.emc(tmp_path / "a.toml", passed={"a": {}})
    with pytest.raises(fastspice.StudyError) as e:
        fastspice.emc(tmp_path / "none.cir", **PLAN)
    assert e.value.exit_code == 4
