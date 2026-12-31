"""Preflight files or a directory of LTspice netlists and schematics. No transient solve or output files."""
import argparse
import json
from pathlib import Path
import sys
import fastspice

INPUT_SUFFIXES = (".net", ".cir", ".asc")


def check(path):
    item = {"deck": str(path), "version": fastspice.__version__}
    if path.suffix.lower() not in INPUT_SUFFIXES:
        return dict(item, status="error", hint="Expected a .net, .cir or .asc file")
    try:
        p = fastspice.plan(path)
    except (OSError, ValueError, fastspice.FastspiceError) as error:
        return dict(item, status="error", hint=str(error))
    status = "ready" if p.ok else "declined"
    if any(d["severity"] == "error" for d in p.declines):
        status = "error"
    return dict(item, status=status, points=len(p.points), warnings=p.warnings,
                findings=p.declines, keys=p.decline_keys)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inputs", nargs="+", type=Path)
    args = parser.parse_args()
    files = []
    for path in args.inputs:
        if path.is_dir():
            files.extend(sorted(f for f in path.iterdir()
                                if f.is_file() and f.suffix.lower() in INPUT_SUFFIXES))
        else:
            files.append(path)
    if not files:
        parser.error("No .net, .cir or .asc files")
    statuses = set()
    for path in files:
        item = check(path)
        print(json.dumps(item, allow_nan=False))
        statuses.add(item["status"])
    return 1 if "error" in statuses else 3 if "declined" in statuses else 0


if __name__ == "__main__":
    sys.exit(main())
