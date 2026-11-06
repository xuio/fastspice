#!/usr/bin/env python3
"""Write the A-device parameter probes into this directory: one deck per
question (several instances per deck, each on its own output nodes). All content is synthetic.

  python3 tests/decks/front/fe2/adev2/make_adev2.py
  local-lt.sh 'python3 scripts/ltspice_capture.py tests/decks/front/fe2/adev2 tests/fixtures/ltspice/front/fe2/adev2'

Groups:
- ic_*: the `ic` parameter (initial output state) per type, its value reading, with Td,
  slewing and uic;
- tf_*: tripdt on DFLOP/SRFLOP/COUNTER;
- ar_*: the `areset` flag;
- other groups as listed at their definitions.

Every output pin carries a 1 MΩ load (`RL_<node>`); only the outputs are saved.
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent
D: dict[str, str] = {}


def deck(name: str, title: str, body: str, tran: str = ".tran 0 2u 0 10n", extra: str = "") -> None:
    """A deck with A-devices `A<k> ... qb<k> q<k> ...` in `body`; loads on every q/qb node,
    which are the only saved vectors (small fixtures)."""
    loads, outs = [], []
    for ln in body.splitlines():
        t = ln.split()
        if t and t[0].upper().startswith("A") and len(t) > 9:
            com = t[8]
            for n in (t[6], t[7]):
                if n != com and n != "0" and n not in outs:
                    outs.append(n)
                    loads.append(f"RL_{n} {n} {com} 1Meg\n")
    D[name] = (
        f"* adev2 probe {name}: {title}\n"
        + body.strip()
        + "\n"
        + "".join(loads)
        + tran
        + "\n.options plotwinsize=0\n"
        + ".save " + " ".join(f"V({n})" for n in outs) + "\n"
        + extra
        + ".end\n"
    )


SRC = "Vz z 0 0\nVh h 0 5\nVm m 0 2.5\n"

# ---------------------------------------------------------------- ic_*: initial state
GATES_IC = """
A1 z 0 0 0 0 qb1 q1 0 AND ic=1{td}
A2 h 0 0 0 0 qb2 q2 0 AND ic=0{td}
A3 z 0 0 0 0 qb3 q3 0 OR ic=1{td}
A4 h 0 0 0 0 qb4 q4 0 BUF ic=0{td}
A5 z 0 0 0 0 qb5 q5 0 XOR ic=1{td}
A6 h z 0 0 0 qb6 q6 0 XOR ic=0{td}
A7 z 0 0 0 0 qb7 q7 0 BUF Vhigh=5 Ref=0.5 ic=1{td}
A8 z 0 0 0 0 qb8 q8 0 BUF Vhigh=5 ic=5{td}
A9 z 0 0 0 0 qb9 q9 0 BUF Vhigh=5 Ref=1 ic=5{td}
A10 n 0 0 0 0 qb10 q10 0 BUF Vlow=-3 ic=-2{td}
A11 n 0 0 0 0 qb11 q11 0 BUF Vlow=-3 ic=0{td}
A12 n 0 0 0 0 qb12 q12 0 OR Vhigh=1.5 Vlow=-1 ic=0.3{td}
A13 h 0 0 0 0 qb13 q13 0 AND ic=1{td}
A14 h z 0 0 0 qb14 q14 0 XOR ic=1{td}
A15 z 0 0 0 0 qb15 q15 0 BUF Vhigh=5 Ref=0.99 ic=0.995{td}
A16 z 0 0 0 0 qb16 q16 0 BUF Ref=0.3 ic=0.3{td}
A17 n 0 0 0 0 qb17 q17 0 BUF Vlow=-1 ic=-0.5{td}
A18 n 0 0 0 0 qb18 q18 0 BUF Vlow=-1 Ref=-0.01 ic=-0.5{td}
"""
deck(
    "ic_gates",
    "gates with ic (Td = 0): OP value against Ref and the levels, then the input function",
    SRC + "Vn n 0 -3\n" + GATES_IC.format(td=""),
)
deck(
    "ic_gates_td",
    "gates with ic and Td = 100n",
    SRC + "Vn n 0 -3\n" + GATES_IC.format(td=" Td=100n"),
)
deck(
    "ic_schmitt",
    "SCHMITT with ic: inside the band, below, above, and a falling ramp",
    SRC
    + """
Vr r 0 PWL(0 2.5 1u 2.5 2u 0)
Vu u 0 PWL(0 2.5 1u 2.5 2u 5)
Vn n 0 -3
A1 m 0 0 0 0 qb1 q1 0 SCHMITT Vhigh=5 Vt=2.5 Vh=1 ic=5
A2 m 0 0 0 0 qb2 q2 0 SCHMITT Vhigh=5 Vt=2.5 Vh=1 ic=0
A3 z 0 0 0 0 qb3 q3 0 SCHMITT Vhigh=5 Vt=2.5 Vh=1 ic=5
A4 h 0 0 0 0 qb4 q4 0 SCHMITT Vhigh=5 Vt=2.5 Vh=1 ic=0
A5 m 0 0 0 0 qb5 q5 0 SCHMITT Vhigh=5 Vt=2.5 Vh=1
A6 r 0 0 0 0 qb6 q6 0 SCHMITT Vhigh=5 Vt=2.5 Vh=1 ic=5
A7 u 0 0 0 0 qb7 q7 0 SCHMITT Vhigh=5 Vt=2.5 Vh=1 ic=0
A8 m 0 0 0 0 qb8 q8 0 SCHMITT Vhigh=5 Vt=2.5 Vh=1 ic=5 Td=100n
A9 n 0 0 0 0 qb9 q9 0 SCHMITT Vlow=-3 Vt=-3 Vh=0.5 ic=-2
A10 m 0 0 0 0 qb10 q10 0 SCHMITT Vhigh=5 Ref=1 Vt=2.5 Vh=1 ic=1.5
""",
)
deck(
    "ic_flops",
    "DFLOP/SRFLOP with ic: hold until a clock, reset/set at the first point, clock high at OP",
    SRC
    + """
