"""Check the published analytical fixtures without changing the source netlists."""
import argparse
import json
import math
from pathlib import Path
import tempfile

import fastspice


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--default-boost-step", action="store_true",
                        help="Test the known default-timestep discrepancy instead of the bounded run")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2] / "tests/decks/analytic"
    cases = sorted(root.glob("*.expect.json"))
    if not cases:
        raise SystemExit("No analytical fixtures found")
    failed = total = 0
    print("FastSpice", fastspice.__version__)
    with tempfile.TemporaryDirectory() as work:
        for case in cases:
            spec = json.loads(case.read_text())
            deck = root / spec["deck"]
            if deck.name == "boost_sync.net" and not args.default_boost_step:
                source = deck.read_text()
                if source.count(".tran 0 20m\n") != 1:
                    raise SystemExit("Check boost_sync.net timestep before applying the 100 ns bound")
                deck = Path(work) / deck.name
                deck.write_text(source.replace(".tran 0 20m\n", ".tran 0 20m 0 100n\n"))
                print("boost_sync.net uses a 100 ns maximum timestep")
            result = fastspice.run(deck, timeout=60)
            for check in spec["checks"]:
                total += 1
                key = check["meas"]
                value = result.meas.get(key)
                expected = check["expect"]
                bound = check["atol"] + check["rtol"] * abs(expected)
                ok = isinstance(value, (int, float)) and math.isfinite(value) and abs(value-expected) <= bound
                failed += not ok
                print("PASS" if ok else "FAIL", deck.name, key, value, "reference", expected, "±", bound)
    print(f"{len(cases)} circuits, {total-failed}/{total} measurements in tolerance")
    return int(failed != 0)


if __name__ == "__main__":
    raise SystemExit(main())
