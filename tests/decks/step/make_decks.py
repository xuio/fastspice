#!/usr/bin/env python3
"""Write the step-control probe decks (F1/F2).

    python3 tests/decks/step/make_decks.py

Every deck saves every accepted point (`plotwinsize=0`) so LTspice's step sequence can be read
from its .raw (`run_probes.py`). Source-only decks (no reactive element) have no LTE limit: their
steps are set by the controller's own rules (maxstep, source caps, breakpoints).
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent
OPT = ".options plotwinsize=0 numdgt=15"

R = "R1 a 0 1k"
DECKS = {
    # (a) SIN step cap
    "sin_r": ("SIN into R only: step cap per period", ["V1 a 0 SIN(0 1 1k)", R], ".tran 0 100m"),
    "sin_r_tmax_big": ("SIN into R, Tmax above the period cap", ["V1 a 0 SIN(0 1 1k)", R],
                       ".tran 0 100m 0 1m"),
    "sin_r_tmax_small": ("SIN into R, Tmax below the period cap", ["V1 a 0 SIN(0 1 1k)", R],
                         ".tran 0 20m 0 10u"),
    "sin_r_10k": ("SIN 10k into R", ["V1 a 0 SIN(0 1 10k)", R], ".tran 0 10m"),
    "sin_r_2src": ("two SIN sources 1k and 3k",
                   ["V1 a 0 SIN(0 1 1k)", R, "V2 b 0 SIN(0 1 3k)", "R2 b 0 1k"], ".tran 0 100m"),
    "sin_r_ncyc": ("SIN with Ncycles=10", ["V1 a 0 SIN(0 1 1k 0 0 0 10)", R], ".tran 0 100m"),
    "sin_r_td": ("SIN with Td=20m", ["V1 a 0 SIN(0 1 1k 20m)", R], ".tran 0 100m"),
    "sin_r_theta": ("damped SIN theta=100", ["V1 a 0 SIN(0 1 1k 0 100)", R], ".tran 0 100m"),
    "sin_r_amp0": ("SIN with zero amplitude", ["V1 a 0 SIN(1 0 1k)", R], ".tran 0 100m"),
    "sin_r_phase": ("SIN with phase 90", ["V1 a 0 SIN(0 1 1k 0 0 90)", R], ".tran 0 100m"),
    "sin_r_freq0": ("SIN with zero frequency", ["V1 a 0 SIN(0 1 0)", R], ".tran 0 100m"),
    "bsin_r": ("B-source sine into R", ["B1 a 0 V=sin(2*pi*1k*time)", R], ".tran 0 100m"),
    "isin_r": ("SIN current source into R", ["I1 0 a SIN(0 1m 1k)", R], ".tran 0 100m"),
    "sin_rc": ("SIN into RC", ["V1 a 0 SIN(0 1 1k)", "R1 a b 1k", "C1 b 0 1u"], ".tran 0 100m"),
    "sin_r_tstart": ("SIN into R with tstart", ["V1 a 0 SIN(0 1 1k)", R], ".tran 0 100m 50m"),
    # (b) PULSE edges
    "pulse_r": ("PULSE into R: corners", ["V1 a 0 PULSE(0 1 1m 10u 10u 2m 5m)", R], ".tran 0 20m"),
    "pulse_rc": ("PULSE into RC", ["V1 a 0 PULSE(0 1 1m 10u 10u 2m 5m)", "R1 a b 1k",
                                   "C1 b 0 100n"], ".tran 0 20m"),
    "pulse_r_fast": ("fast PULSE into R", ["V1 a 0 PULSE(0 1 0 1n 1n 5u 10u)", R],
                     ".tran 0 100u"),
    "pulse_rc_fast": ("fast PULSE into RC", ["V1 a 0 PULSE(0 1 0 1n 1n 5u 10u)", "R1 a b 1k",
                                             "C1 b 0 1n"], ".tran 0 100u"),
    "pulse_r_tr0": ("PULSE with zero Tr/Tf", ["V1 a 0 PULSE(0 1 1m 0 0 2m 5m)", R],
                    ".tran 0 20m"),
    # (c)/(d) first step, maxstep without Tmax
    "dc_r": ("DC into R: maxstep without Tmax", ["V1 a 0 1", R], ".tran 0 1"),
    "dc_r_tstart": ("DC into R with tstart", ["V1 a 0 1", R], ".tran 0 1 0.5"),
    "dc_r_tstep": ("DC into R with tstep", ["V1 a 0 1", R], ".tran 1m 1"),
    "dc_r_tstop3": ("DC into R, tstop 3", ["V1 a 0 1", R], ".tran 0 3"),
    "dc_rc": ("DC into RC", ["V1 a 0 1", "R1 a b 1k", "C1 b 0 1u"], ".tran 0 10m"),
    # (e) PWL corners
    "pwl_r": ("PWL into R: corners", ["V1 a 0 PWL(0 0 1m 1 2m 1 3m 0 10m 0)", R], ".tran 0 20m"),
    "pwl_rc": ("PWL into RC", ["V1 a 0 PWL(0 0 1m 1 2m 1 3m 0 10m 0)", "R1 a b 1k", "C1 b 0 1u"],
               ".tran 0 20m"),
    "pwl_r_dense": ("PWL with corners 1u apart",
                    ["V1 a 0 PWL(0 0 1u 1 2u 0 3u 1 4u 0 5u 1 6u 0)", R], ".tran 0 20m"),
    # wave 4: PULSE corner rules, PWL cap, maxstep precedence, A-device edges
    "pulse_asym": ("PULSE with Tr != Tf", ["V1 a 0 PULSE(0 1 0 1n 20n 3u 10u)", R], ".tran 0 30u"),
    "pulse_td": ("PULSE with Td", ["V1 a 0 PULSE(0 1 2.5u 1n 1n 3u 10u)", R], ".tran 0 30u"),
    "pulse_2src": ("two PULSE sources", ["V1 a 0 PULSE(0 1 0 1n 1n 5u 10u)", R,
                                         "V2 b 0 PULSE(0 1 3u 10n 10n 2u 7u)", "R2 b 0 1k"],
                   ".tran 0 30u"),
    "pulse_tmax": ("PULSE with Tmax 1u", ["V1 a 0 PULSE(0 1 0 1n 1n 5u 10u)", R],
                   ".tran 0 30u 0 1u"),
    "pulse_tmax_opt": ("PULSE, Tmax 1u and .options maxstep 0.2u",
                       ["V1 a 0 PULSE(0 1 0 1n 1n 5u 10u)", R, ".options maxstep=0.2u"],
                       ".tran 0 30u 0 1u"),
    "pulse_opt_tmax": ("PULSE, Tmax 0.2u and .options maxstep 1u",
                       ["V1 a 0 PULSE(0 1 0 1n 1n 5u 10u)", R, ".options maxstep=1u"],
                       ".tran 0 30u 0 0.2u"),
    "pulse_opt_only": ("PULSE, .options maxstep 0.2u only",
                       ["V1 a 0 PULSE(0 1 0 1n 1n 5u 10u)", R, ".options maxstep=0.2u"],
                       ".tran 0 30u"),
    "pulse_slow": ("PULSE with edges longer than maxstep", ["V1 a 0 PULSE(0 1 0 2u 3u 5u 20u)", R],
                   ".tran 0 60u"),
    "pulse_ncyc": ("PULSE with Ncycles 2", ["V1 a 0 PULSE(0 1 0 1n 1n 5u 10u 2)", R],
                   ".tran 0 50u"),
    "pulse_rlc": ("fast PULSE into RLC", ["V1 a 0 PULSE(0 1 0 1n 1n 5u 10u)", "R1 a b 10",
                                          "L1 b c 1u", "C1 c 0 10n"], ".tran 0 50u"),
    "pwl_seg": ("PWL with segments 10u 2u 18u 1u 4u 5u",
                ["V1 a 0 PWL(0 0 10u 1 12u 0 30u 1 31u 0 35u 0 40u 1)", R], ".tran 0 20m"),
    "pwl_flat": ("PWL with flat segments 1u apart", ["V1 a 0 PWL(0 0 1u 0 2u 0 3u 1 4u 1)", R],
                 ".tran 0 20m"),
    "pwl_dense2": ("PWL with corners 2u apart", ["V1 a 0 PWL(0 0 2u 1 4u 0 6u 1)", R],
                   ".tran 0 20m"),
    "pwl_rc_dense": ("PWL corners 1u apart into RC",
                     ["V1 a 0 PWL(0 0 1u 1 2u 0 3u 1 4u 0 5u 1 6u 0)", "R1 a b 1k",
                      "C1 b 0 100p"], ".tran 0 100u"),
    "adev_buf": ("A-device BUF edges (input PWL ramp)",
                 ["V1 in 0 PWL(0 0 10u 5 20u 0)",
                  "A1 in 0 0 0 0 0 out 0 BUF Vhigh=5 Vlow=0 Ref=2.5 Trise=0.5n Tfall=0.5n Td=0.5n",
                  "R1 out 0 1k"], ".tran 0 30u"),
    "adev_buf_rc": ("A-device BUF edges into RC",
                    ["V1 in 0 PWL(0 0 10u 5 20u 0)",
                     "A1 in 0 0 0 0 0 out 0 BUF Vhigh=5 Vlow=0 Ref=2.5 Trise=0.5n Tfall=0.5n Td=0.5n",
                     "R1 out b 1k", "C1 b 0 10p"], ".tran 0 30u"),
    "adev_buf_step": ("A-device BUF without slewing", ["V1 in 0 PWL(0 0 10u 5 20u 0)",
                      "A1 in 0 0 0 0 0 out 0 BUF Vhigh=5 Vlow=0 Ref=2.5 Td=0.5n", "R1 out 0 1k"],
                      ".tran 0 30u"),
    "stiff_rc": ("stiff RC pair, long run (first step vs floor)",
                 ["V1 a 0 1", "R1 a b 1", "C1 b 0 1", "R2 b c 1m", "C2 c 0 1n"],
                 ".tran 0 14400"),
    "stiff_rc_uic": ("stiff RC pair, long run with Tmax and uic",
                     ["V1 a 0 PWL(0 0 1 1)", "R1 a b 1", "C1 b 0 1", "R2 b c 1m", "C2 c 0 1n"],
                     ".tran 10 14400 0 10 uic"),
}

# Remainder threshold before a PULSE corner: with tstop 100u LTspice's doubling
# reaches t = f32(1e-9) after 11 steps with h = f32(1e-9)/2; a first corner at
# f32(1e-9) + r leaves the remainder r after the step h.
F32_1N = 9.999999717180685e-10
for _k in range(17, 9, -1):
    _r = 10.0 ** -_k
    DECKS[f"pulse_rem{_k}"] = (f"PULSE corner {_r:g} s after the doubling lands",
                               [f"V1 a 0 PULSE(0 1 {F32_1N + _r:.16e} 1n 1n 5u 10u)", R],
                               ".tran 0 100u")
for _r in (2e-13, 4e-13, 7e-13):
    DECKS[f"pulse_rem_100u_{_r:.0e}".replace("-", "m")] = (
        f"PULSE corner {_r:g} s after the doubling lands",
        [f"V1 a 0 PULSE(0 1 {F32_1N + _r:.16e} 1n 1n 5u 10u)", R], ".tran 0 100u")

# The same with other maxsteps (floor 1e-5*maxstep vs 1e-3*h): LTspice's first step is
# f32(1e-5*maxstep); 14 doublings later t = h = 8*f32(10^e) and the corner sits at 16*f32(10^e) + r.
F32 = {-8: 9.99999993922529e-09, -7: 1.0000000116860974e-07}
for _e, _tstop, _rs in ((-8, "1m", (3e-12, 3e-11, 3e-10, 3e-9)), (-7, "10m", (1e-13, 3e-13, 1e-12, 3e-11, 3e-10, 3e-9))):
    for _r in _rs:
        _name = f"pulse_rem_{_tstop}_{_r:.0e}".replace("-", "m").replace("+", "")
        DECKS[_name] = (f"PULSE corner {_r:g} s after the doubling lands (tstop {_tstop})",
                        [f"V1 a 0 PULSE(0 1 {16 * F32[_e] + _r:.16e} 1u 1u 5u)", R],
                        f".tran 0 {_tstop}")

DECKS.update({
    "pwl_late": ("PWL starting at 10u", ["V1 a 0 PWL(10u 0 11u 1 12u 0 14u 1)", R], ".tran 0 20m"),
    "pwl_repeat": ("PWL repeat forever", ["V1 a 0 PWL REPEAT FOREVER (0 0 1u 1 2u 0) ENDREPEAT", R],
                   ".tran 0 2m"),
    # Slewing BUF with both shunts (LTspice limits the steps around the input
    # crossing and the slew; trtol-dependent, reltol/abstol/chgtol/vntol/Vhigh-independent; not
    # modelled) and with one shunt (LTspice's steps = ours exactly)
    "adev_slew_shunt2": ("slewing BUF, Rhigh and Rlow (both shunts)",
                         ["Vi i 0 PULSE(0 1 1u 1n 1n 9u 20u)",
                          "A1 i 0 0 0 0 0 q 0 BUF Vhigh=5 Ref=0.5 Trise=20n Rhigh=10 Rlow=30",
                          "R1 q 0 1k"], ".tran 0 20u 0 10n"),
    "adev_slew_shunt1": ("slewing BUF, Rlow only (one shunt)",
                         ["Vi i 0 PULSE(0 1 1u 1n 1n 9u 20u)",
                          "A1 i 0 0 0 0 0 q 0 BUF Vhigh=5 Ref=0.5 Trise=20n Tfall=50n Rlow=20",
                          "R1 q 0 1k"], ".tran 0 20u 0 10n"),
    "pwl_2src":("two PWL sources", ["V1 a 0 PWL(0 0 10u 1 20u 0)", R,
                                     "V2 b 0 PWL(0 0 1u 1 2u 0)", "R2 b 0 1k"], ".tran 0 20m"),
})


def main() -> None:
    for name, (title, lines, tran) in DECKS.items():
        text = "\n".join([f"* {title}", *lines, tran, OPT, ".end"]) + "\n"
        (HERE / f"{name}.net").write_text(text)
    print(f"{len(DECKS)} decks")


if __name__ == "__main__":
    main()
