"""Linear Remez exchange in mpmath: minimize max |w(x) * (h(x) - sum_j c_j x^d_j)| on [a, b].

Used by gen_tables.py to fit fs-libm's polynomial coefficients (ported from ncm). The fit is done in high precision,
then the coefficients are rounded to double and the error is re-measured with the rounded
coefficients (exact arithmetic, i.e. the approximation error alone, without evaluation rounding).
"""
from __future__ import annotations

import mpmath as mp


def _solve(h, w, basis, pts):
    n = len(basis)
    A = mp.matrix(n + 1, n + 1)
    rhs = mp.matrix(n + 1, 1)
    for i, x in enumerate(pts):
        for j, d in enumerate(basis):
            A[i, j] = x ** d
        A[i, n] = (-1) ** i / w(x)
        rhs[i] = h(x)
    sol = mp.lu_solve(A, rhs)
    return [sol[j] for j in range(n)], sol[n]


def _err(h, w, basis, c, x):
    return w(x) * (h(x) - mp.fsum(cj * x ** d for cj, d in zip(c, basis)))


def _grid(a, b, m):
    # Chebyshev-distributed grid (dense near the ends where extrema cluster) plus uniform points
    pts = [(a + b) / 2 + (b - a) / 2 * mp.cos(mp.pi * (m - i) / m) for i in range(m + 1)]
    pts += [a + (b - a) * i / m for i in range(1, m)]
    return sorted(set(pts))


def remez(h, w, basis, a, b, iters=40, m=3000, verbose=False):
    a, b = mp.mpf(a), mp.mpf(b)
    n = len(basis)
    # initial reference: Chebyshev extrema, nudged off points where the weight vanishes (e.g. 0)
    pts = [(a + b) / 2 - (b - a) / 2 * mp.cos(mp.pi * i / n) for i in range(n + 1)]
    pts = [x if abs(w(x)) > mp.mpf(10) ** -40 else x + (b - a) / (7 * n) for x in pts]
    grid = _grid(a, b, m)
    best = None
    for it in range(iters):
        c, E = _solve(h, w, basis, pts)
        es = [_err(h, w, basis, c, x) for x in grid]
        # local extrema of e on the grid (endpoints included), then enforce sign alternation
        ext = []
        for i, e in enumerate(es):
            l = es[i - 1] if i > 0 else None
            r = es[i + 1] if i + 1 < len(es) else None
            if (l is None or abs(e) >= abs(l)) and (r is None or abs(e) >= abs(r)):
                ext.append((grid[i], e))
        alt = []
        for x, e in ext:
            if alt and mp.sign(alt[-1][1]) == mp.sign(e):
                if abs(e) > abs(alt[-1][1]):
                    alt[-1] = (x, e)
            else:
                alt.append((x, e))
        while len(alt) > n + 1:          # drop the smaller end
            if abs(alt[0][1]) < abs(alt[-1][1]):
                alt.pop(0)
            else:
                alt.pop()
        emax = max(abs(e) for e in es)
        if best is None or emax < best[1]:
            best = (c, emax)
        if len(alt) < n + 1:
            break
        pts = [x for x, _ in alt]
        emin = min(abs(e) for _, e in alt)
        if verbose:
            print(f"  it {it}: max {mp.nstr(emax, 6)} min {mp.nstr(emin, 6)}")
        if emax / emin - 1 < mp.mpf("1e-6"):
            break
    return best[0], best[1]


def max_err(h, w, basis, c, a, b, m=6000):
    return max(abs(_err(h, w, basis, c, x)) for x in _grid(mp.mpf(a), mp.mpf(b), m))


def fit(name, h, w, basis, a, b, verbose=False, **kw):
    c, e = remez(h, w, basis, a, b, verbose=verbose, **kw)
    cd = [float(x) for x in c]
    ed = max_err(h, w, basis, [mp.mpf(x) for x in cd], a, b)
    print(f"{name}: degree set {basis}, minimax err 2^{float(mp.log(e, 2)):.2f}, "
          f"with double coeffs 2^{float(mp.log(ed, 2)):.2f}")
    return cd, ed


def fit_rounded(name, h, w, basis, a, b, **kw):
    """Like fit(), but the coefficients are rounded to double one at a time, leading first, and the
    remaining ones are refitted against the residual each time, so the rounding of the leading
    (largest) coefficients is compensated by the later ones."""
    fixed = []
    for k in range(len(basis)):
        rest = basis[k:]

        # residual h - sum_{j<k} c_j x^d_j, fitted on the remaining basis
        def hres(x, fixed=list(fixed)):
            return h(x) - mp.fsum(mp.mpf(c) * x ** d for c, d in zip(fixed, basis[:k]))

        c, _ = remez(hres, w, rest, a, b, **kw)
        fixed.append(float(c[0]))
    ed = max_err(h, w, basis, [mp.mpf(x) for x in fixed], a, b)
    print(f"{name}: degree set {basis}, sequentially rounded double coeffs 2^{float(mp.log(ed, 2)):.2f}")
    return fixed, ed
