#!/usr/bin/env python3
"""Write the expression-level probe decks into this directory: one deck per
question, so a construct LTspice rejects fails only its own deck. All content is synthetic.

  python3 tests/decks/front/fe2/expr/make_expr.py
  local-lt.sh 'python3 scripts/ltspice_capture.py tests/decks/front/fe2/expr tests/fixtures/ltspice/front/fe2/expr'

Groups:
- nj_*: the B-source `NoJacob` flag (results, step sequence, position among the options);
- ul_*: `uplim(x,pos,z)` / `dnlim(x,neg,z)` of time-driven x (the Gear runs `ul_tg`,
  `ul_kneeg_*` hold f(x) itself; trap runs are smoothed by LTspice's output post-processing);
- dc_*: device terminal currents `Id Ig Is Ib Ic Ie (dev)` and `I(dev)` of M/Q/J in B sources;
- tb_*, ts_*: `tbl()` and tables with unsorted / non-constant x points;
- mp_*: a stray `)` closing a `.model` card without an opening one;
- rs_*: `R=` expressions written with spaces; eg_*: E/G `Gain=`; mf_*: quoted meta parameters;
- pg_*: POLY with glued node groups; tp_*: `table()` with parenthesized pairs;
- nn_*: a node that appears only inside an expression; ar_*: arities of idt/sdt/delay/absdelay;
- qt_*: quotes inside B-source expressions; ss_*: `softstart()` (grids in `.param`);
- nm_*: numbers with a second `.`; up_*: missing `)` in `.param`, values, B sources;
- ts_fma, ts_varg, ts_varn: table interpolation rounding, time- and node-dependent points;
- tq_param: `table()` with constant arguments in `.param` / `{}` (parameter-context folding).
"""
from pathlib import Path

OUT = Path(__file__).resolve().parent
OPTS = ".options plotwinsize=0 numdgt=15\n"
D: dict[str, str] = {}
FILES: dict[str, str] = {}

# ---------------------------------------------------------------- nj_*: NoJacob
NJ_OP = "I1 0 x 1m\nR1 x 0 1k\nB1 x 0 I=10m*V(x)**3{f}\n.op\n" + OPTS
for k, f in {"ref": "", "": " NoJacob", "lower": " nojacob", "mixed": " noJacob"}.items():
    D["nj_op" + (f"_{k}" if k else "")] = f"* NoJacob '{f}': x + 10 x^3 = 1 (fixed point factor 5.4)\n" + NJ_OP.format(f=f) + ".end\n"
D["nj_rpar_after"] = "* Rpar then NoJacob\nI1 0 x 1m\nR1 x 0 1k\nB1 x 0 I=10m*V(x)**3 Rpar=2k NoJacob\n.op\n" + OPTS + ".end\n"
D["nj_rpar_before"] = "* NoJacob then Rpar\nI1 0 x 1m\nR1 x 0 1k\nB1 x 0 I=10m*V(x)**3 NoJacob Rpar=2k\n.op\n" + OPTS + ".end\n"
D["nj_rpar_ref"] = "* Rpar, no NoJacob\nI1 0 x 1m\nR1 x 0 1k\nB1 x 0 I=10m*V(x)**3 Rpar=2k\n.op\n" + OPTS + ".end\n"
# NoJacob + Rpar: the Rpar conductance keeps its Jacobian: a contraction with
# gain 0.5 converges (fp), gain 2 fails (gain2), a switch-current sense into an unloaded node (isw)
D["nj_rpar_fp"] = "* NoJacob + Rpar, contraction 0.5\nB1 0 o I=1m+0.5m*V(o) NoJacob Rpar=1K\n.op\n" + OPTS + ".end\n"
D["nj_rpar_gain2"] = "* NoJacob + Rpar, gain 2\nB1 0 o I=1m+2m*V(o) NoJacob Rpar=1K\n.op\n" + OPTS + ".end\n"
D["nj_rpar_isw"] = "* NoJacob B reading a switch current, Rpar output\nV1 a 0 1\nS1 a b c 0 SYN\nR1 b 0 1\nV2 c 0 1\nB9 0 o I=1m*I(S1) NoJacob Rpar=1K\n.model SYN SW(Ron=0.5 Roff=1G Vt=0.5 Vh=-0.1)\n.op\n" + OPTS + ".end\n"
NJ_V = "B1 x 0 V=2*V(x)-1{f}\nR1 x 0 1k\n.op\n" + OPTS + ".end\n"
D["nj_vself_ref"] = "* V source reading its own node (fixed point factor 2)\n" + NJ_V.format(f="")
D["nj_vself"] = "* V source reading its own node, NoJacob\n" + NJ_V.format(f=" NoJacob")
NJ_T = (
    "V1 a 0 SINE(0 2 1k)\nR1 a x 1k\nC1 x 0 100n\nB1 x 0 I=10m*V(x)**3{f}\n"
    "B2 0 y I=2*I(R1){f}\nR2 y 0 1k\n.tran 3m\n" + OPTS + ".end\n"
)
D["nj_tran_ref"] = "* nonlinear loop in a transient\n" + NJ_T.format(f="")
D["nj_tran"] = "* nonlinear loop in a transient, NoJacob\n" + NJ_T.format(f=" NoJacob")
NJ_I = (
    "V1 a 0 PULSE(0 1 0.1m 1u 1u 0.5m 1m)\nR1 a x 1k\nC1 x 0 100n\nRs x s 10\n"
    "B1 s 0 I=V(x)>0.5 ? 2*I(Rs)+1m : 0{f}\n.tran 3m\n" + OPTS + ".end\n"
)
D["nj_isense_ref"] = "* B reading the current through a series R in its own branch\n" + NJ_I.format(f="")
D["nj_isense"] = "* B reading the current through a series R in its own branch, NoJacob\n" + NJ_I.format(f=" NoJacob")

