"""run_many(hosts=...): the multi-host batch (fs-cli dist) through `local` worker hosts of the
CLI of this build gives the local run's results."""
from __future__ import annotations

import threading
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