Vc c 0 PULSE(0 5 1u 1n 1n 0.5u 2u)
A1 z 0 c 0 0 qb1 q1 0 DFLOP Vhigh=5 ic=5
A2 h 0 c 0 0 qb2 q2 0 DFLOP Vhigh=5 ic=0
A3 z z 0 0 0 qb3 q3 0 SRFLOP Vhigh=5 ic=5
A4 z h 0 0 0 qb4 q4 0 SRFLOP Vhigh=5 ic=5
A5 h z 0 0 0 qb5 q5 0 SRFLOP Vhigh=5 ic=0
A6 z 0 z h z qb6 q6 0 DFLOP Vhigh=5 ic=0
A7 z 0 h z z qb7 q7 0 DFLOP Vhigh=5 ic=5
A8 z 0 z z h qb8 q8 0 DFLOP Vhigh=5 ic=5
A9 h 0 c 0 0 qb9 q9 0 DFLOP Vhigh=5 ic=5 Td=100n
A10 z z 0 0 0 qb10 q10 0 SRFLOP Vhigh=5 ic=5 Td=100n
A11 z 0 0 0 0 qb11 q11 0 DFLOP Vhigh=5 ic=0 Td=100n
A12 z z 0 0 0 qb12 q12 0 SRFLOP Vhigh=5 ic=0 Td=100n
A13 h 0 c 0 0 qb13 q13 0 DFLOP Vhigh=5 Td=100n
""",
)
deck(
    "ic_values",
    "reading of the ic value (DFLOP holding; SCHMITT inside its band), Vhigh = 5, Ref = 2.5",
    SRC
    + """
A1 z 0 0 0 0 qb1 q1 0 DFLOP Vhigh=5 ic=0.4
A2 z 0 0 0 0 qb2 q2 0 DFLOP Vhigh=5 ic=0.5
A3 z 0 0 0 0 qb3 q3 0 DFLOP Vhigh=5 ic=0.6
A4 z 0 0 0 0 qb4 q4 0 DFLOP Vhigh=5 ic=2.4
A5 z 0 0 0 0 qb5 q5 0 DFLOP Vhigh=5 ic=2.6
A6 z 0 0 0 0 qb6 q6 0 DFLOP Vhigh=5 ic=-1
A7 z 0 0 0 0 qb7 q7 0 DFLOP Vhigh=5 ic=7.5
A8 z 0 0 0 0 qb8 q8 0 DFLOP Vhigh=5 ic=22m
A9 m 0 0 0 0 qb9 q9 0 SCHMITT Vhigh=5 Vt=2.5 Vh=1 ic=0.4
A10 m 0 0 0 0 qb10 q10 0 SCHMITT Vhigh=5 Vt=2.5 Vh=1 ic=0.6
A11 m 0 0 0 0 qb11 q11 0 SCHMITT Vhigh=5 Vt=2.5 Vh=1 ic=-6
A12 m 0 0 0 0 qb12 q12 0 SCHMITT Vhigh=5 Vt=2.5 Vh=1 ic=22m
A13 z 0 0 0 0 qb13 q13 0 DFLOP ic=0.4
A14 z 0 0 0 0 qb14 q14 0 DFLOP ic=0.5
A15 z 0 0 0 0 qb15 q15 0 DFLOP ic=0.6
A16 z 0 0 0 0 qb16 q16 0 DFLOP ic=1e-9
""",
    tran=".tran 0 1u 0 5n",
)
deck(
    "ic_slew",
    "ic with the slewing stage and with Tau",
    SRC
    + """
A1 z 0 0 0 0 qb1 q1 0 AND Vhigh=5 Ref=0.5 ic=5 Trise=100n
A2 h 0 0 0 0 qb2 q2 0 AND Vhigh=5 ic=0 Trise=100n Tfall=50n
A3 m 0 0 0 0 qb3 q3 0 SCHMITT Vhigh=5 Vt=2.5 Vh=1 ic=5 Trise=100n
A4 z 0 0 0 0 qb4 q4 0 BUF Vhigh=5 Ref=0.5 ic=5 Tau=100n Rout=100
A5 z 0 0 0 0 qb5 q5 0 DFLOP Vhigh=5 ic=5 Trise=100n
""",
)
deck(
    "ic_uic",
    "ic with .tran uic",
    SRC
    + """
A1 z 0 0 0 0 qb1 q1 0 AND ic=1
A2 m 0 0 0 0 qb2 q2 0 SCHMITT Vhigh=5 Vt=2.5 Vh=1 ic=5
A3 z 0 0 0 0 qb3 q3 0 DFLOP Vhigh=5 ic=5
A4 h 0 0 0 0 qb4 q4 0 BUF ic=0 Td=100n
A5 z 0 0 0 0 qb5 q5 0 BUF ic=1 Td=100n
A6 z z 0 0 0 qb6 q6 0 SRFLOP ic=1 Td=100n
""",
    tran=".tran 0 1u 0 5n uic",
)
deck(
    "ic_thr",
    "the threshold ic is compared with: Ref, the level midpoint, Vt, Vt+Vh; equality",
    SRC
    + """
