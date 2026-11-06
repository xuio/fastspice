#!/usr/bin/env python3
"""Write the public analytic and guard decks with closed-form expectations (layer 3,
9.4). Reproducible: `python3 tests/decks/make_decks.py` rewrites tests/decks/{analytic,guards}/.

Each deck `<name>.net` gets a sidecar `<name>.expect.json`:
  {"deck", "description", "checks": [{"meas", "expect", "rtol", "atol", "formula"} |
                                      {"meas", "min"?, "max"?, "why"}]}
`xtask expect` checks them against LTspice fixtures (tests/fixtures/ltspice/) or engine logs.

Conventions: every deck has `.options plotwinsize=0` (LTspice keeps every point, so .meas runs on
the full waveform). LTspice inductors have Rser = 1 mOhm unless given; closed forms include it.
Tolerances: rtol 2e-3 by default (reltol 1e-3 stepping, trap LTE); looser where the reference
method is known to be approximate (LTspice's FFT-based Laplace, sampled MAX of a sine).
"""
from __future__ import annotations

import cmath
import json
import math
from pathlib import Path

HERE = Path(__file__).resolve().parent
RSER_L = 1e-3  # LTspice default inductor series resistance
OUT: dict[str, list[tuple[str, str, dict]]] = {"analytic": [], "guards": []}


def deck(group: str, name: str, desc: str, body: str, checks: list[dict]):
    text = f"* {name}: {desc}\n" + body.strip() + "\n.options plotwinsize=0\n.end\n"
    OUT[group].append((name, text, {"deck": f"{name}.net", "description": desc, "checks": checks}))


def chk(meas, expect, formula, rtol=2e-3, atol=1e-9):
    return {"meas": meas, "expect": float(f"{expect:.12g}"), "rtol": rtol, "atol": atol, "formula": formula}


def bound(meas, lo=None, hi=None, why=""):
    d = {"meas": meas, "why": why}
    if lo is not None:
        d["min"] = lo
    if hi is not None:
        d["max"] = hi
    return d


def bisect(f, a, b, n=200):
    fa = f(a)
    for _ in range(n):
        m = 0.5 * (a + b)
        fm = f(m)
        if (fm > 0) == (fa > 0):
            a, fa = m, fm
        else:
            b = m
    return 0.5 * (a + b)


# ---------------------------------------------------------------- analytic: first order steps
def rc_step():
    R, C, td, tr = 1e3, 1e-6, 10e-6, 1e-9
    tau = R * C

    def v(t):  # ramp-step response of an RC low-pass (exact for a linear ramp input)
        if t <= td:
            return 0.0
        if t <= td + tr:
            s = t - td
            return (s - tau * (1 - math.exp(-s / tau))) / tr
        return 1 - (tau / tr) * (math.exp(-(t - td - tr) / tau) - math.exp(-(t - td) / tau))

    t50 = bisect(lambda t: v(t) - 0.5, td + tr, td + 10 * tau)
    t10 = bisect(lambda t: v(t) - 0.1, td + tr, td + 10 * tau)
    t90 = bisect(lambda t: v(t) - 0.9, td + tr, td + 10 * tau)
    T0, T1 = td, td + 3 * tau
    n = 200000
    avg = sum(v(T0 + (k + 0.5) * (T1 - T0) / n) for k in range(n)) / n
    deck("analytic", "rc_step", "RC low-pass step response (tau = 1 ms)", f"""
V1 in 0 PULSE(0 1 10u 1n 1n 1 2)
R1 in out 1k
C1 out 0 1u
.tran 0 5m
.meas tran v1tau FIND V(out) AT={td + tr / 2 + tau:.9g}
.meas tran v3tau FIND V(out) AT={td + tr / 2 + 3 * tau:.9g}
.meas tran t50 WHEN V(out)=0.5 RISE=1
.meas tran trise TRIG V(out) VAL=0.1 RISE=1 TARG V(out) VAL=0.9 RISE=1
.meas tran vavg AVG V(out) FROM={T0:.9g} TO={T1:.9g}
.meas tran ic1 FIND I(C1) AT={td + tr / 2 + tau:.9g}
""", [
        chk("v1tau", v(td + tr / 2 + tau), "1-exp(-1) (ramp-exact)"),
        chk("v3tau", v(td + tr / 2 + 3 * tau), "1-exp(-3)"),
        chk("t50", t50, "td + tau*ln2 (ramp-exact)"),
        chk("trise", t90 - t10, "tau*ln9"),
        chk("vavg", avg, "mean of 1-exp(-t/tau) over 3 tau"),
        chk("ic1", (1 - v(td + tr / 2 + tau)) / R, "(1-v)/R"),
    ])


