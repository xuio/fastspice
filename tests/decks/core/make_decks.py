#!/usr/bin/env python3
"""Write the core probe decks (tests/decks/core/*.net): LTspice behaviours the core implements
(tstart rows, .ic without uic, .nodeset, capacitor-only nodes, cshunt, startup).

    python3 tests/decks/core/make_decks.py
    FS_REMOTE_DIR=... <remote runner> 'python3 tests/decks/core/run_probes.py'
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent
OPT = ".options plotwinsize=0 numdgt=15\n"

DECKS = {
    "tstart": """* tstart > 0: is there a row exactly at tstart, and does tstart change the stepping?
V1 in 0 SIN(0 1 1k)
R1 in out 1k
C1 out 0 1u
.tran 0 3m 1.05m
""",
    "tstart_ref": """* tstart reference: tstart.net with tstart = 0
V1 in 0 SIN(0 1 1k)
R1 in out 1k
C1 out 0 1u
.tran 0 3m
""",
    "ic_hold": """* .ic without uic: how is the node held in the transient OP, released at step 1?
V1 a 0 5
R1 a out 1k
R2 out 0 1k
C1 out 0 1u
.ic V(out)=2
.tran 0 5m
""",
    "ic_hold2": """* .ic without uic, stiff load (1 ohm): hold strength from the OP deviation
V1 a 0 5
R1 a out 1
R2 out 0 1
C1 out 0 1u
.ic V(out)=2
.tran 0 20u
""",
    "ic_hold3": """* .ic without uic on an RC node and on a V-source node
V1 a 0 5
R1 a out 1
C1 out 0 1u
V2 b 0 3
R3 b 0 1k
.ic V(out)=2 V(b)=1
.tran 0 20u
""",
    "ic_hold4": """* .ic without uic on a node of an inductor branch and a resistor-only node
V1 a 0 5
L1 a out 1m Rser=0
R2 out 0 10
R4 a f 1k
R5 f 0 1k
.ic V(out)=1 V(f)=0.5
.tran 0 20u
""",
    "nodeset_bistable": """* .nodeset on a bistable node: v = 2 tanh(10 v); Newton from 0 stays at 0
R1 out 0 1k
B1 0 out I=2m*tanh(10*V(out))
C1 out 0 1n
.nodeset V(out)=1.5
.tran 0 1u
""",
    "nodeset_none": """* bistable node without .nodeset (reference for nodeset_bistable.net)
R1 out 0 1k
B1 0 out I=2m*tanh(10*V(out))
C1 out 0 1n
.tran 0 1u
""",
    "nodeset_linear": """* .nodeset on a linear divider: the hint must be released (V(out) = 2.5 at the OP)
V1 a 0 5
R1 a out 1k
R2 out 0 1k
C1 out 0 1u
.nodeset V(out)=1
.tran 0 1m
""",
    "caponly": """* capacitor-only node b (no DC path): what is V(b) at the OP?
V1 a 0 PULSE(1 2 1m 1u 1u 1m 4m)
C1 a b 1u
C2 b 0 3u
R1 a 0 1k
.tran 0 3m
""",
    "caponly_island": """* floating capacitor-only island {c, d} plus a capacitor-only node e below a source
V1 a 0 1
R1 a 0 1k
C1 c d 1u
C2 a e 1u
C3 e 0 1u
.tran 0 1m
""",
    "caponly_gmin": """* caponly.net with gmin=1e-9: are the OP shunts gmin-scaled?
V1 a 0 PULSE(1 2 1m 1u 1u 1m 4m)
C1 a b 1u
C2 b 0 3u
R1 a 0 1k
.options gmin=1e-9
.tran 0 3m
""",
    "caponly_r": """* capacitor node b tied to ground by 1 Gohm: is a gmin shunt still added?
V1 a 0 PULSE(1 2 1m 1u 1u 1m 4m)
C1 a b 1u
C2 b 0 3u
R3 b 0 1G
R1 a 0 1k
.tran 0 3m
""",
    "caponly_l": """* floating group joined by an inductor: b - L1 - c, both only capacitively tied
V1 a 0 PULSE(1 2 1m 1u 1u 1m 4m)
R1 a 0 1k
C1 a b 1u
L1 b c 1m
C2 c 0 3u
.tran 0 3m
""",
    "float_r": """* floating resistor-only island {x, y}: LTspice warns and computes the rest
V1 a 0 1
R1 a 0 1k
R2 x y 1k
.tran 0 1m
""",
    "float_r_isrc": """* floating R island with a current source across it: the island's common mode
V1 a 0 1
R1 a 0 1k
R2 x y 1k
I1 x y 1m
.tran 0 1m
""",
    "float_r_inject": """* current injected into a floating R island without return: the shunt value
