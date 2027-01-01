"""fastspice Python API against the CLI on the public decks (crates/fs-py/README.md)."""
from __future__ import annotations

import _thread
import math
import re
import struct
import threading
import time
from pathlib import Path

import pytest

import fastspice
from fastspice import _api, _native
from conftest import CORPUS, DECKS, LONG_DECK, mask_log, run_cli

STATS_EXCLUDED = fastspice.NONDETERMINISTIC_STATS


def bits(x) -> bytes:
    if isinstance(x, complex):
        return struct.pack("<dd", x.real, x.imag)
    return struct.pack("<d", x)


def meas_bits(r: fastspice.Result):
    return [{k: bits(v) for k, v in s.meas.items()} for s in r.steps]


def same_stats(a: dict, b: dict) -> bool:
    keys = (set(a) | set(b)) - STATS_EXCLUDED
    return all(a.get(k) == b.get(k) for k in keys)


def vec_bytes(v) -> bytes:
    if hasattr(v, "tobytes"):
        # complex (.ac) columns stay complex: (re, im) pairs, as the raw stores them
        return v.astype("<c16" if v.dtype.kind == "c" else "<f8").tobytes()
    if v and isinstance(v[0], complex):
        return struct.pack("<%dd" % (2 * len(v)), *(x for z in v for x in (z.real, z.imag)))
    return struct.pack("<%dd" % len(v), *v)


# ---------------------------------------------------------------------------------------------
# results equal the CLI's


def test_log_leaves_no_fra_raws(tmp_path, monkeypatch):
    """Log=True on an FRA deck leaves no `.fra_<n>.raw` of the temporary `.log`
    (nor anything else) in the temp dir or next to the deck."""
    src = DECKS / "fra" / "fra_p1.net"
    deck_dir, tmp = tmp_path / "deck", tmp_path / "tmp"
    deck_dir.mkdir()
    tmp.mkdir()
    deck = deck_dir / src.name
    deck.write_bytes(src.read_bytes())
    monkeypatch.setenv("TMPDIR", str(tmp))
    r = fastspice.run(deck, log=True)
    assert any(l.startswith("FRA @") for l in r.log.splitlines())
    assert sorted(p.name for p in tmp.iterdir()) == []
    assert sorted(p.name for p in deck_dir.iterdir()) == [src.name]


@pytest.mark.parametrize("deck", CORPUS, ids=lambda p: f"{p.parent.name}/{p.name}")
def test_equals_cli(cli, deck, tmp_path):
    c = run_cli(cli, deck, tmp_path / "cli")
    r = fastspice.run(c.deck, vectors="all", log=True, raise_on_error=False)
    assert r.exit_code == c.code, (r.message, c.stderr)
    if c.code != 0:
        # same classification and the same text the CLI prints
        assert r.message.splitlines() == c.stderr.strip().removeprefix("fastspice: ").splitlines()
        return
    # .log identical except the wall-clock lines (so every .meas value prints the same)
    assert mask_log(r.log) == mask_log(c.log)
    # stats.json: totals and per step
    assert c.stats["nsteps"] == r.stats["nsteps"] == len(r.steps)
    assert c.stats["spec"] == r.spec_version and c.stats["mode"] == r.mode
    # the walls (`wall_s`, `*_wall_s`) are the CLI job's timing, not counters
    cli_totals = {k: v for k, v in c.stats.items()
                  if k not in ("spec", "mode", "steps") and not k.endswith("wall_s")}
    assert same_stats(cli_totals, r.stats)
    for cs, s in zip(c.stats["steps"], r.steps):
        assert same_stats(cs, s.stats)
    # vectors are bitwise what the .raw stores
    if c.raw is not None:
        raw = _native._read_raw(str(c.raw))
        assert raw["double"] == r.raw_double
        assert len(raw["plots"]) == len(r.steps)
        for plot, s in zip(raw["plots"], r.steps):
            assert [n for n, _, _ in plot] == list(s.vectors)
            for i, (name, dtype, buf) in enumerate(plot):
                ours = s.vectors[name]
                if i == 0 and r.tstart:
                    continue  # the raw stores time - tstart; vectors hold absolute time
                if i == 0 and dtype == "c16":
                    # .ac: the raw stores the axis complex (imaginary part 0); the vector is
                    # the float64 axis (README "Vectors")
                    assert str(ours.dtype) == "float64", name
                    re = b"".join(buf[k:k + 8] for k in range(0, len(buf), 16))
                    im = b"".join(buf[k + 8:k + 16] for k in range(0, len(buf), 16))
                    assert vec_bytes(ours) == re and im == bytes(len(im)), name
                    continue
                assert vec_bytes(ours) == buf, name
    # .meas: the log's values are ours printed
    for name, v in (r.meas.items() if not r.stepped else []):
        if isinstance(v, float) and math.isfinite(v):
            assert f"{name}" in c.log


