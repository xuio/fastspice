"""fastspice.analyze("power"): P / RMS / S / PF / DPF / Q1 of V-I pairs, efficiency and the
IEC 61000-3-2 verdict from Python (CLI `fastspice analyze power`, crate fs-analysis)."""
from __future__ import annotations

import math

import pytest

import fastspice

# 325 V / 50 Hz on R = 100 ohm and R-L (50 ohm, wL = 50 ohm: 45 deg). Closed forms:
# P(R) = P(RL) = 325^2 / 200 = 528.125 W, PF(RL) = 1/sqrt 2, Q1(RL) = 528.125 var,
# source pair P = 1056.25 W, PF = 2/sqrt 5.
DECK = """* analyze power pytest: R and R-L on 325 V / 50 Hz
V1 a 0 SIN(0 325 50)
R1 a 0 100
Rl a b 50
L1 b 0 0.15915494309189535
.tran 0 200m 0 10u
.options plotwinsize=0
.end
"""

PAIRS = ["r=V(a);I(R1)", "rl=V(a);I(Rl)", "in=V(a);-I(V1)"]


@pytest.fixture(scope="module")
def raw(tmp_path_factory):
    d = tmp_path_factory.mktemp("analyze_power")
    deck = d / "rl.net"
    deck.write_text(DECK)
    r = fastspice.run(str(deck), raw_dir=d)
    assert r.raw_path is not None
    return r


def by_name(run):
    return {p["name"]: p for p in run["pairs"]}


def rel(a, b):
    return abs(a - b) / abs(b)


def test_power_matches_closed_forms(raw):
    rep = fastspice.analyze("power", raw, PAIRS, freq=50, window_cycles=5,
                            input="in", output="r")
    assert rep["format"] == "fastspice-analysis-1"
    assert rep["kind"] == "power"
    run = rep["runs"][0]
    assert run["status"] == "ok"
    p = by_name(run)
    assert rel(p["r"]["p"], 528.125) < 2e-5
    assert rel(p["rl"]["p"], 528.125) < 2e-5
    assert rel(p["in"]["p"], 1056.25) < 2e-5
    assert abs(p["r"]["pf"] - 1.0) < 1e-9
    assert rel(p["rl"]["pf"], 1 / math.sqrt(2)) < 2e-5
    assert abs(p["rl"]["phi1"] - 45.0) < 1e-3
    assert rel(p["rl"]["q1"], 528.125) < 1e-4  # trapezoid phase error of L at 10 us
    assert rel(p["in"]["pf"], 2 / math.sqrt(5)) < 2e-5
    eff = run["efficiency"]
    assert rel(eff["eta"], 0.5) < 2e-5
    assert abs(eff["loss"] - (p["in"]["p"] - p["r"]["p"])) < 1e-9
    assert rep["summary"]["all_ok"] is True


def test_no_settled_window_is_a_result_not_an_exception(raw):
    rep = fastspice.analyze("power", raw.raw_path, PAIRS[:1], freq=50, to=30e-3, fail=True)
    assert rep["summary"]["all_ok"] is False
    assert rep["runs"][0]["status"] == "failed"


def test_iec_class_a_sine_passes(raw):
    rep = fastspice.analyze("power", raw, ["in=V(a);-I(V1)"], freq=50, iec61000_3_2="A")
    iec = rep["runs"][0]["iec61000_3_2"]
    assert iec["class"] == "A"
    assert iec["pass"] is True


def test_errors_raise_analysis_error(raw, tmp_path):
    with pytest.raises(fastspice.AnalysisError) as e:
        fastspice.analyze("power", raw.raw_path, ["p=V(a)"])
    assert e.value.exit_code == 2
    with pytest.raises(fastspice.AnalysisError) as e:
        fastspice.analyze("power", str(tmp_path / "missing.raw"), PAIRS[:1])
    assert e.value.exit_code == 4
