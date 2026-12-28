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
_Fixtures = Sequence[tuple[Sequence[int], "_Network", Sequence[int], Sequence[int]]]
class _Network:
    def __init__(self, f: Sequence[float], z0: Sequence[float], ports: Sequence[str],
                 s: bytes, noise: Sequence[tuple[float, float, float, float, float]]) -> None: ...
    @staticmethod
    def read(data: bytes, name: str) -> tuple["_Network", list[str]]: ...
    def write(self, format: str) -> tuple[bytes, int]: ...
    def f(self) -> list[float]: ...
    def z0(self) -> list[float]: ...
    def ports(self) -> list[str]: ...
    def modes(self) -> Optional[list[str]]: ...
    def matrix(self, kind: str) -> bytes: ...
    def renormalize(self, z0: Sequence[float]) -> "_Network": ...
    def deembed(self, fixtures: _Fixtures) -> tuple["_Network", list[float], int]: ...
    def embed(self, fixtures: _Fixtures) -> "_Network": ...
    def cascade(self, next: "_Network") -> "_Network": ...
    def mixed(self, pairs: str) -> "_Network": ...
    def single_ended(self) -> "_Network": ...
    def select(self, ports: str) -> "_Network": ...
    def window(self, from_: float, to: float) -> "_Network": ...
    def quantities(self, gs: tuple[float, float],
                   gl: tuple[float, float]) -> list[tuple[str, list[float]]]: ...
    def noise(self, gs: tuple[float, float], circles: Sequence[float],
              ) -> Optional[tuple[list[float], list[tuple[str, list[float]]]]]: ...
    def check(self, limits: Sequence[tuple[str, float]], require: Sequence[str],
              symmetry: Optional[str]) -> str: ...
def _ibis(argv: list[str]) -> tuple[int, str, str]: ...
def _selftest(what: str) -> dict[str, Any]: ...


# (target, operation "=", "*" or "+", number or text such as "4.7k")
_Override = tuple[str, str, float | str]


# (exit code, JSON report, text report, [text report of the tolerance check, *its runs]), or
# (exit code, "", message, [])
def _optimize(
    study: dict,
    *,
    jobs: Optional[int] = None,
    mode: str = "run",
    lib_dirs: Sequence[str] = (),
) -> tuple[int, str, str, list[str]]: ...


# (exit code, JSON report, text report, one JSON object per run), or (exit code, "", message, [])
def _tolerance(
    study: dict,
    *,
    jobs: Optional[int] = None,
    mode: str = "run",
    lib_dirs: Sequence[str] = (),
    only: Optional[str] = None,
    freeze: int = 0,
    starts: Optional[int] = None,
) -> tuple[int, str, str, list[str]]: ...


# (0, ""), or (exit code, message)
def _tolerance_run(
    study: dict, run: str, raw: str, *, mode: str = "run", lib_dirs: Sequence[str] = ()
) -> tuple[int, str]: ...


class Study:
    def __new__(
        cls,
        deck: str,
        *,
        jobs: Optional[int] = None,
        mode: str = "run",
        spec: Optional[str] = None,
        lib_dirs: Sequence[str] = (),
        max_steps: Optional[int] = None,
        goals: Sequence[tuple[str, str, Optional[float], Optional[float]]] = (),
    ) -> "Study": ...
    # {index, status, reason, applied, points: [{step, values, missing}], steps, notices}
    def run_batch(self, runs: Sequence[tuple[int, Optional[int], Sequence[_Override]]]) -> list: ...
    # [(name, value or None, why it cannot be changed or None)]
    def values(self, patterns: Sequence[str]) -> list: ...
