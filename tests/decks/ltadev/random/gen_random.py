#!/usr/bin/env python3
"""Seeded random A-device gate networks.

  python3 tests/decks/ltadev/random/gen_random.py      (writes r<seed>.net next to this file)

Each deck: 4 PULSE sources with edges on a 20 ns grid, 10 A-devices in a DAG (inputs from sources
or earlier outputs, Q or _Q), types AND/OR/XOR/BUF/SCHMITT/DFLOP/SRFLOP/COUNTER, Td in {0, 10n,
30n} (odd multiples of 10 ns, so glitch widths, which are multiples of 20 ns up to slewing and
detection delays, never sit within a few ns of a Td), optional slewing (1-5 ns), explicit Rout,
Cout and 100 Ohm loads. Comparison: same edge sequence per node, instants within max(1 ns, tmax).
"""
import random
from pathlib import Path

D = Path(__file__).resolve().parent
SEEDS = range(1, 9)


def deck(seed: int) -> str:
    rnd = random.Random(seed)
    lines = [f"* ltadev random gate network r{seed} (gen_random.py, seed {seed})"]
    nets = []
    for k in range(4):
        per = 20e-9 * rnd.randint(10, 40)
        pw = 20e-9 * rnd.randint(3, int(per / 20e-9) - 3)
        td = 20e-9 * rnd.randint(1, 20)
        lines.append(f"V{k} s{k} 0 PULSE(0 5 {td:.4g} 1n 1n {pw:.4g} {per:.4g})")
        nets.append(f"s{k}")
    loads = []
    for k in range(10):
        ty = rnd.choice(["AND", "OR", "XOR", "BUF", "SCHMITT", "DFLOP", "AND", "OR", "XOR", "SRFLOP",
                         "COUNTER"])
        pins = ["0"] * 5
        if ty in ("AND", "OR", "XOR"):
            for p in rnd.sample(range(5), rnd.choice([2, 2, 3])):
                pins[p] = rnd.choice(nets)
        elif ty in ("BUF", "SCHMITT", "COUNTER"):
            pins[0] = rnd.choice(nets)
        elif ty == "DFLOP":
            pins[0], pins[2] = rnd.sample(nets, 2)
        elif ty == "SRFLOP":
            pins[0], pins[1] = rnd.sample(nets, 2)
        q, qn = f"q{k}", f"qn{k}"
        params = "Vhigh=5 Vlow=0"
        params += " Vt=2.5 Vh=0.5" if ty == "SCHMITT" else " Ref=2.5"
        if ty == "COUNTER":
            params += f" cycles={rnd.randint(2, 5)}"
        else:
            params += f" Td={rnd.choice(['0', '0', '10n', '30n'])}"
        stage = rnd.random()
        if stage < 0.5:
            tr = rnd.choice(["1n", "2n", "5n"])
            params += f" Trise={tr} Tfall={rnd.choice(['1n', '2n', tr])}"
            if rnd.random() < 0.3:
                params += " Rout=10"
        elif stage < 0.7:
            params += f" Rout={rnd.choice(['1', '10', '50'])}"
        elif stage < 0.85:
            params += f" Rout=10 Cout={rnd.choice(['10p', '50p'])}"
        lines.append(f"A{k} {' '.join(pins)} {qn} {q} 0 {ty} {params}")
        loads.append(f"RL_{q} {q} 0 {rnd.choice(['1Meg', '1Meg', '100'])}")
        loads.append(f"RL_{qn} {qn} 0 1Meg")
        nets += [q, qn]
    lines += loads
    lines += [".tran 0 3u 0 0.5n", ".options plotwinsize=0 numdgt=15", ".end", ""]
    return "\n".join(lines)


for s in SEEDS:
    (D / f"r{s}.net").write_text(deck(s))
