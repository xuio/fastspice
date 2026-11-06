"""The standard immunity test-pulse library (`fastspice pulses`, IEC 61000-4-2 ESD,
61000-4-4 EFT/burst, 61000-4-5 surge incl. the Annex A 10/700 us telecom generator
"surge-telecom", whose element values are fitted to Tables A.1 / A.2 and Annex E, not taken
from Figure A.1) as plain SPICE subcircuit files.

    cat = fastspice.pulses()                       # the catalogue (format "fastspice-pulses-1")
    text = fastspice.pulse_lib("esd-contact", 2)   # the .lib text of one level
    paths = fastspice.write_pulse("surge-cwg", 4, "libs/")  # -> ["libs/surge_cwg_l4.lib"]

The same code as the CLI: the text is byte for byte what `fastspice pulses write` writes.
"""
from __future__ import annotations

import json
import os
from typing import Optional, Union

from . import _native
from ._errors import FastspiceError

PathLike = Union[str, "os.PathLike[str]"]


class PulseError(FastspiceError):
    """Unknown pulse name or level (exit 2) or a file that could not be written (4). `stderr`
    holds the CLI's message."""

    error = "pulses"

    def __init__(self, message: str, exit_code: int, stderr: str = ""):
        super().__init__(message, None, {"exit_code": exit_code})
        self.stderr = stderr


def _call(argv: list[str]) -> str:
    code, out, err = _native._pulses(argv)
    if code != 0:
        raise PulseError(err.strip() or f"fastspice pulses exited {code}", code, err)
    return out


def pulses() -> dict:
    """The catalogue: names, levels (kV, subcircuit names), standard, calibration load, and
    the pulses not implemented (`fastspice pulses list --json`)."""
    return json.loads(_call(["list", "--json"]))


def pulse_lib(name: str, level: int) -> str:
    """The `.lib` text of pulse `name` at `level` (`fastspice pulses write NAME --level N -o -`)."""
    return _call(["write", name, "--level", str(level), "-o", "-"])


def write_pulse(name: str, level: Optional[int] = None, path: Optional[PathLike] = None) -> list[str]:
    """Writes `.lib` files and returns their paths: one level (`path` = a directory or a file
    name, default the current directory), or every level of `name` (or of every pulse for
    "all") into the directory `path`."""
    argv = ["write", name]
    if level is not None:
        argv += ["--level", str(level)]
    if path is not None:
        argv += ["-o", os.fspath(path)]
    return _call(argv).splitlines()
