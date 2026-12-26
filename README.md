# FastSpice

**High-performance circuit simulation for engineers and AI agents.**

Run LTspice netlists in parallel from the command line or Python. FastSpice is an
open-source SPICE simulator written in Rust for workloads ranging from a single
transient to thousands of circuit variants across multiple machines.

[Try it in your browser](https://xuio.github.io/fastspice/) · [Install](#install) ·
[Run a batch](#simulation-at-scale) · [Examples](examples/) · [Agent skill](skills/fastspice/SKILL.md)

[![Release](https://img.shields.io/github/v/release/xuio/fastspice)](https://github.com/xuio/fastspice/releases)
[![License: MIT-0](https://img.shields.io/badge/license-MIT--0-blue.svg)](LICENSE)
![Platforms](https://img.shields.io/badge/platforms-macOS%20%7C%20Linux%20%7C%20Windows-lightgrey)

**3.18× faster than LTspice 17.2.4** on 12 long transient simulations
(geometric mean, 2.04× to 11.9× per circuit). FastSpice v1.0.0 and LTspice each used one
thread on an Apple M4. All 12 circuits passed the waveform comparison. See the
[benchmark method and three public decks](#performance) or
[measure batch throughput on your machine](examples/performance-benchmarks/).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/speedup-dark.svg">
  <img alt="Bar chart: fastspice speed-up over LTspice 17.2.4 on 12 long transient simulations, geometric mean 3.18x, from 2.04x (crystal oscillator) to 11.92x (large linear RC network)" src="docs/img/speedup-light.svg" width="860">
</picture>

## Simulation at scale

**10,000 RC simulations in 1.15 seconds.** FastSpice v1.0.4 ran 10,000 independent
netlists through Python with 16 workers on an Apple M4 Pro. Each returned a measurement
that agreed with the analytic result within 100 µV. This is the median of three runs,
excluding deck generation and waveform export.
[See results for 1–16 workers and rerun the benchmark](examples/performance-benchmarks/).

An agent with shell access can generate netlists, run them in parallel, and score the
results directly. No MCP server or GUI is required. Start with the two
[RC designs](examples/batch-simulation/) in this repository.

```sh
fastspice batch examples/batch-simulation/*.net --jobs auto --jobs-report jobs.jsonl --notices summary
```

The CLI writes LTspice-compatible `.log` and `.raw` files next to each netlist.
Use `--jobs auto` for parallel decks or parallel `.step` points within a single deck.
With [multiple machines](examples/distributed-simulation/), set concurrency per host.

For large searches, Python can return just the measurements in input order.
This example screens two resistor values against a voltage target.

```python
from pathlib import Path
import fastspice

paths = sorted(Path("examples/batch-simulation").glob("*.net"))
for path, result in zip(paths, fastspice.run_many(paths, jobs=2, timeout=60)):
    result.raise_for_error()
    volts = result.meas["vout"]
    print(path.name, round(volts, 4), "keep" if 0.60 <= volts <= 0.65 else "reject")
# nominal.net 0.6321 keep
# slow.net 0.3935 reject
```

For a given build, waveform samples and measurements repeat across worker counts.
Unsupported features return exit code 3 and a diagnostic key. The
[agent example](examples/ai-agent-workflow/run.py) distinguishes failed simulations,
unsupported decks and valid designs outside the target range.

Copy [skills/fastspice](skills/fastspice/) into your agent's skills directory for guidance
on running and checking batches. See also [parameter optimization](examples/parameter-optimization/),
[Monte Carlo](examples/monte-carlo/), [spicelib](examples/spicelib/) and the
[GitHub Action](#github-action).

## Install

Prebuilt, profile-guided optimised binaries for macOS arm64, Linux x86-64 and arm64, Windows
x64 and arm64 are attached to the [releases](https://github.com/xuio/fastspice/releases).

```sh
# macOS (Apple silicon) and Linux, with Homebrew
brew install xuio/tap/fastspice

# Linux x86-64 or arm64, without Homebrew (static binary)
curl -L https://github.com/xuio/fastspice/releases/download/v1.0.4/fastspice-1.0.4-$(uname -m)-unknown-linux-musl.tar.gz | tar xz

# Windows, with Scoop (or download the .zip from the releases and put fastspice.exe on your PATH)
scoop bucket add xuio https://github.com/xuio/scoop-bucket
scoop install fastspice

# Python (CPython 3.9+, macOS arm64 or Linux x86-64/arm64)
python -m pip install fastspice

# Browser package with TypeScript declarations and WebAssembly engines
npm install https://github.com/xuio/fastspice/releases/download/v1.0.4/fastspice-1.0.4.tgz
```

[PyPI](https://pypi.org/project/fastspice/) · [Browser API and Vite setup](web/packages/fastspice/)

On macOS, a binary downloaded with a web browser needs
`xattr -d com.apple.quarantine fastspice` once. x86-64 builds need a CPU
with AVX2 and FMA (x86-64-v3).

From source (Rust 1.93 or newer, or Nix; source builds are plain release builds without
profile-guided optimisation):

```sh
cargo install --locked --git https://github.com/xuio/fastspice --tag v1.0.4 fs-cli
nix run github:xuio/fastspice -- -b deck.net
pip install ./crates/fs-py        # the Python package, in a checkout
```

## Quick start

```console
$ cat > rc.net <<'EOF'
* RC step
V1 in 0 PULSE(0 1 0.1m 1u 1u 0.3m 1m)
R1 in out 1k
C1 out 0 100n
.tran 0 1m 0 5u
.meas TRAN f1 FIND V(out) AT 0.3m
.end
EOF
$ fastspice -b rc.net
fastspice: 1 step(s), 1 measurement(s), 0 failed; log rc.log
```

This writes `rc.log` (with `f1: v(out)=0.863939 at 0.0003`) and `rc.raw` next to the deck.
Open the `.raw` in the LTspice waveform viewer, in the playground (Open...), or in any tool
that reads LTspice raw files.

```console
$ fastspice -b sweep.net --jobs auto       # .step points on all performance cores
$ fastspice batch a.net b.net c.net -j 4   # several decks, four at a time
$ fastspice emi flyback.raw "V(lisn_l)"    # EMI receiver on a finished run
$ fastspice --help                         # overview; fastspice help run: every option
$ fastspice completions zsh > ~/.zfunc/_fastspice   # zsh completion (bash too)
```

From Python:

```python
import fastspice

r = fastspice.run("deck.net", vectors=["time", "V(out)"])
r.meas["t50"], r.vectors["V(out)"]

results = fastspice.run_many(paths, jobs=8, timeout=60)  # input order; failures are results
```

Exit codes: 0 ok, 1 simulation failed, 2 usage, 3 declined (unsupported feature, with a stable
key such as `lt:elem:U`), 4 I/O error.

## GitHub Action

On Linux x64, Linux arm64 and macOS arm64 runners, this [composite action](action.yml) installs the
checksum-verified v1.0.4 CLI and adds it to PATH. After checking out your repository,
pass a netlist or a directory containing `.net` or `.cir` files. Omit `path` for installation only.

```yaml
steps:
  - uses: actions/checkout@v7
  - uses: xuio/fastspice@main
    with:
      path: circuits
      jobs: auto
```

Simulation errors fail the step. Check design tolerances separately, for example with
the [regression script](examples/circuit-regression-testing/check.py) and the Python wheel.

## Performance

Measured on an Apple M4 Mac mini against native LTspice 17.2.4 for macOS, both single-threaded,
on 12 long transient simulations that take LTspice 6 to 50 s each (whole process, best of 3,
code of v1.0.0): fastspice was **3.18x faster** on the geometric mean, range 2.04x (crystal
oscillator) to 11.9x (large linear RC network). A deck counted only if fastspice's waveforms
agreed with LTspice's; all 12 did. Three of these decks are in [bench/tierl/decks/](bench/tierl/decks/), so
you can check the numbers on your own machine:

| Deck | Circuit | Speed-up vs LTspice |
| --- | --- | --- |
| `tl_filtbank_b3` | 2-channel 8-band filter bank, BSIM3 op-amps | 2.74x |
| `tl_classab_bjt` | 6-channel class-AB amplifier with rectifier supply | 2.40x |
| `tl_pll_bjt` | bipolar PLL, pull-in and lock | 2.08x |

The other nine come from circuit collections that are not part of this repository; the chart
above lists them by circuit type. To compare, time `fastspice -b deck.net` and
`LTspice -b deck.net` as whole processes with an external timer (for example `hyperfine` or
`/usr/bin/time`) on the same idle machine, over several runs. Small decks finish in
milliseconds, where process start-up dominates; no ratio is claimed for them, nor for x86-64
against LTspice. `--jobs 8` speeds up `.step` sweeps that take a second or more by about 3x
over one thread (geometric mean of 109 decks on an x86-64 Linux server), with byte-identical
output.

The release binaries add profile-guided optimisation. In v1.0.3 it made them 1.08x (macOS) to
1.17x (Windows x64) faster than a plain release build of the same code; the
[release notes](https://github.com/xuio/fastspice/releases) give the figures of later versions.
The comparison with LTspice above has not been re-measured with v1.0.4 or with profile-guided
builds, so the two factors should not be multiplied.

## Try it in your browser

[xuio.github.io/fastspice](https://xuio.github.io/fastspice/): pick an example or paste a
netlist, press Run, and explore the waveforms, `.meas` results, FFT and EMC views. Nothing to
install: the simulator runs on your machine as WebAssembly.
For speed and sweeps, use the native builds above.

[![The fastspice playground after running a class-D amplifier example: netlist, waveforms and .meas results](docs/img/playground.png)](https://xuio.github.io/fastspice/)

## Features

- **LTspice and PSpice netlists.** LTspice syntax and defaults (modified trapezoidal
  integration, its time-step control, gmin and source stepping, `.options`), the PSpice model
  libraries LTspice decks include, and LTspice's `.log` text and binary `.raw` format.
- **Analyses.** Transient, AC, DC sweep, operating point, noise and transfer function; `.meas`,
  `.four`, `.step` sweeps, `.fra` frequency-response analysis and `.machine` state machines.
- **Devices.** R, L, C with LTspice's parasitics, coupled inductors, all source types, diodes,
  BJTs, JFETs, MOSFETs (levels 1-3, BSIM3, BSIM4, VDMOS), switches, transmission lines,
  behavioural sources, LTspice A-devices and Verilog-A modules via `.hdl`.
- **EMC.** An emulated CISPR 16 EMI receiver (peak, quasi-peak, average) checked against the
  CISPR 32 conducted limits, standard immunity test pulses (IEC 61000-4-2/-4/-5, ISO 7637-2,
  ISO 16750-2) as plain subcircuits, and post-processing for settling, jitter, stability,
  distortion, noise, power and short-time spectra.
- **Parallel and multi-machine.** `--jobs N` runs `.step` points or several decks in parallel
  with byte-identical results; `fastspice batch --hosts ...` spreads decks over other machines
  via ssh or a TLS-pinned `fastspice worker`.
- **Python package.** `fastspice.run(...)`, `run_many(...)` and `analyze(...)` on the same
  engine, with results equal to the command line.
- **Browser.** The same engine compiled to WebAssembly, with a TypeScript API and the
  [playground](https://xuio.github.io/fastspice/).

**When fastspice is not the right tool.** It has no schematic editor: draw in LTspice, then run
the netlists in fastspice. Small decks finish in milliseconds in either simulator, so there is
little to gain on them. Its speed against LTspice is measured on Apple M4 only, not on x86-64.

## Documentation

- [Executable examples](examples/) and [FastSpice agent skill](skills/fastspice/SKILL.md).
- [WebAssembly package](web/packages/fastspice/) and [packaging guide](packaging/).

- [User guide](docs/USER-GUIDE.md): install, CLI reference, netlist support, output formats,
  EMC and analysis tools, multi-machine batch, LTspice compatibility.
- [Python package](crates/fs-py/README.md): API and build.
- [Third-party notices](THIRD_PARTY.md).

## Status

Version 1.0.4. The reference is LTspice 17.2.4 in batch mode; accuracy is checked against it
on measurements and waveforms. Platforms: macOS arm64, Linux x86-64 and arm64, Windows x64
and arm64. The full test suite is run before each release. Results are designed to be
bit-identical across platforms; this was verified on the test decks during 1.0 development
(macOS arm64, Linux x86-64 and arm64, Windows x64 and arm64) but has not been re-checked on the
1.0.4 release builds.

fastspice is not affiliated with Analog Devices or Cadence. LTspice is a trademark of Analog
Devices, Inc.; PSpice is a trademark of Cadence Design Systems, Inc.

## License

[MIT-0](LICENSE) for fastspice's own code. Third-party code in the repository keeps its
license; see [THIRD_PARTY.md](THIRD_PARTY.md). The BSIM3 and BSIM4 MOSFET models are based on
BSIM3 and BSIM4 developed by the UC Berkeley BSIM Research Group.

A multi-machine batch copies each deck and the models it includes to the worker machines.
Whether the licenses of those models allow that is your responsibility.
