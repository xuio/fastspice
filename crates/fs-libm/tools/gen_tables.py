#!/usr/bin/env python3
"""Generate fs-libm's tables and polynomial coefficients (src/consts.rs, src/tables.rs).

  uv run --with mpmath --with gmpy2 python3 crates/fs-libm/tools/gen_tables.py

Port of the ncm generator, emitting Rust. Everything is
derived here from first principles in mpmath (no coefficients are copied from other libraries).
Every value is emitted as an exact bit pattern (`f64::from_bits`), so the tables are identical on
every platform and compiler. Re-running the generator must reproduce the checked-in files exactly
(`--out DIR` writes elsewhere, e.g. to diff against the checked-in files).
"""
from __future__ import annotations

import os
import struct
import sys

import mpmath as mp

sys.path.insert(0, os.path.dirname(__file__))
from remez import fit, fit_rounded  # noqa: E402

mp.mp.prec = 320
HERE = os.path.dirname(os.path.abspath(__file__))
SRC = os.path.join(HERE, "..", "src")
if "--out" in sys.argv:
    SRC = sys.argv[sys.argv.index("--out") + 1]
    os.makedirs(SRC, exist_ok=True)


def bits(d: float) -> int:
    return struct.unpack("<Q", struct.pack("<d", d))[0]


def dbl(u: int) -> float:
    return struct.unpack("<d", struct.pack("<Q", u & (2**64 - 1)))[0]


def hx(d: float) -> str:
    return float.hex(d) if d != 0 else ("-0x0p+0" if str(d).startswith("-") else "0x0p+0")


def fb(d: float) -> str:
    """Rust expression for the exact double d."""
    return f"f64::from_bits(0x{bits(d):016x})"


def tiny_guard(f, lim):
    """h(x) with a limit value near 0 (avoid 0/0 at the expansion point)."""
    def g(x):
        if abs(x) < mp.mpf(10) ** -60:
            return lim
        return f(x)
    return g


coeffs: list[tuple[str, list[float], str]] = []   # (name, values, comment)
report: list[str] = []

# ---------------------------------------------------------------- exp / exp2 / expm1 (N = 128)
EXP_N = 128
LN2 = mp.log(2)
L = LN2 / (2 * EXP_N) * mp.mpf("1.0001")
h_exp = tiny_guard(lambda r: (mp.exp(r) - 1 - r) / r**2, mp.mpf(1) / 2)
c, e = fit("exp  C2..C5", h_exp, lambda r: r**2, [0, 1, 2, 3], -L, L)
coeffs.append(("EXP_C", c, f"e^r - 1 - r ~ r^2 (C2 + C3 r + C4 r^2 + C5 r^3), |r| <= ln2/256, abs err 2^{float(mp.log(e,2)):.1f}"))
# expm1 kernel: same form, relative to r (u = e^r - 1 = r + r^2 P(r) must be accurate relative to r)
c, e = fit("expm1 C2..C6", h_exp, lambda r: abs(r), [0, 1, 2, 3, 4], -L, L)
coeffs.append(("EXPM1_C", c, f"(e^r - 1 - r)/r^2 ~ C2 + C3 r + ... + C6 r^4, |r| <= ln2/256, err relative to r 2^{float(mp.log(e,2)):.1f}"))
L2 = mp.mpf(1) / (2 * EXP_N) * mp.mpf("1.0001")
h_exp2 = tiny_guard(lambda r: (mp.power(2, r) - 1) / r, LN2)
c, e = fit("exp2 C1..C5", h_exp2, lambda r: abs(r), [0, 1, 2, 3, 4], -L2, L2)
coeffs.append(("EXP2_C", c, f"2^r - 1 ~ r (C1 + C2 r + ... + C5 r^4), |r| <= 1/256, abs err 2^{float(mp.log(e,2)):.1f}"))

exp_tab = []
for i in range(EXP_N):
    v = mp.power(2, mp.mpf(i) / EXP_N)
    hi = float(v)
    tail = float((v - mp.mpf(hi)) / mp.mpf(hi))       # relative: 2^(i/N) = hi * (1 + tail)
    exp_tab.append((bits(tail), (bits(hi) - (i << 45)) & (2**64 - 1)))

