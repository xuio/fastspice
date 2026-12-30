"""Circuits built and changed by Python methods: `Circuit`.

It writes a netlist and nothing else. What it checks is what it writes itself (a name that is taken,
a line break in a value); models, pins and expressions are the reader's work, whose messages get the
Python line of the part (`explain`).
"""
from __future__ import annotations

import contextlib
import copy as _copy
import operator
import os
import re
import sys
import warnings
from typing import Any, Iterator, Mapping, Optional, Sequence, Union

from . import _native

PathLike = Union[str, "os.PathLike[str]"]
#: a name, a number, or None for a pin that is not connected
Node = Union[str, int, None]
#: a number, or a text that stands on the card as it is ("4.7k", "{R*2}")
Value = Union[float, str]

_PINS = {"R": "1 2", "C": "1 2", "L": "1 2", "V": "+ -", "I": "+ -", "B": "+ -", "D": "a k",
         "Q": "c b e s", "J": "d g s", "M": "d g s b", "Z": "c g e", "S": "1 2 c+ c-",
         "E": "+ - c+ c-", "G": "+ - c+ c-", "F": "+ -", "H": "+ -", "T": "a+ a- b+ b-"}
_BAD = "\\s;(){}=,\"'"  # the reader takes these as the end of a name
_bad_word = re.compile(f"[{_BAD}]").search
_dollar = re.compile(r"(^|\s)\$(\s|$)").search
_micro = re.compile("(?<=[0-9.])[\u00b5\u03bc]")
_breaks = re.compile("\r\n|\r|\n").findall
_words = re.compile(f"[^{_BAD}]+").findall
_ANALYSES = (".tran", ".ac", ".op", ".dc", ".noise", ".tf", ".hb")
_PAIRS = {".param": "param", ".params": "param", ".parameter": "param", ".parameters": "param",
          ".option": "options", ".options": "options", ".opt": "options", ".opts": "options",
          ".ic": "ic"}


def _where() -> tuple:
    """(file, line) of the call from outside the package."""
    f = sys._getframe(1)
    while f.f_back is not None and f.f_globals.get("__name__", "").startswith("fastspice."):
        f = f.f_back
    return f.f_code.co_filename, f.f_lineno


def _line(t: Any) -> str:
    t = str(t)
    if len((t + "x").splitlines()) > 1 or ";" in t or _dollar(t):
        raise ValueError(f"{t!r} has a line break or a comment; only card() takes whole lines")
    return t


def _word(t: Any, what: str) -> str:
    t = str(t)
    if not t or t == "$" or _bad_word(t) or len((t + "x").splitlines()) > 1:
        raise ValueError(f"{t!r} is no name of {what}")
    return t


def _node(t: Any) -> str:
    t = _word(t, "a node")
    if ":" in t or t[0] in "*[":
        raise ValueError(f"{t!r} is no name of a node: LTspice does not take ':' in it, nor '*' or "
                         "'[' as its first sign")
    return t


class _Whole(str):
    """Text this module made: it may have continuation lines."""


def _text(v: Any) -> str:
    """A value as it stands on a card: the shortest text that is this number in Python."""
    if isinstance(v, _Whole):
        return v
    if isinstance(v, str):
        # LTspice 17 does not know the micro sign in a UTF-8 file
        return _line(v) if '"' in v else _micro.sub("u", _line(v))
    if v is None or isinstance(v, (bool, complex)):
        raise ValueError(f"{v!r} is no value")
    if hasattr(v, "__index__"):
        return str(operator.index(v))
    x = float(v)
    if x - x != 0:
        raise ValueError(f"{x} is no value")
    return repr(x)


def _pairs(kw: Mapping) -> str:
    # `is_=` for a key that Python does not allow
    return " ".join(f"{_word(k, 'a parameter').rstrip('_')}={_text(v)}" for k, v in kw.items())


class _Item:
    """A card, new or from a deck: that keeps its text as long as it is not changed."""

    __slots__ = ("_line", "_old", "_was", "_notes")

    def _from(self, piece: tuple) -> Any:
        text, _, beside, below = piece
        self._line, self._old, self._was = None, text, self._card()
        self._notes = (" " + beside if beside else "", below)
        return self

    def _new(self) -> bool:
        return self._old is None or self._card() != self._was

    def _text(self, eol: str) -> str:
        if not self._new():
            return self._old
        beside, below = self._notes
        return eol.join([*(self._card() + beside).split("\n"), *below, ""])


