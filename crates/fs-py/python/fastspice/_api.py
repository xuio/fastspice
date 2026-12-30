"""run / run_many / plan and their result types (see README.md of crates/fs-py)."""
from __future__ import annotations

import os
import shutil
import warnings
from dataclasses import dataclass, field
from typing import Any, Iterable, Optional, Sequence, Union

from . import _circuit, _native
from ._circuit import Circuit
from ._errors import FastspiceError, classify
from ._hb import HbSteps, Sidebands, Spectrum, sidebands, spectrum
from ._sparam import SParams, only, step_sparams

try:  # numpy is optional: vectors are numpy arrays when it is importable, else lists
    import numpy as _np
except ImportError:  # pragma: no cover - depends on the environment
    _np = None

SPEC_VERSION: str = _native.SPEC_VERSION

PathLike = Union[str, "os.PathLike[str]"]
#: the path of a deck, or a `Circuit`
Deck = Union[str, "os.PathLike[str]", Circuit]

#: `Result.hb_steps`: this many different warnings one by one
_MOST_SAID = 8

_DTYPES = {"f8": ("=f8", "d"), "f4": ("=f4", "f"), "c16": ("=c16", "d")}

#: Counters that legitimately differ between runs of the same deck in one process (the T2 LU
#: code cache is shared by all runs; background compiles attach at a nondeterministic step).
#: `lu_step_reused` / `lu_step_cache_hits`: attaching T2 clears the step-factorization reuse.
NONDETERMINISTIC_STATS = frozenset({"lu_t2_iterations", "lu_jit_compiles", "lu_jit_errors",
                                    "lu_step_reused", "lu_step_cache_hits"})


def _array(dtype: str, buf: bytes):
    """A vector from the native bytes: numpy array (read-only view of `buf`) or list."""
    np_dtype, code = _DTYPES[dtype]
    if _np is not None:
        return _np.frombuffer(buf, dtype=np_dtype)
    values = memoryview(buf).cast(code).tolist()
    if dtype == "c16":
        return [complex(values[i], values[i + 1]) for i in range(0, len(values), 2)]
    return values


class _Counters:
    """`stats` built on request (`Step`, `Result`): a run has about 180 counters, most sweeps
    read none of them, and as dicts they were most of a result's memory. The result keeps the
    native `(names, values)`; the first access makes the dict, an ordinary attribute from then
    on. `extra` counters go last."""

    def _set_counters(self, packed: tuple, **extra: int) -> None:
        self.__dict__.pop("stats", None)
        self.__dict__["_counters"] = (packed, extra)

    def __getattr__(self, name: str):
        # only called for a name that is not there: `stats` before its first use
        packed = self.__dict__.get("_counters") if name == "stats" else None
        if packed is None:
            if name == "stats" and "stats" in self.__dict__:  # another thread made it just now
                return self.__dict__["stats"]
            raise AttributeError(f"{type(self).__name__!r} object has no attribute {name!r}")
        (names, values), extra = packed
        d = dict(zip(names, memoryview(values).cast("Q")))
        d.update(extra)
        # one step for all threads: the first dict made is the attribute
        d = self.__dict__.setdefault("stats", d)
        self.__dict__.pop("_counters", None)
        return d


@dataclass
class Fra:
    """`.fra` result of one `@` device in one run or `.step` point."""

    #: device name without the `@` ("1" for `@1`)
    device: str
    #: True for an impedance device (`zm`): `response` is Z, there are no margins
    impedance: bool = False
    #: frequencies in Hz, ascending
    frequency: object = None
    #: complex gain V(out)/V(in) (as LTspice: the negated loop gain, -T), or the impedance
    response: object = None
    #: peak-to-peak stimulus per frequency
    stimulus: object = None
    #: complex gain at the internal node (`intnode=`), else None
    internal: object = None
    #: where |gain| falls through 0 dB, Hz (None: it does not), and the phase margin there, deg
    crossover_freq: Optional[float] = None
    phase_margin: Optional[float] = None
    #: gain margin in dB and its frequency (None: the loop phase does not cross -180 deg)
    gain_margin: Optional[float] = None
    gain_margin_freq: Optional[float] = None