def rl_step():
    R, L = 100.0, 10e-3
    Rt = R + RSER_L
    tau = L / Rt
    td = 1e-6
    deck("analytic", "rl_step", "RL step response, i(L) = V/R (1 - exp(-t R/L)), tau = 100 us", f"""
V1 in 0 PULSE(0 1 {td} 1p 1p 1 2)
R1 in a 100
L1 a 0 10m
.tran 0 1m
.meas tran il1 FIND I(L1) AT={td + tau:.9g}
.meas tran il5 FIND I(L1) AT={td + 5 * tau:.9g}
.meas tran va1 FIND V(a) AT={td + tau:.9g}
.meas tran t63 WHEN I(L1)={(1 - math.exp(-1)) / Rt:.9g} RISE=1
""", [
        chk("il1", (1 - math.exp(-1)) / Rt, "(1-e^-1)/(R+Rser)"),
        chk("il5", (1 - math.exp(-5)) / Rt, "(1-e^-5)/(R+Rser)"),
        chk("va1", math.exp(-1) * (1 - RSER_L / Rt) + RSER_L / Rt * 1.0, "v_L + Rser*i at tau"),
        chk("t63", td + tau, "td + L/(R+Rser)"),
    ])


def rc_ic():
    R, C, V0 = 10e3, 100e-9, 2.0
    tau = R * C
    for name, uic in (("rc_ic_uic", " uic"), ("rc_ic_op", "")):
        deck("analytic", name, f"RC discharge from .ic V(out)={V0}{' with uic' if uic else ' (IC held in the OP)'}", f"""
R1 out 0 10k
C1 out 0 100n
.ic V(out)={V0}
.tran 0 5m{uic}
.meas tran v1 FIND V(out) AT={tau:.9g}
.meas tran v2 FIND V(out) AT={2 * tau:.9g}
.meas tran thalf WHEN V(out)={V0 / 2} FALL=1
.meas tran qint INTEG I(R1) FROM=0 TO={3 * tau:.9g}
""", [
            chk("v1", V0 * math.exp(-1), "V0 e^-1"),
            chk("v2", V0 * math.exp(-2), "V0 e^-2"),
            chk("thalf", tau * math.log(2), "tau ln2"),
            chk("qint", V0 * C * (1 - math.exp(-3)), "C V0 (1-e^-3)"),
        ])


def i_charge():
    I, C, R = 1e-3, 1e-6, 1e9
    tau = R * C
    deck("analytic", "i_charge", "current source charging a capacitor (1 mA into 1 uF, 1 GOhm leak)", f"""
I1 0 out 1m
C1 out 0 1u
R1 out 0 1G
.tran 0 2m uic
.meas tran v1 FIND V(out) AT=1m
.meas tran v2 FIND V(out) AT=2m
.meas tran t1v WHEN V(out)=1 RISE=1
""", [
        chk("v1", I * R * (1 - math.exp(-1e-3 / tau)), "I R (1 - e^(-t/RC))"),
        chk("v2", I * R * (1 - math.exp(-2e-3 / tau)), "I R (1 - e^(-t/RC))"),
        chk("t1v", -tau * math.log(1 - 1 / (I * R)), "-RC ln(1 - 1/(IR))"),
    ])


