#!/usr/bin/env python3
"""Write the front-end fix probe decks into tests/decks/front/fe/: one deck per
question, so a construct LTspice rejects fails only its own deck. All content is synthetic.

  python3 tests/decks/front/make_fe.py
  remote.sh 'python3 scripts/ltspice_capture.py tests/decks/front/fe tests/fixtures/ltspice/front/fe'
  remote.sh --pull tests/fixtures/ltspice/front/fe

Groups:
- an_*: several analysis cards in one deck (order, duplicates, .step);
- enc_*: LTspice binary (`<Binary File>`) and Cadence-encrypted library files (fake payloads);
- mn_*: model names that read as numbers (D S W M Q J) and models on R/C/L;
- pr_*: `.print` / `.plot`;
- dl_*: PSpice `$` comments (position, whitespace, inside expressions, in a library);
- np_*: PSpice node pairs `(n+,n-)` in E/G (linear and POLY) and elsewhere;
- gt_*: `G/E ... nc+ nc- table(...)` forms.
"""
import random
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE / "fe"

D: dict[str, str] = {}
FILES: dict[str, bytes] = {}

# ---------------------------------------------------------------- an_*: analysis cards
AN_CKT = "V1 a 0 SINE(0 1 1k) AC 1\nR1 a b 1k\nC1 b 0 100n\n"
AN_MEAS = (
    ".meas tran vmax MAX V(a)\n.meas tran tend MAX time\n"
    ".meas ac gmax MAX mag(V(b))\n.meas dc vdc FIND V(b) AT=1\n"
    ".meas op vop FIND V(b)\n"
)
CARDS = {
    "op": ".op",
    "tran": ".tran 2m",
    "tran1": ".tran 1m",
    "ac": ".ac dec 5 1 1k",
    "ac2": ".ac dec 5 1 10k",
    "dc": ".dc V1 0 1 0.5",
    "tf": ".tf V(b) V1",
    "noise": ".noise V(b) V1 dec 5 1 1k",
}
AN = [
    ("op", "tran"), ("tran", "op"), ("op", "ac"), ("ac", "op"), ("tran", "ac"), ("ac", "tran"),
    ("tran", "dc"), ("dc", "tran"), ("op", "dc"), ("dc", "op"), ("tran1", "tran"), ("tran", "tran1"),
    ("op", "op"), ("ac", "ac2"), ("tf", "tran"), ("tran", "tf"), ("noise", "tran"), ("tran", "noise"),
    ("op", "tf"), ("tf", "op"), ("ac", "dc"), ("dc", "ac"), ("op", "ac", "tran"), ("tran", "ac", "op"),
    ("op", "tran", "op"), ("tran", "op", "tran1"), ("op", "noise"), ("noise", "op"),
]
for seq in AN:
    name = "an_" + "_".join(seq)
    D[name] = f"* {' + '.join(seq)}\n" + AN_CKT + "".join(CARDS[s] + "\n" for s in seq) + AN_MEAS + ".end\n"
D["an_op_tran_step"] = (
    "* .step with .op + .tran\nV1 a 0 SINE(0 1 1k)\nR1 a b {rr}\nC1 b 0 100n\n.step param rr list 1k 2k\n"
    ".op\n.tran 2m\n" + AN_MEAS + ".end\n"
)
D["an_op_only"] = "* .op only\n" + AN_CKT + ".op\n" + AN_MEAS + ".end\n"
D["an_tran_only"] = "* .tran only\n" + AN_CKT + ".tran 2m\n" + AN_MEAS + ".end\n"
D["an_op_tran_ic"] = (
    "* .op + .tran uic with .ic\n" + AN_CKT + ".ic V(b)=0.5\n.op\n.tran 2m uic\n" + AN_MEAS + ".end\n"
)
FILES["an_inc.lib"] = b"* analysis card in an included file\n.tran 2m\n"
D["an_op_inctran"] = "* .op in the deck, .tran in an include\n" + AN_CKT + ".op\n.include an_inc.lib\n" + AN_MEAS + ".end\n"
for k, cards in {"an_e2e_op_tran": ".op\n.tran 2m", "an_e2e_tran": ".tran 2m", "an_e2e_tran_op": ".tran 2m\n.op"}.items():
    D[k] = (
        f"* {k}: every point kept for an end-to-end comparison\nV1 a 0 SINE(0 1 1k)\nR1 a b 1k\nC1 b 0 100n\n"
        + cards + "\n.options plotwinsize=0\n.meas tran vmax MAX V(a)\n.meas tran bavg AVG V(b)\n"
        ".meas tran bmax MAX V(b)\n.end\n"
    )