V1 a 0 1
R1 a 0 1k
R2 x y 1k
I1 0 x 1p
.tran 0 1m
""",
    "float_r_uic": """* float_r_inject with uic: no OP, is the floating shunt (and the warning) there?
V1 a 0 1
R1 a 0 1k
R2 x y 1k
I1 0 x 1p
.tran 0 1m uic
""",
    "float_r_uic0": """* float_r with uic (R-only island, nothing injected)
V1 a 0 1
R1 a 0 1k
R2 x y 1k
.tran 0 1m uic
""",
    "float_r3_uic": """* float_r3 with uic: capacitor-coupled island, no OP
V1 a 0 PULSE(0 1 0.1m 1u 1u 1m 2m)
R1 a 0 1k
R2 x y 1k
R3 y z 2k
C3 a z 1u
.tran 0 1m uic
""",
    "float_gb": """* which current-output elements tie an island to ground for LTspice's floating check:
* {x,y} by a VCCS controlled elsewhere, {w,z} by a constant B current, {p,q} by a CCCS
V1 a 0 1
R1 a 0 1k
R2 x y 1k
G1 y 0 a 0 1m
R3 w z 1k
B1 z 0 I=1u
R4 p q 1k
F1 q 0 V1 1m
.tran 0 1m
""",
    "float_cic_uic": """* island {x,y} tied to ground only by a capacitor with IC=, uic: floating for LTspice?
* plus {w,z} tied by a plain capacitor, and {p,q} by a self-controlled B current
V1 a 0 1
R1 a 0 1k
R2 x y 1k
C2 y 0 1u IC=1
R3 w z 1k
C3 z 0 1u
R4 p q 1k
B4 q 0 I=V(q)/1k
.tran 0 1m uic
""",
    "float_cic": """* float_cic_uic without uic
V1 a 0 1
R1 a 0 1k
R2 x y 1k
C2 y 0 1u IC=1
R3 w z 1k
C3 z 0 1u
R4 p q 1k
B4 q 0 I=V(q)/1k
.tran 0 1m
""",
    "float_rc": """* floating R+C island {x, y}
V1 a 0 PULSE(0 1 0.1m 1u 1u 1m 2m)
R1 a 0 1k
R2 x y 1k
C2 x y 1u
.tran 0 1m
""",
    "float_vsrc": """* floating island with a voltage source inside: V2 x y and R2 x y
V1 a 0 1
R1 a 0 1k
V2 x y PULSE(0 1 0.1m 1u 1u 1m 2m)
R2 x y 1k
.tran 0 1m
""",
    "float_r3": """* floating three-node R island with a capacitor to a driven node on one side only
V1 a 0 PULSE(0 1 0.1m 1u 1u 1m 2m)
R1 a 0 1k
R2 x y 1k
R3 y z 2k
C3 a z 1u
.tran 0 1m
""",
    "cap_op_1f": """* 1 F capacitor on a 1k/1k divider: does a capacitor conduct C*1e-12 at the OP?
V1 a 0 5
R1 a out 1k
R2 out 0 1k
C1 out 0 1
V2 x 0 5
R3 x y 1k
R4 y 0 1k
C2 y 0 1k
.tran 0 1m
""",
    "nodeset_bistable2": """* .nodeset on a bistable node (v = 2 tanh(10 v)), with an unrelated source so the OP
* is not found by inspection
V2 x 0 1
R2 x 0 1k
R1 out 0 1k
B1 0 out I=2m*tanh(10*V(out))
C1 out 0 1n
.nodeset V(out)=1.5
.tran 0 1u
""",
    "nodeset_none2": """* nodeset_bistable2.net without the .nodeset
V2 x 0 1
R2 x 0 1k
R1 out 0 1k
B1 0 out I=2m*tanh(10*V(out))
C1 out 0 1n
.tran 0 1u
""",
    "cshunt": """* .options cshunt: does LTspice add C from every node to ground? (R-only network)
V1 a 0 PULSE(0 1 10u 1n 1n 1m 2m)
R1 a b 1k
R2 b 0 1k
E1 d 0 b 0 1
R4 d e 1k
R5 e 0 1meg
.options cshunt=10n
.tran 0 200u
""",
    "startup_rc": """* startup with an RC load on a DC source and a current source; PULSE untouched
V1 a 0 3
R1 a b 1k
C1 b 0 10n
I1 0 c 2m
R2 c 0 1k
V2 d 0 PULSE(0 1 10u 1u 1u 5u 20u)
R3 d 0 1k
.tran 0 60u startup
""",
}


def main() -> None:
    for name, body in DECKS.items():
        (HERE / f"{name}.net").write_text(body + OPT + ".end\n")
        print(name)


if __name__ == "__main__":
    main()