# ---------------------------------------------------------------- ul_*: uplim / dnlim
UL = {
    "u1": "uplim(V(a),1,0.5)",
    "u2": "uplim(V(a),1,0.2)",
    "u3": "uplim(V(a),1,0)",
    "u4": "uplim(V(a),1,-0.5)",
    "u5": "uplim(V(a),-1,0.5)",
    "u6": "uplim(V(a),1,2)",
    "d1": "dnlim(V(a),-1,0.5)",
    "d2": "dnlim(V(a),1,0.2)",
    "d3": "dnlim(V(a),0,0)",
    "d4": "dnlim(V(a),0,-0.3)",
    "d5": "dnlim(V(a),-1,2)",
}
# time-driven: the B sources have no controlling unknown, so the raw holds f(x) itself (a .dc
# sweep stores Newton's linearization from the previous point)
D["ul_t"] = (
    "* uplim/dnlim of x = time-1.5 (no Newton involved)\n"
    + "".join(f"B{k} {k} 0 V={e.replace('V(a)', '(time-1.5)')}\n" for k, e in UL.items())
    + ".tran 0 3 0 1m\n" + OPTS + ".end\n"
)
# the same with Gear integration: LTspice's modified-trap output smoothing mixes
# neighbouring points into the trap raw (f + h^2 f''/4 in the exp branch); Gear stores f itself
D["ul_tg"] = D["ul_t"].replace("(no Newton involved)", "(Gear: no output smoothing)").replace(
    OPTS, ".options plotwinsize=0 numdgt=15 method=gear\n"
)
for k, (x, e) in {
    "k1": ("time+0.497", "uplim({x},1,0.5)"),
    "k2": ("time+0.797", "uplim({x},1,0.2)"),
    "k3": ("time-1.003", "uplim({x},1,2)"),
    "k4": ("time+0.996", "uplim({x},1,1m)"),
    "k5": ("0.503-time", "dnlim({x},0,0.5)"),
    "k6": ("time+1.497", "uplim({x},1,-0.5)"),
}.items():
    if k in ("k1", "k4"):
        D[f"ul_knee_{k}"] = (
            f"* {e.format(x='x')} around the knee, x = {x}\nB1 o 0 V={e.format(x=x)}\n.tran 0 6m 0 0.2u\n"
            + OPTS + ".end\n"
        )
    D[f"ul_kneeg_{k}"] = (
        f"* {e.format(x='x')} around the knee, x = {x}, Gear\nB1 o 0 V={e.format(x=x)}\n.tran 0 6m 0 1u\n"
        ".options plotwinsize=0 numdgt=15 method=gear\n.end\n"
    )
D["ul_t_dyn"] = (
    "* uplim/dnlim with time-dependent limit and z\n"
    "Bp p 0 V=uplim(time-1.5,0.5*(time-1.5)+1,0.3)\nBq q 0 V=dnlim(time-1.5,0.3*time-1,0.1*time)\n"
    "Br r 0 V=dnlim(3.9,uplim(0.6*(time-1)+5.2,-2.2*(time-1.5)+4.2,0.5),0.3)\n.tran 0 3 0 1m\n" + OPTS + ".end\n"
)
D["ul_param"] = (
    "* uplim/dnlim in .param\n.param p1=uplim(0.9,1,0.5) p2=dnlim(-0.9,-1,0.5)\nV1 a 0 1\nR1 a 0 1k\n"
    ".op\n.meas op m1 param p1\n.meas op m2 param p2\n.end\n"
)
D["ul_brace"] = (
    "* uplim/dnlim constant in a B source\nB1 o 0 V=uplim(0.9,1,0.5)\nB2 p 0 V=dnlim(-0.9,-1,0.5)\nR1 o 0 1k\nR2 p 0 1k\n.op\n"
    + OPTS + ".end\n"
)
D["ul_tran"] = (
    "* uplim in a transient\nV1 a 0 SINE(0 2 1k)\nB1 o 0 V=uplim(V(a),1,0.5)\nB2 p 0 V=dnlim(V(a),-1,0.3)\n"
    "R1 o 0 1k\nR2 p 0 1k\n.tran 2m\n" + OPTS + ".end\n"
)
D["ul_loop"] = (
    "* uplim inside a loop (derivatives matter for Newton)\nI1 0 x 3m\nR1 x 0 1k\nB1 x 0 I=1m*uplim(V(x),1,0.5)\n"
    "I2 0 y 3m\nR2 y 0 1k\nB2 0 y I=1m*dnlim(-V(y),-1,0.5)\n.op\n" + OPTS + ".end\n"
)

