#!/usr/bin/env python3
"""High-precision reference data for fs-libm's accuracy tests (port of the ncm generator).

  uv run --with mpmath --with gmpy2 python3 crates/fs-libm/tools/gen_ref.py --out DIR [--jobs N] [--scale S] [fn ...]
  ... gen_ref.py --out crates/fs-libm/tests/data/ref --scale 0.01 --cap 40      (the committed CI subset)

Full-size sets go to out/ (not committed) and are read by `cargo run --release -p fs-libm --example
accuracy -- DIR`; the committed subset is read by tests/accuracy.rs. --cap N keeps at most N points
per distribution (evenly spaced over the generated list).

For every function a set of input distributions is sampled (deterministic seeds): uniform and
log-uniform ranges, the typical SPICE ranges, exhaustive runs of consecutive doubles around
breakpoints (overflow/underflow thresholds, table interval boundaries, 1.0, multiples of pi/2,
powers of ten, ...). Each input is evaluated in mpmath at >= 200 bits (more for large trig
arguments) and rounded to double correctly (round half even, subnormals included) by integer
arithmetic, so the stored hi is the correctly rounded result and lo the remainder.

File DIR/<fn>.<dist>.bin: 16-byte header b"NCMREF2\\0", u32 nargs, u32 count; then count records of
nargs input doubles + hi + lo + qe (little-endian): hi the correctly rounded result, lo = (ref - hi)
/ 2^qe in ulps of the reference's binade (qe = -1074 for subnormals). For results beyond DBL_MAX,
hi = +-inf, lo = (|ref| - DBL_MAX) / ulp(DBL_MAX), qe = 971.
"""
from __future__ import annotations

import argparse
import math
import multiprocessing as mpr
import os
import random
import struct
import sys

import mpmath as mp

PREC = 200
mp.mp.prec = PREC
DMAX = sys.float_info.max
ULP_DMAX = 2.0 ** 971


def to_dd(v):
    """(hi, lo, qe): hi = correctly rounded double of mpf v, q = 2^qe the quantum (ulp) of v's
    binade (2^-1074 for subnormals), lo = (v - hi) / q in ulps. Beyond DBL_MAX: hi = +-inf,
    lo = (|v| - DBL_MAX) / ulp(DBL_MAX), qe = 971."""
    if v == 0:
        return (0.0, 0.0, -1074.0)
    if mp.isinf(v):
        return (math.copysign(math.inf, v), 0.0, 971.0)
    m, e = mp.frexp(v)                       # v = m 2^e, 0.5 <= |m| < 1
    e = int(e)
    if e > 1024:
        return (math.copysign(math.inf, v), float((mp.fabs(v) - DMAX) / ULP_DMAX), 971.0)
    q = max(e - 53, -1074)
    t = mp.ldexp(v, -q)
    n = int(mp.nint(t))                      # nint: round half to even
    if abs(n) >= 2**53 and math.ldexp(abs(n), q) > DMAX:
        return (math.copysign(math.inf, v), float((mp.fabs(v) - DMAX) / ULP_DMAX), 971.0)
    hi = math.ldexp(n, q) if n else (-0.0 if v < 0 else 0.0)
    return (hi, float(t - n), float(q))


def F(name):
    pi = mp.pi
    return {
        "exp": lambda x: mp.exp(x),
        "exp2": lambda x: mp.power(2, x),
        "expm1": lambda x: mp.expm1(x),
        "log": lambda x: mp.log(x),
        "log2": lambda x: mp.log(x, 2),
        "log10": lambda x: mp.log10(x),
        "log1p": lambda x: mp.log1p(x),
        "pow": lambda x, y: mp.power(x, y),
        "sin": lambda x: mp.sin(x),
        "cos": lambda x: mp.cos(x),
        "tan": lambda x: mp.tan(x),
        "atan": lambda x: mp.atan(x),
        "atan2": lambda y, x: mp.atan2(y, x),
        "asin": lambda x: mp.asin(x),
        "acos": lambda x: mp.acos(x),
        "tanh": lambda x: mp.tanh(x),
        "sinh": lambda x: mp.sinh(x),
        "cosh": lambda x: mp.cosh(x),
        "asinh": lambda x: mp.asinh(x),
        "acosh": lambda x: mp.acosh(x),
        "atanh": lambda x: mp.atanh(x),
        "cbrt": lambda x: mp.cbrt(x) if x >= 0 else -mp.cbrt(-x),
        "hypot": lambda x, y: mp.hypot(x, y),
        "erf": lambda x: mp.erf(x),
        "erfc": lambda x: mp.erfc(x),
        "powi": lambda x, y: mp.power(x, int(y)),
        "fmod": None,          # exact rational arithmetic, fmod_exact()
    }[name]


