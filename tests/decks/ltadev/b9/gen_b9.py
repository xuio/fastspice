#!/usr/bin/env python3
"""B9: SCHMITT Td = 0 on slow input ramps: where does the output transition start relative to
the input's trip crossing (Vt+Vh rising, Vt-Vh falling), and how does that depend on the step pattern?
Each deck: one SCHMITT, a PWL ramp crossing the trip once (and back for the falling trip), a 1Meg load.
Writes b9_<name>.net next to this script."""
import os

HERE = os.path.dirname(os.path.abspath(__file__))
# name: (slope V/us, A-device params, extra lines, .tran)
CASES = {
    # the instance class: Vt 1.18, Vh 10m, Trise 20n, 0.25 V/us
    "r025_tr20": (0.25, "Vt=1.18 Vh=10m Trise=20n", "", ".tran 0 400n"),
    "r025_tr0": (0.25, "Vt=1.18 Vh=10m", "", ".tran 0 400n"),
    "r025_tr20_ms1n": (0.25, "Vt=1.18 Vh=10m Trise=20n", "", ".tran 0 400n 0 1n"),
    "r025_tr20_ms10n": (0.25, "Vt=1.18 Vh=10m Trise=20n", "", ".tran 0 400n 0 10n"),
    "r025_tr20_tf20": (0.25, "Vt=1.18 Vh=10m Trise=20n Tfall=20n", "", ".tran 0 400n"),
    "r025_tr20_vh0": (0.25, "Vt=1.19 Vh=0 Trise=20n", "", ".tran 0 400n"),
    "r25_tr20": (2.5, "Vt=1.18 Vh=10m Trise=20n", "", ".tran 0 40n"),
    "r0025_tr20": (0.025, "Vt=1.18 Vh=10m Trise=20n", "", ".tran 0 4u"),
    "r025_tr20_c": (0.25, "Vt=1.18 Vh=10m Trise=20n Cout=1p", "", ".tran 0 400n"),
    # an RC elsewhere sets a fine step pattern (as the vendor deck's analog part does)
    "r025_tr20_rc": (0.25, "Vt=1.18 Vh=10m Trise=20n",
                     "Vs s 0 SIN(0 1 50Meg)\nRs s n 1k\nCs n 0 1p\n", ".tran 0 400n"),
}


def deck(name, slope, par, extra, tran):
    # ramp from 1.17 V at 20 ns: rising trip 1.19 at 20n + 0.02/slope; then back down (falling trip 1.17)
    t_up = 0.03 / slope * 1e-6  # 1.17 -> 1.20
    t1 = 20e-9 + t_up
    t2 = t1 + 20e-9
    t3 = t2 + t_up
    pwl = f"PWL(0 1.17 20n 1.17 {t1:.6g} 1.20 {t2:.6g} 1.20 {t3:.6g} 1.165)"
    stop = tran.split()[2]
    return (f"* B9 probe {name}: SCHMITT Td=0, input ramp {slope} V/us ({par})\n"
            f"Vin in 0 {pwl}\n"
            f"A1 in 0 0 0 0 qb q 0 SCHMITT {par}\n"
            "RLq q 0 1Meg\nRLqb qb 0 1Meg\n"
            f"{extra}"
            f"{tran}\n"
            ".options plotwinsize=0\n"
            ".save V(in) V(q) V(qb)\n"
            f"* stop {stop}\n"
            ".end\n")


for n, (s, p, e, t) in CASES.items():
    # extend the stop time to cover the down ramp
    t_up = 0.03 / s
    stop_us = 0.02 + t_up + 0.02 + t_up + 0.04
    t = t.split()
    t[2] = f"{stop_us:.4g}u"
    with open(os.path.join(HERE, f"b9_{n}.net"), "w") as f:
        f.write(deck(n, s, p, e, " ".join(t)))
print(len(CASES), "decks")
