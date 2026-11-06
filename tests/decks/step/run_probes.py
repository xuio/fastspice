#!/usr/bin/env python3
"""Step-control probes: LTspice's accepted time points vs fastspice's.

    # LTspice fixtures (on the host with LTspice; at most 2 LTspice processes)
    python3 tests/decks/step/run_probes.py lt [DECK.net ...]
    # fastspice against the fixtures
    python3 tests/decks/step/run_probes.py cmp --cli target/release/fastspice [DECK.net ...]

`cmp` prints per deck the point ratio and "near": the fraction of LTspice's points with one of
ours within 1e-3 of the local LTspice step (point positions).

Fixture `tests/fixtures/ltspice/step/<deck>.json`: the log lines (no host noise), the number of
saved points and every saved time (all points: `plotwinsize=0`). Decks outside this directory
(e.g. `tests/decks/guards/doubler.net`) are stored under their stem too. Our own decks only.
"""
from __future__ import annotations

import json
import re
import shutil
import struct
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

LTSPICE = "/Applications/LTspice.app/Contents/MacOS/LTspice"
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
OUT = ROOT / "out/stepprobe"
FIX = ROOT / "tests/fixtures/ltspice/step"
NOISE = re.compile(r"^(Circuit:|Date:|Total elapsed time|Files loaded|LTspice|Start Time|.*\.net$|.*\.raw$)")


def read_times(path: Path) -> list[float]:
    data = path.read_bytes()
    marker = "Binary:\n".encode("utf-16-le")
    end = data.find(marker)
    enc = "utf-16-le"
    if end < 0:
        marker = b"Binary:\n"
        end = data.find(marker)
        enc = "latin-1"
    header = data[:end].decode(enc)
    flags = re.search(r"Flags:\s*(.*)", header).group(1).lower()
    npts = int(re.search(r"No\. Points:\s*(\d+)", header).group(1))
    nvars = int(re.search(r"No\. Variables:\s*(\d+)", header).group(1))
    body = data[end + len(marker):]
    size = 8 * nvars if "double" in flags else 8 + 4 * (nvars - 1)
    return [abs(struct.unpack_from("<d", body, k * size)[0]) for k in range(npts)]


def log_lines(path: Path) -> list[str]:
    if not path.exists():
        return []
    raw = path.read_bytes()
    text = raw.decode("utf-16-le", errors="replace") if raw[1:2] == b"\x00" else raw.decode("latin-1")
    return [ln.strip() for ln in text.replace("\r", "").split("\n")
            if ln.strip() and not NOISE.match(ln.strip()) and "/" not in ln]


def decks_from(args: list[str]) -> list[Path]:
    ds = [Path(a) for a in args] or sorted(HERE.glob("*.net"))
    return [d if d.is_absolute() else Path.cwd() / d for d in ds]


def run_lt(deck: Path) -> str:
    wd = OUT / "lt" / deck.stem
    shutil.rmtree(wd, ignore_errors=True)
    wd.mkdir(parents=True)
    shutil.copy(deck, wd / deck.name)
    p = subprocess.run([LTSPICE, "-b", deck.name], cwd=wd, capture_output=True, timeout=600)
    res = {"deck": deck.name, "returncode": p.returncode, "log": log_lines(wd / f"{deck.stem}.log")}
    raw = wd / f"{deck.stem}.raw"
    if raw.exists():
        ts = read_times(raw)
        res["points"] = len(ts)
        res["times"] = ts
    (FIX / f"{deck.stem}.json").write_text(json.dumps(res) + "\n")
    return f"{deck.stem}: rc={p.returncode} points={res.get('points')}"


def run_fs(cli: Path, deck: Path) -> tuple[str, list[float] | None, str]:
    wd = OUT / "fs" / deck.stem
    shutil.rmtree(wd, ignore_errors=True)
    wd.mkdir(parents=True)
    shutil.copy(deck, wd / deck.name)
    p = subprocess.run([str(cli), "-b", "--stats", deck.name], cwd=wd, capture_output=True,
                       timeout=600)
    raw = wd / f"{deck.stem}.raw"
    ts = read_times(raw) if raw.exists() else None
    return deck.stem, ts, p.stderr.decode(errors="replace")[-300:] if p.returncode else ""


def steps(ts: list[float]) -> list[float]:
    return [b - a for a, b in zip(ts, ts[1:])]


def near(lt: list[float], ts: list[float]) -> float:
    """Fraction of LTspice's points with one of ours within 1e-3 of the local LTspice step."""
    if len(lt) < 3 or not ts:
        return 0.0
    import bisect
    hit = 0
    for i, x in enumerate(lt):
        hl = [lt[j + 1] - lt[j] for j in (i - 1, i) if 0 <= j < len(lt) - 1]
        tol = 1e-3 * min(hl)
        k = bisect.bisect_left(ts, x)
        d = min(abs(ts[j] - x) for j in (k - 1, k) if 0 <= j < len(ts))
        hit += d <= tol
    return hit / len(lt)


def summary(ts: list[float]) -> str:
    h = steps(ts)
    if not h:
        return f"n={len(ts)}"
    first = " ".join(f"{x:.4g}" for x in h[:5])
    return f"n={len(ts):6d} hmax={max(h):.6g} hmin={min(h):.4g} first=[{first}]"


def main() -> int:
    if len(sys.argv) < 2 or sys.argv[1] not in ("lt", "cmp"):
        print(__doc__)
        return 2
    FIX.mkdir(parents=True, exist_ok=True)
    if sys.argv[1] == "lt":
        with ThreadPoolExecutor(2) as ex:
            for line in ex.map(run_lt, decks_from(sys.argv[2:])):
                print(line, flush=True)
        return 0
    args = sys.argv[2:]
    cli = ROOT / "target/release/fastspice"
    if args[:1] == ["--cli"]:
        cli, args = Path(args[1]).resolve(), args[2:]
    decks = decks_from(args)
    with ThreadPoolExecutor(2) as ex:
        res = list(ex.map(lambda d: run_fs(cli, d), decks))
    tot_lt = tot_fs = 0
    rows = []
    for (name, ts, err), deck in zip(res, decks):
        fx = FIX / f"{name}.json"
        lt = json.loads(fx.read_text()).get("times") if fx.exists() else None
        print(f"== {name}")
        print(f"   lt {summary(lt) if lt else '-'}")
        print(f"   fs {summary(ts) if ts else '- ' + err}")
        if lt and ts:
            tot_lt += len(lt)
            tot_fs += len(ts)
            same = sum(1 for a, b in zip(lt, ts) if a == b)
            k = next((i for i, (a, b) in enumerate(zip(lt, ts)) if a != b), min(len(lt), len(ts)))
            print(f"   ratio fs/lt {len(ts) / len(lt):.3f}; identical prefix {k}; same index+time {same}; "
                  f"near {near(lt, ts):.3f}")
            rows.append((name, len(lt), len(ts), len(ts) / len(lt), near(lt, ts)))
    print(f"total lt {tot_lt} fs {tot_fs}")
    print("\n| deck | LTspice points | ours | ratio | near |\n|---|---|---|---|---|")
    for r in rows:
        print(f"| {r[0]} | {r[1]} | {r[2]} | {r[3]:.3f} | {r[4]:.3f} |")
    return 0


if __name__ == "__main__":
    sys.exit(main())