# ---------------------------------------------------------------- dc_*: device terminal currents
MOS = ".model NM NMOS(Kp=1m Vto=1 Lambda=0.01 IS=1u)\n.model PM PMOS(Kp=1m Vto=-1 Lambda=0.01 IS=1u)\n"
D["dc_mos_op"] = (
    "* Id Ig Is Ib of an NMOS (bulk reverse biased, IS=1u)\nV1 d 0 5\nV2 g 0 2.5\nV3 b 0 -1\nM1 d g s b NM\nR1 s 0 1k\n"
    "B1 o1 0 V=Id(M1)\nB2 o2 0 V=Ig(M1)\nB3 o3 0 V=Is(M1)\nB4 o4 0 V=Ib(M1)\n" + MOS + ".op\n" + OPTS + ".end\n"
)
D["dc_pmos_op"] = (
    "* Id Is Ib of a PMOS\nV1 d 0 -5\nV2 g 0 -2.5\nV3 b 0 1\nM1 d g s b PM\nR1 s 0 1k\n"
    "B1 o1 0 V=Id(M1)\nB3 o3 0 V=Is(M1)\nB4 o4 0 V=Ib(M1)\n" + MOS + ".op\n" + OPTS + ".end\n"
)
D["dc_mos_i"] = (
    "* I(M1) without a terminal letter\nV1 d 0 5\nV2 g 0 2.5\nM1 d g s 0 NM\nR1 s 0 1k\n"
    "B1 o1 0 V=I(M1)\n" + MOS + ".op\n" + OPTS + ".end\n"
)
D["dc_mos_sub"] = (
    "* Id(M1) inside a subcircuit\nV1 d 0 5\nV2 g 0 2.5\nX1 d g o1 cell\n.subckt cell d g o\nM1 d g s 0 NM\nR1 s 0 1k\n"
    "B1 o 0 V=Id(M1)\nR9 o 0 1k\n.ends cell\n" + MOS + ".op\n" + OPTS + ".end\n"
)
D["dc_mos_tran"] = (
    "* Ig/Id of a MOS with overlap capacitances in a transient\nV1 d 0 5\nV2 gin 0 SINE(2.5 1 10k)\nRg gin g 1k\n"
    "M1 d g s 0 NM W=1m L=1u\nR1 s 0 100\nB1 o1 0 V=Id(M1)\nB2 o2 0 V=Ig(M1)\nB3 o3 0 V=Is(M1)\n"
    ".model NM NMOS(Kp=1m Vto=1 Lambda=0.01 Cgso=1n Cgdo=1n)\n.tran 0.2m\n" + OPTS + ".end\n"
)
VD = ".model VD VDMOS(Rg=3 Vto=2 Kp=5 Rd=10m Rs=5m Cgdmax=1n Cgdmin=100p Cgs=2n Cjo=500p Is=1p)\n"
D["dc_vdmos"] = (
    "* Id Ig Is of a VDMOS in a transient\nV1 d 0 5\nV2 gin 0 PULSE(0 5 10u 1u 1u 20u 50u)\nRg gin g 100\n"
    "M1 d g s VD\nR1 s 0 1\nB1 o1 0 V=Id(M1)\nB2 o2 0 V=Ig(M1)\nB3 o3 0 V=Is(M1)\n" + VD + ".tran 100u\n" + OPTS + ".end\n"
)
BJT = ".model QN NPN(IS=1e-15 BF=100 BR=3 VAF=50 CJE=1p CJC=1p TF=1n)\n.model QP PNP(IS=1e-15 BF=80 BR=2 VAF=40)\n"
D["dc_bjt_op"] = (
    "* Ib Ic Ie of an NPN\nV1 c 0 5\nV2 bb 0 0.75\nRb bb b 1k\nQ1 c b e QN\nRe e 0 10\n"
    "B1 o1 0 V=Ib(Q1)\nB2 o2 0 V=Ic(Q1)\nB3 o3 0 V=Ie(Q1)\n" + BJT + ".op\n" + OPTS + ".end\n"
)
D["dc_pnp_op"] = (
    "* Ib Ic Ie of a PNP\nV1 c 0 -5\nV2 bb 0 -0.75\nRb bb b 1k\nQ1 c b e QP\nRe e 0 10\n"
    "B1 o1 0 V=Ib(Q1)\nB2 o2 0 V=Ic(Q1)\nB3 o3 0 V=Ie(Q1)\n" + BJT + ".op\n" + OPTS + ".end\n"
)
D["dc_bjt_i"] = (
    "* I(Q1) without a terminal letter\nV1 c 0 5\nV2 bb 0 0.75\nRb bb b 1k\nQ1 c b e QN\nRe e 0 10\n"
    "B1 o1 0 V=I(Q1)\n" + BJT + ".op\n" + OPTS + ".end\n"
)
D["dc_bjt_tran"] = (
    "* Ib Ic Ie of an NPN with junction capacitances in a transient\nV1 c 0 5\nV2 bb 0 PULSE(0.6 0.8 10n 1n 1n 20n 50n)\n"
    "Rb bb b 1k\nQ1 c b e QN\nRe e 0 10\nB1 o1 0 V=Ib(Q1)\nB2 o2 0 V=Ic(Q1)\nB3 o3 0 V=Ie(Q1)\n" + BJT
    + ".tran 100n\n" + OPTS + ".end\n"
)
D["dc_bjt_loop"] = (
    "* B source feeding back a collector current (Ic in a Newton loop)\nV1 c 0 5\nI1 0 b 10u\nQ1 c b 0 QN\nRb b 0 100k\n"
    "B1 b 0 I=1m*tanh(Ic(Q1)/1m)*0.001\n" + BJT + ".op\n" + OPTS + ".end\n"
)
JF = ".model JN NJF(Vto=-2 Beta=1m Lambda=0.01 Is=1n)\n"
D["dc_jfet_op"] = (
    "* Id Ig Is of an N-JFET (gate forward biased a little)\nV1 d 0 5\nV2 g 0 0.4\nJ1 d g s JN\nR1 s 0 100\n"
    "B1 o1 0 V=Id(J1)\nB2 o2 0 V=Ig(J1)\nB3 o3 0 V=Is(J1)\n" + JF + ".op\n" + OPTS + ".end\n"
)

# ---------------------------------------------------------------- tb_*, ts_*: tables
D["tb_tbl"] = (
    "* tbl() next to table()\nV1 a 0 0\nB1 t1 0 V=tbl(V(a),0,0,1,2,2,2.5)\nB2 t2 0 V=table(V(a),0,0,1,2,2,2.5)\n"
    ".dc V1 -1 3 10m\n" + OPTS + ".end\n"
)
TS = {
    "t1": "table(V(a),2,1.5,1,1,0,0)",
    "t2": "table(V(a),0,0,2,1,1,3)",
    "t3": "table(V(a),0,0,1,1,1,2,2,3)",
    "t4": "table(V(a),1.2,1,2,0.98,1.21,0)",
    "t5": "table(V(a),3,0,0,1,2,2,1,3)",
    "t6": "table(V(a),0,1,2,0,1,2,3,3,2.5,1)",
}
D["ts_dc"] = (
    "* tables with unsorted x points\nV1 a 0 0\n" + "".join(f"B{k} {k} 0 V={e}\n" for k, e in TS.items())
    + ".dc V1 -1 4 5m\n" + OPTS + ".end\n"
)
D["ts_g"] = (
    "* G nc+ nc- table and PSpice TABLE with unsorted x points\nV1 a 0 0\n"
    "G1 0 g1 a 0 table(2,1.5,1,1,0,0)\nR1 g1 0 1\nG2 0 g2 a 0 table(0,0,2,1,1,3)\nR2 g2 0 1\n"
    "G3 0 g3 TABLE {V(a)} = (0,0) (2,1) (1,3)\nR3 g3 0 1\n.dc V1 -1 4 5m\n" + OPTS + ".end\n"
)
D["ts_var"] = (
    "* table with a node-dependent x point\nV1 a 0 0\nV2 c 0 2\nB1 t1 0 V=table(V(a),0,0,V(c),1)\n"
    "B2 t2 0 V=table(V(a),0,0,0.5*V(a)+1,1)\nB3 t3 0 V=table(V(a)-V(c),0,0,V(c),1m)\n.dc V1 -1 4 5m\n" + OPTS + ".end\n"
)

