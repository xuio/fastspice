"""S-parameters: the networks of a run (`.net`, `.lin`, `.sp`) and Touchstone files.

    sp = fastspice.run("filter.net", vectors="all").sparam
    sp.f, sp.s[:, 1, 0]            # S21 over frequency (numpy)
    sp.z0, sp.ports                # [50.0, 50.0], ["v1", "rl"]
    sp.write("filter.s2p")
    cable = fastspice.SParams.read("cable.s2p")
    dut = sp.deembed({1: cable, 2: cable.flip()}).renormalize(75)
    dut.quantities()["K"], dut.check()["ok"]
    diff = fastspice.SParams.read("pair.s4p").mixed("1-3,2-4").select("d1,d2")

`s`, `z`, `y` and `h` have the shape (frequencies, ports, ports) and `s[k, i-1, j-1]` is Sij;
without numpy they are nested lists. Z, Y and H are NaN where they do not exist.
"""
from __future__ import annotations

import json
import math
import os
import re
import warnings
from array import array
from typing import Iterable, Mapping, Optional, Sequence, Union

from . import _native

try:
    import numpy as _np
except ImportError:  # pragma: no cover - depends on the environment
    _np = None

PathLike = Union[str, "os.PathLike[str]"]

_LINE = re.compile(r"\.net (\S+): (\d+) ports?: (.*) ohm")
_LARGE = re.compile(r"\.net hb (\S+): (\d+) ports?: (.*)")
_LARGE_PORT = re.compile(r"\d+ (\S+) (\S+) ohm (\S+) dBm available at (\S+) Hz")


def _bytes(values: Iterable) -> bytes:
    """Complex values as the bytes of a complex128 array."""
    if _np is not None:
        return _np.ascontiguousarray(values, dtype="=c16").tobytes()
    flat = array("d")
    for z in values:
        z = complex(z)
        flat.append(z.real)
        flat.append(z.imag)
    return flat.tobytes()


