"""Harmonic balance results: the lines of a `.hb` run and the sidebands of `.ac ... hb` and
`.noise ... hb` (user guide 4.8 to 4.10).

    sp = fastspice.run("mixer.cir", vectors="all").hb
    sp.tones, sp.f, sp.names                 # [1e8, 1.1e8], [0, 1e7, ...], ["DC", "f2-f1", ...]
    sp.phasor("V(if)", "f2-f1")              # complex PEAK value, cosine reference
    sp.dbm("V(if)", "f2-f1", z=50)
    t, v = sp.waveform("V(if)")              # one common period
    sp.thd("V(out)", 1e6)                    # the numbers of `.meas hb`

A line is named by its frequency in Hz (`1e8`), by the index of every tone (`(2, -1)`), or by name
(`"2f1-f2"`, `"f1"`, `"DC"`).
"""
from __future__ import annotations

import math
import re
import warnings
from array import array
from typing import Iterator, Optional, Sequence, Union

from . import _native

try:
    import numpy as _np
except ImportError:  # pragma: no cover - depends on the environment
    _np = None

_USED = re.compile(r"\.(hb|ac hb|noise hb): tones ([^,]*) Hz, order ([^,]*), maxorder (\d+)"
                   r"(?:, lines (.*)|, input at sideband (\S+))?")
_TERM = re.compile(r"([+-]?)(\d*)f(\d*)")

#: most points of a waveform, as `.hb ... wave`
_MOST = 200_000

LineRef = Union[float, str, Sequence[int]]


def _numbers(values):
    return _np.array(values) if _np is not None else list(values)


def _doubles(values) -> bytes:
    if _np is not None:
        return _np.ascontiguousarray(values, dtype="=f8").tobytes()
    return array("d", [float(x) for x in values]).tobytes()


def _complexes(values) -> bytes:
    if _np is not None:
        return _np.ascontiguousarray(values, dtype="=c16").tobytes()
    return array("d", [p for z in values for p in (complex(z).real, complex(z).imag)]).tobytes()


def _real(values) -> list:
    return [complex(x).real for x in values]


def _index(text: str) -> tuple:
    return tuple(int(x) for x in text.split(":"))


def _name(k: tuple) -> str:
    """`(2, -1)` -> `2f1-f2`, the positive terms first; one tone: `f1`, `2f1`."""
    terms = sorted(((v, i) for i, v in enumerate(k, 1) if v), key=lambda t: (t[0] < 0, t[1]))
    out = ""
    for v, i in terms:
        sign = "-" if v < 0 else "+" if out else ""
        out += f"{sign}{abs(v) if abs(v) != 1 else ''}f{i}"
    return out or "DC"


def _used(messages: Sequence[str], card: str):
    for m in messages:
        u = _USED.fullmatch(m)
        if u and u[1] == card:
            return u
    return None


def _lookup(vectors: dict, name: str):
    low = name.lower()
    for k, v in vectors.items():
        if k.lower() == low:
            return v
    raise ValueError(f"{name} is not among the vectors of this run: run with vectors=\"all\", and "
                     "name it on .save if the deck has that card")


def _text(m: str) -> str:
    # a measure of this class is a card with a name of its own, which says nothing here
    return re.sub(r"^\.meas hb m\d+: ", "", m.removeprefix("WARNING: ").removeprefix("NOTICE: "))


def _say(lines: Sequence[str], level: int) -> None:
    for m in lines:
        if not m.startswith("NOTICE: .meas"):
            warnings.warn(_text(m), stacklevel=level + 1)


def _notices(messages: Sequence[str], card: str, said: Sequence[str]) -> list:
    return [m for m in messages
            if m.startswith(("NOTICE: .hb: ", f"NOTICE: .{card}: ")) and m not in said]


def _expr(text: str) -> str:
    text = "".join(str(text).split())
    if not text:
        raise ValueError("an expression such as \"V(out)\" is needed")
    return text