class Part(_Item):
    """A part of a `Circuit`: `c["R1"].value = 4.7e3`. `str(part)` is its name."""

    __slots__ = ("_name", "_nodes", "_value", "_model", "params", "_words")

    def __init__(self, name: str, nodes: tuple, value: Any, model: Optional[str], params: dict):
        self._name, self._nodes, self._line = name, nodes, _where()
        #: the `key=value` of the card
        self.params = params
        self._value, self._model = None if value is None else _text(value) and value, model
        self._old, self._notes, self._words = None, ("", ()), None

    @property
    def name(self) -> str:
        return self._name

    @property
    def nodes(self) -> tuple:
        return self._nodes

    @property
    def value(self) -> Any:
        """The value; of a source all of it as text: direct value, wave and AC."""
        return self._value

    @value.setter
    def value(self, v: Value) -> None:
        _text(v)
        if self._words and self._value is None:
            raise ValueError(f"{self._name} has no value of its own on its card: {self._was}")
        self._value = v

    @property
    def model(self) -> Optional[str]:
        """The model, or the subcircuit of an X."""
        return self._model

    @model.setter
    def model(self, m: Any) -> None:
        if self._model is None:
            raise ValueError(f"{self._name} has no model")
        self._model = _word(m, "a model")

    def __str__(self) -> str:
        return self._name

    def __repr__(self) -> str:
        return f"<fastspice part: {self._card()}>"

    def _card(self) -> str:
        if self._words:
            return self._reworded()
        w = [self._name, *self._nodes]
        if self._model is not None:
            w.append(self._model)
        if self._value is not None:
            w.append(_text(self._value))
        if self.params:
            w.append(_pairs(self.params))
        return " ".join(w)


    def _reworded(self) -> str:
        """The card of a deck with the words in their old places."""
        nodes, more, w = iter(self._nodes), dict(self.params), []
        for kind, t in self._words:
            if kind == "o":
                t = next(nodes)
            elif kind == "m":
                t = self._model
            elif kind in "vk":
                t += _text(self._value)
            elif kind == "p":
                if t not in more:
                    continue
                t = f"{t}={_text(more.pop(t))}"
            w.append(t)
        return " ".join([*w, _pairs(more)] if more else w)

    @classmethod
    def _load(cls, piece: tuple) -> "Part":
        nodes, value, model, params, words = [], None, None, {}, []
        for kind, t in piece[1]:
            if kind == "o":
                nodes.append(t)
            elif kind == "m":
                model = t
            elif kind == "v" and words[-1][0] == "v":
                value += " " + t
                continue
            elif kind in "vkp":
                k, eq, v = t.partition("=") if kind != "v" else ("", "", t)
                if kind != "p":
                    value, t = v, k + eq
                elif k in params:
                    kind = "-"
                else:
                    params[k], t = v, k
            words.append((kind, t if kind != "v" else ""))
        p = cls(piece[1][0][1], tuple(nodes), None, model, params)
        p._value, p._words = value, words
        return p._from(piece)


class _Card(_Item):
    """Any other line. `key`: what a later card of the same kind replaces; `pairs`: what the card has
    under several keys, `.param a=1 b=2`."""

    __slots__ = ("text", "key", "file", "pairs")

    def __init__(self, text: str, key: Any = None, file: Optional[tuple] = None):
        self.text, self.key, self.file, self._line = text, key, file, _where()
        self._old, self._notes, self.pairs = None, ("", ()), {}

    def _card(self) -> str:
        return self.text

    @classmethod
    def _load(cls, piece: tuple) -> "_Card":
        w = [t for _, t in piece[1]]
        c, word, low = cls(" ".join(w)), w[0].lower(), [t.lower() for t in w]
        if word in _ANALYSES:
            c.key = "analysis"
        elif word in (".meas", ".measure") and len(w) > 2:
            c.key = ("meas", low[2] if "." + low[1] in _ANALYSES else low[1])
        elif word == ".model" and len(w) > 2:
            c.key = ("model", low[1])
        elif word in _PAIRS:
            for t in w[1:]:
                k, eq, _ = t.partition("=")
                node = re.fullmatch(r"v\((.*)\)", k.strip().lower())
                c.pairs[(_PAIRS[word], node[1].strip() if node else k.strip().lower())] = t
        return c._from(piece)

    def _with(self, key: Any, text: str) -> "_Card":
        """This card with another value for one of its keys."""
        pairs = {**self.pairs, key: text.split(None, 1)[1]}
        c = _Card(" ".join([self.text.split(None, 1)[0], *pairs.values()]))
        c.pairs, c._notes = pairs, self._notes
        return c


