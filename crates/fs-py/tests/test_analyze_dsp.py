"""fastspice.analyze("distortion" | "noise"): spectral analyses from Python (CLI `fastspice
analyze distortion | noise`, crate fs-analysis)."""
from __future__ import annotations

import json
import math
import subprocess
from pathlib import Path

import pytest

import fastspice

# a sine with a 10 % third harmonic (THD = 0.1 exactly) and two sines for the Welch bands
DECK = """* analyze distortion / noise pytest
B1 a 0 V=sin(2*pi*1k*time)+0.1*sin(2*pi*3k*time)
B2 n 0 V=0.3*sin(2*pi*10k*time)+0.1*sin(2*pi*37k*time)
R1 a 0 1k
R2 n 0 1k
.tran 0 5m 0 0.2u
.options plotwinsize=0
.end
"""

NZ_RC = Path(__file__).resolve().parents[3] / "tests" / "decks" / "noise" / "nz_rc.net"


@pytest.fixture(scope="module")
def raw(tmp_path_factory):
    d = tmp_path_factory.mktemp("dsp")
    deck = d / "dsp.net"
    deck.write_text(DECK)
    r = fastspice.run(str(deck), raw_dir=d)
    assert r.raw_path is not None
    return r


def test_thd_of_a_known_sine(raw):
    rep = fastspice.analyze("distortion", raw, ["V(a)"], freq=1e3, harmonics=5)
    assert rep["kind"] == "distortion"
    s = rep["runs"][0]["signals"][0]
    assert abs(s["fundamental"]["amplitude"] - 1) < 1e-4
    assert abs(s["thd"] / 0.1 - 1) < 1e-3
    assert abs(s["harmonics"][1]["amplitude"] - 0.1) < 1e-4  # H3
    assert rep["summary"]["all_ok"] is True


def test_welch_bands_repeat_the_flag(raw):
    argv = fastspice._analysis.analyze_args("noise", raw, ["V(n)"],
                                            band=[(5e3, 15e3), (30e3, 45e3)])
    assert argv.count("--band") == 2
    rep = fastspice.analyze("noise", raw, ["V(n)"], fs=1e6, band=[(5e3, 15e3), (30e3, 45e3)])
    b = rep["runs"][0]["signals"][0]["bands"]
    assert abs(b[0]["rms"] / (0.3 / math.sqrt(2)) - 1) < 1e-2
    assert abs(b[1]["rms"] / (0.1 / math.sqrt(2)) - 1) < 1e-2


@pytest.mark.skipif(not NZ_RC.exists(), reason="tests/ tree not present")
def test_noise_spectrum_integration_matches_ltspice(tmp_path):
    deck = tmp_path / "nz_rc.net"
    deck.write_text(NZ_RC.read_text())
    r = fastspice.run(str(deck), raw_dir=tmp_path)
    rep = fastspice.analyze("noise", r, ["V(onoise)"], band=(100, 30e3))
    assert rep["options"]["input"] == "noise_spectrum"
    # LTspice .meas noise a2 INTEG V(onoise) FROM 100 TO 30k
    assert abs(rep["runs"][0]["signals"][0]["bands"][0]["rms"] / 6.26164e-07 - 1) < 2e-5


def test_errors_raise_and_negative_is_a_result(raw, tmp_path):
    with pytest.raises(fastspice.AnalysisError) as e:
        fastspice.analyze("distortion", raw, ["V(nope)"])
    assert e.value.exit_code == 2
    with pytest.raises(fastspice.AnalysisError) as e:
        fastspice.analyze("noise", raw, ["V(n)"], segment=1000)
    assert e.value.exit_code == 2
    with pytest.raises(fastspice.AnalysisError) as e:
        fastspice.analyze("distortion", str(tmp_path / "missing.raw"), ["V(a)"])
    assert e.value.exit_code == 4


def test_same_json_as_the_cli(raw, cli):
    argv = fastspice._analysis.analyze_args("distortion", raw, ["V(a)"], freq=1e3, window="hann")
    p = subprocess.run([str(cli), "analyze", *argv], capture_output=True, text=True, timeout=120)
    assert p.returncode == 0, p.stderr
    assert json.loads(p.stdout) == fastspice.analyze("distortion", raw, ["V(a)"], freq=1e3,
                                                      window="hann")