def test_meas_bits_match_log_values(cli, tmp_path):
    """Our floats, printed the way the CLI prints them (%g, 6 digits), are the log's."""
    deck = DECKS / "analytic" / "rc_step.net"
    c = run_cli(cli, deck, tmp_path)
    r = fastspice.run(c.deck)
    for name, v in r.meas.items():
        line = next(ln for ln in c.log.splitlines() if ln.lower().startswith(name + ":")
                    or ln.lower().startswith(name + "="))
        assert f"{v:.6g}" in line, (name, v, line)


# ---------------------------------------------------------------------------------------------
# API shape


def test_unstepped_result():
    r = fastspice.run(DECKS / "analytic" / "rc_step.net", vectors=["time", "v(out)", "nosuch"])
    assert r.ok and bool(r) and not r.stepped and r.error is None and r.exit_code == 0
    assert set(r.meas) == {"v1tau", "v3tau", "t50", "trise", "vavg", "ic1"} and not r.failed_meas
    assert abs(r.meas["v1tau"] - (1 - math.exp(-1))) < 2e-3
    # i(C1) = (V(in) - V(out)) / R at the same instant (device currents are default columns)
    assert r.meas["ic1"] == pytest.approx((1 - r.meas["v1tau"]) / 1e3, rel=1e-2)
    assert r.missing_vectors == ["nosuch"]
    t, v = r.vectors["time"], r.vectors["v(out)"]
    assert len(t) == len(v) == r.stats["rows"]
    assert str(t.dtype) == "float64" and str(v.dtype) == "float32"  # as the default .raw
    assert r.spec_version == fastspice.SPEC_VERSION == "FSSPEC-2"
    assert r.stats["points"] > 0 and r.stats["iterations"] > 0 and r.stats["nsteps"] == 1
    assert r.steps[0].summary.startswith("spec FSSPEC-2 tier")


def test_stepped_result():
    r = fastspice.run(DECKS / "meas" / "tr3step.net", vectors=["V(out)"])
    assert r.stepped and len(r.steps) == 4
    # .step param R list 100 20k (outer), Cv list 50n 100n (inner)
    assert [sorted(s.params) for s in r.steps] == [["cv", "r"]] * 4
    assert sorted({s.params["r"] for s in r.steps}) == [100.0, 20e3]
    assert len(r.meas["f1"]) == 4
    assert r.meas["allf"] == [None] * 4 and "allf" in r.failed_meas and "pf" in r.failed_meas
    assert r.steps[0].meas_errors["allf"].startswith("fail")
    assert len(r.vectors["V(out)"]) == 4
    assert r.stats["nsteps"] == 4
    assert r.stats["points"] == sum(s.stats["points"] for s in r.steps)


def test_double_raw_and_precision_override():
    r = fastspice.run(DECKS / "meas" / "tr5double.net", vectors=["V(out)"])
    assert r.raw_double and r.meas_precision == "f64" and str(r.vectors["V(out)"].dtype) == "float64"
    d = fastspice.run(DECKS / "analytic" / "rc_step.net", vectors=["V(out)"], raw_double=True,
                      meas_precision="f64")
    assert d.raw_double and d.meas_precision == "f64"
    f = fastspice.run(DECKS / "analytic" / "rc_step.net", vectors=["V(out)"])
    # f32 vectors are the double ones rounded
    assert (d.vectors["V(out)"].astype("float32") == f.vectors["V(out)"]).all()


def test_lists_without_numpy(monkeypatch):
    monkeypatch.setattr(_api, "_np", None)
    r = fastspice.run(DECKS / "analytic" / "rc_step.net", vectors=["time", "V(out)"])
    assert isinstance(r.vectors["time"], list) and isinstance(r.vectors["V(out)"][0], float)
    monkeypatch.undo()
    n = fastspice.run(DECKS / "analytic" / "rc_step.net", vectors=["time", "V(out)"])
    assert r.vectors["V(out)"] == n.vectors["V(out)"].tolist()