NARGS = {"pow": 2, "atan2": 2, "hypot": 2, "powi": 2, "fmod": 2}


def fmod_exact(x, y):
    """C fmod by exact rational arithmetic: x - trunc(x/y) y (always a representable double)."""
    from fractions import Fraction
    if math.isnan(x) or math.isnan(y) or math.isinf(x) or y == 0:
        return (math.nan, 0.0, 0.0)
    if math.isinf(y):
        return (x, 0.0, -1074.0)
    fx, fy = Fraction(x), Fraction(y)
    q = fx / fy
    n = q.numerator // q.denominator if q >= 0 else -((-q.numerator) // q.denominator)
    r = fx - n * fy
    v = float(r)
    assert Fraction(v) == r
    if v == 0:
        return (math.copysign(0.0, x), 0.0, -1074.0)
    e = math.frexp(v)[1]
    return (v, 0.0, float(max(e - 53, -1074)))


def evaluate(task):
    name, pts = task
    f = F(name)
    out = []
    for p in pts:
        if name == "fmod":
            hi, lo, qe = fmod_exact(*p)
            out.append(struct.pack("<%dd" % (len(p) + 3), *p, hi, lo, qe))
            continue
        xs = [mp.mpf(a) for a in p]
        big = max((abs(a) for a in p), default=0.0)
        extra = max(0, math.frexp(big)[1]) if big and not math.isinf(big) else 0
        with mp.workprec(PREC + (extra + 64 if name in ("sin", "cos", "tan") else 0)
                         + (40 if name == "powi" else 0)):
            v = f(*xs)
        if isinstance(v, mp.mpc):
            v = mp.mpf("nan")
        hi, lo, qe = (math.nan, 0.0, 0.0) if mp.isnan(v) else to_dd(v)
        out.append(struct.pack("<%dd" % (len(p) + 3), *p, hi, lo, qe))
    return b"".join(out)


# ------------------------------------------------------------------ input generators
def U(a, b, n):
    return lambda r: [r.uniform(a, b) for _ in range(n)]


def LU(e1, e2, n, signed=True):
    def g(r):
        out = []
        for _ in range(n):
            x = math.ldexp(1.0 + r.random(), r.randrange(e1, e2))
            out.append(-x if signed and r.random() < 0.5 else x)
        return out
    return g


def bits(x):
    return struct.unpack("<q", struct.pack("<d", x))[0]


def frombits(i):
    return struct.unpack("<d", struct.pack("<q", i))[0]


def NEAR(centers, k):
    """2k+1 consecutive doubles around each center"""
    def g(r):
        out = []
        for c in centers:
            for d in range(-k, k + 1):
                if c == 0:
                    x = frombits(abs(d)) * (1.0 if d >= 0 else -1.0)
                else:
                    x = math.copysign(frombits(bits(abs(c)) + d), c)
                if not (math.isnan(x) or math.isinf(x)):
                    out.append(x)
        return out
    return g


def PAIRS(gx, gy):
    def g(r):
        xs, ys = gx(r), gy(r)
        return list(zip(xs, ys))
    return g


def LIST(v):
    return lambda r: list(v)


def CENTERS(fn, n, k):
    """n random centers from fn(r) and k ulps around each"""
    def g(r):
        return NEAR([fn(r) for _ in range(n)], k)(r)
    return g


LN2 = math.log(2)


def exp_mid(r):
    j = r.randrange(-130000, 130000)
    return (j + 0.5) * LN2 / 128


def pow_target(r, lo, hi):
    """x log-uniform, y chosen so that y log x is uniform in [lo, hi] (overflow/underflow edges)"""
    while True:
        x = math.ldexp(1.0 + r.random(), r.randrange(-1074, 1024))
        if x != 1.0 and x > 0:
            t = r.uniform(lo, hi)
            y = t / math.log(x)
            if math.isfinite(y):
                return (x, y)


def pi2_mult(r, kmax):
    k = r.randrange(1, kmax)
    return float(mp.mpf(k) * mp.pi / 2)


S = 1.0      # global sample scale (--scale)


def n(k):
    return max(1, int(k * S))


