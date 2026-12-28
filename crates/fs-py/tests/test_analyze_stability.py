"""fastspice.analyze("stability"): loop / AC stability metrics from Python (CLI `fastspice
analyze stability`, crate fs-analysis)."""
from __future__ import annotations

import json
import math
import subprocess

import pytest

import fastspice

# two-pole loop: T = -V(out)/V(fb) = 1000 / ((1 + jf/100)(1 + jf/100k)), series injection
DECK = """* analyze stability pytest: two-pole loop
E1 n1 0 0 fb 1000
R1 n1 n2 1k
C1 n2 0 {1/(2*pi*1k*100)}
E2 n3 0 n2 0 1
R2 n3 out 1k
C2 out 0 {1/(2*pi*1k*100k)}
Vinj fb out 0 AC 1
.ac dec 100 1 10meg
.end
"""


def closed_form(a=1000.0):
    def mag(f):
        return a / math.sqrt((1 + (f / 100) ** 2) * (1 + (f / 1e5) ** 2))
    lo, hi = 1.0, 1e7
    for _ in range(200):
        m = math.sqrt(lo * hi)
        lo, hi = (m, hi) if mag(m) > 1 else (lo, m)
    fc = math.sqrt(lo * hi)
    return fc, 180 - math.degrees(math.atan(fc / 100) + math.atan(fc / 1e5))


@pytest.fixture(scope="module")
def raw(tmp_path_factory):
    d = tmp_path_factory.mktemp("stability")
    deck = d / "loop.net"
    deck.write_text(DECK)
    r = fastspice.run(str(deck), raw_dir=d)
    assert r.raw_path is not None
    return r


def test_phase_margin_matches_closed_form(raw):
    rep = fastspice.analyze("stability", raw, ["V(out)"], denom="V(fb)", negate=True)
    assert rep["kind"] == "stability" and rep["options"]["trace"] == "-V(out)/V(fb)"
    fc, pm = closed_form()
    lp = rep["runs"][0]["loop"]
    assert abs(lp["crossover_freq"] / fc - 1) < 1e-3
    assert abs(lp["phase_margin"] - pm) < 0.05
    assert lp["gain_margin"] is None
    assert rep["summary"]["all_pass"] is True


def test_threshold_is_a_result_and_errors_raise(raw, tmp_path):
    rep = fastspice.analyze("stability", raw, ["-V(out)/V(fb)"], min_pm=80, fail=True)
    assert rep["summary"]["all_pass"] is False
    rep = fastspice.analyze("stability", raw, ["V(out)/V(fb)"], input="response")
    assert rep["runs"][0]["response"]["bw_freq"] is not None
    with pytest.raises(fastspice.AnalysisError) as e:
        fastspice.analyze("stability", raw, ["V(nope)"])
    assert e.value.exit_code == 2
    with pytest.raises(fastspice.AnalysisError) as e:
        fastspice.analyze("stability", str(tmp_path / "missing.raw"), ["V(out)"])
    assert e.value.exit_code == 4


def test_same_json_as_the_cli(raw, cli):
    argv = fastspice._analysis.analyze_args("stability", raw, ["V(out)"], denom="V(fb)",
                                            negate=True, bw_drop=6.0)
    assert "--negate" in argv and "--bw-drop" in argv
    p = subprocess.run([str(cli), "analyze", *argv], capture_output=True, text=True, timeout=120)
    assert p.returncode == 0, p.stderr
    assert json.loads(p.stdout) == fastspice.analyze("stability", raw, ["V(out)"], denom="V(fb)",
                                                      negate=True, bw_drop=6.0)


def test_loopgain_probe_needs_no_signal(tmp_path):
    # the same loop with a .loopgain probe: Vinj sits at an ideal output
    deck = tmp_path / "probe.net"
    deck.write_text(DECK.replace("Vinj fb out 0 AC 1", "E3 b 0 out 0 1\nVp b fb 0\nRf fb 0 1k")
                    .replace("E1 n1 0 0 fb", "V1 in 0 0 AC 1\nE1 n1 0 in fb")
                    .replace(".end", ".loopgain Vp\n.end"))
    r = fastspice.run(str(deck), raw_dir=tmp_path)
    rep = fastspice.analyze("stability", r)
    fc, pm = closed_form()
    assert [x["signal"] for x in rep["runs"]] == ["loopgain(vp)"]
    lp = rep["runs"][0]["loop"]
    assert abs(lp["crossover_freq"] / fc - 1) < 1e-3
    assert abs(lp["phase_margin"] - pm) < 0.05