def test_op_deck():
    r = fastspice.run(DECKS / "meas" / "op1.net", vectors="all")
    # FIND without AT on an operating point is an interval error (LTspice); PARAM works
    assert r.ok and r.meas["rds"] == pytest.approx(800, rel=1e-6)
    assert r.steps[0].meas_errors["vd"] == "fail: Interval"
    assert {"V(d)", "V(e)"} <= set(r.vectors) and all(len(v) == 1 for v in r.vectors.values())


def test_modes_agree():
    deck = DECKS / "analytic" / "rlc_step.net"
    a = fastspice.run(deck, mode="run")
    b = fastspice.run(deck, mode="ref")
    c = fastspice.run(deck, mode="check")
    assert a.mode == "run" and c.mode == "check"
    assert meas_bits(a) == meas_bits(b) == meas_bits(c)


def test_bad_arguments():
    deck = DECKS / "analytic" / "rc_step.net"
    with pytest.raises(ValueError):
        fastspice.run(deck, mode="fast")
    with pytest.raises(ValueError):
        fastspice.run(deck, spec="FSSPEC-9")
    with pytest.raises(ValueError):
        fastspice.run(deck, meas_precision="f16")
    with pytest.raises(ValueError):
        fastspice.run(deck, timeout=-1)
    with pytest.raises(ValueError):
        fastspice.run_many([deck], jobs=0)
    assert fastspice.run(deck, spec="fsspec-2").spec_version == "FSSPEC-2"
    # FSSPEC-1 is retired but stays selectable as a diagnostic switch until the pre-release
    # cleanup
    assert fastspice.run(deck, spec="fsspec-1").spec_version == "FSSPEC-1"
    with pytest.raises(ValueError):
        fastspice.run(deck, notices="none")


def test_notices_summary(capfd):
    """Notices="summary" counts the NOTICE lines on stderr per kind (one line each at
    the end of the call); the result is the same as with the default "all"."""
    deck = DECKS / "guards" / "newton_jump_counter_nofault.net"
    a = fastspice.run(deck, vectors="all")
    err_all = capfd.readouterr().err
    s = fastspice.run(deck, vectors="all", notices="summary")
    err_sum = capfd.readouterr().err
    assert "fastspice: NOTICE: " in err_all and "NOTICE summary" not in err_all
    assert "fastspice: NOTICE: " not in err_sum
    assert "fastspice: NOTICE summary: " in err_sum
    assert meas_bits(a) == meas_bits(s)
    # the mode is restored after the call
    fastspice.run(deck)
    assert "fastspice: NOTICE: " in capfd.readouterr().err


def g16(r: fastspice.Result) -> list:
    return [n for n in r.notices if n["kind"] == "G16"]


def test_notices(g16_deck, capfd):
    """`Result.notices` has the guard's notice with its time and the total count the log
    names, the same through run and run_many and with notices="summary"; `warnings` keeps the
    front end's findings only."""
    r = fastspice.run(g16_deck, log=True)
    n, = g16(r)
    total = re.search(r"G16: (\d+) accepted point", r.log)
    assert total and n["count"] == int(total[1]) > 1
    assert set(n) == {"kind", "severity", "step", "t", "count", "message"}
    assert (n["severity"], n["step"]) == ("notice", 0)
    assert n["message"].startswith("NOTICE: G16") and 0 < n["t"] < 8e-3
    assert not any("G16" in str(w) for w in r.warnings)
    many = fastspice.run_many([g16_deck] * 2, notices="summary")
    assert [m.notices for m in many] == [r.notices] * 2


def test_notices_of_failed_step(g16_deck):
    """A stepped run that fails at its second point keeps the notices of the first."""
    ok = fastspice.run(g16_deck)
    text = g16_deck.read_text()
    g16_deck.write_text(text.replace(
        ".end\n", ".step param kf list 0 1\nBf f 0 V=if({kf}>0.5,V(f)+1,1)\n.end\n"))
    r = fastspice.run(g16_deck, raise_on_error=False)
    assert (r.ok, r.error) == (False, "convergence")
    a, = [n for n in g16(r) if n["step"] == 0]
    assert a["count"] > 1 and a["kind"] == g16(ok)[0]["kind"]
    with pytest.raises(fastspice.SimulationFailed) as e:
        fastspice.run(g16_deck)
    assert e.value.result.notices == r.notices


