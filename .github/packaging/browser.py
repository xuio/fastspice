"""Stage the scoped npm package from a verified GitHub release. Python 3.12+."""
import hashlib
import json
from pathlib import Path
import shutil
import sys
import tarfile

root = Path(__file__).resolve().parents[2]
archive = Path(sys.argv[1]).resolve()
digest, name = Path(str(archive) + ".sha256").read_text().split()
if name != archive.name or hashlib.sha256(archive.read_bytes()).hexdigest() != digest:
    raise SystemExit("Release checksum mismatch")
stage = archive.parent / "npm"
stage.mkdir()
with tarfile.open(archive) as packed:
    packed.extractall(stage, filter="data")
stage /= "package"
meta = stage / "package.json"
pkg = json.loads(meta.read_text())
if pkg["name"] != "fastspice" or archive.name != f"fastspice-{pkg['version']}.tgz":
    raise SystemExit("Unexpected package identity")
pkg["name"] = "@fastspice/browser"
pkg.pop("scripts", None)
pkg.pop("devDependencies", None)
meta.write_text(json.dumps(pkg, indent=2) + "\n")
shutil.copyfile(root / "LICENSE", stage / "LICENSE")
guide = stage / "README.md"
text = (root / "web/packages/fastspice/README.md").read_text()
start = text.index("npm install ")
end = text.index("\n", start)
text = text[:start] + "npm install @fastspice/browser" + text[end:]
guide.write_text(text.replace('"fastspice"', '"@fastspice/browser"'))
print(stage)
