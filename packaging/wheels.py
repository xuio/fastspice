"""Add public package metadata and notices to verified release wheels. Keep native code intact."""

import argparse
import subprocess
import sys
import tomllib
from pathlib import Path
from tempfile import TemporaryDirectory

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("wheels", nargs="+", type=Path)
args = parser.parse_args()
root = Path(__file__).resolve().parents[1]
dest = root / "out/pypi"
dest.mkdir(parents=True, exist_ok=True)
project = tomllib.loads((root / "crates/fs-py/pyproject.toml").read_text())["project"]
version = tomllib.loads((root / "crates/fs-py/Cargo.toml").read_text())["package"][
    "version"
]
for wheel in args.wheels:
    with TemporaryDirectory() as work:
        subprocess.run(
            [sys.executable, "-m", "wheel", "unpack", "-d", work, wheel], check=True
        )
        package = Path(work) / f"fastspice-{version}"
        info = package / f"fastspice-{version}.dist-info"
        metadata = info / "METADATA"
        header, body = metadata.read_text().split("\n\n", 1)
        fields = [
            line
            for line in header.splitlines()
            if not line.startswith(("Summary:", "Project-URL:", "Keywords:"))
        ]
        fields.append("Summary: " + project["description"])
        fields.append("Keywords: " + ",".join(project["keywords"]))
        for label, url in project["urls"].items():
            fields.append(f"Project-URL: {label}, {url}")
        (info / "licenses").mkdir(exist_ok=True)
        notice = "THIRD_PARTY_LICENSES.txt"
        (info / "licenses" / notice).write_bytes((root / "out" / notice).read_bytes())
        fields.append("License-File: " + notice)
        metadata.write_text("\n".join(fields) + "\n\n" + body)
        subprocess.run(
            [sys.executable, "-m", "wheel", "pack", "-d", dest, package], check=True
        )
