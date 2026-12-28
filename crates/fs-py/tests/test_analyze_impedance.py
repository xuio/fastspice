"""`fastspice.analyze("impedance", ...)`: the numbers of the command, every form of the target."""
import json
import math

import pytest

import fastspice
from fastspice import _native

DECK = """* two capacitors
I1 0 vdd AC 1
C1 vdd 0 100u Rser=2m Lser=5n Cpar=1f
C2 vdd 0 100n Rser=5m Lser=0.5n Cpar=1f
.ac dec 100 100k 100meg
.end
"""
Z = "V(vdd)/I(I1)"


def ohm(f):
    y = sum(1 / complex(r, 2 * math.pi * f * l - 1 / (2 * math.pi * f * c))
            for r, l, c in ((2e-3, 5e-9, 1e-4), (5e-3, 0.5e-9, 1e-7)))
    return abs(1 / y)


@pytest.fixture()
def deck(tmp_path):
    p = tmp_path / "z.cir"
    p.write_text(DECK)
    return p


def test_same_numbers_as_the_command(deck):
    rep = fastspice.analyze("impedance", deck, [Z], target=[(1e6, 60e-3), (3e7, 60e-3)])
    code, out, _ = _native._analyze(["impedance", str(deck), Z, "--json", "--target",
                                     "1meg:60m,30meg:60m"])
    assert code == 0 and json.loads(out) == rep
    z = rep["runs"][0]["impedances"][0]
    assert z["verdict"] == "fail" and not rep["summary"]["all_ok"]
    for f, m in zip(z["data"]["f_hz"], z["data"]["ohm"]):
        assert m == pytest.approx(ohm(f), rel=1e-6)
    assert ohm(z["peaks"][0]["f"]) == pytest.approx(z["peaks"][0]["ohm"], rel=1e-2)


@pytest.mark.parametrize("target, want", [
    (1.0, 1.0),
    ("50m", 0.05),
    ({"vdd": 0.9, "ripple": 0.03, "step": 10}, 2.7e-3),
    ({"vdd": 0.9, "ripple": "3%", "step": 10}, 2.7e-3),
    ({Z: 0.5}, 0.5),
    ({Z: {"vdd": 1, "ripple": 0.05, "step": 1}}, 0.05),
])
def test_target_forms(deck, target, want):
    z = fastspice.analyze("impedance", deck, [Z], target=target)["runs"][0]["impedances"][0]
    assert z["target"]["points"][0][1] == pytest.approx(want, rel=1e-12)


def test_errors(deck):
    with pytest.raises(fastspice.AnalysisError) as e:
        fastspice.analyze("impedance", deck, [Z], target={"Z11": 1.0})
    assert e.value.exit_code == 2 and "not analysed" in e.value.stderr