# ---------------------------------------------------------------- log table (N = 128, shared by log/pow/log2/log10/log1p)
LOG_N = 128
LOG_OFF = 0x3FE6000000000000
LN2HI = mp.floor(LN2 * 2**43 + mp.mpf(1) / 2) / 2**43
LN2LO = float(LN2 - LN2HI)
assert float(LN2HI) == LN2HI
log_tab = []
rmin, rmax = mp.mpf(0), mp.mpf(0)
fast2sum_ok = True
for i in range(LOG_N):
    lo_bits = LOG_OFF + (i << 45)
    hi_bits = LOG_OFF + ((i + 1) << 45)
    zlo, zhi = dbl(lo_bits), dbl(hi_bits)          # [zlo, zhi)
    zlast = dbl(hi_bits - 1)
    ulp_exp = -53 if zlo < 1 else -52
    best = None
    if zlast < 1 <= zhi or zlo == 1.0:             # the two intervals touching 1.0: invc = 1 (log accurate near 1)
        cands = [(0, mp.mpf(1))]
    else:
        cen = (mp.mpf(zlo) + mp.mpf(zhi)) / 2
        cands = [(q, mp.floor(2**q / cen + mp.mpf(1) / 2) / 2**q) for q in range(2, 20)]
    for q, inv in cands:
        # exactness of r = z*invc - 1 (one fma): |z*invc - 1| * 2^-ulp_exp * 2^q < 2^53, with invc on a 2^-q grid
        rr = [mp.mpf(zlo) * inv - 1, mp.mpf(zlast) * inv - 1]
        m = max(abs(x) for x in rr)
        if m * mp.mpf(2) ** (-ulp_exp) * mp.mpf(2) ** q < 2**53:
            if best is None or m < best[0]:
                best = (m, q, inv, rr)
    assert best is not None, i
    m, q, inv, rr = best
    invc = float(inv)
    assert mp.mpf(invc) == inv
    logc = -mp.log(inv)
    lhi = mp.floor(logc * 2**43 + mp.mpf(1) / 2) / 2**43
    llo = float(logc - lhi)
    assert float(lhi) == lhi
    rmin, rmax = min(rmin, *rr), max(rmax, *rr)
    if lhi != 0 and abs(lhi) < m:
        fast2sum_ok = False
        report.append(f"log table entry {i}: |logc_hi| {float(lhi):.3g} < max|r| {float(m):.3g}")
    log_tab.append((invc, float(lhi), llo))
report.append(f"log table: r in [{float(rmin):.6g}, {float(rmax):.6g}] (2^{float(mp.log(max(-rmin, rmax), 2)):.2f}), "
              f"Fast2Sum(t1 + r) valid for k=0: {fast2sum_ok}")
assert fast2sum_ok

ra, rb = rmin * mp.mpf("1.0001"), rmax * mp.mpf("1.0001")
h_log = tiny_guard(lambda r: (mp.log1p(r) - r + r**2 / 2) / r**3, mp.mpf(1) / 3)
# relative to r: |r^3 (h - Q)| / |r| = r^2 |h - Q|
# (ncm also fitted a degree-8 LOG_A set for a single-double log; fs-libm's log uses log_dd)
c, e = fit_rounded("powlog A1..A7", h_log, lambda r: r**2, [0, 1, 2, 3, 4, 5, 6], ra, rb)
coeffs.append(("POWLOG_A", c, f"log1p(r) ~ r - r^2/2 + r^3 (A1 + ... + A7 r^6), err relative to r 2^{float(mp.log(e,2)):.1f}"))

