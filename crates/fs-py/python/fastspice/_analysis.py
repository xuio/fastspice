"""Post-processing analyses of a finished run (`fastspice analyze`, Rust crate fs-analysis).

    rep = fastspice.analyze("settle", "run.raw", ["V(out)"], period_from="V(gate)")
    rep["runs"][0]["settle_time"], rep["summary"]["all_settled"]
    fastspice.analyze("stability", "ac.raw", ["-V(x)/V(y)"], min_pm=45)["runs"][0]["loop"]
    fastspice.analyze("stability", "ac.raw")   # every .loopgain probe of the deck
    grid = fastspice.analyze("stft", "run.raw", ["V(out)"], frame=1e-3, fmax=1e6)
    grid["runs"][0]["signals"][0]["db"]   # [frame][bin] in dB; bin="g.bin" writes f32 instead
    eye = fastspice.analyze("eye", "run.raw", ["V(p)-V(n)"], freq=1e9, mask="rx.mask", no_grid=True)
    eye["runs"][0]["signals"][0]["height"], eye["summary"]["mask_pass"]
    fastspice.analyze("distortion", "run.raw", ["V(out)"], freq=1e3)["runs"][0]["signals"][0]["thd"]
    fastspice.analyze("noise", "noise.raw", ["V(onoise)"], band=[(10, 1e3), (1e3, 1e5)])
    z = fastspice.analyze("impedance", "pdn.raw", ["V(vdd)/I(I1)"], target=[(1e4, 5e-3), (1e6, 5e-3)])
    z["runs"][0]["impedances"][0]["verdict"], z["summary"]["all_ok"]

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


def _target(value: Any, name: str = "") -> list[str]:
    """`target=` of the impedance check: ohms, a list of `(f, ohm)`, `{"vdd": .., "ripple": ..,
    "step": ..}`, the CLI's text, or `{"Z11": <one of these>, ...}`."""
    if value is None:
        return []
    if isinstance(value, dict):
        if {str(k).lower() for k in value} != {"vdd", "ripple", "step"}:
            return [a for k, v in value.items() for a in _target(v, f"{k}=")]
        text = ",".join(f"{k}={v if isinstance(v, str) else repr(float(v))}"
                        for k, v in value.items())
    elif isinstance(value, str):
        text = value
    elif hasattr(value, "__iter__"):
        text = ",".join(f"{float(f)!r}:{float(z)!r}" for f, z in value)
    else:
        text = repr(float(value))
    return ["--target", name + text]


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
        argv += _target(v) if k == "target" and kind == "impedance" else _flag(k, v)
    argv.append("--json")
    return argv


def analyze(kind: str, source: Any, signals: Optional[Iterable[str]] = None,
            **options: Any) -> dict:
    """Runs analysis `kind` (e.g. "settle") on a `.raw`, a deck (simulated first) or a `Result`
    with a `raw_path`. Keyword options are the CLI's flags (`period_from="V(g)"`, `freq=66e3`,
    `tol=1e-3`, `cycles=5`, `steps=[1, 2]`, `metrics=["mean", "rms"]`, `no_ltspice_lib=True`);
    a list of pairs repeats the flag (noise `band=[(10, 1e3), (1e3, 1e5)]`). The `target` of
    "impedance" is a number, a list of `(f, ohm)`, `{"vdd": 0.9, "ripple": 0.03, "step": 10}`, or
    a dict of these by impedance, `{"Z11": 5e-3, "Z22": [(1e4, 1e-2), (1e8, 1.0)]}`.

    Returns the JSON document as a dict. A negative result (e.g. not settled) is in the dict
    (`summary`), never an exception; notices are in each run's `notices`. Raises
    `AnalysisError` on a usage or I/O error."""
    argv = analyze_args(kind, source, signals, **options)
    code, out, err = _native._analyze(argv)
    if code != 0 and not (code == 9 and out):
        msg = err.strip() or f"fastspice analyze exited {code}"
        raise AnalysisError(msg, code, err)
    return json.loads(out)
