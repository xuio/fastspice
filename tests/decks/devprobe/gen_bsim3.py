#!/usr/bin/env python3
"""Generate the BSIM3 probe decks `bsim3_*.net`.

All model cards are synthetic (invented values, no vendor data). Run once after editing; the
decks are committed, the generator documents how they were built:

    python3 tests/decks/devprobe/gen_bsim3.py
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent

# Synthetic cards. `pw` mimics the parameter set of power-MOSFET subcircuit cards (LEVEL=7
# VERSION=3.2 CAPMOD=2, 47 keys) with invented values; the others exercise the rest of the model.
MODELS = {
    "pw": "nmos level=7 version=3.2 capmod=2 nlx=2.2e-7 vbm=-4 dvt0=1.8 dvt1=0.6 dvt2=-0.02 "
          "u0=1200 ua=1.1e-9 ub=2.5e-18 a0=1.3 ags=0.08 a1=0.02 a2=0.85 lint=0.04u voff=-0.25 "
          "nfactor=1.6 eta0=0.012 etab=-0.05 dsub=1.1 pclm=0.6 pdiblc1=0.05 pdiblc2=0.006 "
          "drout=0.7 pscbe1=2.5e8 pscbe2=3e-6 pvag=0.3 delta=0.015 js=2e-6 cgso=3e-10 "
          "cgdo=2e-10 cgbo=1e-11 cj=3e-4 cjsw=2e-10 cf=1e-11 tnom=25 ute=-1.3 kt1=-0.4 "
          "kt1l=2e-9 kt2=0.03 ua1=1e-10 ub1=-1e-18 tox=3.5e-8 xj=2.5e-7 nch=1.2e17 nsub=2e16",
    "df": "nmos level=8",
    "ft": "nmos level=8 tox=2e-8 vth0=0.6 k1=0.5 k2=0.02 k3=60 k3b=1 w0=2e-6 dvt0w=0.1 "
          "dvt1w=4e6 dvt2w=-0.02 rdsw=300 prwg=0.1 prwb=-0.05 wr=1 dwg=-5e-9 dwb=3e-9 b0=1e-7 "
          "b1=1e-7 alpha0=1e-6 beta0=20 cdscb=-1e-4 cdscd=1e-4 cit=1e-5 keta=-0.03 "
          "pdiblcb=-0.1 vsat=1e5 at=3e4 ngate=5e19 wint=0.05u uc=-5e-11 uc1=-1e-11 prt=10 "
          "capmod=2 xpart=0.5 cgdl=1e-10 cgsl=1e-10 ckappa=0.8",
    "m2": "nmos level=8 mobmod=2 capmod=1 xpart=0 tox=1.2e-8 vth0=0.45 u0=420 ua=-1e-9 "
          "ub=1e-18 uc=2e-11 rdsw=150 vsat=9e4 a1=-0.05 a2=0.9 pclm=1.1 nfactor=1.2 voff=-0.1 "
          "cgdl=2e-10 cgsl=1.5e-10 ckappa=0.7 vfbcv=-0.9 noff=1.2 voffcv=-0.05 dlc=0.03u "
          "dwc=0.02u",
    "m3": "nmos level=49 mobmod=3 capmod=3 xpart=1 tox=9e-9 vth0=0.38 u0=380 ua=2e-9 "
          "ub=1.2e-18 uc=-0.04 nch=2.5e17 dvt0=3 dvt1=0.4 eta0=0.1 etab=-0.1 pdiblc1=0.2 "
          "pdiblc2=0.002 acde=0.8 moin=12 clc=0.2u cle=0.5",
    "c0": "nmos level=8 capmod=0 tox=2.5e-8 vth0=0.7 u0=500 vfbcv=-0.8",
    "c0h": "nmos level=8 capmod=0 xpart=0.5 tox=2.5e-8 vth0=0.7 u0=500",
    "c0f": "nmos level=8 capmod=0 xpart=1 tox=2.5e-8 vth0=0.7 u0=500",
    "pp": "pmos level=8 version=3.2 capmod=2 tox=3e-8 vth0=-0.9 u0=280 ua=1.5e-9 ub=1e-18 "
          "nch=8e16 voff=-0.1 nfactor=1.3 pclm=0.9 js=1e-6 cj=6e-4 cjsw=3e-10 cgso=2e-10 "
          "cgdo=2e-10 kt1=-0.2 ute=-1.1 tnom=27",
    "bn": "nmos level=8 binunit=1 tox=1.5e-8 vth0=0.5 lvth0=0.05 wvth0=-0.02 pvth0=0.01 u0=450 "
          "lu0=-20 wu0=10 ua=1e-9 pua=2e-10 k1=0.6 lk1=0.05 k2=0.01 wk2=-0.003 vsat=8e4 "
          "lvsat=5e3 eta0=0.05 leta0=0.01 pclm=1 wpclm=0.1 cgsl=1e-10 capmod=2",
    "jn": "nmos level=8 tox=2e-8 vth0=0.6 u0=400 js=1e-4 jsw=2e-10 cj=5e-4 cjsw=4e-10 "
          "cjswg=2e-10 pb=0.8 pbsw=0.7 pbswg=0.9 mj=0.45 mjsw=0.3 mjswg=0.25 nj=1.1 xti=2.5 "
          "ijth=0.01 tcj=1e-3 tcjsw=2e-3 tcjswg=-1e-3 tpb=1e-3 tpbsw=2e-3 tpbswg=1.5e-3",
}


def model(name: str) -> str:
    return f".model {name} {MODELS[name]}\n"


def write(name: str, text: str) -> None:
    (HERE / f"{name}.net").write_text(text)


HDR = ".options plotwinsize=0 numdgt=15\n"

# --- DC: Id/Ib vs Vgs, nested Vds, stepped Vbs (nmos)
DC_DEVS = [
    ("m1", "pw", "W=1m L=1u PS=2.1m PD=2.1m"),
    ("m2", "pw", "W=100u L=0.3u"),
    ("m3", "df", "W=10u L=1u"),
    ("m4", "ft", "W=20u L=0.5u"),
    ("m5", "m2", "W=5u L=0.25u"),
    ("m6", "m3", "W=2u L=0.18u"),
    ("m7", "c0", "W=10u L=2u"),
    ("m8", "bn", "W=3u L=0.6u"),
]


def dc_deck(name: str, title: str, sweep: str, step: str, devs, temp: str = "") -> None:
    t = [f"* BSIM3 probe ({title}); synthetic cards\n",
         "VG g 0 0\nVD d 0 0\nVB b 0 0\n"]
    used = []
    for inst, mod, geo in devs:
        t.append(f"{inst} d g 0 b {mod} {geo}\n")
        if mod not in used:
            used.append(mod)
    for m in used:
        t.append(model(m))
    saves = " ".join(f"Id({i}) Ib({i})" for i, _, _ in devs)
    t.append(f".save V(g) V(d) V(b) {saves}\n")
    t.append(sweep + "\n")
    if step:
        t.append(step + "\n")
    if temp:
        t.append(temp + "\n")
    t.append(HDR + ".end\n")
    write(name, "".join(t))


dc_deck("bsim3_dc_vgs", "Id/Ib vs Vgs at Vds 0.05..4.05, Vbs 0/-1.5/+0.4",
        ".dc VG -0.5 4 0.05 VD 0.05 4.05 1", ".step VB list 0 -1.5 0.4", DC_DEVS)
dc_deck("bsim3_dc_vds", "Id/Ib vs Vds -1..4 (reverse mode, body diode), Vgs 0..4, Vbs 0/-1",
        ".dc VD -1 4 0.05 VG 0 4 1", ".step VB list 0 -1", DC_DEVS)
dc_deck("bsim3_temp", "Id/Ib vs Vgs at 85 C and -40 C (tnom 25/27)",
        ".dc VG -0.5 4 0.1 VD 0.1 3.1 1.5", ".step temp list -40 85",
        [d for d in DC_DEVS if d[0] in ("m1", "m2", "m3", "m4", "m6")] + [("m9", "jn", "W=10u L=1u AS=20p AD=30p PS=24u PD=26u")])

# pmos: mirrored sweep
t = ["* BSIM3 probe (pmos Id/Ib vs Vgs and Vds); synthetic card\n",
     "VG g 0 0\nVD d 0 0\nVB b 0 0\n",
     "m1 d g 0 b pp W=50u L=1u AS=100p AD=100p PS=60u PD=60u\n",
     "m2 d g 0 b pp W=20u L=0.4u\n", model("pp"),
     ".save V(g) V(d) V(b) Id(m1) Ib(m1) Id(m2) Ib(m2)\n",
     ".dc VG 0.5 -4 -0.05 VD -0.05 -4.05 -1\n", ".step VB list 0 1.5 -0.4\n", HDR, ".end\n"]
write("bsim3_dc_p", "".join(t))

# --- junctions: currents incl. ijth linear continuation, areas/perimeters, temperature
t = ["* BSIM3 probe (bulk junctions: JS/JSW, AS/AD/PS/PD, perimeter < W, ijth, NJ, M);"
     " synthetic cards\n",
     "VB b 0 0\nVG g 0 0\n",
     # drain = gate = source = 0, bulk swept: both junctions in parallel, channel off
     "m1 0 g 0 b jn W=10u L=1u AS=20p AD=30p PS=24u PD=26u\n",
     "m2 0 g 0 b jn W=10u L=1u AS=20p AD=30p PS=4u PD=6u\n",
     "m3 0 g 0 b jn W=10u L=1u\n",
     "m4 0 g 0 b pw W=1m L=1u PS=2.1m PD=2.1m\n",
     "m5 0 g 0 b pw W=1m L=1u PS=0.5m PD=0.5m M=3\n",
     model("jn"), model("pw"),
     ".save V(b) Ib(m1) Ib(m2) Ib(m3) Ib(m4) Ib(m5) Id(m1) Id(m4)\n",
     ".dc VB -2 1.2 0.01\n", ".step temp list 27 85\n", HDR, ".end\n"]
write("bsim3_jct", "".join(t))

# --- instance parameters: default L/W, M, NRD/NRS with RSH, off
t = ["* BSIM3 probe (instance defaults: no L/W, M=3, RSH*NRD/NRS); synthetic cards\n",
     "VG g 0 0\nVD d 0 1\n",
     "m1 d g 0 0 df\n",
     "m2 d g 0 0 df W=10u L=1u M=3\n",
     "m3 d g 0 0 dr W=10u L=1u NRD=2 NRS=3\n",
     "m4 d g 0 0 dr W=10u L=1u\n",
     model("df"), ".model dr nmos level=8 rsh=20\n",
     ".save V(g) V(d) Id(m1) Id(m2) Id(m3) Id(m4) Ib(m1)\n",
     ".dc VG 0 3 0.05 VD 0.1 2.1 1\n", HDR, ".end\n"]
write("bsim3_inst", "".join(t))

# --- C-V: AC at w = 1e6 rad/s; each model: ac on g / d / b at vds 0.1 and 2, vbs -0.5; vg stepped
CV_W = "159154.94309189535"


def cv_deck(name: str, title: str, mods, vbs: str = "-0.5") -> None:
    t = [f"* BSIM3 C-V probe ({title}): AC at w = 1e6 rad/s, imag(I)/w = C; stepped gate bias;"
         " synthetic cards\n", ".param vg=0\n"]
    saves = []
    k = 0
    for mod, geo in mods:
        for vds in ("0.1", "2"):
            for ac in ("g", "d", "b"):
                k += 1
                n = f"{k}"
                vg = "{vg} ac 1" if ac == "g" else "{vg}"
                vd = f"{vds} ac 1" if ac == "d" else vds
                vb = f"{vbs} ac 1" if ac == "b" else vbs
                t.append(f"Vg{n} g{n} 0 {vg}\nVd{n} d{n} 0 {vd}\nVb{n} b{n} 0 {vb}\n")
                t.append(f"m{n} d{n} g{n} 0 b{n} {mod} {geo}\n")
                saves.append(f"Id(m{n}) Ig(m{n}) Ib(m{n})")
    for m in dict.fromkeys(m for m, _ in mods):
        t.append(model(m))
    t.append(".save " + " ".join(saves) + "\n")
    t.append(".step param vg -1.5 4 0.05\n")
    t.append(f".ac list {CV_W}\n" + HDR + ".end\n")
    write(name, "".join(t))


cv_deck("bsim3_cv2", "capmod 2: pw (xpart 0), ft (xpart 0.5)", [("pw", "W=100u L=1u"), ("ft", "W=20u L=0.5u")])
cv_deck("bsim3_cv3", "capmod 3: df (default, xpart 0), m3 (xpart 1)", [("df", "W=10u L=1u"), ("m3", "W=2u L=0.18u")])
cv_deck("bsim3_cv01", "capmod 0 (xpart 0/0.5/1) and capmod 1 (m2)",
        [("c0", "W=10u L=2u"), ("c0h", "W=10u L=2u"), ("c0f", "W=10u L=2u"), ("m2", "W=5u L=0.25u")])
cv_deck("bsim3_cvb", "capmod 2/3 at forward body bias vbs = +0.3", [("pw", "W=100u L=1u"), ("df", "W=10u L=1u")], vbs="0.3")

# --- transients (e2e): gate charge with resistive load, capmod 2 and 3, CMOS inverter
t = ["* BSIM3 probe (gate-charge transients, capmod 2 and 3, CMOS inverter); synthetic cards"
     "\n",
     "VDD vdd 0 10\n",
     "R1 vdd d1 20\nIG1 0 g1 PULSE(0 2m 10n 5n 5n 400n 1u)\nRG1 g1 0 10k\n",
     "m1 d1 g1 0 0 pw W=1m L=1u PS=2.1m PD=2.1m\n",
     "R2 vdd d2 2k\nIG2 0 g2 PULSE(0 50u 10n 5n 5n 400n 1u)\nRG2 g2 0 100k\n",
     "m2 d2 g2 0 0 df W=10u L=1u\n",
     "VDD3 vdd3 0 3\nVIN in 0 PULSE(0 3 20n 2n 2n 100n 250n)\n",
     "m3 out in 0 0 df W=10u L=1u AS=20p AD=20p PS=24u PD=24u\n",
     "m4 out in vdd3 vdd3 pp W=25u L=1u AS=50p AD=50p PS=54u PD=54u\n",
     "CL out 0 50f\n",
     model("pw"), model("df"), model("pp"),
     ".tran 0 900n 0 0.05n\n", HDR, ".end\n"]
write("bsim3_tran", "".join(t))

# --- parameter handling: unknown keys, version strings, nqsmod, capmod out of range
t = ["* BSIM3 probe (parameter handling: version strings, nqsmod=1, capmod=4, mobmod=4, xpart=-1,"
     " acnqsmod, toxm); synthetic cards\n",
     "VG g 0 2\nVD d 0 0\n",
     "m1 d g 0 0 v1 W=10u L=1u\nm2 d g 0 0 v2 W=10u L=1u\nm3 d g 0 0 v3 W=10u L=1u\n",
     "m4 d g 0 0 v4 W=10u L=1u\nm5 d g 0 0 v5 W=10u L=1u\nm6 d g 0 0 v6 W=10u L=1u\n",
     "m7 d g 0 0 v7 W=10u L=1u\nm8 d g 0 0 v8 W=10u L=1u\n",
     ".model v1 nmos level=8 version=3.3.0 ijth=0.1\n",
     ".model v2 nmos level=8 nqsmod=1\n",
     ".model v3 nmos level=8 capmod=4\n",
     ".model v4 nmos level=8 mobmod=4\n",
     ".model v5 nmos level=8 xpart=-1\n",
     ".model v6 nmos level=8 acnqsmod=1\n",
     ".model v7 nmos level=8 toxm=3e-8\n",
     ".model v8 nmos level=8 tox=1e-8 lmlt=0.9 xl=1e-8 xw=-1e-8\n",
     ".save V(d) Id(m1) Id(m2) Id(m3) Id(m4) Id(m5) Id(m6) Id(m7) Id(m8)\n",
     ".dc VD 0 3 0.5\n", HDR, ".end\n"]
write("bsim3_params", "".join(t))

# --- keys of level 49 cards from other simulators. Aliases LTspice resolves
# (tref, vtho and its binning forms, ld, wd, n, php; the later of alias and target wins), the
# series resistances rd/rs (used when rsh*nrd/nrs is 0), noise keys accepted without effect and
# keys LTspice ignores ("Ignoring BSIM parameter" / "Unrecognized parameter ... ignored").
KB = "tox=1e-8 vth0=0.5 u0=0.04 js=1e-5 pb=0.8 cjsw=1e-9"
KEYS = [
    ("k1", "tref=80", ""),
    ("k2", "tnom=50 tref=80", ""),
    ("k3", "tref=80 tnom=50", ""),
    ("k4", "vth0=0.9 vtho=0.7 lvtho=0.05 wvtho=-0.02 pvtho=0.01", ""),
    ("k5", "ld=0.1u wd=0.05u", ""),
    ("k6", "n=1.5 php=0.4", ""),
    ("k7", "nj=1.2 n=1.5", ""),
    ("k8", "rd=300 rs=200", "M=2"),
    ("k9", "rd=500 rs=100 rsh=10", "NRD=5"),
    ("k10", "rd=0 rs=-5", ""),
    ("k11", "lintnoi=1e-7 nlev=2 gdsnoi=2 xl=1e-8 xw=-1e-8 cta=1e-3 ctp=1e-3 pta=1e-3 ptp=1e-3 "
            "acm=2 hdif=1u ldif=0.1u tlev=1 tlevc=1 sfvtflag=1 vfbflag=1 calcacm=1", ""),
    ("k12", "binflag=1 rsc=50 rdc=50 lmlt=0.9 wmlt=0.9 eg=1.5 gap1=1e-3 gap2=500 dtemp=10 "
            "lref=1e-6 wref=1e-6 xlref=0 xwref=0 alev=1 rlev=1 cjgate=1e-10 nds=2 vnds=0.5 "
            "trs=1e-3 trd=1e-3 is=1e-3 lambda=0.1 delvto=0.2 mulu0=0.5 fc=0.5 bex=-1.5", ""),
]
t = ["* BSIM3 probe (aliases, rd/rs, noise and ignored keys of level 49 cards); synthetic "
     "cards\n", ".temp 60\n", "VG g 0 1.5\nVD d 0 0\n"]
for n, _, ex in KEYS:
    t.append(f"m{n[1:]} d g 0 0 {n} W=10u L=1u AS=20p AD=20p PS=24u PD=24u{(' ' + ex) if ex else ''}\n")
t.append("m0 d g 0 0 k0 W=10u L=1u AS=20p AD=20p PS=24u PD=24u\n")
t.append(f".model k0 nmos level=49 {KB}\n")
for n, p, _ in KEYS:
    t.append(f".model {n} nmos level=49 {KB} {p}\n")
t += [".save V(d) " + " ".join(f"Id(m{k})" for k in range(len(KEYS) + 1)) + "\n",
      ".dc VD -0.8 2 0.1\n", HDR, ".end\n"]
write("bsim3_keys", "".join(t))
print("ok")
