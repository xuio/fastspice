#!/usr/bin/env python3
"""Write the element/model probe decks into tests/decks/front/fe2/elem/: one
deck per question, so a construct LTspice rejects fails only its own deck. All content is
synthetic. Decks and library files are written as latin-1 bytes (LTspice's library encoding).

  python3 tests/decks/front/fe2/make_elem.py
  local-lt.sh 'python3 scripts/ltspice_capture.py tests/decks/front/fe2/elem tests/fixtures/ltspice/front/fe2/elem'

Groups:
- dm_*: one model name defined for several model types (SW and D, VDMOS and SW, ...), order,
  scope;
- xp_*: subcircuit instances with more (or fewer) nodes than the subcircuit has ports;
- ch_*: element cards whose first character is a non-ASCII latin-1 letter;
- it_*: `table(...)` / `tbl(...)` on I and V sources; vt_*: PWL `trigger`;
- br_*: B sources with options before `I=`, `Rpar=`, `I{...}`;
- rm_*: resistor models and temperature coefficients (TNOM, TCE, `tc = a b c d`, `temp=`);
- ls_*: `.lib file section`;
- wv_*: PULSE/SINE/EXP/SFFM/PWL with too few or too many values.
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE / "elem"

D: dict[str, str] = {}
FILES: dict[str, str] = {}

OP = ".op\n"


def meas(*items: str) -> str:
    return "".join(f".meas op m{k} FIND {it}\n" for k, it in enumerate(items))


# ---------------------------------------------------------------- dm_*: duplicate model names
SWM = ".model S SW(Ron=10 Roff=1Meg Vt=0.5 Vh=0)\n"
DM = ".model S D(Ron=100 Roff=1G Vfwd=0.5 epsilon=0)\n"
DM2 = ".model S D(Ron=50 Roff=1G Vfwd=0.5 epsilon=0)\n"
SD_TOP = "Vc c 0 1\nV1 a 0 1\nS1 a 0 c 0 S\nV2 b 0 2\nD1 b 0 S\n"
SD_MEAS = meas("I(V1)", "I(V2)")
D["dm_sw_d"] = "* SW then D model of one name\n" + SD_TOP + SWM + DM + OP + SD_MEAS + ".end\n"
D["dm_d_sw"] = "* D then SW model of one name\n" + SD_TOP + DM + SWM + OP + SD_MEAS + ".end\n"
D["dm_d_sw_d"] = "* D, SW, D models of one name\n" + SD_TOP + DM + SWM + DM2 + OP + SD_MEAS + ".end\n"
D["dm_sub_sw_d"] = (
    "* SW and D model of one name inside a subcircuit\nVc c 0 1\nV1 a 0 1\nV2 b 0 2\nX1 a b c sd\n"
    ".subckt sd a b c\nS1 a 0 c 0 S\nD1 b 0 S\n" + SWM + DM + ".ends sd\n" + OP + SD_MEAS + ".end\n"
)
D["dm_glob_sw_sub_d"] = (
    "* global SW model, subcircuit D model of the same name; S and D inside\nVc c 0 1\nV1 a 0 1\nV2 b 0 2\n"
    "X1 a b c sd\n.subckt sd a b c\nS1 a 0 c 0 S\nD1 b 0 S\n" + DM + ".ends sd\n" + SWM + OP + SD_MEAS + ".end\n"
)
D["dm_glob_d_sub_sw"] = (
    "* global D model, subcircuit SW model of the same name; S and D inside\nVc c 0 1\nV1 a 0 1\nV2 b 0 2\n"
    "X1 a b c sd\n.subckt sd a b c\nS1 a 0 c 0 S\nD1 b 0 S\n" + SWM + ".ends sd\n" + DM + OP + SD_MEAS + ".end\n"
)
D["dm_only_d_on_s"] = "* S element, only a D model of that name\nVc c 0 1\nV1 a 0 1\nS1 a 0 c 0 S\n" + DM + OP + meas("I(V1)") + ".end\n"
D["dm_only_sw_on_d"] = "* D element, only an SW model of that name\nV2 b 0 2\nD1 b 0 S\n" + SWM + OP + meas("I(V2)") + ".end\n"
VDQ = ".model Q VDMOS(Vto=1 Kp=2)\n"
SWQ = ".model Q SW(Ron=10 Roff=1Meg Vt=0.5 Vh=0)\n"
NMQ = ".model Q NMOS(Vto=1 Kp=2m)\n"
MS_TOP = "Vg g 0 2\nV1 d 0 1\nM1 d g 0 0 Q\nV2 a 0 1\nS1 a 0 g 0 Q\n"
MS_MEAS = meas("I(V1)", "I(V2)")
D["dm_vd_sw"] = "* VDMOS then SW model of one name\n" + MS_TOP + VDQ + SWQ + OP + MS_MEAS + ".end\n"
D["dm_sw_vd"] = "* SW then VDMOS model of one name\n" + MS_TOP + SWQ + VDQ + OP + MS_MEAS + ".end\n"
D["dm_nm_sw"] = "* NMOS then SW model of one name\n" + MS_TOP + NMQ + SWQ + OP + MS_MEAS + ".end\n"
D["dm_sw_nm"] = "* SW then NMOS model of one name\n" + MS_TOP + SWQ + NMQ + OP + MS_MEAS + ".end\n"
D["dm_d_npn"] = (
    "* D then NPN model of one name\nV1 c 0 2\nVb b 0 0.65\nQ1 c b 0 S\nV2 x 0 2\nD1 x 0 S\n"
    + DM + ".model S NPN(BF=50 Is=1e-15)\n" + OP + meas("I(V1)", "I(V2)") + ".end\n"
)
D["dm_d_d"] = "* two D models of one name (last wins, F4)\nV2 b 0 2\nD1 b 0 S\n" + DM + DM2 + OP + meas("I(V2)") + ".end\n"
D["dm_csw_sw"] = (
    "* CSW and SW model of one name, W and S elements\nVc c 0 1\nV1 a 0 1\nS1 a 0 c 0 S\n"
    "V3 w 0 1\nVs s 0 0\nIs 0 s 2m\nRs s 0 1\nW1 w 0 Vs S\n"
    ".model S CSW(Ron=20 Roff=1Meg It=1m)\n" + SWM + OP + meas("I(V1)", "I(V3)") + ".end\n"
)

for k, model in {
    "sw_vser": "SW(Ron=10 Roff=1Meg Vt=0.5 Vh=0 Vser=0.3)",
    "sw_ilimit": "SW(Ron=10 Roff=1Meg Vt=0.5 Vh=0 Ilimit=15m)",
    "sw_ilimit_l2": "SW(Ron=10 Roff=1Meg Vt=0.5 Vh=0 Ilimit=15m level=2)",
    "sw_level2": "SW(Ron=10 Roff=1Meg Vt=0.5 Vh=0 level=2)",
    "sw_level2_vhpos": "SW(Ron=10 Roff=1Meg Vt=0.5 Vh=0.2 level=2)",
    "sw_level2_vhpos_eps": "SW(Ron=10 Roff=1Meg Vt=0.5 Vh=0.2 level=2 epsilon=0.25)",
    "sw_level2_vh0_eps": "SW(Ron=10 Roff=1Meg Vt=0.5 Vh=0 level=2 epsilon=0.25)",
    "sw_level2_novh": "SW(Ron=10 Roff=1Meg Vt=0.5 level=2)",
    "sw_level2_vhneg": "SW(Ron=10 Roff=1Meg Vt=0.5 Vh=-0.2 level=2)",
    "sw_level1_eps": "SW(Ron=10 Roff=1Meg Vt=0.5 Vh=0.2 epsilon=0.25)",
}.items():
    D[k] = f"* switch model {model}\nVc c 0 1\nV1 a 0 1\nS1 a 0 c 0 S\n.model S {model}\n" + OP + meas("I(V1)") + ".end\n"
for va in ("-1", "-0.2", "0", "0.1", "0.14", "0.2", "0.5", "2"):
    for vc in ("1", "0"):
        tag = va.replace("-", "m").replace(".", "p") + ("" if vc == "1" else "_off")
        D[f"sw_vser_{tag}"] = (
            f"* switch Vser at V={va}, control {vc}\nVc c 0 {vc}\nV1 a 0 {va}\nS1 a 0 c 0 S\n"
            ".model S SW(Ron=10 Roff=1k Vt=0.5 Vh=0 Vser=0.3)\n" + OP + meas("I(V1)") + ".end\n"
        )
        D[f"sw_ilim_{tag}"] = (
            f"* switch Ilimit at V={va}, control {vc}\nVc c 0 {vc}\nV1 a 0 {va}\nS1 a 0 c 0 S\n"
            ".model S SW(Ron=10 Roff=1k Vt=0.5 Vh=0 Ilimit=12m)\n" + OP + meas("I(V1)") + ".end\n"
        )

# SW smooth transition (Vh < 0) with Ilimit / Vser, both together, an off state above the limit
for tag, model, vc, va in [
    ("swx_sm_il_c03", "Ron=10 Roff=1k Vt=0.5 Vh=-0.2 Ilimit=12m", "0.3", "1"),
    ("swx_sm_il_c05", "Ron=10 Roff=1k Vt=0.5 Vh=-0.2 Ilimit=12m", "0.5", "1"),
    ("swx_sm_il_c06", "Ron=10 Roff=1k Vt=0.5 Vh=-0.2 Ilimit=12m", "0.6", "1"),
    ("swx_sm_il_c07", "Ron=10 Roff=1k Vt=0.5 Vh=-0.2 Ilimit=12m", "0.7", "1"),
    ("swx_sm_il_c05_v01", "Ron=10 Roff=1k Vt=0.5 Vh=-0.2 Ilimit=12m", "0.5", "0.1"),
    ("sw_smooth_c05", "Ron=10 Roff=1k Vt=0.5 Vh=-0.2", "0.5", "1"),
    ("swx_sm_vs_c05", "Ron=10 Roff=1k Vt=0.5 Vh=-0.2 Vser=0.3", "0.5", "1"),
    ("swx_sm_vs_c07", "Ron=10 Roff=1k Vt=0.5 Vh=-0.2 Vser=0.3", "0.7", "1"),
    ("swx_vs_il_v1", "Ron=10 Roff=1k Vt=0.5 Vh=0 Vser=0.3 Ilimit=12m", "1", "1"),
    ("swx_vs_il_v0", "Ron=10 Roff=1k Vt=0.5 Vh=0 Vser=0.3 Ilimit=12m", "1", "0"),
    ("swx_vs_il_vm1", "Ron=10 Roff=1k Vt=0.5 Vh=0 Vser=0.3 Ilimit=12m", "1", "-1"),
    ("swx_vs_il_v001", "Ron=10 Roff=1k Vt=0.5 Vh=0 Vser=0.3 Ilimit=12m", "1", "-0.25"),
    ("swx_il_off_lowroff", "Ron=10 Roff=10 Vt=0.5 Vh=0 Ilimit=12m", "0", "1"),
    ("swx_il_off_roff20", "Ron=1 Roff=20 Vt=0.5 Vh=0 Ilimit=12m", "0", "1"),
    ("swx_vs_neg", "Ron=10 Roff=1k Vt=0.5 Vh=0 Vser=-0.3", "1", "1"),
    ("swx_vs_hyst", "Ron=10 Roff=1k Vt=0.5 Vh=0.1 Vser=0.3", "1", "1"),
]:
    D[tag] = (
        f"* switch {model} at Vc={vc}, V={va}\nVc c 0 {vc}\nV1 a 0 {va}\nS1 a 0 c 0 S\n"
        f".model S SW({model})\n" + OP + meas("I(V1)") + ".end\n"
    )

# ---------------------------------------------------------------- xp_*: X node counts
SUB2 = ".subckt two p q\nR1 p n 1k\nR2 n q 1k\n.ends two\n"
SUBN = ".subckt twon 1 2\nR1 1 3 1k\nR2 3 2 1k\n.ends twon\n"
XP = "V1 a 0 1\nR3 a c 1k\nR4 c 0 3k\n"
XPM = meas("I(V1)", "V(c)")
D["xp_exact"] = "* X with as many nodes as ports\n" + XP + "X1 a 0 two\n" + SUB2 + OP + XPM + ".end\n"
D["xp_extra1"] = "* X with one node more than ports\n" + XP + "X1 a 0 c two\n" + SUB2 + OP + XPM + ".end\n"
D["xp_extra3"] = "* X with three nodes more than ports\n" + XP + "X1 a 0 c c 0 two\n" + SUB2 + OP + XPM + ".end\n"
D["xp_extra_num"] = (
    "* X with an extra node, numeric port names and an internal node 3\n" + XP + "X1 a 0 c twon\n" + SUBN
    + OP + XPM + ".end\n"
)
D["xp_extra_params"] = (
    "* X with an extra node and params:\n" + XP + "X1 a 0 c twop params: k=2\n"
    ".subckt twop p q params: k=1\nR1 p q {1k*k}\n.ends twop\n" + OP + XPM + ".end\n"
)
D["xp_extra_kv"] = (
    "* X with an extra node and k=v\n" + XP + "X1 a 0 c twop k=2\n"
    ".subckt twop p q params: k=1\nR1 p q {1k*k}\n.ends twop\n" + OP + XPM + ".end\n"
)
D["xp_fewer"] = "* X with one node less than ports\n" + XP + "X1 a two\n" + SUB2 + OP + XPM + ".end\n"
D["xp_extra_lib"] = (
    "* X with an extra node, subcircuit from a .lib file\n" + XP + "X1 a 0 c twol\n.lib xp.lib\n" + OP + XPM + ".end\n"
)
FILES["xp.lib"] = "* two-port subcircuit\n.subckt twol p q\nR1 p n 1k\nR2 n q 1k\n.ends twol\n"
D["xp_extra_nested"] = (
    "* nested X with an extra node\n" + XP + "X1 a 0 outer\n.subckt outer p q\nX2 p q z two\nR9 z q 1k\n.ends outer\n"
    + SUB2 + OP + XPM + ".end\n"
)

# ---------------------------------------------------------------- ch_*: non-ASCII element letters
CHR = ".subckt chr p q\nR1 p q 2k\n.ends chr\n"
CHM = OP + meas("I(V1)")
for code in (0xC5, 0xE5, 0xD6, 0xB5, 0xE9, 0xC0, 0xDF):
    c = chr(code)
    h = f"{code:02x}"
    FILES[f"ch_{h}.lib"] = (
        f"* subcircuit with a {h} element card\n.subckt chs p q\nR1 p q 1k\n{c}1 p q chr\n.ends chs\n" + CHR
    )
    D[f"ch_{h}_sub"] = f"* element card starting with byte {h} inside a library subcircuit\nV1 a 0 1\nX1 a 0 chs\n.lib ch_{h}.lib\n" + CHM + ".end\n"
    D[f"ch_{h}_top"] = f"* element card starting with byte {h} in the deck\nV1 a 0 1\nR1 a 0 1k\n{c}1 a 0 chr\n" + CHR + CHM + ".end\n"
FILES["ch_c5rec.lib"] = (
    "* subcircuit instantiating itself through a c5 card (corpus form)\n.subckt chs p q\nR1 p q 1k\nÅ1 p q chs\n.ends chs\n"
)
D["ch_c5_rec"] = "* recursive c5 card in a library subcircuit\nV1 a 0 1\nX1 a 0 chs\n.lib ch_c5rec.lib\n" + CHM + ".end\n"
FILES["ch_d6kv.lib"] = (
    "* d6 card with five nodes and key=value parameters (corpus form)\n.subckt chg p q\nR1 p q 1k\n"
    "Ö1 p q 0 p 0 Gm1=1m Ibias=1m\n.ends chg\n"
)
D["ch_d6_kv"] = "* d6 card with nodes and parameters in a library subcircuit\nV1 a 0 1\nX1 a 0 chg\n.lib ch_d6kv.lib\n" + CHM + ".end\n"
FILES["ch_d6sect.lib"] = (
    "* d6 card with a section-sign instance name\n.subckt chg p q\nR1 p q 1k\nÖ§A3 p q 0 p 0 Gm1=1m Ibias=1m\n.ends chg\n"
)
D["ch_d6_sect"] = "* d6 section-sign card in a library subcircuit\nV1 a 0 1\nX1 a 0 chg\n.lib ch_d6sect.lib\n" + CHM + ".end\n"
for code in range(0x80, 0x100):
    if code in (0xC5, 0xE5, 0xD6, 0xB5, 0xE9, 0xC0, 0xDF):
        continue
    c = chr(code)
    h = f"{code:02x}"
    FILES[f"cs_{h}.lib"] = f"* subcircuit with a {h} element card\n.subckt chs p q\nR1 p q 1k\n{c}1 p q chr\n.ends chs\n" + CHR
    D[f"cs_{h}"] = f"* element card starting with byte {h} inside a library subcircuit\nV1 a 0 1\nX1 a 0 chs\n.lib cs_{h}.lib\n" + CHM + ".end\n"
D["ch_c5_r"] = "* c5 card with resistor-like fields in the deck\nV1 a 0 1\nR1 a 0 1k\nÅ1 a 0 1k\n" + CHM + ".end\n"

# ---------------------------------------------------------------- it_*/vt_*: source tables
TBL_TR = (
    ".tran 0 1 0 1m\n.options plotwinsize=0\n"
    + "".join(f".meas tran i{k} FIND I(V1) AT={t}\n" for k, t in enumerate((0.1, 0.3, 0.4, 0.45, 0.6, 0.9)))
)
D["it_table_op"] = "* I source table, operating point\nV1 a 0 2\nI1 a 0 table(1 0 3 2m)\n" + OP + meas("I(V1)", "I(I1)") + ".end\n"
D["it_table_op_rev"] = "* I source table, reversed nodes\nV1 a 0 2\nI1 0 a table(1 0 3 2m)\n" + OP + meas("I(V1)", "I(I1)") + ".end\n"
D["it_table_op_neg"] = "* I source table, negative voltage across it\nV1 a 0 -2\nI1 a 0 table(-3 -1m -1 1m 1 0 3 2m)\n" + OP + meas("I(V1)") + ".end\n"
D["it_table_op_neg2"] = "* I source table, negative voltage, negative current\nV1 a 0 -2\nI1 a 0 table(-3 -3m -1 1m)\n" + OP + meas("I(V1)") + ".end\n"
D["it_table_unsorted"] = "* I source table with descending x\nV1 a 0 2\nI1 a 0 table(3 2m 1 0)\n" + OP + meas("I(V1)") + ".end\n"
D["it_table_ac"] = "* I source table with an AC value\nV1 a 0 2\nI1 a 0 table(1 0 3 2m) AC 1\n" + OP + meas("I(V1)") + ".end\n"
D["it_table_tran"] = "* I source table, ramped voltage\nV1 a 0 PWL(0 0 1 4)\nI1 a 0 table(1 0 3 2m)\n" + TBL_TR + ".end\n"
D["it_tbl_comma"] = "* I source tbl with commas\nV1 a 0 PWL(0 0 1 4)\nI1 a 0 tbl(1,0,3,2m)\n" + TBL_TR + ".end\n"
D["it_tbl_upper"] = "* I source TBL, mixed separators, micro sign\nV1 a 0 PWL(0 0 1 4)\nI1 a 0 TBL(0 0, 2 1µ 3,2m)\n" + TBL_TR + ".end\n"
D["it_table_sp"] = "* I source table( with a space after the parenthesis\nV1 a 0 PWL(0 0 1 4)\nI1 a 0 table( 1, 0, 3, 2m)\n" + TBL_TR + ".end\n"
D["it_table_sub"] = (
    "* I source table between two non-ground nodes in a subcircuit\nV1 a 0 PWL(0 0 1 4)\nVb b 0 1\nX1 a b it\n"
    ".subckt it p q\nI1 p q table(0 0 2 2m)\n.ends it\n" + TBL_TR + ".end\n"
)
D["it_table_param"] = (
    "* I source table with parameters\n.param x2=3 y2=2m\nV1 a 0 PWL(0 0 1 4)\nI1 a 0 table(1 0 {x2} {y2})\n" + TBL_TR + ".end\n"
)
D["it_table_load"] = "* I source table with a load flag\nV1 a 0 PWL(0 0 1 4)\nI1 a 0 table(1 0 3 2m) load\n" + TBL_TR + ".end\n"
D["it_table_eq"] = "* I source table=\nV1 a 0 PWL(0 0 1 4)\nI1 a 0 table=(1 0 3 2m)\n" + TBL_TR + ".end\n"
D["it_v_table"] = (
    "* V source table\nV1 a 0 PWL(0 0 1 4)\nR1 a b 1k\nV2 b 0 table(1 0 3 2)\n" + OP.replace(".op", "")
    + ".tran 0 1 0 1m\n.options plotwinsize=0\n"
    + "".join(f".meas tran v{k} FIND V(b) AT={t}\n" for k, t in enumerate((0.1, 0.3, 0.5, 0.9)))
    + ".end\n"
)
D["it_table_odd"] = "* I source table with an odd number of values\nV1 a 0 2\nI1 a 0 table(1 0 3)\n" + OP + meas("I(V1)") + ".end\n"
D["vt_trigger"] = (
    "* PWL with a trigger\nVc c 0 PULSE(0 1 0.3m 1u 1u 1 2)\nV1 a 0 PWL(0 0 0.1m 1 0.2m 1) trigger V(c)>0.5\nR1 a 0 1k\n"
    ".tran 1m\n.meas tran x FIND V(a) AT=0.35m\n.meas tran y FIND V(a) AT=0.9m\n.end\n"
)

# ---------------------------------------------------------------- br_*: B source forms
BRM = OP + meas("I(V1)", "I(B1)")
D["br_rpar_after"] = "* B I= then Rpar\nV1 a 0 1\nB1 a 0 I=1m Rpar=1k\n" + BRM + ".end\n"
D["br_rpar_before"] = "* B Rpar before I=\nV1 a 0 1\nB1 a 0 Rpar=1k I=1m\n" + BRM + ".end\n"
D["br_rpar_expr"] = "* B Rpar before I= with a V() expression\nV1 a 0 2\nB1 a 0 Rpar=1k I=V(a)*1m\n" + BRM + ".end\n"
D["br_rpar_v"] = "* B V= with Rpar\nV1 a 0 1\nR1 a b 1k\nB1 b 0 V=2 Rpar=1k\n" + BRM + ".end\n"
D["br_rpar_tran"] = (
    "* B Rpar before I=, transient\nV1 a 0 PWL(0 0 1m 1)\nB1 a 0 Rpar=1k I=1m*time/1m\n.tran 1m\n"
    ".meas tran x FIND I(V1) AT=0.5m\n.meas tran y FIND I(B1) AT=0.5m\n.end\n"
)
D["br_cpar_before"] = "* B Cpar before I=\nV1 a 0 1\nB1 a 0 Cpar=1n I=1m\n" + BRM + ".end\n"
D["br_ic_before"] = "* B ic= before I=\nV1 a 0 1\nB1 a 0 ic=0 I=1m\n" + BRM + ".end\n"
D["br_curly"] = "* B I{expr} without =\nV1 a 0 1\nB1 a 0 I{1m}\n" + BRM + ".end\n"
D["br_curly_if"] = "* B I{if(...)} with a parameter\n.param en=1\nV1 a 0 1\nB1 a 0 I{if({en}>.5,1m,0)}\n" + BRM + ".end\n"
D["br_curly_v"] = "* B V{expr} without =\nV1 a 0 1\nR1 a b 1k\nB1 b 0 V{2}\n" + BRM + ".end\n"
D["br_i_space"] = "* B I= with a space\nV1 a 0 1\nB1 a 0 I= 1m\n" + BRM + ".end\n"
D["br_nojacob_before"] = "* B NoJacob and Rpar before I=\nV1 a 0 1\nB1 a 0 Rpar=1k NoJacob I=1m\n" + BRM + ".end\n"
D["br_unknown_before"] = "* B unknown word before I=\nV1 a 0 1\nB1 a 0 foo=1 I=1m\n" + BRM + ".end\n"

# ---------------------------------------------------------------- rm_*: resistor models / TC
RM = "V1 a 0 1\n"
RMM = OP + meas("I(V1)")
for k, (card, extra) in {
    "rm_tnom": ("R1 a 0 RM 1k\n.model RM RES(TC1=0.01 TNOM=17)\n", ""),
    "rm_tnom_t50": ("R1 a 0 RM 1k\n.model RM RES(TC1=0.01 TNOM=17)\n", ".temp 50\n"),
    "rm_tnom_tc2": ("R1 a 0 RM 1k\n.model RM R(TC1=0.01, TC2=1e-4, TNOM=7)\n", ""),
    "rm_tnom_only": ("R1 a 0 RM 1k\n.model RM RES(TNOM=17)\n", ""),
    "rm_tnom_r": ("R1 a 0 RM 1k\n.model RM RES(R=2 TC1=0.01 TNOM=17)\n", ".temp 40\n"),
    "rm_tc2_t50": ("R1 a 0 RM 1k\n.model RM RES(TC1=0.01 TC2=1e-4)\n", ".temp 50\n"),
    "rm_opt_tnom": ("R1 a 0 RM 1k\n.model RM RES(TC1=0.01)\n", ".options tnom=17\n"),
    "rm_opt_tnom_inst": ("R1 a 0 1k tc1=0.01\n", ".options tnom=17\n"),
    "rm_tce": ("R1 a 0 RM 1k\n.model RM RES(TCE=0.5)\n", ".temp 50\n"),
    "rm_tce27": ("R1 a 0 RM 1k\n.model RM RES(TCE=0.5)\n", ""),
    "rm_tce_tc1": ("R1 a 0 RM 1k\n.model RM RES(TCE=0.5 TC1=0.01)\n", ".temp 50\n"),
    "rm_tce_tnom": ("R1 a 0 RM 1k\n.model RM RES(TCE=0.5 TNOM=17)\n", ""),
    "rm_tce_inst": ("R1 a 0 1k tce=0.5\n", ".temp 50\n"),
    "rm_tc_list4": ("R1 a 0 1k tc = 0.01 1e-4 1e-6 1e-8\n", ".temp 50\n"),
    "rm_tc_list2sp": ("R1 a 0 1k tc = 0.01 1e-4\n", ".temp 50\n"),
    "rm_tc_list_comma": ("R1 a 0 1k tc=0.01,1e-4\n", ".temp 50\n"),
    "rm_tc3": ("R1 a 0 1k tc=0,0,1e-5\n", ".temp 50\n"),
    "rm_tc4": ("R1 a 0 1k tc=0,0,0,1e-6\n", ".temp 50\n"),
    "rm_tc_list_neg": ("R1 a 0 1k tc = 0 -.25u 0 30p noiseless\n", ".temp 127\n"),
    "rm_tc_list_par": (".param t1=0.01 t2=1e-4 t3=0 t4=0\nR1 a 0 1k tc = {t1} {t2} {t3} {t4} noiseless\n", ".temp 50\n"),
    "rm_tc3_eq": ("R1 a 0 1k tc1=0 tc2=0 tc3=1e-5\n", ".temp 50\n"),
    "rm_inst_temp": ("R1 a 0 1k tc1=0.01 temp=50\n", ""),
    "rm_model_inst_tc": ("R1 a 0 RM 1k tc1=0.02\n.model RM RES(TC1=0.01)\n", ".temp 50\n"),
    "rm_model_inst_temp": ("R1 a 0 RM 1k temp=50\n.model RM RES(TC1=0.01)\n", ""),
    "rm_rsh": ("R1 a 0 RM 1k\n.model RM R(RSH=10)\n", ""),
    "rm_level": ("R1 a 0 RM 1k\n.model RM R(LEVEL=2)\n", ""),
    "rm_ac": ("R1 a 0 1k AC 5k\n", ""),
    "rm_ac_eq": ("R1 a 0 1k ac=5k\n", ""),
    "rm_tnom_inst_tc": ("R1 a 0 RM 1k tc1=0.01\n.model RM RES(TNOM=17)\n", ""),
    "rm_tnom_inst_tce": ("R1 a 0 RM 1k tce=0.5\n.model RM RES(TNOM=17)\n", ""),
    "rm_tnom_inst_both": ("R1 a 0 RM 1k tc1=0.02\n.model RM RES(TC1=0.01 TNOM=17)\n", ".temp 50\n"),
    "rm_tce_tclist": ("R1 a 0 1k tc=0.01 tce=0.5\n", ".temp 50\n"),
    "rm_model_tc3": ("R1 a 0 RM 1k\n.model RM RES(TC1=0 TC2=0 TC3=1e-5)\n", ".temp 50\n"),
    "rm_model_tclist": ("R1 a 0 RM 1k\n.model RM RES(TC=0.01,1e-4)\n", ".temp 50\n"),
    "rm_model_foo": ("R1 a 0 RM 1k\n.model RM RES(FOO=3)\n", ""),
    "rm_model_foo_tc": ("R1 a 0 RM 1k\n.model RM RES(FOO=3 TC1=0.01)\n", ".temp 50\n"),
    "rm_rsh_lw": ("R1 a 0 RM L=10u W=1u\n.model RM R(RSH=10)\n", ""),
    "rm_rsh_val_lw": ("R1 a 0 RM 1k L=10u W=1u\n.model RM R(RSH=10)\n", ""),
    "rm_inst_tnom": ("R1 a 0 1k tc1=0.01 tnom=17\n", ""),
    "rm_inst_dtemp": ("R1 a 0 1k tc1=0.01 dtemp=10\n", ""),
    "rm_tce_neg": ("R1 a 0 1k tce=-0.5\n", ".temp 0\n"),
    "rm_tc5": ("R1 a 0 1k tc=0,0,0,0,1e-6\n", ".temp 50\n"),
    "rm_tc8": ("R1 a 0 1k tc=1e-3,0,0,0,0,0,0,1e-12\n", ".temp 50\n"),
    "rm_tnom_t_abs": ("R1 a 0 RM 1k\n.model RM RES(TC1=0.01 TNOM=17 T_ABS=50)\n", ""),
    "rm_tnom_temp_inst": ("R1 a 0 RM 1k temp=50\n.model RM RES(TC1=0.01 TNOM=17)\n", ""),
    "rm_ac_tran": ("R1 a 0 1k AC 5k tc1=0.01\n", ".temp 50\n"),
}.items():
    D[k] = f"* resistor model / tc: {k}\n" + RM + card + extra + RMM + ".end\n"

# ---------------------------------------------------------------- ls_*: .lib file section
LSM = OP + meas("I(V1)")
FILES["lss.lib"] = "* library with a section\n.lib sec\n.subckt lsub p q\nR1 p q 1k\n.ends lsub\n.endl sec\n"
FILES["lsplain.lib"] = "* plain library\n.subckt lsub p q\nR1 p q 1k\n.ends lsub\n"
D["ls_sec"] = "* .lib file section\nV1 a 0 1\nX1 a 0 lsub\n.lib lss.lib sec\n" + LSM + ".end\n"
D["ls_sec_dq"] = "* .lib \"file\" section\nV1 a 0 1\nX1 a 0 lsub\n.lib \"lss.lib\" sec\n" + LSM + ".end\n"
D["ls_sec_sq"] = "* .lib 'file' section\nV1 a 0 1\nX1 a 0 lsub\n.lib 'lss.lib' sec\n" + LSM + ".end\n"
D["ls_sec_plain"] = "* .lib plain-file section\nV1 a 0 1\nX1 a 0 lsub\n.lib lsplain.lib sec\n" + LSM + ".end\n"
D["ls_nosec"] = "* .lib of a file with a section, no section requested\nV1 a 0 1\nX1 a 0 lsub\n.lib lss.lib\n" + LSM + ".end\n"
FILES["lsinner.lib"] = "* library that reads another one with a section\n.lib lss.lib sec\n"
D["ls_sec_nested"] = "* .lib file section inside a .lib file\nV1 a 0 1\nX1 a 0 lsub\n.lib lsinner.lib\n" + LSM + ".end\n"
D["ls_sec_inc"] = "* .lib file section inside an .include file\nV1 a 0 1\nX1 a 0 lsub\n.include lsinner.lib\n" + LSM + ".end\n"
FILES["lspspice.lib"] = (
    "* PSpice library (PSpice dialect cards) that reads another library with a section\n"
    ".subckt psub p q PARAMS: k=1\nR1 p q {1k*k}\n.ends psub\n.lib lss.lib sec\n"
)
D["ls_sec_pspice"] = "* .lib file section inside a PSpice library\nV1 a 0 1\nX1 a 0 psub\n.lib lspspice.lib\n" + LSM + ".end\n"
FILES["lspspice2.lib"] = "* PSpice library without sections\n.subckt psub p q PARAMS: k=1\nR1 p q {1k*k}\n.ends psub\n"
FILES["lss2.lib"] = (
    "* library with two sections and a definition outside them\n.subckt lout p q\nR1 p q 3k\n.ends lout\n"
    ".lib s1\n.subckt lsub p q\nR1 p q 1k\n.ends lsub\n.endl s1\n"
    ".lib s2\n.subckt lsub p q\nR1 p q 2k\n.ends lsub\n.endl s2\n"
)
D["ls_sq_s2"] = "* .lib 'file' section: the second section\nV1 a 0 1\nX1 a 0 lsub\n.lib 'lss2.lib' s2\n" + LSM + ".end\n"
D["ls_sq_out"] = "* .lib 'file' section: a definition outside the sections\nV1 a 0 1\nX1 a 0 lout\n.lib 'lss2.lib' s2\n" + LSM + ".end\n"
D["ls_sq_missing"] = "* .lib 'file' with a missing section\nV1 a 0 1\nX1 a 0 lout\n.lib 'lss2.lib' s9\n" + LSM + ".end\n"
D["ls_sq_nosec"] = "* .lib 'file' without a section, file with sections\nV1 a 0 1\nX1 a 0 lout\n.lib 'lss2.lib'\n" + LSM + ".end\n"
D["ls_sq_plainfile"] = "* .lib 'file' section of a file without sections\nV1 a 0 1\nX1 a 0 lsub\n.lib 'lsplain.lib' sec\n" + LSM + ".end\n"
D["ls_sq_one"] = "* .lib 'file' of a plain file\nV1 a 0 1\nX1 a 0 lsub\n.lib 'lsplain.lib'\n" + LSM + ".end\n"
D["ls_dq_one"] = "* .lib \"file\" of a plain file\nV1 a 0 1\nX1 a 0 lsub\n.lib \"lsplain.lib\"\n" + LSM + ".end\n"
D["ls_inc_sec"] = "* .include file section\nV1 a 0 1\nX1 a 0 lsub\n.include lss.lib sec\n" + LSM + ".end\n"
D["ls_inc_sq_sec"] = "* .include 'file' section\nV1 a 0 1\nX1 a 0 lsub\n.include 'lss.lib' sec\n" + LSM + ".end\n"
D["ls_sq_s2_twice"] = "* .lib 'file' s1 and s2: the later definition\nV1 a 0 1\nX1 a 0 lsub\n.lib 'lss2.lib' s1\n.lib 'lss2.lib' s2\n" + LSM + ".end\n"
D["ls_pspice_ok"] = "* PSpice library read with .lib\nV1 a 0 1\nX1 a 0 psub\n.lib lspspice2.lib\n" + LSM + ".end\n"

# ---------------------------------------------------------------- wv_*: waveform value counts
WV = "R1 a 0 1k\n.tran 5u\n.options plotwinsize=0\n.meas tran x FIND V(a) AT=2.5u\n"
for fn, vals in {
    "pulse": ["0", "1", "1u", "1u", "1u", "1u", "4u", "3"],
    "sin": ["0.5", "1", "100k", "1u", "1k", "90", "3"],
    "exp": ["0", "1", "1u", "1u", "3u", "1u"],
    "sffm": ["0", "1", "100k", "2", "10k"],
    "pwl": ["0", "0", "1u", "1", "3u"],
}.items():
    for n in range(0, len(vals) + 1):
        args = " ".join(vals[:n])
        D[f"wv_{fn}{n}"] = f"* {fn.upper()} with {n} values\nV1 a 0 {fn.upper()}({args})\n" + WV + ".end\n"
for n in (1, 2, 3, 4):
    D[f"wv_ipulse{n}"] = f"* I PULSE with {n} values\nI1 0 a PULSE({' '.join(['0', '1m', '1u', '1u'][:n])})\n" + WV + ".end\n"
# Rpar=/Cpar= on an independent current source (LTspice: Unknown parameter)
D["i_rpar"] = "* probe: I source with Rpar\nI1 0 a 1m Rpar=1k\nR1 a 0 1k\n.op\n.end\n"
D["i_cpar"] = "* probe: I source with Cpar\nI1 0 a 1m Cpar=1n\nR1 a 0 1k\n.tran 1u\n.end\n"
D["i_rpar_dc"] = "* probe: I source with DC and Rpar\nI1 0 a DC 1m Rpar=1k\nR1 a 0 1k\n.op\n.end\n"
D["wv_pulse4_sp"] = "* PULSE with 4 values, no parenthesis\nV1 a 0 PULSE 0 1 1u 1u\n" + WV + ".end\n"

# ---------------------------------------------------------------- sp_*: parasitics on independent sources
# (T-d): LTspice knows Rser/Cpar on V only; on I (and Rpar on V) "Unknown parameter"
for n, card in {
    "sp_i_rpar": "I1 0 a 1m Rpar=1k",
    "sp_i_rser": "I1 0 a 1m Rser=1k",
    "sp_i_cpar": "I1 0 a PULSE(0 1m 0 1u 1u 1m 2m) Cpar=1u",
    "sp_v_rpar": "V1 a 0 1 Rpar=1k",
}.items():
    D[n] = f"* {n}\n{card}\nR1 a 0 1k\n.tran 0 1m 0 1u\n.meas tran va FIND V(a) AT=0.5m\n.end\n"


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for f in OUT.iterdir():
        f.unlink()
    for name, text in sorted(D.items()):
        (OUT / f"{name}.net").write_bytes(text.encode("latin-1"))
    for name, text in sorted(FILES.items()):
        (OUT / name).write_bytes(text.encode("latin-1"))
    print(f"{len(D)} decks, {len(FILES)} library files -> {OUT}")


if __name__ == "__main__":
    main()
