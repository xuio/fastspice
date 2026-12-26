#!/usr/bin/env python3
"""Write the probe decks (R/C/L model name after the value, T_ABS of D, Q, M
and R models) next to this script. References: scripts/ltspice_capture.py into
tests/fixtures/ltspice/front/pscompat; test: crates/fs-cli/tests/e2e_pscompat.rs."""
from pathlib import Path

HERE = Path(__file__).parent


def deck(name: str, body: str) -> None:
    text = f"* {name}\n.options numdgt=15 plotwinsize=0\n{body}\n.end\n"
    (HERE / f"{name}.net").write_text(text)


def main() -> None:
    for name, line, model in [
        ("rc_r_mv", "RMOD 100", ".model RMOD RES(R=2 TC1=1m)"),
        ("rc_r_vm", "100 RMOD", ".model RMOD RES(R=2 TC1=1m)"),
        ("rc_r_vm_tc", "100 RMOD", ".model RMOD RES(TC1=1m)"),
        ("rc_r_vm_temp", "100 RMOD temp=50 tc=2m", ".model RMOD RES(R=2 TC1=1m)"),
        ("rc_r_tc_vm", "100 tc=2m RMOD", ".model RMOD RES(R=2 TC1=1m)"),
        ("rc_r_vm_tabs", "100 RMOD", ".model RMOD RES(TC1=1m T_ABS=125)"),
        ("rc_r_unknown", "100 NOSUCH", ""),
        ("rc_r_diode", "100 DX", ".model DX D(IS=1f)"),
        ("rc_tabs", "RMOD 100", ".model RMOD RES(TC1=1m T_ABS=125)"),
        ("rc_tabs_temp", "RMOD 100 temp=50", ".model RMOD RES(TC1=1m T_ABS=125)"),
    ]:
        deck(name, f"V1 a 0 1\nR1 a 0 {line}\n{model}\n.temp 85\n.op")
    for name, line, model in [
        ("rc_c_mv", "C1 a 0 CMOD 1u", ".model CMOD CAP(C=2)"),
        ("rc_c_vm", "C1 a 0 1u CMOD", ".model CMOD CAP(C=2)"),
        ("rc_l_rser_vm", "L1 a 0 1m Rser=1 LMOD", ".model LMOD IND(L=2)"),
        ("rc_l_vm", "L1 a 0 1m LMOD Rser=1", ".model LMOD IND(L=2)"),
    ]:
        deck(name, f"V1 a 0 AC 1\n{line}\n{model}\n.ac lin 1 1k 1k")

    mos = "V1 d 0 5\nV2 g 0 3\nM1 d g 0 0 MX L=10u W=10u"
    devices = {
        "d": ("V1 a 0 0.6\nD1 a 0 MX", "D(IS=1f"),
        "q": ("V1 c 0 5\nV2 b 0 0.65\nQ1 c b 0 MX", "NPN(IS=1f BF=100 VAF=50"),
        "m1": (mos, "NMOS(LEVEL=1 VTO=1 KP=1m"),
        "m2": (mos, "NMOS(LEVEL=2 VTO=1 KP=50u"),
        "m3": (mos, "NMOS(LEVEL=3 VTO=1 KP=50u"),
        "vd": ("V1 d 0 5\nV2 g 0 3\nM1 d g 0 MX", "VDMOS(VTO=1 KP=1"),
        "b3": ("V1 d 0 2\nV2 g 0 2\nM1 d g 0 0 MX L=1u W=1u PD=4u PS=4u", "NMOS(LEVEL=8"),
    }
    for k, (lines, model) in devices.items():
        deck(f"ta_{k}", f"{lines}\n.model MX {model} T_ABS=85)\n.temp 50\n.op")
        if k != "b3":
            deck(f"ta_{k}_temp", f"{lines} temp=100\n.model MX {model} T_ABS=85)\n.op")
    lines, model = devices["d"]
    deck("ta_d_step", f"{lines}\n.model MX {model} T_ABS=85)\n.step temp list 0 100\n.op")


if __name__ == "__main__":
    main()