class SParams:
    """S-parameters of a network with one real reference impedance per port."""

    def __init__(self, f: Sequence[float], s, z0: Union[float, Sequence[float]] = 50.0,
                 ports: Sequence[str] = ()):
        """`s`: shape (frequencies, ports, ports). `z0`: one value, or one per port."""
        if _np is None:
            rows = [[list(r) for r in m] for m in s]
            n = len(rows[0]) if rows else 0
            if any(len(m) != n or any(len(r) != n for r in m) for m in rows):
                raise ValueError("s must have the shape (frequencies, ports, ports)")
            shape, flat = (len(rows), n, n), [z for m in rows for r in m for z in r]
        else:
            flat = _np.asarray(s, dtype="=c16")
            shape = flat.shape
        fs = [float(x) for x in f]
        if len(shape) != 3 or shape[1] != shape[2] or shape[0] != len(fs):
            raise ValueError("s must have the shape (frequencies, ports, ports)")
        n = shape[1]
        try:
            z = [float(x) for x in z0]  # type: ignore[union-attr]
        except TypeError:
            z = [float(z0)] * n  # type: ignore[arg-type]
        names = [str(p) for p in ports]
        if len(z) != n or (names and len(names) != n):
            raise ValueError(f"{n} ports need {n} values in z0 and in ports")
        self._net = _native._Network(fs, z, names, _bytes(flat), [], [])
        self._noise = None

    @classmethod
    def _of(cls, net) -> "SParams":
        p = cls.__new__(cls)
        p._net = net
        #: noise columns of a run: (frequencies, nf, nfmin, rn, gopt), else None
        p._noise = None
        return p

    @classmethod
    def _make(cls, f: list, z0: list, ports: list, raw: bytes, noise=None,
              large: Sequence[str] = ()) -> "SParams":
        # the network keeps the parameters only where they exist
        rows = [(f, m, rn, g.real, g.imag, nf) for f, nf, m, rn, g in zip(*(noise or [()] * 5))
                if all(map(math.isfinite, (m, rn, g.real, g.imag)))]
        p = cls._of(_native._Network(f, z0, ports, raw, rows, list(large)))
        p._noise = noise
        return p

    @classmethod
    def read(cls, path: PathLike) -> "SParams":
        """Read a Touchstone file (`.sNp`, version 1 or 2). What the file leaves open is
        reported as a Python warning."""
        with open(path, "rb") as fh:
            data = fh.read()
        net, notes = _native._Network.read(data, os.path.basename(os.fspath(path)))
        for n in notes:
            warnings.warn(f"{os.fspath(path)}: {n}", stacklevel=2)
        return cls._of(net)

    def write(self, path: PathLike, format: str = "ri") -> None:
        """Write a Touchstone file: `format` "ri" (exact), "ma" or "db". Version 1, or 2 for
        mixed-mode data and ports with different reference impedances (with a Python warning: some
        programs read version 1 only)."""
        data, version, lost = self._net.write(format)
        if lost:
            warnings.warn(f"{os.fspath(path)}: {lost}", stacklevel=2)
        with open(path, "wb") as fh:
            fh.write(data)
        if version == 2:
            warnings.warn(f"{os.fspath(path)}: written as Touchstone version 2, because of "
                          "different reference impedances or mixed-mode data", stacklevel=2)

    @property
    def z0(self) -> list:
        """Reference impedance of every port, ohm."""
        return self._net.z0()

    @property
    def ports(self) -> list:
        """Name of every port; [] when unknown."""
        return self._net.ports()

    @property
    def modes(self) -> Optional[list]:
        """`["d1", "d2", "c1", "c2"]` for mixed-mode data, None for single-ended ports."""
        return self._net.modes()

    @property
    def large_signal(self) -> list:
        """`.net ... hb`, or a file of it: which level and frequency every port had. These numbers hold
        for these levels only and are no linear network: the operations on networks warn. [] for
        linear data."""
        return self._net.large()

    def _linear(self) -> None:
        if self._net.large():
            warnings.warn("these are large-signal S-parameters: they hold only for the levels and "
                          "terminations they were computed with; this is the algebra of linear "
                          "networks and gives wrong results with them", stacklevel=3)

    @property
    def n(self) -> int:
        """Number of ports."""
        return len(self.z0)

    @property
    def f(self):
        """Frequencies, Hz."""
        return _array(self._net.f())

    def _shaped(self, raw: bytes):
        n, nf = self.n, len(self._net.f())
        if _np is not None:
            return _np.frombuffer(raw, dtype="=c16").reshape(nf, n, n)
        v = memoryview(raw).cast("d").tolist()
        z = [complex(v[i], v[i + 1]) for i in range(0, len(v), 2)]
        return [[z[(k * n + i) * n:(k * n + i + 1) * n] for i in range(n)] for k in range(nf)]

    @property
    def s(self):
        """S; `s[k, i-1, j-1]` is Sij at frequency k."""
        return self._shaped(self._net.matrix("s"))

    @property
    def z(self):
        """Z, ohm."""
        self._linear()
        return self._shaped(self._net.matrix("z"))

    @property
    def y(self):
        """Y, 1/ohm."""
        self._linear()
        return self._shaped(self._net.matrix("y"))

    @property
    def h(self):
        """Hybrid parameters (V1, I2 from I1, V2) of a two-port; ValueError otherwise."""
        self._linear()
        return self._shaped(self._net.matrix("h"))

    def _noise_column(self, i: int):
        if self._noise is None:
            t = self._net.noise((0.0, 0.0), [])
            if t is None:
                return None
            c = dict(t[1])
            gopt = [m * complex(math.cos(a), math.sin(a)) for m, a in
                    zip(c["Gopt_mag"], map(math.radians, c["Gopt_deg"]))]
            return _array((t[0], c["NF_db"], c["NFmin_db"], c["Rn_ohm"], gopt)[i])
        return _array(list(self._noise[i]))

    @property
    def noise_f(self):
        """Frequencies of the noise data, Hz (a file may have other ones than for S); None
        without noise data, as `nf`, `nfmin`, `rn` and `gopt`."""
        return self._noise_column(0)

    @property
    def nf(self):
        """Noise figure, dB, with the reference impedance of port 1 as the source, at 290 K."""
        return self._noise_column(1)

    @property
    def nfmin(self):
        """Minimum noise figure, dB."""
        return self._noise_column(2)

    @property
    def rn(self):
        """Noise resistance, ohm."""
        return self._noise_column(3)

    @property
    def gopt(self):
        """Source reflection coefficient of the minimum noise figure."""
        return self._noise_column(4)

    # ---- changes: each returns a new SParams ----

    def renormalize(self, z0: Union[float, Sequence[float]]) -> "SParams":
        """The same network for other reference impedances: one value, or one per port. For
        mixed-mode data they are those of the single-ended lines, one per line: 75 gives a
        pair 150 ohm (differential) and 37.5 ohm (common)."""
        self._linear()
        try:
            z = [float(x) for x in z0]  # type: ignore[union-attr]
        except TypeError:
            z = [float(z0)] * self.n  # type: ignore[arg-type]
        return self._of(self._net.renormalize(z))

    def deembed(self, fixtures: Mapping) -> "SParams":
        """Remove fixtures: `{1: cable, 2: cable.flip()}` takes a two-port off each port; port 1
        of the fixture is the instrument side. A coupled fixture names its ports:
        `{(1, 2): (fix, (1, 2), (3, 4))}` = ports 1, 2 of `fix` outside, 3, 4 at the device.
        Frequencies must agree. A warning tells when errors of the data grow by more than 100
        times; frequencies where the fixture does not transmit are NaN, also with a warning.
        The result has no noise parameters (`nf` etc. are None)."""
        self._linear()
        net, amp, lost = self._net.deembed(_fixtures(fixtures))
        top = max(amp, default=0.0)
        if lost:
            warnings.warn(f"{lost} frequencies are lost: the fixtures transmit (almost) nothing "
                          "there", stacklevel=2)
        elif top > 100:
            warnings.warn(f"removing the fixtures enlarges errors of the data up to {top:.3g} "
                          "times", stacklevel=2)
        return self._of(net)

    def embed(self, fixtures: Mapping) -> "SParams":
        """Put fixtures in front of ports: the exact opposite of `deembed`, same argument.
        The result has no noise parameters (`nf` etc. are None)."""
        self._linear()
        return self._of(self._net.embed(_fixtures(fixtures)))

    def cascade(self, next: "SParams") -> "SParams":
        """A chain of two two-ports: port 2 of this one drives port 1 of `next`.
        The result has no noise parameters (`nf` etc. are None)."""
        self._linear()
        return self._of(self._net.cascade(next._net))

    def flip(self) -> "SParams":
        """The two-port turned round."""
        if self.n != 2 or self.modes:
            raise ValueError("flip() turns a two-port round; use select() for other networks")
        return self.select([2, 1])

    def select(self, ports: Union[str, Sequence]) -> "SParams":
        """Some ports in a new order, the others stay terminated: `[2, 1]`, `"d1,d2"`."""
        if not isinstance(ports, str):
            ports = ",".join(str(p) for p in ports)
        return self._of(self._net.select(ports))

    def window(self, start: float = 0.0, stop: float = math.inf) -> "SParams":
        """The part between two frequencies."""
        return self._of(self._net.window(float(start), float(stop)))

    def mixed(self, pairs: str) -> "SParams":
        """Differential and common mode: `"1-3,2-4"` = logical port 1 is line 1 (+) and 3 (-),
        port 2 is 2 (+) and 4 (-); a single number stays single-ended. The result has all
        differential modes, then all common modes, then single lines (`modes`)."""
        self._linear()
        return self._of(self._net.mixed(pairs))

    def single_ended(self) -> "SParams":
        """Mixed-mode data back to its lines."""
        return self._of(self._net.single_ended())

    # ---- quantities ----

    def quantities(self, gs: complex = 0, gl: complex = 0) -> dict:
        """Every quantity of `fastspice analyze sparam` over frequency by its column name:
        `S21_db`, `RL1_db`, `VSWR1`, `GD21_s` (at `GD_f_hz`), for two-ports also `K`, `mu1`,
        `Gmax_db`, `GT_db`, the stability circles `CS_re` ... (user guide 5.7). `gs`, `gl`:
        reflection coefficients of source and load for the gains. NaN = does not exist."""
        self._linear()
        gs, gl = complex(gs), complex(gl)
        t = self._net.quantities((gs.real, gs.imag), (gl.real, gl.imag))
        return {"f_hz": self.f, **{k: _array(v) for k, v in t}}

    def noise(self, gs: complex = 0, circles: Sequence[float] = ()) -> Optional[dict]:
        """The noise data over its own frequencies `f_hz`: `NFmin_db`, `Gopt_mag`, `Gopt_deg`,
        `Rn_ohm`, `NF_db` for the source `gs`, and circles of the noise figures `circles` in dB
        (`CN1.5dB_re`, `_im`, `_r`). None if there is no noise data."""
        gs = complex(gs)
        t = self._net.noise((gs.real, gs.imag), [float(c) for c in circles])
        return t and {"f_hz": _array(t[0]), **{k: _array(v) for k, v in t[1]}}

    def tdr(self, port: Union[int, str] = 1, *, target: Optional[float] = None, tol: float = 0.1,
            rise: Optional[float] = None, er: Optional[float] = None,
            speed: Optional[float] = None, end: Optional[float] = None) -> dict:
        """The impedance along a line seen from `port` (`"d1"` for mixed-mode data), as
        `fastspice analyze sparam --tdr` gives it (user guide 5.7): `ok`, `places` outside
        `target` ohm (default: the reference of the port) by more than the part `tol`, and `data`
        with `t_s` (there and back) and `ohm` (None: open). `rise`: edge from 10 to 90 % in s,
        default: the shortest that the data allows. `er` (dielectric constant) or `speed` in m/s
        adds distances in m. `end`: last time in s. Doubts about the data are
        warnings; `verdict` is then "UNDECIDED" instead of "PASS", and `ok` False."""
        self._linear()
        parts = {"target": target, "rise": rise, "er": er, "speed": speed, "end": end}
        spec = [str(port), f"tol={100 * float(tol)!r}%"]
        spec += [f"{k}={float(v)!r}" for k, v in parts.items() if v is not None]
        d = json.loads(self._net.tdr(",".join(spec)))
        for n in d["notices"]:
            warnings.warn(n.removeprefix("WARNING: "), stacklevel=2)
        return d

    def check(self, require: Sequence[str] = ("passivity", "causality"),
              symmetry: Optional[str] = None, **limits: float) -> dict:
        """The quality checks at the points of the data (not between them): `ok`, and `list` with
        `value`, `limit`, `f`, `verdict` and `text` of each. `require`: the checks that decide
        `ok`, from passivity, reciprocity, symmetry, causality. `limits`: e.g. `passivity=1e-3`.
        `symmetry`: the ports that change places, `"1-3,2-4"`; two-ports do not need it."""
        self._linear()
        if isinstance(require, str):
            require = [require]
        return json.loads(self._net.check([(k, float(v)) for k, v in limits.items()],
                                          list(require), symmetry))

    def __repr__(self) -> str:
        f = self._net.f()
        span = f", {f[0]:g} to {f[-1]:g} Hz" if f else ""
        return f"<SParams: {self.n} port(s), {len(f)} frequencies{span}>"


