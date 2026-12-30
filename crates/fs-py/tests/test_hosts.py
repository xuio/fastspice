"""run_many(hosts=...): the multi-host batch (fs-cli dist) through `local` worker hosts of the
CLI of this build gives the local run's results."""
from __future__ import annotations

import os
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

import fastspice

from conftest import CORPUS, DECKS, run_cli
from test_api import DECLINED_DECK, meas_bits, same_stats, vec_bytes


def same_result(a: fastspice.Result, b: fastspice.Result):
    assert (a.deck, a.ok, a.error, a.failure, a.exit_code, a.message) == \
           (b.deck, b.ok, b.error, b.failure, b.exit_code, b.message)
    assert meas_bits(a) == meas_bits(b)
    assert a.failed_meas == b.failed_meas
    assert a.decline_keys == b.decline_keys
    assert same_stats(a.stats, b.stats)
    assert (a.log != "") == (b.log != "")
    assert len(a.steps) == len(b.steps)
    for sa, sb in zip(a.steps, b.steps):
        assert sa.messages == sb.messages
        assert list(sa.vectors) == list(sb.vectors)
        for k in sa.vectors:
            assert vec_bytes(sa.vectors[k]) == vec_bytes(sb.vectors[k])


def test_hosts_local_equals_local_run(cli, tmp_path):
    bad = tmp_path / "declined.net"
    bad.write_text(DECLINED_DECK)
    decks = [str(d) for d in CORPUS] + [str(bad), str(tmp_path / "missing.net")]
    here = fastspice.run_many(decks, vectors="all", log=True)
    events = []
    est = {decks[-3]: 100.0, decks[0]: 1.0}
    remote = fastspice.run_many(decks, vectors="all", log=True, hosts=["local?jobs=3"],
                                exe=str(cli), estimates=est, progress=events.append)
    assert [r.deck for r in remote] == decks
    for a, b in zip(here, remote):
        same_result(a, b)
        assert a.host is None
    # the missing deck cannot be bundled: its I/O error, from this process
    assert remote[-1].error == "io" or remote[-1].exit_code == 4
    assert {r.host for r in remote[:-1]} == {"local"}
    ends = [e for e in events if e["event"] == "end"]
    assert sorted(e["index"] for e in ends) == list(range(len(decks)))
    assert all(e["deck"] == decks[e["index"]] for e in events)
    starts = [e["index"] for e in events
              if e["event"] == "start" and e["host"] == "local"]
    # the estimated decks go first, longest first (the missing deck ran in this process)
    assert starts[:2] == [len(decks) - 3, 0]


def test_hosts_cancel_and_callback_errors(cli, tmp_path):
    decks = [str(d) for d in CORPUS[:3]]
    ev = threading.Event()
    ev.set()
    rs = fastspice.run_many(decks, hosts="local", exe=str(cli), cancel=ev)
    assert len(rs) == len(decks)
    assert all(r.ok or r.error == "cancelled" for r in rs)

    def boom(e):
        raise RuntimeError("stop here")

    with pytest.raises(RuntimeError, match="stop here"):
        fastspice.run_many(decks, hosts=["local"], exe=str(cli), progress=boom)
    with pytest.raises(ValueError):
        fastspice.run_many(decks, jobs=2, hosts=["local"], exe=str(cli))
    with pytest.raises(ValueError):
        fastspice.run_many(decks, hosts=["nope://x"], exe=str(cli))


def test_hosts_notices(cli, g16_deck, tmp_path):
    """A worker host returns the same `Result.notices`, of a failed run too."""
    text = g16_deck.read_text()
    bad = tmp_path / "bad.net"
    bad.write_text(text.replace(
        ".end\n", ".step param kf list 0 1\nBf f 0 V=if({kf}>0.5,V(f)+1,1)\n.end\n"))
    decks = [str(g16_deck), str(bad)]
    a = fastspice.run_many(decks)
    b = fastspice.run_many(decks, hosts=["local"], exe=str(cli))
    assert [r.ok for r in b] == [True, False]
    assert [r.notices for r in a] == [r.notices for r in b]
    assert all(any(n["kind"] == "G16" for n in r.notices) for r in b)