# exact points in an .op (each B reads its own exact V source; Newton ends at f(x) itself)
TE = [
    ("e1", "2", "table(V(a{i}),2,1.5,1,1,0,0)"),
    ("e2", "0", "table(V(a{i}),2,1.5,1,1,0,0)"),
    ("e3", "0", "table(V(a{i}),0,0,0,1,1,2)"),
    ("e4", "1", "table(V(a{i}),0,0,1,1,1,2)"),
    ("e5", "1", "table(V(a{i}),0,0,1,1,1,2,2,3)"),
    ("e6", "2", "table(V(a{i}),0,0,2,1,1,3,3,5)"),
    ("e7", "1.5", "table(V(a{i}),0,0,2,1,1,3,3,5)"),
    ("e8", "2.5", "table(V(a{i}),0,0,2,1,1,3,3,5)"),
    ("e9", "1", "table(V(a{i}),3,0,0,1,2,2,1,3)"),
    ("e10", "0.5", "table(V(a{i}),1,5)"),
    ("e11", "1", "table(V(a{i}),0,0,1,2,1,4,2,6)"),
    ("e12", "0.5", "table(V(a{i}),0,0,0,1,1,2)"),
    ("e13", "0.3", "table(V(a{i}),0,0,0.3,0.1,1,1)"),
    ("e14", "0.7", "table(V(a{i}),0,0,0.7,0.1,0.3,1,1,1)"),
    ("e15", "-1", "table(V(a{i}),0,0,1,1)"),
    ("e16", "0", "table(V(a{i}),0,-0.5,1,1)"),
]
D["ts_edge"] = (
    "* tables at exact points (.op)\n"
    + "".join(f"V{k} a{k} 0 {x}\nB{k} {k} 0 V={e.format(i=k)}\n" for k, x, e in TE)
    + ".op\n" + OPTS + ".end\n"
)
D["ts_t"] = (
    "* unsorted tables of x = time-1 (no Newton involved)\n"
    + "".join(f"B{k} {k} 0 V={e.replace('V(a)', '(time-1)')}\n" for k, e in TS.items())
    + ".tran 0 5 0 5m\n" + OPTS + ".end\n"
)
D["ts_tg"] = D["ts_t"].replace("(no Newton involved)", "(Gear: no output smoothing)").replace(
    OPTS, ".options plotwinsize=0 numdgt=15 method=gear\n"
)

# ---------------------------------------------------------------- mp_*: stray ')' in .model
D["mp_npn"] = (
    "* .model card ending in an unmatched ')'\nV1 c 0 5\nI1 0 b 10u\nQ1 c b 0 QX\n.model QX NPN IS=1e-15\n+ BF=50\n+ RB =100)\n"
    ".op\n" + OPTS + ".end\n"
)
D["mp_npn_ref"] = (
    "* reference: same model without the ')'\nV1 c 0 5\nI1 0 b 10u\nQ1 c b 0 QX\n.model QX NPN IS=1e-15\n+ BF=50\n+ RB =100\n"
    ".op\n" + OPTS + ".end\n"
)
D["mp_d"] = (
    "* ideal-diode .model ending in an unmatched ')'\nV1 a 0 2\nR1 a k 1k\nD1 k 0 DX\n.model DX D Ron=10 Roff=1G Vfwd=0.5)\n"
    ".op\n" + OPTS + ".end\n"
)
D["mp_d_mid"] = (
    "* .model with an unmatched ')' in the middle\nV1 a 0 2\nR1 a k 1k\nD1 k 0 DX\n.model DX D Ron=10) Vfwd=0.5\n"
    ".op\n" + OPTS + ".end\n"
)

# ---------------------------------------------------------------- rs_*: R= with spaces
D["rs_const"] = "* R=1k+ 1k (space after the operator)\nV1 a 0 1\nR1 a 0 R=1k+ 1k\n.op\n" + OPTS + ".end\n"
D["rs_space_eq"] = "* R= 1k+ 1k (space after =)\nV1 a 0 1\nR1 a 0 R= 1k+ 1k\n.op\n" + OPTS + ".end\n"
D["rs_behav"] = "* behavioral R with spaces\nV1 a 0 2\nR1 a 0 R=V(a)*1k+ 1k\n.op\n" + OPTS + ".end\n"
D["rs_behav2"] = "* behavioral R with spaces around the operator\nV1 a 0 2\nR1 a 0 R=V(a)*1k + 1k\n.op\n" + OPTS + ".end\n"
D["rs_tail"] = "* R= expression then a parameter\nV1 a 0 2\nR1 a 0 R=V(a)*1k+ 1k tc=0.01\n.op\n" + OPTS + ".end\n"

# ---------------------------------------------------------------- eg_*: Gain=
D["eg_e"] = "* E n+ n- nc+ nc- Gain=3\nV1 a 0 1\nE1 o 0 a 0 Gain=3\nR1 o 0 1k\n.op\n" + OPTS + ".end\n"
D["eg_g"] = "* G n+ n- nc+ nc- Gain=2m\nV1 a 0 1\nG1 0 o a 0 Gain=2m\nR1 o 0 1k\n.op\n" + OPTS + ".end\n"
D["eg_e_sp"] = "* E ... gain = 3 with spaces\nV1 a 0 1\nE1 o 0 a 0 gain = 3\nR1 o 0 1k\n.op\n" + OPTS + ".end\n"