@dataclass
class Step(_Counters):
    """One `.step` point (the only one when the deck is not stepped)."""

    index: int
    #: swept names and values (empty when not stepped)
    params: dict = field(default_factory=dict)
    #: `.meas` name (lower case) -> value (float; complex for AC); FAILed ones are absent
    meas: dict = field(default_factory=dict)
    #: names of FAILed or erroneous `.meas`, card order
    failed_meas: list = field(default_factory=list)
    #: name -> why it failed (`fail: NoCrossing`, `error: <message>`)
    meas_errors: dict = field(default_factory=dict)
    #: requested vectors: name -> numpy array (or list), values as the `.raw` stores them
    vectors: dict = field(default_factory=dict)
    missing_vectors: list = field(default_factory=list)
    #: engine counters of this point (the per-step objects of the CLI's `deck.stats.json`)
    stats: dict = field(default_factory=dict)
    #: the line `fastspice -b --stats` prints for this point
    summary: str = ""
    #: run messages (OP status, Def Con lines), as in the `.log`, and what harmonic balance says
    #: about this point
    messages: list = field(default_factory=list)
    #: `.fra` decks: device name -> `Fra` (this point's margins and response)
    fra: dict = field(default_factory=dict)

    @property
    def sparams(self) -> "dict[str, SParams]":
        """The networks of this point (`.net`, `.lin`, `.sp`), by the name in the vectors
        (`v1` of `S21(v1)`). Needs their S vectors: run with `vectors="all"`."""
        return step_sparams(self.messages, self.vectors)

    @property
    def sparam(self) -> SParams:
        """The only network of `sparams`; ValueError if there is none or more than one."""
        return only(self.sparams)

    @property
    def hb(self) -> Spectrum:
        """The lines of this point of a `.hb` run: run with `vectors="all"`. The WARNINGs of the
        run about this solution come as Python warnings too."""
        return spectrum(self.messages, self.vectors, self.params, self._powers)

    @property
    def sidebands(self) -> Sidebands:
        """The columns of `.ac ... hb` or `.noise ... hb` by sideband."""
        return sidebands(self.messages, self.vectors)

    #: `P(name)` of a `.hb` deck: name -> voltage column, current column, sign per terminal
    _powers: list = field(default_factory=list, repr=False, compare=False)