D["an_user_repro"] ="* user repro\nV1 a 0 SINE(0 1 1k)\nR1 a 0 1k\n.op\n.tran 2m\n.meas tran vmax MAX V(a)\n.end\n"

# ---------------------------------------------------------------- enc_*: encrypted files
rng = random.Random(20261008)
fake = bytes(rng.randrange(256) for _ in range(512))
FILES["enc_bin.sub"] = b"\r\n<Binary File>\r\n\r\n\x1a" + fake
D["enc_bin"] = "* LTspice binary model file (fake payload)\nV1 a 0 1\nR1 a 0 1k\n.lib enc_bin.sub\n.op\n.meas op x FIND V(a)\n.end\n"
FILES["enc_cdn.lib"] = (
    b"* PSpice library with a Cadence-encrypted subcircuit (fake payload)\n"
    b".subckt encsub a b\n$CDNENCSTART_ADV2\n4f1a7c2e9b0d3a6f5e8c1b4d7a0f3e6c\n9b2d5f8a1c4e7b0d3f6a9c2e5b8d1f4a\n"
    b"$CDNENCFINISH_ADV2\n.ends encsub\n"
    b"$CDNENCSTART_ADV2\n1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d\n$CDNENCFINISH_ADV2\n"
    b".subckt plain a b\nR1 a b 2k\n.ends plain\n"
)
D["enc_cdn_use"] = "* uses the encrypted subckt\nV1 a 0 1\nX1 a 0 encsub\nR1 a 0 1k\n.lib enc_cdn.lib\n.op\n.meas op x FIND I(V1)\n.end\n"
D["enc_cdn_plain"] = "* uses only the plain subckt of a file with encrypted blocks\nV1 a 0 1\nX1 a 0 plain\n.lib enc_cdn.lib\n.op\n.meas op x FIND I(V1)\n.end\n"

