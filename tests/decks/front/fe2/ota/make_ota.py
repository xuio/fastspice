#!/usr/bin/env python3
"""Write the LTspice OTA A-device probe decks into this directory: one deck per
question, so a construct LTspice rejects fails only its own deck. All content is synthetic.

  python3 tests/decks/front/fe2/ota/make_ota.py
  local-lt.sh 'python3 scripts/ltspice_capture.py tests/decks/front/fe2/ota tests/fixtures/ltspice/front/fe2/ota'

Static decks (`s_*`, `.op`, `numdgt=15`): every row is one OTA whose pins are driven by voltage
sources (the output n7 too), so LTspice's `I7(Ak)` / `I8(Ak)` give the static current law at that
point to double precision. Rows are listed in `<deck>.rows`.
Transient decks (`t_*`): Cout, closed loops, Powerup/Rmux/reciprocal switching, no-op keys.
Refusal evidence (`f_*`): constructs LTspice rejects.
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent
D: dict[str, str] = {}
ROWS: dict[str, list] = {}


def static(name, title, rows, extra=()):
    """rows: (params, pins) with pins {1..8: volts | 'c' (tied to com) | 'g' (ground) |
    'n:<node>'}; unset pins are tied to com; com (8) defaults to ground."""
    L = [f"* OTA probe {name}: {title}"]
    for k, (params, pins) in enumerate(rows, 1):
        com = pins.get(8, "g")
        cn = "0" if com == "g" else f"c{k}"
        if com != "g":
            L.append(f"VC{k} c{k} 0 {com}")
        names = []
        for p in range(1, 8):
            v = pins.get(p, "c")
            if v == "c":
                names.append(cn)
            elif v == "g":
                names.append("0")
            elif isinstance(v, str) and v.startswith("n:"):
                names.append(v[2:])
            else:
                nm = f"n{k}_{p}"
                L.append(f"V{k}_{p} {nm} 0 {v!r}")
                names.append(nm)
        names.append(cn)
        L.append(f"A{k} " + " ".join(names) + f" OTA {params}")
    L += list(extra)
    L += [".op", ".options numdgt=15", ".end"]
    D[name] = "\n".join(L) + "\n"
    ROWS[name] = rows


def r(params, **pins):
    return (params, {int(k[1:]): v for k, v in pins.items()})


# ---------------------------------------------------------------- s_law: transfer law
rows = []
for vd in [0.001, 0.005, 0.01, 0.02, -0.005, 0.3]:
    rows.append(r("g=1m", p1=vd, p7=0.5))  # default Iout 10u, tanh
for vd in [-0.5, -0.05, 0.0, 0.05, 0.2]:
    rows.append(r("g=1m iout=100u", p1=vd, p7=0.5))
    rows.append(r("g=1m linear", p1=vd, p7=0.5))
rows += [
    r("g=1m linear", p2=0.123456, p7=0.5),
    r("g=1m linear", p1=0.7, p2=0.2, p7=0.5),
    r("g=1m linear ref=0.1", p1=0.3, p7=0.5),
    r("g=1m linear ref=0.1", p2=0.3, p7=0.5),
    r("g=1m ref=0.001", p1=0.003, p7=0.5),
    r("g=1m linear ref=0.1", p1=1.3, p7=1.5, p8=1.0),
    r("g=-1m linear", p1=0.3, p7=0.5),
    r("g=-1m", p1=0.003, p7=0.5),
    r("g=0", p1=0.003, p7=0.5),
    r("linear", p1=0.3, p7=0.5),
    r("iout=1", p1=0.3, p7=0.5),
    r("g=1m iout=0", p1=0.3, p7=0.5),
    r("g=1m iout=-50u", p1=0.03, p7=0.5),
    r("g=1m linear iout=10u", p1=0.05, p7=0.5),
    r("g=2m iout=40u", p1=-0.013, p7=1.25),
    r("g=1m linear rout=1k", p1=0.3, p7=0.5),
    r("g=1m linear rout=1k", p1=0.3, p7=1.5, p8=1.0),
    r("g=1m linear rout=0", p1=0.3, p7=0.5),
    r("g=1m linear rout=1e12", p1=0.3, p7=0.5),
    r("g=1m iout=100u rout=10k cout=1n", p1=0.01, p7=0.5),
]
static("s_law", "tanh/linear law, Ref, g, Iout, Rout, default output conductance", rows)

# ---------------------------------------------------------------- s_gmin: default Gout = gmin
static("s_gmin", "output conductance without Rout is gmin", [
    r("g=1m linear", p1=0.3, p7=0.5),
    r("g=1m linear", p1=0.3, p7=1000.0, p8="g"),
    r("g=1m linear vhigh=1e308", p1=0.3, p7=1000.0),
    r("g=1m linear rout=1k", p1=0.3, p7=0.5),
], extra=[".options gmin=1e-10"])

# ---------------------------------------------------------------- s_limits: Isrc/Isink/asym
rows = []
combos = []
for iout in (None, "50u"):
    for isrc in (None, "90u"):
        for isink in (None, "-120u", "30u"):
            for asym in (False, True):
                p = ["g=1m"]
                if iout:
                    p.append(f"iout={iout}")
                if isrc:
                    p.append(f"isrc={isrc}")
                if isink:
                    p.append(f"isink={isink}")
                if asym:
                    p.append("asym")
                if asym and isink == "30u" and not iout and not isrc:
                    continue  # LTspice: fatal (f_asym)
                combos.append(" ".join(p))
combos += ["g=1m isrc=-20u isink=-120u", "g=1m isrc=-20u isink=-120u asym",
           "g=1m isrc=90u isink=60u", "g=1m isrc=0 isink=-120u", "g=1m isrc=0 isink=-120u asym",
           "g=1m isrc=90u isink=0 asym", "g=1m isrc=90u isink=120u asym",
           "g=1m isource=90u isink=-120u asym", "g=1m isource=10u isrc=30u",
           "g=1m isrc=30u isource=10u", "g=1m linear asym isrc=10u isink=-20u",
           "g=1m linear asym iout=10u isink=0", "g=1m linear isrc=10u isink=-20u",
           "g=1m isrc=90u isink=-120u ref=0.02", "g=1m isrc=90u isink=-120u asym ref=0.02"]
for c in combos:
    for x in (-0.5, -0.05, 0.0, 0.05, 0.5):
        rows.append(r(c, p2=x, p7=0.5))
static("s_limits", "current limits Iout/Isrc/Isource/Isink, asym, defaults", rows)

# ---------------------------------------------------------------- s_clamp: output clamps
rows = []
for vo in [-4.0, -1.0, -0.1, -0.01, -1e-6, -1e-9, -1e-12, 0.0, 0.5, 1.0, 1.99, 2.0 - 1e-12, 2.0,
           2.0 + 1e-12, 2.0 + 1e-9, 2.0 + 1e-6, 2.01, 2.1, 4.0]:
    rows.append(r("g=1m linear", p1=0.3, p7=vo))
for vo in [-4.0, 0.5, 4.0]:
    rows.append(r("g=1m", p1=0.3, p7=vo))
    rows.append(r("g=1m iout=100u vhigh=2 vlow=-1", p1=0.3, p7=vo))
    rows.append(r("g=1m linear vhigh=1e308 vlow=-1e308", p1=0.3, p7=vo * 1e3))
rows += [
    r("g=1m linear vhigh=1.5", p1=0.3, p7=1.4),
    r("g=1m linear vhigh=1.5", p1=0.3, p7=1.6),
    r("g=1m linear vhigh=1.5", p1=0.3, p7=-0.2),
    r("g=1m linear vlow=-0.5", p1=0.3, p7=2.5),
    r("g=1m linear vlow=-0.5", p1=0.3, p7=-0.6),
    r("g=1m linear vhigh=2 vlow=2", p1=0.3, p7=1.9),
    r("g=1m linear vhigh=2 vlow=2", p1=0.3, p7=2.1),
    r("g=1m linear", p1=1.3, p7=0.9, p8=1.0),
    r("g=1m linear", p1=1.3, p7=2.9, p8=1.0),
    r("g=1m linear", p1=1.3, p7=3.1, p8=1.0),
    r("g=1m linear rout=1k", p1=0.3, p7=-4.0),
    r("g=1m linear rout=1k", p1=0.3, p7=3.0),
    r("g=1m linear rclamp=10", p1=0.3, p7=-1.0),
    r("g=1m linear rclamp=10", p1=0.3, p7=3.0),
    r("g=1m linear rclamp=0", p1=0.3, p7=2.5),
    r("g=1m linear rclamp=1e-3", p1=0.3, p7=2.5),
    r("g=1m linear rclamp=1e-9", p1=0.3, p7=2.000001),
    r("g=1m linear epsilon=0", p1=0.3, p7=2.5),
]
for vo in [-0.2, -0.1, -0.05, 0.0, 0.05, 1.95, 2.0, 2.05, 2.1, 2.2]:
    rows.append(r("g=1m linear epsilon=0.1", p1=0.3, p7=vo))
for vo in [-0.5, -0.1, 2.1, 2.5]:
    rows.append(r("g=1m linear rclamp=10 epsilon=0.2", p1=0.3, p7=vo))
for vo in [0.5, 1.5, 4.5, -2.5, -5.0]:
    rows.append(r("g=1m linear epsilon=3 vhigh=1 vlow=-1", p1=0.3, p7=vo))
static("s_clamp", "output clamps Vhigh/Vlow (defaults 2/0), Rclamp, epsilon, com offset", rows)

# ---------------------------------------------------------------- s_mult: n3/n4 multiplier
rows = []
for f in [-1.0, -0.1, 0.0, 1e-3, 0.2, 1.0, 3.0]:
    rows.append(r("g=1m linear", p1=0.3, p7=0.5, p3=f))
    rows.append(r("g=1m linear", p1=0.3, p7=0.5, p4=f))
for f in [0.5, 2.0]:
    rows.append(r("g=1m", p1=0.003, p7=0.5, p3=f))
rows += [
    r("g=1m", p1=0.003, p7=0.5, p3=1.5, p4=0.5),
    r("g=1m", p1=0.003, p7=0.5, p3=1.5, p4=1.5),
    r("g=1m", p1=0.003, p7=0.5, p3="n:shared", p4="n:shared"),
    r("g=1m linear", p1=0.3, p7=0.5, p8=2.0, p4="g"),
    r("g=1m linear", p1=0.3, p7=0.5, p8=2.0, p3="g"),
    r("g=1m linear", p1=0.3, p7=0.5, p8=2.0, p3="g", p4="g"),
    r("g=1m linear ref=0.1", p1=0.3, p7=0.5, p3=2.0),
    r("g=1m ref=0.001", p1=0.003, p7=0.5, p3=2.0),
    r("g=1m iout=100u", p1=0.3, p7=0.5, p3=0.5),
    r("g=1m isrc=90u isink=-120u", p1=0.03, p7=0.5, p3=0.5),
    r("g=1m isrc=90u isink=-120u", p1=0.03, p7=0.5, p3=0.0),
    r("g=1m linear", p1=0.3, p7=2.5, p3=0.5),
]
static("s_mult", "n3-n4 multiplies the input (absent when n3 and n4 are one node)", rows,
       extra=["Vsh shared 0 0.25"])

# ---------------------------------------------------------------- s_recip: reciprocal=
rows = []
for f in [-2.0, -1.0, -2e-3, -1e-3, -0.5e-3, -1e-9, 0.0, 1e-9, 0.5e-3, 1e-3, 2e-3, 0.2, 0.7,
          2.0]:
    rows.append(r("g=1m linear reciprocal=-1m", p1=0.3, p7=0.5, p3=f))
for f in [-1.0, 0.0, 0.2, 2.0]:
    rows.append(r("g=1m linear reciprocal=1m", p1=0.3, p7=0.5, p3=f))
# the clip of |n3-n4| is 1m whatever R is
for rec in ["2", "-0.9m", "10u", "-5"]:
    for f in [-2e-3, -1e-3, -1e-4, 0.0, 1e-4, 9e-4, 1e-3, 1.5e-3, 0.5]:
        rows.append(r(f"g=1m linear reciprocal={rec}", p1=0.3, p7=0.5, p3=f))
rows += [
    r("g=1m linear reciprocal=-1m", p1=0.3, p7=0.5),
    r("g=1m linear reciprocal=-1m", p1=0.3, p7=0.5, p4=0.2),
    r("g=1m iout=100u reciprocal=-1m", p1=0.3, p7=0.5, p3=0.5),
    r("g=1m iout=100u reciprocal=2", p1=0.3, p7=0.5, p3=0.5),
    r("g=1m linear reciprocal=0", p1=0.3, p7=0.5, p3=0.5),
    r("g=1m linear reciprocal=0", p1=0.3, p7=0.5, p3=0.0),
]
static("s_recip", "reciprocal=R: the multiplier is R/(n3-n4), |n3-n4| clipped to 1m", rows)

# ---------------------------------------------------------------- s_mux: Rmux
rows = []
for f in [-1.0, 0.0, 0.3, 0.45, 0.4999999, 0.5, 0.5000001, 0.7, 2.0]:
    rows.append(r("g=1m linear rmux=1k", p1=0.3, p7=0.5, p3=f))
for vo in [-1.0, 0.0, 1.0, 3.0]:
    rows.append(r("g=1m linear rmux=1k", p1=0.3, p7=vo, p3=1.0))
    rows.append(r("g=1m linear rmux=1k", p1=0.3, p7=vo, p3=0.0))
rows += [
    r("g=1m linear rmux=1k vt=1", p1=0.3, p7=0.5, p3=0.7),
    r("g=1m linear rmux=1k vhigh=5 vlow=-5", p1=0.3, p7=0.5, p3=0.45),
    r("g=1m linear rmux=1k rout=10k", p1=0.3, p7=0.5, p3=1.0),
    r("g=1m linear rmux=1k rout=10k", p1=0.3, p7=0.5, p3=0.0),
    r("g=1m linear rmux=1k", p1=0.0, p7=0.5, p3=1.0),
    r("g=1m linear rmux=1k", p1=0.6, p7=0.5, p3=1.0),
    r("g=1m iout=100u rmux=1k", p1=0.3, p7=0.5, p3=1.0),
    r("g=1m linear rmux=1k", p1=0.3, p7=0.5),
    r("g=1m linear rmux=1k", p1=0.3, p7=0.5, p4=-1.0),
    r("g=1m linear rmux=1k", p1=0.3, p7=0.5, p3=1.0, p8=0.2),
    r("g=1m linear rmux=1k ref=1", p1=0.3, p7=0.5, p3=0.5),
    r("g=1m linear rmux=1k ioffset=1u", p1=0.3, p7=0.5, p3=1.0),
    r("g=1m linear rmux=1k ioffset=1u", p1=0.3, p7=0.5, p3=0.0),
    r("g=1m linear reciprocal=-1m rmux=1k", p1=0.3, p7=0.5, p3=0.7),
    r("g=1m linear reciprocal=1 rmux=1k", p1=0.3, p7=0.5, p3=1.5),
]
static("s_mux", "rmux=R: n3-n4 >= 0.5 selects (gm on, R to com), else off", rows)

# ---------------------------------------------------------------- s_powerup / ioffset
rows = []
for pu in ["0", "1", "0.5", "0.4999999", "0.5000001", "-1", "2", "V(pv)>0.5", "V(pv)",
           "V(pv)-0.2", "V(pv)+0.25", "V(pv,pw)<0"]:
    rows.append(r(f"g=1m linear powerup={pu}", p1=0.3, p7=0.5))
for vo in [-1.0, 0.5, 3.0]:
    rows.append(r("g=1m linear powerup=0 rout=1k ioffset=1u", p1=0.3, p7=vo))
    rows.append(r("g=1m linear powerup=1 rout=1k ioffset=1u", p1=0.3, p7=vo))
rows += [
    r("g=1m linear powerup=0 rmux=1k", p1=0.3, p7=0.5, p3=1.0),
    r("g=1m linear powerup=0", p1=0.3, p7=0.5, p3=2.0),
    r("g=1m isrc=90u isink=-120u powerup=0", p1=0.3, p7=0.5),
    r("g=1m iout=100u ioffset=5u", p1=0.003, p7=0.5),
    r("g=1m iout=100u ioffset=-5u", p1=0.003, p7=0.5),
    r("g=1m linear ioffset=5u", p1=0.0, p7=0.5, p3=0.0),
    r("g=1m linear ioffset=5u", p1=0.0, p7=0.5, p3=2.0),
    r("g=1m linear ioffset=5u", p1=0.3, p7=-0.5),
]
static("s_powerup", "Powerup (on when > 0.5) gates the gm stage and Ioffset; Ioffset sources",
       rows, extra=["Vpv pv 0 0.3", "Vpw pw 0 0.5"])

# ---------------------------------------------------------------- s_noop: keys without effect
BASES = ["g=1m iout=100u", "g=1m linear rout=10k", "g=1m isrc=90u isink=-120u asym"]
NOOP = ["vt=0.5", "ierr=1m", "eaclk=A99", "ibuck=1u", "ibuck=I(Rx)", "ibuck=I7(A99)",
        "en=10n enk=10 in=1p ink=10 incm=1p incmk=10",
        "en=table(freq,10,150n,1k,25n) enk=1", "en=4.1n*(1+freq/28k)**1.8",
        "in=((V(x)>1.1 ? 1 : 0) ? .7p : .42p)"]
rows = []
for b in BASES:
    for pins in ({"p1": 0.03, "p7": 0.5}, {"p1": 0.03, "p7": 0.5, "p3": 0.4}):
        rows.append(r(b, **pins))
        for k in NOOP:
            rows.append(r(f"{b} {k}", **pins))
static("s_noop", "Vt Ierr EAclk Ibuck and the noise keys do not change the static law", rows,
       extra=["Vx x 0 1", "Rx x 0 1k", "A99 x 0 0 0 0 0 q99 0 BUF", "Rq q99 0 1k"])

# ---------------------------------------------------------------- s_comma: comma form
static("s_comma", "comma-separated parameters", [
    r("G = 1m, Vhigh = 2, Vlow = 0, Rout = 1k Iout = 55u, Isink = 0, asym, Rclamp = 220m, "
      "epsilon = 100m, Cout = 10p", p2=0.3, p7=0.5),
    r("G = 1m, Vhigh = 2, Vlow = 0, Rout = 1k Iout = 55u, Isink = 0, asym, Rclamp = 220m, "
      "epsilon = 100m, Cout = 10p", p2=0.3, p7=2.1),
    r("G = 1m, Vhigh = 2, Vlow = 0, Rout = 1k Iout = 55u, Isink = 0, asym, Rclamp = 220m, "
      "epsilon = 100m, Cout = 10p", p2=-0.3, p7=0.5),
    r("g=50uS Iout=100uA Rout=780K Cout=0.2pF Vlow=0V Vhigh=4V", p2=0.3, p7=0.5),
])

# ---------------------------------------------------------------- s_outcom: n7 tied to com
D["s_outcom"] = ("* OTA probe s_outcom: an output tied to com drives nothing; only I8 is saved\n"
                 "VA a 0 0.3\nVC c 0 1\nRc c 0 1k\n"
                 "A1 a 0 0 0 0 0 0 0 OTA g=1m linear\n"
                 "A2 a 0 c c c c c c OTA g=1m iout=1m\n"
                 "A3 a 0 0 0 0 0 c 0 OTA g=1m linear\n"
                 ".op\n.options numdgt=15\n.end\n")

# ---------------------------------------------------------------- s_ic: ic=0 operating point
IC = ["g=1m iout=100u rout=10k ic=0", "g=1m iout=100u rout=10k ic=0 ioffset=5u",
      "g=1m isrc=90u isink=-120u rout=10k ic=0", "g=1m linear rout=10k ic=0 rmux=1k",
      "g=1m iout=100u rout=10k cout=1n ic=0", "g=1m iout=100u rout=10k ic=0 powerup=0 ioffset=5u",
      "g=1m iout=100u rout=10k"]
D["s_ic"] = ("* OTA probe s_ic: ic=0 removes the gm current at the operating point\n"
             "VS s 0 0.1\nVE e 0 1\n"
             + "".join(f"A{k} 0 s e 0 0 0 o{k} 0 OTA {v}\n" for k, v in enumerate(IC, 1))
             + ".op\n.options numdgt=15\n.end\n")
D["d_ic"] = ("* OTA probe d_ic: a .dc source sweep ignores ic=0 at every point, the first included\n"
             "VS s 0 0\nVE e 0 1\nVm8 0 o8 0\n"
             + "".join(f"A{k} 0 s e 0 0 0 o{k} 0 OTA {v}\n" for k, v in enumerate(IC, 1))
             + "A8 0 s 0 0 0 0 o8 0 OTA tbl=(-1 -2 0 0.5 1 3) ic=0\n"
             + ".dc VS -0.2 0.2 0.05\n.options numdgt=15\n.end\n")
D["t_ic"] = ("* OTA probe t_ic: ic=0 at the transient's operating point, then the normal law\n"
             "VS s 0 PWL(0 0.1 2u 0.1 2.1u -0.05)\nVE e 0 1\n"
             + "".join(f"A{k} 0 s e 0 0 0 o{k} 0 OTA cout=100p {v}\n"
                       for k, v in enumerate(IC, 1))
             + ".tran 0 5u\n.options plotwinsize=0 numdgt=15\n.end\n")

# ---------------------------------------------------------------- transients
D["t_cout"] = """* OTA probe t_cout: Cout is a capacitor from n7 to com inside the device
VS s 0 PWL(0 0 1u 0 1.001u 0.1 20u 0.1 20.001u -0.05)
VC cm 0 PWL(0 0 10u 0 10.001u 1)
A1 0 s 0 0 0 0 o1 0 OTA g=1m iout=100u Cout=1n Rout=10k vhigh=1e308 vlow=-1e308
A2 0 s 0 0 0 0 o2 0 OTA g=1m iout=100u Cout=1n Rout=10k vhigh=1e308 vlow=-1e308
R2 o2 0 10k
A3 cm s cm cm cm cm o3 cm OTA g=1m iout=100u Cout=1n Rout=10k vhigh=1e308 vlow=-1e308
A4 0 s 0 0 0 0 o4 0 OTA g=1m iout=100u Cout=1n vhigh=1 vlow=-0.2
A5 0 s 0 0 0 0 o5 0 OTA g=1m linear Cout=1n Rout=100k vhigh=2 vlow=-1 epsilon=0.3 rclamp=100
A6 0 s 0 0 0 0 o6 0 OTA g=1m iout=100u Rout=1G vhigh=1e308 vlow=-1e308
.tran 0 40u
.options plotwinsize=0 numdgt=15
.end
"""
D["t_amp"] = """* OTA probe t_amp: closed loops (follower with slew limit, integrator error amplifier)
VS s 0 PULSE(0 1 1u 10n 10n 10u 20u)
VR r 0 SIN(0.6 0.3 30k)
A1 o1 s 0 0 0 0 o1 0 OTA g=1m iout=20u Cout=10p Rout=10Meg vhigh=1.5 vlow=-0.2
R1 o1 0 100k
A2 fb r 0 0 0 0 comp 0 OTA g=100u iout=10u Ref=0 Cout=5p Rout=5Meg vhigh=2 vlow=0.3
Rc comp cc 20k
Cc cc 0 100p
E1 out 0 comp 0 2
Rf1 out fb 10k
Rf2 fb 0 10k
Cl out 0 1n
A3 fb2 s 0 0 0 0 o3 0 OTA g=2m isrc=50u isink=-100u asym Cout=20p Rout=1Meg epsilon=50m
R3 o3 fb2 10k
R4 fb2 0 10k
.tran 0 60u
.options plotwinsize=0 numdgt=15
.end
"""
D["t_switch"] = """* OTA probe t_switch: Powerup, Rmux and the multiplier switching in time
VS s 0 SIN(0.5 0.3 50k)
VR r 0 0.5
VP p 0 PWL(0 0 10u 0 30u 1 40u 1 50u 0)
VE e 0 PULSE(0 1 5u 1u 1u 8u 20u)
VM m 0 PWL(0 -0.5 60u 1.5)
A1 r s 0 0 0 0 o1 0 OTA g=100u iout=20u Cout=10p Rout=1Meg vhigh=2 vlow=0 Powerup=V(p)>0.5
A2 r s 0 0 0 0 o2 0 OTA g=100u iout=20u Cout=10p Rout=1Meg vhigh=2 vlow=0 Powerup=V(p)>0.5 ioffset=1u
A3 r s e 0 0 0 o3 0 OTA g=100u linear Cout=10p Rout=100k vhigh=2 vlow=0 rmux=200k
A4 r s m 0 0 0 o4 0 OTA g=100u linear Cout=10p Rout=100k vhigh=2 vlow=-2
A5 r s m 0 0 0 o5 0 OTA g=100u linear Cout=10p Rout=100k vhigh=5 vlow=-5 reciprocal=0.2
.tran 0 60u
.options plotwinsize=0 numdgt=15
.end
"""
NOOP_T = ["", "EAclk=A20", "Ierr=2u", "Vt=0.5", "Ibuck=I(RL)", "Ibuck=I7(A20)",
          "en=10n enk=10 in=1p ink=10 incm=1p incmk=10",
          "EAclk=A20 Ierr=2u Vt=0.5 Ibuck=I(RL) en=1n"]
D["t_noop"] = ("* OTA probe t_noop: EAclk Ierr Vt Ibuck and noise keys leave the transient "
               "bit-identical\nVS s 0 SIN(0.5 0.3 20k)\nVR r 0 0.5\n"
               "VE e 0 PWL(0 0 20u 0 20.1u 1 60u 1 60.1u 0.3)\n"
               "VK k 0 PULSE(0 1 0 10n 10n 2u 5u)\nA20 k 0 0 0 0 0 clk 0 BUF Trise=5n\n"
               "Rk clk 0 1k\nRL s x 1k\nCL x 0 1n\n"
               + "".join(f"A{k} r s e 0 0 0 o{k} 0 OTA g=100u iout=20u Cout=10p Rout=100k "
                         f"vhigh=2 vlow=0 {v}\n" for k, v in enumerate(NOOP_T, 1))
               + ".tran 0 100u\n.options plotwinsize=0 numdgt=15\n.end\n")

# ---------------------------------------------------------------- refusal evidence
D["f_asym"] = ("* OTA probe f_asym: asym with no source and no sink range is fatal in LTspice\n"
               "VA a 0 0.1\nA1 0 a 0 0 0 0 o 0 OTA g=1m isink=30u asym\nR1 o 0 1k\n"
               ".op\n.end\n")
D["s_pin6"] = ("* OTA probe s_pin6: n6 not tied to com carries a second, constant current "
               "(refused)\n"
               "VA a 0 0.3\nV6 n6 0 1\nVO o 0 0.5\n"
               "A1 a 0 0 0 0 n6 o 0 OTA g=1m linear\n"
               "A2 a 0 0 0 0 n6 o 0 OTA g=1m\n.op\n.options numdgt=15\n.end\n")
D["t_tau"] = ("* OTA probe t_tau: tau= changes the transient at the 1e-15 level (refused)\n"
              "VS s 0 SIN(0.5 0.3 20k)\nVR r 0 0.5\n"
              "VE e 0 PWL(0 0 20u 0 20.1u 1 60u 1 60.1u 0.3 80u 0.3 80.1u 0)\n"
              "A1 r s e 0 0 0 o1 0 OTA g=100u iout=20u Cout=10p Rout=100k vhigh=2 vlow=0\n"
              "A2 r s e 0 0 0 o2 0 OTA g=100u iout=20u Cout=10p Rout=100k vhigh=2 vlow=0 tau=10u\n"
              ".tran 0 100u 0 50n\n.options plotwinsize=0 numdgt=15\n.end\n")
D["s_icnz"] = ("* OTA probe s_icnz: ic=0.3 sets an OP current 2*ic*w/g (refused)\n"
               "VS s 0 0.1\n"
               "A1 0 s 0 0 0 0 o1 0 OTA g=1m iout=100u Rout=10k ic=0.3 vhigh=1e308 vlow=-1e308\n"
               "A2 0 s 0 0 0 0 o2 0 OTA g=1m linear Rout=10k ic=0.3 vhigh=1e308 vlow=-1e308\n"
               ".op\n.options numdgt=15\n.end\n")


def main():
    # Overwrite only the decks generated here: the folder also holds hand-written decks
    # A deck dropped from D is deleted by hand.
    for name, text in D.items():
        (HERE / f"{name}.net").write_text(text)
    for name, rows in ROWS.items():
        with open(HERE / f"{name}.rows", "w") as fh:
            for k, (params, pins) in enumerate(rows, 1):
                ps = " ".join(f"{p}={v}" for p, v in sorted(pins.items()))
                fh.write(f"{k}\t{params}\t{ps}\n")
    print(f"{len(D)} decks")


if __name__ == "__main__":
    main()