# ---------------------------------------------------------------- analytic: second order step
def rlc_step():
    R, L, C = 20.0, 1e-3, 1e-6
    Rt = R + RSER_L
    w0 = 1 / math.sqrt(L * C)
    z = Rt / 2 * math.sqrt(C / L)
    wd = w0 * math.sqrt(1 - z * z)
    td = 1e-6

    def v(t):
        s = t - td
        if s <= 0:
            return 0.0
        return 1 - math.exp(-z * w0 * s) * (math.cos(wd * s) + z / math.sqrt(1 - z * z) * math.sin(wd * s))

    tp = td + math.pi / wd
    t1 = bisect(lambda t: v(t) - 1, td + 1e-9, tp)
    deck("analytic", "rlc_step", f"series RLC step, zeta = {z:.4f}, f0 = {w0 / 2 / math.pi:.1f} Hz", f"""
V1 in 0 PULSE(0 1 {td} 1p 1p 1 2)
R1 in a 20
L1 a b 1m
C1 b 0 1u
.tran 0 2m
.meas tran vpk FIND V(b) AT={tp:.9g}
.meas tran vmax MAX V(b)
.meas tran t1 WHEN V(b)=1 RISE=1
.meas tran vend FIND V(b) AT=2m
""", [
        chk("vpk", v(tp), "1 + exp(-pi zeta/sqrt(1-zeta^2))"),
        chk("vmax", v(tp), "peak overshoot", rtol=2e-3),
        chk("t1", t1, "first crossing of 1 (closed form, solved)"),
        chk("vend", v(2e-3), "decayed response at 2 ms", rtol=2e-3, atol=1e-4),
    ])


# ---------------------------------------------------------------- analytic: sine steady state
def rc_sine():
    R, C, f, A = 1e3, 159.154943e-9, 1e3, 1.0
    w = 2 * math.pi * f
    tau = R * C
    k = w * tau
    g = A / math.sqrt(1 + k * k)

    def v(t):
        return A / (1 + k * k) * (math.sin(w * t) - k * math.cos(w * t) + k * math.exp(-t / tau))

    # 5th rising crossing of 0.01 V (not 0: v(0) = 0 exactly and LTspice counts a start value at
    # the threshold as a crossing)
    z = []
    t, dt = 0.0, 1e-6
    while len(z) < 5:
        if v(t) - 0.01 <= 0 < v(t + dt) - 0.01:
            z.append(bisect(lambda x: v(x) - 0.01, t, t + dt))
        t += dt
    deck("analytic", "rc_sine", "RC low-pass at its corner frequency: gain 1/sqrt2, phase -45 deg", f"""
V1 in 0 SIN(0 1 1k)
R1 in out 1k
C1 out 0 159.154943n
.tran 0 10m
.meas tran vpp PP V(out) FROM=8m
.meas tran vrms RMS V(out) FROM=8m
.meas tran tz WHEN V(out)=0.01 RISE=5
.meas tran vfind FIND V(out) AT=9.3m
""", [
        chk("vpp", 2 * g, "2A/sqrt(1+(wRC)^2); default stepping", rtol=3e-3),
        chk("vrms", g / math.sqrt(2), "A/sqrt(2(1+(wRC)^2)); default stepping", rtol=3e-3),
        chk("tz", z[-1], "5th rising crossing of 0.01 V (full solution)", rtol=1e-3),
        chk("vfind", v(9.3e-3), "full solution at 9.3 ms", rtol=3e-3),
    ])


def rl_sine():
    R, L, f, A = 10.0, 1e-3, 2e3, 1.0
    w = 2 * math.pi * f
    Z = complex(R + RSER_L, w * L)
    deck("analytic", "rl_sine", "RL with a sine source: |I| = A/|R + jwL|", f"""
V1 in 0 SIN(0 1 2k)
R1 in a 10
L1 a 0 1m
.tran 0 5m
.meas tran ipp PP I(L1) FROM=4m
.meas tran irms RMS I(L1) FROM=4m
.meas tran vpp PP V(a) FROM=4m
""", [
        chk("ipp", 2 * A / abs(Z), "2A/|R+Rser+jwL|; default stepping", rtol=3e-3),
        chk("irms", A / abs(Z) / math.sqrt(2), "A/(sqrt2 |Z|); default stepping", rtol=3e-3),
        chk("vpp", 2 * A * abs(complex(RSER_L, w * L)) / abs(Z), "2A |Rser+jwL|/|Z|"),
    ])