class _Meas:
    """The functions of `.meas hb`; `_answer` gives a value per point."""

    _points: list

    def _native(self):
        if self._lines is None:
            self._lines = _native._Lines(
                [(list(p.params.items()), bool(p.warnings), _doubles(p.f),
                  [(n, _complexes(v)) for n, v in p._columns()]) for p in self._points],
                self._powers)
        return self._lines

    def _measure(self, cards: Sequence[str], level: int = 4, say: bool = True) -> list:
        """Per card and point `(value, reason)`."""
        out, notes = self._native().meas(list(cards))
        if say:
            _say(notes, level)
        return out

    def _card(self, word: str, signal: str, at, **words) -> str:
        c = f"{word} {_expr(signal)} AT={','.join(repr(self._hz(x)) for x in at)}"
        for k, v in words.items():
            if v is None:
                continue
            if k == "from":
                v = ",".join(repr(self._hz(x)) for x in v)
            elif k == "in":
                v = _expr(v)
            elif isinstance(v, (int, float)):
                v = repr(float(v))
            c += f" {k.upper()}={v}"
        return c

    def _one(self, card: str):
        return self._answer(self._measure([card])[0])

    def dbm(self, signal: str, line: LineRef, z: Optional[float] = None):
        """Power of one line in dBm, as `.meas hb DBM`: a voltage or a current with the resistance
        `z` it is at, or `"P(R1)"`. 0 Hz: `V^2/z`."""
        return self._one(self._card("DBM", signal, [line], z=z))

    def thd(self, signal: str, line: LineRef):
        """Total harmonic distortion as a ratio (0.01 is 1 %), as `.meas hb THD`: the harmonics of
        the line that are in the result."""
        return self._one(self._card("THD", signal, [line]))

    def gain(self, signal: str, line: LineRef, input: str, input_line: Optional[LineRef] = None,
             z: Optional[float] = None, zin: Optional[float] = None):
        """Gain in dB from `input` at `input_line` (default: the same line) to `signal` at `line`,
        as `.meas hb GAIN`: a ratio of powers; of amplitudes for two voltages without `z`."""
        return self._one(self._card("GAIN", signal, [line], z=z, zin=zin, **{
            "in": input, "from": None if input_line is None else [input_line]}))

    def _intercept(self, word, signal, tones, input, input_tones, z, zin, ref, sweep):
        tones = list(tones)
        if len(tones) != 2 or (input_tones is not None and len(input_tones) != 2):
            raise ValueError("two tones are needed, for example (\"f1\", \"f2\")")
        return self._measure([self._card(word, signal, tones, z=z, zin=zin, ref=ref, sweep=sweep, **{
            "in": input, "from": input_tones})], level=5)[0]

    def ip3(self, signal: str, tones: Sequence[LineRef] = ("f1", "f2"),
            input: Optional[str] = None, input_tones: Optional[Sequence[LineRef]] = None,
            z: Optional[float] = None, zin: Optional[float] = None, ref: Optional[str] = None,
            sweep: Optional[str] = None):
        """Third-order intercept in dBm, as `.meas hb IP3`: at the output, or at the input with
        `input` (`ref="out"`: the output again). One level cannot show that the product grows with
        the slope 3: a warning says so. Step the level and use `Result.hb_steps`."""
        return self._answer(self._intercept("IP3", signal, tones, input, input_tones, z, zin, ref,
                                            sweep))

    def ip2(self, signal: str, tones: Sequence[LineRef] = ("f1", "f2"),
            input: Optional[str] = None, input_tones: Optional[Sequence[LineRef]] = None,
            z: Optional[float] = None, zin: Optional[float] = None, ref: Optional[str] = None,
            sweep: Optional[str] = None):
        """Second-order intercept in dBm, as `.meas hb IP2`; see `ip3`."""
        return self._answer(self._intercept("IP2", signal, tones, input, input_tones, z, zin, ref,
                                            sweep))


