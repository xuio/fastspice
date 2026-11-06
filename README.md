# fastspice

**A fast, LTspice-compatible SPICE circuit simulator, written in Rust.**

[![Pages](https://github.com/xuio/fastspice/actions/workflows/pages.yml/badge.svg)](https://github.com/xuio/fastspice/actions/workflows/pages.yml)
[![License: MIT-0](https://img.shields.io/badge/license-MIT--0-blue.svg)](LICENSE)

### [Try it in your browser: xuio.github.io/fastspice](https://xuio.github.io/fastspice/)

Pick an example or paste a netlist, press Run, and explore the waveforms, `.meas` results,
FFT and EMC views. Nothing to install: the simulator runs on your machine as WebAssembly, not
on a server.

[![The fastspice playground showing a class-D amplifier netlist and its waveforms](docs/img/playground.png)](https://xuio.github.io/fastspice/)

fastspice runs the same `.net`/`.cir` decks as `LTspice -b` and writes the same `.log` and
`.raw` files, so your schematics, waveform viewer and scripts keep working. It is built for
people who run many simulations: sweeps, regression suites, design-space exploration and CI.
Every deck gives the same bytes on every run and at every thread count. Results are designed
to be bit-identical across platforms; this was verified on the test decks during 1.0
development (macOS arm64, Linux x86-64 and arm64, Windows x64 and arm64) but has not been
re-checked on the 1.0.3 release builds. When a deck uses something fastspice does not reproduce faithfully, it says so and
stops, instead of returning a quietly different answer.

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

## Install

Prebuilt binaries for macOS arm64, Linux x86-64 and arm64, Windows x64 and arm64, and Python
wheels, are attached to the [releases](https://github.com/xuio/fastspice/releases) of
this repository.

From source you need Rust 1.93 or newer (or Nix):

```console
$ git clone https://github.com/xuio/fastspice.git
$ cd fastspice
$ cargo build --release -p fs-cli        # binary: target/release/fastspice
$ cargo install --locked --path crates/fs-cli   # or: put fastspice on your PATH
$ nix build .#fastspice                  # or: with Nix
$ pip install ./crates/fs-py             # the Python package, built from source
```

x86-64 builds need a CPU with AVX2 and FMA (x86-64-v3).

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
$ fastspice --help                         # every option
```

Exit codes: 0 ok, 1 simulation failed, 2 usage, 3 declined (unsupported feature, with a stable
key such as `lt:elem:U`), 4 I/O error.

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

The other nine come from circuit collections that are not part of this repository. To
compare, run `fastspice -b deck.net` and `LTspice -b deck.net` on the same idle machine and
compare the `Total elapsed time` lines of the two logs. Small decks finish in milliseconds,
where process start-up dominates; no ratio is claimed for them, nor for x86-64 against
LTspice. `--jobs 8` speeds up `.step` sweeps that take a second or more by about 3x over one
thread (geometric mean of 109 decks on an x86-64 Linux server), with byte-identical output.

## Documentation

- [User guide](docs/USER-GUIDE.md): install, CLI reference, netlist support, output formats,
  EMC and analysis tools, multi-machine batch, LTspice compatibility.
- [Python package](crates/fs-py/README.md): API and build.
- [Third-party notices](THIRD_PARTY.md).

## Status

Version 1.0.3. The reference is LTspice 17.2.4 in batch mode; accuracy is checked against it
on measurements and waveforms. Platforms: macOS arm64, Linux x86-64 and arm64, Windows x64
and arm64. The full test suite is run before each release.

fastspice is not affiliated with Analog Devices or Cadence. LTspice is a trademark of Analog
Devices, Inc.; PSpice is a trademark of Cadence Design Systems, Inc.

## License

[MIT-0](LICENSE) for fastspice's own code. Third-party code in the repository keeps its
license; see [THIRD_PARTY.md](THIRD_PARTY.md). The BSIM3 and BSIM4 MOSFET models are based on
BSIM3 and BSIM4 developed by the UC Berkeley BSIM Research Group.

A multi-machine batch copies each deck and the models it includes to the worker machines.
Whether the licenses of those models allow that is your responsibility.
