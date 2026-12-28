"""fastspice: a fast simulator for LTspice/PSpice netlists (Rust engine, Python binding).

    import fastspice
    r = fastspice.run("deck.net", vectors=["time", "V(out)"])
    r.meas["tdelay"], r.vectors["V(out)"], r.stats["points"], r.spec_version

    results = fastspice.run_many(paths, jobs=8, timeout=60)   # input order, never raises per deck
    p = fastspice.plan("deck.net")                             # decline keys, structure hash
    sp = fastspice.run("filter.net", vectors="all").sparam     # S-parameters of `.net`
    rep = fastspice.analyze("settle", "deck.raw", ["V(out)"])  # post-processing (dict of JSON)

Errors raise subclasses of `fastspice.FastspiceError` (ParseError, Declined, SimulationFailed,
CheckMismatch, Timeout, Unavailable, InternalError, FastspiceIOError, DeckNotFoundError), each
matching one exit status of `fastspice -b`. See crates/fs-py/README.md.
"""
from __future__ import annotations

from . import _cpu

_cpu.check()  # before the native module: x86-64 builds need an x86-64-v3 CPU

from ._analysis import AnalysisError, analyze
from . import ibis
from ._lines import write_rlgc
from ._pulses import PulseError, pulse_lib, pulses, write_pulse
from ._api import (NONDETERMINISTIC_STATS, SPEC_VERSION, Fra, Plan, PlanPoint, Result, Results,
                   Step, plan, run, run_many)
from ._sparam import SParams
from ._errors import (CheckMismatch, DeckError, DeckNotFoundError, Declined, FastspiceError,
                      FastspiceIOError, InternalError, ParseError, SimulationFailed, Timeout,
                      Unavailable)
from ._optimize import OptResult, StudyError, optimize
from ._study import RunResult, Study, add, scale
from ._tolerance import TolResult, tolerance
from ._native import SPEC_VERSIONS, __version__

__all__ = [
    "run", "run_many", "plan", "analyze", "AnalysisError", "Result", "Results", "Step", "Plan",
    "PlanPoint", "Fra", "SParams",
    "Study", "RunResult", "scale", "add",
    "optimize", "OptResult", "tolerance", "TolResult", "StudyError",
    "pulses", "pulse_lib", "write_pulse", "PulseError", "write_rlgc", "ibis",
    "SPEC_VERSION",
    "SPEC_VERSIONS", "NONDETERMINISTIC_STATS", "__version__",
    "FastspiceError", "DeckError", "ParseError", "Declined", "SimulationFailed", "CheckMismatch",
    "Timeout", "Unavailable", "InternalError", "FastspiceIOError", "DeckNotFoundError",
]