class Spectrum(_Meas):
    """The lines of one `.hb` solution, in ascending frequency; the first is the mean value.

    Values are PEAK values with cosine reference: `v(t) = X(0) + sum |X| cos(2 pi f t + arg X)`."""

    def __init__(self, messages: Sequence[str], vectors: dict, params: Optional[dict] = None,
                 powers: Sequence = ()):
        u = _used(messages, "hb")
        if u is None or u[5] is None:
            raise ValueError("this run is no .hb analysis (.ac ... hb and .noise ... hb: "
                             "`sidebands`; .net ... hb: `sparam`)")
        self._vectors = vectors
        self._powers = list(powers)
        self._lines = None
        self._points = [self]
        #: swept names and values of the `.step` point
        self.params: dict = dict(params or {})
        #: the tones in Hz
        self.tones: list = [float(x) for x in u[2].split()]
        #: highest index per tone and highest sum of a product, as used by the run
        self.order: list = [int(x) for x in u[3].split()]
        self.maxorder: int = int(u[4])
        #: the index of every tone, per line: `(2, -1)` is `2 f1 - f2`
        self.index: list = [_index(x) for x in u[5].split()]
        #: name per line: `"DC"`, `"f1"`, `"2f1-f2"`
        self.names: list = [_name(k) for k in self.index]
        #: frequency per line, Hz
        self.f = _numbers(_real(_lookup(vectors, "frequency")))
        if len(self.f) != len(self.index):
            raise ValueError(f"{len(self.f)} lines, but the run names {len(self.index)}")
        #: the WARNING lines of the run about this solution: too few harmonics, not stable, no
        #: solution. The numbers are then an estimate, or NaN
        self.warnings: list = [m for m in messages if m.startswith("WARNING: .hb: ")]
        #: its NOTICE lines: stability not checked, lines above the order
        self.notices: list = _notices(messages, "hb", self.warnings)
        #: False: this `.step` point has no solution, every value is NaN
        self.solved: bool = not any(m.startswith("WARNING: .hb: no solution at ")
                                    for m in self.warnings)

    @property
    def signals(self) -> list:
        """The names of the vectors."""
        return [k for k in self._vectors if k.lower() != "frequency"]

    def _columns(self):
        return [(k, self._vectors[k]) for k in self.signals]

    def _answer(self, points: list):
        ((v, why),) = points
        if v is None:
            raise ValueError(why)
        return v

    def __len__(self) -> int:
        return len(self.index)

    def _hz(self, line: LineRef) -> float:
        return float(self.f[self.line(line)])

    def line(self, line: LineRef) -> int:
        """The place of a line in `f`, `index` and `names`; ValueError if the result has none."""
        if isinstance(line, str):
            text = "".join(line.split())
            if text.upper() == "DC":
                return 0
            k = [0] * len(self.tones)
            end = 0
            for t in _TERM.finditer(text.lower()):
                i = int(t[3] or 1)
                if t.start() != end or not 1 <= i <= len(k) or (end and not t[1]):
                    break
                k[i - 1] += int(t[1] + (t[2] or "1"))
                end = t.end()
            if end != len(text) or not text:
                raise ValueError(f"{line!r} is no line: write a frequency in Hz, (2, -1), or a name "
                                 f"such as {self.names[1:4]}")
            return self._at(tuple(k), line)
        if isinstance(line, (tuple, list)):
            if len(line) != len(self.tones):
                raise ValueError(f"{line!r}: one index per tone, and the run has {len(self.tones)}")
            return self._at(tuple(int(v) for v in line), line)
        f = float(line)
        return self._near(f, 1e-6 * abs(f), f"{f!r} Hz")

    def _at(self, k: tuple, given) -> int:
        """An index names a real line: with either sign, and also where two products meet."""
        for k in (k, tuple(-v for v in k)):
            if k in self.index:
                return self.index.index(k)
        f = abs(sum(v * t for v, t in zip(k, self.tones)))
        size = sum(abs(v) * t for v, t in zip(k, self.tones))
        return self._near(f, 1e-11 * size, f"{given!r} ({f!r} Hz)")

    def _near(self, f: float, tol: float, what: str) -> int:
        fs = [float(x) for x in self.f]
        i = min(range(len(fs)), key=lambda i: abs(fs[i] - f))
        if not abs(fs[i] - f) <= tol:
            raise ValueError(f"the result has no line at {what}; the nearest is {self.names[i]} at "
                             f"{fs[i]!r} Hz. A higher order= or maxorder= on the .hb card gives more")
        return i

    def __getitem__(self, signal: str):
        """The phasors of a signal at every line (complex peak values)."""
        return _lookup(self._vectors, signal)

    def phasor(self, signal: str, line: LineRef) -> complex:
        """The complex PEAK value of a signal at a line, cosine reference; at 0 Hz the mean."""
        return complex(self[signal][self.line(line)])

    def dc(self, signal: str) -> float:
        """The mean value of a signal."""
        return complex(self[signal][0]).real

    def amplitude(self, signal: str, line: Optional[LineRef] = None):
        """Peak value (V, A) of a line; without `line` of every line."""
        if line is None:
            return _numbers([abs(complex(z)) for z in self[signal]])
        return abs(self.phasor(signal, line))

    def dbv(self, signal: str, line: Optional[LineRef] = None):
        """Level of a line in dBV (current: dBA), from the RMS value as an instrument shows it: a peak
        value of 1 V is -3.01 dBV; at 0 Hz from the mean value. `db(V(out))` in a `.meas` counts from
        the peak value and is 3.01 dB higher. Without `line`: every line."""
        def level(i, z):
            a = abs(complex(z)) / (1 if self.f[i] == 0 else math.sqrt(2))
            return 20 * math.log10(a) if a > 0 else (-math.inf if a == 0 else math.nan)

        v = self[signal]
        if line is None:
            return _numbers([level(i, z) for i, z in enumerate(v)])
        i = self.line(line)
        return level(i, v[i])

    def dbm(self, signal: str, line: Optional[LineRef] = None, z: Optional[float] = None):
        """Power of a line in dBm, as `.meas hb DBM`: a voltage or a current with the resistance `z`
        it is at, or `"P(R1)"`. 0 Hz: `V^2/z`. Without `line`: every line, NaN where a `P(..)` is
        negative (the element delivers)."""
        if line is not None:
            return super().dbm(signal, line, z)
        cards = [self._card("DBM", signal, [float(f)], z=z) for f in self.f]
        out = self._measure(cards, say=False)
        why = [p[0][1] for p in out]
        bad = [w for w in why if w and "the element delivers this power" not in w]
        if bad:
            raise ValueError(bad[0])
        return _numbers([math.nan if p[0][0] is None else p[0][0] for p in out])

    def period(self) -> Optional[float]:
        """The common period of the tones in s; None if there is none within 1000 periods of the
        lowest tone (as `.hb ... wave`)."""
        low = min(self.tones)
        for n in range(1, 1001):
            x = [f / low * n for f in self.tones]
            if all(abs(v - math.floor(v + 0.5)) <= 1e-9 * v for v in x):
                return n / low
        return None

    def waveform(self, signal, t=None, *, start: float = 0.0, stop: Optional[float] = None,
                 points: Optional[int] = None) -> tuple:
        """`(t, v)`: the settled waveform, the sum of all lines (several tones too). `signal`: a name,
        or phasors per line, for example `sp["V(a)"] - sp["V(b)"]`. Times: `t`, or `points` from
        `start` to `stop`; default one common period of the tones, at least 8 points per period of
        the highest line."""
        x = self[signal] if isinstance(signal, str) else signal
        if t is None:
            if stop is None:
                one = self.period()
                if one is None:
                    raise ValueError("the tones have no common period within 1000 periods of the "
                                     "lowest one: give stop= or t=")
                stop = start + one
            if not stop > start:
                raise ValueError("stop must be later than start")
            if points is None:
                points = max(256, math.ceil(8 * (stop - start) * float(max(self.f)))) + 1
                if points > _MOST:
                    raise ValueError(f"this time needs {points} points, more than {_MOST}: give a "
                                     "shorter time, or points=")
            if points < 2:
                raise ValueError("at least 2 points are needed")
            step = (stop - start) / (points - 1)
            t = [start + step * i for i in range(points)]
        elif stop is not None or points is not None or start != 0.0:
            raise ValueError("give either t, or start, stop and points")
        elif _np is None:
            t = [float(v) for v in t]
        raw = _native._hb_wave(_doubles(self.f), _complexes(x), _doubles(t))
        if _np is not None:
            return _np.asarray(t, dtype="=f8"), _np.frombuffer(raw, dtype="=f8").copy()
        return t, memoryview(raw).cast("d").tolist()

    def table(self, signal: str, least: float = 1e-6) -> list:
        """The lines of a signal as dicts (`f`, `name`, `index`, `amplitude`, `phase_deg`, `dbv`) as
        far as they are above `least` times the largest; the mean value always."""
        amp = [float(a) for a in self.amplitude(signal)]
        top = max((a for a in amp if a == a), default=0.0)
        level = self.dbv(signal)
        out = []
        for i, (a, z) in enumerate(zip(amp, self[signal])):
            if i == 0 or not a < least * top:
                z = complex(z)
                out.append({"f": float(self.f[i]), "name": self.names[i], "index": self.index[i],
                            "amplitude": z.real if i == 0 else a,
                            "phase_deg": 0.0 if i == 0 else math.degrees(math.atan2(z.imag, z.real)),
                            "dbv": float(level[i])})
        return out

    def __repr__(self) -> str:
        tones = ", ".join(f"{f:g}" for f in self.tones)
        state = "" if self.solved else ", NO SOLUTION"
        n = len(self.warnings)
        state += f", {n} warning(s)" if n and self.solved else ""
        return f"<Spectrum: tones {tones} Hz, {len(self)} lines{state}>"