# ---------------------------------------------------------------- mf_*: quoted meta parameters
D["mf_lc"] = (
    "* L and C with quoted vendor attributes\nV1 a 0 SINE(0 1 10k)\n"
    'L1 a b 10u Ipk=1.8 Rser=0.05 Rpar=900 Cpar=0 mfg="Some Vendor" pn="AB-103"\n'
    'C1 b 0 10u V=6.3 Irms=3 Rser=0.01 Lser=0 mfg="Other" pn="CD-1" type="X7R"\nR1 b 0 10\n.tran 0.2m\n' + OPTS + ".end\n"
)
D["mf_lc_ref"] = (
    "* reference without attributes\nV1 a 0 SINE(0 1 10k)\nL1 a b 10u Rser=0.05 Rpar=900 Cpar=0\n"
    "C1 b 0 10u Rser=0.01 Lser=0\nR1 b 0 10\n.tran 0.2m\n" + OPTS + ".end\n"
)

# ---------------------------------------------------------------- pg_*, tp_*: POLY groups, table pairs
D["pg_e"] = "* POLY(2) with glued node groups\nV1 a 0 1\nV2 b 0 2\nE1 o 0 POLY(2)(a,0)(b,0) 0.5 1 3\nR1 o 0 1k\n.op\n" + OPTS + ".end\n"
D["pg_g"] = "* G POLY(2) with glued groups\nV1 a 0 1\nV2 b 0 2\nG1 0 o POLY(2)(a,0)(b,0) 0 1m 3m 1m\nR1 o 0 1k\n.op\n" + OPTS + ".end\n"
D["tp_b"] = (
    "* B table() with parenthesized pairs\nV1 a 0 0\nB1 o 0 V=TABLE(V(a), (0,0),(1,1),(2,1.5))\nB2 p 0 V=table(V(a),0,0,1,1,2,1.5)\n"
    ".dc V1 -1 3 10m\n" + OPTS + ".end\n"
)

# ---------------------------------------------------------------- nn_*: expression-only nodes
D["nn_v"] = "* B reads a node nothing else connects\nB1 o 0 V=V(zz)+1\nR1 o 0 1k\n.op\n" + OPTS + ".end\n"
D["nn_v2"] = "* B reads a node pair, one end unconnected\nV1 a 0 2\nR1 a 0 1k\nB1 o 0 V=V(a,zz)+1\nR2 o 0 1k\n.op\n" + OPTS + ".end\n"
D["nn_sub"] = (
    "* expression-only node inside a subcircuit\nV1 a 0 2\nX1 a o cell\n.subckt cell i o\nB1 o 0 V=V(i)+V(zz)\n.ends cell\n"
    "R1 o 0 1k\n.op\n" + OPTS + ".end\n"
)

# ---------------------------------------------------------------- ar_*: arities
AR = {
    "idt3": "idt(V(a),0.1,V(r)>0.5)",
    "sdt3": "sdt(V(a),0.1,V(r)>0.5)",
    "idt2": "idt(V(a),0.1)",
    "delay3": "delay(V(a),0.1m,1m)",
    "absdelay2": "absdelay(V(a),0.1m)",
    "absdelay3": "absdelay(V(a),0.1m,1m)",
    "idt4": "idt(V(a),0,0,0)",
}
for k, e in AR.items():
    D[f"ar_{k}"] = (
        f"* {e}\nV1 a 0 SINE(0 1 1k)\nV2 r 0 PULSE(0 1 0.5m 1u 1u 0.1m 1m)\nB1 o 0 V={e}\nR1 o 0 1k\n.tran 2m\n"
        + OPTS + ".end\n"
    )

# ---------------------------------------------------------------- qt_*, ss_*
D["qt_temp"] = "* single quotes inside a B-source expression\nB1 o 0 I=((16u/50)*'temp')+33u\nR1 o 0 1k\n.temp 50\n.op\n" + OPTS + ".end\n"
D["qt_expr"] = "* single-quoted sub-expression\nV1 a 0 2\nB1 o 0 V=1+'V(a)*2'\nR1 o 0 1k\n.op\n" + OPTS + ".end\n"
D["ss_c"] = (
    "* capacitor value with softstart()\nI1 0 x 1u\nC1 x 0 {100p*softstart(.1,1)}\nR1 x 0 1G\n.tran 2m\n" + OPTS + ".end\n"
)
D["ss_param"] = "* softstart() in .param\n.param p=softstart(.1,1)\nV1 a 0 1\nR1 a 0 1k\n.op\n.meas op m param p\n.end\n"


# ---------------------------------------------------------------- round 3
# malformed numbers in element values and table points
for k, v in {"dd": "3..01k", "ddd": "1.2.3", "ver": "4.6.1", "dot2": "2.5.k"}.items():
    D[f"nm_{k}"] = f"* resistor value {v}\nV1 a 0 1\nR1 a 0 {v}\n.op\n" + OPTS + ".end\n"
