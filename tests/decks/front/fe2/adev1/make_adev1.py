#!/usr/bin/env python3
"""Write the analog special-function A-device probes into this directory: one
deck per question, so a construct LTspice rejects fails only its own deck. All content is
synthetic.

  python3 tests/decks/front/fe2/adev1/make_adev1.py
  local-lt.sh 'python3 scripts/ltspice_capture.py tests/decks/front/fe2/adev1 tests/fixtures/ltspice/front/fe2/adev1'

Groups:
- va_*: VARISTOR (n1, n2 control; clamp between n7 and n8);
- sh_*: SAMPLEHOLD (n1 - n2 input, n3 CLK or n4 S/H, output n7);
- mo_*: MODULATOR (n1 FM, n2 AM, n3 enable, n6 cos, n7 sin);
- da_*: DAC5 (n1..n5 bits, resistance n7 - n8).
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent
OPT = ".options numdgt=15 plotwinsize=0\n"
D: dict[str, str] = {}

# ------------------------------------------------------------------------------- VARISTOR
# static output law at fixed controls (.dc of the forced output voltage)
VA_OUT = [
    ("c5", ""),
    ("c5", "rclamp=10"),
    ("c5", "rclamp=0.1"),
    ("c5", "rclamp=0"),
    ("c5", "roff=100"),
    ("c5", "rout=10"),
    ("c5", "roff=100 rout=10"),
    ("c5", "rout=10 roff=100"),
    ("c5", "roff=0"),
    ("c5", "g=0.5"),
    ("c5", "g=2 ref=-0.5"),
    ("c5", "ref=0.75"),
    ("c5", "vt=6"),
    ("c5", "table(0 3 10 3)"),
    ("c5", "table(-10 8 0 1 10 3)"),
    ("c5", "table(-2 1 0 0 0 2 2 3)"),
    ("c5", "tbl(-6, 4, -4, 2)"),
    ("c5", "table(-1 -2 1 -2)"),
    ("c5", "g=-1"),
    ("c5", "table(-10 2 10 4) rclamp=2 roff=50"),
    ("c5", "table(0 1 1 2) table(0 4 1 4)"),
]
L = ["* VARISTOR static law: sweep of the forced output at V(n1,n2) = -5 (c5 = 5 on n2)",
     "Vs s 0 0", "V5 c5 0 5"]
for k, (ctl, par) in enumerate(VA_OUT):
    L.append(f"Vm{k} s o{k} 0")
    L.append(f"A{k} 0 {ctl} 0 0 0 0 o{k} 0 VARISTOR {par}")
D["va_out"] = "\n".join(L) + "\n.dc Vs -12 12 0.05\n" + OPT + ".end\n"

# breakdown voltage versus the control: outputs forced to +-20 V, rclamp = 1
VA_CTL = [
    ("c 0", ""),
    ("0 c", ""),
    ("c 0", "ref=-0.5"),
    ("c 0", "ref=0.5"),
    ("c 0", "g=0.5"),
    ("c 0", "g=2 ref=-0.5"),
    ("c 0", "g=-1"),
    ("c 0", "vt=1.4"),
    ("c 0", "vt=1.5 ref=-0.5"),
    ("c 0", "vt=1.5 ref=0.25 g=2"),
    ("c 0", "vt=-1 ref=-0.5"),
    ("c 0", "table(-10 -5 10 15)"),
    ("0 c", "table(-10 -5 10 15)"),
    ("c 0", "table(-10 -5 10 15) ref=1 g=2 vt=3"),
    ("c 0", "table(-2 1 2 3)"),
    ("c 0", "table(0 0 1 1 3 2)"),
    ("c 0", "table(.5 0 10.5 10)"),
]
L = ["* VARISTOR breakdown voltage versus V(n1,n2): outputs at +20 and -20 V", "V1 c 0 0",
     "Vp p 0 20", "Vn n 0 -20"]
for k, (pins, par) in enumerate(VA_CTL):
    n1, n2 = pins.split()
    for s in "pn":
        L.append(f"Vm{s}{k} {s} o{s}{k} 0")
        L.append(f"A{s}{k} {n1} {n2} 0 0 0 0 o{s}{k} 0 VARISTOR {par}")
D["va_ctl"] = "\n".join(L) + "\n.dc V1 -10 10 0.05\n" + OPT + ".end\n"

# vt boundary on exactly representable control values
L = ["* VARISTOR vt boundary (|u| < vt gives Vbr = 0)", "V1 c 0 0", "Vp p 0 20", "Vn n 0 -20"]
for k, par in enumerate(["vt=1.5", "vt=1.5 ref=-.5", "vt=1.5 ref=.25", "vt=1.5 g=2", "vt=0"]):
    for s in "pn":
        L.append(f"Vm{s}{k} {s} o{s}{k} 0")
        L.append(f"A{s}{k} c 0 0 0 0 0 o{s}{k} 0 VARISTOR {par}")
D["va_vt"] = ("\n".join(L) + "\n.dc V1 list -2 -1.5000001 -1.5 -1.4999999 -1 0 1 1.4999999 1.5 "
              "1.5000001 2\n" + OPT + ".end\n")

# pins: com offset, inputs tied to com, n3..n6 connected (.op)
D["va_pins"] = """* VARISTOR pins: com offset, n1 or n2 tied to com, n3..n6 connected
Vk k 0 1
Vc c 0 2.5
Vx x 0 3
Vs s 0 4.25
Vm1 s a1 0
A1 k 0 k k k k a1 k VARISTOR
Vm2 s a2 0
A2 c k k k k k a2 k VARISTOR
Vm3 s a3 0
A3 c 0 x 0 0 0 a3 0 VARISTOR
Vm4 s a4 0
A4 c 0 0 x 0 0 a4 0 VARISTOR
Vm5 s a5 0
A5 c 0 0 0 x 0 a5 0 VARISTOR
Vm7 s a7 0
A7 c 0 0 0 0 0 a7 0 VARISTOR rclamp=1K
Vm8 c a8 0
A8 c 0 0 0 0 0 a8 0 VARISTOR
.op
""" + OPT + ".end\n"

# transient: the static law at every accepted point, the control moving
D["va_pin6"] = """* VARISTOR n6 connected: conducts like a second clamp output (fastspice refuses)
Vc c 0 2.5
Vx x 0 3
Vs s 0 4.25
Vm6 s a6 0
A6 c 0 0 0 0 x a6 0 VARISTOR
.op
""" + OPT + ".end\n"

D["va_tran"] = """* VARISTOR transient: static law at every point (control and output moving)
V1 c 0 PWL(0 0 1u 10 2u 0 3u 5 3.5u -3 4u 4)
V2 s 0 SINE(0 12 1.3Meg)
R1 s o1 10
A1 c 0 0 0 0 0 o1 0 VARISTOR rclamp=2 roff=1k
R2 s o2 10
A2 c 0 0 0 0 0 o2 0 VARISTOR g=.7 ref=-.4 vt=.5 rclamp=.5
R3 s o3 10
A3 c 0 0 0 0 0 o3 0 VARISTOR table(-10 8 0 1 10 3)
R4 s o4 100
A4 o4 0 0 0 0 0 o4 0 VARISTOR g=.5 rclamp=10
.tran 0 5u 0 10n
""" + OPT + ".end\n"

# refusals / LTspice errors
D["va_err_tab1"] = ("* VARISTOR table with one pair (LTspice: fatal)\nV1 c 0 1\nR1 c o 1k\n"
                    "A1 c 0 0 0 0 0 o 0 VARISTOR table(0 3)\n.op\n.end\n")
D["va_err_tabodd"] = ("* VARISTOR table with an odd count (LTspice: fatal)\nV1 c 0 1\nR1 c o 1k\n"
                      "A1 c 0 0 0 0 0 o 0 VARISTOR table(-2 1 0 0 2)\n.op\n.end\n")
D["va_err_unknown"] = ("* VARISTOR unknown parameter\nV1 c 0 1\nR1 c o 1k\n"
                       "A1 c 0 0 0 0 0 o 0 VARISTOR foo=1\n.op\n.end\n")
D["va_unsorted"] = ("* VARISTOR unsorted table (LTspice runs; fastspice refuses)\nV1 c 0 0\n"
                    "Vp p 0 20\nVm p o 0\nA1 c 0 0 0 0 0 o 0 VARISTOR table(2 1 0 0 -2 3)\n"
                    ".dc V1 -3 3 0.25\n" + OPT + ".end\n")

# ----------------------------------------------------------------------------- SAMPLEHOLD
D["sh_op"] = """* SAMPLEHOLD .op: the output is ic (default 0) whatever CLK and S/H; default clamps
Vin in 0 0.7
Vhi hi 0 1
Vk k 0 0.2
A1 in 0 hi 0 0 0 o1 0 SAMPLEHOLD
A2 in 0 0 hi 0 0 o2 0 SAMPLEHOLD
A3 in 0 hi 0 0 0 o3 0 SAMPLEHOLD ic=.3
A4 in 0 0 hi 0 0 o4 0 SAMPLEHOLD ic=.3
A5 in 0 hi k k k o5 k SAMPLEHOLD ic=.3
A6 in 0 0 hi 0 0 o6 0 SAMPLEHOLD ic=.3 vhigh=.2
A7 0 0 hi 0 0 0 o7 0 SAMPLEHOLD ic=25
A8 0 0 hi 0 0 0 o8 0 SAMPLEHOLD ic=-25
A9 0 0 hi 0 0 0 o9 0 SAMPLEHOLD ic=25 rout=100
A10 0 0 hi 0 0 0 o10 0 SAMPLEHOLD ic=25 rout=100 rclamp=2
A11 0 0 hi k k k o11 k SAMPLEHOLD ic=25
R11 o11 0 1k
A12 0 0 hi 0 0 0 o12 0 SAMPLEHOLD ic=3
R12 o12 0 1
A13 0 0 hi 0 0 0 o13 0 SAMPLEHOLD ic=.5 vlow=.8 vhigh=2 rclamp=5
.op
""" + OPT + ".end\n"

# output stage: a value held from the OP (ic), the forced output ramped slowly
SH_STAGE = [
    ("0", "ic=.5"),
    ("0", "ic=.5 vhigh=.8 vlow=.2"),
    ("0", "ic=.5 vhigh=.8 vlow=.2 rclamp=5"),
    ("0", "ic=.5 vhigh=.8"),
    ("0", "ic=.5 vlow=.2"),
    ("0", "ic=.5 vhigh=.8 vlow=.2 rout=10"),
    ("0", "ic=.5 vhigh=.8 vlow=.2 rout=10 rclamp=1"),
    ("0", "ic=.5 rout=0"),
    ("k", "ic=.5 vhigh=.8 vlow=.2"),
]
L = ["* SAMPLEHOLD output stage: held ic, forced output ramped from -15 to 15 V",
     "Vs s 0 PWL(0 -15 10m 15)", "Vk k 0 1", "Vlo lo 0 0"]
for k, (com, par) in enumerate(SH_STAGE):
    ck = "lo" if com == "k" else "lo"
    L.append(f"Vm{k} s o{k} 0")
    L.append(f"A{k} 0 {com} {ck} {com} {com} {com} o{k} {com} SAMPLEHOLD {par}")
D["sh_stage"] = "\n".join(L) + "\n.tran 0 10m 0 10u\n" + OPT + ".end\n"

# edge mode: input = time in us + 0.25; thresholds, equality, OP state, tau, cout, in-, com
D["sh_edge"] = """* SAMPLEHOLD edge mode (n3 CLK): input = t[us] + 0.25
Vin in 0 PWL(0 0.25 10u 10.25)
Vck ck 0 PULSE(0 3 1u 1u 1u 2u 6u)
Veq eq 0 PWL(0 0 1u 0.5 2u 0.5 2.5u 1 4u 1 5u 0.5 6u 0.5 6.5u 0 7u 0 8u 1)
Vhi hi 0 1
Vn n 0 0.25
Vk k 0 1
Vck2 ck2 0 PULSE(1 4 1u 1u 1u 2u 6u)
A1 in 0 hi 0 0 0 o1 0 SAMPLEHOLD
A2 in 0 ck 0 0 0 o2 0 SAMPLEHOLD ic=0.3
A3 in 0 ck 0 0 0 o3 0 SAMPLEHOLD cout=1n
A4 in 0 ck 0 0 0 o4 0 SAMPLEHOLD tau=1u
A5 in 0 ck 0 0 0 o5 0 SAMPLEHOLD ref=1.5
A6 in 0 ck 0 0 0 o6 0 SAMPLEHOLD vhigh=5 vlow=0
A7 in 0 eq 0 0 0 o7 0 SAMPLEHOLD
A8 in 0 eq 0 0 0 o8 0 SAMPLEHOLD tau=1u ic=2
A9 in n ck 0 0 0 o9 0 SAMPLEHOLD
A10 in 0 ck2 k k k o10 k SAMPLEHOLD
A11 in k ck2 k k k o11 k SAMPLEHOLD ref=1
R11 o11 0 1k
.tran 0 10u 0 10n
""" + OPT + ".end\n"

# level mode (n4 S/H): track while S/H >= ref, hold the last tracked value
D["sh_level"] = """* SAMPLEHOLD level mode (n4 S/H): input = t[us] + 0.25
Vin in 0 PWL(0 0.25 10u 10.25)
Vsh sh 0 PWL(0 1 3u 1 3.001u 0 6u 0 6.001u 1 7u 1 7.001u 0)
Vck ck 0 PULSE(0 3 1u 1u 1u 2u 6u)
Veq eq 0 PWL(0 0 1u 0.5 2u 0.5 2.5u 0)
Vs2 s2 0 PWL(0 0 2u 0 2.001u 1 4u 1 4.001u 0)
A1 in 0 0 sh 0 0 o1 0 SAMPLEHOLD
A2 in 0 0 ck 0 0 o2 0 SAMPLEHOLD
A3 in 0 0 ck 0 0 o3 0 SAMPLEHOLD ref=2.5
A4 in 0 0 eq 0 0 o4 0 SAMPLEHOLD
A5 in 0 0 s2 0 0 o5 0 SAMPLEHOLD tau=1u
A6 in 0 0 s2 0 0 o6 0 SAMPLEHOLD tau=1u ic=2
A7 in 0 0 sh 0 0 o7 0 SAMPLEHOLD vhigh=8 vlow=1 cout=200p
R7 o7 0 10k
.tran 0 10u 0 10n
""" + OPT + ".end\n"

# coarse steps: no time-step control at the clock crossing, tripdt without effect
for tag, p in (("none", ""), ("tripdt", "tripdt=10n")):
    D[f"sh_coarse_{tag}"] = f"""* SAMPLEHOLD coarse steps around a clock crossing ({tag})