class HbSteps(_Meas, Sequence):
    """The `Spectrum` of every `.step` point (`steps[k]`), and the measures over the whole sweep: one
    value per point, NaN where a point has no solution."""

    def __init__(self, points: Sequence[Spectrum]):
        self._points = list(points)
        self._powers = self._points[0]._powers if self._points else []
        self._lines = None

    def __len__(self) -> int:
        return len(self._points)

    def __getitem__(self, k):
        return self._points[k]

    def __iter__(self) -> Iterator[Spectrum]:
        return iter(self._points)

    def _hz(self, line: LineRef) -> float:
        fs = {p._hz(line) for p in self._points}
        if len(fs) != 1:
            raise ValueError(f"{line!r} has another frequency at every .step point: measure the "
                             "points one by one, steps[k]")
        return fs.pop()

    def _answer(self, points: list):
        if points and all(v is None for v, _ in points):
            raise ValueError(points[0][1])
        return _numbers([math.nan if v is None else v for v, _ in points])

    def p1db(self, signal: str, line: LineRef, input: str, input_line: Optional[LineRef] = None,
             z: Optional[float] = None, zin: Optional[float] = None, ref: Optional[str] = None,
             sweep: Optional[str] = None):
        """1 dB compression point in dBm over a `.step` of the level, as `.meas hb P1DB`: at the
        input (`ref="out"`: at the output), the same value at every point of a sweep of the level.
        `sweep`: the name of the level if there are several `.step` parameters."""
        return self._one(self._card("P1DB", signal, [line], z=z, zin=zin, ref=ref, sweep=sweep, **{
            "in": input, "from": None if input_line is None else [input_line]}))

    def __repr__(self) -> str:
        bad = sum(not p.solved for p in self._points)
        return f"<HbSteps: {len(self)} points{f', {bad} without a solution' if bad else ''}>"