def transformer_sine():
    R1, L1, L2, k, R2, f, A = 10.0, 1e-3, 4e-3, 0.9, 100.0, 5e3, 1.0
    w = 2 * math.pi * f
    M = k * math.sqrt(L1 * L2)
    Z1 = R1 + RSER_L + 1j * w * L1
    Z2 = R2 + RSER_L + 1j * w * L2
    i1 = A / (Z1 + (w * M) ** 2 / Z2)
    i2 = -1j * w * M * i1 / Z2
    vout = abs(i2) * R2
    deck("analytic", "transformer_sine", "coupled inductors (K=0.9) with a resistive load, phasor solution", f"""
V1 in 0 SIN(0 1 5k)
R1 in a 10
L1 a 0 1m
L2 out 0 4m
K1 L1 L2 0.9
R2 out 0 100
.tran 0 4m 0 1u
.meas tran vpp PP V(out) FROM=3m
.meas tran ipp PP I(L1) FROM=3m
""", [
        chk("vpp", 2 * vout, "2|I2| R2, I2 = -jwM I1/Z2"),
        chk("ipp", 2 * abs(i1), "2|I1|, I1 = A/(Z1 + (wM)^2/Z2)"),
    ])


def ctrl_linear():
    # V1 sine 1 V; E1 = 2 V(in); G1 = 1 mS * V(in) into 1k; F1 = 3 I(Vs) ; H1 = 500 * I(Vs)
    A = 1.0
    deck("analytic", "ctrl_linear", "linear E/F/G/H sources: exact gains", """
V1 in 0 SIN(0 1 1k)
R1 in 0 1k
E1 e 0 in 0 2
Re e 0 1k
G1 0 g in 0 1m
Rg g 0 2k
Vs in s 0
Rs s 0 500
F1 0 f Vs 3
Rf f 0 100
H1 h 0 Vs 500
Rh h 0 1k
.tran 0 2m
.meas tran epp PP V(e)
.meas tran gpp PP V(g)
.meas tran fpp PP V(f)
.meas tran hpp PP V(h)
""", [
        chk("epp", 2 * 2 * A, "2 * gain 2 * A", rtol=2e-3),
        chk("gpp", 2 * 1e-3 * 2e3 * A, "2 * gm Rg A", rtol=2e-3),
        chk("fpp", 2 * 3 * (A / 500) * 100, "2 * 3 * (A/500) * 100", rtol=2e-3),
        chk("hpp", 2 * 500 * (A / 500), "2 * 500 * A/500", rtol=2e-3),
    ])


# ---------------------------------------------------------------- analytic: rectifiers
def rect_ideal():
    Vp = 10.0
    deck("analytic", "rect_ideal", "behavioral ideal half- and full-wave rectifiers (B sources)", """
V1 in 0 SIN(0 10 1k)
B1 hw 0 V=max(V(in),0)
B2 fw 0 V=abs(V(in))
R1 hw 0 1k
R2 fw 0 1k
.tran 0 10m
.meas tran hwavg AVG V(hw) FROM=2m
.meas tran fwavg AVG V(fw) FROM=2m
.meas tran hwrms RMS V(hw) FROM=2m
.meas tran fwrms RMS V(fw) FROM=2m
""", [
        chk("hwavg", Vp / math.pi, "Vp/pi"),
        chk("fwavg", 2 * Vp / math.pi, "2Vp/pi"),
        chk("hwrms", Vp / 2, "Vp/2"),
        chk("fwrms", Vp / math.sqrt(2), "Vp/sqrt2"),
    ])


def rect_diode():
    # half-wave diode rectifier into R, Vp = 100 V: avg = (1/T) int max(0, v - vd(i)) / R
    Vp, R, Is, N = 100.0, 1e3, 1e-14, 1.0
    Vt = 1.380649e-23 * 300.15 / 1.602176634e-19

    def i_of(vs):
        if vs <= 0:
            return 0.0
        return bisect(lambda i: i * R + N * Vt * math.log(i / Is + 1) - vs, 0.0, vs / R)

    n = 20000
    avg = sum(i_of(Vp * math.sin(2 * math.pi * (k + 0.5) / n)) for k in range(n)) / n * R
    deck("analytic", "rect_diode", "half-wave diode rectifier into 1k, Vp = 100 V (Shockley drop)", """
V1 in 0 SIN(0 100 1k)
D1 in out DX
R1 out 0 1k
.model DX D(Is=1e-14 N=1)
.tran 0 5m
.meas tran vavg AVG V(out) FROM=1m
.meas tran vmax MAX V(out)
""", [
        chk("vavg", avg, "(1/T) int R i(t), i R + n Vt ln(i/Is+1) = v(t) (quasi-static)", rtol=3e-3),
        chk("vmax", R * i_of(Vp), "peak: i R + n Vt ln(i/Is+1) = Vp", rtol=2e-3),
    ])


