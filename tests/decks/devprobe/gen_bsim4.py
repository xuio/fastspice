#!/usr/bin/env python3
"""Generate the BSIM4 probe decks `bsim4_*.net`.

All model cards are synthetic (invented values, no vendor or PTM data). Run once after editing;
the decks are committed, the generator documents how they were built:

    python3 tests/decks/devprobe/gen_bsim4.py

LTspice 17.2.4 reads LEVEL=54 and LEVEL=14 as BSIM4 4.6.1. The decks probe that (version and
level variants of one card side by side), the switch acceptance list, parameter checks, binning,
instance defaults, DC/temperature, C-V by AC, AC and transients.
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent


def kv(s: str) -> dict:
    out = {}
    for tok in s.split():
        k, v = tok.split("=")
        out[k] = v
    return out


def card(typ: str, base: dict, **over) -> str:
    d = dict(base)
    for k, v in over.items():
        if v is None:
            d.pop(k, None)
        else:
            d[k] = str(v)
    return typ + " " + " ".join(f"{k}={v}" for k, v in d.items())


# 45nm-class nmos with every ISCAS-relevant switch on (capmod 2, igc/igb, geomod 1, diomod 1,
# rgatemod 1, rbodymod 1, permod 1). Invented numbers.
A = kv(
    "level=54 version=4.6.1 binunit=1 paramchk=1 mobmod=0 capmod=2 igcmod=1 igbmod=1 geomod=1 "
    "diomod=1 rdsmod=0 rbodymod=1 rgatemod=1 permod=1 acnqsmod=0 trnqsmod=0 tnom=27 "
    "toxe=1.4e-9 toxp=1.1e-9 toxm=1.4e-9 epsrox=3.9 wint=6e-9 lint=4e-9 "
    "toxref=1.4e-9 xl=-15e-9 vth0=0.43 k1=0.42 k2=0.01 k3=0 k3b=0 w0=2.4e-6 dvt0=1.1 dvt1=1.9 "
    "dvt2=-0.01 dsub=0.12 minv=0.04 dvtp0=1.2e-10 dvtp1=0.12 xj=1.5e-8 ngate=1e23 ndep=3e18 "
    "nsd=2e20 cdsc=1e-4 voff=-0.12 nfactor=2.1 eta0=0.006 etab=-0.002 vfb=-0.55 u0=0.05 "
    "ua=6.5e-10 ub=1.1e-18 uc=-2e-11 vsat=160000 a0=1.1 ags=0.02 a1=0 a2=1 keta=0.035 "
    "pclm=0.025 pdiblc1=0.0012 pdiblc2=0.0011 pdiblcb=-0.004 drout=0.55 pvag=1e-20 delta=0.012 "
    "pscbe1=8e8 pscbe2=1.1e-7 fprout=0.18 pdits=0.07 pditsd=0.21 pditsl=2.1e6 rsh=6 rdsw=150 "
    "rsw=75 rdw=85 prwg=0.05 prwb=0.01 wr=1 alpha0=0.07 alpha1=0.004 beta0=28 agidl=2.2e-4 "
    "bgidl=2e9 cgidl=2.5e-4 egidl=0.75 aigbacc=0.011 bigbacc=0.0027 cigbacc=0.0021 nigbacc=1 "
    "aigbinv=0.013 bigbinv=0.0042 cigbinv=0.0039 eigbinv=1.1 nigbinv=3 aigc=0.019 bigc=0.0026 "
    "cigc=0.0021 aigsd=0.021 bigsd=0.0024 cigsd=0.0019 nigc=1 poxedge=1 pigcd=1 ntox=1 "
    "xrcrg1=11 xrcrg2=4.5 cgso=1.2e-10 cgdo=1.0e-10 cgbo=2.4e-11 cgdl=2.5e-10 cgsl=2.7e-10 "
    "ckappas=0.03 ckappad=0.035 acde=1 moin=14 noff=0.9 voffcv=0.015 kt1=-0.12 kt2=0.02 "
    "ute=-1.4 ua1=4e-9 ub1=7e-18 uc1=-5e-11 at=32000 jss=1e-4 jsws=1.1e-11 jswgs=1e-10 "
    "njs=1.02 ijthsfwd=0.01 ijthsrev=0.001 bvs=9 xjbvs=1 jsd=1.2e-4 jswd=1e-11 jswgd=1.1e-10 "
    "njd=1 ijthdfwd=0.012 ijthdrev=0.0011 bvd=9.5 xjbvd=1 pbs=0.95 cjs=5.2e-4 mjs=0.48 "
    "pbsws=0.9 cjsws=4.8e-10 mjsws=0.32 pbswgs=0.92 cjswgs=3.1e-10 mjswgs=0.31 pbd=0.97 "
    "cjd=5.1e-4 mjd=0.5 pbswd=0.91 cjswd=5e-10 mjswd=0.33 pbswgd=0.93 cjswgd=4.9e-10 "
    "mjswgd=0.34 tpb=0.005 tcj=0.001 tpbsw=0.004 tcjsw=0.0009 tpbswg=0.005 tcjswg=0.001 "
    "xtis=3 xtid=3 rshg=0.5 gbmin=1e-10 rbpb=6 rbpd=14 rbps=16 rbdb=13 rbsb=17 ngcon=1"
)
# pmos counterpart (invented)
P = kv(
    "level=54 version=4.6.1 binunit=1 paramchk=1 mobmod=0 capmod=2 igcmod=1 igbmod=1 geomod=1 "
    "diomod=1 rdsmod=0 rbodymod=1 rgatemod=1 permod=1 tnom=27 toxe=1.45e-9 toxp=1.12e-9 "
    "toxm=1.45e-9 dtox=3e-10 epsrox=3.9 wint=5e-9 lint=3.5e-9 toxref=1.45e-9 xl=-15e-9 "
    "vth0=-0.45 k1=0.41 k2=-0.01 w0=2.4e-6 dvt0=1 dvt1=2 dvt2=-0.02 dsub=0.1 minv=0.05 "
    "dvtp0=1e-11 dvtp1=0.05 xj=1.5e-8 ngate=1e23 ndep=2.5e18 nsd=2e20 voff=-0.13 "
    "nfactor=2.0 eta0=0.0055 etab=0 vfb=0.55 u0=0.018 ua=2e-9 ub=5e-19 uc=0 vsat=72000 "
    "a0=1 ags=1e-20 a1=0 a2=1 keta=-0.047 pclm=0.12 pdiblc1=0.001 pdiblc2=0.0012 "
    "pdiblcb=3e-3 drout=0.56 pvag=1e-20 delta=0.01 pscbe1=8.1e8 pscbe2=9.5e-8 fprout=0.2 "
    "pdits=0.1 pditsd=0.23 pditsl=2.3e6 rsh=5 rdsw=160 rsw=80 rdw=80 wr=1 alpha0=0.074 "
    "alpha1=0.005 beta0=30 agidl=2e-4 bgidl=2.1e9 cgidl=2e-4 egidl=0.8 aigbacc=0.012 "
    "bigbacc=0.0028 cigbacc=0.002 nigbacc=1 aigbinv=0.014 bigbinv=0.004 cigbinv=0.004 "
    "eigbinv=1.1 nigbinv=3 aigc=0.011 bigc=0.0012 cigc=0.0008 aigsd=0.011 bigsd=0.0012 "
    "cigsd=0.0008 nigc=1 poxedge=1 pigcd=1 ntox=1 xrcrg1=12 xrcrg2=5 cgso=1.1e-10 "
    "cgdo=1.1e-10 cgbo=2.5e-11 cgdl=2.6e-10 cgsl=2.6e-10 ckappas=0.03 ckappad=0.03 acde=1 "
    "moin=15 noff=0.9 voffcv=0.02 kt1=-0.11 kt2=0.022 ute=-1.5 ua1=4.3e-9 ub1=7.6e-18 "
    "uc1=-5.6e-11 at=33000 jss=1e-4 jsws=1e-11 jswgs=1e-10 njs=1 ijthsfwd=0.01 "
    "ijthsrev=0.001 bvs=10 xjbvs=1 jsd=1e-4 jswd=1e-11 jswgd=1e-10 njd=1 ijthdfwd=0.01 "
    "ijthdrev=0.001 bvd=10 xjbvd=1 pbs=1 cjs=5e-4 mjs=0.5 pbsws=1 cjsws=5e-10 mjsws=0.33 "
    "pbswgs=1 cjswgs=3e-10 mjswgs=0.33 pbd=1 cjd=5e-4 mjd=0.5 pbswd=1 cjswd=5e-10 "
    "mjswd=0.33 pbswgd=1 cjswgd=5e-10 mjswgd=0.33 tpb=0.005 tcj=0.001 tpbsw=0.005 "
    "tcjsw=0.001 tpbswg=0.005 tcjswg=0.001 xtis=3 xtid=3 rshg=0.4 gbmin=1e-10 rbpb=5 "
    "rbpd=15 rbps=15 rbdb=15 rbsb=15 ngcon=1"
)
# 130nm-class card for the other switch values (mobmod 1, capmod 1, rgatemod 2, no rbody, no
# gate tunnelling, diomod 0, geomod 0)
B = kv(
    "level=54 mobmod=1 capmod=1 igcmod=0 igbmod=0 geomod=0 diomod=0 rbodymod=0 rgatemod=2 "
    "permod=1 tnom=25 toxe=2.3e-9 toxp=1.9e-9 toxm=2.3e-9 epsrox=3.9 wint=1e-8 lint=1.2e-8 "
    "vth0=0.36 k1=0.5 k2=0.02 k3=20 k3b=1 w0=1e-6 dvt0=2.2 dvt1=0.55 dvt2=-0.03 dsub=0.6 "
    "minv=0 dvtp0=5e-8 dvtp1=0.04 lpe0=6e-8 lpeb=2e-10 xj=3e-8 ngate=4e20 ndep=1.7e18 "
    "nsd=1e20 phin=0.02 cdsc=2.4e-4 cdscb=-1e-4 cdscd=1e-4 cit=1e-5 voff=-0.1 nfactor=1.3 "
    "eta0=0.08 etab=-0.06 u0=0.034 ua=1.2e-10 ub=2.1e-18 uc=-4e-11 vsat=105000 a0=1.6 "
    "ags=0.15 a1=0.01 a2=0.9 b0=1e-8 b1=1e-8 keta=-0.03 dwg=-2e-9 dwb=1e-9 pclm=0.7 "
    "pdiblc1=0.03 pdiblc2=0.02 pdiblcb=-0.02 drout=0.5 pvag=0.2 delta=0.01 pscbe1=7e8 "
    "pscbe2=6e-8 fprout=0.3 pdits=0.15 pditsd=0.2 pditsl=1e6 rdsw=120 rdswmin=20 prwg=0.1 "
    "prwb=-0.05 wr=1 alpha0=1e-5 alpha1=0.3 beta0=18 agidl=1e-8 bgidl=1.8e9 cgidl=0.4 "
    "egidl=0.6 xrcrg1=10 xrcrg2=3 rshg=8 cgso=3e-10 cgdo=3.2e-10 cgbo=1e-11 cgdl=1.5e-10 "
    "cgsl=1.4e-10 ckappas=0.5 ckappad=0.55 cf=8e-11 clc=1e-7 cle=0.6 dlc=8e-9 dwc=5e-9 "
    "vfbcv=-1 acde=0.6 moin=12 noff=1.1 voffcv=-0.03 kt1=-0.3 kt1l=1e-9 kt2=0.01 ute=-1.6 "
    "ua1=1.1e-9 ub1=-2e-18 uc1=-3e-11 prt=20 at=30000 jss=2e-6 jsws=1e-12 jswgs=2e-12 "
    "njs=1.05 ijthsfwd=0.05 cjs=1e-3 mjs=0.42 pbs=0.85 cjsws=2e-10 mjsws=0.3 pbsws=0.8 "
    "cjswgs=3e-10 mjswgs=0.25 pbswgs=0.75 tcj=8e-4 tpb=0.0016 xtis=3"
)
# old-style mobmod 2, capmod 0, rgatemod 3, diomod 2, rdsmod 1, gisl given
C = kv(
    "level=54 mobmod=2 capmod=0 igcmod=1 igbmod=0 geomod=0 diomod=2 rdsmod=1 rbodymod=0 "
    "rgatemod=3 tnom=27 toxe=3e-9 toxp=2.6e-9 toxm=3e-9 vth0=0.5 k1=0.55 k2=-0.02 dvt0=2 "
    "dvt1=0.6 ndep=1e18 u0=0.04 ua=-5e-10 ub=1.5e-18 uc=0.03 vsat=90000 rdswmin=40 rdwmin=30 "
    "rswmin=35 rdw=70 rsw=60 prwg=0.2 prwb=0.05 xrcrg1=13 xrcrg2=6 rshg=12 aigc=0.017 "
    "bigc=0.003 cigc=0.002 aigsd=0.017 bigsd=0.003 cigsd=0.002 agidl=3e-6 bgidl=2.3e9 "
    "cgidl=0.5 egidl=0.4 agisl=4e-6 bgisl=2.2e9 cgisl=0.45 egisl=0.35 jss=1e-5 jsws=1e-11 "
    "ijthsfwd=0.1 cjs=8e-4 cgso=2e-10 cgdo=2e-10 voffcv=0.1"
)

MODELS = {
    "a": card("nmos", A),
    "p": card("pmos", P),
    "b": card("nmos", B),
    "c": card("nmos", C),
    "df": "nmos level=54",
    # version / level variants of `a` (same bits expected: LTspice runs 4.6.1)
    "a470": card("nmos", A, version="4.7.0"),
    "a45": card("nmos", A, version="4.5"),
    "a482": card("nmos", A, version="4.8.2"),
    "a465": card("nmos", A, version="4.6.5"),
    "anov": card("nmos", A, version=None),
    "a14": card("nmos", A, level="14"),
    # binning: binunit 1 (um) and 2 (m)
    "bn": card("nmos", B, lvth0="0.02", wvth0="-0.01", pvth0="0.004", lu0="-0.002",
               wu0="0.001", pua="1e-11", lk1="0.03", wk2="-0.004", lvsat="4000", leta0="0.01",
               wpclm="0.05", lcgsl="1e-11", binunit="1"),
    "bn2": card("nmos", B, lvth0="2e-8", wvth0="-1e-8", pvth0="4e-15", lu0="-2e-9",
                wu0="1e-9", pua="1e-23", lk1="3e-8", wk2="-4e-9", lvsat="4e-3", leta0="1e-8",
                wpclm="5e-8", lcgsl="1e-17", binunit="2"),
}


def model(name: str) -> str:
    return f".model {name} {MODELS[name]}\n"


def write(name: str, text: str) -> None:
    (HERE / f"{name}.net").write_text(text)


HDR = ".options plotwinsize=0 numdgt=15\n"
G45 = "W=1u L=45n AS=1.1e-13 AD=1.2e-13 PS=2.4u PD=2.5u"


def dc_deck(name, title, sweep, step, devs, temp="", vdd_sign=1):
    t = [f"* BSIM4 probe ({title}); synthetic cards\n",
         "VG g 0 0\nVD d 0 0\nVB b 0 0\n"]
    used = []
    for inst, mod, geo in devs:
        t.append(f"{inst} d g 0 b {mod} {geo}\n")
        if mod not in used:
            used.append(mod)
    for m in used:
        t.append(model(m))
    saves = " ".join(f"Id({i}) Ig({i}) Is({i}) Ib({i})" for i, _, _ in devs)
    t.append(f".save V(g) V(d) V(b) {saves}\n")
    t.append(sweep + "\n")
    if step:
        t.append(step + "\n")
    if temp:
        t.append(temp + "\n")
    t.append(HDR + ".end\n")
    write(name, "".join(t))


# --- versions and levels: identical cards apart from VERSION / LEVEL
VER_DEVS = [(f"m{k}", m, G45) for k, m in
            enumerate(["a", "a470", "a45", "a482", "a465", "anov", "a14"], 1)]
dc_deck("bsim4_ver", "VERSION 4.6.1/4.7.0/4.5/4.8.2/4.6.5/none and LEVEL 14 on one card",
        ".dc VG -0.2 1.2 0.05 VD 0.05 1.25 0.6", ".step VB list 0 -0.4", VER_DEVS)

# --- DC
DC_DEVS = [
    ("m1", "a", G45),
    ("m2", "a", "W=0.3u L=0.1u"),
    ("m3", "b", "W=2u L=0.13u AS=1p AD=1.2p PS=4u PD=4.4u"),
    ("m4", "c", "W=5u L=0.25u AS=3p AD=3p PS=8u PD=8u"),
    ("m5", "df", "W=10u L=1u"),
    ("m6", "bn", "W=1.5u L=0.18u"),
    ("m7", "bn2", "W=1.5u L=0.18u"),
]
dc_deck("bsim4_dc_vgs", "Id/Ig/Is/Ib vs Vgs at Vds 0.05..1.25, Vbs 0/-0.5/+0.2",
        ".dc VG -0.3 1.5 0.02 VD 0.05 1.25 0.3", ".step VB list 0 -0.5 0.2", DC_DEVS)
dc_deck("bsim4_dc_vds", "Id/Ig/Is/Ib vs Vds -0.6..1.5 (reverse mode, junctions), Vgs 0..1.2",
        ".dc VD -0.6 1.5 0.02 VG 0 1.2 0.4", ".step VB list 0 -0.5", DC_DEVS)
dc_deck("bsim4_temp", "Id/Ig/Ib vs Vgs at -40/85/150 C",
        ".dc VG -0.3 1.5 0.05 VD 0.05 1.25 0.6", ".step temp list -40 85 150",
        [d for d in DC_DEVS if d[0] in ("m1", "m3", "m4", "m5")])
# pmos
t = ["* BSIM4 probe (pmos Id/Ig/Is/Ib vs Vgs and Vds); synthetic card\n",
     "VG g 0 0\nVD d 0 0\nVB b 0 0\n",
     f"m1 d g 0 b p {G45}\n", "m2 d g 0 b p W=0.5u L=0.1u\n", model("p"),
     ".save V(g) V(d) V(b) Id(m1) Ig(m1) Is(m1) Ib(m1) Id(m2) Ig(m2) Is(m2) Ib(m2)\n",
     ".dc VG 0.3 -1.5 -0.02 VD -0.05 -1.25 -0.3\n", ".step VB list 0 0.5 -0.2\n", HDR, ".end\n"]
write("bsim4_dc_p", "".join(t))

# --- instance parameters: defaults (no L/W/AS..), M, NF, MIN, SA/SB/SD (ignored without the
# stress parameters), per-instance rgatemod/rbodymod/geomod overrides, off
t = ["* BSIM4 probe (instance parameters: defaults, M, NF, MIN, per-instance switches);"
     " synthetic cards\n",
     "VG g 0 0\nVD d 0 1\nVB b 0 0\n",
     "m1 d g 0 b df\n",
     "m2 d g 0 b a W=1u L=45n M=3\n",
     "m3 d g 0 b a W=1u L=45n NF=4\n",
     "m4 d g 0 b a W=1u L=45n NF=3 MIN=1\n",
     "m5 d g 0 b a W=1u L=45n RGATEMOD=0 RBODYMOD=0\n",
     "m6 d g 0 b a W=1u L=45n GEOMOD=0\n",
     "m7 d g 0 b a W=1u L=45n NRS=2 NRD=3\n",
     "m8 d g 0 b a W=1u L=45n SA=1u SB=2u SD=0.5u\n",
     "m9 d g 0 b a\n",
     model("df"), model("a"),
     ".save V(g) V(d) " + " ".join(f"Id(m{k}) Ig(m{k}) Ib(m{k})" for k in range(1, 10)) + "\n",
     ".dc VG -0.2 1.2 0.05 VB 0 -0.4 -0.4\n", HDR, ".end\n"]
write("bsim4_inst", "".join(t))

# --- acceptance: one .op deck per switch value / parameter (LTspice's log names what it ignores
# or rejects; the saved currents show whether the value changed anything)
ACC = {
    "base": {},
    "dtox": {"dtox": "2.7e-10"},
    "js": {"js": "1e-5", "cj": "1e-3"},
    "mtrlmod": {"mtrlmod": "1", "phig": "4.1", "epsrgate": "11.7", "eot": "1.3e-9",
                "vddeot": "1.1", "easub": "4.05", "epsrsub": "11.7", "ni0sub": "1.45e10",
                "bg0sub": "1.16"},
    "cvcharge": {"cvchargemod": "1"},
    "tempmod1": {"tempmod": "1"},
    "tempmod2": {"tempmod": "2"},
    "tempeot": {"tempeot": "300"},
    "wpemod": {"wpemod": "1", "web": "1e-3", "wec": "1e-3", "kvth0we": "0.05", "k2we": "0.01",
               "ku0we": "-0.02", "scref": "1e-6"},
    "rbodymod2": {"rbodymod": "2"},
    "trnqs": {"trnqsmod": "1"},
    "acnqs": {"acnqsmod": "1"},
    "capmod3": {"capmod": "3"},
    "capmod1": {"capmod": "1"},
    "mobmod3": {"mobmod": "3"},
    "mobmod2": {"mobmod": "2"},
    "rdsmod1": {"rdsmod": "1"},
    "geomod10": {"geomod": "10"},
    "igcmod2": {"igcmod": "2"},
    "rgatemod3": {"rgatemod": "3"},
    "diomod2": {"diomod": "2"},
    "lod": {"saref": "1e-6", "sbref": "1e-6", "wlod": "0", "ku0": "-4e-6", "kvsat": "0.2",
            "kvth0": "-2e-8", "tku0": "0", "llodku0": "1", "wlodku0": "1", "llodvth": "1",
            "wlodvth": "1", "stk2": "0", "lodk2": "1", "steta0": "0", "lodeta0": "1"},
    "jts": {"jtss": "1e-4", "jtsd": "1e-4", "jtssws": "1e-10", "jtsswd": "1e-10",
            "jtsswgs": "1e-7", "jtsswgd": "1e-7", "njts": "20", "njtssw": "15", "njtsswg": "6",
            "vtss": "10", "vtsd": "10", "vtssws": "10", "vtsswd": "10", "xtss": "0.02",
            "xtsd": "0.02", "tnjts": "0.1"},
    "lambda": {"lambda": "4e-10", "vtl": "2e5", "xn": "6", "lc": "5e-9"},
    "mtrlcompat": {"mtrlcompatmod": "1"},
    "gidlmod": {"gidlmod": "1"},
    "bogus": {"notabsim4param": "1"},
    "xw": {"xw": "1e-8"},
    "paramchk0": {"paramchk": "0"},
}
for key, over in ACC.items():
    mod = card("nmos", A, **over)
    t = [f"* BSIM4 probe (acceptance: {key}); synthetic card\n",
         "VG g 0 0.9\nVD d 0 0.9\nVB b 0 -0.2\n",
         f"m1 d g 0 b x {G45}\n", f".model x {mod}\n",
         ".save Id(m1) Ig(m1) Is(m1) Ib(m1)\n",
         ".dc VG 0 1.2 0.1\n", HDR, ".end\n"]
    write(f"bsim4_acc_{key}", "".join(t))

# --- parameter checks (b4check.c): fatal values and warnings
CHK = {
    "toxe_neg": {"toxe": "-1e-9"},
    "toxp_zero": {"toxp": "0"},
    "ndep_neg": {"ndep": "-1e18"},
    "lpe0": {"lpe0": "-1e-7"},
    "w0_neg": {"w0": "-2e-6"},
    "toxe_thin": {"toxe": "5e-11", "toxp": "5e-11", "toxm": "5e-11", "toxref": "5e-11"},
    "nfactor_neg": {"nfactor": "-1"},
    "u0_neg": {"u0": "-0.01"},
    "delta_neg": {"delta": "-0.01"},
    "pclm_neg": {"pclm": "-0.1"},
    "noff_out": {"noff": "5"},
}
for key, over in CHK.items():
    mod = card("nmos", A, **over)
    t = [f"* BSIM4 probe (parameter check: {key}); synthetic card\n",
         "VG g 0 0.9\nVD d 0 0.9\nVB b 0 0\n",
         f"m1 d g 0 b x {G45}\n", f".model x {mod}\n",
         ".save Id(m1) Ig(m1) Is(m1) Ib(m1)\n",
         ".op\n", HDR, ".end\n"]
    write(f"bsim4_chk_{key}", "".join(t))

# --- binning by model-name sets (`nch.1`, `nch.2` with lmin/lmax/wmin/wmax)
bins = []
for k, (lmin, lmax, vth) in enumerate([("40n", "100n", "0.45"), ("100n", "1u", "0.40"),
                                        ("1u", "20u", "0.38")], 1):
    bins.append(f".model nb.{k} " + card("nmos", A, lmin=lmin, lmax=lmax, wmin="0.1u",
                                          wmax="100u", vth0=vth) + "\n")
t = ["* BSIM4 probe (binned model set nb.1..3 selected by L; L outside every bin);"
     " synthetic cards\n",
     "VG g 0 0\nVD d 0 1\n",
     "m1 d g 0 0 nb W=1u L=50n\n", "m2 d g 0 0 nb W=1u L=0.5u\n",
     "m3 d g 0 0 nb W=1u L=5u\n", *bins,
     ".save Id(m1) Id(m2) Id(m3)\n", ".dc VG 0 1.2 0.05\n", HDR, ".end\n"]
write("bsim4_bin", "".join(t))
t = ["* BSIM4 probe (binned model set, L outside every bin); synthetic cards\n",
     "VG g 0 0\nVD d 0 1\n", "m1 d g 0 0 nb W=1u L=30u\n", *bins,
     ".save Id(m1)\n", ".dc VG 0 1.2 0.05\n", HDR, ".end\n"]
write("bsim4_bin_out", "".join(t))

# --- C-V: AC at w = 1e6 rad/s; each model: ac on g / d / b at vds 0.05 and 1, vbs -0.3
CV_W = "159154.94309189535"


def cv_deck(name: str, title: str, mods, vbs: str = "-0.3") -> None:
    t = [f"* BSIM4 C-V probe ({title}): AC at w = 1e6 rad/s, imag(I)/w = C; stepped gate bias;"
         " synthetic cards\n", ".param vg=0\n"]
    saves = []
    k = 0
    for mod, geo in mods:
        for vds in ("0.05", "1"):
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
    t.append(".step param vg -1 1.5 0.05\n")
    t.append(f".ac list {CV_W}\n" + HDR + ".end\n")
    write(name, "".join(t))


cv_deck("bsim4_cv_a", "capmod 2, rgatemod 1, rbodymod 1, card a", [("a", "W=10u L=0.1u")])
cv_deck("bsim4_cv_b", "capmod 1, rgatemod 2, card b", [("b", "W=10u L=0.2u")])
cv_deck("bsim4_cv_c", "capmod 0, rgatemod 3, rdsmod 1, card c", [("c", "W=10u L=0.5u")])

# --- AC amplifier: common source with a resistive load (gate/body networks in the small signal)
t = ["* BSIM4 probe (AC: common-source stages, cards a/b/c/p); synthetic cards\n",
     "VDD vdd 0 1.2\n"]
for k, (mod, geo, vg) in enumerate([("a", "W=2u L=45n", "0.6"), ("b", "W=4u L=0.13u", "0.7"),
                                    ("c", "W=8u L=0.25u", "0.9")], 1):
    t += [f"VG{k} g{k} 0 {vg} ac 1\n", f"RL{k} vdd o{k} 5k\n", f"m{k} o{k} g{k} 0 0 {mod} {geo}\n"]
t += ["VGP gp 0 0.6 ac 1\n", "RLP op 0 5k\n", "m4 op gp vdd vdd p W=4u L=45n\n"]
for m in ("a", "b", "c", "p"):
    t.append(model(m))
t += [".save V(o1) V(o2) V(o3) V(op) Ig(m1) Ig(m2) Ig(m3) Ig(m4)\n",
      ".ac dec 10 1k 100g\n", HDR, ".end\n"]
write("bsim4_ac", "".join(t))

# --- transients: CMOS inverter chain and a 5-stage ring oscillator (cards a/p, all switches on)
t = ["* BSIM4 probe (transient: inverter chain with fanout and a 5-stage ring oscillator);"
     " synthetic cards\n",
     "VDD vdd 0 1\n", "VIN in 0 PULSE(0 1 50p 20p 20p 400p 1n)\n"]
nodes = ["in", "c1", "c2", "c3", "c4"]
for k in range(4):
    a_, b_ = nodes[k], nodes[k + 1]
    t += [f"mn{k} {b_} {a_} 0 0 a W=0.4u L=45n AS=4e-14 AD=4e-14 PS=1u PD=1u\n",
          f"mp{k} {b_} {a_} vdd vdd p W=0.8u L=45n AS=8e-14 AD=8e-14 PS=1.8u PD=1.8u\n"]
t.append("C4 c4 0 2f\n")
ring = [f"r{k}" for k in range(5)]
for k in range(5):
    a_, b_ = ring[k], ring[(k + 1) % 5]
    t += [f"mrn{k} {b_} {a_} 0 0 a W=0.4u L=45n\n", f"mrp{k} {b_} {a_} vdd vdd p W=0.8u L=45n\n"]
t.append(".ic V(r0)=0 V(r1)=1\n")
t += [model("a"), model("p"),
      ".save V(in) V(c1) V(c2) V(c3) V(c4) V(r0) V(r2) I(VDD) Ig(mn0) Ib(mn0)\n",
      ".tran 0 3n 0 2p\n", HDR, ".end\n"]
write("bsim4_tran", "".join(t))
t = ["* BSIM4 probe (transient: inverter chain, cards b (mobmod 1 capmod 1 rgatemod 2) and"
     " c (capmod 0 rgatemod 3 rdsmod 1)); synthetic cards\n",
     "VDD vdd 0 1.2\n", "VIN in 0 PULSE(0 1.2 0.1n 50p 50p 1n 2n)\n",
     "mn1 o1 in 0 0 b W=1u L=0.13u AS=0.5p AD=0.5p PS=3u PD=3u\n",
     "R1 vdd o1 10k\n", "C1 o1 0 5f\n",
     "mn2 o2 o1 0 0 c W=2u L=0.25u\n", "R2 vdd o2 10k\n", "C2 o2 0 5f\n",
     model("b"), model("c"),
     ".save V(in) V(o1) V(o2) I(VDD) Ig(mn1) Ig(mn2)\n", ".tran 0 4n 0 5p\n", HDR, ".end\n"]
write("bsim4_tran_bc", "".join(t))

# --- version warning multiplicity: 3 instances + 2 subcircuit instances of one VERSION=4.7.0 card
t = ["* BSIM4 probe (version warning per instance or per model); synthetic card\n",
     "VG g 0 0.8\nVD d 0 0.8\n",
     "m1 d g 0 0 w W=1u L=45n\n", "m2 d g 0 0 w W=2u L=45n\n", "m3 d g 0 0 w W=3u L=45n\n",
     "X1 d g inv\n", "X2 d g inv\n",
     ".subckt inv d g\nm1 d g 0 0 w W=1u L=45n\n.ends\n",
     f".model w {card('nmos', A, version='4.7.0')}\n",
     ".save Id(m1)\n", ".op\n", HDR, ".end\n"]
write("bsim4_warn", "".join(t))