A1 z 0 0 0 0 qb1 q1 0 DFLOP Vhigh=5 Ref=1 ic=2
A2 z 0 0 0 0 qb2 q2 0 DFLOP Vhigh=5 Ref=1 ic=0.9
A3 z 0 0 0 0 qb3 q3 0 DFLOP Vhigh=5 Ref=1 ic=1
A4 z 0 0 0 0 qb4 q4 0 DFLOP Vhigh=5 Ref=4 ic=3
A5 z 0 0 0 0 qb5 q5 0 DFLOP Vhigh=1 Vlow=-1 ic=0.1
A6 z 0 0 0 0 qb6 q6 0 DFLOP Vhigh=1 Vlow=-1 ic=-0.1
A7 z 0 0 0 0 qb7 q7 0 DFLOP Vhigh=1 Vlow=-1 ic=0
A8 z 0 0 0 0 qb8 q8 0 DFLOP Vhigh=5 Vt=1 ic=2
A9 m 0 0 0 0 qb9 q9 0 SCHMITT Vhigh=5 Vt=2.5 Vh=1 Ref=1 ic=2
A10 m 0 0 0 0 qb10 q10 0 SCHMITT Vhigh=5 Vt=2 Vh=1 ic=2.2
A11 m 0 0 0 0 qb11 q11 0 SCHMITT Vhigh=5 Vt=2 Vh=1 ic=2.8
A12 m 0 0 0 0 qb12 q12 0 SCHMITT Vhigh=5 Vt=3 Vh=1 ic=2.8
A13 z z 0 0 0 qb13 q13 0 SRFLOP Vhigh=5 Ref=1 ic=2
A14 z 0 0 0 0 qb14 q14 0 DFLOP Vhigh=5 Vlow=1 ic=2.8
A15 z 0 0 0 0 qb15 q15 0 DFLOP Vhigh=5 Vlow=1 ic=3.2
A16 m 0 0 0 0 qb16 q16 0 SCHMITT Vhigh=5 Vt=2 Vh=1 ic=2
A17 z 0 0 0 0 qb17 q17 0 DFLOP Vhigh=0.3 Ref=0.1 ic=0.1
A18 m 0 0 0 0 qb18 q18 0 SCHMITT Vhigh=5 Vt=2 Vh=1 ic=3
""",
    tran=".tran 0 1u 0 5n",
)

# ---------------------------------------------------------------- tf_*: tripdt on flops/COUNTER
# Slow input ramps on 100 ns steps (as ltadev t06): each input crosses Ref = 0.5 once per
# direction at a time well inside a step; the step across each crossing shows the bound.
def ramp(t0: float, t1: float, up: bool = True) -> str:
    a, b = ("0", "1") if up else ("1", "0")
    return f"PWL(0 {a} {t0}u {a} {t0 + 0.1}u {b} {t1}u {b} {t1 + 0.1}u {a})"


TF_TRAN = ".tran 0 60u 0 100n"
deck(
    "tf_dflop",
    "DFLOP tripdt=1n: CLK crossings (10.05u up, 30.05u down), D (20.05u, 40.05u)",
    f"Vc c 0 {ramp(10.0006, 30.0006)}\nVd d 0 {ramp(20.0006, 40.0006)}\n"
    "A1 d 0 c 0 0 qb1 q1 0 DFLOP tripdt=1n\n",
    tran=TF_TRAN,
)
deck(
    "tf_dflop_pc",
    "DFLOP tripdt=1n: PRE crossings (10.05u, 30.05u), CLR (20.05u, 40.05u)",
    f"Vp p 0 {ramp(10.0006, 30.0006)}\nVr r 0 {ramp(20.0006, 40.0006)}\n"
    "A1 0 0 0 p r qb1 q1 0 DFLOP tripdt=1n\n",
    tran=TF_TRAN,
)
deck(
    "tf_srflop",
    "SRFLOP tripdt=1n: S crossings (10.05u, 30.05u), R (20.05u, 40.05u)",
    f"Vs s 0 {ramp(10.0006, 30.0006)}\nVr r 0 {ramp(20.0006, 40.0006)}\n"
    "A1 s r 0 0 0 qb1 q1 0 SRFLOP tripdt=1n\n",
    tran=TF_TRAN,
)
deck(
    "tf_counter",
    "COUNTER tripdt=1n: CLK crossings (10.05u up, 30.05u down)",
    f"Vc c 0 {ramp(10.0006, 30.0006)}\n" "A1 c 0 0 0 0 qb1 q1 0 COUNTER cycles=2 tripdt=1n\n",
    tran=TF_TRAN,
)
deck(
    "tf_gates",
    "AND tripdt=1n: input a crosses (10.05u, 30.05u) while b is low (no output change), "
    "then b crosses (20.05u, 40.05u) while a is low",
    f"Va a 0 {ramp(10.0006, 30.0006)}\nVb b 0 {ramp(20.0006, 40.0006)}\n"
    "Vy y 0 PWL(0 0 45u 0 45.1u 1)\n"
    "A1 a y 0 0 0 qb1 q1 0 AND tripdt=1n\nA2 b 0 0 0 0 qb2 q2 0 BUF tripdt=1n\n",
    tran=TF_TRAN,
)
deck(
    "ar_tripdt",
    "SRFLOP tripdt=1n areset: as tf_srflop with the flag",
    f"Vs s 0 {ramp(10.0006, 30.0006)}\nVr r 0 {ramp(20.0006, 40.0006)}\n"
    "A1 s r 0 0 0 qb1 q1 0 SRFLOP tripdt=1n areset\n",
    tran=TF_TRAN,
)
deck(
    "tf_none",
    "reference without tripdt: DFLOP CLK and D crossings on 100 ns steps",
    f"Vc c 0 {ramp(10.0006, 30.0006)}\nVd d 0 {ramp(20.0006, 40.0006)}\n"
    "A1 d 0 c 0 0 qb1 q1 0 DFLOP\n",
    tran=TF_TRAN,
)

# ---------------------------------------------------------------- ar_*: the areset flag
AR_SRC = (
    "Vh h 0 1\nVc c 0 PULSE(0 1 1u 1n 1n 0.5u 2u)\nVd d 0 PULSE(0 1 0.2u 1n 1n 3u 6u)\n"
    "Vs s 0 PULSE(0 1 1u 1n 1n 0.3u 2u)\nVr r 0 PULSE(0 1 1.5u 1n 1n 0.2u 2u)\n"
)
deck(
    "ar_dflop",
    "DFLOP with areset, with and without Td, against the plain DFLOP",
    AR_SRC
    + """
