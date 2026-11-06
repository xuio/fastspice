#!/usr/bin/env python3
"""Generate the open-item probe decks: parameter combinations
LTspice may reject, threshold equality, the INV keyword, gates without inputs, COUNTER cycles.

  python3 tests/decks/ltadev/open/gen_open.py      (writes o*.net next to this file)

Each deck that may be fatal holds one A-device so LTspice's "Fatal Error" names the case.
"""
from pathlib import Path

D = Path(__file__).resolve().parent
HEAD = "* ltadev open-item probe {name}: {what}\nVt t 0 PWL(0 0 1u 0 1.0001u 5)\n"
TAIL = "RL_o o 0 1k\nRL_nb nb 0 1Meg\n.tran 0 2u 0 1n\n.options plotwinsize=0 numdgt=15\n.end\n"

COMBOS = {
    "o01": ("Tau with Trise", "Tau=50n Trise=10n"),
    "o02": ("Cout with Trise", "Cout=1n Trise=10n"),
    "o03": ("Rhigh with Trise", "Rhigh=10 Trise=10n"),
    "o04": ("Rlow with Trise", "Rlow=10 Trise=10n"),
    "o05": ("Tfall without Trise", "Tfall=10n"),
    "o06": ("Trise with Tfall=0", "Trise=10n Tfall=0"),
    "o07": ("Rhigh/Rlow with Tau", "Rhigh=10 Rlow=100 Tau=50n"),
    "o08": ("Rhigh/Rlow with Cout", "Rhigh=10 Rlow=100 Cout=1n"),
    "o09": ("unknown parameter", "foo=1"),
    "o10": ("Vhigh below Vlow", "Vhigh=0 Vlow=5"),
    "o11": ("negative Td", "Td=-1n"),
    "o12": ("Rhigh=0", "Rhigh=0 Rlow=10"),
    "o13": ("cycles on BUF", "cycles=3"),
    "o14": ("Vt/Vh on BUF", "Vt=1 Vh=0.5"),
    "o15": ("tripdt with Trise", "tripdt=1n Trise=10n"),
    "o16": ("negative Rout", "Rout=-10"),
    "o17": ("Trise=0 Tfall=0 explicit with Rout", "Trise=0 Tfall=0 Rout=10"),
    "o18": ("Cout with Tau", "Cout=1n Tau=50n"),
}

for name, (what, params) in COMBOS.items():
    (D / f"{name}.net").write_text(HEAD.format(name=name, what=what)
                                   + f"A1 t 0 0 0 0 nb o 0 BUF Vhigh=5 Ref=2.5 {params}\n" + TAIL)

# semantics that are not fatal: one deck, many instances
(D / "o20.net").write_text("""* ltadev open-item probe o20: threshold equality, gates without inputs, removed flop pins, Vt on BUF
Vh h 0 2.5
Vi i5 0 5
Vz z 0 0
Vr r 0 PWL(0 0 1u 5)
A1 h 0 0 0 0 nb1 o1 0 BUF Vhigh=5 Ref=2.5
A2 h h 0 0 0 nb2 o2 0 AND Vhigh=5 Ref=2.5
A3 h 0 0 0 0 nb3 o3 0 SCHMITT Vhigh=5 Vt=2 Vh=0.5
A4 h 0 0 0 0 nb4 o4 0 SCHMITT Vhigh=5 Vt=3 Vh=0.5
A5 0 0 0 0 0 nb5 o5 0 AND Vhigh=5
A6 0 0 0 0 0 nb6 o6 0 OR Vhigh=5
A7 0 0 0 0 0 nb7 o7 0 XOR Vhigh=5
A8 i5 0 0 0 0 nb8 o8 0 SRFLOP Vhigh=5 Ref=2.5
A9 0 i5 0 0 0 nb9 o9 0 SRFLOP Vhigh=5 Ref=2.5
A10 0 0 0 0 0 nb10 o10 0 COUNTER Vhigh=5 Ref=2.5 cycles=2
A11 r 0 0 0 0 nb11 o11 0 BUF Vhigh=5 Ref=2.5 Vt=1 Vh=0.5
A12 r z 0 0 0 nb12 o12 0 XOR Vhigh=5 Ref=2.5
A13 h 0 h 0 0 nb13 o13 0 DFLOP Vhigh=5 Ref=2.5
""" + "".join(f"RL_o{k} o{k} 0 1Meg\nRL_nb{k} nb{k} 0 1Meg\n" for k in range(1, 14))
    + ".tran 0 2u 0 1n\n.options plotwinsize=0 numdgt=15\n.end\n")

# COUNTER cycles edge values, DFLOP without D, SRFLOP/COUNTER extra pins (each may be fatal)
EXTRA = {
    "o21": ("COUNTER cycles=1", "A1 t 0 0 0 0 nb o 0 COUNTER Vhigh=5 Ref=2.5 cycles=1"),
    "o22": ("COUNTER cycles=2.5", "A1 t 0 0 0 0 nb o 0 COUNTER Vhigh=5 Ref=2.5 cycles=2.5"),
    "o23": ("COUNTER without cycles", "A1 t 0 0 0 0 nb o 0 COUNTER Vhigh=5 Ref=2.5"),
    "o24": ("DFLOP with D tied to com", "A1 0 0 t 0 0 nb o 0 DFLOP Vhigh=5 Ref=2.5"),
    "o25": ("DFLOP without clock", "A1 t 0 0 0 0 nb o 0 DFLOP Vhigh=5 Ref=2.5"),
    "o26": ("INV keyword", "A1 t 0 0 0 0 nb o 0 INV Vhigh=5 Ref=2.5"),
}
for name, (what, line) in EXTRA.items():
    (D / f"{name}.net").write_text(HEAD.format(name=name, what=what) + line + "\n" + TAIL)