# ---------------------------------------------------------------- mn_*: numeric model names
OPM = ".op\n.meas op x FIND I(V1)\n"
D["mn_d"] = "* D with a numeric-looking model name\nV1 a 0 0.6\nD1 a 0 300pA\n.model 300pA D(Is=1e-14)\n" + OPM + ".end\n"
D["mn_d_area"] = "* D numeric model name and area\nV1 a 0 0.6\nD1 a 0 300pA 2\n.model 300pA D(Is=1e-14)\n" + OPM + ".end\n"
D["mn_d_undef"] = "* D numeric model name, not defined\nV1 a 0 0.6\nD1 a 0 300pA\n" + OPM + ".end\n"
D["mn_d_ideal"] = (
    "* ideal-diode model with a numeric name (ADI style)\nV1 a 0 5\nR1 a b 1k\nD1 b 0 6.5uA\n"
    ".model 6.5uA D(Ron=30K Vfwd=1 epsilon=1 Ilimit=6.5u)\n" + OPM + ".end\n"
)
D["mn_s"] = (
    "* S numeric model name\nV1 a 0 1\nVc c 0 1\nR1 a b 1k\nS1 b 0 c 0 1k\n.model 1k SW(Ron=10 Roff=1Meg Vt=0.5)\n"
    + OPM + ".end\n"
)
D["mn_w"] = (
    "* W numeric model name\nV1 a 0 1\nVc c 0 0\nIc 0 c 2m\nRc c 0 1\nR1 a b 1k\nW1 b 0 Vc 5\n"
    ".model 5 CSW(Ron=10 Roff=1Meg It=1m)\n" + OPM + ".end\n"
)
D["mn_m_vd3"] = "* VDMOS 3 nodes, numeric name\nV1 d 0 1\nVg g 0 0\nM1 d g 0 3V\n.model 3V VDMOS(Kp=200m Vto=-3)\n" + OPM + ".end\n"
D["mn_m_vd4"] = "* VDMOS 4 nodes, numeric name\nV1 d 0 1\nVg g 0 0\nM1 d g 0 0 3V\n.model 3V VDMOS(Kp=200m Vto=-3)\n" + OPM + ".end\n"
D["mn_m_nmos"] = "* NMOS numeric name\nV1 d 0 2\nVg g 0 2\nM1 d g 0 0 1u\n.model 1u NMOS(Kp=1m Vto=1)\n" + OPM + ".end\n"
QB = "V1 c 0 2\nVb b 0 0.65\n"
D["mn_q"] = "* Q numeric name\n" + QB + "Q1 c b 0 100\n.model 100 NPN(BF=50 Is=1e-15)\n" + OPM + ".end\n"
D["mn_q_area"] = "* Q numeric name + area\n" + QB + "Q1 c b 0 100 2\n.model 100 NPN(BF=50 Is=1e-15)\n" + OPM + ".end\n"
D["mn_q_both"] = (
    "* Q: tokens 4 and 5 both model names (numeric)\n" + QB
    + "Q1 c b 0 100 2\n.model 100 NPN(BF=50 Is=1e-15)\n.model 2 NPN(BF=200 Is=3e-15)\n" + OPM + ".end\n"
)
D["mn_q_names"] = (
    "* Q: tokens 4 and 5 both model names\n" + QB
    + "Q1 c b 0 qa qb\n.model qa NPN(BF=50 Is=1e-15)\n.model qb NPN(BF=200 Is=3e-15)\n" + OPM + ".end\n"
)
D["mn_m_names"] = (
    "* M: tokens 4 and 5 both model names (VDMOS)\nV1 d 0 1\nVg g 0 0\nM1 d g 0 ma mb\n"
    ".model ma VDMOS(Kp=200m Vto=-3)\n.model mb VDMOS(Kp=50m Vto=-2)\n" + OPM + ".end\n"
)
D["mn_j"] = "* J numeric name\nV1 d 0 2\nJ1 d 0 0 5m\n.model 5m NJF(Beta=1m Vto=-2)\n" + OPM + ".end\n"
D["mn_r"] = "* R value that is also a model name\nV1 a 0 1\nR1 a 0 1k\n.model 1k RES(R=3)\n" + OPM + ".end\n"
D["mn_r_model"] = "* PSpice R model value\nV1 a 0 1\nR1 a 0 RM 2k\n.model RM RES(R=3)\n" + OPM + ".end\n"
D["mn_c_model"] = (
    "* PSpice C model value\nV1 a 0 PULSE(0 1 0 1u)\nR1 a b 1k\nC1 b 0 CM 1n\n.model CM CAP(C=2)\n"
    ".tran 5u\n.meas tran x FIND V(b) AT=1u\n.end\n"
)
D["mn_l_model"] = (
    "* PSpice L model value\nV1 a 0 PULSE(0 1 0 1n)\nR1 a b 1k\nL1 b 0 LM 1m\n.model LM IND(L=2)\n"
    ".tran 5u\n.meas tran x FIND I(L1) AT=1u\n.end\n"
)
for k, (model, extra) in {
    "mn_r_tabs": ("RES(T_ABS=-273.15)", ""),
    "mn_r_tc": ("RES(TC1=0.01)", ""),
    "mn_r_tabs_tc": ("RES(TC1=0.01 T_ABS=50)", ""),
    "mn_r_rtc": ("RES(R=2 TC1=0.01)", ""),
    "mn_r_temp_tc": ("RES(TC1=0.01)", ".temp 50\n"),
    "mn_r_temp": ("RES(R=3)", ".temp 50\n"),
    "mn_r_type_r": ("R(R=3)", ""),
    "mn_r_inst_tc": ("RES(R=3)", "", ),
    "mn_r_frac": ("RES(R=0.3)", ""),
}.items():
    inst = "R1 a 0 RM 2k tc=0.01" if k == "mn_r_inst_tc" else "R1 a 0 RM 1.1k" if k == "mn_r_frac" else "R1 a 0 RM 2k"
    D[k] = f"* R with .model RM {model}\nV1 a 0 1\n{inst}\n.model RM {model}\n{extra}" + OPM + ".end\n"
D["mn_r_noval"] = "* R with only a model name\nV1 a 0 1\nR1 a 0 RM\n.model RM RES(R=3)\n" + OPM + ".end\n"
D["mn_c_model3"] = (
    "* PSpice C model value, transient\nV1 a 0 PULSE(0 1 0 1n 1n 1 2)\nR1 a b 1k\nC1 b 0 CM 1n\n.model CM CAP(C=2)\n"
    ".tran 3u\n.meas tran x FIND V(b) AT=1u\n.end\n"
)
D["mn_d_kv"] = "* D numeric model name followed by area=\nV1 a 0 0.6\nD1 a 0 1e3 area=2\n.model 1e3 D(Is=1e-14)\n" + OPM + ".end\n"