A1 h 0 c 0 0 qb1 q1 0 DFLOP Td=100n areset
A2 h 0 c 0 0 qb2 q2 0 DFLOP Td=100n
A3 h 0 c 0 0 qb3 q3 0 DFLOP areset
A4 d 0 c 0 0 qb4 q4 0 DFLOP Td=100n areset
A5 d 0 c 0 0 qb5 q5 0 DFLOP Td=100n
A6 h 0 c 0 0 qb6 q6 0 DFLOP Td=100n areset ic=1
""",
    tran=".tran 0 8u 0 10n",
)
deck(
    "ar_srflop",
    "SRFLOP with areset, with and without Td",
    AR_SRC
    + """
A1 s r 0 0 0 qb1 q1 0 SRFLOP Td=100n areset
A2 s r 0 0 0 qb2 q2 0 SRFLOP Td=100n
A3 s r 0 0 0 qb3 q3 0 SRFLOP areset
A4 s 0 0 0 0 qb4 q4 0 SRFLOP Td=100n areset
A5 s 0 0 0 0 qb5 q5 0 SRFLOP areset
""",
    tran=".tran 0 8u 0 10n",
)
deck(
    "ar_start",
    "areset and the start of the delay line after the OP (ic, Td)",
    "Vz z 0 0\nVh h 0 1\nVc c 0 PULSE(0 1 1u 1n 1n 0.5u 2u)\n"
    + """
A1 z 0 0 0 0 qb1 q1 0 DFLOP ic=1 Td=100n areset
A2 z 0 0 0 0 qb2 q2 0 DFLOP ic=1 Td=100n
A3 z z 0 0 0 qb3 q3 0 SRFLOP ic=1 Td=100n areset
A4 z z 0 0 0 qb4 q4 0 SRFLOP ic=1 Td=100n
A5 z 0 c 0 0 qb5 q5 0 DFLOP ic=1 areset
A6 z 0 c 0 0 qb6 q6 0 DFLOP ic=1 Td=100n areset
A7 h 0 0 0 0 qb7 q7 0 DFLOP Td=100n areset
A8 z 0 h 0 0 qb8 q8 0 DFLOP ic=1 Td=100n areset
A9 z 0 h 0 0 qb9 q9 0 DFLOP ic=1 Td=100n
""",
    tran=".tran 0 4u 0 10n",
)
deck(
    "ar_async",
    "areset with PRE/CLR, overlapping S and R; against the same flops without it",
    AR_SRC
    + "Vs2 s2 0 PULSE(0 1 1u 1n 1n 0.8u 2u)\n"
    + """
A1 h 0 c 0 r qb1 q1 0 DFLOP Td=100n areset
A2 h 0 c 0 r qb2 q2 0 DFLOP Td=100n
A3 0 0 c s 0 qb3 q3 0 DFLOP Td=100n areset
A4 0 0 c s 0 qb4 q4 0 DFLOP Td=100n
A5 h 0 c 0 r qb5 q5 0 DFLOP areset
A6 h 0 c 0 r qb6 q6 0 DFLOP
A7 s2 r 0 0 0 qb7 q7 0 SRFLOP areset
A8 s2 r 0 0 0 qb8 q8 0 SRFLOP
A9 s2 r 0 0 0 qb9 q9 0 SRFLOP Td=100n areset
A10 s2 r 0 0 0 qb10 q10 0 SRFLOP Td=100n
""",
    tran=".tran 0 8u 0 10n",
)
deck(
    "ic_negref",
    "OP and delay-line start with Ref < 0 and no ic (Vlow = -2: Ref = -0.5); inputs at 0 V",
    "Vz z 0 0\nVn n 0 -2\n"
    + """