D["nm_tab"] = (
    "* table point -.0.4\nV1 a 0 -0.45\nB1 o 0 V=table(V(a),-1,3,-.0.4,2,0,1)\nR1 o 0 1k\n.op\n" + OPTS + ".end\n"
)
# unbalanced parentheses in parameters and braces
D["up_param"] = (
    "* .param with a missing closing parenthesis\n.param p=if(1>0,2,if(1<0,3,4)\nV1 a 0 {p}\nR1 a 0 1k\n.op\n"
    + OPTS + ".end\n"
)
D["up_param2"] = (
    "* .param with a missing parenthesis inside braces\n.param q=20\n.param g={1m/Pwr(10,(q/20)}\nV1 a 0 {g}\nR1 a 0 1k\n.op\n"
    + OPTS + ".end\n"
)
D["up_inst"] = "* instance value with a missing parenthesis\nV1 a 0 {2*(1+1}\nR1 a 0 1k\n.op\n" + OPTS + ".end\n"
D["up_b"] = "* B source with a missing parenthesis\nV1 a 0 1\nB1 o 0 V=2*(V(a)+1\nR1 o 0 1k\n.op\n" + OPTS + ".end\n"
# softstart()
D["ss_params"] = (
    "* softstart() values in .param\n.param p1=softstart(.1,1) p2=softstart(.5,2) p3=softstart(3,7) p4=softstart(0,0)\n"
    "V1 a 0 {p1}\nV2 b 0 {p2}\nV3 c 0 {p3}\nV4 d 0 {p4}\nR1 a 0 1k\nR2 b 0 1k\nR3 c 0 1k\nR4 d 0 1k\n.op\n" + OPTS + ".end\n"
)
D["ss_tran"] = (
    "* softstart() as a source value in a transient\n.param p2=softstart(.5,2)\nV1 a 0 {p2}\nR1 a 0 1k\n"
    "B1 o 0 V=softstart(.1,1)\nR2 o 0 1k\n.tran 2m\n" + OPTS + ".end\n"
)
D["ss_cap"] = (
    "* capacitor value with softstart(), charged from 0\nI1 0 x 1u\nC1 x 0 {100p*softstart(.1,1)}\nR1 x 0 1G\n.tran 2m uic\n"
    + OPTS + ".end\n"
)
# tables whose x points are time-dependent (Gear, bitwise) and node-dependent
D["ts_varg"] = (
    "* table with time-dependent x points (Gear)\nB1 t1 0 V=table(time-1,0,0,0.5*(time-1)+1,1)\n"
    "B2 t2 0 V=table(time-1,0,0,2-time,1,3,2)\n.tran 0 4 0 4m\n.options plotwinsize=0 numdgt=15 method=gear\n.end\n"
)
D["ts_varn"] = (
    "* table with node-dependent x points in a loop\nV1 a 0 SINE(0 2 1k)\nV2 c 0 1.5\nR1 a x 1k\n"
    "B1 x 0 I=table(V(x),0,0,V(c),1m,3,1.2m)\nB2 y 0 I=Table((V(c)-V(x)), 0, 0, V(c), 10e-6)\nR2 y 0 10k\n.tran 2m\n"
    + OPTS + ".end\n"
)


for name, title, aa, bb in [
    ("ss_grid", "", [-1, -0.5, 0, 0.1, 0.5, 0.9, 1, 1.5, 2, 2.5, 3.2, 10], [0, 1, 2, 7, -1]),
    ("ss_grid2", " second", [0.1, 0.9, 1.0001, 1.2, -3], [-5, -2, -1, -0.5, 0.3, 0.5, 0.99, 1.5, 3]),
]:
    pars = [f".param s{k}=softstart({a},{b})" for k, (a, b) in enumerate((a, b) for a in aa for b in bb)]
    meas = [f".meas op m{k} param s{k}" for k in range(len(pars))]
    D[name] = "\n".join(
        [f"* softstart(a,b){title} grid in .param (values via .meas param)"] + pars
        + ["V1 a 0 1", "R1 a 0 1k", ".op"] + meas + [".end", ""]
    )
D["nm_gtab"] = (
    "* G table point -.0.4 (5-node form)\nV1 a 0 -0.45\nG1 0 o a 0 table(-1,3,-.0.4,2,0,1)\nR1 o 0 1\n.op\n" + OPTS + ".end\n"
)
SWT = "V1 c 0 PWL(0 -0.2 1m 0.2 2m -0.2)\nV2 a 0 1\nR1 a o 1k\nS1 o 0 c 0 SWX\n.tran 2m\n" + OPTS
for k, vh in {"dd": "-.0.01", "zero": "0", "neg": "-0.01"}.items():
    D[f"nm_model_{k}"] = f"* switch model Vh={vh}\n" + SWT + f".model SWX SW(Ron=1 Roff=1Meg Vt=0 Vh={vh})\n.end\n"
D["ue_top"] = "* I() of an element that does not exist\nV1 a 0 1\nR1 a 0 1k\nB1 o 0 V=I(Vnone)+1\nR2 o 0 1k\n.op\n" + OPTS + ".end\n"
D["ue_sub"] = (
    "* I() of an element that does not exist, inside a subcircuit\nV1 a 0 1\nX1 a o cell\n.subckt cell i o\nR1 i 0 1k\n"
    "B1 o 0 I=-(I(Gnone)+I(R1))\n.ends cell\nR2 o 0 1k\n.op\n" + OPTS + ".end\n"
)
D["ts_fma"] = (
    "* constant tables with irregular points (interpolation rounding; Gear)\n"
    "B1 t1 0 V=table(time-1,-0.3,0.17,0.71,1.93,1.37,-0.77,2.93,3.31)\n"
    "B2 t2 0 V=table(time*0.37-0.1,0,0.13,0.7,1.91,1.3,-0.77,1.9,3.3)\n"
    ".tran 0 5 0 2m\n.options plotwinsize=0 numdgt=15 method=gear\n.end\n"
)


# ------------------------------------------------- tq_*: table() in parameter context
# Constant tables folded by the front end (`.param` and `{}` instance values). Dyadic points and
# arguments (exact in any decimal parser); the slopes are inexact. tq_param hands the values
# over as they are (15-digit text): sorted vs as-written points. tq_ulp hands over
# `(table(...) - c) * 2^P` with `c` the value to 8 digits and `2^P` its ulp, computed inside the
# parameter (exact doubles: Sterbenz, powers of two), i.e. an integer number of ulps that
# survives the 15 digits: fma vs two roundings, bitwise.
TQ_TABLES = (
    "-0.3125,0.171875,0.6875,1.9375,1.375,-0.765625,2.9375,3.3125",
    "2,20,1,10,3,40",
    "0.6875,1.9375,-0.3125,0.171875,2.9375,3.3125,1.375,-0.765625",
    "2.9375,3.3125,1.375,-0.765625,0.6875,1.9375,-0.3125,0.171875",
)


def _tq_cases() -> list[tuple[str, str]]:
    ts, tu1, tu2, tu3 = TQ_TABLES
    xs = [repr(-0.40625 + k * 0.142578125) for k in range(24)] + ["0.6875", "1.375"]
    cases = [(x, ts) for x in xs]
    cases += [(x, tu1) for x in ("0.5", "1", "1.5", "2", "2.25", "2.5", "2.75", "3", "3.5")]
    xu = [repr(-0.5 + k * 0.29296875) for k in range(12)]
    return cases + [(x, tu2) for x in xu] + [(x, tu3) for x in xu]