def test_notices_of_meas_and_model(tmp_path):
    """The notices about `.meas` cards and model limits are entries, once each; the front end's
    warnings are in the log and in `warnings` only."""
    p = tmp_path / "m.net"
    p.write_text("* t\nV1 a 0 SINE(0 1 1k)\nR1 a 0 1k RX\nD1 a 0 DX\n.model RX R (TC1=1m)\n"
                 ".model DX D (IS=1f FC=0.99)\n.tran 0 2m 1m 10u\n"
                 ".meas tran deg AVG V(a)*sin(2*pi*1k*time)\n"
                 ".meas tran far FIND V(a) AT 1.5m\n.end\n")
    r = fastspice.run(p, log=True)
    assert r.ok
    got = sorted((n["kind"], n["severity"], n["step"], n["count"]) for n in r.notices)
    assert got == [("MEAS-DEG", "notice", None, 1),
                   ("core:model:param-limit", "warning", None, 1),
                   ("meas:tstart-axis", "notice", None, 1)]
    assert [w["key"] for w in r.warnings] == ["lt:elem:R:model-ignored"]
    assert r.log.count("lt:elem:R:model-ignored") == 1
    assert {d["key"] for d in r.meas_diags} == {"meas:degrees", "meas:tstart-axis"}


def test_notices_empty_for_declines(declined_deck):
    r = fastspice.run(declined_deck, raise_on_error=False)
    assert not r.ok and r.notices == []


# ---------------------------------------------------------------------------------------------
# run_many: equal to sequential runs, input order, any job count


def test_run_many_equals_sequential(tmp_path):
    decks = [d for d in CORPUS] * 2
    seq = [fastspice.run(d, vectors="all", raise_on_error=False) for d in decks]
    for jobs in (1, 3, 8):
        par = fastspice.run_many(decks, jobs=jobs, vectors="all")
        assert [r.deck for r in par] == [str(d) for d in decks]
        for a, b in zip(seq, par):
            assert (a.ok, a.error, a.failure, a.exit_code, a.message) == \
                   (b.ok, b.error, b.failure, b.exit_code, b.message)
            assert meas_bits(a) == meas_bits(b)
            assert a.failed_meas == b.failed_meas
            assert same_stats(a.stats, b.stats)
            for sa, sb in zip(a.steps, b.steps):
                assert list(sa.vectors) == list(sb.vectors)
                for k in sa.vectors:
                    assert sa.vectors[k].tobytes() == sb.vectors[k].tobytes()


# a deck the planner declines (no analysis; `.ac` decks run since AC support landed)
DECLINED_DECK = "* none\nR1 a 0 1k\nV1 a 0 1\n.end\n"
DECLINED_KEYS = ["core:noanalysis"]


@pytest.fixture
def declined_deck(tmp_path):
    p = tmp_path / "declined.net"
    p.write_text(DECLINED_DECK)
    return p


def test_run_many_raise_on_error(declined_deck):
    good, bad = DECKS / "analytic" / "rc_step.net", declined_deck
    rs = fastspice.run_many([good, bad, good], jobs=2)
    assert [r.ok for r in rs] == [True, False, True]
    with pytest.raises(fastspice.Declined):
        fastspice.run_many([good, bad], raise_on_error=True)
    assert fastspice.run_many([]) == []


# ---------------------------------------------------------------------------------------------
# errors map to exceptions (and to the CLI's exit codes)


def test_declined(cli, tmp_path, declined_deck):
    with pytest.raises(fastspice.Declined) as ei:
        fastspice.run(declined_deck)
    e = ei.value
    assert isinstance(e, fastspice.DeckError) and e.exit_code == 3
    assert e.keys == DECLINED_KEYS and e.result.decline_keys == DECLINED_KEYS
    assert e.result.error == "declined" and not e.result.ok
    c = run_cli(cli, declined_deck, tmp_path / "cli")
    assert c.code == 3 and DECLINED_KEYS[0] in c.stderr


def test_not_found(tmp_path):
    with pytest.raises(fastspice.DeckNotFoundError) as ei:
        fastspice.run(tmp_path / "missing.net")
    assert isinstance(ei.value, FileNotFoundError) and ei.value.exit_code == 4
    with pytest.raises(FileNotFoundError):
        fastspice.plan(tmp_path / "missing.net")