A1 z 0 0 0 0 qb1 q1 0 XOR Vlow=-2 Td=100n
A2 n 0 0 0 0 qb2 q2 0 XOR Vlow=-2 Td=100n
A3 0 0 0 0 0 qb3 q3 0 DFLOP Vlow=-2
A4 0 0 0 0 0 qb4 q4 0 DFLOP Vlow=-2 Td=100n
A5 n n 0 0 0 qb5 q5 0 SRFLOP Vlow=-2 Td=100n
A6 n 0 0 0 0 qb6 q6 0 SCHMITT Vlow=-2 Vt=-2 Vh=0.5 Td=100n
A7 z 0 0 0 0 qb7 q7 0 BUF Vlow=-2 Td=100n
""",
    tran=".tran 0 1u 0 5n",
)

# ---------------------------------------------------------------- co_*: COUNTER duty / offset
# Clock edges at 1u, 2u, ...; the outputs are read between edges (state n after k edges).
CO_SRC = "Vc c 0 PULSE(0 1 1u 1n 1n 0.5u 1u)\n"


def counters(lines: list[str]) -> str:
    return "".join(
        f"A{k} c 0 0 0 0 qb{k} q{k} 0 COUNTER {p}\n" for k, p in enumerate(lines, 1)
    )


deck(
    "co_duty",
    "COUNTER duty: width of both phases, rounding of duty*cycles, limits",
    CO_SRC
    + counters(
        [
            "cycles=4",
            "cycles=4 duty=.25",
            "cycles=4 duty=.3",
            "cycles=4 duty=.4",
            "cycles=4 duty=.5",
            "cycles=4 duty=.6",
            "cycles=4 duty=.7",
            "cycles=4 duty=.75",
            "cycles=4 duty=1",
            "cycles=4 duty=0",
            "cycles=5 duty=.5",
            "cycles=5",
            "cycles=12 duty={11/12}",
            "cycles=4 duty=.1",
            "cycles=4 duty=-0.1",
            "cycles=4 duty=1.5",
            "cycles=5 duty=.7",
            "cycles=5 duty=.9",
            "cycles=4 duty=.375",
            "cycles=8 duty=.0625",
        ]
    ),
    tran=".tran 0 26u 0 20n",
)
deck(
    "co_offset",
    "COUNTER offset: start of the second phase, wrap, negative and fractional values",
    CO_SRC
    + counters(
        [
            "cycles=4 offset=0",
            "cycles=4 offset=1",
            "cycles=4 offset=2",
            "cycles=4 offset=3",
            "cycles=4 offset=4",
            "cycles=4 offset=5",
            "cycles=4 offset=-1",
            "cycles=4 offset=1.5",
            "cycles=4 offset=1 duty=.25",
            "cycles=5 offset=1",
            "cycles=5 offset=0",
            "cycles=12 offset=6 duty={11/12}",
            "cycles=4 offset=0.4",
            "cycles=4 offset=2.6",
            "cycles=1 offset=0",
            "cycles=5 offset=3 duty=.6",
            "cycles=4 offset=-1.5",
            "cycles=4 offset=-0.5",
            "cycles=4 offset=0.5",
        ]
    ),
    tran=".tran 0 26u 0 20n",
)
# offset=V(...): a run-time offset read at every point: step and slow-ramp changes
# (mid period, near a clock edge), node pairs, arithmetic, OP value, both orders of a constant
# and an expression offset on one instance, and an offset read through a subcircuit port.
CO_OFFV_SRC = (
    CO_SRC
    + "V1 s1 0 PWL(0 3 10.5u 3 10.51u 7)\n"
    + "V2 s2 0 PWL(0 0 32u 8)\n"
    + "V3 s3 0 PWL(0 3 10.9u 3 10.95u 7)\n"
    + "V4 s4 0 PWL(0 3 11.0002u 3 11.0003u 7)\n"
    + "Vp p 0 3\nVf f 0 2.6\nVn n 0 -1\n"
)
deck(
    "co_offv",
    "COUNTER offset=V(...): run-time offset, rounding, node pairs, arithmetic, mixed constant",
    CO_OFFV_SRC
    + counters(
        [
            "cycles=8 offset=V(s1)",
            "cycles=8 offset=V(s2)",
            "cycles=8 offset=V(s3)",
            "cycles=8 offset=V(s4)",
            "cycles=8 offset=V(s2) duty=.25",
            "cycles=4 offset=V(p,0)",
            "cycles=4 offset=V(p)+1",
            "cycles=4 offset=-V(p)",
            "cycles=4 offset=V(f)",
            "cycles=4 offset=V(n)",
            "cycles=4 offset=V(p,f)",
            "cycles=5 offset=V(s2)*2-V(f)",
            "cycles=4 offset=V(p)*V(f)/2",
            "cycles=4 offset=V(f) offset=2",
            "cycles=4 offset=2 offset=V(f)",
        ]
    )
    + ".subckt cwrap ph clk qbx qx\n"
    + "A1 clk 0 0 0 0 qbx qx 0 COUNTER cycles=8 offset=V(ph,0)\n"
    + ".ends cwrap\n"
    + "X1 s2 c qbx qx cwrap\n",
    tran=".tran 0 34u 0 20n",
)

# ---------------------------------------------------------------- pd_*: PHASEDET Iout


def pd_ab(lead_b_from: float = 10.0, sfx: str = "") -> str:
    """b: rising 100 ns after a until `lead_b_from` us, then 200 ns before a (nodes a<sfx>,
    b<sfx>; the enable source e only without a suffix)."""
    pts = ["0 0"]
    t = 1.0
    while t < 30.0:
        tr = t + 0.1 if t < lead_b_from else t - 0.2
        pts += [f"{tr:.4f}u 0", f"{tr + 0.001:.4f}u 1", f"{tr + 0.5:.4f}u 1", f"{tr + 0.501:.4f}u 0"]
        t += 1.0
    return (
        f"Va{sfx} a{sfx} 0 PULSE(0 1 1u 1n 1n 0.5u 1u)\nVb{sfx} b{sfx} 0 PWL("
        + " ".join(pts)
        + ")\n"
        + ("" if sfx else "Ve e 0 1\n")
    )


deck(
    "pd_iout",
    "PHASEDET Iout into 1 nF (UP 100 ns per cycle, then DN 200 ns), enable n3 high",
    pd_ab()
    + """