class Sidebands:
    """The columns of `.ac ... hb` and `.noise ... hb` by sideband.

    A sideband is the index of every tone: `-1`, `(1, -1)` or `"1:-1"`. `.ac`: the small signal goes in
    at `f` and column `k` is the answer at `f + k f1`. `.noise`: `f` is the output and `gain` at
    sideband `k` is that from an input at `f + k f1`. These frequencies are signed: at a negative one an
    `.ac` column is the conjugate of the ordinary phasor (same size, opposite phase)."""

    def __init__(self, messages: Sequence[str], vectors: dict):
        u = _used(messages, "ac hb") or _used(messages, "noise hb")
        if u is None:
            raise ValueError("this run has no sidebands (.ac ... hb or .noise ... hb)")
        self._vectors = vectors
        #: "ac" or "noise"
        self.kind: str = u[1].split()[0]
        #: the tones of the large signal, Hz
        self.tones: list = [float(x) for x in u[2].split()]
        #: `.noise`: the sideband of the input source on the card; `.ac`: 0
        self.input: tuple = _index(u[6]) if u[6] else (0,) * len(self.tones)
        #: the swept frequencies, Hz
        self.f = _numbers(_real(_lookup(vectors, "frequency")))
        #: the WARNING lines of the run about the large and the small signal
        self.warnings: list = [m for m in messages if m.startswith(
            ("WARNING: .hb: ", f"WARNING: .{self.kind} hb: ",
             # a noise result that misses its accuracy
             "NOTICE: .noise hb: too few harmonics", "NOTICE: .noise hb: could not check"))]
        #: its NOTICE lines
        self.notices: list = _notices(messages, f"{self.kind} hb", self.warnings)
        self._by: dict = {}
        for name in vectors:
            if name.lower() == "frequency":
                continue
            m = re.fullmatch(r"(.*)@([-\d:]+)(\)?)", name)
            base, k = (m[1] + m[3], _index(m[2])) if m else (name, None)
            if self.kind == "noise" and base.lower() == "v(gain)":
                base = "gain"
            if k is None:
                k = self.input if base.lower() == "gain" else (0,) * len(self.tones)
            self._by.setdefault(base.lower(), (base, {}))[1][k] = name

    def _k(self, k) -> tuple:
        k = _index(k) if isinstance(k, str) else tuple(k) if hasattr(k, "__iter__") else (k,)
        if len(k) != len(self.tones):
            raise ValueError(f"sideband {k}: one index per tone, and the run has {len(self.tones)}")
        return tuple(int(v) for v in k)

    @property
    def signals(self) -> list:
        """The names of the signals, without their sidebands."""
        return [base for base, _ in self._by.values()]

    def sidebands(self, signal: str) -> list:
        """The sidebands a signal has, as tuples."""
        return list(self._of(signal))

    def _of(self, signal: str) -> dict:
        if signal.lower() not in self._by:
            raise ValueError(f"{signal} is not among the vectors of this run: run with "
                             "vectors=\"all\", and name it on .save if the deck has that card")
        return self._by[signal.lower()][1]

    def __getitem__(self, signal: str) -> dict:
        """`{sideband: values over f}` of a signal."""
        return {k: self._vectors[n] for k, n in self._of(signal).items()}

    def get(self, signal: str, k=None):
        """The values over `f` of a signal at sideband `k` (default: the one of the card)."""
        k = self.input if k is None and signal.lower() == "gain" else self._k(
            k if k is not None else (0,) * len(self.tones))
        have = self._of(signal)
        if k not in have:
            names = ", ".join(":".join(map(str, x)) for x in have)
            raise ValueError(f"{signal} has no sideband {':'.join(map(str, k))}, only {names}: "
                             ".options fs_hbside=n writes those up to the index sum n")
        return self._vectors[have[k]]

    def frequency(self, k):
        """The signed frequency `f + k f1 (+ k2 f2 ...)` of a sideband at every `f`, Hz."""
        shift = sum(v * t for v, t in zip(self._k(k), self.tones))
        return _numbers([float(f) + shift for f in self.f])

    def __repr__(self) -> str:
        tones = ", ".join(f"{f:g}" for f in self.tones)
        return f"<Sidebands: .{self.kind} on tones {tones} Hz, {len(self.f)} frequencies>"


def spectrum(messages, vectors, params, powers, level: int = 3) -> Spectrum:
    sp = Spectrum(messages, vectors, params, powers)
    _say(sp.warnings, level)
    return sp


def sidebands(messages, vectors, level: int = 3) -> Sidebands:
    sb = Sidebands(messages, vectors)
    _say(sb.warnings, level)
    return sb

