"""Which EMC tests a board passes, and by how much: `emc`."""
from __future__ import annotations

import json
import os
from dataclasses import dataclass, field
from typing import Iterable, Mapping, Optional, Union

from . import _circuit, _native
from ._optimize import PathLike, StudyError

_WORDS = {"PASS": True, "FAIL": False}


def _order(tune) -> Optional[list]:
    """What `tune=` means to the native call: None, or the runs that give the order."""
    return [] if tune is True else tune._last if tune else None


@dataclass
class EmcResult:
    """What `emc` found. `str(r)` is the report of the command line."""
    #: every test with a verdict passed; False: a test failed, or the board fails without a
    #: disturbance; None: nothing failed, but something is incomplete or nothing has a verdict
    ok: Optional[bool]
    #: "PASS", "FAIL", "INCOMPLETE" or "NONE" (no test has a verdict)
    word: str
    #: one dict per test, port and variant: {"test", "port", "variant", "word", "reason",
    #: "needed", "rows", "worst", "stress", "notes", "runs", ...}
    tests: list
    #: what a preset asks for and the plan does not do: {"preset", "type", "place", "what",
    #: "criterion", "when", "reason", "counts"}; with one that counts the plan cannot pass
    left_out: list
    #: what these results do not say
    not_covered: list
    notices: list
    #: every run: {"run", "kind", "alternative", "condition", "set", "status", "reason", "points"}
    runs: list = field(repr=False)
    #: the whole report (format fastspice-emc-1)
    report: dict = field(repr=False)
    text: str = field(repr=False)
    _again: tuple = field(repr=False)
    #: the runs of the last whole test, for the order of the next step
    _last: list = field(repr=False)

    def __str__(self) -> str:
        return self.text

    @property
    def failed(self) -> list:
        """The tests of the board as it is that failed."""
        return [t for t in self.tests if t["word"] == "FAIL" and t["variant"] is None]

    def table(self) -> list:
        """One dict per criterion or reading of every test, e.g. for `pandas.DataFrame(r.table())`.
        A test that did not run has one, with its reason."""
        out = []
        for t in self.tests:
            of = {k: t[k] for k in ("test", "type", "port", "variant", "needed")}
            for r in t["rows"] or [{"word": t["word"], "reason": t["reason"]}]:
                row = {**of, **r}
                if "at" in row:
                    row["at"] = ", ".join(f"{k} {v}" for k, v in row["at"])
                out.append(row)
        return out

    def save_run(self, run: int, raw: PathLike) -> None:
        """Does run number `run` again with its waveforms: writes the `.raw` to `raw` and the
        `.log` next to it. The results must be the same bits as before."""
        self._one(run, raw, False)

    def save_deck(self, run: int, path: PathLike) -> None:
        """Writes run number `run` as a deck with the test network in it. Files the board's deck
        includes are named as they are there: write it next to that deck."""
        self._one(run, path, True)

    def _one(self, run: int, path: PathLike, deck: bool) -> None:
        if all(run != r["run"] for r in self.runs):
            raise ValueError(f"there is no run {run} in this result")
        plan, options, lines = self._again
        code, message = _native._emc_run(plan, run, lines, os.fspath(path), deck=deck, **options)
        if code:
            raise StudyError(message, code)


