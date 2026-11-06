"""Exceptions of fastspice: one class per way a deck can end without results.

Each class corresponds to one exit status of the `fastspice -b` CLI (`exit_code`), so a Python
run and a CLI run of the same deck classify the same way.
"""
from __future__ import annotations

from typing import TYPE_CHECKING, Any, Optional

if TYPE_CHECKING:  # pragma: no cover
    from ._api import Result


class FastspiceError(Exception):
    """Base class. `result` is the failed `Result` (ok=False; `None` for `plan`)."""

    #: `Result.error` class of this exception
    error = "error"

    def __init__(self, message: str, result: Optional["Result"] = None, info: Any = None):
        super().__init__(message)
        self.result = result
        self._info = info or {}

    @property
    def exit_code(self) -> int:
        """Exit status `fastspice -b` returns for the same deck."""
        return int(self._info.get("exit_code", 1))

    @property
    def failure(self) -> Optional[str]:
        return self.result.failure if self.result is not None else None


class DeckError(FastspiceError):
    """The deck cannot be run as given (CLI exit 3). `findings`: one dict per feature key."""

    error = "declined"

    @property
    def findings(self) -> list:
        return list(self._info.get("findings", []))

    @property
    def keys(self) -> list:
        """Feature keys (`syntax:...`, `lt:elem:C:rser`, `core:analysis:ac`, ...), deck order."""
        return [f["key"] for f in self.findings]


class ParseError(DeckError):
    """The front end did not understand the deck (a finding of severity `error`)."""

    error = "parse"


class Declined(DeckError):
    """The deck uses constructs fastspice understands but does not implement (yet)."""

    error = "declined"


class SimulationFailed(FastspiceError):
    """The analysis failed (CLI exit 1): `failure` is `op failed`, `timestep too small`,
    `rescue budget`, `fp environment`, `no analysis` or `engine internal`."""

    error = "convergence"


class CheckMismatch(FastspiceError):
    """`mode="check"`: the reference tier T0 and the fast tier differ (CLI exit 5)."""

    error = "mismatch"


class Timeout(FastspiceError, TimeoutError):
    """The run exceeded `timeout` (library only; checked at every Newton iteration, see the README)."""

    error = "timeout"


class Unavailable(FastspiceError):
    """An engine component is not available in this build (CLI exit 6)."""

    error = "unavailable"


class InternalError(FastspiceError):
    """A bug: a Rust panic caught at the boundary (CLI exit 70). Please report with the deck."""

    error = "internal"


class FastspiceIOError(FastspiceError, OSError):
    """The deck or an included file could not be read (CLI exit 4)."""

    error = "io"


class DeckNotFoundError(FastspiceIOError, FileNotFoundError):
    """The deck does not exist."""

    error = "io"


_BY_KIND = {
    "usage": (FastspiceError, "usage error"),
    "notfound": (DeckNotFoundError, "not found"),
    "io": (FastspiceIOError, "io error"),
    "parse": (ParseError, "parse error"),
    "declined": (Declined, "declined"),
    "failed": (SimulationFailed, None),  # the engine's label
    "mismatch": (CheckMismatch, "check mismatch"),
    "unavailable": (Unavailable, "unavailable"),
    "internal": (InternalError, "internal error"),
    "timeout": (Timeout, "timeout"),
    "cancelled": (FastspiceError, "cancelled"),
}


def classify(info: dict) -> tuple:
    """(exception class, `Result.error`, `Result.failure`) of a native error dict."""
    cls, label = _BY_KIND.get(info.get("kind"), (FastspiceError, "error"))
    error = "cancelled" if info.get("kind") == "cancelled" else cls.error
    return cls, error, info.get("label") or label


__all__ = [
    "FastspiceError", "DeckError", "ParseError", "Declined", "SimulationFailed", "CheckMismatch",
    "Timeout", "Unavailable", "InternalError", "FastspiceIOError", "DeckNotFoundError",
]