# ---------------------------------------------------------------- sin / cos kernels on |r| <= pi/4 (+ margin)
Z = (mp.pi / 4 * mp.mpf("1.0001")) ** 2
h_sin = tiny_guard(lambda z: (mp.sin(mp.sqrt(z)) - mp.sqrt(z)) / z ** mp.mpf(1.5), -mp.mpf(1) / 6)
w_sin = lambda z: z ** mp.mpf(1.5) / mp.sin(mp.sqrt(z)) if z > 0 else mp.mpf(0)  # noqa: E731
c, e = fit_rounded("sin S1..S6", h_sin, w_sin, [0, 1, 2, 3, 4, 5], mp.mpf(0), Z)
coeffs.append(("SIN_S", c, f"sin(r) ~ r + r^3 (S1 + S2 z + ... + S6 z^5), z = r^2, rel err 2^{float(mp.log(e,2)):.1f}"))
h_cos = tiny_guard(lambda z: (mp.cos(mp.sqrt(z)) - 1 + z / 2) / z**2, mp.mpf(1) / 24)
w_cos = lambda z: z**2 / mp.cos(mp.sqrt(z))  # noqa: E731
c, e = fit_rounded("cos C1..C6", h_cos, w_cos, [0, 1, 2, 3, 4, 5], mp.mpf(0), Z)
coeffs.append(("COS_C", c, f"cos(r) ~ 1 - z/2 + z^2 (C1 + C2 z + ... + C6 z^5), rel err 2^{float(mp.log(e,2)):.1f}"))

# ---------------------------------------------------------------- atan kernel on |d| <= 1/32 (+ margin)
ZA = (mp.mpf(1) / 32 * mp.mpf("1.001")) ** 2
h_atan = tiny_guard(lambda z: (mp.atan(mp.sqrt(z)) - mp.sqrt(z)) / z ** mp.mpf(1.5), -mp.mpf(1) / 3)
w_atan = lambda z: z ** mp.mpf(1.5) / mp.atan(mp.sqrt(z)) if z > 0 else mp.mpf(0)  # noqa: E731
c, e = fit("atan T1..T4", h_atan, w_atan, [0, 1, 2, 3], mp.mpf(0), ZA)
coeffs.append(("ATAN_T", c, f"atan(d) ~ d + d^3 (T1 + T2 z + T3 z^2 + T4 z^3), z = d^2, rel err 2^{float(mp.log(e,2)):.1f}"))
ATAN_N = 16
atan_tab = []
for j in range(ATAN_N + 1):
    v = mp.atan(mp.mpf(j) / ATAN_N)
    hi = float(v)
    atan_tab.append((hi, float(v - mp.mpf(hi))))

# ---------------------------------------------------------------- 2/pi bits for Payne-Hanek (bit j of 2/pi has weight 2^-j, j >= 1)
NWORDS = 24
with mp.workprec(64 * NWORDS + 64):
    tp = 2 / mp.pi
    big = int(mp.floor(tp * mp.mpf(2) ** (64 * NWORDS)))
twopi_words = [(big >> (64 * (NWORDS - 1 - w))) & (2**64 - 1) for w in range(NWORDS)]

# ---------------------------------------------------------------- new in fs-libm: erf / erfc
# erf(x) = x (E0 + E1 z + z^2 Q(z)), z = x^2, |x| < 1/2, E0 and E1 as double-doubles.
ERF_SPLIT = mp.mpf(1) / 2
h_erf = tiny_guard(lambda z: (mp.erf(mp.sqrt(z)) / mp.sqrt(z) - 2 / mp.sqrt(mp.pi) * (1 - z / 3)) / z**2,
                   2 / mp.sqrt(mp.pi) / 10)
w_erf = lambda z: z**2 * mp.sqrt(z) / mp.erf(mp.sqrt(z)) if z > 0 else mp.mpf(0)  # noqa: E731
c, e = fit("erf Q0..Q8", h_erf, w_erf, list(range(9)), mp.mpf(0), ERF_SPLIT**2 * mp.mpf("1.0001"))
coeffs.append(("ERF_Q", c, f"erf(x) ~ x (E0 + E1 z + z^2 (Q0 + ... + Q8 z^8)), z = x^2, |x| < 1/2, rel err 2^{float(mp.log(e,2)):.1f}"))
erf_e0 = 2 / mp.sqrt(mp.pi)
erf_e1 = -2 / mp.sqrt(mp.pi) / 3