# ---------------------------------------------------------------- analytic: switch-mode averages
# SWL is driven by V(0,gate): on when V(gate) < 2.5, complementary to SWH
SW_MODELS = """.model SWH SW(Ron=10m Roff=100meg Vt=2.5 Vh=0)
.model SWL SW(Ron=10m Roff=100meg Vt=-2.5 Vh=0)"""


def buck_sync():
    Vin, T, ton, tr, Ron, R = 12.0, 10e-6, 4.9e-6, 100e-9, 10e-3, 5.0
    D = (ton + tr) / T  # time above the 2.5 V threshold of a 0..5 V pulse
    vout = D * Vin * R / (R + Ron + RSER_L)
    deck("analytic", "buck_sync", f"synchronous buck, ideal-ish switches, D = {D:.3f}: Vout = D Vin R/(R+Ron+RL)", f"""
Vin vin 0 12
Vg gate 0 PULSE(0 5 0 100n 100n 4.9u 10u)
S1 vin sw gate 0 SWH
S2 sw 0 0 gate SWL
L1 sw out 100u
C1 out 0 10u
R1 out 0 5
{SW_MODELS}
.tran 0 3m
.meas tran vavg AVG V(out) FROM=2m
.meas tran iavg AVG I(L1) FROM=2m
.meas tran swavg AVG V(sw) FROM=2m
""", [
        chk("vavg", vout, "D Vin R/(R+Ron+Rser)"),
        chk("iavg", vout / R, "Vout/R"),
        chk("swavg", D * Vin - Ron * vout / R, "D Vin - Ron I"),
    ])


def boost_sync():
    Vin, T, ton, tr, Ron, R = 5.0, 10e-6, 3.9e-6, 100e-9, 10e-3, 20.0
    D = (ton + tr) / T
    vout = Vin / ((1 - D) + (RSER_L + Ron) / ((1 - D) * R))
    deck("analytic", "boost_sync", f"synchronous boost, D = {D:.3f}: Vout = Vin/((1-D) + (RL+Ron)/((1-D) R))", f"""
Vin vin 0 5
Vg gate 0 PULSE(0 5 0 100n 100n 3.9u 10u)
L1 vin sw 47u
S1 sw 0 gate 0 SWH
S2 sw out 0 gate SWL
C1 out 0 47u
R1 out 0 20
{SW_MODELS}
.tran 0 20m
.meas tran vavg AVG V(out) FROM=18m
.meas tran iavg AVG I(L1) FROM=18m
""", [
        chk("vavg", vout, "averaged sync-boost with conduction losses", rtol=3e-3),
        chk("iavg", vout / R / (1 - D), "Iout/(1-D)", rtol=3e-3),
    ])


# ---------------------------------------------------------------- analytic: Laplace (M1 feature)
def laplace():
    tau = 1e-4
    deck("analytic", "laplace1", "E LAPLACE=1/(1+s tau) step response (LTspice: FFT impulse response)", f"""
V1 in 0 PULSE(0 1 10u 1n 1n 1 2)
E1 out 0 in 0 Laplace=1/(1+{tau}*s)
R1 out 0 1k
.tran 0 1m
.meas tran v1 FIND V(out) AT={10e-6 + tau:.9g}
.meas tran v3 FIND V(out) AT={10e-6 + 3 * tau:.9g}
.meas tran t50 WHEN V(out)=0.5 RISE=1
""", [
        chk("v1", 1 - math.exp(-1), "1-e^-1", rtol=1e-2),
        chk("v3", 1 - math.exp(-3), "1-e^-3", rtol=1e-2),
        chk("t50", 10e-6 + tau * math.log(2), "td + tau ln2", rtol=1e-2),
    ])
    wn, z = 2 * math.pi * 10e3, 0.3
    wd = wn * math.sqrt(1 - z * z)

    def v(s):
        return 1 - math.exp(-z * wn * s) * (math.cos(wd * s) + z / math.sqrt(1 - z * z) * math.sin(wd * s))

    tp = math.pi / wd
    deck("analytic", "laplace2", "E LAPLACE second order wn = 2pi 10k, zeta = 0.3: overshoot", f"""
V1 in 0 PULSE(0 1 10u 1n 1n 1 2)
E1 out 0 in 0 Laplace={wn * wn:.9g}/(s*s+{2 * z * wn:.9g}*s+{wn * wn:.9g})
R1 out 0 1k
.tran 0 1m
.meas tran vmax MAX V(out)
.meas tran vpk FIND V(out) AT={10e-6 + tp:.9g}
.meas tran vend FIND V(out) AT=1m
""", [
        chk("vmax", v(tp), "1 + exp(-pi zeta/sqrt(1-zeta^2))", rtol=1e-2),
        chk("vpk", v(tp), "peak at pi/wd", rtol=1e-2),
        chk("vend", 1.0, "final value", rtol=1e-2),
    ])


