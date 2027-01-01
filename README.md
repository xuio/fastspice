<p align="center">
  <a href="#performance"><img src="docs/img/fastspice.svg" width="1040" alt="FastSpice · Parallel circuit simulation. 3.18× geometric mean speedup over LTspice on 12 long transients on an Apple M4. 10,000 RC transients in 1.15 seconds on an M4 Pro."></a>
</p>

<p align="center">
  <strong>Run LTspice netlists in parallel from the command line, Python or your browser.</strong><br>
  FastSpice is an open-source SPICE simulator written in Rust for engineers and AI agents.
</p>

<p align="center">
  <a href="https://xuio.github.io/fastspice/optimize/buck-converter/"><strong>Optimize a buck converter ↗</strong></a> &nbsp;·&nbsp;
  <a href="https://xuio.github.io/fastspice/">Playground</a> &nbsp;·&nbsp;
  <a href="https://xuio.github.io/fastspice/labs/">Interactive labs</a> &nbsp;·&nbsp;
  <a href="https://xuio.github.io/fastspice/gallery/">Circuit gallery</a> &nbsp;·&nbsp;
  <a href="#install">Install</a> &nbsp;·&nbsp;
  <a href="#performance">Benchmarks</a> &nbsp;·&nbsp;
  <a href="skills/fastspice/SKILL.md">Agent skill</a> &nbsp;·&nbsp;
  <a href="docs/USER-GUIDE.md">User guide</a>
</p>

<p align="center">
  <a href="https://github.com/xuio/fastspice/releases"><img alt="Latest release" src="https://img.shields.io/github/v/release/xuio/fastspice?label=release&amp;color=2563eb"></a>
  <a href="https://pypi.org/project/fastspice/"><img alt="PyPI" src="https://img.shields.io/pypi/v/fastspice?label=PyPI&amp;color=087f8c"></a>
  <a href="https://crates.io/crates/fastspice"><img alt="crates.io" src="https://img.shields.io/crates/v/fastspice?label=crates.io&amp;color=995029"></a>
  <a href="https://github.com/xuio/fastspice/actions/workflows/validate.yml"><img alt="Distribution checks" src="https://github.com/xuio/fastspice/actions/workflows/validate.yml/badge.svg"></a>
  <a href="https://github.com/xuio/setup-fastspice/actions/workflows/test.yml"><img alt="Setup action tests" src="https://github.com/xuio/setup-fastspice/actions/workflows/test.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="MIT-0 license" src="https://img.shields.io/badge/license-MIT--0-58677c"></a>
</p>

## Quick start