# ---------------------------------------------------------------- pr_*: .print / .plot
PRC = "V1 a 0 SINE(0 1 1k)\nR1 a 0 1k\n"
D["pr_print"] = "* .print tran\n" + PRC + ".tran 2m\n.print tran V(a) I(R1)\n.meas tran vmax MAX V(a)\n.end\n"
D["pr_print_bare"] = "* .print without analysis\n" + PRC + ".tran 2m\n.print V(a)\n.meas tran vmax MAX V(a)\n.end\n"
D["pr_print_bad"] = "* .print with garbage\n" + PRC + ".tran 2m\n.print tran ((( $$ V(nonode)\n.meas tran vmax MAX V(a)\n.end\n"
D["pr_plot"] = "* .plot\n" + PRC + ".tran 2m\n.plot tran V(a)\n.meas tran vmax MAX V(a)\n.end\n"
D["pr_print_op"] = "* .print with .op\n" + PRC.replace("SINE(0 1 1k)", "1") + ".op\n.print op V(a)\n.meas op x FIND I(V1)\n.end\n"

# ---------------------------------------------------------------- dl_*: $ comments
DLB = "V1 a 0 1\n"
DLM = ".op\n.meas op x FIND I(V1)\n"
D["dl_alone"] = "* $ alone and $ comment lines\n" + DLB + "$\n$ R2 a 0 1\nR1 a 0 1k\n" + DLM + ".end\n"
D["dl_inline_sp"] = "* inline $ after a space\n" + DLB + "R1 a 0 1k $ 2k\n" + DLM + ".end\n"
D["dl_inline_sp2"] = "* inline $ after a space, words\n" + DLB + "R1 a 0 1k $ this is a comment\n" + DLM + ".end\n"
D["dl_inline_tab"] = "* inline $ after a tab\n" + DLB + "R1 a 0 1k\t$ comment\n" + DLM + ".end\n"
D["dl_inline_nosp"] = "* $ directly after the value\n" + DLB + "R1 a 0 1k$2k\n" + DLM + ".end\n"
D["dl_inline_nosp2"] = "* $ directly after a node\n" + DLB + "R1 a 0$x 1k\nR2 0$x 0 1k\n" + DLM + ".end\n"
D["dl_node"] = "* $ inside node names\n" + DLB + "R1 a n$1 1k\nR2 n$1 0 1k\n" + DLM + ".end\n"
D["dl_node_sp"] = "* $ as its own token between nodes\n" + DLB + "R1 a $ 0 1k\n" + DLM + ".end\n"
D["dl_param"] = "* $ after a .param\n.param x=1k $ y=2k\n" + DLB + "R1 a 0 {x}\n" + DLM + ".end\n"
D["dl_expr"] = "* $ inside braces\n" + DLB + "R1 a 0 {1k $ 2}\n" + DLM + ".end\n"
D["dl_expr2"] = "* $ inside braces with a valid tail\n" + DLB + "R1 a 0 {1k $ +1k}\n" + DLM + ".end\n"
D["dl_cont"] = "* $ on a continuation line\n" + DLB + "R1 a 0\n+ 1k $ 2k\n" + DLM + ".end\n"
D["dl_cont2"] = "* $ then a continuation\n" + DLB + "R1 a 0 1k $ x\n+ tc=0\n" + DLM + ".end\n"
D["dl_wave"] = "* $ after a waveform\nV1 a 0 PULSE(0 1 0 1u 1u 1m 2m) $ comment\nR1 a 0 1k\n.tran 1m\n.meas tran x FIND I(V1) AT=0.5m\n.end\n"
D["dl_e"] = "* $ after an E gain\n" + DLB + "E1 b 0 a 0 2 $ gain\nR1 b 0 1k\n.op\n.meas op x FIND V(b)\n.end\n"
D["dl_model"] = "* $ in a .model\nV1 a 0 0.6\nD1 a 0 dd\n.model dd D(Is=1e-14 $ N=2\n+ Rs=0)\n" + OPM + ".end\n"
D["dl_semi"] = "* ; after $\n" + DLB + "R1 a 0 1k $ x ; y\n" + DLM + ".end\n"
D["dl_dot"] = "* $ in a dot card\n" + DLB + "R1 a 0 1k\n.op $ comment\n.meas op x FIND I(V1)\n.end\n"
FILES["dl_inc.lib"] = (
    b"* PSpice-style library with $ comments (synthetic)\n"
    b".subckt dsub a b\n"
    b"R1 a m 1k $ series part\n"
    b"$\n"
    b"$ R9 a b 1\n"
    b"E1 m b a b 0 $ gain\n"
    b"R2 m b 1k\t$ tab comment\n"
    b".ends dsub\n"
)
D["dl_inc"] = "* $ comments in an included library\nV1 a 0 1\nX1 a 0 dsub\n.lib dl_inc.lib\n" + DLM + ".end\n"
FILES["dl_incp.lib"] = (
    b"* PSPICE library header: simulator pspice (synthetic)\n"
    b".subckt dsubp a b\n"
    b"R1 a m 1k $ series part\n"
    b"$\n"
    b"R2 m b 1k\t$ tab comment\n"
    b".ends dsubp\n"
)
D["dl_incp"] = "* $ comments in a PSpice-dialect library\nV1 a 0 1\nX1 a 0 dsubp\n.lib dl_incp.lib\n" + DLM + ".end\n"

