#!/usr/bin/env python3
"""Run the device probe decks in LTspice (on the build host) and write JSON fixtures.

    FS_REMOTE_DIR=<dir> <remote runner> \
        'python3 tests/decks/devprobe/run_probes.py'
    FS_REMOTE_DIR=... <remote runner> --pull tests/fixtures/ltspice/devprobe

Pure Python (no numpy). Each deck runs in out/devprobe/<name>/; the fixture
tests/fixtures/ltspice/devprobe/<name>.json holds the raw columns (transient rows thinned to at
most MAX_ROWS, DC/OP rows complete) and the log lines without host/date noise. The decks are our
own, so their LTspice outputs are publishable.
"""
from __future__ import annotations

import json
import os
import re
import shutil
import struct
import subprocess
import sys
from pathlib import Path

LTSPICE = "/Applications/LTspice.app/Contents/MacOS/LTspice"
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
OUT = ROOT / "out/devprobe"
FIX = ROOT / "tests/fixtures/ltspice/devprobe"
MAX_ROWS = 600


def read_raw(path: Path) -> dict:
    data = path.read_bytes()
    marker = "Binary:\n".encode("utf-16-le")
    end = data.find(marker)
    if end < 0:
        marker = "Values:\n".encode("utf-16-le")
        end = data.find(marker)
        raise ValueError(f"{path}: ASCII raw files are not supported")
    header = data[:end].decode("utf-16-le")
    flags = re.search(r"Flags:\s*(.*)", header).group(1).lower()
    npts = int(re.search(r"No\. Points:\s*(\d+)", header).group(1))
    nvars = int(re.search(r"No\. Variables:\s*(\d+)", header).group(1))
    names = re.findall(r"^\s*\d+\s+(\S+)\s+\S+", header.split("Variables:")[-1], re.M)[:nvars]
    plot = re.search(r"Plotname:\s*(.*)", header).group(1).strip()
    body = data[end + len(marker):]
    rows = []
    if "complex" in flags:
        # AC: every variable (the frequency axis too) is a (re, im) pair of doubles; rows hold
        # [re, im] pairs
        size = 16 * nvars
        for k in range(npts):
            v = struct.unpack_from("<" + "d" * (2 * nvars), body, k * size)
            rows.append([[v[2 * j], v[2 * j + 1]] for j in range(nvars)])
        return {"plot": plot, "flags": flags, "names": [n.lower() for n in names], "rows": rows}
    if "double" in flags:
        fmt = "<" + "d" * nvars
        size = 8 * nvars
    else:
        fmt = "<d" + "f" * (nvars - 1)
        size = 8 + 4 * (nvars - 1)
    for k in range(npts):
        r = list(struct.unpack_from(fmt, body, k * size))
        if plot.lower().startswith("transient"):
            r[0] = abs(r[0])
        rows.append(r)
    return {"plot": plot, "flags": flags, "names": [n.lower() for n in names], "rows": rows}


NOISE = re.compile(r"^(Circuit:|Date:|Total elapsed time|Files loaded|LTspice|Start Time|.*\.net$|.*\.raw$)")


def log_lines(path: Path) -> list[str]:
    if not path.exists():
        return []
    raw = path.read_bytes()
    try:
        text = raw.decode("utf-16-le") if raw[1:2] == b"\x00" else raw.decode("latin-1")
    except UnicodeDecodeError:
        text = raw.decode("latin-1")
    out = []
    for line in text.replace("\r", "").split("\n"):
        line = line.strip()
        if line and not NOISE.match(line) and "/" not in line:
            out.append(line)
    return out


def run(deck: Path) -> dict:
    name = deck.stem
    wd = OUT / name
    shutil.rmtree(wd, ignore_errors=True)
    wd.mkdir(parents=True)
    shutil.copy(deck, wd / deck.name)
    # FS_PROBE_TIMEOUT (seconds per deck, default 600): a deck that hangs LTspice is reported
    # and skipped (no fixture), the others still run (one hung deck ate a whole job)
    proc = subprocess.run([LTSPICE, "-b", deck.name], cwd=wd, capture_output=True,
                          timeout=float(os.environ.get("FS_PROBE_TIMEOUT", "600")))
    res = {"deck": deck.name, "returncode": proc.returncode, "log": log_lines(wd / f"{name}.log")}
    raw = wd / f"{name}.raw"
    if raw.exists():
        r = read_raw(raw)
        rows = r["rows"]
        if r["plot"].lower().startswith("transient") and len(rows) > MAX_ROWS:
            # keep (k-1, k, k+1) triples so tests can apply LTspice's modified-trap smoothing
            # (the raw holds smoothed values) to the middle row
            step = 3 * ((len(rows) + MAX_ROWS - 1) // MAX_ROWS)
            rows = [rows[j] for k in range(1, len(rows) - 1, step) for j in (k - 1, k, k + 1)]
            res["thinned_from"] = len(r["rows"])
            res["triples"] = True
        res.update(plot=r["plot"], flags=r["flags"], names=r["names"], rows=rows)
    return res


def main() -> int:
    decks = [Path(a) for a in sys.argv[1:]] or sorted(HERE.glob("*.net"))
    FIX.mkdir(parents=True, exist_ok=True)
    hung = 0
    for d in decks:
        d = d if d.is_absolute() else (Path.cwd() / d)
        try:
            res = run(d)
        except subprocess.TimeoutExpired:
            print(f"{d.stem}: TIMEOUT (LTspice hung, no fixture written)")
            hung += 1
            continue
        (FIX / f"{d.stem}.json").write_text(json.dumps(res, indent=0) + "\n")
        print(f"{d.stem}: rc={res['returncode']} rows={len(res.get('rows', []))} "
              f"flags={res.get('flags')} log={res['log'][:3]}")
    return 3 if hung else 0


if __name__ == "__main__":
    sys.exit(main())