@dataclass
class Result(_Counters):
    """Outcome of one deck. Failed decks (`ok=False`) carry the error fields and are only
    returned with `raise_on_error=False` (`run_many` default); otherwise the exception holds
    the result in `.result`."""

    deck: str
    ok: bool
    #: error class: parse, declined, convergence, mismatch, timeout, unavailable, internal, io,
    #: cancelled (None when ok)
    error: Optional[str] = None
    #: specific label: `timestep too small`, `op failed`, `rescue budget`, `parse error`,
    #: `declined`, `timeout`, `internal error`, ... (None when ok)
    failure: Optional[str] = None
    #: the exit status `fastspice -b` returns for this deck
    exit_code: int = 0
    #: the CLI's error text
    message: Optional[str] = None
    #: unstepped: name -> value; stepped: name -> [value or None per step]
    meas: dict = field(default_factory=dict)
    failed_meas: list = field(default_factory=list)
    #: unstepped: name -> array; stepped: name -> [array per step]
    vectors: dict = field(default_factory=dict)
    missing_vectors: list = field(default_factory=list)
    #: `.fra` decks: unstepped: device name -> `Fra`; stepped: device name -> [`Fra` per step]
    fra: dict = field(default_factory=dict)
    #: counters summed over the steps (the CLI's `deck.stats.json` totals) and `nsteps`
    stats: dict = field(default_factory=dict)
    steps: list = field(default_factory=list)
    stepped: bool = False
    mode: str = "run"
    spec_version: str = SPEC_VERSION
    #: feature keys of a parse error or decline (deck order)
    decline_keys: list = field(default_factory=list)
    #: findings of a parse error or decline: {key, severity, loc, message, text}
    declines: list = field(default_factory=list)
    #: front-end warnings (same dicts) and unparseable `.meas` cards ({key, card, message})
    warnings: list = field(default_factory=list)
    meas_diags: list = field(default_factory=list)
    #: runtime notices and warnings (guards, operating-point fallbacks, device notes), also of a
    #: failed simulation up to its failure: {kind, severity ("notice" or "warning"), step (index
    #: into `steps`, None: the whole deck), t (seconds of the first event or None), count,
    #: message}. Empty for the other errors (declines, timeout, ...)
    notices: list = field(default_factory=list)
    #: True when the `.raw` (and so the vectors) hold double values
    raw_double: bool = False
    #: precision `.meas` saw: "f32" (LTspice default) or "f64"
    meas_precision: str = "f32"
    tstart: float = 0.0
    #: the `.log` text (only with `log=True`)
    log: str = ""
    #: wall time of the job (load, simulation, outputs), queueing excluded
    wall_s: float = 0.0
    #: `run_many(..., hosts=...)`: the host that produced the result (`HostSpec` name such as
    #: "local", "user@box", "10.0.0.2:47800", or "this process"); None for local runs
    host: Optional[str] = None
    #: `raw_dir=`: the `.raw` this run wrote (`<raw_dir>/<deck stem>.raw`); None otherwise and
    #: for a failed run
    raw_path: Optional[str] = None
    #: of a run that started from a `State`: the state at its end. Its times count from the start,
    #: whose own time is `tstart`
    state: object = None

    def __bool__(self) -> bool:
        return self.ok

    def exception(self) -> Optional[FastspiceError]:
        """The exception `run` raises for this result (None when ok)."""
        if self.ok:
            return None
        cls, _, _ = classify(self._info)
        return cls(self.message or self.failure or "failed", self, self._info)

    @property
    def sparams(self) -> "dict[str, SParams]":
        """The networks of an unstepped deck, `Step.sparams`; stepped: use `steps[i].sparams`."""
        if self.stepped:
            raise ValueError("a stepped deck has networks per point: use result.steps[i].sparams")
        return self.steps[0].sparams if self.steps else {}

    @property
    def sparam(self) -> SParams:
        """The only network of `sparams`; ValueError if there is none or more than one."""
        return only(self.sparams)

    def _only_step(self, what: str) -> Step:
        if self.stepped:
            raise ValueError(f"a stepped deck has one per point: use result.steps[i].{what}")
        if not self.steps:
            raise ValueError("this run has no result")
        return self.steps[0]

    @property
    def hb(self) -> Spectrum:
        """The lines of an unstepped `.hb` run, `Step.hb`; stepped: `hb_steps`."""
        st = self._only_step("hb, or result.hb_steps")
        return spectrum(st.messages, st.vectors, st.params, st._powers)

    @property
    def hb_steps(self) -> HbSteps:
        """The lines of every `.step` point of a `.hb` run, and the measures that need several
        levels (`p1db`, the slope of `ip3`)."""
        # one Python warning per text, not per point
        return HbSteps(_all_points(self.steps))

    @property
    def sidebands(self) -> Sidebands:
        """The sidebands of an unstepped `.ac ... hb` or `.noise ... hb`, `Step.sidebands`."""
        st = self._only_step("sidebands")
        return sidebands(st.messages, st.vectors)

    def minus(self, other: "Result") -> "Result":
        """What `self` has more than `other`: the vectors both have, as differences on the times of
        both, each interpolated linearly (so its error is that of the two runs). For two runs from
        one `State`: what the disturbance alone does. Needs numpy."""
        if _np is None:
            raise ImportError("Result.minus needs numpy")
        a, b = (r.raise_for_error()._only_step("vectors").vectors for r in (self, other))
        if "time" not in a or "time" not in b:
            raise ValueError("both runs need the vector \"time\"")
        if self.tstart != other.tstart:
            raise ValueError("the runs start at different times")
        end = min(a["time"][-1], b["time"][-1])
        t = _np.union1d(a["time"], b["time"])
        t = t[t <= end]
        d = {"time": t}
        for n in a:
            if n != "time" and n in b:
                d[n] = _np.interp(t, a["time"], a[n]) - _np.interp(t, b["time"], b[n])
        return Result(deck=self.deck, ok=True, vectors=d, steps=[Step(index=0, vectors=d)],
                      mode=self.mode, spec_version=self.spec_version, raw_double=True,
                      tstart=self.tstart)

    def raise_for_error(self) -> "Result":
        """Raise the matching exception if the deck failed; return self otherwise."""
        e = self.exception()
        if e is not None:
            raise e
        return self

    def to_dict(self, vectors: bool = False, log: bool = False) -> dict:
        """JSON-friendly summary (vectors as lists only on request)."""
        d = {k: getattr(self, k) for k in (
            "deck", "ok", "error", "failure", "exit_code", "message", "meas", "failed_meas",
            "stats", "stepped", "mode", "spec_version", "decline_keys", "wall_s")}
        if self.host is not None:
            d["host"] = self.host
        if vectors:
            def lst(v):
                v = v.tolist() if hasattr(v, "tolist") else list(v)
                return [{"re": z.real, "im": z.imag} if isinstance(z, complex) else z for z in v]
            d["vectors"] = {k: ([lst(x) for x in v] if self.stepped else lst(v))
                            for k, v in self.vectors.items()}
        if log:
            d["log"] = self.log
        return d

    _info: dict = field(default_factory=dict, repr=False, compare=False)