def _array(v: list):
    return _np.array(v) if _np is not None else v


def _fixtures(fixtures: Mapping) -> list:
    """`{port: two-port}` or `{ports: (network, outer, inner)}` for the native calls."""
    out = []
    for ports, x in fixtures.items():
        ports = [ports] if isinstance(ports, int) else list(ports)
        if isinstance(x, SParams):
            if len(ports) != 1:
                raise ValueError("a fixture for several ports needs its port numbers: "
                                 "{(1, 2): (fixture, (1, 2), (3, 4))}, outside and device side")
            x = (x, (1,), (2,))
        net, outer, inner = x
        out.append((ports, net._net, list(outer), list(inner)))
    return out


def step_sparams(messages: Sequence[str], vectors: dict) -> "dict[str, SParams]":
    """The networks a point's `.net` log lines announce, from its vectors."""
    low = None
    out = {}
    for m in filter(None, (_LINE.fullmatch(line) for line in messages)):
        source, n = m[1], int(m[2])
        ports = [p.split(" ", 1)[1].rsplit(" ", 1) for p in m[3].split(", ")]
        if low is None:
            low = {k.lower(): v for k, v in vectors.items()}
        sep = "" if n < 10 else "_"
        names = [f"s{i}{sep}{j}({source})" for i in range(1, n + 1) for j in range(1, n + 1)]
        missing = [x for x in ["frequency"] + names if x not in low]
        if missing:
            raise ValueError(
                f"the S-parameters of {source} are not among the vectors (missing {missing[0]}): "
                "run with vectors=\"all\", and with every S-parameter on .save if the deck has "
                "that card")
        cols = [low[x] for x in names]
        f = [complex(x).real for x in low["frequency"]]
        flat = (_np.stack(cols, axis=1) if _np is not None
                else [c[k] for k in range(len(f)) for c in cols])
        cols = [low.get(f"{x}({source})") for x in ("nf", "nfmin", "rn", "gopt")]
        noise = None
        if n == 2 and all(c is not None for c in cols):
            nf, nfmin, rn = ([complex(x).real for x in c] for c in cols[:3])
            noise = (f, nf, nfmin, rn, [complex(x) for x in cols[3]])
        out[source] = SParams._make(f, [float(p[1]) for p in ports], [p[0] for p in ports],
                                    _bytes(flat), noise)
    for m in filter(None, map(_LARGE.fullmatch, messages)):
        out[m[1]] = _large(m, vectors)
        for w in messages:
            if w.startswith(("WARNING: .hb: ", "WARNING: .net hb: ")):
                warnings.warn(w[len("WARNING: "):], stacklevel=3)
    return out