def test_hosts_speed_lines_and_summary(cli, capfd):
    """One stderr line per probed host (slots, speed) at the start, one per host at the
    end (decks, summed wall, per slot); the end summary is `Results.hosts`."""
    decks = [str(d) for d in CORPUS[:3]]
    events = []
    rs = fastspice.run_many(decks, hosts=["local?jobs=2"], exe=str(cli),
                            progress=events.append)
    err = capfd.readouterr().err.splitlines()
    assert all(r.ok for r in rs)
    probe = [ln for ln in err if ln.startswith("fastspice: --hosts local: 2 slot(s), speed ")]
    end = [ln for ln in err if ln.startswith("fastspice: --hosts local: 3 deck(s), ")]
    assert len(probe) == 1 and len(end) == 1, err
    assert err.index(probe[0]) < err.index(end[0])
    assert isinstance(rs, fastspice.Results) and isinstance(rs, list)
    [h] = rs.hosts
    assert (h["host"], h["slots"], h["decks"]) == ("local", 2, 3)
    assert h["speed"] > 0 and h["wall_s"] > 0
    assert h["per_slot_s"] == pytest.approx(h["wall_s"] / 2)
    # the user's progress sees start/end events only (as before)
    assert {e["event"] for e in events} == {"start", "end"}
    assert fastspice.run_many(decks[:1]).hosts is None


def test_hosts_notices_summary(cli, capfd):
    """Notices="summary" with hosts=: the workers' NOTICE lines are counted into the
    call's summary (one line per kind at the end), the results equal the default mode."""
    decks = [str(DECKS / "guards" / "newton_jump_counter_nofault.net")] * 2
    a = fastspice.run_many(decks, vectors="all", hosts=["local"], exe=str(cli))
    err_all = capfd.readouterr().err
    s = fastspice.run_many(decks, vectors="all", hosts=["local"], exe=str(cli),
                           notices="summary")
    err_sum = capfd.readouterr().err
    assert "fastspice: NOTICE: " in err_all and "NOTICE summary" not in err_all
    assert "fastspice: NOTICE: " not in err_sum
    # one summary for the call (two decks): each kind once, the counts add up to the lines
    summ = [ln.split("NOTICE summary: ", 1)[1] for ln in err_sum.splitlines()
            if ln.startswith("fastspice: NOTICE summary: ")]
    kinds = [x.split(": ", 1)[0] for x in summ]
    assert summ and len(set(kinds)) == len(kinds), summ
    shown = len(err_all.splitlines()) - (len(err_sum.splitlines()) - len(summ))
    assert sum(int(x.split(": ", 1)[1].split(" ")[0]) for x in summ) == shown, summ
    for x, y in zip(a, s):
        assert meas_bits(x) == meas_bits(y)


def undated(b: bytes) -> bytes:
    """A `.raw` without its `Date:` line (the run's start time; UTF-16LE header)."""
    key, nl = "Date:".encode("utf-16-le"), "\n".encode("utf-16-le")
    at = b.find(key)
    assert at >= 0
    return b[:at] + b[b.index(nl, at):]


def cli_raws(deck: Path) -> dict:
    """The `.raw` and FRA raws the CLI wrote next to `deck`: {name suffix: bytes}."""
    out = {".raw": deck.with_suffix(".raw").read_bytes()}
    for p in sorted(deck.parent.glob(deck.stem + ".fra_*.raw")):
        out[p.name[len(deck.stem):]] = p.read_bytes()
    return out


