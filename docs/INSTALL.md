# Install FastSpice

For a first simulation, open a [working circuit](https://xuio.github.io/fastspice/gallery/).
The browser runs the simulation locally. For automated runs, choose the CLI or Python.
The Python package and CLI install separately.

| Environment | Recommended route |
| :--- | :--- |
| macOS on Apple silicon | [Homebrew](#homebrew) or [standalone CLI](#standalone-cli) |
| Ubuntu, Debian, Fedora, Arch, WSL2 or a Linux compute node | [Standalone CLI](#standalone-cli) for x86-64-v3 or arm64 |
| Windows x64 or arm64 | [Scoop or portable ZIP](#windows) |
| Notebooks, optimizers and Python agents | [PyPI](#python) |
| CI or a build container | [GitHub Action](#continuous-integration) or [Docker](#docker) |
| Nix, Rust or a custom build | [Build from source](#build-from-source) |
| Browser application | [JavaScript and TypeScript](#javascript-and-typescript) |

Native x86-64 builds require x86-64-v3, including AVX2 and FMA. Use the
[playground](https://xuio.github.io/fastspice/) on machines without a supported native build.

## Homebrew

Install from the [FastSpice tap](https://github.com/xuio/homebrew-tap) on Apple silicon
or Linux. Homebrew also installs Bash and Zsh completions.

```sh
brew install xuio/tap/fastspice
fastspice --version
```

## Standalone CLI

Use this on Linux or Apple silicon when you have no administrator access.
The [installer](../.github/packaging/install.sh) detects your architecture,
downloads the v1.3.0 release and verifies its SHA-256 digest before extraction.
It runs the executable's version check before replacing an existing binary.
It leaves shell startup files unchanged.

```sh
curl -fsSLo install-fastspice.sh https://raw.githubusercontent.com/xuio/fastspice/v1.3.0/.github/packaging/install.sh
sh install-fastspice.sh
export PATH="$HOME/.local/bin:$PATH"
fastspice --version
```

The installer uses `sh`, `curl`, `tar`, `mktemp` and either `sha256sum` or `shasum`.
For a project-specific binary, run `FASTSPICE_BIN_DIR="$PWD/bin" sh install-fastspice.sh`.
Use the absolute binary path in jobs that start with a clean environment. To uninstall,
remove `fastspice` and any `fastspice-ami` or `fastspice-ami.exe` helpers the installer placed there.

For an offline host, download the matching archive and [SHA256SUMS](https://github.com/xuio/fastspice/releases/download/v1.3.0/SHA256SUMS)
on a connected machine. Compare the archive digest before extracting it. Linux builds
are statically linked. Copy the executable and bundled notices to the host. On Linux x64 and
Apple silicon, keep the other programs of the archive (`fastspice-ami`, `fastspice-ami.exe`) beside
`fastspice` for IBIS-AMI models.

| System | v1.3.0 archive |
| :--- | :--- |
| Linux x86-64-v3 | [x86_64 Linux tar.gz](https://github.com/xuio/fastspice/releases/download/v1.3.0/fastspice-1.3.0-x86_64-unknown-linux-musl.tar.gz) |
| Linux arm64 | [aarch64 Linux tar.gz](https://github.com/xuio/fastspice/releases/download/v1.3.0/fastspice-1.3.0-aarch64-unknown-linux-musl.tar.gz) |
| macOS Apple silicon | [aarch64 macOS tar.gz](https://github.com/xuio/fastspice/releases/download/v1.3.0/fastspice-1.3.0-aarch64-apple-darwin.tar.gz) |

## Windows

In PowerShell with Scoop installed, add the [FastSpice bucket](https://github.com/xuio/scoop-bucket) once.

```powershell
scoop bucket add xuio https://github.com/xuio/scoop-bucket
scoop install fastspice
fastspice --version
```

Without Scoop, download the [x64 ZIP](https://github.com/xuio/fastspice/releases/download/v1.3.0/fastspice-1.3.0-x86_64-pc-windows-msvc.zip)
or [arm64 ZIP](https://github.com/xuio/fastspice/releases/download/v1.3.0/fastspice-1.3.0-aarch64-pc-windows-msvc.zip).
Check the archive with `Get-FileHash` against the release checksums, extract it
and run `.\fastspice.exe --version` from the directory containing the executable.
On x64, keep `fastspice-ami.exe` beside `fastspice.exe` for IBIS-AMI models.

## Python

Use a virtual environment with CPython 3.9+ on macOS arm64 or glibc-based Linux
x86-64-v3 or arm64. The [wheels](https://pypi.org/project/fastspice/1.3.0/#files)
contain the native simulator. Run this from an activated environment.

```sh
python -m pip install fastspice==1.3.0
python -c "import fastspice; print(fastspice.__file__)"
```

Try the [measurement example](../examples/python-automation/) or
[screen a directory of designs](../examples/ai-agent-workflow/).
On Windows, use the native CLI with a Python subprocess or run the Linux wheel inside WSL2.

## Docker

The Linux CLI image is available for arm64 and x86-64-v3. In a POSIX shell,
mount the circuit directory with its includes and a writable output directory.

```sh
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:/work" ghcr.io/xuio/fastspice:1.3.0 -b nominal.net
```

For reproducible builds, pin the [multi-architecture image](https://github.com/xuio/setup-fastspice#docker)
to `ghcr.io/xuio/fastspice@sha256:f31e4ae725b0c85208f9fbfe28e57e87f7d56fcff6835a21fbdcef0262a056c6`.
The image runs the CLI directly. It includes neither a shell nor Wine.

## Continuous integration

The [GitHub Action](../README.md#github-action) installs a checked release on
Linux and Windows x64 or arm64, and macOS arm64. Omit the path to install only. For other
runners, use the standalone installer with a job-local directory. Pin the installer
revision in your pipeline. Use `--jobs` to respect the CPU allocation.

```sh
FASTSPICE_BIN_DIR="$PWD/bin" sh install-fastspice.sh
./bin/fastspice batch circuits/*.net --jobs 2 --jobs-report results.jsonl
```

For [distributed simulation](../examples/distributed-simulation/), keep the
coordinator and workers on matching builds. Check the source identity with
`fastspice --version`. Prefer release archives for the whole pool.

## Build from source

Use Rust 1.93 or newer. The prebuilt releases include profile-guided optimizations. They also
contain the coil on a magnetic core with hysteresis, the memory interface test `fastspice ddr` and the eye of a
data link `fastspice link`; a build from source refuses all three by name. The archives for Windows x64,
Linux x64 and Apple silicon have helper programs, `fastspice-ami` and `fastspice-ami.exe`: `fastspice link` calls the
models of chip makers with them, those for Windows on Linux and the Mac through Wine. Keep them in the folder of `fastspice`.
Install the [published CLI](https://crates.io/crates/fastspice) on arm64 with Cargo.

```sh
cargo install --locked fastspice
```

On x86-64, enable the CPU features the solver requires. In a POSIX shell, run

```sh
RUSTFLAGS="-C target-cpu=x86-64-v3" cargo install --locked fastspice
```

To pin the registry version, add `--version '=1.3.0'`. Keep all distributed workers on the same build.

To build directly from the release tag, use the workspace package name
`fs-cli`. Keep the same CPU flag for x86-64 builds outside the checkout.

```sh
cargo install --locked --git https://github.com/xuio/fastspice --tag v1.3.0 fs-cli
```

With Nix flakes, try `nix run github:xuio/fastspice -- --version`. For the Python
binding, run `python -m pip install ./crates/fs-py` from a checkout.

## JavaScript and TypeScript

Install the [browser SDK from npm](https://www.npmjs.com/package/@fastspice/browser).
The simulation runs locally in Web Workers.

```sh
npm install @fastspice/browser
```

```js
import { createFastspice } from "@fastspice/browser";
```

Check `npm view @fastspice/browser version` before pinning a version. The
registry and GitHub releases can update at different times.
For Vite, set `optimizeDeps: { exclude: ["@fastspice/browser"] }` and
`worker: { format: "es" }`. The [npm example](https://www.npmjs.com/package/@fastspice/browser#readme)
runs an RC transient and reads the measured voltage.

To match the playground’s 1.3.0 engine exactly, install the GitHub release tarball.

```sh
npm install https://github.com/xuio/fastspice/releases/download/v1.3.0/fastspice-1.3.0.tgz
```

This build uses the unscoped name `fastspice` for imports and Vite configuration.
See the [tarball guide](../web/packages/fastspice/) for a working example.

## Verify a simulation

Download [nominal.net](../examples/batch-simulation/nominal.net) or use the copy
in a checkout. From its directory, run `fastspice -b nominal.net`. The output
file `nominal.log` should report `vout` near **0.6321 V**. Open `nominal.raw`
in LTspice or in the [playground](https://xuio.github.io/fastspice/) to inspect the trace.
