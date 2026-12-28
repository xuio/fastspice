"""Table files for lossy coupled lines (`W ... N=<n> FILE="x.rlgc"`): :func:`write_rlgc`.

The format is described in docs/USER-GUIDE.md, "Lossy coupled lines"; the reader is part of the
simulator. No numpy needed; numpy arrays are accepted.
"""
from __future__ import annotations

import math
import os
from typing import Sequence, Union

_SYM_TOL = 1e-6
_MAX_N = 4999


def _matrices(name: str, a, rows: int) -> list:
    """`a` as `rows` matrices (nested lists); a plain list of numbers is a 1 x 1 table."""
    a = a.tolist() if hasattr(a, "tolist") else list(a)
    if len(a) != rows:
        raise ValueError(f"{name}: {len(a)} entries for {rows} frequencies")
    out = []
    for k, m in enumerate(a):
        if not isinstance(m, (list, tuple)) and not hasattr(m, "__len__"):
            m = [[m]]
        m = [[float(v) for v in row] for row in m]
        if any(len(row) != len(m) for row in m):
            raise ValueError(f"{name}[{k}] is not a square matrix")
        out.append(m)
    return out


def write_rlgc(path: Union[str, os.PathLike], f: Sequence[float], R, L, G, C) -> None:
    """Write the per-metre matrices of a line as an `.rlgc` table.

    `f`: K rising frequencies in Hz (start with 0: R and G there are the DC values). `R` (ohm/m),
    `L` (H/m), `G` (S/m), `C` (F/m): K x N x N arrays or nested lists in Maxwell form (coupling
    terms of C are <= 0); for one conductor K numbers are enough.

    Raises `ValueError` with the matrix, the row and the frequency for data the simulator would
    refuse for their form: not symmetric (more than 1e-6), wrong signs, values that are not
    finite, frequencies that do not rise, fewer than 4 rows. (Definiteness and causality are
    checked by the simulator.)
    """
    f = [float(v) for v in f]
    if len(f) < 4:
        raise ValueError(f"{len(f)} frequencies: at least 4 are needed")
    for k, v in enumerate(f):
        if not math.isfinite(v) or v < 0 or (k and v <= f[k - 1]):
            raise ValueError(f"f[{k}] = {v}: frequencies must be finite, >= 0 and rise")
    tables = [(n, _matrices(n, a, len(f))) for n, a in (("R", R), ("L", L), ("G", G), ("C", C))]
    n = len(tables[0][1][0])
    if not 1 <= n <= _MAX_N:
        raise ValueError(f"{n} conductors: 1 to {_MAX_N} are supported")
    rows = [[v] for v in f]
    for name, table in tables:
        for k, m in enumerate(table):
            at = f"at {f[k]:g} Hz"
            if len(m) != n:
                raise ValueError(f"{name} {at} is {len(m)} x {len(m)}, R is {n} x {n}")
            for i in range(n):
                for j in range(n):
                    if not math.isfinite(m[i][j]):
                        raise ValueError(f"{name}{i + 1}{j + 1} {at} is {m[i][j]}")
                d = m[i][i]
                if d < 0 or (d == 0 and name in "LC"):
                    raise ValueError(f"{name}{i + 1}{i + 1} {at} is {d:g}: must be "
                                     + ("> 0" if name in "LC" else ">= 0"))
            for i in range(n):
                for j in range(i + 1):
                    scale = math.sqrt(m[i][i] * m[j][j])
                    a, b = m[i][j], m[j][i]
                    if abs(a - b) > _SYM_TOL * scale:
                        raise ValueError(f"{name} {at} is not symmetric: {name}{i + 1}{j + 1} = "
                                         f"{a:g}, {name}{j + 1}{i + 1} = {b:g}")
                    if name == "C" and i != j and a > _SYM_TOL * scale:
                        raise ValueError(f"C{i + 1}{j + 1} {at} is {a:g}: the Maxwell matrix has "
                                         "coupling terms <= 0")
                    rows[k].append(a if i == j else 0.5 * (a + b))
    text = ["# rlgc 1", f"conductors {n}", "unit f Hz  R ohm/m  L H/m  G S/m  C F/m"]
    names = [f"{t}{i + 1}{j + 1}" for t in "RLGC" for i in range(n) for j in range(i + 1)]
    text.append("# f " + " ".join(names))
    text += [" ".join(repr(v) for v in row) for row in rows]
    with open(path, "w", encoding="ascii", newline="\n") as fh:
        fh.write("\n".join(text) + "\n")