def dists(name):
    log_breaks = [frombits(0x3FE6000000000000 + (i << 45) + (e << 52)) for i in range(128) for e in (-3, 0, 1, 7)]
    if name == "exp":
        return {
            "u708": U(-708, 708, n(600000)), "u1": U(-1, 1, n(300000)), "lu": LU(-60, 0, n(200000)),
            "sub": U(-745.2, -708, n(200000)), "ovf": U(708, 709.79, n(100000)),
            "edges": NEAR([709.782712893384, -745.1332191019412, -708.3964185322641, 708.0, -708.0, 710.0,
                           -746.0, 2.0**(-54), -2.0**(-54)], 2000),
            "mids": CENTERS(exp_mid, n(20000), 5),
        }
    if name == "exp2":
        return {
            "uall": U(-1074, 1024, n(300000)), "u1": U(-1, 1, n(200000)), "lu": LU(-60, 0, n(100000)),
            "edges": NEAR([1024.0, -1075.0, -1074.0, -1022.0, 1022.0, -1076.0], 2000),
            "mids": CENTERS(lambda r: (r.randrange(-140000, 140000) + 0.5) / 128, n(20000), 5),
        }
    if name == "expm1":
        return {
            "u44": U(-44, 44, n(300000)), "u1": U(-1, 1, n(300000)), "lu": LU(-60, -1, n(300000)),
            "big": U(44, 709.78, n(50000)), "neg": U(-60, -30, n(50000)),
            "edges": NEAR([44.0, -44.0, 2.0**(-54), -2.0**(-54), 709.782712893384, LN2 / 256, -LN2 / 256], 2000),
            "mids": CENTERS(lambda r: (r.randrange(-6000, 6000) + 0.5) * LN2 / 128, n(20000), 5),
        }
    if name in ("log", "log2", "log10"):
        d = {
            "lu": LU(-1074, 1024, n(600000), signed=False), "u2": U(0.5, 2, n(400000)),
            "near1": U(0.99, 1.01, n(200000)), "x1": NEAR([1.0], n(50000)),
            "spice": U(1e-6, 1e6, n(200000)),
            "breaks": NEAR(log_breaks, 5),
            "edges": NEAR([2.0**(-1022), 3 * 2.0**(-1074), DMAX], 1000),
        }
        if name == "log10":
            d["pow10"] = NEAR([10.0 ** k for k in range(-20, 23)], 50)
        if name == "log2":
            d["pow2"] = NEAR([2.0 ** k for k in range(-1074, 1024, 7)], 3)
        return d
    if name == "log1p":
        return {
            "u1": U(-1, 1, n(400000)), "lu": LU(-60, 0, n(300000)), "big": LU(0, 1024, n(100000), signed=False),
            "m1": CENTERS(lambda r: -1 + math.ldexp(1.0 + r.random(), r.randrange(-53, -1)), n(20000), 3),
            "edges": NEAR([-1 + 2**-53, 2.0**(-54), -2.0**(-54), 1.0, -0.5], 1000),
        }
    if name == "pow":
        return {
            "lu_u": PAIRS(LU(-20, 20, n(600000), signed=False), U(-50, 50, n(600000))),
            "spice": PAIRS(U(0, 10, n(400000)), U(-30, 30, n(400000))),
            "near1": PAIRS(U(0.99, 1.01, n(200000)), LU(0, 40, n(200000))),
            "target": lambda r: [pow_target(r, -760, 712) for _ in range(n(300000))],
            "edge_ovf": lambda r: [pow_target(r, 708, 709.79) for _ in range(n(100000))],
            "edge_unf": lambda r: [pow_target(r, -745.2, -707) for _ in range(n(100000))],
            "negint": lambda r: [(-r.uniform(0.1, 10), float(r.randrange(-300, 301))) for _ in range(n(200000))],
            "smallint": lambda r: [(r.uniform(0, 100), float(r.randrange(-20, 21))) for _ in range(n(200000))],
            "spicey": lambda r: [(r.uniform(0, 1e3), r.choice([1.5, 1 / 3, 2.5, -0.5, 0.25, 0.75, 1.25, -1.5, 3.0, 0.3]))
                                 for _ in range(n(200000))],
        }
    if name in ("sin", "cos", "tan"):
        return {
            "poles": CENTERS(lambda r: float((mp.mpf(r.randrange(0, 2**26)) + 0.5) * mp.pi), n(20000), 3),
            "pio4": U(-math.pi / 4, math.pi / 4, n(300000)), "u10": U(-10, 10, n(400000)),
            "u1e5": U(-1e5, 1e5, n(300000)), "lu_small": LU(-30, 28, n(200000)),
            "lu_big": LU(28, 1024, n(300000)),
            "kpio2": CENTERS(lambda r: pi2_mult(r, 2**27), n(30000), 3),
            "kpio2b": CENTERS(lambda r: pi2_mult(r, 2**60), n(10000), 2),
            "kpio4": CENTERS(lambda r: float((mp.mpf(r.randrange(0, 2**20)) + 0.5) * mp.pi / 2), n(20000), 3),
            "hard": NEAR([float.fromhex("0x1.6ac5b262ca1ffp+849"), float.fromhex("0x1.8a5b0c8d8a7d6p+1022"),
                          float.fromhex("0x1.b9a9be5e2c4b6p+29"), 2.0**28, float.fromhex("0x1.fffffffffffffp27"), 2.0**(-26), 2.0**(-27)], 200),
        }
    if name == "atan":
        return {
            "u1": U(-1, 1, n(300000)), "u20": U(-20, 20, n(300000)), "lu": LU(-30, 60, n(300000)),
            "breaks": NEAR([(j + 0.5) / 16 for j in range(16)] + [1.0, -1.0, 2.0**(-27), 2.0**60, 2.0**(-26)], 2000),
        }
    if name == "atan2":
        return {
            "u1": PAIRS(U(-1, 1, n(400000)), U(-1, 1, n(400000))),
            "lu": PAIRS(LU(-60, 60, n(400000)), LU(-60, 60, n(400000))),
            "ratio1": lambda r: [(lambda x: (x * (1 + r.uniform(-1e-3, 1e-3)) * r.choice([1, -1]), x))(
                math.ldexp(1 + r.random(), r.randrange(-30, 30)) * r.choice([1, -1])) for _ in range(n(100000))],
            "extreme": PAIRS(LU(-1074, 1024, n(100000)), LU(-1074, 1024, n(100000))),
        }
    if name == "tanh":
        return {
            "u1": U(-1, 1, n(300000)), "u22": U(-22, 22, n(300000)), "lu": LU(-30, 4, n(300000)),
            "edges": NEAR([2.0**(-28), -2.0**(-28), 22.0, -22.0, 0.55, 19.06], 2000),
        }
    if name in ("sinh", "cosh"):
        return {
            "u1": U(-1, 1, n(300000)), "u22": U(-22, 22, n(200000)), "u711": U(-711, 711, n(200000)),
            "lu": LU(-30, 4, n(300000)),
            "edges": NEAR([2.0**(-28), -2.0**(-28), 22.0, -22.0, 710.4758600739439, -710.4758600739439, 708.0], 2000),
        }
    if name in ("asin", "acos"):
        return {
            "u1": U(-1, 1, n(400000)), "lu": LU(-60, 0, n(200000)),
            "near1": CENTERS(lambda r: r.choice([1, -1]) * (1 - math.ldexp(1.0 + r.random(), r.randrange(-53, -4))), n(20000), 3),
            "edges": NEAR([1.0, -1.0, 0.5, -0.5, 2.0**-0.5, -(2.0**-0.5), 2.0**(-26), -2.0**(-26), 0.0], 2000),
        }
    if name == "asinh":
        return {
            "u5": U(-5, 5, n(300000)), "lu": LU(-60, 1024, n(400000)), "u1": U(-1, 1, n(200000)),
            "edges": NEAR([2.0**28, -2.0**28, 2.0**(-26), -2.0**(-26), 1.0, DMAX], 2000),
        }
    if name == "acosh":
        return {
            "near1": lambda r: [1 + math.ldexp(1.0 + r.random(), r.randrange(-52, 0)) for _ in range(n(300000))],
            "u10": U(1, 10, n(300000)), "lu": LU(0, 1024, n(300000), signed=False),
            "edges": NEAR([1.0, 2.0, 2.0**28, DMAX], 2000),
        }
    if name == "atanh":
        return {
            "u1": U(-1, 1, n(400000)), "lu": LU(-60, 0, n(300000)),
            "near1": CENTERS(lambda r: r.choice([1, -1]) * (1 - math.ldexp(1.0 + r.random(), r.randrange(-53, -4))), n(20000), 3),
            "edges": NEAR([2.0**(-20), -2.0**(-20), 0.5, -0.5, 1.0, -1.0, 2.0**(-54)], 2000),
        }
    if name == "cbrt":
        return {
            "lu": LU(-1074, 1024, n(500000)), "u10": U(-10, 10, n(300000)),
            "cubes": NEAR([float(k) ** 3 for k in range(1, 200)] + [-(float(k) ** 3) for k in range(1, 50)], 50),
            "edges": NEAR([2.0**(-1022), 2.0**(-1074) * 7, 1.0, 8.0, 2.0, 4.0, DMAX], 1000),
        }
    if name == "hypot":
        def near_eq(r):
            out = []
            for _ in range(n(100000)):
                a = math.ldexp(1.0 + r.random(), r.randrange(-1074, 1024))
                b = a * r.uniform(0.5, 2.0)
                out.append((a * r.choice([1, -1]), b * r.choice([1, -1])))
            return out

        def gap(r):
            out = []
            for _ in range(n(100000)):
                a = math.ldexp(1.0 + r.random(), r.randrange(-900, 900))
                out.append((a, math.ldexp(1.0 + r.random(), math.frexp(a)[1] - r.randrange(25, 64))))
            return out
        return {
            "u10": PAIRS(U(-10, 10, n(400000)), U(-10, 10, n(400000))),
            "lu": PAIRS(LU(-1074, 1024, n(400000)), LU(-1074, 1024, n(400000))),
            "neareq": near_eq, "gap": gap,
            "scale": PAIRS(LU(440, 560, n(100000)), LU(440, 560, n(100000))),
            "scale_lo": PAIRS(LU(-1074, -400, n(100000)), LU(-1074, -400, n(100000))),
        }
    bounds = [0.5, 0.75, 1, 1.25, 1.5, 1.75, 2, 2.25, 2.5, 2.75, 3, 3.5, 4, 4.5, 5, 6, 7, 8, 10, 12, 14, 16, 20, 24, 28]
    if name == "erf":
        return {
            "u6": U(-6, 6, n(400000)), "u1": U(-1, 1, n(200000)), "lu": LU(-60, 3, n(300000)),
            "edges": NEAR([b for b in bounds if b <= 6] + [-b for b in bounds if b <= 6] + [2.0**(-28), 5.9], 1000),
        }
    if name == "erfc":
        return {
            "u28": U(-6, 28, n(400000)), "u1": U(-1, 1, n(200000)), "lu": LU(-60, 5, n(300000)),
            "sub": U(26, 27.4, n(100000)),
            "edges": NEAR(bounds + [-b for b in bounds if b <= 6] + [27.2, 26.5, 26.55], 1000),
        }
    if name == "fmod":
        return {
            "u": PAIRS(U(-100, 100, n(300000)), U(-10, 10, n(300000))),
            "lu": PAIRS(LU(-1074, 1024, n(300000)), LU(-1074, 1024, n(300000))),
            "close": PAIRS(LU(-20, 20, n(200000)), LU(-25, 20, n(200000))),
        }
    if name == "powi":
        return {
            "small": lambda r: [(r.uniform(-3, 3), float(r.randrange(-40, 41))) for _ in range(n(300000))],
            "lu": lambda r: [(math.ldexp(1.0 + r.random(), r.randrange(-30, 30)) * r.choice([1, -1]),
                              float(r.randrange(-30, 31))) for _ in range(n(300000))],
            "big": lambda r: [(r.uniform(0.5, 2), float(r.randrange(-900, 901))) for _ in range(n(200000))],
            "near1": lambda r: [(1 + r.uniform(-1e-3, 1e-3), float(r.randrange(-100000, 100001))) for _ in range(n(100000))],
        }
    raise SystemExit(f"no distributions for {name}")


