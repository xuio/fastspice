"""Search a loaded LC filter or a simplified synchronous buck using real SPICE runs."""
import argparse
import itertools
import json
import math
from pathlib import Path
import random
from tempfile import TemporaryDirectory

import fastspice


def lowpass(r, l, c):
    return f"""* Loaded two-pole filter, resistance in ohms, L in mH, C in nF
V1 in 0 AC 1
R1 in a {r:.12g}
L1 a out {l:.12g}m Rser=0
C1 out 0 {c:.12g}n
Rload out 0 10k
.ac dec 40 100 100k
.meas AC passband FIND mag(V(out)) AT 1k
.meas AC stopband FIND mag(V(out)) AT 10k
.meas AC peak MAX mag(V(out))
.end
"""


def buck(ns, l, c):
    return f"""* Ideal synchronous switch node, 12 V to 5 V, 200 kHz, 5 ohm load
V1 sw 0 PULSE(0 12 0 2n 2n {ns}n 5u)
Rswitch sw a 80m
L1 a out {l}u Rser=40m
C1 out 0 {c}u Rser=20m
Rload out 0 5
.tran 0 3.01m 0 50n
.meas TRAN vavg AVG V(out) FROM 2.8m TO 3m
.meas TRAN ripple PP V(out) FROM 2.8m TO 3m
.meas TRAN pin AVG (-V(sw)*I(V1)) FROM 2.8m TO 3m
.meas TRAN pout AVG (V(out)*V(out)/5) FROM 2.8m TO 3m
.end
"""


def evaluate(mode, result):
    if not result.ok:
        return {"status": "declined" if result.exit_code == 3 else "error",
                "code": result.exit_code, "findings": result.decline_keys,
                "message": result.message}
    fields = ("vavg", "ripple", "pin", "pout") if mode == "buck" else ("passband", "stopband", "peak")
    m = {key: result.meas.get(key) for key in fields}
    if not all(isinstance(v, (float, int, complex)) and math.isfinite(v.real) and v.imag == 0
               for v in m.values()):
        return {"status": "error", "message": "Incomplete or invalid measurements"}
    m = {k: v.real for k, v in m.items()}
    if mode == "buck":
        if not 0 < m["pout"] <= m["pin"]:
            return {"status": "error", "message": "Check the power balance"}
        m["efficiency"] = m["pout"] / m["pin"]
        passed = abs(m["vavg"] - 5) <= .05 and m["ripple"] <= .05
        score = -m["efficiency"]
    else:
        passed = m["peak"] <= 1.05 and m["passband"] >= .90 and m["stopband"] <= .08
        score = m["stopband"]
    return {"status": "pass" if passed else "reject", "score": score, **m}


def simulate(folder, mode, candidates, jobs):
    paths = []
    for i, values in enumerate(candidates):
        path = folder / f"{mode}-{i:04d}.net"
        path.write_text((buck if mode == "buck" else lowpass)(*values))
        paths.append(path)
    results = fastspice.run_many(paths, jobs=jobs, timeout=30, notices="summary")
    if len(results) != len(paths):
        raise RuntimeError("Incomplete simulation batch")
    keys = ("pulse_ns", "L_uH", "C_uF") if mode == "buck" else ("R_ohm", "L_mH", "C_nF")
    return [{"deck": p.name, **dict(zip(keys, values)), **evaluate(mode, r)}
            for values, p, r in zip(candidates, paths, results)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["filter", "buck"])
    parser.add_argument("output", type=Path, help="New directory for the winning deck and results")
    parser.add_argument("--jobs", type=int, default=2)
    args = parser.parse_args()
    if args.jobs < 1:
        parser.error("--jobs must be positive")
    args.output.mkdir(parents=True, exist_ok=False)
    if args.mode == "filter":
        designs = list(itertools.product([68, 100, 150, 220, 330, 470, 680, 1000],
                                         [1, 2.2, 4.7, 10, 22], [47, 68, 100, 150, 220, 330, 470, 680, 1000]))
    else:
        designs = list(itertools.product(range(2110, 2161, 10), [22, 47, 68], [10, 22, 47]))
    summary = {"mode": args.mode, "fastspice": fastspice.__version__, "jobs": args.jobs}
    with TemporaryDirectory() as work:
        folder = Path(work)
        rows = simulate(folder, args.mode, designs, args.jobs)
        accepted = [r for r in rows if r["status"] == "pass"]
        summary.update(candidates=len(rows), passed=len(accepted))
        if accepted:
            winner = min(accepted, key=lambda x: x["score"])
            path = folder / winner["deck"]
            check = evaluate(args.mode, fastspice.run(path, timeout=30))
            if check["status"] != "pass" or check["score"] != winner["score"]:
                raise RuntimeError("Winner failed independent rerun")
            (args.output / "best.net").write_bytes(path.read_bytes())
            summary["best"] = winner
            if args.mode == "filter":
                rng = random.Random(42)
                nominal = (winner["R_ohm"], winner["L_mH"], winner["C_nF"])
                trials = [[x * (1 + rng.uniform(-t, t)) for x, t in zip(nominal, (.01, .1, .05))]
                          for _ in range(256)]
                samples = simulate(folder, "tolerance", trials, args.jobs)
                rows.extend(samples)
                summary["tolerance"] = {"seed": 42, "samples": len(samples),
                                        "passed": sum(r["status"] == "pass" for r in samples)}
        summary["errors"] = sum(r["status"] in ("error", "declined") for r in rows)
    (args.output / "results.jsonl").write_text("".join(json.dumps(r, allow_nan=False) + "\n" for r in rows))
    report = json.dumps(summary, indent=2, allow_nan=False)
    (args.output / "summary.json").write_text(report + "\n")
    print(report)
    return 1 if summary["errors"] else 0 if accepted else 2


if __name__ == "__main__":
    raise SystemExit(main())
