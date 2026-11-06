"""Post-processing analyses of a finished run (`fastspice analyze`, Rust crate fs-analysis).

    rep = fastspice.analyze("settle", "run.raw", ["V(out)"], period_from="V(gate)")
    rep["runs"][0]["settle_time"], rep["summary"]["all_settled"]
    fastspice.analyze("stability", "ac.raw", ["-V(x)/V(y)"], min_pm=45)["runs"][0]["loop"]
    grid = fastspice.analyze("stft", "run.raw", ["V(out)"], frame=1e-3, fmax=1e6)
    grid["runs"][0]["signals"][0]["db"]   # [frame][bin] in dB; bin="g.bin" writes f32 instead
    fastspice.analyze("distortion", "run.raw", ["V(out)"], freq=1e3)["runs"][0]["signals"][0]["thd"]
    fastspice.analyze("noise", "noise.raw", ["V(onoise)"], band=[(10, 1e3), (1e3, 1e5)])

The same code as the CLI and the browser: the result is the CLI's JSON document
(`format` "fastspice-analysis-1") as a dict.
"""
from __future__ import annotations

import json
import os
from typing import Any, Iterable, Optional, Union

from . import _native
from ._errors import FastspiceError

PathLike = Union[str, "os.PathLike[str]"]


class AnalysisError(FastspiceError):
    """An analysis could not run: usage error (exit 2), unreadable raw (4), or the deck given as
    the source failed to simulate (its own exit code). `stderr` holds the CLI's message."""

    error = "analysis"

    def __init__(self, message: str, exit_code: int, stderr: str = ""):
        super().__init__(message, None, {"exit_code": exit_code})
        self.stderr = stderr


def _flag(key: str, value: Any) -> list[str]:
    name = "--" + key.replace("_", "-")
    if value is None or value is False:
        return []
    if value is True:
        return [name]
    if isinstance(value, (list, tuple)):
        if value and all(isinstance(v, (list, tuple)) for v in value):
            # a repeatable option of pairs, e.g. noise band=[(10, 1e3), (1e3, 1e5)]
            return [a for v in value for a in _flag(key, v)]
        return [name, ",".join(str(v) for v in value)]
    if isinstance(value, float):
        return [name, repr(value)]
    return [name, str(value)]


def analyze_args(kind: str, source: Any, signals: Optional[Iterable[str]] = None,
                 **options: Any) -> list[str]:
    """The `fastspice analyze` arguments (after `analyze`) for these options; `source` is a
    path or a `Result` with a `raw_path`."""
    raw = getattr(source, "raw_path", None)
    if raw is None and not isinstance(source, (str, os.PathLike)):
        raise TypeError("source must be a path or a Result run with raw_dir= (it has no raw_path)")
    argv = [kind, os.fspath(raw if raw is not None else source)]
    for s in signals or ():
        argv += ["--signal", str(s)]
    for k, v in options.items():
        argv += _flag(k, v)
    argv.append("--json")
    return argv


def analyze(kind: str, source: Any, signals: Optional[Iterable[str]] = None,
            **options: Any) -> dict:
    """Runs analysis `kind` (e.g. "settle") on a `.raw`, a deck (simulated first) or a `Result`
    with a `raw_path`. Keyword options are the CLI's flags (`period_from="V(g)"`, `freq=66e3`,
    `tol=1e-3`, `cycles=5`, `steps=[1, 2]`, `metrics=["mean", "rms"]`, `no_ltspice_lib=True`);
    a list of pairs repeats the flag (noise `band=[(10, 1e3), (1e3, 1e5)]`).

    Returns the JSON document as a dict. A negative result (e.g. not settled) is in the dict
    (`summary`), never an exception; notices are in each run's `notices`. Raises
    `AnalysisError` on a usage or I/O error."""
    argv = analyze_args(kind, source, signals, **options)
    code, out, err = _native._analyze(argv)
    if code != 0 and not (code == 9 and out):
        msg = err.strip() or f"fastspice analyze exited {code}"
        raise AnalysisError(msg, code, err)
    return json.loads(out)