def _all_points(steps: list) -> list:
    points = [Spectrum(s.messages, s.vectors, s.params, s._powers) for s in steps]
    said = [m for m in dict.fromkeys(w for p in points for w in p.warnings)]
    for m in said[:_MOST_SAID]:
        warnings.warn(m[len("WARNING: "):], stacklevel=3)
    if len(said) > _MOST_SAID:
        warnings.warn(f"{len(said) - _MOST_SAID} more warnings of this .hb run: see the `warnings` "
                      "of every point", stacklevel=3)
    return points


def _finding_keys(findings: list) -> list:
    return [f["key"] for f in findings]


def _step(index: int, s: dict) -> Step:
    st = Step(index=index, params=dict(s["params"]),
              summary=s["summary"], messages=list(s["messages"]),
              missing_vectors=list(s["missing"]))
    st._set_counters(s["counters"])
    for name, status, value in s["meas"]:
        if status == "ok":
            st.meas[name] = value
        else:
            st.failed_meas.append(name)
            st.meas_errors[name] = f"{status}: {value}"
    for name, dtype, buf in s["vectors"]:
        st.vectors[name] = _array(dtype, buf)
    for r in s["fra"]:
        kw = {k: v for k, v in r.items() if k != "vectors"}
        kw.update({name: _array(dtype, buf) for name, dtype, buf in r["vectors"]})
        st.fra[r["device"]] = Fra(**kw)
    return st


def _result(deck: str, d: dict, mode: str, spec: Optional[str]) -> Result:
    r = _result0(deck, d, mode, spec)
    r.host = d.get("host")
    rp = d.get("raw_path")
    r.raw_path = None if rp is None else os.fspath(rp)
    return r


def _result0(deck: str, d: dict, mode: str, spec: Optional[str]) -> Result:
    spec_version = spec.upper() if spec else SPEC_VERSION
    if not d["ok"]:
        info = dict(d["error"])
        _, error, failure = classify(info)
        findings = list(info.get("findings", []))
        return Result(deck=deck, ok=False, error=error, failure=failure,
                      exit_code=d["exit_code"], message=info.get("message"), mode=mode,
                      spec_version=spec_version, decline_keys=_finding_keys(findings),
                      declines=findings, notices=list(d["notices"]), _info=info)
    steps = [_step(k, s) for k, s in enumerate(d["steps"])]
    for st in steps:
        st._powers = d["powers"]
    stepped = bool(d["stepped"])
    r = Result(deck=deck, ok=True, exit_code=d["exit_code"], steps=steps, stepped=stepped, mode=mode,
               spec_version=spec_version, warnings=list(d["warnings"]),
               meas_diags=list(d["meas_diags"]), notices=list(d["notices"]),
               raw_double=d["raw_double"],
               meas_precision=d["meas_precision"], tstart=d["tstart"], log=d["log"] or "",
               wall_s=d["wall_s"], _info={"exit_code": 0})
    # totals as the CLI's deck.stats.json has them (computed by fs-cli), then nsteps
    r._set_counters(d["totals"], nsteps=len(steps))
    names: list = []
    for st in steps:
        for n in list(st.meas) + st.failed_meas:
            if n not in names:
                names.append(n)
    failed: list = []
    for st in steps:
        failed += [n for n in st.failed_meas if n not in failed]
    r.failed_meas = failed
    if stepped:
        r.meas = {n: [st.meas.get(n) for st in steps] for n in names}
        r.vectors = {n: [st.vectors.get(n) for st in steps] for n in steps[0].vectors}
        devs = dict.fromkeys(n for st in steps for n in st.fra)
        r.fra = {n: [st.fra.get(n) for st in steps] for n in devs}
    else:
        r.meas = dict(steps[0].meas) if steps else {}
        r.vectors = dict(steps[0].vectors) if steps else {}
        r.fra = dict(steps[0].fra) if steps else {}
    r.missing_vectors = list(steps[0].missing_vectors) if steps else []
    return r


