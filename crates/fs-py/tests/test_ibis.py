"""fastspice.ibis: IBIS files from Python, on the invented file of the example deck."""
from __future__ import annotations

from pathlib import Path

import pytest

import fastspice

DECKS = Path(__file__).resolve().parents[3] / "tests" / "decks" / "ibis"
pytestmark = pytest.mark.skipif(not DECKS.is_dir(), reason="no tests/ tree")


def test_contents():
    f = fastspice.ibis.load(DECKS / "link.ibs")
    assert [c["name"] for c in f.components] == ["DEMO"]
    assert f.pins()[0]["model"] == "DQ_40" and f.pins("DEMO") == f.pins()
    assert f.models == ["DQ_40"] and f.selectors == {}
    assert f.model("DQ_40").info["type"] == "I/O"
    assert f.check("DQ_40")["errors"] == 0
    with pytest.raises(KeyError):
        f.model("DQ")


def test_edges():
    m = fastspice.ibis.load(DECKS / "link.ibs").model("DQ_40")
    e = m.edges("max")
    assert e["corner"] == "max"
    r = e["rising"]
    assert len(r["t"]) == len(r["ku"]) == len(r["kd"])
    assert (r["ku"][0], r["ku"][-1], r["kd"][0], r["kd"][-1]) == (0, 1, 1, 0)
    with pytest.raises(fastspice.ibis.IbisError):
        m.edges("slow")


def test_not_a_file(tmp_path):
    p = tmp_path / "x.ibs"
    with pytest.raises(fastspice.ibis.IbisError) as e:
        fastspice.ibis.load(p)
    assert e.value.exit_code == 4


def test_deck(tmp_path):
    r = fastspice.run(str(DECKS / "link.net"), raw_dir=tmp_path, vectors=["V(x2.die)"])
    assert len(r.steps) == 3