# ---------------------------------------------------------------- np_*: node pairs
NPB = "V1 a 0 1\nV2 b 0 0.5\n"
NPM = ".op\n.meas op x FIND V(o)\n"
D["np_e"] = "* E (a,0)\n" + NPB + "E1 o 0 (a,0) 2\nR1 o 0 1k\n" + NPM + ".end\n"
D["np_e_sp"] = "* E (a, b)\n" + NPB + "E1 o 0 (a, b) 2\nR1 o 0 1k\n" + NPM + ".end\n"
D["np_e_sp2"] = "* E ( a , b )\n" + NPB + "E1 o 0 ( a , b ) 2\nR1 o 0 1k\n" + NPM + ".end\n"
D["np_g"] = "* G (a,b)\n" + NPB + "G1 0 o (a,b) 1m\nR1 o 0 1k\n" + NPM + ".end\n"
D["np_e_out"] = "* E (o,0) output pair\n" + NPB + "E1 (o,0) a b 2\nR1 o 0 1k\n" + NPM + ".end\n"
D["np_poly_e"] = "* E POLY(2) pairs\n" + NPB + "E1 o 0 POLY(2) (a,0) (b,0) 0 1 3\nR1 o 0 1k\n" + NPM + ".end\n"
D["np_poly_g"] = "* G POLY(2) pairs with spaces\n" + NPB + "G1 0 o POLY(2) (a, 0) (a, b) 0 1m 2m\nR1 o 0 1k\n" + NPM + ".end\n"
D["np_poly_mix"] = "* E POLY(2) mixed pair and bare nodes\n" + NPB + "E1 o 0 POLY(2) (a,0) b 0 0 1 3\nR1 o 0 1k\n" + NPM + ".end\n"
D["np_poly1"] = "* E POLY(1) pair\n" + NPB + "E1 o 0 POLY(1) (a,b) 0.25 2\nR1 o 0 1k\n" + NPM + ".end\n"
D["np_poly_bare"] = "* E POLY(2) bare nodes (control)\n" + NPB + "E1 o 0 POLY(2) a 0 b 0 0 1 3\nR1 o 0 1k\n" + NPM + ".end\n"
D["np_poly_comma"] = "* E POLY(2) comma-separated bare nodes\n" + NPB + "E1 o 0 POLY(2) a,0 b,0 0,1,3\nR1 o 0 1k\n" + NPM + ".end\n"
D["np_s"] = "* S (c,0)\n" + NPB + "Vc c 0 1\nR1 a o 1k\nS1 o 0 (c,0) sw\n.model sw SW(Ron=10 Roff=1Meg Vt=0.5)\n" + NPM + ".end\n"
D["np_r"] = "* R (a,o)\n" + NPB + "R1 (a,o) 1k\nR2 o 0 1k\n" + NPM + ".end\n"
D["np_d"] = "* D (a,o)\n" + NPB + "R2 o 0 1k\nD1 (a,o) dd\n.model dd D(Is=1e-14)\n" + NPM + ".end\n"
D["np_e_value"] = "* E (a,0) followed by value=\n" + NPB + "E1 o 0 (a,0) value={V(a)*3}\nR1 o 0 1k\n" + NPM + ".end\n"
D["np_e_paren1"] = "* E (a) single node in parentheses\n" + NPB + "E1 o 0 (a) 0 2\nR1 o 0 1k\n" + NPM + ".end\n"