def _vector_args(vectors) -> tuple:
    if vectors is None:
        return None, False
    if isinstance(vectors, str):
        return (None, True) if vectors.lower() == "all" else ([vectors], False)
    vs = [str(v) for v in vectors]
    return vs, False


def _run(paths: Sequence, jobs: Optional[int], mode: str, spec: Optional[str], vectors,
         timeout: Optional[float], lib_dirs: Iterable, meas_precision: Optional[str],
         raw_double: bool, log: bool, notices: str = "all", raw_dir=None, **hosts) -> list:
    names, all_vectors = _vector_args(vectors)
    decks = [_circuit.deck(p) for p in paths]
    texts = [t for _, t, _ in decks]
    if any(t is not None for t in texts):
        hosts["texts"] = texts
    raw = _native.run_many(
        [p for p, _, _ in decks], jobs=jobs, mode=mode, spec=spec, vectors=names, all_vectors=all_vectors,
        timeout=None if timeout is None else float(timeout),
        lib_dirs=[os.fspath(p) for p in lib_dirs], meas_precision=meas_precision,
        raw_double=bool(raw_double), log=bool(log), notices=str(notices),
        raw_dir=None if raw_dir is None else os.fspath(raw_dir), **hosts)
    # each native dict goes as soon as its result is made
    raw.reverse()
    return [_result(name, _circuit.explain(p, raw.pop()), mode, spec)
            for p, (_, _, name) in zip(paths, decks)]


def _host_args(decks: list, hosts, ssh_cmd, exe, estimates, progress, cancel) -> dict:
    """The native multi-host keywords (none without `hosts`)."""
    if hosts is None:
        if any(x is not None for x in (ssh_cmd, exe, estimates, progress, cancel)):
            raise ValueError("ssh_cmd, exe, estimates, progress and cancel need hosts=")
        return {}
    hosts = [hosts] if isinstance(hosts, str) else [str(h) for h in hosts]
    if isinstance(ssh_cmd, str):
        ssh_cmd = ssh_cmd.split()
    elif ssh_cmd is not None:
        ssh_cmd = [str(a) for a in ssh_cmd]
    if exe is None:
        exe = os.environ.get("FASTSPICE_EXE") or shutil.which("fastspice")
    est = None
    if estimates is not None:
        by = {}
        for k, v in dict(estimates).items():
            by[os.path.abspath(os.fspath(k))] = None if v is None else float(v)
        est = [by.get(os.path.abspath(d)) for d in decks]
    return dict(hosts=hosts, ssh_cmd=ssh_cmd, exe=None if exe is None else os.fspath(exe),
                estimates=est, progress=progress, cancel=cancel)


def _study_hosts(hosts, ssh_cmd, exe):
    """`hosts=` of `Study`, `tolerance` and `optimize` for the native call."""
    h = _host_args([], hosts, ssh_cmd, exe, None, None, None)
    return (h["hosts"], h["ssh_cmd"], h["exe"]) if h else None


def run(path: Deck, *, mode: str = "run", spec: Optional[str] = None, vectors=None,
        timeout: Optional[float] = None, lib_dirs: Iterable[PathLike] = (),
        meas_precision: Optional[str] = None, raw_double: bool = False, log: bool = False,
        raise_on_error: bool = True, notices: str = "all",
        raw_dir: Optional[PathLike] = None) -> Result:
    """Simulate one deck, a file or a `Circuit`, like `fastspice -b` (no files written unless
    `raw_dir`) and return its `Result`.

    mode      "run" (fast tier), "ref" (reference tier T0) or "check" (both in lockstep).
    spec      spec version name (default: the latest, `fastspice.SPEC_VERSION`).
    vectors   None (only .meas), "all", or names such as ["time", "V(out)", "I(R1)"]
              (case-insensitive); values as the `.raw` stores them: time as float64, the other
              columns float32 unless the deck sets `.options numdgt>=7` or `raw_double=True`.
    timeout   seconds of wall time for this deck (checked at every Newton iteration; see the README).
    lib_dirs  LTspice library directories (the CLI's `--lib`).
    meas_precision  None (LTspice's rule), "f32" or "f64" (the CLI's --meas-f32/--meas-f64).
    log       also return the `.log` text the CLI would write.
    notices   "all" (default): every NOTICE line on stderr as it comes; "summary": counted per
              kind, one line per kind on stderr when the call ends (the CLI's --notices; the
              log keeps every line). Process-wide while the call runs.
    raw_dir   an existing directory: also write the `.raw` there as `<deck stem>.raw` (FRA raws
              as `<stem>.fra_<dev>.raw`), the bytes `fastspice -b` writes except the `Date:`
              line; an earlier one goes first (a failed run leaves none). `Result.raw_path`.
    raise_on_error  raise the matching `FastspiceError` if the deck fails (default);
              False: return the failed `Result` (ok=False) instead.

    The GIL is released while the deck runs; Ctrl-C cancels the run (KeyboardInterrupt).
    """
    (r,) = _run([path], 1, mode, spec, vectors, timeout, lib_dirs, meas_precision,
                raw_double, log, notices, raw_dir)
    if raise_on_error and not r.ok:
        raise r.exception()
    return r


