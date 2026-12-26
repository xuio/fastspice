"""Measure throughput and sampled local RSS. No remote workers unless --hosts is supplied."""

import argparse
import json
import math
import platform
import threading
import time
from pathlib import Path
from tempfile import TemporaryDirectory

import fastspice
import psutil


def positive(value):
    n = int(value)
    if n < 1:
        raise argparse.ArgumentTypeError("expected a positive integer")
    return n


def measure(paths, workers):
    # Include the coordinator and local worker processes, excluding remote memory.
    process = psutil.Process()
    stop = threading.Event()
    peak = process.memory_info().rss

    def sample():
        nonlocal peak
        while not stop.is_set():
            rss = process.memory_info().rss
            for child in process.children(recursive=True):
                try:
                    rss += child.memory_info().rss
                except (psutil.NoSuchProcess, psutil.AccessDenied):
                    pass
            peak = max(peak, rss)
            stop.wait(0.01)

    sampler = threading.Thread(target=sample)
    sampler.start()
    try:
        start = time.perf_counter()
        if len(paths) == 1 and "jobs" in workers:
            results = [fastspice.run(paths[0], raise_on_error=False)]
        else:
            results = fastspice.run_many(paths, **workers)
        elapsed = time.perf_counter() - start
    finally:
        stop.set()
        sampler.join()
    if len(results) != len(paths):
        raise RuntimeError("Incomplete batch")
    ok = declined = 0
    for i, result in enumerate(results):
        # The input edge takes 1 ns. Allow 100 µV for rise time and interpolation.
        expected = 1 - math.exp(-100e-6 / ((1000 + i / 10) * 100e-9))
        if result.exit_code == 3:
            declined += 1
        elif result.ok and math.isclose(
            result.meas.get("vout", math.nan), expected, abs_tol=1e-4
        ):
            ok += 1
    return {
        "count": len(paths),
        "seconds": elapsed,
        "verified_per_second": ok / elapsed,
        "local_peak_rss_mib": peak / 2**20,
        "verified": ok,
        "declined": declined,
        "failed": len(paths) - ok - declined,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--counts", nargs="+", type=positive, default=[1, 1000, 10000])
    parser.add_argument("--jobs", nargs="+", type=positive, default=[1, 2, 4, 8, 16])
    parser.add_argument("--repeat", type=positive, default=3)
    parser.add_argument("--hosts", help="Additional comma-separated FastSpice workers")
    args = parser.parse_args()
    template = (
        Path(__file__).resolve().parents[1] / "batch-simulation/nominal.net"
    ).read_text()
    metadata = {
        "fastspice": fastspice.__version__,
        "platform": platform.platform(),
        "cpu": platform.processor(),
        "logical_cpus": psutil.cpu_count(),
        "python": platform.python_version(),
        "workload": "rc-step-v1",
    }
    failed = False
    with TemporaryDirectory() as work:
        paths = []
        for i in range(max(args.counts)):
            path = Path(work) / f"rc{i}.net"
            path.write_text(
                template.replace("R1 in out 1k", f"R1 in out {1000 + i / 10}")
            )
            paths.append(path)
        fastspice.run(paths[0])  # warm up the local engine
        for n in args.counts:
            configurations = (
                [("run", {})]
                if n == 1
                else [("run_many", {"jobs": j}) for j in args.jobs]
            )
            if args.hosts:
                configurations.append(("distributed", {"hosts": args.hosts.split(",")}))
            for mode, options in configurations:
                for trial in range(1, args.repeat + 1):
                    result = measure(paths[:n], options)
                    failed |= result["verified"] != n
                    print(
                        json.dumps(
                            dict(
                                metadata,
                                mode=mode,
                                trial=trial,
                                jobs=options.get("jobs"),
                                **result,
                            )
                        ),
                        flush=True,
                    )
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
