<p align="center">
  <a href="https://xuio.github.io/fastspice/"><img src="docs/img/fastspice.svg" width="1040" alt="FastSpice — Parallel circuit simulation. Two RC circuits reach 632 mV and 393 mV after 100 µs."></a>
</p>

<p align="center">
  <strong>High-performance SPICE simulation for engineers and AI agents</strong><br>
  FastSpice runs LTspice netlists from the command line, Python or your browser.<br>
  One open-source Rust engine for single circuits and parallel batches.
</p>

<p align="center">
  <a href="https://xuio.github.io/fastspice/"><strong>Open playground ↗</strong></a> &nbsp;·&nbsp;
  <a href="#install">Install</a> &nbsp;·&nbsp;
  <a href="#performance">Benchmarks</a> &nbsp;·&nbsp;
  <a href="examples/">Examples</a> &nbsp;·&nbsp;
  <a href="skills/fastspice/SKILL.md">Agent skill</a> &nbsp;·&nbsp;
  <a href="docs/USER-GUIDE.md">User guide</a>
</p>

<p align="center">
  <a href="https://github.com/xuio/fastspice/releases"><img alt="Latest release" src="https://img.shields.io/github/v/release/xuio/fastspice?label=release&amp;color=2563eb"></a>
  <a href="https://pypi.org/project/fastspice/"><img alt="PyPI" src="https://img.shields.io/pypi/v/fastspice?label=PyPI&amp;color=087f8c"></a>
  <a href="LICENSE"><img alt="MIT-0 license" src="https://img.shields.io/badge/license-MIT--0-58677c"></a>
</p>