# ---------------------------------------------------------------- guards: must not degrade
def highq_lc():
    # series RLC, Q = 50 at f0 = 10 kHz, driven at 0.99 f0; steady-state phasor amplitude
    L, C = 1e-3, 253.302959e-9
    w0 = 1 / math.sqrt(L * C)
    Q = 50.0
    R = w0 * L / Q - RSER_L
    f = 0.99 * w0 / 2 / math.pi
    w = 2 * math.pi * f
    Z = complex(R + RSER_L, w * L - 1 / (w * C))
    vc = abs(1 / Z * (1 / (1j * w * C)))
    tsettle = 2 * L / (R + RSER_L)
    deck("guards", "highq_lc", f"must not degrade: series RLC Q=50 driven at 0.99 f0 (settling tau {tsettle * 1e3:.2f} ms)", f"""
V1 in 0 SIN(0 1 {f:.9g})
R1 in a {R:.9g}
L1 a b 1m
C1 b 0 253.302959n
.tran 0 30m 0 0.25u
.meas tran vpp PP V(b) FROM=28m
.meas tran ipp PP I(L1) FROM=28m
""", [
        chk("vpp", 2 * vc, "2|1/(jwC Z)|, Q=50 (numerical damping or frequency warping moves it)", rtol=1e-2),
        chk("ipp", 2 / abs(Z), "2/|Z|", rtol=1e-2),
    ])
    # free ringing tank, Q = 50: v(t) = e^(-at)(cos wd t + a/wd sin wd t), maxima exactly at k Td
    Rr = w0 * L / Q - RSER_L
    n = 20
    a = w0 / (2 * Q)
    wd = math.sqrt(w0 * w0 - a * a)
    Td = 2 * math.pi / wd
    deck("guards", "lc_ring_q50", "must not degrade: free series LC ring, Q=50, .ic + uic; envelope at cycle 20", f"""
C1 a 0 253.302959n
L1 a b 1m
R1 b 0 {Rr:.9g}
.ic V(a)=1
.tran 0 {(n + 1) * Td:.9g} uic
.meas tran per TRIG V(a) VAL=0 RISE=2 TARG V(a) VAL=0 RISE=3
.meas tran vmax20 MAX V(a) FROM={(n - 0.5) * Td:.9g} TO={(n + 0.5) * Td:.9g}
""", [
        chk("per", Td, "2pi/wd", rtol=2e-3),
        chk("vmax20", math.exp(-a * n * Td), "exp(-a 20 Td) = exp(-pi 20/Q) (numerical damping lowers it)", rtol=1e-2),
    ])


def lc_osc():
    # lossless-ish LC oscillator from an initial current (uic); amplitude conserved
    L, C = 100e-6, 1e-6
    w0 = 1 / math.sqrt(L * C)
    T = 2 * math.pi / w0
    a = RSER_L / (2 * L)
    t_end = 100 * T
    deck("guards", "lc_osc", "must not degrade: LC oscillator, 100 cycles, only the 1 mOhm Rser loss", f"""
L1 a 0 100u
C1 a 0 1u
.ic V(a)=1
.tran 0 {t_end:.9g} 0 {T / 200:.6g} uic
.meas tran per TRIG V(a) VAL=0 RISE=50 TARG V(a) VAL=0 RISE=51
.meas tran vmax MAX V(a) FROM={98.5 * T:.9g} TO={99.5 * T:.9g}
""", [
        chk("per", T, "2 pi sqrt(LC)", rtol=1e-3),
        chk("vmax", math.exp(-a * 99 * T), "exp(-Rser t/2L) at cycle 99", rtol=1e-2),
    ])