GENERATED = {
    # B source that contradicts itself: the OP fails (CLI exit 1; a .op: a .tran skips the
    # failed OP)
    "opfail": ("* opfail\nB1 a 0 V=V(a)+1\n.op\n.end\n", fastspice.SimulationFailed, 1),
    # two V sources in parallel: the planner declines (CLI exit 3)
    "singular": ("* singular\nV1 a 0 1\nV2 a 0 2\n.tran 1m\n.end\n", fastspice.Declined, 3),
    "noanalysis": ("* none\nR1 a 0 1k\nV1 a 0 1\n.end\n", fastspice.Declined, 3),
    "include": ("* inc\n.include no_such_file.lib\nR1 a 0 1k\n.tran 1m\n.end\n",
                fastspice.ParseError, 3),
}


@pytest.mark.parametrize("name", sorted(GENERATED))
def test_errors_equal_cli(cli, tmp_path, name):
    text, cls, code = GENERATED[name]
    deck = tmp_path / f"{name}.net"
    deck.write_text(text)
    c = run_cli(cli, deck, tmp_path / "cli")
    with pytest.raises(cls) as ei:
        fastspice.run(c.deck)
    e = ei.value
    assert e.exit_code == c.code == code
    # the CLI's `--stats` per-step line (`fastspice: step N: ...`, also printed for a failing
    # step) is a stats print, not part of the error message
    cli_err = [ln for ln in c.stderr.strip().splitlines()
               if not re.match(r"fastspice: step \d+: ", ln)]
    assert str(e).splitlines() == "\n".join(cli_err).removeprefix("fastspice: ").splitlines()
    assert e.result.exit_code == code and not e.result.ok
    if cls is fastspice.SimulationFailed:
        assert e.failure == "op failed" and e.result.error == "convergence"
    p = fastspice.plan(c.deck)
    assert p.ok == (code == 1)
    if code == 3:
        assert p.decline_keys == e.keys


def test_simulation_failed_classification():
    info = {"kind": "failed", "label": "timestep too small", "exit_code": 1, "message": "x"}
    cls, error, failure = fastspice._errors.classify(info)
    assert cls is fastspice.SimulationFailed and error == "convergence"
    assert failure == "timestep too small"


def test_panic_becomes_internal_error():
    for what in ("panic", "payload"):
        d = _native._selftest(what)
        assert d["kind"] == "internal" and d["exit_code"] == 70
        assert "panicked" in d["message"]
        cls, error, _ = fastspice._errors.classify(d)
        assert cls is fastspice.InternalError and error == "internal"
    # the interpreter and the engine still work
    assert fastspice.run(DECKS / "analytic" / "rc_step.net").ok


def test_timeout(tmp_path):
    deck = tmp_path / "long.net"
    deck.write_text(LONG_DECK)
    t0 = time.monotonic()
    with pytest.raises(fastspice.Timeout) as ei:
        fastspice.run(deck, timeout=0.3)
    assert time.monotonic() - t0 < 5
    assert isinstance(ei.value, TimeoutError) and ei.value.result.error == "timeout"
    rs = fastspice.run_many([deck, DECKS / "analytic" / "rc_step.net"], jobs=2, timeout=0.3)
    assert [r.error for r in rs] == ["timeout", None]


@pytest.mark.parametrize("card", [".ac lin 400000 1 1g", ".dc V1 0 1 1u"])
def test_timeout_in_a_sweep(tmp_path, card):
    """`.ac` and `.dc` end too, however they are started."""
    stages = "".join(f"R{k} n{k - 1} n{k} 10\nC{k} n{k} 0 1p\nD{k} n{k} 0 DX\n" for k in range(1, 201))
    deck = tmp_path / "sweep.net"
    deck.write_text(f"* sweep\nV1 n0 0 1 AC 1\n{stages}.model DX D(IS=1e-14)\n.save V(n1)\n{card}\n.end\n")
    t0 = time.monotonic()
    for d in (deck, fastspice.Circuit.load(deck)):
        with pytest.raises(fastspice.Timeout):
            fastspice.run(d, timeout=0.2)
    rs = fastspice.run_many([deck, DECKS / "analytic" / "rc_step.net"], jobs=2, timeout=0.2)
    assert [r.error for r in rs] == ["timeout", None]
    assert time.monotonic() - t0 < 10


def test_keyboard_interrupt_cancels(tmp_path):
    deck = tmp_path / "long.net"
    deck.write_text(LONG_DECK)
    timer = threading.Timer(0.3, _thread.interrupt_main)
    timer.start()
    t0 = time.monotonic()
    with pytest.raises(KeyboardInterrupt):
        fastspice.run_many([deck] * 3, jobs=2)
    assert time.monotonic() - t0 < 5
    timer.cancel()
    assert fastspice.run(DECKS / "analytic" / "rc_step.net").ok


