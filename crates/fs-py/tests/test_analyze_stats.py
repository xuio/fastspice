"""fastspice.analyze("stats", ...): .step statistics through the CLI's `fastspice analyze stats`."""
from __future__ import annotations

import pytest

import fastspice

# V(out) of the divider R2 / (1k + R2) at R2 = 1k, 3k: 0.5 and 0.75 (exact in the 6-digit .log)
DECK = """* analyze stats pytest: stepped divider
V1 in 0 1
R1 in out 1k
R2 out 0 {R}
.param R=1k
.step param R list 1k 3k
.tran 0 1u 0 0.1u
.meas TRAN vo FIND V(out) AT 0.5u
.end
"""


@pytest.fixture(scope="module")
def deck(tmp_path_factory):
    d = tmp_path_factory.mktemp("stats")
    p = d / "div.net"
    p.write_text(DECK)
    return str(p)


def test_stats_of_a_stepped_meas(deck):
    rep = fastspice.analyze("stats", deck, meas=["vo"], limit=["vo:0.6:1"],
                            percentiles=[0, 50, 100], no_ltspice_lib=True)
    assert rep["kind"] == "stats"
    q = rep["quantities"][0]
    assert q["name"] == "vo"
    assert q["counts"] == {"runs": 2, "valid": 2, "failed": 0, "non_finite": 0, "zero_suspect": 0}
    assert q["mean"] == 0.625
    assert [p["value"] for p in q["percentiles"]] == [0.5, 0.625, 0.75]
    assert q["limits"]["pass"] == 1 and q["limits"]["yield"] == 0.5
    assert q["limits"]["worst"]["step"] == 1
    # d vo / d R between 1k and 3k: 0.25 / 2000
    assert q["sensitivity"][0]["param"] == "r"
    assert abs(q["sensitivity"][0]["slope_mean"] - 1.25e-4) < 1e-18
    assert rep["runs"][1]["label"] == "r=3000"


def test_stats_errors_raise(deck):
    with pytest.raises(fastspice.AnalysisError) as e:
        fastspice.analyze("stats", deck, meas=["nope"], no_ltspice_lib=True)
    assert e.value.exit_code == 2