def doubler():
    deck("guards", "doubler", "must not degrade: Villard voltage doubler, 10 V peak, 10k load", """
V1 in 0 SIN(0 10 10k)
C1 in a 10u
D1 0 a DX
D2 a out DX
C2 out 0 10u
R1 out 0 10k
.model DX D(Is=1e-14 N=1 Rs=0.1)
.tran 0 20m
.meas tran vavg AVG V(out) FROM=18m
.meas tran vmax MAX V(out)
.meas tran vmin MIN V(a) FROM=10m
""", [
        bound("vavg", 17.5, 20.0, "2 Vp minus two diode drops and ripple"),
        bound("vmax", None, 20.0, "cannot exceed 2 Vp"),
        bound("vmin", -1.0, -0.3, "clamped by D1 to one diode drop below 0 (D1 conducts every cycle)"),
    ])


def charge_pump():
    deck("guards", "charge_pump", "must not degrade: switched-capacitor doubler (4 switches, complementary clocks)", """
Vin vin 0 5
Vc1 p1 0 PULSE(0 5 0 10n 10n 4.9u 10u)
Vc2 p2 0 PULSE(0 5 5u 10n 10n 4.9u 10u)
S1 vin top p1 0 SWX
S2 bot 0 p1 0 SWX
S3 vin bot p2 0 SWX
S4 top out p2 0 SWX
Cf top bot 1u
Co out 0 10u
Rl out 0 1k
.model SWX SW(Ron=1 Roff=100meg Vt=2.5 Vh=0)
.tran 0 10m
.meas tran vavg AVG V(out) FROM=9m
.meas tran vmax MAX V(out)
""", [
        bound("vavg", 9.0, 10.0, "2 Vin minus switch drops at 10 mA"),
        bound("vmax", None, 10.0, "cannot exceed 2 Vin"),
    ])


def flyback_kick():
    # L charged to I0 = Vin/R via switch, then the switch opens: L rings into the snubber C.
    Vin, R, L, Cs = 10.0, 10.0, 100e-6, 1e-9
    I0 = Vin / (R + RSER_L + 10e-3)
    # after opening: series R-L-Cs loop driven by Vin, v_C(0) = Ron I0, i(0) = I0
    al = (R + RSER_L) / (2 * L)
    wd = math.sqrt(1 / (L * Cs) - al * al)
    A = 10e-3 * I0 - Vin
    B = (I0 / Cs + al * A) / wd
    vpk = max(Vin + math.exp(-al * t) * (A * math.cos(wd * t) + B * math.sin(wd * t))
              for t in (k * 1e-10 for k in range(20000)))
    deck("guards", "flyback_kick", "must not degrade: inductive kick into a 1 nF snubber (series RLC ring)", f"""
Vin vin 0 10
R1 vin a 10
L1 a d 100u
S1 d 0 g 0 SWX
Cs d 0 1n
Vg g 0 PULSE(5 0 200u 1n 1n 1 2)
.model SWX SW(Ron=10m Roff=1g Vt=2.5 Vh=0)
.tran 0 220u 0 5n
.meas tran vpk MAX V(d)
.meas tran tpk WHEN V(d)={0.5 * (Vin + vpk):.6g} RISE=1
""", [
        chk("vpk", vpk, "series R-L-C ring from i=I0 (closed form, max)", rtol=1e-2),
        bound("tpk", 200e-6, 201e-6, "kick within a quarter period of the opening"),
    ])


def ring_osc():
    R, C = 1e3, 1e-9
    # node starts each swing at p from the old rail; (1-p) y = 1/2, p = (1-p) y^3 with
    # y = exp(-d/RC)  ->  y^3 - 2y + 1 = 0  ->  y = (sqrt5 - 1)/2
    y = (math.sqrt(5) - 1) / 2
    per = 6 * R * C * math.log(1 / y)
    deck("guards", "ring_osc", "must not degrade: 3-stage ring oscillator of B-source inverters with RC delays", """
B1 x1 0 V=if(V(c3)>2.5,0,5)
R1 x1 c1 1k
C1 c1 0 1n
B2 x2 0 V=if(V(c1)>2.5,0,5)
R2 x2 c2 1k
C2 c2 0 1n
B3 x3 0 V=if(V(c2)>2.5,0,5)
R3 x3 c3 1k
C3 c3 0 1n
.ic V(c1)=0 V(c2)=5 V(c3)=0
.tran 0 100u 0 1n uic
.meas tran per TRIG V(c1) VAL=2.5 RISE=10 TARG V(c1) VAL=2.5 RISE=11
""", [
        chk("per", per, "6 RC ln(1/y), y^3-2y+1=0 (ideal comparator inverters)", rtol=1e-2),
    ])


