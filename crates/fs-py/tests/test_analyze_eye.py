"""fastspice.analyze("eye", ...): the eye diagram and mask test of `fastspice analyze eye`."""
from __future__ import annotations

import json
import struct
from pathlib import Path

import pytest

import fastspice

DATA = Path(__file__).resolve().parents[2] / "fs-cli" / "tests" / "eye"
SIG = "V(op)-V(on)"


@pytest.fixture(scope="module")
def raw(tmp_path_factory):
    d = tmp_path_factory.mktemp("eye")
    deck = d / "link.net"
    deck.write_text((DATA / "link.net").read_text())
    r = fastspice.run(str(deck), raw_dir=d)
    assert r.raw_path is not None
    return r


def test_eye_numbers_and_mask(raw):
    rep = fastspice.analyze("eye", raw, [SIG], freq=1e9, **{"from": 4e-9},
                            mask=DATA / "example.mask", no_grid=True)
    assert rep["kind"] == "eye" and rep["summary"]["all_open"]
    a, b = (r["signals"][0] for r in rep["runs"])
    assert a["ui"] == 1e-9 and a["height"] > b["height"] > 0
    assert a["mask"]["pass"] and a["mask"]["max_margin_percent"] > 0
    assert a["grid"] is None
    # a negative verdict with fail=True is a result, not an exception
    rep = fastspice.analyze("eye", raw, [SIG], freq=1e9, **{"from": 4e-9}, fail=True,
                            mask=DATA / "example.mask", margin=150, no_grid=True)
    assert rep["summary"]["mask_pass"] is False
    assert rep["summary"]["mask_first_hit"]["signal"] == SIG


def test_eye_grid_and_binary(raw, tmp_path):
    kw = {"freq": 1e9, "from": 4e-9, "bins": (30, 20), "steps": [2]}
    g = fastspice.analyze("eye", raw, [SIG], **kw)["runs"][0]["signals"][0]["grid"]
    assert len(g["density"]) == 30 and all(abs(sum(c) - 1) < 1e-9 for c in g["density"])
    f = tmp_path / "eye.f32"
    fastspice.analyze("eye", raw, [SIG], bin=str(f), **kw)
    v = struct.unpack("<600f", f.read_bytes())
    assert v[15 * 20 + 10] == pytest.approx(g["density"][15][10], rel=1e-6)


def test_python_is_the_cli(raw):
    argv = fastspice._analysis.analyze_args("eye", raw, [SIG], clock="V(ck)", rise_levels=(10, 90),
                                            bins=(20, 10))
    code, out, _ = fastspice._native._analyze(argv)
    assert code == 0
    assert json.loads(out) == fastspice.analyze("eye", raw, [SIG], clock="V(ck)",
                                                rise_levels=(10, 90), bins=(20, 10))
    with pytest.raises(fastspice.AnalysisError) as e:
        fastspice.analyze("eye", raw, [SIG], freq=1e9, ui=1e-9)
    assert e.value.exit_code == 2


def test_eye_behind_the_users_equaliser(raw):
    kw = {"freq": 1e9, "from": 4e-9, "steps": [2], "no_grid": True}
    plain = fastspice.analyze("eye", raw, [SIG], **kw)
    assert "equalizer" not in plain["options"]
    rep = fastspice.analyze("eye", raw, [SIG], ctle_poles=(2e9, 8e9), ctle_peaking=4,
                            dfe=(0.05, 0.01), **kw)
    eq = rep["options"]["equalizer"]
    assert "not the vendor's receiver" in eq["note"]
    assert eq["ctle"]["peaking_db"] == 4 and eq["dfe"]["taps"] == [0.05, 0.01]
    a, b = (r["runs"][0]["signals"][0] for r in (plain, rep))
    assert b["opening"]["height"] > a["opening"]["height"] and b["dfe"]["weak_decisions"] == 0