# ---------------------------------------------------------------- gt_*: table forms
GTB = "V1 a 0 1.5\n"
D["gt_g5"] = "* G nc+ nc- table(...)\n" + GTB + "G1 0 o a 0 table(0,0,1,1m,2,1.5m)\nR1 o 0 1k\n" + NPM + ".end\n"
D["gt_g5eq"] = "* G nc+ nc- table=(...)\n" + GTB + "G1 0 o a 0 table=(0,0,1,1m,2,1.5m)\nR1 o 0 1k\n" + NPM + ".end\n"
D["gt_e5"] = "* E nc+ nc- table(...)\n" + GTB + "E1 o 0 a 0 table(0,0,1,1,2,1.5)\nR1 o 0 1k\n" + NPM + ".end\n"
D["gt_g5sp"] = "* G nc+ nc- table (x,y) pairs\n" + GTB + "G1 0 o a 0 table (0,0) (1,1m) (2,1.5m)\nR1 o 0 1k\n" + NPM + ".end\n"
D["gt_gexpr"] = "* G TABLE {expr} = pairs (PSpice)\n" + GTB + "G1 0 o TABLE {V(a)} = (0,0) (1,1m) (2,1.5m)\nR1 o 0 1k\n" + NPM + ".end\n"
D["gt_g5rev"] = "* G nc+ nc- table(...) descending x\n" + GTB + "G1 0 o a 0 table(2,1.5m,1,1m,0,0)\nR1 o 0 1k\n" + NPM + ".end\n"
D["gt_g5out"] = "* G nc+ nc- table(...) beyond the last point\nV1 a 0 3\nG1 0 o a 0 table(0,0,1,1m,2,1.5m)\nR1 o 0 1k\n" + NPM + ".end\n"

# ---------------------------------------------------------------- round 2
D["dl_sp_attached"] = "* $ after a space, attached to text\n" + DLB + "R1 a 0 1k $2k\n" + DLM + ".end\n"
D["dl_tok"] = "* node token starting with $\n" + DLB + "R1 a $n 1k\nR2 $n 0 1k\n" + DLM + ".end\n"
D["dl_g"] = "* PSpice global node $G_X\nV1 $G_X 0 1\nR1 $G_X 0 1k\n.op\n.meas op x FIND I(V1)\n.end\n"
D["dl_lead"] = "* indented $ comment line\n" + DLB + "R1 a 0 1k\n   $ R2 a 0 1\n" + DLM + ".end\n"
D["dl_b"] = "* $ after a B source expression\n" + DLB + "B1 0 a I=V(a)*1m $ comment\nR1 a 0 1k\n" + DLM + ".end\n"
# IM/IP/IR/II/IDB of element and BJT currents, a comment inside the continuation and
# ir()/ii() expressions (LTspice 17.2.4, probe p1/p3/p5: only I(V1) / V(b) saved)
D["pr_im_ac"] = (
    "* .print ac with IM/IP/IR/II items\nV1 a 0 AC 1\nR1 a b 1k\nC1 b 0 1u\nQ1 c b 0 qn\nRc c 0 1k\n"
    ".model qn npn\n.param dr=1\n.ac dec 5 1 1k\n.print AC\n* comment\n+ I(V1) IM(V1) IP(V1)\n"
    "+ { ((ir(v1)) - (ii(v1)))/dr }\n+ IR(R1) II(R1) IM(Q1) IP(Q1) IDB(V1)\n.end\n"
)
PRT = "V1 a 0 SINE(0 1 1k)\nR1 a b 1k\nR2 b 0 1k\n.tran 2m\n"
PRM = ".meas tran vmax MAX V(a)\n.end\n"
for k, cards in {
    "pr_kv": ".print tran format=csv V(a)",
    "pr_ac": ".print ac V(a)",
    "pr_diff": ".print tran V(a,b)",
    "pr_expr": ".print tran {V(a)*2}",
    "pr_two": ".print tran V(a)\n.print tran I(R1)",
    "pr_save": ".print tran V(a)\n.save I(R1)",
    "pr_unres": ".print tran V(nonode) V(a)",
    "pr_none": ".print tran",
    "pr_vm": ".print tran vm(a)",
    "pr_dc": ".print dc V(a)",
    "pr_ib": ".print tran I(R1)",
    "pr_sv": ".save V(a)",
    # save V(a,b) saves V(a) and V(b)
    "pr_sv_diff": ".save V(a,b)",
    "pr_sv_diff_sp": ".save V(b, a) I(R1)",
    "pr_sv_diff_gnd": ".save V(a,0)",
    "pr_ref": "",
    "pr_sub": ".print tran V(x1.m)",
    "pr_comma": ".print tran V(a), V(b)",
    "pr_prec": ".print tran precision=10 V(a)",
    "pr_file": ".print tran file=out.prn V(a)",
    "pr_vm_mix": ".print tran vm(a) V(b)",
    "pr_vr_mix": ".print tran VR(a) I(R1)",
    "pr_expr_mix": ".print tran {V(a)*2} I(R1)",
    "pr_expr_two": ".print tran {V(b)/I(R1)}",
    "pr_expr_time": ".print tran {TIME} V(a)",
    "pr_all": ".print tran all V(a)",
    "pr_neg": ".print tran -I(R1) V(a)",
    "pr_colon": ".print tran R1:R V(a)",
    "pr_word": ".print tran PZ V(a)",
}.items():
    D[k] = f"* {k}\n" + PRT + "X1 a mid sb\n.subckt sb p q\nR1 p m 1k\nR2 m q 1k\n.ends\nRm mid 0 1k\n" + (cards + "\n" if cards else "") + PRM