def _large(m, vectors: dict) -> SParams:
    """`.net ... hb`: one point, at the frequency of port 1."""
    source, n = m[1], int(m[2])
    ports = [_LARGE_PORT.fullmatch(p) for p in m[3].split(", ")]
    low = {k.lower(): v for k, v in vectors.items()}
    sep = "" if n < 10 else "_"
    names = [f"s{i}{sep}{j}({source})" for i in range(1, n + 1) for j in range(1, n + 1)]
    missing = [x for x in names if x not in low]
    if missing or len(ports) != n or None in ports:
        raise ValueError(f"the S-parameters of {source} are not among the vectors: run with "
                         "vectors=\"all\", and with every S-parameter on .save if the deck has that "
                         "card")
    s = [complex(low[x][0]) for x in names]
    if any(z != z for z in s):
        raise ValueError(f"the S-parameters of {source} have no value: this point has no solution")
    lines = ["large-signal S-parameters: not a linear network, valid only for these levels"]
    lines += [f"port {i} {p[1]}: driven alone with {p[3]} dBm at {p[4]} Hz"
              for i, p in enumerate(ports, 1)]
    if any(p[4] != ports[0][4] for p in ports):
        lines.append("the ports have different frequencies; the frequency column is that of port 1")
    return SParams._make([float(ports[0][4])], [float(p[2]) for p in ports],
                         [p[1] for p in ports], _bytes(s), None, lines)


def only(nets: "dict[str, SParams]") -> SParams:
    if len(nets) == 1:
        return next(iter(nets.values()))
    if not nets:
        raise ValueError("this run has no network parameters (.net, .lin or .sp with .ac)")
    raise ValueError(f"several networks, use sparams[name]: {', '.join(nets)}")