| [3.18× faster than LTspice](#performance) | [10,000 simulations in 1.15 seconds](examples/performance-benchmarks/) |
| :--- | :--- |
| 12 long transients on an Apple M4. Geometric mean, one thread per simulator. | Independent RC circuits on an M4 Pro. Median of three Python runs with 16 workers. |

## Quick start

[Open the playground](https://xuio.github.io/fastspice/), pick a circuit and press **Run**. Simulation happens locally in your browser.

Already have an LTspice netlist? [Install the CLI](#install) and run it directly.

```sh
fastspice -b amplifier.net
fastspice -b sweep.net --jobs auto
fastspice batch designs/*.net \
  --jobs auto --jobs-report runs.jsonl
```

FastSpice writes LTspice-compatible `.log` and `.raw` files beside each netlist. Open the `.raw`
in LTspice or the playground, or keep using your existing analysis scripts.

<details>
<summary><strong>Reproduce the 632 mV and 393 mV RC traces</strong></summary>

Paste this into a macOS or Linux shell after installing the CLI.

```sh
cat > rc.net <<'NET'
* RC step
V1 in 0 PULSE(0 1 1u 1n 1n 1m 2m)
R1 in out 1k
C1 out 0 100n
.tran 0 300u 0 1u
.meas TRAN vout FIND V(out) AT 101u
.end
NET
fastspice -b rc.net
```

At 100 µs after the rising edge, `rc.log` reports **0.632108 V**.
Change `1k` to `2k` and run again to get **0.393463 V**.

</details>

## Install

**CLI** · macOS Apple silicon and Linux with Homebrew

```sh
brew install xuio/tap/fastspice
```

**Python** · [PyPI](https://pypi.org/project/fastspice/) · CPython 3.9+ on macOS arm64 or Linux x64 and arm64

```sh
python -m pip install fastspice
```

**[Download binaries for macOS, Linux and Windows](https://github.com/xuio/fastspice/releases/latest)**

The CLI and Python package install separately. Native x86-64 builds require
AVX2 and FMA (x86-64-v3).

<details>
<summary><strong>Linux archives, Windows Scoop and macOS downloads</strong></summary>

**Linux x86-64 or arm64** · Extract the static binary, then put `fastspice` on your PATH.

```sh
base=https://github.com/xuio/fastspice/releases/download/v1.0.4
curl -fsSL "$base/fastspice-1.0.4-$(uname -m)-unknown-linux-musl.tar.gz" | tar xz
```

**Windows x64 or arm64** · Install with Scoop or extract a release ZIP and put
`fastspice.exe` on your PATH.

```powershell
scoop bucket add xuio https://github.com/xuio/scoop-bucket
scoop install fastspice
```

**macOS arm64** · For a browser download, verify the archive against the release
checksums. If macOS quarantines the downloaded binary, run
`xattr -d com.apple.quarantine fastspice` in the extracted directory.

</details>

<details>
<summary><strong>JavaScript and TypeScript</strong></summary>

```sh
npm install https://github.com/xuio/fastspice/releases/download/v1.0.4/fastspice-1.0.4.tgz
```

The [browser package](web/packages/fastspice/) includes TypeScript declarations,
a pool of Web Workers and three WebAssembly builds. See the Vite setup in the package guide.

</details>

<details>
<summary><strong>Build from source with Cargo, Nix or pip</strong></summary>

Use Rust 1.93 or newer. The prebuilt releases add profile-guided optimization.

```sh
cargo install --locked --git https://github.com/xuio/fastspice --tag v1.0.4 fs-cli
nix run github:xuio/fastspice -- -b deck.net

# Python binding from a checkout
python -m pip install ./crates/fs-py
```

</details>

## Simulation at scale

An agent with shell access can generate netlists, run a batch and score each design
directly. The [FastSpice skill](skills/fastspice/SKILL.md) covers worker limits,
measurement checks and failures. Copy [the skill folder](skills/fastspice/) into
your agent’s skills directory. No MCP server is required.

### Screen designs with Python

Which resistor gets the capacitor into the 0.60–0.65 V window? From the repository
root, run both [example netlists](examples/batch-simulation/) and keep only the measurements.

```python
from pathlib import Path
import fastspice

decks = sorted(Path("examples/batch-simulation").glob("*.net"))
results = fastspice.run_many(decks, jobs=2, timeout=60)

for deck, result in zip(decks, results):
    result.raise_for_error()
    volts = result.meas["vout"]
    verdict = "keep" if 0.60 <= volts <= 0.65 else "reject"
    print(f"{deck.name:12} {volts:.4f} V  {verdict}")
```

```text
nominal.net  0.6321 V  keep
slow.net     0.3935 V  reject
```

`run_many()` returns results in input order. For a given build, measurements and
waveform samples repeat across worker counts. Timestamps and timing counters can vary.

| Next step | Working example |
| :--- | :--- |
| Separate unsupported decks, simulation errors and out-of-spec designs | [Agent workflow with JSONL output](examples/ai-agent-workflow/) |
| Find the best resistor and check component tolerances | [Parameter search](examples/parameter-optimization/) · [Monte Carlo](examples/monte-carlo/) |
| Read waveforms from Python | [Native API](examples/python-automation/) · [spicelib adapter](examples/spicelib/) |
| Distribute decks over multiple machines | [Batch CLI](examples/batch-simulation/) · [SSH and local workers](examples/distributed-simulation/) |
| Check designs on every change | [GitHub Action](#github-action) · [Regression test](examples/circuit-regression-testing/) |

## Performance

### Single-thread speed

FastSpice v1.0.0 and LTspice 17.2.4 each ran on one thread of an Apple M4 Mac mini.
All 12 long transient simulations passed the waveform comparison. The speedup ranged
from **2.04× to 11.92×**, with a geometric mean of **3.18×**.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/speedup-dark.svg">
  <img src="docs/img/speedup-light.svg" width="860" alt="Per-circuit speedups over LTspice, from 2.04× for a crystal oscillator to 11.92× for a large linear RC network.">
</picture>

<details>
<summary><strong>Benchmark method, public decks and limits</strong></summary>

The measurements use whole-process wall time, best of three runs. The circuits took
LTspice 6–50 seconds each. To compare on your system, time `fastspice -b deck.net` and
`LTspice -b deck.net` several times on the same idle machine.

| Public deck | Circuit | Speedup |
| :--- | :--- | ---: |
| [Filter bank](tests/decks/bench/tierl/tl_filtbank_b3.net) | Two channels, eight bands, BSIM3 op-amps | 2.74× |
| [Class-AB amplifier](tests/decks/bench/tierl/tl_classab_bjt.net) | Six channels with rectifier supply | 2.40× |
| [Bipolar PLL](tests/decks/bench/tierl/tl_pll_bjt.net) | Pull-in and lock | 2.08× |

The other nine circuits come from collections outside this repository. Startup time
dominates small decks. The LTspice comparison covers Apple M4 only and has not been
repeated with v1.0.4 or profile-guided builds. See the [release notes](https://github.com/xuio/fastspice/releases)
for optimization results on individual platforms.

</details>

### Parallel throughput

FastSpice v1.0.4 simulated 10,000 independent RC transients through Python in
**1.15 seconds** with 16 workers. Each voltage agreed with the analytic result
within 100 µV. Times are medians of three trials on an Apple M4 Pro, excluding
netlist generation and waveform export.

| Workers | Time | Decks per second |
| ---: | ---: | ---: |
| 1 | 2.70 s | 3,698 |
| 2 | 1.91 s | 5,246 |
| 4 | 1.39 s | 7,210 |
| 8 | 1.17 s | 8,542 |
| 16 | **1.15 s** | **8,695** |

[Reproduce the benchmark](examples/performance-benchmarks/) · [Inspect all 33 trials](examples/performance-benchmarks/m4-pro-v1.0.4.jsonl)

For `.step` sweeps taking at least a second, eight workers gave about **3×** the speed
of one worker across 109 decks on x86-64 Linux (geometric mean).

## Explore the playground

[![FastSpice playground showing a class-D amplifier netlist, output waveforms and voltage measurements](docs/img/playground.png)](https://xuio.github.io/fastspice/)

[Open the playground](https://xuio.github.io/fastspice/) and choose a circuit from **Example**.
Try a class-D amplifier to see the filtered sine wave, a guitar pedal to explore
harmonics in the FFT, or a USB charger to compare EMI filter designs.

## Circuit support

FastSpice reads LTspice `.net` and `.cir` files, including many PSpice model libraries.
Draw schematics in LTspice and export the netlist for simulation.

| Area | Support |
| :--- | :--- |
| Analyses | Transient, AC, DC sweep, operating point, noise, transfer function, `.meas`, `.four`, `.fra`, `.step` and `.machine` |
| Models | Passives and parasitics, coupled inductors, sources, diodes, BJTs, JFETs, MOSFETs (levels 1–3, BSIM3, BSIM4, VDMOS), switches, transmission lines, behavioral sources, A-devices and Verilog-A |
| Signal analysis | Settling, jitter, stability, distortion, noise, power, FFT and short-time spectra |
| EMC | CISPR 16 receiver, CISPR 32 conducted limits and immunity test pulses |
| Execution | Native CLI, Python, WebAssembly, SSH and TLS-pinned workers |

Unsupported features stop the run with **exit code 3** and a diagnostic key such as
`lt:elem:U`. The [user guide](docs/USER-GUIDE.md) covers compatibility, exit codes,
model libraries and output formats.

## GitHub Action

The [composite action](action.yml) installs the checksum-verified v1.0.4 CLI on
Linux x64, Linux arm64 and macOS arm64. Pass a netlist or a directory of decks.
Omit `path` for installation only.

```yaml
steps:
  - uses: actions/checkout@v7
  - uses: xuio/fastspice@5107788bd62b74be507c124575fdc144797e386c
    with:
      path: circuits
      jobs: auto
```

Simulation errors fail the step. Check design limits separately with the
[Python regression example](examples/circuit-regression-testing/check.py).

## Documentation

[User guide](docs/USER-GUIDE.md) · [Python API](crates/fs-py/) · [Browser API](web/packages/fastspice/) ·
[Examples](examples/) · [Packaging](.github/packaging/) · [Releases](https://github.com/xuio/fastspice/releases)

<details>
<summary><strong>Validation and compatibility</strong></summary>

The reference is LTspice 17.2.4 in batch mode. Tests compare measurements and waveforms.
Cross-platform bitwise equality was verified during 1.0 development on macOS arm64,
Linux x86-64 and arm64, and Windows x64 and arm64. The v1.0.4 release binaries have
not been rechecked for cross-platform bitwise equality.

</details>

## License

[MIT-0](LICENSE) covers FastSpice’s own code. See [third-party notices](THIRD_PARTY.md)
for dependencies and models. The BSIM3 and BSIM4 MOSFET models are based on BSIM3 and
BSIM4 developed by the UC Berkeley BSIM Research Group. Multi-machine runs copy decks
and included models to workers. Check the model licenses before distributing them.

FastSpice is independent of Analog Devices and Cadence. LTspice and PSpice are
trademarks of their respective owners.