class Results(list):
    """The list `run_many` returns (one `Result` per deck, input order).

    `hosts`: with `hosts=`, the per-host summary of the batch, one dict per host that
    was probed or ran a deck, in `hosts` order: {"host", "slots", "speed" (1 / probe-deck
    seconds per slot), "decks" (results that came from it), "wall_s" (their summed wall
    seconds), "per_slot_s" (wall_s / slots)}; without `hosts=` it is None.
"""

    hosts: Optional[list] = None


def run_many(paths: Iterable[Deck], jobs: Optional[int] = None, *, mode: str = "run",
             spec: Optional[str] = None, vectors=None, timeout: Optional[float] = None,
             lib_dirs: Iterable[PathLike] = (), meas_precision: Optional[str] = None,
             raw_double: bool = False, log: bool = False,
             raise_on_error: bool = False, hosts=None, ssh_cmd=None, exe=None,
             estimates: Optional[dict] = None, progress=None, cancel=None,
             notices: str = "all", raw_dir: Optional[PathLike] = None) -> list:
    """Run many decks on `jobs` threads (default: the available CPUs), results in input order.

    Same options as `run` (applied to every deck; `timeout` per deck; `raw_dir`: one `.raw` per
    deck, so two decks with the same stem raise ValueError). A failed deck gives a
    `Result` with ok=False (`raise_on_error=True`: raise the first failure in input order after
    all decks finished). Results do not depend on `jobs`.

    hosts     run the decks on worker hosts like `fastspice batch --hosts`: a list of host
              entries (or one comma-separated string) such as "local?jobs=4",
              "ssh://user@box?jobs=16&bin=/opt/fastspice", "tcp://10.0.0.2?fp=sha256:..."; every
              host must run this build. No deck simulates in this process unless "local" is
              listed. `jobs` is refused (per host: `?jobs=N`). Each `Result` gets `.host`.
              `?qos=utility|background` on a host entry runs its deck processes at a lower
              priority (nice 10 / 19; macOS QoS; Windows below normal / idle); results do not
              change. With `raw_dir` the hosts return the `.raw` files (as the CLI fetches them).
              Each host's speed is measured with a probe deck; the split follows each host's
              share of the WORK, not the deck count: decks are queued largest first and the
              fast hosts take the front, so a fast host may run fewer, longer decks than a slow
              host with many short ones (pass `estimates` when file size is a poor proxy for
              run time). One stderr line per host gives its slots and speed once probed, one
              at the end its decks, summed wall and wall per slot; the returned list's
              `.hosts` holds that end summary (see `Results`).
    ssh_cmd   the ssh command (string or argv list; the CLI's --ssh-cmd), default "ssh".
    exe       the `fastspice` executable of this build for a "local" host (default:
              $FASTSPICE_EXE, else `fastspice` on PATH). Without one the host's decks run on
              threads of this process, as with `jobs=`: same results, 5 to 25 % slower than
              with `exe=`; `qos=`, `mem=` and `cache=` on that entry then raise ValueError.
    estimates {deck path: expected seconds}: decks with an estimate start first, longest first
              (the rest by size as the CLI orders them).
    progress  callable(event: dict) called on this thread: {"event": "start"|"end", "index",
              "deck", "host"} and at "end" also "wall_s", "ok", "exit_code". An exception in it
              stops the batch (remote units are killed) and is raised.
    cancel    an object with is_set() (threading.Event): set -> the batch stops, unfinished decks
              come back as `cancelled` results. Ctrl-C stops it too and raises KeyboardInterrupt.
    """
    paths = list(paths)
    names = [p.name if isinstance(p, Circuit) else os.fspath(p) for p in paths]
    extra = _host_args([] if hosts is None else names, hosts, ssh_cmd, exe, estimates, progress, cancel)
    summary = []
    if extra:
        # the native "host" / "summary" events stay here: `progress` gets start/end only
        user = progress

        def _progress(ev):
            if ev.get("event") == "summary":
                summary.extend(dict(h) for h in ev["hosts"])
            elif ev.get("event") in ("start", "end") and user is not None:
                user(ev)

        extra["progress"] = _progress
    results = Results(_run(paths, jobs, mode, spec, vectors, timeout, lib_dirs, meas_precision,
                           raw_double, log, notices, raw_dir, **extra))
    results.hosts = summary if extra else None
    if raise_on_error:
        for r in results:
            r.raise_for_error()
    return results


