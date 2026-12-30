"""Many runs from one settled state: `settle` and `State`."""
from __future__ import annotations

import os
import warnings
from typing import Iterable, Mapping, Optional, Sequence

from . import _circuit, _native
from ._api import PathLike, Result, _result, _vector_args
from ._study import _Change


def _changes(params: Optional[Mapping]) -> list:
    out = []
    for name, v in dict(params or {}).items():
        c = v if isinstance(v, _Change) else _Change("=", v)
        out.append((str(name), c.op, c.value if isinstance(c.value, str) else float(c.value)))
    return out


def _sources(sources: Optional[Mapping]) -> list:
    return [(str(n), w if isinstance(w, str) else repr(float(w)))
            for n, w in dict(sources or {}).items()]


def _seconds(what: str, v) -> float:
    if v is None:
        raise ValueError(f"{what}: the length of the run is missing")
    return float(v)


class State:
    """The complete state of a circuit at one time point, from `settle`, `load_state`, `advance`,
    `phases` or `Result.state`. It never changes: any number of runs can start from it, in any order."""

    def __init__(self, native, mode: str, spec: Optional[str]):
        self._native, self._mode, self._spec = native, mode, spec

    @property
    def time(self) -> float:
        """Time of the point in the run that found it, s."""
        return self._native.time

    @property
    def period(self) -> Optional[float]:
        """The clock period `settle` found, s. None without one, for a state at a fixed time or from
        a file and after a run with changed values."""
        return self._native.period

    def _get(self, name: str) -> float:
        v = self._native.get(name)
        if v is None:
            raise KeyError(f"{name}: the state has no such value")
        return v

    def v(self, node: str) -> float:
        """The voltage of a node."""
        return self._get(f"V({node})")

    def i(self, part: str) -> float:
        """The current of a coil or a voltage source."""
        return self._get(f"I({part})")

    def __repr__(self) -> str:
        return f"<fastspice.State of {os.path.basename(self._native.deck)} at {self.time:g} s>"

    def save(self, path: PathLike) -> None:
        """Writes the state to a text file for `load_state`. Only the version of fastspice that
        wrote it reads it."""
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(self._native.text())

    def run(self, tstop: float, *, params: Optional[Mapping] = None,
            sources: Optional[Mapping] = None,
            tmax: Optional[float] = None, vectors="all", timeout: Optional[float] = None,
            log: bool = False, raise_on_error: bool = True) -> Result:
        """Goes on from this state for `tstop` seconds.

        params   values that change at the start, with the names and forms of `Study.run_batch`
                 (`{"Rload": 2}`): a load step. Capacitor voltages and coil currents go on.
        sources  another value or wave for V and I sources of the deck, as a source line has it:
                 `{"Iinj": "SIN(0 10m 10Meg)"}`. Its time 0 is the start of this run.
        tmax     maximum time step (default: that of the deck's `.tran`, else as for a run of
                 this length)
        vectors  as in `fastspice.run`, always float64

        The times of the result, also in its `.meas`, count from the state; `tstart` is the
        state's own time. `state` is the state at the end."""
        r = self.run_many([dict(tstop=tstop, params=params, sources=sources, tmax=tmax)], jobs=1, vectors=vectors,
                          timeout=timeout, log=log)[0]
        return r.raise_for_error() if raise_on_error else r

    def run_many(self, runs: Sequence[Mapping], *, tstop: Optional[float] = None,
                 tmax: Optional[float] = None, jobs: Optional[int] = None, vectors="all",
                 timeout: Optional[float] = None, log: bool = False) -> list:
        """One `Result` per item of `runs`, in that order. An item is a dict with `params`,
        `sources`, `tstop` and `tmax` as `run` has them; `tstop` and `tmax` here are for those without their
        own. `jobs` threads (default: the available CPUs) share this state; their number changes no
        result. A failed run does not stop the others: its result has `ok=False`."""
        args = []
        for k, r in enumerate(runs):
            r = dict(r)
            t = _seconds(f"run {k}", r.pop("tstop", None) or tstop)
            m = r.pop("tmax", None) or tmax
            args.append((t, None if m is None else float(m), _changes(r.pop("params", None)),
                         _sources(r.pop("sources", None))))
            if r:
                raise ValueError(f"run {k}: unknown entries {', '.join(map(repr, r))}")
        names, everything = _vector_args(vectors)
        raw = self._native.run_many(args, jobs=jobs, vectors=names, all_vectors=everything,
                                    timeout=timeout, log=bool(log))
        # each native dict goes as soon as its result is made
        raw.reverse()
        return [self._result(raw.pop()) for _ in args]

    def _result(self, d: dict) -> Result:
        r = _result(os.fspath(self._native.deck), d, self._mode, self._spec)
        if d["state"] is not None:
            r.state = State(d["state"], self._mode, self._spec)
        return r

    def _advance(self, times: list, jobs: Optional[int]) -> list:
        # (no waveforms: the steps may be as long as in the run that found the state)
        rs = self.run_many([dict(tstop=t) for t in times], tmax=self._native.ceiling, jobs=jobs,
                           vectors=None)
        return [r.raise_for_error().state for r in rs]

    def advance(self, dt: float) -> "State":
        """The state `dt` seconds later."""
        return self._advance([_seconds("advance", dt)], 1)[0]

    def phases(self, n: int, *, jobs: Optional[int] = None) -> list:
        """`n` states, one n-th of the clock period apart, the first is this one: for a
        disturbance that can meet the clock anywhere. ValueError without a `period`."""
        if self.period is None:
            raise ValueError("phases: this state has no clock period (settle found none, or a "
                             "value was changed since, or the state is at a fixed time)")
        if n < 1:
            raise ValueError("phases: at least one")
        return [self] + self._advance([k * self.period / n for k in range(1, n)], jobs)