A1 a b e 0 0 0 q1 0 PHASEDET Iout=100u
C1 q1 0 1n
A2 a b e 0 0 0 q2 0 PHASEDET Iout=100u Vhigh=0.3 Vlow=-0.2
C2 q2 0 1n
A3 a b 0 0 0 0 q3 0 PHASEDET Iout=100u
C3 q3 0 1n
A4 a b e 0 0 0 q4 0 PHASEDET Iout=100u
R4 q4 0 1k
A5 a b e 0 0 0 q5 0 PHASEDET
R5 q5 0 1k
A6 a b e 0 0 0 q6 0 PHASEDET Iout=100u Rclamp=10k Vhigh=0.3 Vlow=-0.2
C6 q6 0 1n
A7 a b e 0 0 0 q7 0 PHASEDET Iout=100u Cout=10p
R7 q7 0 1k
""",
    tran=".tran 0 30u 0 5n",
)
deck(
    "pd_clamp",
    "PHASEDET UP only (a leads b by 100 ns) into 100 pF: the clamps (defaults, Vhigh, Rclamp)",
    pd_ab(lead_b_from=99.0)
    + """
A1 a b e 0 0 0 q1 0 PHASEDET Iout=100u
A2 a b e 0 0 0 q2 0 PHASEDET Iout=100u Vhigh=0.5
A3 a b e 0 0 0 q3 0 PHASEDET Iout=100u Vhigh=0.5 Rclamp=1k
A4 a b e 0 0 0 q4 0 PHASEDET Iout=100u Vlow=0.2
A5 a b e 0 0 0 q5 0 PHASEDET Iout=100u Vhigh=2 Vlow=1
A6 a b e 0 0 0 q6 0 PHASEDET Iout=100u Vhigh=2 Vlow=1 Ref=0.5
A7 a b e 0 0 0 q7 0 PHASEDET Iout=10u Vhigh=0.5
A8 a b e 0 0 0 q8 0 PHASEDET Iout=100u Vhigh=5
C1 q1 0 100p
C2 q2 0 100p
C3 q3 0 100p
C4 q4 0 100p
C5 q5 0 100p
C6 q6 0 100p
C7 q7 0 100p
C8 q8 0 100p
""",
    tran=".tran 0 30u 0 5n",
)
deck(
    "pd_clampdn",
    "PHASEDET DN only (b leads a by 200 ns) into 100 pF: the clamps on the low side",
    pd_ab(lead_b_from=0.0)
    + """
A1 a b e 0 0 0 q1 0 PHASEDET Iout=100u
A2 a b e 0 0 0 q2 0 PHASEDET Iout=100u Vlow=-0.5
A3 a b e 0 0 0 q3 0 PHASEDET Iout=100u Vlow=-0.5 Rclamp=1k
A4 a b e 0 0 0 q4 0 PHASEDET Iout=100u Vhigh=0.3
A5 a b e 0 0 0 q5 0 PHASEDET Iout=100u Vhigh=1 Vlow=-1
C1 q1 0 100p
C2 q2 0 100p
C3 q3 0 100p
C4 q4 0 100p
C5 q5 0 100p
""",
    tran=".tran 0 30u 0 5n",
)
deck(
    "pd_en",
    "PHASEDET enable n3: low until 5 us, high until 15 us, low again; n3 on a 0 V node",
    pd_ab(lead_b_from=99.0).replace("Ve e 0 1", "Ve e 0 PWL(0 0 5u 0 5.001u 1 15u 1 15.001u 0)")
    + "Vg g 0 0\n"
    + """
A1 a b e 0 0 0 q1 0 PHASEDET Iout=100u
A2 a b g 0 0 0 q2 0 PHASEDET Iout=100u
A3 a b e 0 0 0 q3 0 PHASEDET Iout=100u
R1 q1 0 1k
R2 q2 0 1k
C3 q3 0 1n
""",
    tran=".tran 0 30u 0 5n",
)
deck(
    "pd_lim",
    "PHASEDET UP (A1-A6) and DN (A7-A12) streams of 1 V per cycle (Iout = 1m into 100 pF): "
    "the clamp levels when only one or neither of Vhigh/Vlow is given",
    pd_ab(lead_b_from=99.0)
    + pd_ab(lead_b_from=0.0, sfx="2")
    + """
A1 a b e 0 0 0 q1 0 PHASEDET Iout=1m
A2 a b e 0 0 0 q2 0 PHASEDET Iout=1m Vlow=0.2
A3 a b e 0 0 0 q3 0 PHASEDET Iout=1m Vlow=0.5
A4 a b e 0 0 0 q4 0 PHASEDET Iout=1m Vlow=-1
A5 a b e 0 0 0 q5 0 PHASEDET Iout=1m Vhigh=3
A6 a b e 0 0 0 q6 0 PHASEDET Iout=1m Vhigh=0.3 Vlow=0.1
A7 a2 b2 e 0 0 0 q7 0 PHASEDET Iout=1m
A8 a2 b2 e 0 0 0 q8 0 PHASEDET Iout=1m Vhigh=0.3
A9 a2 b2 e 0 0 0 q9 0 PHASEDET Iout=1m Vhigh=3
A10 a2 b2 e 0 0 0 q10 0 PHASEDET Iout=1m Vlow=-1
A11 a2 b2 e 0 0 0 q11 0 PHASEDET Iout=1m Vlow=0.5
A12 a2 b2 e 0 0 0 q12 0 PHASEDET Iout=1m Vhigh=-1 Vlow=-2
"""
    + "".join(f"C{k} q{k} 0 100p\n" for k in range(1, 13)),
    tran=".tran 0 30u 0 5n",
)
deck(
    "pd_en2",
    "PHASEDET enable edges inside an UP pulse (a rises at k us, b at k+0.1 us): "
    "e rises at 5.05 us and falls at 15.05 us",
    pd_ab(lead_b_from=99.0).replace("Ve e 0 1", "Ve e 0 PWL(0 0 5.05u 0 5.051u 1 15.05u 1 15.051u 0)")
    + """
