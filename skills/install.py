"""Install the FastSpice skill from a checkout. Does not install executable code."""
import argparse
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
target = parser.add_mutually_exclusive_group(required=True)
target.add_argument("--project", type=Path, help="Existing project directory")
target.add_argument("--client", choices=["codex", "claude"])
args = parser.parse_args()
root = args.project or Path.home()
if not root.is_dir():
    parser.error("Choose an existing project directory")
dest = root / (".claude" if args.client == "claude" else ".agents") / "skills/fastspice/SKILL.md"
data = (Path(__file__).parent / "fastspice/SKILL.md").read_bytes()
dest.parent.mkdir(parents=True, exist_ok=True)
try:
    with dest.open("xb") as file:
        file.write(data)
except FileExistsError:
    parser.error(f"Existing file left unchanged at {dest}")
print(dest)