**[Optimize a 12 V to 5 V buck converter](https://xuio.github.io/fastspice/optimize/buck-converter/)**.
Run 100 designs, pin the best waveform and tighten the ripple limit from 12 to 6 mV.
Select **[Compare catalog parts](https://xuio.github.io/fastspice/optimize/buck-converter/?catalog=1)** to try Bourns inductors and Panasonic capacitors.
Click **L1** or **C1** in the schematic to hold one part fixed. Compare efficiency,
ripple and pair cost on the Pareto plot. The model covers resistive losses only.
Prices are editable examples.

Use **Projects** to save an optimizer run in your browser. Open a saved project
to restore its measurements or pin its trace on another run of the same study.

**[Run 1,000 RC simulations](https://xuio.github.io/fastspice/optimize/rc-timing/)**.
Compare sequential runs, parallel decks and batched `.step` sweeps on your device.
Start with 1,000 designs or try the 100,000-design grid on a desktop.
Inspect a waveform, reproduce the grid with Python’s `fastspice.Study`, or download
a circuit and TOML study for `fastspice opt` or `fastspice tol`.

[Simulation guides](https://xuio.github.io/fastspice/guides/) ·
[Buck converter calculator](https://xuio.github.io/fastspice/guides/buck-converter-calculator/) ·
[Machine-readable circuit catalog](https://xuio.github.io/fastspice/circuits.json)

### [Interactive labs](https://xuio.github.io/fastspice/labs/)

| Try it in your browser | What to look for |
| --- | --- |
| [Eye diagram](https://xuio.github.io/fastspice/eye-diagram/) | Change the IBIS drive corner and check the receiver mask and jitter. |
| [RF matching](https://xuio.github.io/fastspice/s-parameters/) | Tune an LC network on a Smith chart and export a Touchstone file. |
| [Tolerance analysis](https://xuio.github.io/fastspice/optimize/monte-carlo/) | Compare ±1% and ±5% parts and find the worst RC corner. |
| [Loop stability](https://xuio.github.io/fastspice/loop-stability/) | Adjust compensation and measure crossover and phase margin. |

[Limit amplifier distortion](https://xuio.github.io/fastspice/optimize/amplifier/) ·
[Design a low-pass filter](https://xuio.github.io/fastspice/optimize/low-pass-filter/) ·
[Estimate tolerance yield](https://xuio.github.io/fastspice/optimize/monte-carlo/) ·
[Sweep your own circuit](https://xuio.github.io/fastspice/optimize/custom/)

Try the [class-D amplifier](https://xuio.github.io/fastspice/?example=classd) in your browser.
Change the input frequency and press **Run**. To run your own designs,
[install the CLI](#install) and point it at one netlist, a sweep or an entire batch.

```sh
fastspice -b amplifier.net
fastspice -b sweep.net --jobs 8
fastspice batch designs/*.net \
  --jobs auto \
  --jobs-report runs.jsonl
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

**CLI** · macOS or Linux with Homebrew

```sh
brew install xuio/tap/fastspice
```

**[Python](https://pypi.org/project/fastspice/)** · CPython 3.9+ on Apple silicon and Linux x64 and arm64

```sh
python -m pip install fastspice
```

**[Browser SDK](https://www.npmjs.com/package/@fastspice/browser)** · JavaScript and TypeScript with WebAssembly

```sh
npm install @fastspice/browser
```

**[Rust CLI](https://crates.io/crates/fastspice)** · Rust 1.93+ on arm64

```sh
cargo install --locked fastspice
```

On x86-64, use the [Cargo command with the CPU flag](docs/INSTALL.md#build-from-source).

The Python package and CLI install separately. For Linux and WSL without
administrator access, use the [standalone installer](docs/INSTALL.md#standalone-cli).
Windows users can [install with Scoop](docs/INSTALL.md#windows) or use a portable ZIP.
Native x86-64 builds require x86-64-v3.

[Download binaries](https://github.com/xuio/fastspice/releases/latest) ·
[Platform guide](docs/INSTALL.md) · [Rust and Nix](docs/INSTALL.md#build-from-source) ·
[JavaScript](docs/INSTALL.md#javascript-and-typescript) · [GitHub Action](#github-action)

## Simulation at scale

**8,695 designs per second.** FastSpice simulated [10,000 RC circuits](examples/performance-benchmarks/)
in 1.15 seconds with 16 workers on an Apple M4 Pro. All 10,000 voltages matched the
analytic response within 100 µV in each of three trials.

An agent can generate a directory of candidate circuits, run them in parallel
and sort the results by measurement. The [CLI](docs/USER-GUIDE.md) writes a
JSONL report with a record for each job. The [Python API](crates/fs-py/) returns
measurements in memory, so a search can skip writing thousands of waveform files.

[Install the FastSpice skill](skills/)
for worker limits, measurement checks and failure handling. The agent can use
the CLI directly without an MCP server.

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
| Tune a sensor filter and estimate tolerance yield | [360 RLC designs and 256 trials](examples/design-search/#filter-a-noisy-sensor-input) |
| Trade off ripple and efficiency in a 12 V to 5 V converter | [Buck converter search](examples/design-search/#tune-a-12-v-to-5-v-converter) |
| Find unsupported models before a batch | [Netlist checker](examples/compatibility/) |
| Separate unsupported decks, simulation errors and out-of-spec designs | [Agent workflow with JSONL output](examples/ai-agent-workflow/) |
| Find the best resistor and check component tolerances | [Parameter search](examples/parameter-optimization/) · [Monte Carlo](examples/monte-carlo/) |
| Read waveforms from Python | [Native API](examples/python-automation/) · [spicelib adapter](examples/spicelib/) |
| Distribute decks over multiple machines | [Batch CLI](examples/batch-simulation/) · [SSH and local workers](examples/distributed-simulation/) |
| Check designs on every change | [GitHub Action](#github-action) · [Regression test](examples/circuit-regression-testing/) |

## Performance

### 3.18× speedup over LTspice

FastSpice v1.0.0 ran every circuit in a 12-deck transient benchmark at least
**twice as fast** as LTspice 17.2.4. Speedups ranged from 2.04× to 11.92×.
All 12 circuits passed the waveform comparison.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/speedup-dark.svg">
  <img src="docs/img/speedup-light.svg" width="920" alt="Speedup across 12 long transients, from 2.04× for a crystal oscillator to 11.92× for a large linear RC network.">
</picture>

Both simulators used one thread on the same Apple M4 Mac mini. The benchmark
took the best whole-process time of three runs per circuit. Three decks are
[public](tests/decks/bench/tierl/) and nine came from private collections.

[Run the public decks with v1.0.4](examples/performance-benchmarks/#fastspice-and-ltspice-on-the-same-three-circuits) ·
[Inspect timings and measurement differences](examples/performance-benchmarks/#public-transient-results)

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

[Browse 43 simulated circuits](https://xuio.github.io/fastspice/gallery/). Each page
has a waveform, an experiment to try and a downloadable netlist. Open a circuit in
the playground to change a component and rerun it without disturbing your saved work.

<p align="center">
  <a href="https://xuio.github.io/fastspice/gallery/lorenz-attractor/"><img width="32%" src="web/playground/gallery/plots/lorenz.png" alt="Lorenz attractor"></a>
  <a href="https://xuio.github.io/fastspice/gallery/guitar-distortion-pedal/"><img width="32%" src="web/playground/gallery/plots/distortion.png" alt="Diode clipping in a distortion pedal"></a>
  <a href="https://xuio.github.io/fastspice/gallery/three-phase-pwm-inverter/"><img width="32%" src="web/playground/gallery/plots/inv3.png" alt="Three-phase inverter currents"></a>
</p>

<p align="center">
  <a href="https://xuio.github.io/fastspice/gallery/lorenz-attractor/">Lorenz attractor</a> &nbsp;·&nbsp;
  <a href="https://xuio.github.io/fastspice/gallery/guitar-distortion-pedal/">Distortion pedal</a> &nbsp;·&nbsp;
  <a href="https://xuio.github.io/fastspice/gallery/three-phase-pwm-inverter/">Three-phase inverter</a>
</p>

<details>
<summary><strong>See the waveform viewer and netlist editor</strong></summary>

[![FastSpice playground showing a class-D amplifier, output waveforms and voltage measurements](docs/img/playground.png)](https://xuio.github.io/fastspice/?example=classd)

</details>

## Circuit support

[Compatibility matrix](docs/VALIDATION.md) · [Check your decks](examples/compatibility/) ·
[Accuracy report and known limitations](docs/VALIDATION.md#numerical-validation)

FastSpice reads LTspice `.net` and `.cir` files, including many PSpice model libraries.
Schematics drawn in LTspice (`.asc`) run directly.

| Area | Support |
| :--- | :--- |
| Analyses | Transient, AC, DC sweep, operating point, noise, transfer function, `.meas`, `.four`, `.fra`, `.step`, `.machine`, harmonic balance (`.hb`) and the settled state of a converter with its loop gain (`.pop`) |
| Models | Passives and parasitics, coupled inductors, sources, diodes, BJTs, JFETs, MOSFETs (levels 1–3, BSIM3, BSIM4, VDMOS), IGBTs, switches, transmission lines, behavioral sources, A-devices and Verilog-A. The 1.3.0 release binaries, wheels, browser SDK and playground also support magnetic cores with hysteresis, memory interface tests and the eye test of data links. See [source build limits](docs/INSTALL.md#build-from-source). |
| Networks and links | S-parameters of a circuit (`.net`), Touchstone files as parts and as SPICE subcircuits, lossy coupled lines, IBIS drivers and receivers, eye diagrams, memory interface test with the real supply network (`fastspice ddr`), eye of a fast data link, also with IBIS-AMI models (`fastspice link`) |
| Design studies | Optimizer (`fastspice opt`) and tolerance study (`fastspice tol`), from the command line and Python |
| Signal analysis | Settling, jitter, stability, distortion, noise, power, FFT and short-time spectra |
| EMC | CISPR 16 receiver, emission limits, immunity test pulses and test plans for a board (`fastspice emc`) |
| Execution | Native CLI, Python, WebAssembly, SSH and TLS-pinned workers; [Rust library](docs/USER-GUIDE.md#84-from-a-rust-program) (experimental) |

Unsupported features stop the run with **exit code 3** and a diagnostic key such as
`lt:elem:U`. The [user guide](docs/USER-GUIDE.md) covers compatibility, exit codes,
model libraries and output formats.

## GitHub Action

[Setup FastSpice on GitHub Marketplace](https://github.com/marketplace/actions/setup-fastspice-circuit-simulator)
installs the checksum-verified CLI on Linux and Windows (x64 or arm64) and Apple silicon macOS.
Set `path` to a single file (including a [schematic](examples/compatibility/step.asc)) or
a directory of `.net` and `.cir` files. Omit it to install only.

```yaml
steps:
  - uses: actions/checkout@v7
  - uses: xuio/setup-fastspice@f3a374f4e45ea514e01408bbc094d0b5ebfe6477 # FastSpice 1.3.0
    with:
      path: circuits
      jobs: auto
```

Simulation errors fail the step. Check design limits separately with the
[Python regression example](examples/circuit-regression-testing/check.py).

[Action source](https://github.com/xuio/setup-fastspice) · [Docker image](docs/INSTALL.md#docker)

## Documentation

[Release history](docs/CHANGELOG.md) · [Roadmap](docs/ROADMAP.md) · [Report a circuit issue](https://github.com/xuio/fastspice/issues/new?template=simulation.yml)

[User guide](docs/USER-GUIDE.md) · [Coming from ADS](docs/COMING-FROM-ADS.md) · [Python API](crates/fs-py/) · [Browser API](web/packages/fastspice/) ·
[Examples](examples/) · [Packaging](.github/packaging/) · [Releases](https://github.com/xuio/fastspice/releases)

<details>
<summary><strong>Validation and compatibility</strong></summary>

The reference is LTspice 17.2.4 in batch mode. Tests compare measurements and waveforms.
Cross-platform bitwise equality was verified during 1.0 development on macOS arm64,
Linux x86-64 and arm64, and Windows x64 and arm64. The v1.3.0 release binaries have
not been rechecked for cross-platform bitwise equality.

</details>

## License

[MIT-0](LICENSE) covers FastSpice’s own code. See [third-party notices](THIRD_PARTY.md)
for dependencies and models. The BSIM3 and BSIM4 MOSFET models are based on BSIM3 and
BSIM4 developed by the UC Berkeley BSIM Research Group. Multi-machine runs copy decks
and included models to workers. Check the model licenses before distributing them.

FastSpice is independent of Analog Devices and Cadence. LTspice and PSpice are
trademarks of their respective owners.