def test_raw_dir_equals_cli_raw(cli, tmp_path):
    """`raw_dir=` writes the CLI's `.raw` (and FRA raws) bytes except the `Date:` line,
    locally and through a `local` worker host; an earlier `.raw` goes first; a failed run leaves
    none; two decks with the same stem are refused."""
    decks, want = [], []
    for k, d in enumerate(list(CORPUS) + [DECKS / "fra" / "fra_a_gm.net"]):
        c = run_cli(cli, d, tmp_path / "cli" / str(k))
        if c.code == 0:  # (the corpus has decks the CLI declines: no .raw)
            decks.append(d)
            want.append(cli_raws(c.deck))
    assert decks[-1].name == "fra_a_gm.net" and len(decks) > 10
    bad = tmp_path / "opfail.net"
    bad.write_text("* opfail\nB1 a 0 V=V(a)+1\n.op\n.end\n")
    for name, kw in (("local", {}), ("hosts", dict(hosts=["local?jobs=2"], exe=str(cli)))):
        out = tmp_path / name
        out.mkdir()
        (out / "opfail.raw").write_bytes(b"stale")
        (out / (decks[0].stem + ".raw")).write_bytes(b"stale")
        rs = fastspice.run_many([str(d) for d in decks] + [str(bad)], raw_dir=out, **kw)
        for r, d, w in zip(rs, decks, want):
            assert r.ok, (name, d)
            assert r.raw_path == str(out / (d.stem + ".raw"))
            got = {p.name[len(d.stem):]: p.read_bytes()
                   for p in [Path(r.raw_path)] + sorted(out.glob(d.stem + ".fra_*.raw"))}
            assert list(got) == list(w), (name, d)
            for x in w:
                assert undated(got[x]) == undated(w[x]), (name, d, x)
        assert not rs[-1].ok and rs[-1].raw_path is None
        assert not (out / "opfail.raw").exists()
    with pytest.raises(ValueError):
        fastspice.run_many([str(decks[0]), str(tmp_path / "cli" / "0" / decks[0].name)],
                           raw_dir=tmp_path / "local")
    with pytest.raises(ValueError):
        fastspice.run(decks[0], raw_dir=tmp_path / "no_such_dir")


@pytest.fixture
def wheel_only(monkeypatch):
    """No `fastspice` program: neither $FASTSPICE_EXE nor on PATH."""
    monkeypatch.delenv("FASTSPICE_EXE", raising=False)
    monkeypatch.setenv("PATH", "")


def test_local_without_the_program(wheel_only, tmp_path, capfd):
    """`local` without `exe=` runs on threads of this process: the results, their order
    and the notices of `run_many(jobs=)`; a second host may take part."""
    bad = tmp_path / "declined.net"
    bad.write_text(DECLINED_DECK)
    decks = [str(d) for d in CORPUS] + [str(bad), str(tmp_path / "missing.net")]
    here = fastspice.run_many(decks, jobs=3, vectors="all", log=True)
    lines = sorted(capfd.readouterr().err.splitlines())
    for hosts in (["local?jobs=3"], ["local?jobs=2", "local?jobs=1"]):
        events = []
        there = fastspice.run_many(decks, vectors="all", log=True, hosts=hosts,
                                   progress=events.append)
        err = capfd.readouterr().err.splitlines()
        assert sorted(ln for ln in err if ": --hosts " not in ln) == lines
        assert [r.deck for r in there] == decks
        for a, b in zip(here, there):
            same_result(a, b)
            assert a.notices == b.notices
        assert {r.host for r in there[:-1]} == {"local"}
        ends = [e["index"] for e in events if e["event"] == "end"]
        assert sorted(ends) == list(range(len(decks)))
        assert sum(h["decks"] for h in there.hosts) == len(decks) - 1


def test_local_without_the_program_raw(wheel_only, tmp_path):
    decks = [str(d) for d in CORPUS[:3]]
    a, b = tmp_path / "a", tmp_path / "b"
    a.mkdir()
    b.mkdir()
    fastspice.run_many(decks, jobs=1, raw_dir=a)
    rs = fastspice.run_many(decks, hosts="local?jobs=2", raw_dir=b)
    # the same files, nothing staged left
    assert sorted(p.name for p in a.iterdir()) == sorted(p.name for p in b.iterdir())
    for r in rs:
        assert Path(r.raw_path).parent == b
        name = Path(r.raw_path).name
        assert undated((a / name).read_bytes()) == undated((b / name).read_bytes())


