"""How part tolerances reach the results of a circuit: `tolerance`."""
from __future__ import annotations

import json
import os
from dataclasses import dataclass, field
from typing import Iterable, Mapping, Optional

from . import _circuit, _native
from ._api import _study_hosts
from ._optimize import PathLike, StudyError


@dataclass
class TolResult:
    """What `tolerance` found. `str(r)` is the report of the command line."""
    #: the required yield is shown, or without one every run met every goal; None: no goals, or
    #: the yield was not simulated
    ok: Optional[bool]
    #: {"good", "boards", "value", "lower", "upper", "verdict", ...}; None without boards
    yield_: Optional[dict]
    #: goal -> its error budget where the limits are closest: {"explained", "noise",
    #: "quantities": [{"name", "at_lower", "at_upper", "share", ...}]}
    budget: dict
    #: goal -> [{"side": "smallest" | "largest", "value", "run", "case", "corner"}]: the worst
    #: values found; not proven to be the worst possible ones
    worst: dict
    #: boards that are not good: [{"board", "run", "status", "reason"}]
    failed: list
    #: other parts on the same boards, each with the differences and its own report
    alternatives: list
    notices: list
    #: every run: {"run", "kind", "board", "condition", "set", "status", "reason", "points"}
    runs: list = field(repr=False)
    #: the whole report (format fastspice-tol-1)
    report: dict = field(repr=False)
    text: str = field(repr=False)
    _again: tuple = field(repr=False)

    def __str__(self) -> str:
        return self.text

    def table(self) -> list:
        """One dict per run with the changed values and the results side by side, e.g. for
        `pandas.DataFrame(r.table())`. A stepped deck gives one per `.step` point."""
        out = []
        for r in self.runs:
            for p in r["points"] or [{"values": []}]:
                row = {k: r.get(k) for k in ("run", "kind", "alternative", "board", "condition",
                                             "status")}
                row.update({n: v for n, v in r["set"]})
                row.update({n: v for n, v in p.get("step", [])})
                for n, v in p["values"]:
                    # [re, im], {"missing": why}, or a number
                    row[n] = (complex(*map(float, v)) if isinstance(v, list)
                              else None if isinstance(v, dict) else float(v))
                out.append(row)
        return out

    def save_run(self, run: int, raw: PathLike) -> None:
        """Does run number `run` again with its waveforms: writes the `.raw` to `raw` and the
        `.log` next to it. The results must be the same bits as before."""
        if not 0 <= run < len(self.runs):
            raise ValueError(f"there is no run {run}: the study has {len(self.runs)} (from 0)")
        study, options, lines = self._again
        code, message = _native._tolerance_run(study, lines[run], os.fspath(raw), **options)
        if code:
            raise StudyError(message, code)


def tolerance(deck: _circuit.Deck, tolerance: Optional[Mapping] = None,
              goal: Optional[Mapping] = None, *,
              group: Optional[Mapping] = None, condition: Optional[Mapping] = None,
              alternative: Optional[Mapping] = None, min_yield: Optional[float] = None,
              dist: Optional[str] = None, runs: int = 1000, seed: int = 1,
              only: Optional[str] = None, freeze: int = 0, starts: Optional[int] = None,
              jobs: Optional[int] = None, max_steps: Optional[int] = None, mode: str = "run",
              lib_dirs: Iterable[PathLike] = (), hosts=None, ssh_cmd=None,
              exe=None) -> TolResult:
    """Which part matters, how many boards will be good, how bad can it get.

        r = fastspice.tolerance(
            "filter.cir",
            tolerance={"R*": "1%", "C*": {"tol": "10%", "dist": "normal"}},
            goal={"gain": {"min": 9.5, "max": 10.5}},
            condition={"temp": [-40, 25, 85]})
        print(r)
        r.save_run(r.failed[0]["run"], "bad.raw")

    tolerance  name or pattern -> "1%", an amount (2e-3, "2m"), or {"tol" or "plus" and "minus",
               "dist", "sigma", "series"}. Names as for `Study`; "0" takes a part out
    group      name -> {"parts", "tol", "ratio"}: parts that match each other
    goal       .meas name -> {"min", "max", "part"}; without goals every .meas is reported
    condition  name -> list of values: a board is good only if it is at all of them;
               {"min", "max"}: a range that is searched for the worst case
    alternative  part -> {name: {"model", "file", "tolerance"} or {"value", "tol"}}: other parts
               on the same boards
    min_yield  required share of good boards, 0 to 1; `ok` then needs the lower end of the 95 %
               interval to reach it
    dist       "uniform" between the limits (default), "normal" or "corner"
    only       "budget", "worst" or "mc"
    freeze     also try the boards with one part exact, for this many parts
    seed, jobs   the result depends on the seed, not on jobs
    hosts      do the runs on several machines, as in `run_many`; the result is the same

    The user guide describes the method and the report."""
    path, deck_text, _ = _circuit.deck(deck)
    study = {
        "deck": path, "seed": seed, "runs": runs, "dist": dist,
        "max_steps": max_steps,
        "tolerance": dict(tolerance) if tolerance else None,
        "group": dict(group) if group else None, "goal": dict(goal) if goal else None,
        "condition": dict(condition) if condition else None,
        "alternative": dict(alternative) if alternative else None,
        "yield": None if min_yield is None else {"min": min_yield},
    }
    options = {"mode": mode, "lib_dirs": [os.fspath(p) for p in lib_dirs], "text": deck_text}
    with _circuit.lines(deck):
        code, doc, text, lines = _native._tolerance(study, jobs=jobs, only=only, freeze=freeze,
                                                    starts=starts,
                                                    hosts=_study_hosts(hosts, ssh_cmd, exe),
                                                    **options)
        if not doc:
            raise StudyError(text, code)
    return _result(json.loads(doc), text, study, options, lines)


def _result(r: dict, text: str, study: dict, options: dict, lines: list) -> TolResult:
    return TolResult(
        ok=r["met"], yield_=r["yield"],
        budget={g["name"]: g["cases"][g["shown"]]["budget"] for g in r["goals"]},
        worst={g["name"]: g["worst"] for g in r["goals"]},
        failed=r["bad_boards"], alternatives=r.get("alternatives", []), notices=r["notices"],
        runs=[json.loads(x) for x in lines], report=r, text=text,
        _again=(study, options, lines))