def _tq_written(x: float, pts: list[float]) -> float:
    """Approximate table value (points as written, two roundings): only for the offset `c`."""
    p = list(zip(pts[::2], pts[1::2]))
    if x < p[0][0]:
        return p[0][1]
    if x > p[-1][0]:
        return p[-1][1]
    for (x0, y0), (x1, y1) in zip(p, p[1:]):
        if x <= x1:
            return y0 if x == x0 else y0 + (x - x0) * ((y1 - y0) / (x1 - x0))
    return p[-1][1]


def _tq(ulp: bool) -> str:
    import math

    what = "in ulps of an 8-digit offset" if ulp else "sorted/unsorted points"
    s = f"* table() with constant arguments in .param and {{}} ({what})\n"
    for k, (x, pts) in enumerate(_tq_cases()):
        e = f"table({x},{pts})"
        v = _tq_written(float(x), [float(t) for t in pts.split(",")])
        if ulp and abs(v) >= 0.01:
            c = float(f"{v:.8g}")
            p = 53 - math.frexp(c)[1]
            f = ""
            while p > 0:
                f += f"*{2 ** min(p, 30)}"
                p -= min(p, 30)
            e = f"({e}{-c:+.8g}){f}"
        if k % 2:
            s += f".param q{k}={e}\nV{k} n{k} 0 {{q{k}}}\n"
        else:
            s += f"V{k} n{k} 0 {{{e}}}\n"
        s += f"R{k} n{k} 0 1k\n"
    return s + ".tran 0 1u 0 1u\n" + OPTS + ".end\n"


D["tq_param"] = _tq(False)
D["tq_ulp"] = _tq(True)


def _tq_edge() -> str:
    """Breakpoints: x equal to a point (first, interior, last) of tables whose segment ends are
    inexact under interpolation, monotone and not; in ulps as tq_ulp. B sources: the run-time
    `table()` at the first point of a non-monotone table (x from DC sources)."""
    import math

    tabs = (
        "0.1,0.3,0.7,0.11,1.3,0.9,1.9,0.17",
        "1.3,0.9,0.1,0.3,1.9,0.17,0.7,0.11",
        "0.7,0.11,1.9,0.17,0.1,0.3,1.3,0.9",
        "2,20,1,10,3,40",
    )
    s = "* table() in .param and {}: x on a point of the table (in ulps); B-source table() at x_1\n"
    k = 0
    for pts in tabs:
        xs = pts.split(",")[::2]
        f = [float(t) for t in xs]
        mids = [repr((a + b) / 2) for a, b in zip(sorted(f), sorted(f)[1:])]
        for x in xs + mids:
            v = _tq_written(float(x), [float(t) for t in pts.split(",")])
            c = float(f"{v:.8g}")
            sh = 53 - math.frexp(c)[1]
            m = ""
            while sh > 0:
                m += f"*{2 ** min(sh, 30)}"
                sh -= min(sh, 30)
            e = f"(table({x},{pts}){-c:+.8g}){m}"
            if k % 2:
                s += f".param q{k}={e}\nV{k} n{k} 0 {{q{k}}}\n"
            else:
                s += f"V{k} n{k} 0 {{{e}}}\n"
            s += f"R{k} n{k} 0 1k\n"
            k += 1
    for j, x in enumerate(("2", "1", "3", "2.5", "1.5")):
        s += f"VC{j} c{j} 0 {x}\nRC{j} c{j} 0 1k\nB{j} b{j} 0 V=table(V(c{j}),2,20,1,10,3,40)\n"
    return s + ".tran 0 1u 0 1u\n" + OPTS + ".end\n"


D["tq_edge"] = _tq_edge()


# ------------------------------------------------ cp_*: `^` as power vs XOR
# LTspice reads `^` as XOR (truth x > 0.5) in `.param`, `.func` bodies, B sources, TABLE inputs,
# LAPLACE inputs and `.meas`, but as power (`**`) in the text of an E/G `VALUE=` expression and
# in every Laplace transfer function H(s) (laptop probes, LTspice 17.2.4 for MacOS). cp_laplace
# runs .tran: in .op LTspice passes a PSpice-form `LAPLACE {in} = {H}` through with gain 1.
D["cp_value"] = (
    "* caret: power in E/G VALUE, XOR elsewhere\n"
    ".lib cp_pslib.lib\n"
    ".func f3(x) {x^3}\n.func g(x) {x+1}\n.param pp=2 p1=2^3\n"
    "V1 in 0 1\n"
    "E1 a 0 VALUE={2^3}\nR1 a 0 1k\n"
    "E2 b 0 VALUE={1+2^3}\nR2 b 0 1k\n"
    "G3 0 c VALUE={0.001*(V(in)+1)^2}\nR3 c 0 1k\n"
    "E4 d 0 VALUE={f3(2)}\nR4 d 0 1k\n"
    "E5 e 0 VALUE = { g(2^3) }\nR5 e 0 1k\n"
    "E6 f 0 VALUE={2^3^2}\nR6 f 0 1k\n"
    "E7 g 0 VALUE={-2^2}\nR7 g 0 1k\n"
    "E8 h 0 VALUE={2*3^2}\nR8 h 0 1k\n"
    "E9 i 0 VALUE={0.4^0.6}\nR9 i 0 1k\n"
    "E10 j 0 VALUE={pp^3}\nR10 j 0 1k\n"
    "E11 k 0 VALUE={p1}\nR11 k 0 1k\n"
    "B12 l 0 V=2^3\nR12 l 0 1k\n"
    "E13 m 0 TABLE {2^3} = (0,0) (10,10)\nR13 m 0 1k\n"
    "X14 n cpsub\n"
    "E15 o 0 VALUE={if(1,2^3,0)}\nR15 o 0 1k\n"
    "X16 p CPPS\n"
    "B17 q 0 V=0.4^0.6\nR17 q 0 1k\n"
    ".subckt cpsub o\nE1 o 0 VALUE={3^2}\nR1 o 0 1k\n.ends\n"
    ".op\n" + OPTS + ".end\n"
)
FILES["cp_pslib.lib"] = (
    "* PSpice Model Editor - Version 16.2.0\n"
    ".SUBCKT CPPS out PARAMS: K=2\nE1 out 0 VALUE={K^3}\nR1 out 0 1k\n.ENDS\n"
)
D["cp_laplace"] = (
    "* caret: power in Laplace H(s), XOR in the LAPLACE input\n"
    "V1 in 0 1\n"
    "E1 a 0 LAPLACE {V(in)*2^3} = {1/(1+s*1e-12)}\nR1 a 0 1k\n"
    "E2 b 0 in 0 laplace=2^3/(1+s*1e-12)\nR2 b 0 1k\n"
    "E3 c 0 LAPLACE {V(in)} = {1/(1+s*1e-12)^2}\nR3 c 0 1k\n"
    "G4 0 d LAPLACE {V(in)} = {0.001*2^3/(1+s*1e-12)}\nR4 d 0 1k\n"
    "E5 e 0 in 0 laplace=2*3^2/(1+s*1e-12)\nR5 e 0 1k\n"
    "E6 f 0 in 0 laplace=-2^2/(1+s*1e-12)\nR6 f 0 1k\n"
    "E7 g 0 in 0 laplace=(1+2^3)/(1+s*1e-12)\nR7 g 0 1k\n"
    "E8 h 0 in 0 laplace=(0.4^0.6)/(1+s*1e-12)\nR8 h 0 1k\n"
    ".tran 1u\n" + OPTS + ".end\n"
)


