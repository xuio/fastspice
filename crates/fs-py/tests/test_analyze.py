"""fastspice.analyze: the CLI's `fastspice analyze` (crate fs-analysis) from Python."""
from __future__ import annotations

import json
import math
import subprocess

import pytest

import fastspice

# RC low-pass (tau = 1 ms) on a 10 kHz square wave: the cycle mean settles to 0.5 V after
# about tau * ln(0.5 / (1e-3 * 0.5)) = 6.9 ms (tol 1e-3 of max |V(out)|)
DECK = """* analyze pytest: RC low-pass on a 10 kHz square wave
V1 in 0 PULSE(0 1 0 1n 1n 50u 100u)
R1 in out 10k
C1 out 0 100n
.tran 0 10m 0 1u
.end
"""


@pytest.fixture(scope="module")
def raw(tmp_path_factory):
    d = tmp_path_factory.mktemp("analyze")
    deck = d / "rc.net"
    deck.write_text(DECK)
    r = fastspice.run(str(deck), raw_dir=d)
    assert r.raw_path is not None
    return r


def test_settle_matches_closed_form(raw):
    rep = fastspice.analyze("settle", raw, ["V(out)"], period_from="V(in)")
    assert rep["format"] == "fastspice-analysis-1"
    assert rep["kind"] == "settle"
    run = rep["runs"][0]
    assert run["settled"] is True
    assert abs(run["cycles"]["period"] - 100e-6) < 1e-9
    s = run["signals"][0]
    pred = 1e-3 * math.log(0.5 / (1e-3 * s["scale"]))
    assert abs(s["settle_time"] - pred) <= 3 * 100e-6
    assert rep["summary"]["all_settled"] is True


def test_not_settled_is_a_result_not_an_exception(raw):
    rep = fastspice.analyze("settle", raw.raw_path, ["V(out)"], period_from="V(in)", to=3e-3,
                            fail=True)
    assert rep["summary"]["all_settled"] is False
    assert rep["runs"][0]["settle_time"] is None
    assert any(n.startswith("not settled") for n in rep["runs"][0]["notices"])


def test_errors_raise_analysis_error(raw, tmp_path):
    with pytest.raises(fastspice.AnalysisError) as e:
        fastspice.analyze("settle", raw.raw_path, ["V(nope)"])
    assert e.value.exit_code == 2
    with pytest.raises(fastspice.AnalysisError) as e:
        fastspice.analyze("settle", str(tmp_path / "missing.raw"), ["V(out)"])
    assert e.value.exit_code == 4
    with pytest.raises(fastspice.AnalysisError):
        fastspice.analyze("nosuchkind", raw.raw_path, ["V(out)"])


def test_same_json_as_the_cli(raw, cli):
    argv = fastspice._analysis.analyze_args("settle", raw, ["V(out)"], freq=10e3, cycles=6,
                                            metrics=["mean", "rms"])
    assert argv[-1] == "--json" and "--metrics" in argv and "mean,rms" in argv
    p = subprocess.run([str(cli), "analyze", *argv], capture_output=True, text=True, timeout=120)
    assert p.returncode == 0, p.stderr
    assert json.loads(p.stdout) == fastspice.analyze("settle", raw, ["V(out)"], freq=10e3,
                                                      cycles=6, metrics=["mean", "rms"])


def test_jitter_of_the_source_clock(raw):
    # V(in) is an ideal 10 kHz PULSE (edges on breakpoints): period 100 us, no period jitter
    rep = fastspice.analyze("jitter", raw, ["V(in)"], edges="both", bins=10)
    assert rep["kind"] == "jitter"
    assert rep["options"]["edges"] == "both" and rep["options"]["ref"] == "fit"
    s = rep["runs"][0]["signals"][0]
    assert s["status"] == "ok"
    assert abs(s["period"]["mean"] - 100e-6) < 1e-12
    # both edges on the T/2 grid: the TIE is the DCD, high 50u + 1n, low 50u - 1n: +-0.5 ns
    assert abs(s["tie"]["rms"] - 0.5e-9) < 1e-12
    assert abs(s["dcd"]["dcd"] - 1e-9) < 1e-12
    assert abs(s["dcd"]["duty_cycle"] - (50e-6 + 1e-9) / 100e-6) < 1e-6
    assert sum(s["tie"]["histogram"]["counts"]) == s["edges"]
    with pytest.raises(fastspice.AnalysisError) as e:
        fastspice.analyze("jitter", raw, ["V(in)"], data=True)
    assert e.value.exit_code == 2
