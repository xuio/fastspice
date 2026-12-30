"""Many runs of one deck with changed values: `Study`."""
from __future__ import annotations

import os
from dataclasses import dataclass, field
from typing import Iterable, Mapping, Optional, Sequence, Union

from . import _circuit, _native
from ._api import _study_hosts
from ._errors import classify

PathLike = Union[str, "os.PathLike[str]"]


@dataclass(frozen=True)
class _Change:
    op: str
    value: Union[float, str]


def scale(factor: float) -> _Change:
    """For `Study.run_batch`: multiply the value of the deck by `factor`."""
    return _Change("*", factor)


def add(amount: Union[float, str]) -> _Change:
    """For `Study.run_batch`: add `amount` to the value of the deck."""
    return _Change("+", amount)


@dataclass
class RunResult:
    """One run of a `Study`."""
    index: int
    #: "ok", "limit" (a goal is missed), "missing" (a goal's .meas has no value), "failed" (the
    #: simulation), "stopped" (`max_steps`) or "internal" (a crash)
    status: str
    #: why the status is not "ok"
    reason: str
    #: .meas name -> value (float, or complex in .ac); of the first point of a stepped deck
    values: dict
    #: .meas name -> why it has no value
    missing: dict
    #: the changed values with 15 digits: typed into the deck they give the same run
    applied: dict
    #: per .step point: {"step": {...}, "values": {...}, "missing": {...}}
    points: list
    #: accepted steps plus Newton iterations (what `max_steps` counts)
    steps: int
    notices: list = field(repr=False)

    @property
    def ok(self) -> bool:
        return self.status == "ok"


def _error(info: dict) -> Exception:
    cls, _, _ = classify(info)
    return cls(info["message"], info=info)


class Study:
    """A deck opened once, to run it many times with changed values.

        s = fastspice.Study("filter.cir", jobs=8, goals={"gain": (9.5, 10.5)})
        for r in s.run_batch([{"R1": 4.7e3}, {"R1": fastspice.scale(1.01), "Q1(BF)": 80}, {}]):
            print(r.index, r.status, r.values["gain"])

    Names: `R1`, `x1.r3` (in a subcircuit), `V1` (DC value), `M1(W)` (parameter of a part),
    `2N2222(BF)` (of a model), `Q1(BF)` (of the model, for this transistor only), a global
    `.param`, `temp`. `*` stands for any characters except the dot and fits parts only; an exact
    name beats it. A value is a number (or a text like "4.7k"), `scale(factor)` or `add(amount)`.
    A run is exactly the deck with the new number typed in.

    jobs       runs at the same time (default: the available CPUs); changes no result
    max_steps  ends a run after this many accepted steps plus Newton iterations (status
               "stopped"): the same place on every machine, unlike a time limit
    goals      {.meas name: (min, max)}, None for an open side; (min, max, part) with part "mag",
               "phase", "re" or "im" reads a complex .ac value other than in dB
    hosts      do the runs on several machines, as in `run_many` (`ssh_cmd`, `exe`: there too);
               the results are the same. Not with `jobs`: "local?jobs=4". The connections last
               as long as the `Study`
    """

    def __init__(self, deck: _circuit.Deck, *, jobs: Optional[int] = None, mode: str = "run",
                 spec: Optional[str] = None, lib_dirs: Iterable[PathLike] = (),
                 max_steps: Optional[int] = None, goals: Optional[Mapping] = None,
                 hosts=None, ssh_cmd=None, exe=None):
        gs = []
        for name, g in dict(goals or {}).items():
            lo, hi, *part = g
            gs.append((str(name), part[0] if part else "db",
                       None if lo is None else float(lo), None if hi is None else float(hi)))
        path, text, _ = _circuit.deck(deck)
        with _circuit.lines(deck):
            self._study = _native.Study(
                path, jobs=jobs, mode=mode, spec=spec, text=text,
                lib_dirs=[os.fspath(p) for p in lib_dirs], max_steps=max_steps, goals=gs,
                hosts=_study_hosts(hosts, ssh_cmd, exe))

    def run_batch(self, runs: Sequence[Mapping], *, point: Optional[int] = None) -> list:
        """One `RunResult` per item of `runs`, in that order; a failed run does not stop the
        others. A wrong name anywhere raises ValueError before anything runs. `point`: only this
        `.step` point of the deck (from 0)."""
        args = []
        for i, run in enumerate(runs):
            ovs = []
            for name, v in dict(run).items():
                c = v if isinstance(v, _Change) else _Change("=", v)
                x = c.value if isinstance(c.value, str) else float(c.value)
                ovs.append((str(name), c.op, x))
            args.append((i, point, ovs))
        out = []
        for d in self._study.run_batch(args):
            first = d["points"][0] if d["points"] else {"values": {}, "missing": {}}
            out.append(RunResult(values=first["values"], missing=first["missing"], **d))
        return out

    def values(self, *patterns: str) -> dict:
        """{name: value of the deck} of everything the names or patterns reach. ValueError for a
        name that does not exist or has two meanings; None for a value that cannot be changed by a
        factor or an amount."""
        return {n: v for n, v, _ in self._study.values(list(patterns))}