@dataclass
class PlanPoint:
    """One `.step` point of a plan."""

    params: dict
    #: fs-ir hash_structure / hash_values, 16 hex digits
    structure_hash: str
    values_hash: str
    #: the decline of this point ({key, severity, loc, message, text}) or None
    decline: Optional[dict] = None


@dataclass
class Plan:
    """What `plan` found without simulating."""

    deck: str
    #: True when neither the front end nor the planner declines anything
    ok: bool
    #: front-end keys (deck order), else the keys of the declining points (deduplicated)
    decline_keys: list = field(default_factory=list)
    declines: list = field(default_factory=list)
    warnings: list = field(default_factory=list)
    #: structure hash of the first `.step` point (None if the front end declined)
    structure_hash: Optional[str] = None
    points: list = field(default_factory=list)
    spec_version: str = SPEC_VERSION
    #: the include closure: every file the loader opened ({path, canonical, sha256, size}, load
    #: order; the table a `hosts=` bundle carries; a missing include is absent); None if a
    #: file of it cannot be read
    inputs: Optional[list] = None
    #: sha256 (hex) over the inputs' contents in load order (paths and options excluded): equal
    #: for decks with byte-identical deck and include files; None with `inputs`
    content_hash: Optional[str] = None

    def __bool__(self) -> bool:
        return self.ok


def plan(path: Deck, *, spec: Optional[str] = None,
         lib_dirs: Iterable[PathLike] = ()) -> Plan:
    """Load and plan a deck (front end + fs-core S1 per `.step` point) without simulating.

    Returns the decline keys the CLI would report and the IR structure hash. Raises
    `DeckNotFoundError`/`FastspiceIOError` for unreadable decks and `InternalError` for bugs;
    parse errors and declines are results (`ok=False`), not exceptions.
    """
    file, text, deck = _circuit.deck(path)
    d = _native.plan(file, spec=spec, lib_dirs=[os.fspath(p) for p in lib_dirs], text=text)
    _circuit.explain(path, d)
    if d.get("error"):
        info = dict(d["error"])
        cls, _, _ = classify(info)
        if info.get("kind") not in ("parse", "declined"):
            raise cls(info.get("message", "plan failed"), None, info)
        findings = list(info.get("findings", []))
        return Plan(deck=deck, ok=False, decline_keys=_finding_keys(findings),
                    declines=findings, spec_version=spec.upper() if spec else SPEC_VERSION,
                    inputs=d.get("inputs"), content_hash=d.get("content_hash"))
    points = [PlanPoint(params=dict(p["params"]), structure_hash=p["structure_hash"],
                        values_hash=p["values_hash"], decline=p["decline"])
              for p in d["points"]]
    declines = list(d["declines"])
    if not declines:
        for p in points:
            if p.decline is not None and p.decline["key"] not in _finding_keys(declines):
                declines.append(p.decline)
    return Plan(deck=deck, ok=not declines, decline_keys=_finding_keys(declines),
                declines=declines, warnings=list(d["warnings"]),
                structure_hash=points[0].structure_hash if points else None, points=points,
                spec_version=spec.upper() if spec else SPEC_VERSION,
                inputs=d.get("inputs"), content_hash=d.get("content_hash"))