# rp_*: B-source Rpar fed past the 1e200 run-time cap by a saturated source
# (LTspice 17.2.4): rp_div0 `I=x/0` into Rpar (in LTspice Rpar is a plain, never
# saturated resistor), rp_div0_sep the same with a separate resistor, rp_sat2 two 1e200 currents
# into one Rpar.
D["rp_div0"] = '* probe (double raw): B-source division by zero mid-run into a leaf sub-block (reduced)\nVen en 0 PWL(0 0 1u 0 1.1u 1)\nVbx bx 0 0\nB11 0 n19 I=1m*V(en)/V(bx)/0.9 Rpar=1k\nS14 n20 n19 bx 0 Y1\nS13 n22 n20 0 bx Y2\nB1 0 n22 I=1m*V(en)/0.6 Rpar=1k\nA15 n20 0 0 0 0 0 n23 0 SCHMITT Vt=.91 Vh=25m Trise=100n\nVin in 0 SIN(0 1 1Meg)\nR1 in out 1k\nC1 out 0 1n\nR2 n23 0 1k\n.model Y1 SW(Ron=1 Roff=1G Vt=12.5 Vh=-.1)\n.model Y2 SW(Ron=1 Roff=1G Vt=-12.5 Vh=-.1)\n.options plotwinsize=0 numdgt=15\n.tran 3u\n.end\n'
D["rp_div0_sep"] = '* probe (a separate 1k instead of Rpar): B-source division by zero mid-run into a leaf sub-block (reduced)\nVen en 0 PWL(0 0 1u 0 1.1u 1)\nVbx bx 0 0\nB11 0 n19 I=1m*V(en)/V(bx)/0.9\nR19 n19 0 1k\nS14 n20 n19 bx 0 Y1\nS13 n22 n20 0 bx Y2\nB1 0 n22 I=1m*V(en)/0.6 Rpar=1k\nA15 n20 0 0 0 0 0 n23 0 SCHMITT Vt=.91 Vh=25m Trise=100n\nVin in 0 SIN(0 1 1Meg)\nR1 in out 1k\nC1 out 0 1n\nR2 n23 0 1k\n.model Y1 SW(Ron=1 Roff=1G Vt=12.5 Vh=-.1)\n.model Y2 SW(Ron=1 Roff=1G Vt=-12.5 Vh=-.1)\n.options plotwinsize=0 numdgt=15\n.tran 3u\n.end\n'
D["rp_sat2"] = '* probe: saturated B current vs Rpar\nVen en 0 PWL(0 0 1u 0 1.1u 1)\nB1 0 n I=1e200*V(en) Rpar=1k\nB2 0 n I=1e200*V(en)\n.options plotwinsize=0 numdgt=15\n.tran 2u\n.end\n'

# rp_iref*: I(B) of a B source with Rpar read by another expression includes the resistor's
# current (LTspice 17.2.4): rp_iref plain and
# NoJacob, rp_iref_x the vendor reference pattern in a subcircuit (supply pin draws I(Bref)).
D["rp_iref"] = "* follow-up probe rp_iref: I(B) of a B current source with Rpar=, read by another B\n* source's expression, includes the parallel resistor's current like the I(B) output column\n* (B2 copies it into the ideal supply Vs: I(Vs) shows the value read)\nVs s 0 5\nB1 0 r I=2 Rpar=1\nR1 r 0 1k\nB2 s 0 I=I(B1)\nVn n 0 1\nB3 n 0 I=1m NoJacob Rpar=1k\nB4 s3 0 I=I(B3)\nVs3 s3 0 5\n.options plotwinsize=0 numdgt=15\n.tran 2u\n.end\n"
D["rp_iref_x"] = '* follow-up probe rp_iref_x: a reference made of a B current source with Rpar= inside a\n* subcircuit, its supply pin drawing I(Bref) (vendor-model pattern); port currents Ix(U1:p)\nVin in 0 PWL(0 0 1u 5)\nR2 ref 0 200k\nXU1 in ref 0 refx\n.subckt refx 1 2 7\nBref 7 2 I=if(V(1,7)>2.4,2.4,V(1,7)) Rpar=1\nB8 1 7 I=I(Bref)\nC8 1 7 10p\n.ends refx\n.options plotwinsize=0 numdgt=15\n.tran 2u\n.end\n'

def main() -> None:
    # Overwrite only the decks generated here, never other files in the folder.
    # A deck dropped from D is deleted by hand.
    for k, v in D.items():
        (OUT / f"{k}.net").write_text(v)
    for k, v in FILES.items():
        (OUT / k).write_text(v)
    print(f"{len(D)} decks")


if __name__ == "__main__":
    main()
