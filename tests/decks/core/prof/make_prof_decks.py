#!/usr/bin/env python3
"""Profiling decks for the core: 1,000-2,000-element circuits built from public
building blocks, so cycles per point/iteration can be measured on the build host and compared over time.

    python3 tests/decks/core/prof/make_prof_decks.py      # writes the .net files next to it

- rlc2k:   RLC ladder, 700 sections (2,100 R/L/C), PULSE source: linear, LU and linear C/L.
- buck200: 200 synchronous bucks (LTspice SW pairs, L, C, R; 1,000 elements) on a shared gate.
- mixed:   120 cells of (diode rectifier + RC, B-source soft limiter, switch with L load), with
           per-cell phase shifted PULSE gates (1,440 elements): devices, B sources, events.
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent


def rlc2k() -> str:
    n = 700
    out = ["* rlc2k: RLC ladder, 700 sections (2,100 elements), PULSE source",
           "V1 n0 0 PULSE(0 1 1u 100n 100n 50u 100u)"]
    for k in range(1, n + 1):
        r = 10 + (k * 37) % 90
        l = (1 + (k * 13) % 9) * 1e-6
        c = (1 + (k * 7) % 5) * 1e-9
        out.append(f"R{k} n{k-1} m{k} {r}")
        out.append(f"L{k} m{k} n{k} {l:g}")
        out.append(f"C{k} n{k} 0 {c:g}")
    out.append(f"Rload n{n} 0 50")
    out += [".tran 0 200u", ".options plotwinsize=0", ".end"]
    return "\n".join(out) + "\n"


def buck200() -> str:
    n = 200
    out = ["* buck200: 200 synchronous bucks on a shared gate (1,000 elements)",
           "Vin vin 0 12",
           "Vg gate 0 PULSE(0 5 0 100n 100n 4.9u 10u)",
           ".model SWH SW(Ron=10m Roff=100meg Vt=2.5 Vh=0)",
           ".model SWL SW(Ron=10m Roff=100meg Vt=-2.5 Vh=0)"]
    for k in range(n):
        out.append(f"S{k}a vin sw{k} gate 0 SWH")
        out.append(f"S{k}b sw{k} 0 0 gate SWL")
        out.append(f"L{k} sw{k} out{k} {50 + k % 50}u")
        out.append(f"C{k} out{k} 0 {5 + k % 10}u")
        out.append(f"R{k} out{k} 0 {2 + k % 7}")
    out += [".tran 0 200u", ".options plotwinsize=0", ".end"]
    return "\n".join(out) + "\n"


def mixed() -> str:
    n = 120
    out = ["* mixed: 120 cells of diode rectifier, B-source limiter and switched L load",
           ".model DX D(Is=1e-14 N=1.2 Cjo=5p Rs=0.1)",
           ".model SW1 SW(Ron=50m Roff=10meg Vt=0.5 Vh=0.1)",
           "Vs src 0 SIN(0 10 50k)"]
    for k in range(n):
        d = (k % 20) * 0.5
        out.append(f"Vg{k} g{k} 0 PULSE(0 1 {d:g}u 200n 200n 4u 10u)")
        out.append(f"R{k}a src a{k} {100 + k % 13}")
        out.append(f"D{k} a{k} r{k} DX")
        out.append(f"C{k}r r{k} 0 {1 + k % 4}u")
        out.append(f"R{k}r r{k} 0 {1000 + 10 * k}")
        out.append(f"B{k} b{k} 0 V=5*tanh(V(r{k})/5)")
        out.append(f"R{k}b b{k} s{k} 100")
        out.append(f"S{k} s{k} l{k} g{k} 0 SW1")
        out.append(f"L{k} l{k} 0 {10 + k % 5}u")
        out.append(f"C{k}s s{k} 0 100p")
        out.append(f"R{k}s s{k} 0 10k")
    out += [".tran 0 100u", ".options plotwinsize=0", ".end"]
    return "\n".join(out) + "\n"


def main() -> None:
    for name, f in [("rlc2k", rlc2k), ("buck200", buck200), ("mixed", mixed)]:
        text = f()
        (HERE / f"{name}.net").write_text(text)
        print(name, sum(1 for l in text.splitlines() if l[:1].isalpha()), "elements")


if __name__ == "__main__":
    main()
