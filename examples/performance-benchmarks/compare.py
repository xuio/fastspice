"""Time both batch CLIs on the three public long transients, retaining every measurement."""

import argparse
import hashlib
import json
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

DECKS = Path(__file__).resolve().parents[2] / "tests/decks/bench/tierl"


def run(engine, executable, source):
    # Both programs write their results next to the input. Isolate each trial.
    with tempfile.TemporaryDirectory() as work:
        deck = Path(work) / source.name
        data = source.read_bytes()
        if source.name == "tl_classab_bjt.net":
            # The original deck requests ita_rms but omits its current from .save.
            data = data.replace(b".save V(vp)", b".save I(VTA) V(vp)")
        deck.write_bytes(data)
        start = time.perf_counter()
        subprocess.run(
            [executable, "-b", deck.name], cwd=work, check=True, stdout=sys.stderr
        )
        elapsed = time.perf_counter() - start
        raw_size = deck.with_suffix(".raw").stat().st_size
        log = deck.with_suffix(".log").read_bytes()
        text = log.decode("utf-16-le" if b"\x00" in log else "utf-8-sig").lstrip(
            "\ufeff"
        )
        threads = re.search(r"Maximum thread count: (\d+)", text)
        if not raw_size or not threads or threads[1] != "1":
            raise ValueError(f"{engine}: expected waveform output and one thread")
        measurements = {}
        for name in re.findall(rb"(?im)^\.meas tran (\w+)", data):
            key = name.decode()
            result = re.search(rf"(?im)^{key}(?::[^=\n]*)?=([-+.e0-9]+)", text)
            if not result:
                raise ValueError(f"{engine}: missing {key} in {source.name}")
            measurements[key] = float(result[1])
        if not measurements:
            raise ValueError("No measurements")
        return {
            "engine": engine,
            "version": text.splitlines()[0],
            "deck": deck.name,
            "sha256": hashlib.sha256(data).hexdigest(),
            "seconds": elapsed,
            "raw_bytes": raw_size,
            "measurements": measurements,
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fastspice", default="fastspice")
    parser.add_argument("--ltspice", default="LTspice")
    parser.add_argument("--repeat", type=int, default=3)
    args = parser.parse_args()
    if args.repeat < 1:
        parser.error("--repeat must be positive")
    executables = {}
    for key in ("fastspice", "ltspice"):
        found = shutil.which(getattr(args, key))
        if not found:
            parser.error(f"pass --{key} with the path to the executable")
        executables[key] = str(Path(found).resolve())

    for deck in sorted(DECKS.glob("tl_*.net")):
        times = {key: [] for key in executables}
        for i in range(args.repeat):
            order = list(executables)
            if i % 2:
                order.reverse()
            for key in order:
                row = run(key, executables[key], deck)
                times[key].append(row["seconds"])
                print(json.dumps({"trial": i + 1, **row}, allow_nan=False), flush=True)
        fast, lt = (statistics.median(times[key]) for key in ("fastspice", "ltspice"))
        print(
            f"{deck.name}   FastSpice {fast:.2f} s   LTspice {lt:.2f} s   {lt / fast:.2f}×",
            file=sys.stderr,
        )


if __name__ == "__main__":
    main()