ALL = ["exp", "exp2", "expm1", "log", "log2", "log10", "log1p", "pow", "powi", "sin", "cos", "tan", "asin", "acos",
       "atan", "atan2", "tanh", "sinh", "cosh", "asinh", "acosh", "atanh", "cbrt", "hypot", "erf", "erfc", "fmod"]


def main():
    global S
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", required=True)
    ap.add_argument("--jobs", type=int, default=os.cpu_count())
    ap.add_argument("--scale", type=float, default=1.0)
    ap.add_argument("--cap", type=int, default=0, help="keep at most N points per distribution")
    ap.add_argument("fns", nargs="*")
    a = ap.parse_args()
    S = a.scale
    os.makedirs(a.out, exist_ok=True)
    with mpr.Pool(a.jobs) as pool:
        for name in a.fns or ALL:
            for dname, gen in dists(name).items():
                r = random.Random(f"{name}/{dname}")
                pts = gen(r)
                pts = [p if isinstance(p, tuple) else (p,) for p in pts]
                if a.cap and len(pts) > a.cap:
                    step = len(pts) / a.cap
                    pts = [pts[int(k * step)] for k in range(a.cap)]
                CH = 4000
                chunks = [(name, pts[i:i + CH]) for i in range(0, len(pts), CH)]
                data = b"".join(pool.map(evaluate, chunks))
                na = NARGS.get(name, 1)
                with open(os.path.join(a.out, f"{name}.{dname}.bin"), "wb") as f:
                    f.write(b"NCMREF2\0" + struct.pack("<II", na, len(pts)))
                    f.write(data)
                print(f"{name}.{dname}: {len(pts)}", flush=True)


if __name__ == "__main__":
    main()