@pytest.mark.skipif(sys.platform == "win32", reason="the lock of the other batch is flock's")
def test_local_without_the_program_shares_the_machine(wheel_only, tmp_path, monkeypatch, capfd):
    """Next to a batch with large decks a script on threads gets half of the runs, says so
    once, and tells the others its own; its files are gone at the end."""
    import fcntl
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("XDG_CACHE_HOME", str(tmp_path / "Library/Caches"))
    boot = Path("/proc/sys/kernel/random/boot_id")
    share = tmp_path / "Library/Caches/fastspice" / (
        "share-1" + (boot.read_text().strip() if boot.exists() else ""))
    n = max(8, 2 * (os.cpu_count() or 1))
    decks = [str(CORPUS[0])] * n
    want = fastspice.run_many(decks[:1], jobs=1)[0]
    seen = []

    def look(ev):
        for p in share.glob(f"{os.getpid()}-*.now"):
            try:
                seen.append(p.read_text().split())
            except FileNotFoundError:
                pass  # the batch ended before its last event was looked at

    # alone: every run it asked for
    fastspice.run_many(decks, hosts=f"local?jobs={n}", progress=look)
    assert "for now" not in capfd.readouterr().err
    assert seen and all(int(want) == n for want, _, _ in seen)
    assert max(int(runs) for _, runs, _ in seen) <= n
    assert not share.exists()
    share.mkdir()
    with open(share / "1-0.lock", "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        (share / "1-0.now").write_text(f"2 1000 {1000 * (200 << 20)}\n")
        rs = fastspice.run_many(decks, hosts=f"local?jobs={n}")
        err = capfd.readouterr().err
        assert err.count(f": {n // 2} of {n} runs for now, other batches there: 1") == 1
        assert sorted(p.name for p in share.iterdir()) == ["1-0.lock", "1-0.now"]
    for r in rs:
        same_result(want, r)


LONG_DECK = """* a run that ends only when it is stopped
V1 a 0 SIN(0 1 1meg)
R1 a b 1k
C1 b 0 1n
.tran 0 1000 0 1n
.end
"""


def test_local_without_the_program_stops(wheel_only, tmp_path):
    """The running decks of a stopped batch end at once, as with `jobs=`."""
    decks = []
    for k in range(3):
        decks.append(tmp_path / f"long{k}.net")
        decks[-1].write_text(LONG_DECK)
    t = time.monotonic()
    ev = threading.Event()
    threading.Timer(1.0, ev.set).start()
    rs = fastspice.run_many(decks, hosts="local?jobs=2", cancel=ev)
    assert [r.error for r in rs] == ["cancelled"] * 3

    def boom(e):
        raise RuntimeError("stop here")

    with pytest.raises(RuntimeError, match="stop here"):
        fastspice.run_many(decks, hosts="local?jobs=2", progress=boom)
    rs = fastspice.run_many(decks[:2], hosts="local?jobs=2", timeout=0.5)
    ref = fastspice.run_many(decks[:2], jobs=2, timeout=0.5)
    assert [(r.error, r.exit_code) for r in rs] == [(r.error, r.exit_code) for r in ref]
    # Ctrl-C
    code = ("import sys, fastspice\n"
            "try:\n    fastspice.run_many(sys.argv[1:], hosts='local?jobs=2')\n"
            "except KeyboardInterrupt:\n    print('interrupted')\n")
    p = subprocess.Popen([sys.executable, "-c", code, *map(str, decks)],
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    for ln in p.stderr:
        if ": 2 slot(s), speed " in ln:
            break
    time.sleep(0.3)
    p.send_signal(signal.SIGINT)
    assert p.communicate(timeout=30)[0] == "interrupted\n"
    assert time.monotonic() - t < 60


def test_local_without_the_program_refusals(wheel_only):
    for opt in ("qos=utility", "mem=100", "cache=/tmp/x"):
        with pytest.raises(ValueError, match=opt.split("=")[0] + "= needs exe="):
            fastspice.run_many(CORPUS[:1], hosts=f"local?{opt}")