def emc(deck: _circuit.Deck, *, port: Optional[Mapping] = None, test: Optional[Mapping] = None,
        passed: Optional[Mapping] = None, board: Optional[Mapping] = None,
        variant: Optional[Mapping] = None, condition: Optional[Mapping] = None,
        preset: Union[str, Iterable[str], None] = None, leave_out: Iterable[str] = (),
        settle: Union[str, float, None] = None, max_step: Union[str, float, None] = None,
        max_steps: Optional[int] = None, only: Union[str, Iterable[str]] = (),
        at: Optional[str] = None, html: Optional[PathLike] = None, jobs: Optional[int] = None,
        mode: str = "run", lib_dirs: Iterable[PathLike] = (),
        tune: Union[bool, "EmcResult"] = False) -> EmcResult:
    """Puts EMC test networks at the ports of a board and says which tests it passes.

        r = fastspice.emc(
            "board.cir",
            port={"dcin": {"wires": ["vin"], "outside": ["V1"]}},
            board={"plane": {"C": "20p"}},
            passed={"reset": {"signal": "V(nrst)", "min": 2.4}},
            test={"burst": {"levels": [500, 1000, 2000], "find": "lowest"}},
            variant={"tvs": {"add": ["D9 vin 0 SMBJ24A"]}})
        print(r)
        r.save_run(r.failed[0]["rows"][0]["run"], "bad.raw")

    or, with a plan file of the command line: `fastspice.emc("board.toml")`.

    deck       the board with its supply and loads, or a plan file (*.toml) that has the tables
               below itself
    port       name -> {"wires", "return", "outside", "kind", "mains", "cable"}
    test       name -> {"type", "ports", "levels" or "level", "needed", "find", "polarity",
               "phases", "pass", "tail", ...}; the name does as type when it is one
    passed     name -> {"signal", "min", "max", "outside_for", "after", "shift", "peak",
               "energy"}: what must hold ([pass.NAME] of a plan file)
    board      {"plane": "direct" or {"C": ...}, "strays": {node: C}}
    variant    name -> {"add", "remove", part: value or model}: everything again with a change
    condition  name -> list of values: everything at each of them
    preset     a product standard ("61000-6-1") or a list of them: its tests for the ports;
               `r.left_out` has what they ask for and the plan does not do
    leave_out  kinds of tests of the preset that are not wanted
    settle     time before the disturbance; default: the stop time of the deck's .tran
    only, at   only these tests (names or types), only the port of this name
    html       also write the report as a page with the waveforms of the worst cases
    jobs       runs at the same time; the result does not depend on it
    tune       for a step of tuning: only what decides (no variant), ending at the first
               FAIL; `r`, the result of the step before, puts the runs in the order of its margins

    A result holds for the circuit as modelled: `r.not_covered` and the notes of a test say what
    is not in it. No journal is written. The user guide has all keys (5.12)."""
    tables = {"port": port, "test": test, "pass": passed, "board": board, "variant": variant,
              "condition": condition}
    values = {"preset": [preset] if isinstance(preset, str) else preset and list(preset),
              "leave_out": list(leave_out) or None, "settle": settle, "max_step": max_step, "max_steps": max_steps}
    name, deck_text, _ = _circuit.deck(deck)
    options: dict = {"mode": mode, "lib_dirs": [os.fspath(p) for p in lib_dirs], "text": deck_text,
                     "only": [only] if isinstance(only, str) else list(only), "at": at}
    if deck_text is None and name.lower().endswith(".toml"):
        both = [k for k, v in {**tables, **values}.items() if v is not None]
        if both:
            raise ValueError(f"{name} is a plan file: {both[0].replace('pass', 'passed')} "
                             "belongs into it")
        plan: dict = {}
        options["file"] = name
    else:
        plan = {"deck": name, **values,
                **{k: None if v is None else dict(v) for k, v in tables.items()}}
    order = _order(tune)
    with _circuit.lines(deck):
        code, doc, text, lines = _native._emc(plan, jobs=jobs, html=html and os.fspath(html),
                                              tune=order, **options)
        if not doc:
            raise StudyError(text, code)
    r = json.loads(doc)
    return EmcResult(
        ok=_WORDS.get(r["word"]), word=r["word"], tests=r["tests"],
        left_out=r["left_out"], not_covered=r["not_covered"], notices=r["notices"], runs=[json.loads(x) for x in lines],
        report=r, text=text, _again=(plan, options, lines),
        _last=lines if r.get("tune", {}).get("fail") is None else order or lines)