def test_gil_released(tmp_path):
    deck = tmp_path / "long.net"
    deck.write_text(LONG_DECK)
    out = {}

    def work():
        out["r"] = fastspice.run(deck, timeout=1.0, raise_on_error=False)

    t = threading.Thread(target=work)
    t.start()
    count, t0 = 0, time.monotonic()
    while t.is_alive():
        count += 1
    elapsed = time.monotonic() - t0
    t.join()
    assert out["r"].error == "timeout"
    # with the GIL held by the simulation this loop could not run at all
    assert elapsed > 0.5 and count > 100_000, (elapsed, count)


# ---------------------------------------------------------------------------------------------
# plan


@pytest.mark.parametrize("deck", CORPUS, ids=lambda p: f"{p.parent.name}/{p.name}")
def test_plan_keys_equal_cli_declines(cli, deck, tmp_path):
    c = run_cli(cli, deck, tmp_path)
    p = fastspice.plan(c.deck)  # the same path, so locations print the same
    if c.code == 3:
        assert not p.ok
        lines = c.stderr.split("declined:\n", 1)[1].strip("\n").splitlines()
        # the CLI stops at the first declining point; the plan lists every point's decline
        assert [f["text"] for f in p.declines][: len(lines)] == lines
    else:
        assert p.ok and p.decline_keys == []
        assert len(p.points) == c.stats["nsteps"] if c.stats else True
    if p.points:
        assert all(len(x.structure_hash) == 16 for x in p.points)


def test_plan_hashes():
    a = fastspice.plan(DECKS / "meas" / "tr3step.net")
    assert len(a.points) == 4
    # .step changes values, not structure
    assert len({x.structure_hash for x in a.points}) == 1
    assert len({x.values_hash for x in a.points}) == 4
    assert fastspice.plan(DECKS / "meas" / "tr3step.net").structure_hash == a.structure_hash
    b = fastspice.plan(DECKS / "analytic" / "rc_step.net")
    assert b.ok and b.structure_hash != a.structure_hash


def test_plan_inputs_and_content_hash(tmp_path):
    """e: plan() lists the include closure (sha256, size) and one content hash that
    follows the bytes, not the paths."""
    import hashlib
    a, b = tmp_path / "a", tmp_path / "b"
    for d in (a, b):
        d.mkdir()
        (d / "sub.inc").write_text("R2 b 0 2k\n")
        (d / "top.net").write_text("* inc\n.include sub.inc\nV1 a 0 1\nR1 a b 1k\n.op\n.end\n")
    pa, pb = fastspice.plan(a / "top.net"), fastspice.plan(b / "top.net")
    assert pa.ok and [Path(x["path"]).name for x in pa.inputs] == ["top.net", "sub.inc"]
    for x in pa.inputs:
        data = Path(x["path"]).read_bytes()
        assert x["sha256"] == hashlib.sha256(data).hexdigest() and x["size"] == len(data)
    assert pa.content_hash == pb.content_hash and len(pa.content_hash) == 64
    (b / "sub.inc").write_text("R2 b 0 3k\n")
    assert fastspice.plan(b / "top.net").content_hash != pa.content_hash
    # a missing include: a parse error whose closure is the files that exist
    (b / "sub.inc").unlink()
    pm = fastspice.plan(b / "top.net")
    assert not pm.ok and [Path(x["path"]).name for x in pm.inputs] == ["top.net"]
    assert pm.content_hash not in (None, pa.content_hash)


def test_plan_declined(declined_deck):
    p = fastspice.plan(declined_deck)
    assert not p.ok and p.decline_keys == DECLINED_KEYS
    # .ac is planned now (it was declined before AC support)
    assert fastspice.plan(DECKS / "meas" / "ac1.net").ok


def test_raw_dir_never_overwrites_the_deck(tmp_path):
    """A `raw_dir` `.raw` that is the deck (same name, or a hard link to it) is refused
    before anything runs and the deck keeps its bytes."""
    text = "* clash\nV1 a 0 1\nR1 a 0 1k\n.tran 1u\n.end\n"
    deck = tmp_path / "clash.raw"
    deck.write_text(text)
    with pytest.raises(ValueError, match="is a deck of this batch"):
        fastspice.run(deck, raw_dir=tmp_path)
    assert deck.read_text() == text
    other = tmp_path / "out"
    other.mkdir()
    net = tmp_path / "h.net"
    net.write_text(text)
    (other / "h.raw").hardlink_to(net)
    with pytest.raises(ValueError, match="is a deck of this batch"):
        fastspice.run(net, raw_dir=other)
    assert net.read_text() == text


