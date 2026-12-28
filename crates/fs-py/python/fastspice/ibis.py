"""IBIS buffer model files (`fastspice ibis`).

    f = fastspice.ibis.load("dram.ibs")
    [c["name"] for c in f.components]             # pins: f.pins("CHIP")
    f.selectors["DQ"]                             # [{"model": .., "description": ..}, ...]
    e = f.model("DQ_34").edges("min")             # switching functions ku(t), kd(t)
    e["rising"]["t"], e["rising"]["ku"], e["rising"]["kd"]
    for finding in f.check("DQ_34")["findings"]: ...

A run reads the file itself: `.ibis` card and X part, USER-GUIDE section 5.9. The same code as the
command line; the dicts are its `--json` documents (format "fastspice-ibis-1").
"""
from __future__ import annotations

import json
import os
from typing import Any, Optional, Union

from . import _native
from ._errors import FastspiceError

__all__ = ["load", "File", "Model", "IbisError"]

PathLike = Union[str, "os.PathLike[str]"]


class IbisError(FastspiceError):
    """Not an IBIS file (exit 3), an unknown or unusable model (2) or an unreadable file (4)."""

    error = "ibis"

    def __init__(self, message: str, exit_code: int, stderr: str = ""):
        super().__init__(message, None, {"exit_code": exit_code})
        self.stderr = stderr


def _call(argv: list[str]) -> dict[str, Any]:
    code, out, err = _native._ibis([*argv, "--json"])
    if code != 0:
        raise IbisError(err.strip() or f"fastspice ibis exited {code}", code, err)
    return json.loads(out)


class Model:
    """One model of a file. `info` holds what `ibis list` says about it."""

    def __init__(self, path: str, info: dict[str, Any]):
        self.path = path
        self.info = info
        self.name: str = info["name"]

    def edges(self, corner: str = "typ") -> dict[str, Any]:
        """The switching functions a run uses in `corner` ("typ", "min", "max"): `rising` and
        `falling` with the lists `t` (s, since the input switched), `ku` and `kd`."""
        return _call(["edges", self.path, "--model", self.name, "--corner", corner])

    def __repr__(self) -> str:
        return f"<ibis model {self.name} ({self.info['type']})>"


class File:
    """An IBIS file. `contents` is the document of `ibis list`."""

    def __init__(self, path: PathLike):
        self.path = os.fspath(path)
        self.contents = _call(["list", self.path])

    @property
    def components(self) -> list[dict[str, Any]]:
        return self.contents["components"]

    @property
    def selectors(self) -> dict[str, list[dict[str, str]]]:
        """Choices of each model selector."""
        return {s["name"]: s["choices"] for s in self.contents["selectors"]}

    @property
    def models(self) -> list[str]:
        return [m["name"] for m in self.contents["models"]]

    def pins(self, component: Optional[str] = None) -> list[dict[str, Any]]:
        """Pins of a component; the name may be left out when the file has only one."""
        all_ = self.components
        if component is None and len(all_) == 1:
            return all_[0]["pins"]
        for c in all_:
            if c["name"] == component:
                return c["pins"]
        raise KeyError(f"component {component!r}; the file has {[c['name'] for c in all_]}")

    def model(self, name: str) -> Model:
        for m in self.contents["models"]:
            if m["name"] == name:
                return Model(self.path, m)
        raise KeyError(f"model {name!r}; the file has {self.models}")

    def check(self, model: Optional[str] = None) -> dict[str, Any]:
        """Contradictions inside the file (`ibis check`), for one model or all."""
        return _call(["check", self.path, *(["--model", model] if model else [])])


def load(path: PathLike) -> File:
    """Reads an IBIS file (`.ibs`)."""
    return File(path)