# erfc(x) = exp(-x^2) R(x), R(x) = erfc(x) e^(x^2) (scaled complementary error function), on
# [1/2, ERFC_MAX) split into intervals; on each, R(c + d) = R0 + R1 d + d^2 P(d), R0, R1 double-doubles.
ERFC_MAX = mp.mpf(28)
erfc_bounds = [mp.mpf(x) for x in ("0.5", "0.75", "1", "1.25", "1.5", "1.75", "2", "2.25", "2.5", "2.75", "3", "3.5",
                                   "4", "4.5", "5", "6", "7", "8", "10", "12", "14", "16", "20", "24", "28")]
ERFC_DEG = 13          # degree of P (terms d^2 .. d^(DEG+2))


def R(x):
    return mp.erfc(x) * mp.exp(x * x)


erfc_tab = []          # per interval: (lo, hi, c, R0h, R0l, R1h, R1l, [P...])
erfc_maxerr = mp.mpf(0)
for a, b in zip(erfc_bounds[:-1], erfc_bounds[1:]):
    cen = float((a + b) / 2)
    cm = mp.mpf(cen)
    r0 = R(cm)
    r1 = mp.diff(R, cm)
    r0h = float(r0)
    r0l = float(r0 - mp.mpf(r0h))
    r1h = float(r1)
    r1l = float(r1 - mp.mpf(r1h))
    h_r = tiny_guard(lambda d, cm=cm, r0=r0, r1=r1: (R(cm + d) - r0 - r1 * d) / d**2, mp.diff(R, cm, 2) / 2)
    w_r = lambda d, cm=cm: d**2 / R(cm + d)  # noqa: E731
    c, e = fit(f"erfc R [{float(a)}, {float(b)})", h_r, w_r, list(range(ERFC_DEG + 1)), a - cm, b - cm, m=1200)
    erfc_maxerr = max(erfc_maxerr, e)
    erfc_tab.append((float(a), float(b), cen, r0h, r0l, r1h, r1l, c))
report.append(f"erfc: {len(erfc_tab)} intervals, P degree {ERFC_DEG}, max rel err 2^{float(mp.log(erfc_maxerr, 2)):.1f}")


def dd(v):
    hi = float(v)
    return hi, float(v - mp.mpf(hi))


consts = {}
consts["LN2HI_LOG"] = float(LN2HI)
consts["LN2LO_LOG"] = LN2LO
v = LN2 / EXP_N
consts["LN2N_HI"], consts["LN2N_LO"] = dd(v)
consts["INVLN2N"] = float(EXP_N / LN2)
consts["EXP_SHIFT"] = float(mp.mpf(3) * 2**51)          # 0x1.8p52
consts["EXP2_SHIFT"] = float(mp.mpf(3) * 2**51 / EXP_N)
consts["PIO2_1"], consts["PIO2_2"] = dd(mp.pi / 2)
consts["PIO2_3"] = float(mp.pi / 2 - mp.mpf(consts["PIO2_1"]) - mp.mpf(consts["PIO2_2"]))
consts["TWO_OVER_PI"] = float(2 / mp.pi)
consts["PIO2_HI"], consts["PIO2_LO"] = dd(mp.pi / 2)
consts["PI_HI"], consts["PI_LO"] = dd(mp.pi)
consts["PIO4_HI"], consts["PIO4_LO"] = dd(mp.pi / 4)
consts["P3IO4_HI"], consts["P3IO4_LO"] = dd(3 * mp.pi / 4)
consts["INVLN10_HI"], consts["INVLN10_LO"] = dd(1 / mp.log(10))
consts["INVLN2_HI"], consts["INVLN2_LO"] = dd(1 / LN2)
consts["LN2_HI"], consts["LN2_LO"] = dd(LN2)
consts["ERF_E0_HI"], consts["ERF_E0_LO"] = dd(erf_e0)
consts["ERF_E1_HI"], consts["ERF_E1_LO"] = dd(erf_e1)