def test_fra_results_per_step(tmp_path):
    """`.fra` with `.step`: one `Fra` per step with the margins of the `.log` tables and
    the rows of the `.fra_1.raw`; an unstepped run with the same values gives the same."""
    src = DECKS / "fra" / "fra_st_load.net"
    if not src.exists():
        pytest.skip("deck not present")
    text = src.read_text()
    deck = tmp_path / "loop.net"
    deck.write_text(text)
    r = fastspice.run(deck, log=True, raw_dir=tmp_path)
    assert r.stepped and [s.params for s in r.steps] == [{"rl": 1e3}, {"rl": 3e3}, {"rl": 1e4}]
    fra = r.fra["1"]
    assert [f.device for f in fra] == ["1"] * 3
    assert all(s.fra["1"] is f for s, f in zip(r.steps, fra))
    rows = r.log.split("Measurement: PhaseMargin_1")[1].splitlines()[2:5]
    for f, row in zip(fra, rows):
        _, pm, at = row.split("\t")
        assert float(pm.rstrip("\u00b0")) == pytest.approx(f.phase_margin, rel=1e-5)
        assert float(at) == pytest.approx(f.crossover_freq, rel=1e-5)
        assert f.gain_margin is None and f.gain_margin_freq is None and f.internal is None
        assert len(f.frequency) == len(f.response) == len(f.stimulus) == 13
        assert not f.impedance
    one = tmp_path / "one.net"
    one.write_text(text.replace(".step param RL list 1k 3k 10k", "").replace("RL=1k", "RL=3k"))
    o = fastspice.run(one).fra["1"]
    assert list(o.response) == list(fra[1].response)
    assert (o.phase_margin, o.crossover_freq) == (fra[1].phase_margin, fra[1].crossover_freq)
    rep = fastspice.analyze("stability", tmp_path / "loop.fra_1.raw", ["-gain_1"])
    assert [x["step"] for x in rep["runs"]] == [1, 2, 3]


def test_stats_are_built_on_request(tmp_path):
    """A result keeps its counters packed until `stats` is read; from then on `stats` is
    the ordinary dict of the documented API (same object, writable, compared, copied, pickled)."""
    import copy
    import dataclasses
    import pickle
    net = tmp_path / "s.net"
    net.write_text("* s\nV1 a 0 1\nR1 a b {r}\nC1 b 0 1n\n.step param r list 1k 2k\n.tran 5u\n.end\n")
    one = tmp_path / "o.net"
    one.write_text("* o\nV1 a 0 1\nR1 a b 1k\nC1 b 0 1n\n.tran 5u\n.end\n")
    r, o, o2 = fastspice.run_many([net, one, one], jobs=1)
    assert all("stats" not in vars(x) for x in (r, o, *r.steps, *o.steps))
    # one name tuple for all results, an unstepped deck's values once
    assert vars(o)["_counters"][0] is not None
    assert vars(o)["_counters"][0][0] is vars(o2)["_counters"][0][0]
    assert vars(o)["_counters"][0][1] is vars(o.steps[0])["_counters"][0][1]
    late = pickle.loads(pickle.dumps(o))
    assert type(o.stats) is dict and o.stats is o.stats and "_counters" not in vars(o)
    assert list(o.stats)[-1] == "nsteps" and o.stats["nsteps"] == 1
    assert {k: v for k, v in o.stats.items() if k != "nsteps"} == o.steps[0].stats
    assert o.stats["points"] > 0 and all(type(v) is int for v in o.stats.values())
    assert late.stats == o.stats and copy.deepcopy(o).stats == o.stats
    assert dataclasses.asdict(r)["stats"] == r.stats and r.to_dict()["stats"] == r.stats
    assert "stats={" in repr(r.steps[0])
    o.stats["mine"] = 1
    o.steps[0].stats = {}
    assert o.stats["mine"] == 1 and o.steps[0].stats == {}
    assert r.stats["nsteps"] == 2
    assert r.stats["points"] == sum(s.stats["points"] for s in r.steps)
    with pytest.raises(AttributeError, match="no attribute 'stat'"):
        r.stat
    bad = fastspice.run(tmp_path / "missing.net", raise_on_error=False)
    assert bad.stats == {}


