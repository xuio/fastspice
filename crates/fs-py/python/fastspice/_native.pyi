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
    texts: Optional[Sequence[Optional[bytes]]] = None,
) -> list[dict[str, Any]]: ...
def plan(
    path: str, *, spec: Optional[str] = None, lib_dirs: Sequence[str] = (), text: Optional[bytes] = None
) -> dict[str, Any]: ...
def _dialect(text: bytes) -> str: ...
def _pieces(path: str) -> dict[str, Any]: ...
def _encode(text: str, encoding: str) -> bytes: ...
def _read_raw(path: str) -> dict[str, Any]: ...
def _analyze(argv: list[str]) -> tuple[int, str, str]: ...
def _pulses(argv: list[str]) -> tuple[int, str, str]: ...
_Fixtures = Sequence[tuple[Sequence[int], "_Network", Sequence[int], Sequence[int]]]
class _Network:
    def __init__(self, f: Sequence[float], z0: Sequence[float], ports: Sequence[str],
                 s: bytes, noise: Sequence[tuple[float, float, float, float, float, float]],
                 large: Sequence[str]) -> None: ...
    @staticmethod
    def read(data: bytes, name: str) -> tuple["_Network", list[str]]: ...
    def write(self, format: str) -> tuple[bytes, int]: ...
    def f(self) -> list[float]: ...
    def z0(self) -> list[float]: ...
    def ports(self) -> list[str]: ...
    def modes(self) -> Optional[list[str]]: ...
    def large(self) -> list[str]: ...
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
    def tdr(self, spec: str) -> str: ...
    def check(self, limits: Sequence[tuple[str, float]], require: Sequence[str],
              symmetry: Optional[str]) -> str: ...
class _Lines:
    def __init__(self, points: Sequence[tuple[Sequence[tuple[str, float]], bool, bytes,
                                              Sequence[tuple[str, bytes]]]],
                 powers: Sequence[tuple[str, Sequence[tuple[str, str, float]]]]) -> None: ...
    def meas(self, cards: Sequence[str],
             ) -> tuple[list[list[tuple[Optional[float], Optional[str]]]], list[str]]: ...
def _hb_wave(f: bytes, x: bytes, t: bytes) -> bytes: ...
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
    hosts: Optional[tuple[Sequence[str], Optional[Sequence[str]], Optional[str]]] = None,
    text: Optional[bytes] = None,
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
    hosts: Optional[tuple[Sequence[str], Optional[Sequence[str]], Optional[str]]] = None,
    text: Optional[bytes] = None,
) -> tuple[int, str, str, list[str]]: ...


# (0, ""), or (exit code, message)
def _tolerance_run(
    study: dict, run: str, raw: str, *, mode: str = "run", lib_dirs: Sequence[str] = (),
    text: Optional[bytes] = None
) -> tuple[int, str]: ...


# plan: the tables of a plan, or {} with file, a plan file. (exit code, JSON report, text report,
# one JSON object per run), or (exit code, "", message, [])
def _emc(
    plan: dict,
    *,
    file: Optional[str] = None,
    jobs: Optional[int] = None,
    mode: str = "run",
    lib_dirs: Sequence[str] = (),
    only: Sequence[str] = (),
    at: Optional[str] = None,
    html: Optional[str] = None,
    text: Optional[bytes] = None,
) -> tuple[int, str, str, list[str]]: ...


# lines: the runs of _emc; out: a .raw, or with deck=True a deck. (0, ""), or (exit code, message)
def _emc_run(
    plan: dict,
    run: int,
    lines: Sequence[str],
    out: str,
    *,
    deck: bool = False,
    file: Optional[str] = None,
    mode: str = "run",
    lib_dirs: Sequence[str] = (),
    only: Sequence[str] = (),
    at: Optional[str] = None,
    text: Optional[bytes] = None,
) -> tuple[int, str]: ...


class TranState:
    time: float
    period: Optional[float]
    ceiling: float
    deck: Any
    def get(self, name: str) -> Optional[float]: ...
    def text(self) -> str: ...
    def run_many(
        self,
        runs: list[tuple[float, Optional[float], list[tuple[str, str, Any]], list[tuple[str, str]]]],
        *,
        jobs: Optional[int] = None,
        vectors: Optional[list[str]] = None,
        all_vectors: bool = False,
        timeout: Optional[float] = None,
        log: bool = False,
    ) -> list[dict[str, Any]]: ...

def _settle(
    deck: str,
    *,
    tstop: Optional[float],
    steady: bool,
    tmax: Optional[float] = None,
    params: list[tuple[str, str, Any]] = ...,
    mode: str = "run",
    spec: Optional[str] = None,
    lib_dirs: Sequence[str] = (),
    timeout: Optional[float] = None,
    deck_text: Optional[bytes] = None,
) -> dict[str, Any]: ...
def _load_state(
    deck: str,
    text: str,
    *,
    params: list[tuple[str, str, Any]] = ...,
    mode: str = "run",
    spec: Optional[str] = None,
    lib_dirs: Sequence[str] = (),
    deck_text: Optional[bytes] = None,
) -> dict[str, Any]: ...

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
        hosts: Optional[tuple[Sequence[str], Optional[Sequence[str]], Optional[str]]] = None,
        text: Optional[bytes] = None,
    ) -> "Study": ...
    # {index, status, reason, applied, points: [{step, values, missing}], steps, notices}
    def run_batch(self, runs: Sequence[tuple[int, Optional[int], Sequence[_Override]]]) -> list: ...
    # [(name, value or None, why it cannot be changed or None)]
    def values(self, patterns: Sequence[str]) -> list: ...
