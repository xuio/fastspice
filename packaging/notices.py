"""Generate binary redistribution notices from the locked public workspace and Cargo cache."""

import json
import subprocess
from pathlib import Path

root = Path(__file__).resolve().parents[1]
metadata = json.loads(
    subprocess.check_output(
        ["cargo", "metadata", "--locked", "--offline", "--format-version=1"], cwd=root
    )
)
packages = [pkg for pkg in metadata["packages"] if pkg["source"]]
parts = [(root / "LICENSE").read_text(), (root / "THIRD_PARTY.md").read_text()]
for name in ("mos1", "mos23", "jfet", "bjt", "vdmos", "bsim3", "bsim4"):
    path = root / "crates/fs-dev/src" / name
    source = path / ("NOTICE.txt" if name == "bsim4" else "mod.rs")
    header = []
    for line in source.read_text().splitlines():
        if line.strip() and not line.startswith("//"):
            break
        header.append(line.removeprefix("//").removeprefix("!"))
    if "Copyright" not in "\n".join(header):
        raise SystemExit(f"Missing device notice for {name}")
    parts.append(name + "\n" + "\n".join(header))

texts = {}
for pkg in packages:
    directory = Path(pkg["manifest_path"]).parent
    for file in sorted(directory.iterdir()):
        if file.is_file() and file.name.lower().startswith(
            ("license", "notice", "copyright")
        ):
            texts.setdefault(file.read_text(), []).append(
                f"{pkg['name']} {pkg['version']} ({file.name})"
            )
for body, owners in texts.items():
    parts.append(", ".join(owners) + "\n\n" + body)
output = root / "out/THIRD_PARTY_LICENSES.txt"
output.parent.mkdir(exist_ok=True)
output.write_text("\n\n".join(parts))