Vin in 0 PWL(0 0.25 100u 9.25)
Vck ck 0 PULSE(0 1 10u 30u 30u 1u 100u)
Vsh sh 0 PULSE(0 1 10u 30u 30u 1u 100u)
A1 in 0 ck 0 0 0 o1 0 SAMPLEHOLD ref=.37 {p}
A2 in 0 0 sh 0 0 o2 0 SAMPLEHOLD ref=.37 {p}
.tran 0 100u 0 2u
""" + OPT + ".end\n"

D["sh_err_both"] = ("* SAMPLEHOLD with CLK and S/H both connected (LTspice: fatal)\nVin in 0 1\n"
                    "Vh h 0 1\nA1 in 0 h h 0 0 o 0 SAMPLEHOLD\nR1 o 0 1k\n.op\n.end\n")
D["sh_err_none"] = ("* SAMPLEHOLD with neither CLK nor S/H (LTspice: fatal)\nVin in 0 1\n"
                    "A1 in 0 0 0 0 0 o 0 SAMPLEHOLD\nR1 o 0 1k\n.op\n.end\n")
D["sh_err_unknown"] = ("* SAMPLEHOLD unknown parameter (LTspice: fatal)\nVin in 0 1\nVh h 0 1\n"
                       "A1 in 0 h 0 0 0 o 0 SAMPLEHOLD foo=1\nR1 o 0 1k\n.op\n.end\n")
D["sh_pin6"] = ("* SAMPLEHOLD n6 connected (unmeasured output; fastspice refuses)\nVh h 0 1\n"
                "A1 0 0 h 0 0 o6 o 0 SAMPLEHOLD ic=3\n.op\n" + OPT + ".end\n")

# ------------------------------------------------------------------------------ MODULATOR
D["mo_phase"] = """* MODULATOR phase integration: FM ramp, sin (n7) and cos (n6) outputs, no max step
Vfm fm 0 PWL(0 0 10u 1)
A1 fm 0 0 0 0 o1c o1 0 MODULATOR space=1Meg mark=3Meg
.tran 0 10u 0
""" + OPT + ".end\n"

D["mo_step"] = """* MODULATOR step limit 0.2/(2 pi |f|) from the last accepted point; disabled interval
Vfm fm 0 PWL(0 0 1m 1 2m 1)
Ven en 0 PWL(0 1 1.2m 1 1.2001m 0 1.6m 0 1.6001m 1)
A1 fm 0 en 0 0 o1c o1 0 MODULATOR space=10k mark=100k
.tran 0 2m 0
""" + OPT + ".end\n"

D["mo_negf"] = """* MODULATOR negative frequency: phase runs backwards, step limit uses |f|
Vfm fm 0 PWL(0 0 1m 1)
A1 fm 0 0 0 0 o1c o1 0 MODULATOR space=-10k mark=-100k
.tran 0 2m 0
""" + OPT + ".end\n"

D["mo_tied"] = """* MODULATOR with the cos output (n6) tied to com: no 0.2 phase cap, 16 points per cycle
Vfm fm 0 PWL(0 0 1m 1 2m 1)
Ven en 0 PWL(0 1 1.2m 1 1.2001m 0 1.6m 0 1.6001m 1)
A1 fm 0 en 0 0 0 o1 0 MODULATOR space=10k mark=100k
R1 o1 0 1k
.tran 0 2m 0
""" + OPT + ".end\n"

D["mo_tied7"] = """* MODULATOR with the sin output (n7) tied to com, constant f = mark: 16 points per cycle
A1 0 0 0 0 0 o1c 0 0 MODULATOR space=1Meg mark=3.4Meg
R1 o1c 0 1k
.tran 0 20u 0 1u
""" + OPT + ".end\n"

# "tied" is structural (same node as com): boundary probes of the tied-output step law
MO_TIE = {
    # n7 to com through 1 uOhm: a driven output, 0.2 cap
    "mo_tie_r1u": ("A1 0 0 0 0 0 o1c x 0 MODULATOR space=1Meg mark=3.4Meg\nRx x 0 1u\n"),
    # n7 to com through a 0 V source: driven, 0.2 cap
    "mo_tie_v0": ("A1 0 0 0 0 0 o1c x 0 MODULATOR space=1Meg mark=3.4Meg\nVx x 0 0\n"),
    # com is node c (held at 0 by a 0 V source), n7 named c: tied, 16 points per cycle
    "mo_tie_comc": ("A1 c c c c c o1c c c MODULATOR space=1Meg mark=3.4Meg\nVc c 0 0\n"),
}
for name, body in MO_TIE.items():
    D[name] = f"* MODULATOR tied-output boundary: {name}\n{body}R1 o1c 0 1k\n.tran 0 20u 0 1u\n" + OPT + ".end\n"

D["mo_levels"] = """* MODULATOR AM, Vlow/Vhigh, com offset, enable equality, FM tied to com
Vfm fm 0 0
Vam am 0 2
Vamn amn 0 -0.5
Vk k 0 1
Vfk fk 0 1.5
Vak ak 0 3
Veq eq 0 0.5
A1 fm am 0 0 0 o1c o1 0 MODULATOR space=1Meg mark=3Meg vlow=0 vhigh=1
A2 fm amn 0 0 0 o2c o2 0 MODULATOR space=1Meg mark=3Meg
A3 fk ak k k k o3c o3 k MODULATOR space=1Meg mark=3Meg
A4 fm 0 eq 0 0 o4c o4 0 MODULATOR space=1Meg mark=3Meg
A5 fm amn eq 0 0 o5c o5 0 MODULATOR space=1Meg mark=3Meg vlow=1 vhigh=3
A6 0 0 0 0 0 o6c o6 0 MODULATOR space=1Meg mark=3Meg
A7 fm 0 0 0 0 o7c o7 0 MODULATOR space=1Meg mark=3Meg tripdt=1n
.tran 0 1u 0 1n
""" + OPT + ".end\n"

D["mo_enable"] = """* MODULATOR n3 enable: output Vlow while disabled, phase frozen, threshold Ref
Vfm fm 0 0
Ven en 0 PWL(0 1 2.1u 1 2.1001u 0 3.3u 0 3.3001u 1)
Vsl sl 0 PWL(0 0 10u 1)
Vlo lo 0 0
A1 fm 0 en 0 0 o1c o1 0 MODULATOR space=1Meg mark=3Meg
A2 fm 0 sl 0 0 o2c o2 0 MODULATOR space=1Meg mark=3Meg
A3 fm 0 sl 0 0 o3c o3 0 MODULATOR space=1Meg mark=3Meg ref=.25
A4 fm 0 sl 0 0 o4c o4 0 MODULATOR space=1Meg mark=3Meg vlow=0 vhigh=2
A5 fm 0 lo 0 0 o5c o5 0 MODULATOR space=1Meg mark=3Meg vlow=-.5 vhigh=2
.tran 0 10u 0 10n
""" + OPT + ".end\n"

D["mo_stage"] = """* MODULATOR output stage (.op): Rout, loads, cos output, com offset, n3 on ground
Vfm fm 0 0
Vh h 0 1
Vk k 0 1
A1 fm 0 0 0 0 0 o1 0 MODULATOR space=1k mark=3k vlow=0 vhigh=1
R1 o1 0 1k
A2 fm 0 0 0 0 0 o2 0 MODULATOR space=1k mark=3k vlow=0 vhigh=1 rout=10
R2 o2 0 1k
A3 fm 0 h 0 0 0 o3 0 MODULATOR space=1k mark=3k vlow=0 vhigh=1
A4 fm 0 0 0 0 0 o4 0 MODULATOR space=1k mark=3k vlow=0 vhigh=1
R4 o4 0 1
A5 fm 0 0 0 0 o5c o5 0 MODULATOR space=1k mark=3k
R5 o5c 0 1
A6 fm 0 0 k k k o6 k MODULATOR space=1k mark=3k vlow=0 vhigh=1
A7 fm h 0 0 0 0 o7 0 MODULATOR space=1k mark=3k vlow=-2 vhigh=4
.op
""" + OPT + ".end\n"

D["mo_err_mark"] = ("* MODULATOR without mark (LTspice: fatal)\nVfm fm 0 0\n"
                    "A1 fm 0 0 0 0 0 o 0 MODULATOR space=1k\nR1 o 0 1k\n.op\n.end\n")
D["mo_err_space"] = ("* MODULATOR without space (LTspice: fatal)\nVfm fm 0 0\n"
                     "A1 fm 0 0 0 0 0 o 0 MODULATOR mark=1k\nR1 o 0 1k\n.op\n.end\n")
D["mo_trise"] = """* MODULATOR trise (LTspice: changes the amplitude; fastspice refuses)
Vfm fm 0 0.25
A1 fm 0 0 0 0 o1c o1 0 MODULATOR space=1Meg mark=3Meg trise=10n
.tran 0 1u 0 1n
""" + OPT + ".end\n"

# ----------------------------------------------------------------------------------- DAC5
T32 = "table(" + " ".join(str(100 + k) for k in range(32)) + ")"
L = ["* DAC5 resistance per input word (n1 = LSB), 1.5 V across n7-n8", "Vh h 0 1", "Vl l 0 0",
     "Vs s 0 1.5"]
for w in range(32):
    pins = ["h" if (w >> b) & 1 else "l" for b in range(5)]
    L.append(f"Vm{w} s o{w} 0")
    L.append(f"A{w} {' '.join(pins)} 0 o{w} 0 DAC5 {T32}")
D["da_words"] = "\n".join(L) + "\n.op\n" + OPT + ".end\n"

DA = [
    ("h h 0 0 0 0", "0", T32),
    ("h 0 h 0 0 0", "0", T32),
    ("0 h 0 0 0 0", "0", T32),
    ("0 0 0 0 0 0", "0", T32),
    ("h h 0 0 0 0", "0", "table(10 20 30)"),
    ("l h 0 0 0 0", "0", "table(10 20 30)"),
    ("h h h h h 0", "0", "table(10 20 30 40 50 60 70 80)"),
    ("h l l h l 0", "0", "table(10 20 30 40 50 60 70 80)"),
    ("h l l l l 0", "0", T32 + " ref=2"),
    ("e l l l l 0", "0", T32),
    ("h k k k k k", "k", T32),
    ("v2 k k k k k", "k", T32),
    ("h l l l l 0", "0", T32 + " vt=1.2"),
    ("h l l l l 0", "0", "table(10 -20)"),
    ("h l l l l 0", "0", "tbl(55)"),
    ("h l l l l 0", "0", T32 + " vhigh=5"),
    ("v2 l l l l 0", "0", T32 + " vhigh=5"),
    ("h l l l l 0", "0", T32 + " vhigh=5 vlow=-5"),
    ("h l l l l 0", "0", "tbl(1.5K, 2.5K)"),
]
L = ["* DAC5 tied pins, table length, thresholds (.op), 1.5 V across n7-n8", "Vh h 0 1",
     "Vl l 0 0", "Ve e 0 0.5", "Vk k 0 1", "V2 v2 0 2", "Vs s 0 1.5"]
for k, (pins, com, par) in enumerate(DA):
    p = pins.split()
    L.append(f"Vm{k} s o{k} 0")
    L.append(f"A{k} {' '.join(p[:5])} {p[5]} o{k} {com} DAC5 {par}")
D["da_pins"] = "\n".join(L) + "\n.op\n" + OPT + ".end\n"

D["da_tran"] = """* DAC5 transient: the resistance follows the word at the detecting point
Vb1 b1 0 PWL(0 0 1u 0 2u 1 3u 1 4u 0)
Vb2 b2 0 PULSE(0 1 0.5u 10n 10n 1u 2u)
Vb3 b3 0 PWL(0 1 2.5u 1 3.5u 0)
Vs s 0 1
R1 s o1 1k
A1 b1 b2 b3 0 0 0 o1 0 DAC5 table(1k 2k 3k 4k 5k 6k 7k 8k)
R2 s o2 1k
A2 b1 b2 0 0 0 0 o2 0 DAC5 tbl(500 1.5k 2.5k) ref=.25
.tran 0 5u 0 20n
""" + OPT + ".end\n"

D["da_err_notable"] = ("* DAC5 without a table (fastspice refuses)\nVh h 0 1\nVs s 0 1.5\n"
                       "Vm s o 0\nA1 h 0 0 0 0 0 o 0 DAC5\n.op\n" + OPT + ".end\n")
D["da_err_unknown"] = ("* DAC5 unknown parameter\nVh h 0 1\nVs s 0 1.5\nVm s o 0\n"
                       "A1 h 0 0 0 0 0 o 0 DAC5 table(1k 2k) foo=1\n.op\n.end\n")


# ------------------------------------------------------------- output smoothing (all types)
# LTspice's modified-trap output smoothing leaves every A-device terminal node unsmoothed
# (inputs, outputs, com); plain dividers (m5) are smoothed
D["mt_pins"] = """* modified-trap smoothing next to A-device pins: m1..m4, g2, o1..o3, k1 unsmoothed; m5, m6 smoothed
V1 s 0 SINE(0 12 1.3Meg)
R1 s m1 1k
R2 m1 0 1k
A1 m1 0 0 0 0 0 o1 0 VARISTOR
R3 s o1 10k
R4 s m2 1k
R5 m2 0 1k
A2 m2 0 0 0 0 0 g2 0 BUF Rout=100 vhigh=1
R6 g2 m6 1k
R7 m6 0 1k
V2 ck 0 PULSE(0 1 0 1n 1n 50n 100n)
A3 s 0 ck 0 0 0 o3 0 SAMPLEHOLD
R8 o3 0 1k
R10 s m5 1k
R11 m5 0 1k
R12 s k1 1k
R13 k1 0 1k
A4 0 k1 k1 k1 k1 k1 k1 k1 VARISTOR
R14 s m3 1k
R15 m3 0 1k
A5 m3 0 0 0 0 0 o5 0 DAC5 table(1k 2k)
R16 s o5 1k
R17 s m4 1k
R18 m4 0 1k
A6 m4 0 0 0 0 0 o6 0 MODULATOR space=1Meg mark=2Meg
.tran 0 2u 0 10n
""" + OPT + ".end\n"


def main() -> None:
    for name, text in D.items():
        (HERE / f"{name}.net").write_text(text)
    print(f"wrote {len(D)} decks to {HERE}")


if __name__ == "__main__":
    main()
