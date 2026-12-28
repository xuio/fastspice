"""fastspice.Study: many runs of one deck with changed values."""
import math

import pytest

import fastspice

DECK = """* divider with a filter
.param Vs=10
V1 in 0 {Vs} AC 1
R1 in out 9k
R2 out 0 1k
C1 out 0 1n
X1 out blk
.subckt blk a
R3 a 0 1meg
.ends
.op
.meas op v max V(out)
.meas op s param {Vs*2}
.meas op none find V(out) when V(out)=99
.end
"""


@pytest.fixture
def deck(tmp_path):
    p = tmp_path / "a.cir"
    p.write_text(DECK)
    return p


def typed(tmp_path, *edits):
    t = DECK
    for a, b in edits:
        assert t.count(a) == 1
        t = t.replace(a, b)
    p = tmp_path / "typed.cir"
    p.write_text(t)
    return fastspice.run(p, meas_precision="double").meas["v"]


def test_a_run_is_the_deck_with_the_values_typed_in(deck, tmp_path):
    s = fastspice.Study(deck, jobs=2, goals={"v": (None, 1.05)})
    runs = [{}, {"R1": "8.2k"}, {"Vs": fastspice.add(1)}, {"R*": fastspice.scale(1.01), "R2": 990},
            {"x1.r3": 1000}]
    r = s.run_batch(runs)
    assert [x.index for x in r] == [0, 1, 2, 3, 4]
    assert r[0].values["v"] == typed(tmp_path)
    assert r[1].values["v"] == typed(tmp_path, ("9k", "8.2k"))
    assert r[2].values["v"] == typed(tmp_path, ("Vs=10", "Vs=11"))
    assert r[2].values["s"] == 22
    assert r[3].values["v"] == typed(tmp_path, ("9k", "9090"), ("1k\n", "990\n"))
    assert r[4].values["v"] == typed(tmp_path, ("1meg", "1000"))
    assert [x.status for x in r] == ["ok", "limit", "limit", "ok", "ok"]
    assert "above 1.05" in r[1].reason
    assert r[3].applied == {"r1": 9090.0, "r2": 990.0}
    assert "none" in r[0].missing and r[0].ok
    # the study stays open for the next batch
    assert s.run_batch([{}])[0].values == r[0].values


def test_wrong_input_raises_before_anything_runs(deck):
    s = fastspice.Study(deck)
    with pytest.raises(ValueError, match="did you mean r1"):
        s.run_batch([{}, {"R11": 1}])
    with pytest.raises(ValueError, match="not a number"):
        s.run_batch([{"R1": "abc"}])
    with pytest.raises(ValueError, match="no .meas"):
        fastspice.Study(deck, goals={"gain": (1, 2)})
    with pytest.raises(fastspice.DeckNotFoundError):
        fastspice.Study(deck.parent / "no.cir")
    deck.write_text(DECK.replace("X1 out blk", "X1 out nothing"))
    with pytest.raises(fastspice.DeckError):
        fastspice.Study(deck)


def test_values_and_a_complex_goal(deck):
    s = fastspice.Study(deck)
    assert s.values("R*", "Vs") == {"vs": 10.0, "r1": 9000.0, "r2": 1000.0}
    deck.write_text(DECK.replace(".op", ".ac list 1", 1).replace("op v max", "ac v max")
                    .replace("op s", "ac s").replace("op none", "ac none"))
    db = 20 * math.log10(0.1)
    ok, bad = (fastspice.Study(deck, goals={"v": g}).run_batch([{}])[0]
               for g in [(db - 0.1, db + 0.1), (0.2, None, "mag")])
    assert ok.ok, ok.reason
    assert bad.status == "limit", bad.reason
