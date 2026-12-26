"""Stage the CLI and its internal Rust dependencies for crates.io without changing the workspace.

Run with Python 3.11+ and tomlkit. Only package the public source checkout.
"""

import hashlib
import shutil
import subprocess
from pathlib import Path

import tomlkit

root = Path(__file__).resolve().parents[1]
stage = root / "out" / "crates-io"
stage.mkdir(parents=True, exist_ok=False)
manifest = tomlkit.parse((root / "Cargo.toml").read_text())
workspace = manifest["workspace"]
deps = workspace["dependencies"]
deps["fs-cli"] = {"path": "crates/fs-cli"}
version = workspace["package"]["version"]
workspace["package"]["publish"] = ["crates-io"]
repo = "https://github.com/xuio/fastspice"
order = []


def stage_package(name):
    if name in order:
        return
    src = root / deps[name]["path"]
    dest = stage / deps[name]["path"]
    data = tomlkit.parse((src / "Cargo.toml").read_text())
    for dep in data.get("dependencies", {}):
        if dep in deps and "path" in deps[dep]:
            stage_package(dep)
    order.append(name)
    package = (
        "fastspice" if name == "fs-cli" else "fastspice-" + name.removeprefix("fs-")
    )
    deps[name].update({"package": package, "version": "=" + version})
    data["package"].update({"name": package, "repository": repo, "autobins": False})
    data["package"]["version"] = version
    data.setdefault("lib", {})["name"] = name.replace("-", "_")
    data.pop("dev-dependencies", None)
    if name == "fs-cli":
        data["package"]["description"] = (
            "High-performance LTspice-compatible circuit simulator for parallel batch runs"
        )
        data["package"]["keywords"] = [
            "ltspice",
            "spice",
            "simulation",
            "electronics",
            "eda",
        ]
    else:
        data.pop("bin", None)
    dest.mkdir(parents=True)
    for folder in ("src", "vams"):
        if (src / folder).exists():
            shutil.copytree(src / folder, dest / folder)
    if (src / "build.rs").exists():
        shutil.copy2(src / "build.rs", dest)
    for file in ("LICENSE", "THIRD_PARTY.md"):
        shutil.copy2(root / file, dest)
    (dest / "Cargo.toml").write_text(tomlkit.dumps(data))
    (dest / "README.md").write_text(
        f"# {package}\n\n{data['package']['description']}.\n\n"
        f"[FastSpice documentation and benchmarks]({repo}) · [Playground](https://xuio.github.io/fastspice/)\n\n"
        'On x86-64, set `RUSTFLAGS="-C target-cpu=x86-64-v3"` when building (AVX2 and FMA required).\n'
    )


stage_package("fs-cli")
workspace["members"] = [deps[k]["path"] for k in order]
for dep in list(deps):
    if dep.startswith("fs-") and dep not in order:
        del deps[dep]
(stage / "Cargo.toml").write_text(tomlkit.dumps(manifest))
shutil.copytree(root / ".cargo", stage / ".cargo")
shutil.copy2(root / "Cargo.lock", stage)
# Resolve from the original lock, keeping compatible third-party versions.
subprocess.run(
    ["cargo", "metadata", "--offline", "--format-version=1"],
    cwd=stage,
    stdout=subprocess.DEVNULL,
    check=True,
)
(stage / "publish-order.txt").write_text(
    "".join(deps[k]["package"] + "\n" for k in order)
)
# Published dependencies do not share a source tree. Give this exact staged,
# version-locked distribution a distinct identity for the worker handshake.
identity = hashlib.sha256()
for path in sorted(stage.rglob("*")):
    if path.is_file() and path.name not in ("README.md", "LICENSE", "THIRD_PARTY.md"):
        identity.update(path.relative_to(stage).as_posix().encode() + b"\0")
        identity.update(hashlib.sha256(path.read_bytes()).digest())
commit = subprocess.check_output(
    ["git", "rev-parse", "--short=12", "HEAD"], cwd=root, text=True
).strip()
(stage / "crates/fs-cli/build.rs").write_text(
    "fn main() {\n"
    f'    println!("cargo:rustc-env=FASTSPICE_SRC_HASH={identity.hexdigest()[:32]}");\n'
    f'    println!("cargo:rustc-env=FASTSPICE_GIT_COMMIT={commit}");\n'
    "}\n"
)
print(stage)