class _Cards:
    """What a circuit and a subcircuit have in common."""

    def __init__(self) -> None:
        self._items: list = []
        self._parts: dict = {}
        self._nodes: set = set()
        #: parts that are there but cannot be changed: why
        self._fixed: dict = {}

    # names

    def node(self, name: str) -> str:
        """The name of a new node: `name`, or `name_2`, `name_3` ... when it is taken."""
        n, k = _node(name), 1
        while n.lower() in self._nodes:
            k += 1
            n = f"{name}_{k}"
        self._nodes.add(n.lower())
        return n

    def _use(self, n: Node) -> str:
        if n is None:
            return self.node("nc")
        n = str(n)
        if n.lower() not in self._nodes:
            self._nodes.add(_node(n).lower())
        return n

    def _add(self, letter: str, nodes: Sequence, name: Optional[str], params: dict,
             value: Any = None, model: Any = None) -> Part:
        if model is not None:
            model = _word(model, "a model or a subcircuit")
        if value is None and letter in "RCLEGFHK":
            raise ValueError(f"{name or 'this ' + letter}: the value is missing")
        _pairs(params)
        used = tuple(self._use(n) for n in nodes)
        if name is None:
            # by the nodes: it stays when a variant has more parts or another model
            name = base = re.sub("[.:*]", "_", "_".join([letter, *used[:2]]))
            k = 1
            while name.lower() in self._taken():
                k += 1
                name = f"{base}_{k}"
        else:
            name = _word(name, "a part")
            if name[0].upper() != letter or "." in name:
                raise ValueError(f"{name!r}: the name of this part begins with {letter} and has no dot")
            if name.lower() in self._taken():
                at = getattr(self._parts.get(name.lower()), "_line", None)
                at = f" ({os.path.basename(at[0])}:{at[1]})" if at else ""
                raise ValueError(f"there is a part {name} already{at}")
        p = Part(name, used, value, model, params)
        self._parts[name.lower()] = p
        self._items.append(p)
        return p

    def _taken(self) -> Any:
        return self._parts if not self._fixed else {**self._fixed, **self._parts}

    # parts: the arguments are in the order of the card

    def R(self, a: Node, b: Node, value: Value, *, name: Optional[str] = None, **params: Value) -> Part:
        """A resistor."""
        return self._add("R", (a, b), name, params, value)

    def C(self, a: Node, b: Node, value: Value, *, name: Optional[str] = None, **params: Value) -> Part:
        """A capacitor: `c.C("out", 0, 47e-6, Rser=5e-3)`."""
        return self._add("C", (a, b), name, params, value)

    def L(self, a: Node, b: Node, value: Value, *, name: Optional[str] = None, **params: Value) -> Part:
        """A coil."""
        return self._add("L", (a, b), name, params, value)

    def K(self, *coils_and_k: Any, name: Optional[str] = None) -> Part:
        """Coils on one core: `c.K("L1", "L2", 0.98)`."""
        *coils, k = coils_and_k
        coils = [_word(x, "a coil") for x in coils]
        p = self._add("K", (), name or "_".join(["K", *coils]).replace(".", "_"), {}, k)
        p._nodes = tuple(coils)
        return p

    def D(self, a: Node, k: Node, model: str, *, name: Optional[str] = None, **params: Value) -> Part:
        """A diode: anode, cathode."""
        return self._add("D", (a, k), name, params, model=model)

    def Q(self, c: Node, b: Node, e: Node, model: str, *, substrate: Node = None,
          name: Optional[str] = None, **params: Value) -> Part:
        """A bipolar transistor."""
        nodes = (c, b, e) if substrate is None else (c, b, e, substrate)
        return self._add("Q", nodes, name, params, model=model)

    def J(self, d: Node, g: Node, s: Node, model: str, *, name: Optional[str] = None,
          **params: Value) -> Part:
        """A JFET."""
        return self._add("J", (d, g, s), name, params, model=model)

    def M(self, d: Node, g: Node, s: Node, model: str, *, bulk: Node = None,
          name: Optional[str] = None, **params: Value) -> Part:
        """A MOSFET; without `bulk` it is at the source."""
        return self._add("M", (d, g, s, s if bulk is None else bulk), name, params, model=model)

    def Z(self, c: Node, g: Node, e: Node, model: str, *, name: Optional[str] = None,
          **params: Value) -> Part:
        """An IGBT."""
        return self._add("Z", (c, g, e), name, params, model=model)

    def S(self, a: Node, b: Node, cp: Node, cn: Node, model: str, *, name: Optional[str] = None,
          **params: Value) -> Part:
        """A switch between a and b, moved by the voltage from cp to cn."""
        return self._add("S", (a, b, cp, cn), name, params, model=model)

    def X(self, *nodes_and_subckt: Any, name: Optional[str] = None, **params: Value) -> Part:
        """A subcircuit, its name last: `c.X("inp", "inn", "vcc", "vee", "out", "OPAMP")`."""
        *nodes, sub = nodes_and_subckt
        return self._add("X", nodes, name, params, model=sub)

    def E(self, p: Node, n: Node, cp: Node, cn: Node, gain: Value, *, name: Optional[str] = None,
          **params: Value) -> Part:
        """A voltage, `gain` times the one from cp to cn. For an expression: `B`."""
        return self._add("E", (p, n, cp, cn), name, params, gain)

    def G(self, p: Node, n: Node, cp: Node, cn: Node, gain: Value, *, name: Optional[str] = None,
          **params: Value) -> Part:
        """A current from p to n, `gain` times the voltage from cp to cn."""
        return self._add("G", (p, n, cp, cn), name, params, gain)

    def F(self, p: Node, n: Node, source: Any, gain: Value, *, name: Optional[str] = None,
          **params: Value) -> Part:
        """A current, `gain` times that of the V source `source`."""
        return self._add("F", (p, n), name, params, gain, source)

    def H(self, p: Node, n: Node, source: Any, gain: Value, *, name: Optional[str] = None,
          **params: Value) -> Part:
        """A voltage, `gain` times the current of the V source `source`."""
        return self._add("H", (p, n), name, params, gain, source)

    def B(self, p: Node, n: Node, *, name: Optional[str] = None, **params: Value) -> Part:
        """An expression: `c.B("y", 0, V="V(a)*I(V1)")` or `I=...`."""
        return self._add("B", (p, n), name, params)

    def T(self, ap: Node, an: Node, bp: Node, bn: Node, *, name: Optional[str] = None,
          **params: Value) -> Part:
        """A line without losses: `Z0=50, Td=1e-9`."""
        return self._add("T", (ap, an, bp, bn), name, params)

    def V(self, p: Node, n: Node, value: Optional[Value] = None, *, ac: Any = None,
          pulse: Optional[Sequence] = None, sin: Optional[Sequence] = None,
          exp: Optional[Sequence] = None, pwl: Optional[tuple] = None,
          name: Optional[str] = None, **params: Value) -> Part:
        """A voltage source.

        value  direct voltage, or any wave as text: "SFFM(0 1 1meg 2 100k)"
        pulse  (low, high, delay, rise, fall, on, period[, cycles])
        sin    (offset, amplitude, frequency[, delay, damping, phase, cycles])
        exp    (v1, v2, delay 1, tau 1, delay 2, tau 2)
        pwl    (times, values): two lists or arrays of the same length
        ac     amplitude, or (amplitude, phase in degrees)"""
        return self._source("V", p, n, value, ac, pulse, sin, exp, pwl, name, params)

    def I(self, p: Node, n: Node, value: Optional[Value] = None, *, ac: Any = None,
          pulse: Optional[Sequence] = None, sin: Optional[Sequence] = None,
          exp: Optional[Sequence] = None, pwl: Optional[tuple] = None,
          name: Optional[str] = None, **params: Value) -> Part:
        """A current source, from p through the source to n; arguments as for `V`."""
        return self._source("I", p, n, value, ac, pulse, sin, exp, pwl, name, params)

    def _source(self, letter: str, p: Node, n: Node, value: Any, ac: Any, pulse: Any, sin: Any,
                exp: Any, pwl: Any, name: Optional[str], params: dict) -> Part:
        w = [] if value is None else [_text(value)]
        for word, x in (("PULSE", pulse), ("SINE", sin), ("EXP", exp)):
            if x is not None:
                w.append(f"{word}({' '.join(map(_text, x))})")
        if pwl is not None:
            t, v = pwl
            if len(t) != len(v):
                raise ValueError(f"pwl: {len(t)} times and {len(v)} values")
            pts = [f"{_text(a)} {_text(b)}" for a, b in zip(t, v)]
            rows = [" ".join(pts[i:i + 4]) for i in range(0, len(pts), 4)]
            w.append("PWL(" + "\n+ ".join(rows) + ")")
        if ac is not None:
            w.append("AC " + " ".join(map(_text, ac if isinstance(ac, (tuple, list)) else [ac])))
        return self._add(letter, (p, n), name, params, _Whole(" ".join(w) or "0"))

    # other cards

    def card(self, text: str) -> None:
        """One or more lines of a netlist as they are, for everything that has no method here."""
        lines = text.splitlines()
        if not text.strip() or text.lstrip()[0] == "+":
            raise ValueError("card: a line of its own is needed, not the continuation of the one before")
        if any(x.split()[:1] and x.split()[0].lower() == ".end" for x in lines):
            raise ValueError("card: .end would cut off everything after it")
        self._items.append(_Card("\n".join(lines)))

    def _set(self, key: Any, text: str) -> None:
        """A card of which there is one: a new one takes the place of the old one."""
        old = [x for x in self._items if isinstance(x, _Card) and (x.key == key or key in x.pairs)]
        if not old:
            self._items.append(_Card(text, key))
        for n, x in enumerate(old):
            i = self._items.index(x)
            if x.pairs:
                self._items[i] = x._with(key, text)
            elif n == 0:
                self._items[i] = _Card(text, key)
            else:
                del self._items[i]

    def param(self, values: Optional[Mapping] = None, /, **more: Value) -> None:
        """`.param`: `c.param(Rload=5)`. A name that exists gets the new value."""
        for k, v in {**(values or {}), **more}.items():
            self._set(("param", k.lower()), f".param {_word(k, 'a parameter')}={_text(v)}")

    def model(self, name: str, kind: str, **params: Value) -> None:
        """`.model`: `c.model("SWH", "SW", Ron=10e-3, Vt=2.5)`."""
        self._set(("model", _word(name, "a model").lower()),
                  f".model {name} {_word(kind, 'a kind of model')}({_pairs(params)})")

    # change

    def __getitem__(self, name: Any) -> Part:
        p = self._parts.get(str(name).lower())
        if p is None and str(name).lower() in self._fixed:
            raise KeyError(f"{name} cannot be changed here: {self._fixed[str(name).lower()]}")
        if p is None:
            raise KeyError(f"there is no part {name} here" + (
                ": it is inside a subcircuit, whose card stands for every use" if "." in str(name) else ""))
        return p

    def __contains__(self, name: Any) -> bool:
        return str(name).lower() in self._parts

    def __iter__(self) -> Iterator[Part]:
        return iter([x for x in self._items if isinstance(x, Part)])

    def remove(self, *names: Any) -> None:
        """Takes parts out."""
        for p in [self[n] for n in names]:
            del self._parts[p._name.lower()]
            self._items.remove(p)

    def cut(self, pin: str) -> tuple:
        """Opens the connection at a pin and returns (the node, a new node at the pin):

            c.L(*c.cut("M1.d"), 5e-9, name="L_lead")

        Pins: R C L "1" "2", V I "+" "-", D "a" "k", Q "c" "b" "e", M J "d" "g" "s", X by number. A
        bulk tied to the source of a MOSFET goes with "s"."""
        name, _, which = pin.rpartition(".")
        p = self[name]
        pins = _PINS.get(p._name[0].upper(), "").split()[:len(p._nodes)]
        if p._name[0] in "xX":
            pins = [str(i + 1) for i in range(len(p._nodes))]
        if which.lower() not in pins:
            raise ValueError(f"{p} has no pin {which!r}; its pins: {' '.join(pins) or 'none'}")
        i, nodes = pins.index(which.lower()), list(p._nodes)
        old = nodes[i]
        said = " ".join(map(str, [p._value, *p.params.values(), *[t for k, t in p._words or () if k == "-"]]))
        if old.lower() in _words(" ".join(re.findall(r"(?i)\bv\(([^)]*)\)", said)).lower()):
            raise ValueError(f"{p} reads V({old}) itself: which side of the cut is meant is not to be seen")
        nodes[i] = new = self.node(re.sub("[+]", "p", re.sub("[-]", "n", f"{p}_{which}")))
        if p._name[0] in "mM" and i == 2 and nodes[3:] == [old]:
            nodes[3] = new
        p._nodes, p._line = tuple(nodes), _where()
        return old, new

    def _copy_to(self, c: Any) -> Any:
        c._nodes, c._parts, c._items = set(self._nodes), {}, []
        for x in self._items:
            if isinstance(x, _Cards):
                x = x._copy_to(_copy.copy(x))
            elif isinstance(x, Part):
                x = _copy.copy(x)
                x.params = dict(x.params)
                c._parts[x._name.lower()] = x
            c._items.append(x)
        return c