def settle(deck: _circuit.Deck, tstop: Optional[float] = None, *, at: Optional[float] = None,
           tmax: Optional[float] = None, params: Optional[Mapping] = None, mode: str = "run",
           spec: Optional[str] = None, lib_dirs: Iterable[PathLike] = (),
           timeout: Optional[float] = None) -> State:
    """Runs a deck once until it has settled and returns its `State`, from which any number of
    runs can start:

        s = fastspice.settle("buck.net", tstop=50e-3)
        r = s.run(1e-3, params={"Rload": 2})             # a load step
        rs = s.run_many([dict(params={"Rload": v}) for v in (10, 5, 2)], tstop=1e-3)
        d = r.minus(s.run(1e-3))                         # what the step alone does

    The end is found as `.tran ... steady` does; `tstop` is the latest one (default: that of the
    deck's `.tran`), and a Python warning says when the circuit had not settled by then.
    `at`: take the state at this time instead, settled or not.
    `params`: values other than the deck's, `tmax`: maximum time step. `.step` decks are refused."""
    if at is not None and tstop is not None:
        raise ValueError("settle: give tstop (the latest end) or at (a fixed time), not both")
    file, deck_text, name = _circuit.deck(deck)
    d = _native._settle(file, tstop=at if tstop is None else tstop, steady=at is None,
                        tmax=tmax, params=_changes(params), mode=mode, spec=spec,
                        lib_dirs=[os.fspath(p) for p in lib_dirs], timeout=timeout, deck_text=deck_text)
    r = _result(name, _circuit.explain(deck, d), mode, spec).raise_for_error()
    for m in r.steps[0].messages:
        if "lt:tran:steady: no early stop" in m:
            warnings.warn(m[m.index("lt:tran:steady"):], stacklevel=2)
    return State(d["state"], mode, spec)


def load_state(path: PathLike, deck: _circuit.Deck, *, params: Optional[Mapping] = None,
               mode: str = "run", spec: Optional[str] = None,
               lib_dirs: Iterable[PathLike] = ()) -> State:
    """The `State` in a file that `State.save` or `.tran ... save` wrote. The file has no circuit:
    `deck` is the one it came from, with the `params` it had then. Waves that `sources` gave are not
    in the file either."""
    with open(path, encoding="utf-8") as f:
        text = f.read()
    file, deck_text, name = _circuit.deck(deck)
    d = _native._load_state(file, text, params=_changes(params), mode=mode, spec=spec,
                            lib_dirs=[os.fspath(p) for p in lib_dirs], deck_text=deck_text)
    if d["state"] is None:
        _result(name, _circuit.explain(deck, d), mode, spec).raise_for_error()
    return State(d["state"], mode, spec)
