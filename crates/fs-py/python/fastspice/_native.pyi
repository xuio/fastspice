# Rust half of fastspice (crates/fs-py/src/lib.rs). Private: use the functions of `fastspice`.
from typing import Any, Callable, Optional, Sequence

__version__: str
SPEC_VERSION: str
SPEC_VERSIONS: list[str]

# One dict per deck; `notices`: [{kind: str, severity: "notice" | "warning", step: Optional[int],
# t: Optional[float], count: int, message: str}] (also of a failed simulation).
def run_many(
    paths: Sequence[str],
    *,
    jobs: Optional[int] = None,
    mode: str = "run",
    spec: Optional[str] = None,
    vectors: Optional[Sequence[str]] = None,
    all_vectors: bool = False,
    timeout: Optional[float] = None,
    lib_dirs: Sequence[str] = (),
    meas_precision: Optional[str] = None,
    raw_double: bool = False,
    log: bool = False,
    hosts: Optional[Sequence[str]] = None,
    ssh_cmd: Optional[Sequence[str]] = None,
    exe: Optional[str] = None,
    estimates: Optional[Sequence[Optional[float]]] = None,
    progress: Optional[Callable[[dict[str, Any]], Any]] = None,
    cancel: Optional[Any] = None,
    notices: str = "all",
    raw_dir: Optional[str] = None,
) -> list[dict[str, Any]]: ...
def plan(path: str, *, spec: Optional[str] = None, lib_dirs: Sequence[str] = ()) -> dict[str, Any]: ...
def _read_raw(path: str) -> dict[str, Any]: ...
def _analyze(argv: list[str]) -> tuple[int, str, str]: ...
def _pulses(argv: list[str]) -> tuple[int, str, str]: ...
def _selftest(what: str) -> dict[str, Any]: ...