class Subckt(_Cards):
    """A subcircuit of a `Circuit`, from `Circuit.subckt`: parts are added as to the circuit."""

    def __init__(self, name: str, pins: Sequence, params: dict):
        super().__init__()
        self.name, self._line = _word(name, "a subcircuit"), _where()
        self._pins = [self._use(_node(p)) for p in pins]
        _pairs(params)
        self.params = params

    def __str__(self) -> str:
        return self.name

    def _card(self) -> str:
        head = [".subckt", self.name, *self._pins]
        if self.params:
            head += ["params:", _pairs(self.params)]
        return "\n".join([" ".join(head), *(x._card() for x in self._items), f".ends {self.name}"])


class Circuit(_Cards):
    """A netlist built by methods, for every function that takes the path of a deck:

        c = fastspice.Circuit("rc")
        c.V("in", 0, ac=1)
        c.R("in", "out", 4.7e3)
        c.C("out", 0, "10n")
        c.ac("dec", 50, 10, 1e6)
        c.meas(fc="WHEN mag(V(out))=0.7071")
        print(fastspice.run(c).meas["fc"])

    There is one method per letter of a part, with the arguments in the order of the card, and
    `card("...")` for any other line. `print(c)` shows the netlist, `save` writes it for LTspice.

    name    the title; also `Result.deck` and the name of the `.raw`
    folder  where the files of `lib`, `include` and `file=` are looked for (default: the current one)

    Without `name=` a part is called by its letter and first two nodes (`R_in_out`, a second one there
    `R_in_out_2`), so it has the same name in every variant."""

    def __init__(self, name: str = "circuit", folder: PathLike = "."):
        super().__init__()
        self.name, self.folder = _line(name), os.path.abspath(os.fspath(folder))
        # what a deck brings: title, `.end` and what follows, line end, encoding, simulator, nodes
        # of parts in its files
        self._head: Optional[str] = None
        self._tail, self._eol, self._enc, self._dialect = ".end\n", "\n", "utf-8", "LtSpice"
        self._far: str = ""

    @classmethod
    def load(cls, path: PathLike, name: Optional[str] = None) -> "Circuit":
        """The deck or schematic at `path`, to change it:

            c = fastspice.Circuit.load("board.net")
            c["R7"].value = 4.7e3
            c.L(*c.cut("M1.d"), 5e-9, name="L_lead")
            c.save("board_lead.net")

        What is not changed stays as it is, comments too; new cards stand before `.end`. `value` and
        `params` are the texts of the deck. Parts inside its subcircuits and in files it includes cannot
        be changed. `name`: as for `Circuit`, by default that of the file."""
        full = os.path.abspath(os.fspath(path))
        d = _native._pieces(full)
        c = cls(name or os.path.splitext(os.path.basename(full))[0], os.path.dirname(full))
        (c._head, *_), *pieces, (c._tail, *_) = d["pieces"]
        c._eol = "\r\n" if "\r\n" in c._head else "\n"
        c._enc, c._fixed, c._far = d["encoding"], dict(d["fixed"]), " ".join(d["elsewhere"])
        c._nodes = {*d["nodes"], *d["elsewhere"]}
        for piece in pieces:
            words = piece[1]
            if not words:
                if piece[0]:
                    c._items.append(_Card(piece[0])._from(piece))
            elif words[0][0] == "-" or words[0][1].lower() in c._parts:
                c._items.append(_Card._load(piece))
            else:
                c._items.append(Part._load(piece))
                c._parts[words[0][1].lower()] = c._items[-1]
        c._dialect = _native._dialect(c._encoded())
        return c

    def __repr__(self) -> str:
        return f"<fastspice.Circuit {self.name!r}: {len(self._parts)} parts>"

    def subckt(self, name: str, *pins: Node, **params: Value) -> Subckt:
        """A new `.subckt` with parameters and their defaults; use it with `X`."""
        s = Subckt(name, pins, params)
        self._items.append(s)
        return s

    def lib(self, path: PathLike) -> None:
        """`.lib`: a file of models."""
        self._file("lib", path)

    def include(self, path: PathLike) -> None:
        """`.include`: a file of any cards."""
        self._file("include", path)

    def _file(self, word: str, path: PathLike) -> None:
        p = _line(os.fspath(path))
        self._items.append(_Card(f'.{word} "{p}"', None, (word, p)))

    def options(self, values: Optional[Mapping] = None, /, **more: Value) -> None:
        """`.options`: `c.options(reltol=1e-4)`."""
        for k, v in {**(values or {}), **more}.items():
            self._set(("options", k.lower()), f".options {_word(k, 'an option')}={_text(v)}")

    def ic(self, values: Optional[Mapping] = None, /, **more: Value) -> None:
        """`.ic` of node voltages: `c.ic(out=5)`, `c.ic({"+5V": 5})`."""
        for k, v in {**(values or {}), **more}.items():
            self._set(("ic", str(k).lower()), f".ic V({_node(k)})={_text(v)}")

    def meas(self, values: Optional[Mapping] = None, /, **more: str) -> None:
        """`.meas`: `c.meas(ripple="PP V(out) FROM 1m")`."""
        for k, v in {**(values or {}), **more}.items():
            self._set(("meas", k.lower()), f".meas {_word(k, 'a result')} {_line(v)}")

    def tran(self, tstop: Value, *words: str, tmax: Optional[Value] = None, tstart: Value = 0) -> None:
        """`.tran`: `c.tran(5e-3, "startup", tmax=50e-9)`. A new analysis replaces the old one."""
        w = [".tran 0", _text(tstop), _text(tstart), *([] if tmax is None else [_text(tmax)])]
        self._set("analysis", " ".join([*w, *map(_line, words)]))

    def ac(self, sweep: str, points: Value, fstart: Value, fstop: Value) -> None:
        """`.ac`: `c.ac("dec", 50, 10, 1e6)`."""
        w = " ".join(map(_text, (points, fstart, fstop)))
        self._set("analysis", f".ac {_word(sweep, 'a sweep')} {w}")

    def op(self) -> None:
        """`.op`: the operating point only."""
        self._set("analysis", ".op")

    def copy(self, name: Optional[str] = None) -> "Circuit":
        """An independent copy, for a variant: `v = c.copy("with snubber")`."""
        c = self._copy_to(_copy.copy(self))
        if name is not None:
            c.name = _line(name)
        return c

    def __str__(self) -> str:
        return "".join(t for _, t in self._blocks())

    def _blocks(self) -> list:
        """(item, its text) in order, the title and `.end` too."""
        out = [(None, f"* {self.name}\n" if self._head is None else self._head)]
        for x in [*self._items, None]:
            if isinstance(x, _Item):
                t = x._text(self._eol)
            else:
                t = self._tail if x is None else (x._card() + "\n").replace("\n", self._eol)
            if t and out[-1][1] and out[-1][1][-1] not in "\r\n":
                out[-1] = (out[-1][0], out[-1][1] + self._eol)
            out.append((x, t))
        return out

    def save(self, path: PathLike) -> None:
        """Writes the netlist. In another folder than `folder`, the files of `lib` and `include` get
        their full path; ValueError if another card names a file that is not found from there."""
        path = os.path.abspath(os.fspath(path))
        c = self
        if os.path.dirname(path) != self.folder:
            c = self.copy()
            for i, x in enumerate(c._items):
                if isinstance(x, _Card) and x.file and os.path.exists(os.path.join(self.folder, x.file[1])):
                    full = os.path.join(self.folder, x.file[1]).replace(os.sep, "/")
                    c._items[i] = _Card(f'.{x.file[0]} "{full}"', None, x.file)
            (here, said), (there, says) = self._reads(self._path()), c._reads(path)
            gone = sorted(here - there) or sorted(says - said)
            if gone:
                raise ValueError(f"{path}: a file would not be found from there, name it with its full "
                                 f"path: {', '.join(gone)}")
        with open(path, "wb") as f:
            f.write(c._bytes())

    def _reads(self, path: str) -> tuple:
        """What the reader opens for this circuit at `path`, and what it finds wrong."""
        d = _native.plan(path, text=self._bytes())
        found = [*(d.get("declines") or []), *((d.get("error") or {}).get("findings") or [])]
        return {f["canonical"] for f in (d.get("inputs") or [])[1:]}, {f["message"] for f in found}

    def _path(self) -> str:
        """The path the reader knows this circuit by; there is no such file."""
        return os.path.join(os.path.realpath(self.folder), re.sub(r'[\\/:*?"<>|.\x00-\x1f]', "_", self.name) + ".net")

    def _bytes(self) -> bytes:
        t = self._encoded()
        if _native._dialect(t) != self._dialect:
            raise ValueError("the name of the circuit or a card() makes the reader take this for the "
                             "netlist of another simulator: no \"PSpice\" in the name, no .control")
        return t

    def _encoded(self) -> bytes:
        return _native._encode(str(self), self._enc)

    def _lines(self) -> dict:
        """Line of the netlist -> (file, line) in Python."""
        out, n = {}, 1

        def walk(items: list) -> None:
            nonlocal n
            for x in items:
                if isinstance(x, _Cards):
                    out[n] = x._line
                    n += 1
                    walk(x._items)
                    n += 1
                else:
                    k = 1 + x._card().count("\n")
                    out.update({n + i: x._line for i in range(k)})
                    n += k

        for x, t in self._blocks():
            if isinstance(x, _Cards):
                walk([x])
                continue
            k = len(_breaks(t))
            if x is not None and x._line:
                out.update({n + i: x._line for i in range(k)})
            n += k
        return out

    def _loose(self) -> list:
        """Nodes of one pin only that no other card names: [(node, part)]."""
        pins: dict = {}
        said = [self._far]
        for x in self._items:
            if not isinstance(x, Part):
                said.append(x._card())
                continue
            said += [str(x._value), *map(str, x.params.values()), *[t for k, t in x._words or () if k == "-"]]
            if x._name[0] not in "kK":
                for n in x._nodes:
                    pins.setdefault(n.lower(), []).append((n, x))
        one = {k: v[0] for k, v in pins.items() if len(v) == 1 and v[0][1]._line and not re.fullmatch(r"0|gnd|nc(_\d+)?", k)}
        return [v for k, v in one.items() if k not in _words(" ".join(said).lower())] if one else []