# ---------------------------------------------------------------- emit
HEADER = "// Generated by tools/gen_tables.py -- do not edit. Exact bit patterns; identical on all platforms.\n"
with open(os.path.join(SRC, "consts.rs"), "w") as f:
    f.write(HEADER)
    f.write("//! Polynomial coefficients (minimax fits in mpmath, tools/remez.py) and split constants.\n\n")
    for name, vals, cm in coeffs:
        f.write(f"// {cm}\n")
        for k, x in enumerate(vals):
            f.write(f"pub(crate) const {name}{k}: f64 = {fb(x)}; // {hx(x)}\n")
        f.write("\n")
    for k, x in consts.items():
        f.write(f"pub(crate) const {k}: f64 = {fb(x)}; // {hx(x)}\n")
    f.write(f"\npub(crate) const EXP_N: u64 = {EXP_N};\npub(crate) const LOG_N: u64 = {LOG_N};\n")
    f.write(f"pub(crate) const LOG_OFF: u64 = 0x{LOG_OFF:016x};\npub(crate) const ATAN_N: usize = {ATAN_N};\n")
    f.write(f"pub(crate) const TWOPI_WORDS: usize = {NWORDS};\n")
    f.write(f"pub(crate) const ERFC_N: usize = {len(erfc_tab)};\npub(crate) const ERFC_DEG: usize = {ERFC_DEG};\n")

with open(os.path.join(SRC, "tables.rs"), "w") as f:
    f.write(HEADER)
    f.write("//! Lookup tables.\n\nuse crate::consts::*;\n\n")
    f.write("/// 2^(i/N) = from_bits(sbits + (i << 45)) * (1 + tail): `[tail bits, sbits - (i << 45)]` per i.\n")
    f.write(f"pub(crate) static EXP_TAB: [u64; 2 * EXP_N as usize] = [\n")
    for t, s in exp_tab:
        f.write(f"    0x{t:016x}, 0x{s:016x},\n")
    f.write("];\n\n")
    f.write("/// log: `[invc, logc_hi, logc_lo, 0]` per interval; z*invc - 1 is exact, logc_hi is a multiple of\n")
    f.write("/// 2^-43, logc = -log(invc).\n")
    f.write(f"pub(crate) static LOG_TAB: [f64; 4 * LOG_N as usize] = [\n")
    for a, b, c_ in log_tab:
        f.write(f"    {fb(a)}, {fb(b)}, {fb(c_)}, 0.0, // {hx(a)} {hx(b)} {hx(c_)}\n")
    f.write("];\n\n")
    f.write("/// atan(j/16) as `[hi, lo]`, j = 0..16.\n")
    f.write(f"pub(crate) static ATAN_TAB: [f64; 2 * (ATAN_N + 1)] = [\n")
    for a, b in atan_tab:
        f.write(f"    {fb(a)}, {fb(b)}, // {hx(a)} {hx(b)}\n")
    f.write("];\n\n")
    f.write("/// Bits of 2/pi: word w holds bits 64w+1 .. 64w+64 (bit j has weight 2^-j), MSB first.\n")
    f.write(f"pub(crate) static TWOPI_BITS: [u64; TWOPI_WORDS] = [\n")
    for w in twopi_words:
        f.write(f"    0x{w:016x},\n")
    f.write("];\n\n")
    f.write("/// erfc intervals: lower bounds (the last entry is the upper bound of the last interval).\n")
    f.write(f"pub(crate) static ERFC_BOUNDS: [f64; ERFC_N + 1] = [\n")
    for a in [t[0] for t in erfc_tab] + [erfc_tab[-1][1]]:
        f.write(f"    {fb(a)}, // {hx(a)}\n")
    f.write("];\n\n")
    f.write("/// erfc intervals: `[c, R0h, R0l, R1h, R1l, P0 .. P_DEG]` with R(c + d) = R0 + R1 d + d^2 P(d),\n")
    f.write("/// R(x) = erfc(x) exp(x^2).\n")
    f.write(f"pub(crate) static ERFC_TAB: [[f64; 5 + ERFC_DEG + 1]; ERFC_N] = [\n")
    for (_, _, cen, r0h, r0l, r1h, r1l, cc) in erfc_tab:
        vals = [cen, r0h, r0l, r1h, r1l] + list(cc)
        f.write("    [\n")
        for x in vals:
            f.write(f"        {fb(x)}, // {hx(x)}\n")
        f.write("    ],\n")
    f.write("];\n")

print("\n".join(report))