D["mn_c_model2"] = (
    "* PSpice C model value\nV1 a 0 1\nR1 a b 1k\nC1 b 0 CM 1n\n.model CM CAP(C=2)\n"
    ".tran 5u\n.meas tran x FIND V(b) AT=1u\n.end\n"
)
D["mn_c_ref"] = "* C reference 2n\nV1 a 0 1\nR1 a b 1k\nC1 b 0 2n\n.tran 5u\n.meas tran x FIND V(b) AT=1u\n.end\n"
D["mn_m_nmos_names"] = (
    "* M: tokens 4 and 5 both NMOS model names\nV1 d 0 2\nVg g 0 2\nM1 d g 0 ma mb\n"
    ".model ma NMOS(Kp=1m Vto=1)\n.model mb NMOS(Kp=3m Vto=0.5)\n" + OPM + ".end\n"
)
D["mn_m_nmos_bulk"] = (
    "* M: bulk node named like a model\nV1 d 0 2\nVg g 0 2\nM1 d g 0 mb ma\nRb mb 0 1\n"
    ".model ma NMOS(Kp=1m Vto=1)\n.model mb NMOS(Kp=3m Vto=0.5)\n" + OPM + ".end\n"
)
D["gt_b_rev"] = "* B table() descending\n" + GTB + "B1 0 o I=table(V(a),2,1.5m,1,1m,0,0)\nR1 o 0 1k\n" + NPM + ".end\n"
D["gt_ps_rev"] = "* PSpice TABLE descending\n" + GTB + "G1 0 o TABLE {V(a)} = (2,1.5m) (1,1m) (0,0)\nR1 o 0 1k\n" + NPM + ".end\n"
D["gt_g5_nonmono"] = "* G table non-monotonic x\n" + GTB + "G1 0 o a 0 table(0,0,2,1m,1,3m)\nR1 o 0 1k\n" + NPM + ".end\n"
D["gt_g5_odd"] = "* G table odd count\n" + GTB + "G1 0 o a 0 table(0,0,1,1m,2)\nR1 o 0 1k\n" + NPM + ".end\n"
D["gt_g5_below"] = "* G table below the first point\nV1 a 0 -1\nG1 0 o a 0 table(0,0.5m,1,1m,2,1.5m)\nR1 o 0 1k\n" + NPM + ".end\n"
D["gt_g5_dup"] = "* G table duplicate x\n" + "V1 a 0 1\nG1 0 o a 0 table(0,0,1,1m,1,2m,2,3m)\nR1 o 0 1k\n" + NPM + ".end\n"
D["gt_g5_tran"] = (
    "* G table in a transient, bitwise check\nV1 a 0 SINE(0 3 1k)\nG1 0 o a 0 table(-1,-2m,0,0,1,1m,2,1.5m)\n"
    "R1 o 0 1k\n.tran 2m\n.meas tran omax MAX V(o)\n.meas tran oavg AVG V(o)\n.end\n"
)
D["gt_ps_tran"] = (
    "* PSpice TABLE in a transient (same table)\nV1 a 0 SINE(0 3 1k)\nG1 0 o TABLE {V(a)} = (-1,-2m) (0,0) (1,1m) (2,1.5m)\n"
    "R1 o 0 1k\n.tran 2m\n.meas tran omax MAX V(o)\n.meas tran oavg AVG V(o)\n.end\n"
)
FILES["lbx.lib"] = b"* top-level element in a library file\nR2 a 0 1k\n.model ddx D(Is=1e-14)\n"
D["lb_lib_elem"] = "* .lib of a file with a top-level element\nV1 a 0 1\nR1 a 0 1k\n.lib lbx.lib\n" + DLM + ".end\n"
D["lb_inc_elem"] = "* .include of a file with a top-level element\nV1 a 0 1\nR1 a 0 1k\n.include lbx.lib\n" + DLM + ".end\n"
D["enc_cdn_inc"] = "* .include of a file with encrypted blocks\nV1 a 0 1\nX1 a 0 plain\n.include enc_cdn.lib\n.op\n.meas op x FIND I(V1)\n.end\n"