Deck = Union[PathLike, Circuit]


def deck(d: Any) -> tuple:
    """(path, text, name) of a deck for the native functions; the text of a file is None."""
    if not isinstance(d, Circuit):
        return os.fspath(d), None, os.fspath(d)
    t = d._bytes()
    loose = d._loose()
    if loose:
        level, f = 1, sys._getframe(1)
        while f is not None and f.f_globals.get("__name__", "").startswith("fastspice."):
            level, f = level + 1, f.f_back
        s = ", ".join(f"{n} ({p}, {os.path.basename(p._line[0])}:{p._line[1]})" for n, p in loose[:5])
        more = f" and {len(loose) - 5} more" if len(loose) > 5 else ""
        warnings.warn(f"{d.name}: nodes with one connection only: {s}{more}", stacklevel=level + 1)
    return d._path(), t, d.name


@contextlib.contextmanager
def lines(d: Any) -> Iterator[None]:
    """Adds the Python line of the card to an error that names a line of the circuit `d`."""
    try:
        yield
    except Exception as e:
        if isinstance(d, Circuit) and e.args and isinstance(e.args[0], str):
            made = d._lines()

            def add(m: "re.Match[str]") -> str:
                at = made.get(int(m[1]))
                return m[0] + (f"\n    made at {at[0]}:{at[1]}" if at else "")

            e.args = (re.sub(re.escape(d._path()) + r":(\d+).*", add, e.args[0]), *e.args[1:])
        raise


def explain(d: Any, answer: dict) -> dict:
    """Adds the Python line of the card to every message of the reader about it."""
    e = answer.get("error")
    found = [*(answer.get("warnings") or []), *(answer.get("declines") or []),
             *((e or {}).get("findings") or [])]
    if isinstance(d, Circuit) and found:
        lines = d._lines()
        for f in found:
            file, _, n = (f["loc"] or "").rpartition(":")
            at = lines.get(int(n)) if file == d._path() and n.isdigit() else None
            if at is None:
                continue
            f["python"] = f"{at[0]}:{at[1]}"
            if e and f["text"] in (e["message"] or ""):
                e["message"] = e["message"].replace(f["text"], f"{f['text']}\n    made at {f['python']}", 1)
    if isinstance(d, Circuit) and e and e["kind"] == "notfound":
        e["kind"] = "io"  # a file it names; the circuit itself is in none
    return answer
