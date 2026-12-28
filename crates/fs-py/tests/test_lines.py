"""write_rlgc: a written table runs as a line; bad arrays are refused with their place."""
import math

import pytest

import fastspice


def _pair(f):
    """Two coupled conductors with the internal inductance that belongs to their resistance."""
    r, l, g, c = [], [], [], []
    for v in f:
        w = 2 * math.pi * max(v, 1.0)
        z = complex(1, max(v, 1.0) / 2e5) ** 0.5
        a, b = (5.0 if v == 0 else 5 * z.real), 5 * z.imag / w
        r.append([[a, 0.1 * a], [0.1 * a, a]])
        l.append([[0.35e-6 + b, 0.07e-6 + 0.1 * b], [0.07e-6 + 0.1 * b, 0.35e-6 + b]])
        g.append([[0.0, 0.0], [0.0, 0.0]])
        c.append([[120e-12, -9e-12], [-9e-12, 120e-12]])
    return r, l, g, c


F = [0.0] + [1e5 * 10 ** (k / 8) for k in range(41)]


def test_a_written_table_runs(tmp_path):
    fastspice.write_rlgc(tmp_path / "pair.rlgc", F, *_pair(F))
    deck = tmp_path / "d.net"
    deck.write_text('* t\nV1 a 0 AC 1\nR1 c 0 50\nR2 b 0 50\nR3 d 0 50\n'
                    'W1 a c 0 b d 0 N=2 L=0.1 FILE="pair.rlgc"\n.ac list 1 1g\n.end\n')
    r = fastspice.run(deck, vectors=["V(b)"])
    v = complex(r.vectors["V(b)"][0])
    assert abs(v) == pytest.approx(50 / 50.5, rel=1e-3)


@pytest.mark.parametrize("change, text", [
    (lambda f, m: f.__setitem__(3, f[2]), "f[3]"),
    (lambda f, m: m[0][5][0].__setitem__(1, 9.0), "not symmetric"),
    (lambda f, m: m[1][5][1].__setitem__(1, 0.0), "L22"),
    (lambda f, m: (m[3][5][0].__setitem__(1, 1e-12), m[3][5][1].__setitem__(0, 1e-12)), "Maxwell"),
    (lambda f, m: m[2][5][0].__setitem__(0, math.nan), "G11"),
    (lambda f, m: m[2].pop(), "G: 41 entries"),
])
def test_bad_arrays_are_refused(tmp_path, change, text):
    f, m = list(F), _pair(F)
    change(f, m)
    with pytest.raises(ValueError, match=text.replace("[", r"\[").replace("]", r"\]")):
        fastspice.write_rlgc(tmp_path / "x.rlgc", f, *m)
    assert not (tmp_path / "x.rlgc").exists()


def test_one_conductor_takes_plain_lists(tmp_path):
    p = tmp_path / "one.rlgc"
    fastspice.write_rlgc(p, [0, 1, 2, 3], [1] * 4, [1e-6] * 4, [0] * 4, [1e-10] * 4)
    lines = p.read_text().splitlines()
    assert lines[:2] == ["# rlgc 1", "conductors 1"] and lines[-1] == "3.0 1.0 1e-06 0.0 1e-10"
