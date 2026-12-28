"""Shared helpers: the public decks and the `fastspice` CLI to compare against."""
from __future__ import annotations

import json
import os
import shutil
import subprocess
from pathlib import Path

import pytest

# before the first import of fastspice: no test reads or writes the model cache of the user
os.environ["FASTSPICE_MODEL_CACHE"] = "off"

# FS_REPO_ROOT / FS_BIN_EXE_fastspice: the relocatable-test convention of fs_spec::manifest_dir!
# and bin_exe! (test bundles run outside the checkout).
ROOT = Path(os.environ.get("FS_REPO_ROOT") or Path(__file__).resolve().parents[3])
DECKS = ROOT / "tests" / "decks"

# Public decks with .meas (unstepped, stepped, op, tstart, numdgt, AC).
CORPUS = sorted(DECKS.glob("analytic/*.net")) + sorted(DECKS.glob("meas/*.net"))

LONG_DECK = """* long RC sine run (GIL, timeout and cancellation tests)
V1 in 0 SINE(0 1 1k)
R1 in out 1k
C1 out 0 1u
.tran 0 20 0 1u
.end
"""


def cli_path():
    env = os.environ.get("FS_BIN_EXE_fastspice")
    if env:
        return Path(env)
    for prof in ("release", "debug"):
        for name in ("fastspice", "fastspice.exe"):
            p = ROOT / "target" / prof / name
            if p.exists():
                return p
    return None


@pytest.fixture(scope="session")
def cli():
    p = cli_path()
    if p is None or not p.exists():
        pytest.skip("fastspice CLI not built (cargo build --release -p fs-cli; FS_BIN_EXE_fastspice)")
    return p


def decode_log(data: bytes) -> str:
    if data.startswith(b"\xff\xfe"):
        data = data[2:]
    if len(data) > 1 and data[1] == 0:
        return data.decode("utf-16-le")
    return data.decode("latin-1")


def mask_log(text: str) -> str:
    """Drop the lines that depend on the wall clock."""
    out = []
    for line in text.split("\n"):
        s = line.strip()
        if s.startswith("Start Time:") or s.startswith("Total elapsed time:"):
            continue
        out.append(line)
    return "\n".join(out)


class CliRun:
    def __init__(self, deck: Path, proc: subprocess.CompletedProcess):
        self.deck = deck
        self.code = proc.returncode
        self.stderr = proc.stderr
        logp, statp, rawp = (deck.with_suffix(".log"), deck.with_suffix(".stats.json"),
                             deck.with_suffix(".raw"))
        self.log = decode_log(logp.read_bytes()) if logp.exists() else None
        self.stats = json.loads(statp.read_text()) if statp.exists() else None
        self.raw = rawp if rawp.exists() else None


def run_cli(cli: Path, deck: Path, tmp: Path, *args: str) -> CliRun:
    """`fastspice -b --stats` on a copy of the deck in `tmp` (outputs land there)."""
    tmp.mkdir(parents=True, exist_ok=True)
    copy = tmp / deck.name
    shutil.copy(deck, copy)
    proc = subprocess.run([str(cli), "-b", "--stats", *args, str(copy)], capture_output=True,
                          text=True, timeout=600)
    return CliRun(copy, proc)


@pytest.fixture
def g16_deck(tmp_path) -> Path:
    """A deck whose guard G16 fires on many points: newton_jump_counter_nofault.net with
    its A-device chain as behavioural sources and without the rescues that run before G16
    (fs_itlrej, fs_btrip) and the jump location (fs_bloc), as fs-cli's e2e_njump.rs builds it."""
    out = []
    for ln in (DECKS / "guards" / "newton_jump_counter_nofault.net").read_text().splitlines():
        if ln.startswith("A"):
            continue
        if ln.startswith(".tran"):
            out.append("Bq q 0 V=if(V(ct)>1.5,5,0)")
            prev = "q"
            for k in range(1, 9):
                out.append(f"Bs{k} s{k} 0 V=if(V({prev})>2.5,5,0)")
                prev = f"s{k}"
            out.append(f"Bk clkb 0 V=if(V({prev})>2.5,0,5)")
        if ln == ".end":
            out.append(".options fs_itlrej=0 fs_btrip=0 fs_bloc=0")
        out.append(ln)
    p = tmp_path / "g16.net"
    p.write_text("\n".join(out) + "\n")
    return p