def test_stepped_vectors_with_and_without_raw(tmp_path):
    """Without a `.raw` the vectors of a step are taken when it ends and its rows freed:
    the vectors, `.meas`, log and notices of the run that keeps them for the `.raw`."""
    deck = tmp_path / "v.net"
    deck.write_text("* v\nV1 a 0 SIN(0 {1+k} 1k)\nR1 a b 1k\nD1 b 0 dm\n.model dm D\nC1 b 0 10n\n"
                    ".step param k 0 3 1\n.tran 0 3m 1m\n.four 1k V(b)\n"
                    ".meas tran m MAX V(b)\n.meas tran no FIND V(zz) AT 1m\n.end\n")
    out = tmp_path / "out"
    out.mkdir()
    for vectors in (None, "all", ["time", "V(b)", "nosuch"]):
        a = fastspice.run(deck, vectors=vectors, log=True)
        b = fastspice.run(deck, vectors=vectors, log=True, raw_dir=out)
        assert mask_log(a.log) == mask_log(b.log)
        assert meas_bits(a) == meas_bits(b) and a.failed_meas == b.failed_meas == ["no"]
        assert a.notices == b.notices and a.meas_diags == b.meas_diags
        assert a.missing_vectors == b.missing_vectors
        assert len(a.steps) == 4
        for s, t in zip(a.steps, b.steps):
            assert list(s.vectors) == list(t.vectors) and bool(s.vectors) == bool(vectors)
            for n in s.vectors:
                assert vec_bytes(s.vectors[n]) == vec_bytes(t.vectors[n]), n


def test_raw_dir_clears_each_decks_stale_fra_raws(tmp_path):
    """with one listing per call: a deck's old FRA raws go, other files stay."""
    text = "* s\nV1 a 0 1\nR1 a 0 1k\n.tran 1u\n.end\n"
    decks = [tmp_path / f"d{k}.net" for k in range(3)]
    for d in decks:
        d.write_text(text)
    out = tmp_path / "out"
    out.mkdir()
    old = "Title: old\nPlotname: Frequency Response Analysis\n"
    for n in ("d0.fra_1.raw", "d1.fra_1.raw", "d1.fra_x.raw", "else.fra_1.raw"):
        (out / n).write_text(old)
    (out / "d2.fra_1.raw").write_text("Title: mine\nPlotname: Transient Analysis\n")
    assert all(r.ok for r in fastspice.run_many(decks, jobs=2, raw_dir=out))
    assert sorted(p.name for p in out.iterdir()) == [
        "d0.raw", "d1.raw", "d2.fra_1.raw", "d2.raw", "else.fra_1.raw"]


def test_schematic(tmp_path):
    """An LTspice schematic is a deck: the results of its netlist (USER-GUIDE 4.12)."""
    sheet = tmp_path / "a.asc"
    sheet.write_text(
        "Version 4\nSHEET 1 880 680\nWIRE 96 96 0 96\nWIRE 256 96 176 96\nFLAG 0 176 0\n"
        "FLAG 256 160 0\nFLAG 256 96 out\nSYMBOL voltage 0 80 R0\nSYMATTR InstName V1\n"
        "SYMATTR Value PULSE(0 1 0 1u 1u 1m 2m)\nSYMBOL res 192 80 R90\nSYMATTR InstName R1\n"
        "SYMATTR Value 1k\nSYMBOL cap 240 96 R0\nSYMATTR InstName C1\nSYMATTR Value 100n\n"
        "TEXT 0 300 Left 2 !.tran 1m\\n.meas tran top MAX V(out)\n"
    )
    net = tmp_path / "b.cir"
    net.write_text(
        "* a\nV1 N001 0 PULSE(0 1 0 1u 1u 1m 2m)\nR1 out N001 1k\nC1 out 0 100n\n.tran 1m\n"
        ".meas tran top MAX V(out)\n.end\n"
    )
    a, b = (fastspice.run(p, vectors=["time", "V(out)", "V(n001)"]) for p in (sheet, net))
    assert meas_bits(a) == meas_bits(b) and a.steps[0].meas["top"] > 0.99
    assert [vec_bytes(v) for v in a.steps[0].vectors.values()] == [
        vec_bytes(v) for v in b.steps[0].vectors.values()
    ]
