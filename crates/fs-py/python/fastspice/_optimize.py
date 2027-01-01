"""Find part values that meet limits: `optimize`."""
from __future__ import annotations

import json
import os
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Iterable, Mapping, Optional, Union

from . import _circuit, _native
from ._api import _study_hosts

if TYPE_CHECKING:
    from ._tolerance import TolResult

PathLike = Union[str, "os.PathLike[str]"]


class StudyError(Exception):
    """A study could not be done (deck missing, deck not supported, internal error);
    `exit_code` is that of the command line. Wrong names or values raise ValueError."""

    def __init__(self, message: str, exit_code: int):
        super().__init__(message)
        self.exit_code = exit_code


@dataclass
class OptResult:
    """What `optimize` found. `str(r)` is the report of the command line."""
    #: every limit is met, and the tolerance check, if there is one, is not missed
    ok: bool
    #: "met", "missed" (closest design) or "no_result"
    result: str
    #: why the search ended: "limits_met", "no_better", "max_designs", "all_combinations",
    #: "no_progress" or "no_result"
    reason: str
    #: parameter -> value of the best design (empty without a result)
    best: dict
    #: goal -> its value for the best design, the worst one over the operating conditions
    goals: dict
    #: designs tried by the search, and simulations made
    designs: int
    runs: int
    #: the designs one step away from the best one: [{"name", "value", "meets_limits", "goals",
    #: "design"}]; None if they were not checked
    neighbours: Optional[list]
    warnings: list
    #: the tolerance check of the best design; None if there is none or it was not run
    #: (`report["tolerance"]` then says why)
    tolerance: Optional["TolResult"]
    #: the whole report (format fastspice-opt-1)
    report: dict = field(repr=False)
    text: str = field(repr=False)

    def __str__(self) -> str:
        return self.text


def optimize(deck: _circuit.Deck, param: Mapping, goal: Mapping, *,
             condition: Optional[Mapping] = None, tolerance: Optional[Mapping] = None,
             group: Optional[Mapping] = None, alternative: Optional[Mapping] = None,
             min_yield: Optional[float] = None, dist: Optional[str] = None,
             tolerance_runs: Optional[int] = None, method: str = "auto",
             max_designs: Optional[int] = None, seed: int = 1, jobs: Optional[int] = None,
             max_steps: Optional[int] = None, mode: str = "run",
             lib_dirs: Iterable[PathLike] = (), hosts=None, ssh_cmd=None,
             exe=None, parts: Optional[Mapping] = None) -> OptResult:
    """Changes the values in `param` until the `.meas` results of the deck meet `goal`.

        r = fastspice.optimize(
            "filter.cir",
            param={"R1": {"min": "1k", "max": "100k", "start": "10k", "series": "E24"},
                   "C1": {"min": "100p", "max": "100n", "start": "4.7n", "series": "E12"}},
            goal={"overshoot": {"max": 0.05}, "loss": "minimize"},
            condition={"temp": [-40, 25, 85]})
        print(r.ok, r.best, r.goals)

    param      name -> {"min", "max"} and optionally "start", "series" ("E24"), "integer": True,
               "log": True/False; or {"values": [...]}. Names as for `Study`.
    goal       .meas name -> {"min", "max", "part", "scale"}, or "minimize" / "maximize" for at
               most one
    condition  name -> list of values; every goal must hold at every combination
    tolerance, group, alternative, min_yield, dist
               as for `tolerance`: when the best design meets every limit, it goes through that
               study with its values as nominal values (`r.tolerance`). The result never changes
               the design. `tolerance_runs`: boards, default 1000
    max_designs  default 200 per parameter, at least 400
    parts      lists of real parts, name -> [{"part": "C100N", "file": "caps.lib", "area": 0.5,
               "cost": 0.01}, "a.s2p dc=open", "open", ...]. A place is an X line of the deck,
               param={"X7": {"parts": name}}; `best["X7"]` is then the text of the part. Goals
               "total.area", "total.cost" and "total.count" are sums over the places.
               max_designs is then 300 per parameter; `best` is empty if no design meets all
               limits
    seed, jobs   the result depends on the seed, not on jobs
    hosts      do the runs on several machines, as in `run_many`; the result is the same

    A start near a hand calculation helps the search more than any setting; without "start" it
    begins at the value the deck has, if that is inside the range. The best design found is not proven to
    be the best possible one. The user guide describes the method and the report."""
    path, deck_text, _ = _circuit.deck(deck)
    study = {
        "deck": path, "seed": seed, "max_steps": max_steps, "param": dict(param),
        "goal": dict(goal), "condition": dict(condition) if condition else None,
        "optimize": {"method": method, "max_designs": max_designs},
        "tolerance": dict(tolerance) if tolerance else None,
        "group": dict(group) if group else None,
        "alternative": dict(alternative) if alternative else None,
        "yield": None if min_yield is None else {"min": min_yield},
        "dist": dist, "runs": tolerance_runs, "parts": dict(parts) if parts else None,
    }
    options = {"mode": mode, "lib_dirs": [os.fspath(p) for p in lib_dirs], "text": deck_text}
    with _circuit.lines(deck):
        code, doc, text, runs = _native._optimize(
            study, jobs=jobs, hosts=_study_hosts(hosts, ssh_cmd, exe), **options)
        if not doc:
            raise StudyError(text, code)
    r = json.loads(doc)
    found = r["result"] in ("met", "missed") and r["best"] is not None
    check = None
    if runs:
        from ._tolerance import _result  # it imports from this module
        # its runs name every value they need, those of the best design too
        check = _result(r["tolerance"]["report"], runs[0], study, options, runs[1:])
    return OptResult(
        ok=r["result"] == "met" and (check is None or check.ok is not False), result=r["result"], reason=r["reason"],
        best={p["name"]: p["value"] for p in r["params"]} if found else {},
        goals={g["name"]: g["value"] for g in r["goals"]} if found else {},
        designs=r["designs"], runs=r["runs"], neighbours=r["neighbours"],
        warnings=r["warnings"], tolerance=check, report=r, text=text)