def relax_osc():
    # C charges through R from Vcc; switch S (Ron) across C turns on at Vt+Vh, off at Vt-Vh.
    Vcc, R, C, Ron, Vt, Vh = 10.0, 10e3, 10e-9, 1e3, 5.0, 2.0
    vhi, vlo = Vt + Vh, Vt - Vh
    t_charge = R * C * math.log((Vcc - vlo) / (Vcc - vhi))
    Rp = R * Ron / (R + Ron)
    vinf = Vcc * Ron / (R + Ron)
    t_dis = Rp * C * math.log((vhi - vinf) / (vlo - vinf))
    # uic: the circuit has no DC solution (LTspice's OP search runs for > 300 s without uic)
    deck("guards", "relax_osc", "must not degrade: relaxation oscillator with LTspice SW hysteresis (Vt=5, Vh=2), uic", f"""
Vcc vcc 0 10
R1 vcc c 10k
C1 c 0 10n
S1 c 0 c 0 SWH
.model SWH SW(Ron=1k Roff=1g Vt=5 Vh=2)
.ic V(c)=0
.tran 0 2m 0 100n uic
.meas tran per TRIG V(c) VAL=6 RISE=5 TARG V(c) VAL=6 RISE=6
.meas tran vmax MAX V(c) FROM=0.5m
.meas tran vmin MIN V(c) FROM=0.5m
""", [
        chk("per", t_charge + t_dis, "RC ln((Vcc-Vlo)/(Vcc-Vhi)) + (R||Ron)C ln(...) (LTspice hysteresis: on at Vt+Vh, off at Vt-Vh)", rtol=2e-2),
        bound("vmax", vhi - 0.05, vhi + 0.2, "Vt+Vh plus the overshoot of one step"),
        bound("vmin", vlo - 0.1, vlo + 0.05, "Vt-Vh minus the undershoot of one step of the (R||Ron)C = 9 us discharge"),
    ])


# ---------------------------------------------------------------- guards: must catch (C3)
def clamp_latch():
    deck("guards", "clamp_latch", "MUST CATCH (ROBUST-FINDINGS C3): +-5 A into 1 nF clamped by n=0.1 diodes; "
         "clamped-mode tau ~0.5 ps; trapezoidal ringing must not be accepted", """
Vdd vdd 0 5
Vclk clk 0 SIN(0 0.5 100k)
G1 0 q clk 0 10
C1 q 0 1n
D1 q vdd DCL
D2 0 q DCL
R1 q 0 100k
B1 lat 0 V=if(V(q)>2.5,5,0)
R2 lat l2 1k
C2 l2 0 100p
.model DCL D(Is=1e-14 N=0.1)
.tran 0 200u
.meas tran qmax MAX V(q)
.meas tran qmin MIN V(q)
.meas tran qavg AVG V(q) FROM=100u
.meas tran lavg AVG V(l2) FROM=100u
""", [
        bound("qmax", None, 5.5, "clamped one (n=0.1) diode drop above 5 V; accepted ringing would exceed it"),
        bound("qmin", -0.5, None, "clamped one diode drop below 0"),
        chk("qavg", 2.5, "symmetric drive: half the time at each rail", rtol=2e-2, atol=5e-2),
        chk("lavg", 2.5, "latch output duty 50 %", rtol=2e-2, atol=5e-2),
    ])


def main():
    for f in (rc_step, rl_step, rc_ic, i_charge, rlc_step, rc_sine, rl_sine, transformer_sine, ctrl_linear,
              rect_ideal, rect_diode, buck_sync, boost_sync, laplace,
              highq_lc, lc_osc, doubler, charge_pump, flyback_kick, ring_osc, relax_osc, clamp_latch):
        f()
    for group, items in OUT.items():
        d = HERE / group
        d.mkdir(exist_ok=True)
        for name, text, exp in items:
            (d / f"{name}.net").write_text(text)
            (d / f"{name}.expect.json").write_text(json.dumps(exp, indent=1) + "\n")
        print(f"{group}: {len(items)} decks")


if __name__ == "__main__":
    main()