# ---------------------------------------------------------------- round 3: what a .lib file contributes
FILES["lbp.lib"] = b"* top-level .param and .func in a library file\n.param rp=2k\n.func ff(x) {2*x}\n"
D["lb_lib_param"] = "* .param from a .lib file\nV1 a 0 1\nR1 a 0 {rp}\n.lib lbp.lib\n" + DLM + ".end\n"
D["lb_lib_func"] = "* .func from a .lib file\nV1 a 0 1\nR1 a 0 {ff(1k)}\n.lib lbp.lib\n" + DLM + ".end\n"
FILES["lbt.lib"] = b"* analysis and .meas cards in a library file\n.tran 2m\n.meas tran vlib MAX V(a)\n"
D["lb_lib_tran"] = "* .op in the deck, .tran in a .lib file\n" + AN_CKT + ".op\n.lib lbt.lib\n" + AN_MEAS + ".end\n"
FILES["lbs.lib"] = b"* section with a top-level element\n.lib sec\nR2 a 0 1k\n.model dds D(Is=1e-14)\n.endl sec\n"
D["lb_lib_sec_elem"] = "* .lib file section with a top-level element\nV1 a 0 1\nR1 a 0 1k\n.lib lbs.lib sec\n" + DLM + ".end\n"
FILES["lbn.lib"] = b"* library including a file with an element\n.include lbn.inc\n"
FILES["lbn.inc"] = b"* included by a library\nR2 a 0 1k\n"
D["lb_lib_nested"] = "* element in a file included by a .lib file\nV1 a 0 1\nR1 a 0 1k\n.lib lbn.lib\n" + DLM + ".end\n"
FILES["lbx2.lib"] = b"* top-level subcircuit instance in a library file\nX9 a 0 rr\n.subckt rr p q\nR1 p q 1k\n.ends rr\n"
D["lb_lib_xinst"] = "* .lib file with a top-level X instance\nV1 a 0 1\nR1 a 0 1k\n.lib lbx2.lib\n" + DLM + ".end\n"
FILES["lbg.lib"] = b"* .global and .ic in a library file\n.global gg\n.ic V(b)=0.3\n"
D["lb_lib_ic"] = "* .ic from a .lib file\nV1 a 0 PULSE(0 1 1m 1u 1u 1 2)\nR1 a b 1k\nC1 b 0 1u\n.lib lbg.lib\n.tran 0.5m\n.meas tran vb FIND V(b) AT=0\n.end\n"
D["dl_tab_after"] = "* $ followed by a tab\n" + DLB + "R1 a 0 1k $\t2k\n" + DLM + ".end\n"
LBD = "V1 a 0 SINE(0 1 1k)\nR1 a b {rr}\nR2 b 0 1k\n.param rr=1k\n.tran 2m\n.meas tran vmax MAX V(a)\n"
for k, card in {
    "options": ".options plotwinsize=0",
    "step": ".step param rr list 1k 2k",
    "meas": ".meas tran vlib MAX V(b)",
    "save": ".save V(a)",
    "temp": ".temp 50",
    "four": ".four 1k V(a)",
    "nodeset": ".nodeset V(b)=0.2",
}.items():
    FILES[f"lbd_{k}.lib"] = f"* {card} in a library file\n{card}\n".encode()
    D[f"lb_d_{k}"] = f"* {card} in a .lib file\n" + LBD + f".lib lbd_{k}.lib\n.end\n"
    D[f"lb_i_{k}"] = f"* {card} in an .include file\n" + LBD + f".include lbd_{k}.lib\n.end\n"
LBN = "V1 a 0 1\nR1 a b 1k\nR2 b 0 1k\n"
for k, card in {"op": ".op", "ac": ".ac dec 5 1 1k", "print": ".print op V(a)"}.items():
    FILES[f"lbd_{k}.lib"] = f"* {card} in a library file\n{card}\n".encode()
    D[f"lb_d_{k}"] = f"* {card} in a .lib file, no analysis in the deck\n" + LBN + f".lib lbd_{k}.lib\n.end\n"
FILES["lbd_global.lib"] = b"* .global in a library file\n.global gg\n"
D["lb_d_global"] = (
    "* .global from a .lib file\nV1 gg 0 1\nX1 o sg\n.subckt sg q\nR1 gg q 1k\n.ends sg\nR2 o 0 1k\n"
    ".lib lbd_global.lib\n.op\n.meas op x FIND V(o)\n.end\n"
)


def main() -> None:
    OUT.mkdir(exist_ok=True)
    for f in OUT.iterdir():
        f.unlink()
    for name, text in sorted(D.items()):
        (OUT / f"{name}.net").write_text(text)
    for name, b in sorted(FILES.items()):
        (OUT / name).write_bytes(b)
    print(f"{len(D)} decks, {len(FILES)} library files -> {OUT}")


if __name__ == "__main__":
    main()