A1 a b e 0 0 0 q1 0 PHASEDET Iout=100u
R1 q1 0 1k
A2 b a e 0 0 0 q2 0 PHASEDET Iout=100u
R2 q2 0 1k
""",
    tran=".tran 0 20u 0 5n",
)
deck(
    "pd_ref",
    "PHASEDET input and enable thresholds: a ramps 0 -> 1 V over 1 us from 1 us (b steps at "
    "3 us); e ramps 0 -> 1 V over 1 us from 5 us while a and b step",
    "Va a 0 PWL(0 0 1u 0 2u 1 6u 1 6.001u 0 7u 0 7.001u 1 8u 1 8.001u 0)\n"
    "Vb b 0 PWL(0 0 3u 0 3.001u 1 4u 1 4.001u 0 7.5u 0 7.501u 1 8u 1 8.001u 0)\n"
    "Ve e 0 PWL(0 1 4.5u 1 4.501u 0 5u 0 6u 1)\n"
    "Va2 a2 0 PWL(0 0 5.2u 0 5.201u 1 5.9u 1 5.901u 0)\n"
    "Vb2 b2 0 PWL(0 0 5.95u 0 5.951u 1 6.5u 1 6.501u 0)\n"
    + """
A1 a b e 0 0 0 q1 0 PHASEDET Iout=1m
A2 a b e 0 0 0 q2 0 PHASEDET Iout=1m Ref=0.8
A3 a b e 0 0 0 q3 0 PHASEDET Iout=1m Ref=0.2
A4 a b e 0 0 0 q4 0 PHASEDET Iout=1m Vhigh=2 Vlow=1
A5 a b e 0 0 0 q5 0 PHASEDET Iout=1m Vhigh=0.1 Vlow=-0.1
A6 a2 b2 e 0 0 0 q6 0 PHASEDET Iout=1m
A7 a2 b2 e 0 0 0 q7 0 PHASEDET Iout=1m Ref=0.8
A8 a2 b2 e 0 0 0 q8 0 PHASEDET Iout=1m Vhigh=2 Vlow=1
"""
    + "".join(f"R{k} q{k} 0 1k\n" for k in range(1, 9)),
    tran=".tran 0 9u 0 5n",
)
deck(
    "tf_pd",
    "PHASEDET tripdt=1n: a crossings (10.05u up, 30.05u down), b (20.05u, 40.05u)",
    f"Va a 0 {ramp(10.0006, 30.0006)}\nVb b 0 {ramp(20.0006, 40.0006)}\n"
    "A1 a b 0 0 0 0 q1 0 PHASEDET Iout=100u tripdt=1n\nR1 q1 0 1k\n",
    tran=TF_TRAN,
)

# ---------------------------------------------------------------- cs_*: Cout with the slewing stage
CS_CASES = [
    "Trise=20n",
    "Trise=20n Cout=10p",
    "Trise=20n Cout=1n",
    "Trise=20n Cout=100n",
    "Trise=20n Cout=1u",
    "Trise=20n Tfall=50n Cout=100n",
    "Trise=20n Cout=100n Rout=100",
    "Trise=1u Cout=100n",
    "Trise=20n Cout=100n Vlow=1",
]


def cs_deck(name: str, load: str, title: str) -> None:
    body = "Vi i 0 PULSE(0 1 1u 1n 1n 3u 6u)\n"
    for k, c in enumerate(CS_CASES, 1):
        body += f"A{k} i 0 0 0 0 qb{k} q{k} 0 BUF Vhigh=5 Ref=0.5 {c}\n"
        if load:
            body += f"R{k} q{k} 0 {load}\n"
    deck(name, title, body, tran=".tran 0 12u 0 5n")


cs_deck("cs_open", "", "BUF slewing stage with Cout, 1 MΩ loads")
deck(
    "sr_shunt",
    "slewing stage with Rhigh/Rlow/Rout: shunt per target state (loads 1 kΩ to ground / to 5 V)",
    "Vi i 0 PULSE(0 1 1u 1n 1n 9u 20u)\nVp p 0 5\n"
    + "".join(
        f"A{2 * k + j + 1} i 0 0 0 0 0 q{2 * k + j + 1} 0 BUF Vhigh=5 Ref=0.5 {c}\n"
        f"R{2 * k + j + 1} q{2 * k + j + 1} {node} 1k\n"
        for k, c in enumerate(
            [
                "Trise=1u Rhigh=100",
                "Trise=1u Rlow=100",
                "Trise=1u Rhigh=100 Rlow=300",
                "Trise=1u Rout=100 Rhigh=50",
                "Trise=1u Rout=100 Rlow=50",
                "Trise=20n Rhigh=10 Rlow=30",
                "Trise=20n Tfall=50n Rlow=20",
            ]
        )
        for j, node in enumerate(["0", "p"])
    ),
    tran=".tran 0 20u 0 10n",
)
cs_deck("cs_1k", "1k", "BUF slewing stage with Cout, 1 kΩ loads")

# ---------------------------------------------------------------- xt_*: what LTspice rejects
# EXTOSC and TIMER appear only inside LTspice's encrypted library models; in a plain netlist
# LTspice stops with "Unknown special function name" (also inside a .subckt). BUF edge=: fatal.
deck(
    "xt_extosc",
    "EXTOSC in a plain netlist",
    "A1 ct 0 0 0 0 qb1 q1 0 EXTOSC Icharge=5u duty=.9 Vtcap=.5 Vhcap=.5\nCt ct 0 100p\n",
    tran=".tran 0 10u",
)
deck(
    "xt_extosc_sub",
    "EXTOSC inside a .subckt of a plain netlist",
    "X1 ct qb1 q1 0 OSC\n.subckt OSC ct qb q c\n"
    "A1 ct c c c c qb q c EXTOSC Icharge=5u duty=.9 Vtcap=.5 Vhcap=.5\n.ends OSC\n"
    "Ct ct 0 100p\nRL_q1 q1 0 1Meg\n",
    tran=".tran 0 10u",
)
deck(
    "xt_timer",
    "TIMER in a plain netlist",
    "Vi i 0 PULSE(0 1 1u 1n 1n 1u 4u)\nA1 i 0 0 0 0 qb1 q1 0 TIMER minoff=1u maxon=2u Vtgo=.5\n",
    tran=".tran 0 10u",
)
deck(
    "xt_buf_edge",
    "BUF edge= (a parameter some library models give)",
    "Vi i 0 PULSE(0 1 1u 1n 1n 1u 4u)\nA1 i 0 0 0 0 qb1 q1 0 BUF edge=1\n",
    tran=".tran 0 10u",
)


# ---------------------------------------------------------------- xc_*: crossing cut
# an OTA comparator with a flat (saturated) output drives an implicit
# slewing SCHMITT (tripdt 100n). The input ramps through 0 at 50 ms, so the default steps across
# the OTA crossing are ~100 us: the 5.4 extrapolation sees no SCHMITT input approaching its
# threshold, and the SCHMITT flips at the end of an unbracketed step. LTspice places the edge
# within ~0.1 us of the maxstep-100n run.
D["xc_ota"] = (
    "* adev2 probe xc_ota: implicit SCHMITT behind a saturated OTA comparator\n"
    "Vr in 0 PWL(0 -10m 100m 10m)\n"
    "A1 0 in 0 0 0 0 ota 0 OTA cout=1f rout=10Meg vhigh=2 vlow=0\n"
    "A2 ota 0 0 0 0 0 tmr 0 SCHMITT vt=0.1 vh=0.01 trise=20u tfall=100n tripdt=100n\n"
    ".tran 200m\n.options plotwinsize=0\n.save V(ota) V(tmr)\n"
    ".meas tran tota WHEN V(ota)=1 RISE=1\n.meas tran t50 WHEN V(tmr)=0.5 RISE=1\n.end\n"
)


# ---------------------------------------------------------------- xd_*: driven-switch cut
# (root cause): a ramp trips a step-stage SCHMITT (tripdt 1n) whose
# output gates an AND; the AND drives hard switches (Ron = 10) that precharge 50f..0.2p caps from
# stiff 1-ohm Norton sources (R*C <= 2 ps). One 1 ns trapezoidal step across the flip left the
# charging current as companion history: the cap node rang and the switch-off at ~80 ns integrated
# the ring into a 4.85 V jump of n028 (-5 -> -9.85 V). LTspice resolves the edge in ps steps and
# keeps n028 at -5 V after the switch opens.
D["xd_sw"] = (
    "* adev2 probe xd_sw: A-device output driving hard switches onto small caps\n"
    "V1 chain 0 PWL(0 0 20n 0 120n 1 400n 1 410n 0)\n"
    "Vc chrg_cap 0 1\n"
    "A3 chain 0 0 0 0 0 L1 0 SCHMITT Vt=0.1 Vh=4m Tripdt=1n\n"
    "A28 chain 0 0 0 0 _L2 0 0 SCHMITT Vt=0.6 Vh=4m Tripdt=1n\n"
    "A29 _L2 0 chrg_cap 0 L1 0 pre 0 AND\n"
    "B2 0 vn I=-5\nR33 vn 0 1\nB3 0 n14 I=-4\nR31 n14 0 1\n"
    "S7 vn n028 pre 0 sw10\nC17 0 n028 0.05p\n"
    "S15 pc n14 pre 0 sw10\nCpc pc 0 0.2p\n"
    "S31 vn n017 pre 0 sw10\nC7 n017 0 30f\n"
    "Vd dis 0 PULSE(1 0 10n 1n 1n 1u 2u)\n"
    "Sd1 n028 0 dis 0 sw10\nSd2 pc 0 dis 0 sw10\nSd3 n017 0 dis 0 sw10\n"
    ".model sw10 SW(Ron=10 Roff=1G Vt=0.5 Vh=0)\n"
    ".tran 0 200n 0 500n\n.options plotwinsize=0\n.save V(n028) V(pc) V(n017) V(pre)\n"
    ".meas tran v028 FIND V(n028) AT=100n\n.meas tran vpc FIND V(pc) AT=100n\n"
    ".meas tran v017 FIND V(n017) AT=100n\n.end\n"
)


def main() -> None:
    for name, text in D.items():
        (HERE / f"{name}.net").write_text(text)
    print(f"{len(D)} decks in {HERE}")


if __name__ == "__main__":
    main()
