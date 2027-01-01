# fastspice user guide

fastspice is a headless circuit simulator for LTspice-style netlists (and the PSpice model
libraries they include). It reads the same `.net`/`.cir` decks as `LTspice -b`, writes the same
`.log` and `.raw` files, and stops with a clear reason ("declines") on anything it does not
reproduce. This guide covers every user-visible feature.

The quickest way to see it work is the browser playground,
[xuio.github.io/fastspice](https://xuio.github.io/fastspice/): the same engine compiled to
WebAssembly, running on your machine.

[Interactive labs](https://xuio.github.io/fastspice/labs/) let you adjust a circuit and see
the result. Start with the [RC sweep](https://xuio.github.io/fastspice/optimize/rc-timing/).
Select **Compare all three modes** to time the same grid as individual decks with one worker,
individual decks in parallel, and parallel batches of `.step` points. Each mode saves only
measurements. Select a cell to simulate its waveform. The initial analytical preview contributes
nothing to the simulation count.

**Python** exports the exact list of inputs for a replay with `fastspice.Study` (custom decks
use `run_many`). **Native study** exports a circuit and a TOML file for the built-in studies.
Save both together. The native optimizer can search between grid points, and the native tolerance
sampler draws its own sequence. See sections 5.10 and 5.11.

New here? Read chapter 2, then look up your task in the table of 2.1. The four long examples of
chapter 10 go from the deck to the answer. Coming from an RF tool: [COMING-FROM-ADS.md](COMING-FROM-ADS.md).

| Chapter | |
|---|---|
| [1 Install](#1-install-and-build) | build, platforms |
| [2 Quick start](#2-quick-start) | first run, [which command for which task](#21-what-do-i-want-to-do) |
| [3 CLI reference](#3-cli-reference) | commands, options, exit codes |
| [4 Netlist support](#4-netlist-support) | cards and parts; 4.4 S-parameters of a circuit, 4.5 lossy coupled lines, 4.6 S-parameter file as a part |
| [5 Outputs and tools](#5-outputs) | 5.1 to 5.5 files and `.meas`; 5.6 and 5.7 analyses of a finished run (EMI, eye, stability, S-parameters, ...); 5.8 and 5.9 pulses and IBIS files; 5.10 optimizer; 5.11 tolerance study; 5.12 EMC tests; 5.13 memory interface |
| [6 Messages](#6-messages) | what warnings and notices mean |
| [7 Multi-machine batch](#7-multi-machine-batch) | decks on several machines |
| [8 Many runs, determinism, environment](#8-parallelism-determinism-environment) | sweeps, parallel runs, memory; 8.4 from a Rust program |
| [9 LTspice compatibility](#9-ltspice-compatibility) | what is the same and what is not |
| [10 Four workflows](#10-four-workflows-from-start-to-end) | converter with measured leads, coupled traces, IBIS link, tolerances |

## 1. Install and build

- Prebuilt binaries (macOS arm64, Linux x86-64 and arm64, Windows x64 and arm64) and Python
  wheels are attached to the [GitHub releases](https://github.com/xuio/fastspice/releases)
  as they are published.
- From source, with Rust 1.93 or newer: `cargo build --release -p fs-cli`, or
  `cargo install --locked --path crates/fs-cli` to put `fastspice` on your `PATH`.
  With Nix: `nix build .#fastspice`, or `nix develop` and then the cargo command.
- The binary is `fastspice` (`target/release/fastspice`; `fastspice.exe` on Windows). There is
  one binary for every role (simulator, batch coordinator, worker).
- Python package: `pip install ./crates/fs-py` builds it from source (needs Rust and pip;
  maturin is fetched as the build backend). The API is in
  [crates/fs-py/README.md](../crates/fs-py/README.md).
- Cross-platform bit identity was verified on the test decks during 1.0 development on macOS
  arm64 (the reference), Linux x86-64 and arm64, and Windows x64 and arm64 (MSVC); it has not
  been re-checked on the 1.3.0 release builds. x86-64 builds need an x86-64-v3 CPU (AVX2 and FMA).
- Browser: the same CLI builds for `wasm32-wasip1` and runs in a web page, single-threaded and
  without the JIT. Try it at [xuio.github.io/fastspice](https://xuio.github.io/fastspice/);
  the package and playground sources are in `web/` (build: `web/scripts/build-wasm.sh`, then
  `npm ci && npm run build` in `web/`).
- `fastspice --version` prints the version, the numerical spec (`FSSPEC-2`), the target and the
  source hash; every machine of a multi-machine batch must run the same build.

## 2. Quick start

```console
$ cat rc.net
* RC step
V1 in 0 PULSE(0 1 0.1m 1u 1u 0.3m 1m)
R1 in out 1k
C1 out 0 100n
.tran 0 1m 0 5u
.meas TRAN f1 FIND V(out) AT 0.3m
.meas TRAN a1 AVG V(out)
.end
$ fastspice -b rc.net
fastspice: 1 step(s), 2 measurement(s), 0 failed; log rc.log
$ echo $?
0
```

This writes `rc.log` (UTF-16LE, as LTspice) and `rc.raw` next to the deck. The `.log` holds the
measurements (`f1: v(out)=0.863939 at 0.0003`), the run settings and `Total elapsed time`. Open
the `.raw` in the LTspice waveform viewer or any tool that reads LTspice binary raw files.

### 2.1 What do I want to do?

| I want to ... | Use | Section |
|---|---|---|
| run a deck as LTspice does in batch mode | `fastspice -b deck.net` | 2, 3 |
| run a schematic without exporting its netlist | `fastspice -b board.asc` | 4.12 |
| sweep a value, several cores | `.step` in the deck, `fastspice -b deck.net --jobs auto` | 3, 8.1 |
| run many decks, on this or several machines | `fastspice batch *.net --jobs auto`, `--hosts ...` | 7 |
| run one deck with thousands of value sets | Python: `fastspice.Study` | 8.1 |
| let a maker's capacitor or coil model lose capacitance or inductance without editing it | `.scale X1 C=0.6` in the deck | 4.15 |
| find part values that meet my limits | `fastspice opt study.toml` | 5.10 |
| find the level at which a result crosses a limit (compression, RF immunity) | `fastspice level deck.cir --param lvl ...` | 4.8 |
| know how many boards will be good, and which part matters | `fastspice tol study.toml` | 5.11, 10.4 |
| measure a number in a waveform | `.meas` in the deck | 5.4 |
| get S-parameters, impedances or a noise figure of a circuit | `.net V1 V2` with `.ac` | 4.4 |
| write them to a Touchstone file | `fastspice -b deck.net --snp` | 4.4 |
| look at a Touchstone file, de-embed it, make it differential | `fastspice analyze sparam file.s4p` | 5.7 |
| see what changed between two exports of a board | `fastspice analyze sparam new.s50p --against old.s50p` | 5.7 |
| get C, ESR and ESL of a folder of capacitor files | `fastspice analyze sparam --parts caps` | 5.7 |
| see where a trace, via or connector leaves 50 or 100 ohm | `fastspice analyze sparam file.s4p --tdr 1` | 5.7 |
| use a measured or extracted file as a part, also in `.tran` | `.snp` card and an `X` part | 4.6, 10.1 |
| simulate lossy coupled traces or a cable | `W` part with `N=` | 4.5, 10.2 |
| use an S-parameter file in LTspice or ngspice | `fastspice snp part.s4p -o part.lib` | 4.6 |
| simulate a chip's driver and receiver | `.ibis` card and an `X` part | 5.9, 10.3 |
| see the eye diagram, with my own equalizer or a mask | `fastspice analyze eye run.raw SIGNAL` | 5.7, 10.3 |
| test a memory interface with its supply network | `fastspice ddr plan.toml` | 5.13 |
| know the loop gain and phase margin of an amplifier or regulator | `.loopgain Vname` with `.ac` | 5.7 |
| the same for a switching converter | `.fra` with an `@` part, `fastspice analyze stability` | 5.7 |
| let a converter settle once, then try many load steps or disturbances | Python: `fastspice.settle` | 8.2 |
| run circuits from a Rust program | the crate `fs-cli`: `Circuit`, `Run` | 8.4 |
| check the supply impedance of a board | `fastspice analyze impedance` | 5.7 |
| measure conducted EMI | `fastspice emi run.raw TRACE` | 5.6 |
| find the settled part of a run, jitter, distortion, noise, power | `fastspice analyze settle`, `jitter`, ... | 5.7 |

All of these work on the command line and, unless the section says otherwise, in Python
([crates/fs-py/README.md](../crates/fs-py/README.md)).

## 3. CLI reference

`fastspice --help` prints a one-screen overview: the commands, the common options, examples
and the exit codes; `fastspice` without arguments prints the same (exit code 0).
`fastspice help COMMAND` (or `fastspice COMMAND --help`) prints a command's full options,
grouped, with an `Advanced` group for the rarely needed ones; `fastspice help analyze KIND`
the options of one analysis. This section explains them.
Options apply to `run`/`-b`/`batch` unless noted. A deck file named like a command (`run`,
`batch`, `worker`, `id`, `ir`, `emi`, `analyze`, `opt`, `tol`, `emc`, `ddr`, `fft`, `pulses`, `networks`, `ibis`, `netlist`, `snp`, `completions`,
`help`) is given as `./NAME`.

A usage error prints one line, `error: ...`, a `hint:` when an option or command looks
mistyped (`did you mean '--jobs'?`), and `Run 'fastspice --help' for usage.`; the exit code
is 2. A missing deck or a directory given as deck is reported before any output file is
touched (`fastspice: I/O error: deck not found: x.net`, exit 4). On a terminal `error:` and
`hint:` are coloured unless `NO_COLOR` is set; piped output is always plain.

| Command | Meaning |
|---|---|
| `fastspice run deck.net...`, `fastspice -b deck.net...`, `fastspice deck.net...` | Simulate one or more decks (same as `fastspice batch`). |
| `fastspice batch deck.net...` | The same; the usual form for multi-machine runs (section 7). |
| `fastspice worker --listen ADDR:PORT` | A listening worker host for `tcp://` hosts (section 7). |
| `fastspice id` | Print this machine's TLS fingerprint `sha256:<64 hex>`; creates the key on first use. |
| `fastspice ir deck.net` | Print the parsed and flattened circuit (JSON) without simulating; takes `--lib`, `--no-ltspice-lib`, `--dialect`. |
| `fastspice netlist SHEET.asc [-o FILE]` | The netlist of an LTspice schematic, as every command reads it (section 4.12). |
| `fastspice emi run.raw TRACE...` | EMI receiver on a transient `.raw`: CISPR 16-1-1 pre-scan, final table and CISPR 32 verdict (section 5.6). |
| `fastspice analyze KIND run.raw\|deck SIGNAL...` | Post-processing analyses, e.g. `settle`: settled state, settle time, whole-cycle window (section 5.7). |
| `fastspice opt STUDY.toml` | Optimizer: finds part values that meet limits on `.meas` results (section 5.10). |
| `fastspice tol STUDY.toml` | Tolerance study: which part matters, how many boards will be good, how bad it can get (section 5.11). |
| `fastspice emc PLAN.toml` | EMC test plan: which tests a board passes, and by how much (section 5.12). |
| `fastspice ddr PLAN.toml` | Eye test of a memory interface: is every data line good, and what does the supply network cost (section 5.13). |
| `fastspice level DECK --param NAME --levels LIST --meas NAME --drop X` | The level of a parameter at which a `.meas` result crosses a limit (section 4.8, "Find a level"). |
| `fastspice fft run.raw TRACE...` | Amplitude spectra of a `.raw`'s traces (the web view's FFT). |
| `fastspice pulses list`, `fastspice pulses write NAME` | Standard immunity test pulses (IEC 61000-4-2/-4/-5) as `.lib` subcircuits. |
| `fastspice networks list`, `fastspice networks write NAME` | Networks and generators of EMC tests (LISN, CDN, burst, surge, ESD) as `.lib` subcircuits (section 5.8). |
| `fastspice snp FILE.sNp -o OUT.lib [dc=..] [maxerr=..] [active=0\|1]` | The `.tran` model of an S-parameter file as a SPICE subcircuit for LTspice and ngspice, or with `-o OUT.fsmodel` as a model file (section 4.6). |
| `fastspice ibis list FILE`, `ibis check FILE`, `ibis edges FILE --model NAME` | Contents, consistency and switching functions of an IBIS buffer model file (section 5.9). |
| `fastspice completions zsh\|bash` | Print a shell completion script (see "Shell completion" below). |
| `fastspice help [COMMAND]`, `--help`, `--version` | Help, version. |

`fastspice link PLAN.toml` is the eye test of a fast data link: how open the eye is in the worst case, and how often a bit is wrong (section 5.14).

### Shell completion

`fastspice completions zsh` prints a zsh completion script: subcommands, every option with a
short description, option values (`--dialect`, `--notices`, `--jobs auto|max`, `--window`,
`--limits`, `--det`, `--qos`, `--remote-raw`, analysis kinds, pulse names) and files (decks
for `run`/`batch`/`ir`, `.raw` files for `emi`/`fft`/`analyze`). It is generated from the same
tables as the help, so it always matches the binary. Install it into a directory of `$fpath`:

```console
$ mkdir -p ~/.zfunc
$ fastspice completions zsh > ~/.zfunc/_fastspice
```

and in `~/.zshrc`, before `compinit`: `fpath+=~/.zfunc; autoload -U compinit; compinit`. With a
writable first `$fpath` entry, `fastspice completions zsh > "${fpath[1]}/_fastspice"` is
enough. bash: `fastspice completions bash > ~/.fastspice-completion.bash` and
`source ~/.fastspice-completion.bash` in `~/.bashrc` (commands, options, fixed values, files).

Simulation options:

| Option | Default | Meaning and example |
|---|---|---|
| `--jobs N\|auto\|max`, `-j` | 1 | `.step` points of one deck on N threads, or several decks on N worker processes. Outputs are identical to `--jobs 1`. `auto`: one per physical core, on an Apple chip without the efficiency cores; `max`: every CPU; both stay within the CPU allocation (affinity, cgroup quota, `FASTSPICE_CPUS`). `fastspice -b sweep.net --jobs 4` |
| `--jobs-mem MIB` | 8192 | Working-memory budget of the jobs in flight; fewer points/decks run at once when it is reached (stderr says so). |
| `--jobs-report FILE` | off | One JSON line per deck of a multi-deck batch (start, admission and end time, estimate, exit code; with `--hosts`: `{i, deck, host, wall, code}`). |
| `--mode run\|ref\|check` | `run` | `run`: the fast engine. `ref`: the plain reference implementation (slow; same results). `check`: both in lockstep, exit 5 on any difference. |
| `--spec FSSPEC-2` | FSSPEC-2 | Numerical spec version; FSSPEC-2 is the only supported one. |
| `--raw-double` | off | Write the `.raw` in double precision (default: float32 values unless `.options numdgt>=7`, as LTspice). |
| `--no-raw` | off | Do not write the `.raw`. |
| `--snp[=ri\|ma\|db]` | off | Also write the S-parameters of a deck with ports as a Touchstone file, `deck.s2p` (4.4). |
| `--model-cache off\|FOLDER` | on | Where fitted `.tran` models of S-parameter files and lossy lines are kept between runs (4.6). |
| `--raw-stream PATH\|-` | off | Send the waveform as a live FSRS-1 stream to PATH (file or FIFO) or stdout instead of writing `deck.raw`; one deck only (section 5.3). |
| `--lib DIR` | none | Library search directory for `.lib`/`.include`, repeatable; searched before the local LTspice install's library folders (with `sub/` and `cmp/`, as LTspice). |
| `--no-ltspice-lib` | off | Do not search the LTspice install's library folders (host-independent runs). |
| `--dialect ltspice\|pspice\|ngspice` | from the deck | Force the main deck's dialect. |
| `--stats` | off | Per-step engine statistics on stderr and `deck.stats.json` (section 5.5). |
| `--notices all\|summary` | `all` | `NOTICE` lines on stderr: every one as it comes, or `summary`: counted per kind (`G16`, `G16-cut`, `G21`, `G6`, a device key, `core:...`, ...) with one line each at the end, `fastspice: NOTICE summary: G16: 1234 line(s) not shown ...`. For long stepped or tuned decks that print thousands of guard notices. Only stderr changes: the `.log` keeps every line, outputs are identical; `WARNING` lines are always printed. Python: `fastspice.run(..., notices="summary")`, same for `run_many`. |
| `--meas-f64` (`--meas-double`), `--meas-f32` | as LTspice | `.meas` evaluated on double or float32 values (default: the stored precision, float32 unless `numdgt>=7`). |
| `--no-lrpar` | off | No default inductor damping `Rpar = L*1e12` in `.tran` (same as `--option fs_lrpar=0`). |
| `--option KEY=NUM` | none | Append `.options KEY=NUM` after the deck's own, repeatable. `--option maxstep=1e-7` |
| `--rows-mem MIB` | 1024 | Memory for a transient's stored rows; beyond it they spill to a temporary file next to the deck. Python: always 1024, and the file is in the temporary folder (`TMPDIR`). |

Multi-machine options (section 7): `--hosts HOST,...`, `--hosts-file FILE`,
`--ssh-cmd CMD`, `--remote-raw fetch|keep|drop`. Worker options: `--listen`, `--allow`,
`--authorized`, `--no-auth`, `--cache`, `--cache-max`, `--jobs`, `--jobs-mem`.

### 3.1 Exit codes

| Code | Meaning |
|---|---|
| 0 | ok |
| 1 | simulation failed (e.g. "Time step too small", no operating point); also a stepped `.hb` run in which some steps have no solution (its outputs are complete, 4.8) |
| 2 | usage error (bad option or value) |
| 3 | declined: the deck uses something fastspice does not reproduce, or does not parse (keys on stderr) |
| 4 | I/O error |
| 5 | check-mode mismatch (`--mode check`) |
| 6 | component unavailable |
| 7 | WebAssembly builds with relaxed SIMD only: this host's multiply-add is not fused, use the plain build (the npm package does so by itself) |
| 70 | internal error |

Several decks: every deck runs; the exit code is the first failing deck's, in deck order.
Ctrl-C ends a run with the shell's usual SIGINT status 130.

## 4. Netlist support

fastspice reads LTspice syntax (`.net`, `.cir`; the netlist LTspice writes from a
schematic) including the PSpice model files LTspice decks include. It also reads LTspice's
schematics (`.asc`) themselves (section 4.12).

### 4.1 Directives

| Accepted | Notes |
|---|---|
| `.tran` `.op` `.ac` `.dc` `.noise` `.tf` | one analysis per deck, as LTspice (a second is declined `lt:analysis:multiple`; `.op` beside another one is ignored with a notice) |
| `.tran ... steady`, `.options sstol` | ends the run at its periodic steady state (4.7) |
| `.pop V(node)=level maxperiod=t` | the settled state of a switching circuit, computed (4.14); not in LTspice |
| `.tran ... save`, `start=`, `then=`, `phases=`, `inject` on a source | many runs from one settled state (4.11); not in LTspice |
| `.hb f1 [f2 ...]` | harmonic balance: the settled state under one or several tones, as a spectrum (4.8); not in LTspice |
| `.hb f osc=V(node)` | the frequency, amplitude and spectrum of an oscillator (4.8); not in LTspice |
| `.ac ... hb` | the small-signal sweep on the `.hb` solution instead of the operating point, with sidebands (4.9); not in LTspice |
| `.noise ... hb` | output noise and noise figure while the large signal of the `.hb` card is on, phase noise of oscillators (4.10); not in LTspice |
| `.net ... hb` | large-signal S-parameters: each port driven at its own level and frequency (4.8); not in LTspice |
| `.four` (`.fourier`) | Fourier table in the `.log` |
| `.meas` (`.measure`) | FIND/WHEN/DERIV, MAX/MIN/PP/AVG/RMS/INTEG, PARAM, RISE/FALL/CROSS/LAST/TD |
| `.step` | parameter sweeps with `list`, linear, `dec`/`oct`, and `.step param X file=values.txt`: the values from a text file, separated by blanks, commas or lines, with unit prefixes (`4.7k`) and netlist comments (`*`, `;`), no `{}`; run in rising order, each value once; a name with a blank in quotes; the file is found like an `.include` file. Checked against LTspice 26.2.1 for macOS (it refuses a file with a single value, which runs here); LTspice 17.2.4 for macOS does not take `file=` |
| `.fra` with `@` devices | LTspice frequency-response analysis; also writes `deck.fra_<n>.raw` files. With `.step`: one result per step (section 5.7, `stability`) |
| `.net`, `.lin`, `.sp` | S, Z, Y and H parameters of the `.ac` run (4.4) |
| `.loopgain Vname`, `.loopgain V1 V2 dm` (or `cm`) | fastspice only: the loop gain of the `.ac` analysis at a voltage source, as column `loopgain(vname)` (5.7, "Loop gain probe") |
| `.param` (`.params`) `.func` | expressions, user functions |
| `.include` (`.inc`) `.lib` `.hdl` | `.lib` file sections; `--lib` adds search directories |
| `.savebias FILE` | writes the node voltages of the operating point to a text file, as LTspice does ("A saved bias point" below) |
| `.wave FILE BITS RATE TRACE ...` | writes traces of a `.tran` as a sound file ("Sound files" below) |
| `.loadbias FILE` | reads such a file as `.include` does, which is what LTspice does: its `.nodeset`/`.ic` lines (and any other card) act |
| `.heat PART foster=...` | the part heats itself: its junction temperature follows from its loss and its cooling (4.13); not in LTspice |
| `.scale PART... C= R= L=` | factors on the C, R and L inside a subcircuit part (4.15); not in LTspice |
| `.model` `.subckt`/`.ends` `.global` | |
| `.snp` | names an S-parameter file for X parts, wired by position or by port name (4.6); not in LTspice |
| `.ibis` | names an IBIS file for X parts (5.9); not in LTspice |
| `.options` (`.option`, `.opt`) | LTspice option keys and fastspice's own, which begin with `fs_`; an unknown key or an invalid value is declined (`lt:option:<key>`). `baudrate` (the eye display of LTspice's waveform window) is ignored with a `NOTICE`; the eye diagram is `fastspice analyze eye` (5.7) |
| PSpice decks: `.AUTOCONVERGE`, `.EXTERNAL`, `.TRAN/OP`, `.TRAN ... SKIPBP`, `nom.lib` | only in a deck read as PSpice (its first lines name PSpice, or `--dialect pspice`). `.AUTOCONVERGE`, `.EXTERNAL`, the `/OP` of `.TRAN` and the options `ADVCONV` `STEPGMIN` `PREORDER` `THREADS` `EXPAND` `LIBRARY` `LIST` `NODE` `OPTS` `NOMOD` `NOPAGE` steer only PSpice's own solver or its reports: they are not used, and one `NOTICE` names them. `RELTOL`, `ABSTOL`, `VNTOL`, `GMIN`, `ITL1`, `ITL2`, `ITL4`, `TNOM` count as in every deck; every other option is declined by its name. `SKIPBP` is `uic`. A `nom.lib` (`nom_pspti.lib`) that is not there, PSpice's own models, is a `NOTICE`; a part that no file defines is an error (`--lib DIR` names the folder of the library) |
| `.ic` `.nodeset` `.temp` `.save` `.print` | without `uic`, `.ic` holds its nodes in the operating point and the first transient step releases them. A fast release is resolved. `.print` items follow LTspice's rules (some patterns declined `lt:print:item`) |
| `.softstart s` | scale of `softstart(a, b)` in `.param` and in the value of a V or I source: `a` when it exceeds `s`, else `b`, at most `s` (without the card `s = 1`); a plain number, the first card counts |
| `.machine` `.state` `.rule` `.output` | LTspice state machines |
| `.end` `.title` | |

Ignored with a `NOTE` in the `.log` (no effect on results, as in a batch LTspice run): `.backanno`,
`.probe`, `.text`, `.width`, `.plot`, `.alias`/`.endalias`.
An unknown dot card is an error.

**A saved bias point.** `.savebias FILE [internal] [temp=T] [time=T [repeat]] [step=N] [DC1=V]
[DC2=V] [DC3=V]` writes one line `.nodeset V(a)=... V(b)=...` with all node voltages; LTspice and
fastspice read each other's files.

- Without `time=`: the operating point. `time=1m`: the first time point from 1 ms on; with `repeat`
  the last one of 1 ms, 2 ms, ...
- With `.step`: the last step, or `step=N`, counted from 0. With `.temp`: the last temperature, or
  `temp=T`. With `.dc`: the first point, or the one nearest to `DC1=` (`DC2=`, `DC3=` for the
  second and third source); in a `.dc temp` sweep `temp=T` does the same.
- `internal` changes nothing (LTspice also writes the nodes inside its device models; ours have
  other names, so they are left out).
- A run without such a point (`uic`, a time after the end, a step that does not exist) writes no
  file and says so.
- A name in a folder that does not exist (a deck from another computer): a `WARNING`, no file, and
  the run goes on.
- An existing file is replaced only if it is an earlier `.savebias` file. Runs from Python write
  none; the browser package returns it in `result.files`; a batch with `--hosts` runs these decks on
  your own computer.

`.loadbias` only gives the solver a place to start: it finds the operating point of *this* deck from
there. That helps where the operating point is hard to find, and it picks the state of a circuit with
several (a latch). It does not continue an earlier run: the currents in inductors, the time and the
states inside the devices are not in the file. For that use `.tran ... save` and `start=` (4.11). If
names in the file are no nodes of the deck, a `NOTICE` gives the number that fit; if none fits, a
`WARNING`.

**Sound files.** A V or I source plays a `.wav` file, and `.wave` writes one:

```text
V1 in 0 wavefile="speech.wav" chan=0
.wave "out.wav" 16 44.1k V(out) I(R1)
.tran 2
```

- Input: 8, 16, 24 or 32 bits or 32-bit float, any rate, any number of channels. `chan=` counts from
  0; a channel that the file does not have is its last one, with a `WARNING` (as LTspice). Full scale
  is 1 V (or 1 A): 16 bits give code / 32768; float values are taken as they are. To scale, use an E
  or B source.
- Between the samples the source follows straight lines, with a time point on every sample; after the
  last sample it keeps its value. In the operating point it has the first sample, or the DC value if
  the card gives one. So a long file makes a long run: 44100 time points for each second.
- A damaged or cut file ends the run with the place (`byte 40: 8 bytes announced, 3 are there`).
- Output: BITS from 1 to 32, RATE in samples per second, one channel for each trace, `V(node)` or
  `I(element)` as they are named in the `.raw`. The first sample is at the start of the written data
  (`tstart`); values between two time points lie on a straight line. LTspice takes no extra time
  points for it and neither does fastspice: give `.tran` a maximum step well below 1/RATE.
- Values beyond 1 V or 1 A are cut there. LTspice does that silently; here a `WARNING` gives the
  number of samples and the largest value.
- With `.step` the file has the last step. An existing file is replaced only if it is a `.wav` file
  that the deck does not play itself. Python, browser and `--hosts`: as `.savebias`.

### 4.2 Elements and models

| Letter | Element |
|---|---|
| R C L K | resistor, capacitor, inductor (LTspice `Rser`/`Rpar`/`Cpar` forms), coupling |
| V I | independent sources: DC, AC, PULSE, SINE, EXP, SFFM, PWL (two points at one time are a vertical edge: the value before it at that time, the one after it from there on; `PWL REPEAT FOREVER` only in `.hb`), `wavefile=` (a sound file, 4.1) |
| E F G H | controlled sources (`POLY`, `VALUE`, `TABLE`, `LAPLACE` forms as LTspice) |
| B | behavioural source `V=`/`I=` (functions below), also with `laplace=H(s)`: `B1 y 0 V=V(a)*V(b) laplace=1/(1+s*1m)`; the expression is the input of H, not together with `R=`, `ic=`, `NoJacob` or `ddt`/`idt`/`delay` in it. One that jumps, like `if(V(a)>V(b),1,0)`, switches at the instant of the crossing (chapter 6, "Comparators") |
| D | diode, LTspice ideal diode |
| Q | BJT (`NPN`, `PNP`, `LPNP`) |
| J | JFET (`NJF`, `PJF`) |
| M | MOSFET: level 1, 2, 3; level 17 of SIMetrix files (below); BSIM3 (level 7, 8, 49); BSIM4 4.6.1 (level 14, 54); VDMOS |
| Z | IGBT (`NIGBT`, `PIGBT`), as LTspice 26 (below); all analyses but `.hb` |
| S W | voltage/current-controlled switch (LTspice `SW`/`CSW`, PSpice `VSWITCH`/`ISWITCH`) |
| T | lossless transmission line |
| O | LTspice's lossy line (`.model ... LTRA`), also as an RC line without L (4.5); all analyses |
| W with `N=` | lossy coupled lines from R, L, G, C per metre (4.5); all analyses |
| X with a `.snp` card or an `.sNp` file | an S-parameter file as a part (4.6); all analyses |
| P | port `P1 a 0 port=1 z0=50`: a voltage source with `z0` in series (4.4); with a `CPL` model a coupled lossy line (4.5) |
| X | subcircuit; driver or receiver of an IBIS file (5.9) |
| A | LTspice A-devices (below) |
| N | Verilog-A module via `.hdl` |

**A coil on a magnetic core with hysteresis**, LTspice's card for transformers and chokes that saturate.
It is in the released programs, the Python wheels, the npm package and the playground. A program built from
the public source refuses it by name (`lt:elem:L:core`).

```
L1 a 0 Hc=16 Bs=0.44 Br=0.1 A=25u Lm=20m Lg=0.1m N=100
```

| | |
|---|---|
| `Hc` `Bs` `Br` | coercive field (A/m), saturation and remanent flux density (T) of the core material; `Br` below `Bs` |
| `A` `Lm` | cross section (m^2) and length of the magnetic path in the core, without the gap (m) |
| `Lg` | length of the air gap (m), 0 if left out |
| `N` | number of turns |
| `Rser` `Rpar` `Cpar` `ic` `m` | as for other coils; `Rser` is 0 if left out |

A number that is missing or impossible stops the run, with its name. An inductance in front of them is ignored
with a warning, as in LTspice.

- `.tran`: the core remembers where the field turned, also in small loops and through `save` and `start=` (4.11).
  It starts unmagnetized, on the initial curve at the current of the operating point.
  `I(L1)` is the current; the energy lost per period is the integral of `V(a)*I(L1)` over a settled period.
- `.op`: a short. `.ac`, `.noise`, `.net`: the slope of the initial curve at the operating point.
- **Loops that are not centred on zero** (direct current, ripple, a start): the path is within about 5 % of LTspice's,
  but the hysteresis LOSS of such a loop can be up to 1.6 times LTspice's. Both are models, not measurements; the log
  has a `NOTICE`. Centred loops, saturation and the gap agree with LTspice.
- **Not in the model**: losses that rise with the frequency (eddy currents, excess loss) and the temperature. At
  100 kHz a real core loses more than this one.
- Refused: `K` with this coil (as in LTspice), `.hb`, `Lser`, `Flux=` together with core data. `.ic I(L1)=` is refused
  too: write `ic=` on the coil.

A transformer is the coil beside an ideal transformer. Switched on where the mains voltage is zero, this one
takes 66 A for a moment and 0.1 A after a second:

```
V1 mains 0 SINE(0 325 50)
R1 mains a 4                   ; winding and mains
L1 a 0 Hc=40 Bs=1.7 Br=1.1 A=1.2m Lm=250m N=600
E1 s 0 a 0 0.1                 ; 10:1, the voltage
V2 s sec 0
F1 a 0 V2 0.1                  ; the current back
R2 sec 0 20                    ; load
.tran 0 1 0 100u
```

A core that saturates without hysteresis: `L1 a 0 Flux=...`, for example `Flux=1m*tanh(x/2)` with `x` = the current.

Other letters (e.g. `U`) are declined: `lt:elem:U ... element type U is not
supported`. An unsupported MOSFET level declines `lt:model:<type>:level<n>`, a MESFET (`Z` with an `NMF` or `PMF`
model) `lt:model:nmf` or `lt:model:pmf`.

- A `T` line that resonates without any loss (one end shorted or driven by a bare voltage source, the
  other open, no resistor anywhere) should keep its wave for ever. In `.tran` it does not quite: when
  the time steps repeat unevenly, because something else in the circuit switches faster than the
  line's delay, the wave grows by up to 0.04 % per round trip, 12 % in 500 delays (LTspice 17.2.4
  loses 35 % of it in the same circuit). Give the line its real loss: a series resistor of 0.1 % of `Z0`
  (50 mOhm at 50 Ohm) is enough. Where nothing forces uneven steps, a max step of 1/20 of
  the delay keeps the wave too. A line with a matched end is not affected.
- **Verilog-A.** Variables that keep a value between time points (latches, peak detectors,
  counters) change only at accepted points.
  - `@(initial_step)` also runs at t = 0 of a `.tran ... uic`. With an analysis list
    (`@(initial_step("tran"))`) it runs only in those analyses.
  - Integer parameters round a real value to the nearest integer (`k=2.7` is 3).
- **Laplace sources** with a pole in the right half plane (`1/(1-1u*s)`, usually a sign error) run
  as written, with a `NOTICE: device lt:laplace:unstable`.
- **Delays in a Laplace source.** `exp(-s*T)` with a constant T >= 0 runs in `.tran` too, alone or in sums
  and products with fractions of polynomials in `s`:

  ```
  .param Ts=10u
  E1 d 0 LAPLACE {V(ref)-V(i)} = {4*exp(-s*Ts)*(1-exp(-s*Ts))/(s*Ts)}   ; computing time and zero-order hold
  E2 y 0 x 0 Laplace=exp(-s*50n)/(1+s*1u)                               ; dead time and low pass
  ```

  The delay is exact, not a Pade form or an FFT of the impulse response (LTspice): edges come out as
  they went in, and T may be far shorter than the time step. `(1-exp(-s*T))/(s*T)` is the mean over the last T
  (zero-order hold, moving average); it has the gain 1 at 0 Hz and does not drift. Powers of it up
  to 4 run too (the filters of a delta-sigma converter). Before the start of the run the input counts as constant.
  With a delay the input must be a sum of voltages and currents, for a B source with `laplace=` too; put a product or a constant offset into a B source of its own before it.
  Refused in `.tran`, with the reason: `sqrt(s)`, `tanh(s)` and the like (some run as a sum, next point); `exp()` of anything but `-s*T`;
  a delay below 0; a pole at s = 0 that does not cancel; a delay in the denominator. For the last one close the loop in the
  circuit: `y = u/(1+k*exp(-s*T))` is `E1 y 0 VALUE={V(u)-k*V(x)}` with `E2 x 0 y 0 Laplace=exp(-s*T)`.
  `.ac` and `.op` take all of these.
- **Skin effect and other functions of `sqrt(s)` or `ln(s)` in `.tran`.** `Laplace=1/(1+sqrt(s*1u))` and the
  like run as a sum of about 60 first-order terms with weights >= 0, so the part stays stable. The log
  says so (`lt:laplace:pole-sum`). The sum is within 0.1 % of H(s) at three frequencies per decade from 1 Hz to
  10 GHz, else the function is refused. `E` and `G` need a finite value at s = 0, as in LTspice.
- **`U` with a LAPLACE model (SIMetrix files).** `U1 p n cp cn M VOLTAGE_MODE=0` with
  `.model M LAPLACE EXPR="1/(k*sqrt(S/(2*PI)))"` is the current `H(s)*V(cp,cn)` from p to n, for coils
  whose resistance or inductance depends on the frequency. `.ac` is exact, `.tran` runs as above. An infinite
  value at s = 0 (a coil) counts as the one at s = 1e-11 in the operating point, almost a short. `LOG` is
  read as the natural logarithm, with a warning; `LN` and `LOG10` are clear. Voltage output and other
  words in the model than `EXPR`, `CONV_N` and `IMPULSE_*` are refused, also `exp(-sqrt(..))` of a lossy
  line in `.tran` (use `O` with an LTRA model).
- **Model name of a resistor or capacitor.** It stands before the value (`R1 a b RMOD 100`). The
  model's `R` (`C`) multiplies the value, and its `TC1`/`TC2` apply. After the value
  (`R1 a b 100 RMOD`), LTspice ignores the model name and the rest of the line. fastspice does the
  same in an LTspice deck, with the warning `lt:elem:R:model-ignored`. In PSpice and ngspice decks,
  and for a resistor line of a PSpice library in any deck, both orders mean the same. One exception
  is a model whose own `R` (`C`) is not 1: an ngspice deck uses the resistor's value alone, every
  other case is declined (`lt:elem:R:model`).
- **`T_ABS`** in a resistor, D, Q or M model is the absolute temperature of its devices in C.
  `.temp` and temperature sweeps do not move them.
  - LTspice decks: an instance `temp=` wins over it. Level-2, BSIM3/BSIM4 and VDMOS models have no
    `T_ABS` in LTspice; there it is ignored with the warning `lt:model:M:t_abs-ignored`.
  - PSpice decks and libraries (a PSpice library follows PSpice in any deck): it also holds on
    level-2 and VDMOS models. Together with `temp=`, and on BSIM3/BSIM4, it is declined
    (`lt:model:<D|Q|M>:t_abs`).
  - ngspice decks: declined on every D, Q and M model.
  - `T_REL_GLOBAL`/`T_REL_LOCAL` are declined.
- A diode model with `N` of 0.1 or less is a diode almost without a drop, as chip models use it. Its
  drop follows `N`; its `IS` changes with the temperature as with `N=1`, so that it also blocks at
  125 °C. A WARNING names the model. With `N` a little above 0.1 the formula takes `IS` to senseless
  values when hot: above 1e9 A the run stops with an error, also inside a part with `.heat`.
- `T_MEASURED` in an R, D, Q, J or level 1 to 3 M model (vendor files) is the temperature its values
  were measured at, the same as `TNOM` on that card. A card with both declines, as does an ngspice deck.
- Level-3 MOSFET models of vendors: `N` (slope of the bulk junctions), `RDS` (drain-source shunt),
  `RG` and `RB` (resistances at the gate and the bulk pin) are used. `CAPOP` is ignored with the
  warning `lt:model:MOS3:capop-ignored`: it selects a gate capacitance model of other simulators.
  `IS=0` (levels 1 and 3) is a bulk junction without current. LTspice 26 accepts `N` at level 3 but does not
  use it: the forward current of the body diode of such a model differs from LTspice's.
  `PBSW` in a PSpice file is the potential of the sidewall capacitance; in other files it is ignored, as in LTspice.
- `.options Thev_Induc=1` takes away the 1 mOhm that an inductor without `Rser=` has, as in LTspice.
- Ignored as in LTspice, with the warning `lt:model:param-ignored`: `TCV`, `TLEV` and `TLEVC` on D models,
  `DIOMOD`, `TEMP` and `XQC` (no warning for `XQC=1`) on level 1 and 3 and `LETA`, `WETA`, `VDD` and `XPART` on
  level 3 MOSFET models. `TCV` moves the breakdown voltage with the temperature in other programs: at the
  model's own temperature nothing changes.
- A `VSWITCH` model with `RON`, `ROFF`, `VT` and `VH` and nothing else is a switch with hysteresis, on above
  VT + VH and off below VT - VH, like `SW` (warning `lt:model:VSWITCH:hysteresis`). LTspice ignores VT and VH.
  In a PSpice file `VT` alone makes this kind (RON 1 Ohm, ROFF 1e12 Ohm, VH 0 when left out); a negative `VH` means
  `VON` = VT + |VH| and `VOFF` = VT - |VH|. Without `VT` the switch works between `VON` (1 V) and `VOFF` (0 V) with ROFF 1e6 Ohm, and
  a `VH` is ignored with a warning. `ISWITCH` with `IT` and `IH` works alike. No `gmin` lies across these switches. A `TD` other than 0 declines with `VT`; without it, it is ignored with a warning.
- `.model M NMOS (LEVEL=7 TNOM=27)` with more parameters after the bracket is read as if the brackets were
  blanks. LTspice 26 refuses it.
- `N` (slope of the bulk junctions), `RG` and `RB` are used on level-1 MOSFET models too, as in LTspice 26.
- `TREF` on a D model card is its `TNOM`, like `T_MEASURED`.
- `LEVEL=17` on an `NMOS` or `PMOS` card (also `LEVEL=7` with `CGDMAX`, `CGDMIN`, `XG1CGD`, `XG2CGD` or `VTCGD`)
  is SIMetrix's power MOSFET: level 1 with absolute values (no `L`, `W`), `TC1RD` and `TC2RD` for `RD`, and a
  gate-drain capacitance that goes from `CGDMIN` (off) to `CGDMAX` (on). It follows the public manual.
  LTspice does not know this level.
- `LIMIT(VDS)=(*, 55)` on a model card, a limit for SIMetrix to watch, has no effect here (notice `sx:model:limit`).
- `R1 a b 0.55 -2e-3 1e-5`, exactly three plain numbers without `R=` or `TC=`, is the value, TC1 and TC2,
  with the warning `lt:elem:R:value-tc1-tc2` (LTspice 26 refuses the line). Clear is `R1 a b 0.55 TC=-2e-3,1e-5`.
  Of exactly two numbers the second one is TC1 when it is at most 0.1 in size and smaller than the first
  (`R1 a b 1183 3.569e-3`, the same warning); else the last one is the value, as in LTspice 17 (warning
  `lt:elem:R:value-replaced`).
- Library files written for SIMetrix or SIMPLIS are read when a deck includes them: `vars:`, `.var`, `.if {...}`,
  `.while`, `.node_map`, and files that begin with `.SIMULATOR SIMPLIS`. Set the variables of a part on its X line:
  `X1 a b PART vars: USEIC=0`. A `.model` or `.param` inside `.if` belongs to the instances that take the branch. Many coils have `USEIC=1 IC=0` by default: a `.tran` then starts with no current in
  them, `USEIC=0` starts from the operating point; `.op`, `.ac` and `.dc` do not use it. A variable that only the maker's schematic sets is refused, and the message names
  all of them. Cards of this kind in the deck itself are refused: put the model into its own file. For
  the parts of SIMPLIS files see *Circuits written for SIMPLIS* below.
- `.LICENSE_FEATURE` in such a file is not used (one `NOTICE`): it asks the original program for a licence.
- `IFF(c, x, y)` is `IF(c, x, y)`, with `&&` and `||` (and, or) in its arguments: files written for SIMetrix use it.
- `ICMODE=` on C and L (files written for SIMetrix) is accepted when its value is 0 in every analysis:
  `IC=` then acts only with `uic`. Any other value declines (`lt:elem:<C|L>:icmode`).
- `G1 a b Q={expr}` and `B1 a b Q=expr` are a charge between a and b, like `C1 a b Q=expr`: the current from
  a to b is the derivative of the expression, and an operating point has none.
- Sources written as `G1 a b cur='expr'`, `E1 a b vol='expr'`, `G1 a b chg='expr'` (a charge) and functions
  written as `.param f(x)='expr'` are read. Inside `cur=`, `vol=` and `chg=`, `pwr(x,y)` keeps the sign of x;
  every other function is LTspice's, so `sqrt` or `log` of a negative number may differ from the program
  the file was written for. Next to such sources a bare name as the value of an R, C or L is a parameter
  (`C1 a b cgs0`, warning `lt:elem:RCL:bare-name-value`).
- LTspice 26 refuses `ICMODE=`, `Q=` on G and B, `cur=`, `vol=`, `chg=` and `.param f(x)=`: a deck with them runs
  here but not there.
- `E1 a b FREQ {V(in)} = (1k,0,0) (1Meg,-40,-90)` (also on G) is a table of frequency, size and phase, in dB and
  degrees unless `MAG`, `RAD` or `R_I` stands before the rows. As in LTspice, the size in dB is linear in
  log f between two rows, the phase linear in f, and the first and last row hold outside the table.
  A warning (`lt:abm:freq:range`) says when an analysis uses that. Three things differ from LTspice:
  - `.op`, `.dc` and the operating point of `.ac` use the size of the first row as a real gain, with the sign of
    its phase nearer to 0 or 180 degrees. LTspice ignores the table there (gain 1).
  - Phases that all lie within +-180 degrees are read without the jumps from 180 to -180.
  - `.tran` declines (`lt:abm:freq:tran`), and so does `DELAY=`, which LTspice ignores. For S-parameters in
    `.tran` use the file itself (4.6).
- `.subckt L1 a b params: N 10 Ue {899}`: after `params:` the `=` may be missing, as SIMetrix allows (warning
  `sx:subckt:param-without-equal`; LTspice 26 refuses it).
- `table[x1, y1, x2, y2](x)`, SIMetrix's way of writing it, is `table(x, x1, y1, x2, y2)`: outside the table the
  value of its end holds.
- `.end` in an included file closes a `.subckt` that is still open there, with the warning
  `syntax:subckt-closed-by-end`, and reading goes on after it, as in LTspice 26.
- `OFF` on a D line is accepted and not used (a note says so): it is a hint for the first iteration only.
- `Rpar=0` on a C is no `Rpar`, as in LTspice. An L of 0 H is its `Rser` alone (1 mOhm by default), with the
  warning `lt:elem:L:zero`; LTspice 26 does that in `.ac` and fails in `.op` and `.tran`.
- **Coupled inductors that cannot exist** are declined:
  - a pair coupled by two K lines (`lt:elem:K:multiply-defined`; also an error in LTspice);
  - three or more inductors whose k are too large for each other, for example 0.8 and 0.8 without
    the third K (`lt:elem:K:not-positive`). LTspice runs them to infinity. k = 1 is fine.
- **`IC=` on elements.** On C and L it acts without `uic`, as in LTspice. An ngspice deck uses it
  only with `uic`, as ngspice does, and says so (`ng:elem:ic-without-uic`). `IC=` on Q, M and J is
  ignored, as in LTspice; in an ngspice deck with `uic` it is declined (`ng:elem:ic-uic`).
- **A bare number on D, Q, J and M cards** is read as in LTspice.
  - Directly after the model name it is the area (`Q1 c b e mod 3 IC=0.2 5`). An M has no area.
  - After `IC=` it is one more value of `IC=`: two on Q and J, three on M.
  - Any other bare number (`Q1 c b e mod IC=0.2 5 3`, `temp=27 3`) is ignored with the notice
    `lt:elem:<D|Q|J|M>:extra-value`. As in LTspice, everything after it on the card is ignored too,
    also an `m=2`. The notice names the ignored text.
  - `IC=` on a D, and on a VDMOS without `uic`, has no effect in LTspice and here (notice
    `lt:elem:<D|M>:ic-unused`). A VDMOS with `IC=` and `uic` is declined.
- **PSpice assertions**: a parameter whose value is `ERROR(condition, "message")` or
  `STOP(condition, "message")` (in `.subckt ... PARAMS:` and `.param`) is checked for every
  instance, also when nothing reads it. A true condition stops the run with `ps:assert:error`, the
  instance and the message. A false one does nothing. Declined are a condition that cannot be
  evaluated, an assertion inside a larger expression, one whose value is read
  (`ps:expr:assert-*`), and any assertion in an ngspice deck (`ng:expr:assert`). Strings elsewhere
  in expressions are a syntax error.
- In a PSpice file `^` is the power in every expression (`{2^3}` = 8; in an LTspice file only in `VALUE=` and `LAPLACE`, elsewhere the
  exclusive or). `^` and `**` go from left to right after the sign (`{-2^2}` = 4, `{2^3^2}` = 64), and
  a negative base counts with its size, as in `PWR` (`{(-2)**3}` = 8; `PWRS` keeps the sign). Between two conditions `^` is the exclusive or. `STP(0)` is 1, and `TABLE(x, ...)` sorts its points.
- In a PSpice file `K`, `Q` and `E` are ordinary parameter names without a value of their own: write the number. `PI`, `TEMP`, `GMIN` and `VT`
  (kT/q) have one when no `.PARAM` gives it.
- In a PSpice file a coil without `Rser` and `Rpar` is ideal; LTspice's 1 mOhm holds in LTspice files. This goes file by file: a
  vendor library written for PSpice has ideal coils in an LTspice deck too, and a notice counts them. LTspice adds 1 mOhm to each lead of
  such a power MOSFET, 2 mOhm in all: a part of 4 mOhm then looks like 6 mOhm.
- A name that a subcircuit of a PSpice file does not define is the `.PARAM` of the deck, also in `PARAMS: DM={DM}` (warning
  `ps:param:caller-or-global` when the calling subcircuit has another value). If only the calling subcircuit has it, that
  value is used with the warning `ps:param:caller-scope`: better pass it on the X line.
- `OPTIONAL: node=default` in a `.SUBCKT` line of a PSpice file: an X line may leave these last nodes out. The default node must
  be 0, a `.GLOBAL` node or a `$G_` node. `TEXT:` parameters are read over; the digital parts that use them are refused.

LTspice A-devices: gates (`BUF`, `AND`, `OR`, `XOR`), `SCHMITT` triggers, flip-flops (`DFLOP`,
`SRFLOP`), `COUNTER`, `PHASEDET`, `PWMLATCH`, timers and oscillators (`TIMER`, `EXTOSC`) as used
in LTspice's controller models, `OTA`, `VARISTOR`, `SAMPLEHOLD`, `MODULATOR` and `DAC5`. A type
or parameter fastspice does not cover (e.g. `INV`, `MODULATE`, `MODULATE2`, `OTA2`) is declined
with `lt:adev:<DEV>` or `lt:adev:param:<param>`.
In a `.dc` sweep a `SCHMITT` keeps its state from point to point. Flip-flops, `PHASEDET` and `SAMPLEHOLD` stay at their start
state there (0 or `ic=`); LTspice lets their outputs follow the inputs. Use a slow ramp in `.tran` for them.

Behavioural expressions (`B` sources, `{...}` parameters, `.func`): `abs sqrt exp ln log log10
sin cos tan asin acos atan atan2 sinh cosh tanh asinh acosh atanh hypot min max limit pwr pwrs
pow sgn u stp uramp int floor ceil round buf inv uplim dnlim ddt sdt idt delay absdelay table
if`, the arithmetic, comparison and logic operators, `time`, `V()`, `I()`. In `B` sources also
`smallsig()` (1 in `.ac` and `.noise`, else 0) and the random functions `rand(x)`, `random(x)`
(smooth) and `white(x)` (smooth, between -0.5 and 0.5), one number per integer part of `x`.
Corners at known times are never stepped over: a `table(time, ...)`, a comparison with the time such as
`if(time>1m & time<1.003m, 5, 0)`, and `u`, `uramp`, `sgn`, `abs`, `min`, `max`, `limit` of it, each with an argument that is
linear in `time`. LTspice loses such a pulse when it is shorter than the time step. Periodic forms
(`sin(w*time) > 0.5`) still need a maximum time step shorter than the pulse.
LTspice's random numbers are not known: fastspice uses its own, uniform and the same in every run,
and says so (`lt:func:rand`). The `COUNTER` parameter `pseudo` works the same way
(`lt:adev:COUNTER:pseudo`). Compare averages and spectra of such circuits with LTspice, not single
values.

The JFET ionization current (`Alpha`, `Vk`) flows in saturation only (PSpice's equation). LTspice
keeps the last saturation value outside it, which depends on the path of its iteration; a notice
(`lt:model:JFET:alpha`) marks such a model.

**IGBT.** `Z1 c g e model [area] [m=] [off] [temp=]` with `.model name NIGBT(...)` is Hefner's published model with the
parameters of LTspice's help: `Agd Area BVf BVn Cgs Coxd Jsne Kf Kp MUn MUp Nb Tau Theta Vt Vtd Wb subthres Kfn Afn tnom`.
It has the tail current at turn-off, the gate charge plateau, breakdown and the leakage current. A clamped
inductive half bridge has the switching energies of LTspice 26 to 0.4 %.

- The reference is **LTspice 26** (Windows and Mac). LTspice 17.2.4 for the Mac takes `Vt`, `Kp`, `Kf`, `Theta` and
  `subthres` from the card without a word and computes with 0, 1, 1, 0, 0: far too much current.
- `Area` on the `Z` line replaces the area of the model; `m=` puts devices in parallel.
- `Vt` of a `PIGBT` counts with its sign: one that blocks at 0 V has a negative `Vt`. Without it (default +4.7 V) it
  conducts at 0 V, as in LTspice 26, and a `NOTICE` says so.
- Only `Vt`, `Kp` and kT/q follow the temperature, as in LTspice. `Tau` does not: for hot switching losses give the
  hot value, e.g. `Tau={...}` with `.step`.
- `tnom=` on the card is used. LTspice's help lists it, but no version acts on it.
- Currents: `Ic(Z1)`, `Ig(Z1)`, `Ie(Z1)` (`Id` and `Is`, the names of 17.2.4, are read as `Ic` and `Ie`).
  `.noise` has the shot noise `V(z1.sid)` and the flicker noise `V(z1.fid)` of the collector current; with `m=4` it is that of
  four devices (LTspice: of one).
- The collector current at 1 V with the gate off is up to 9 % smaller than LTspice's, and `.ac` of a blocking IGBT differs by up
  to 15 %: here both follow the published equations.
- `Vtd` may be negative, as on many vendor cards: the gate-drain capacitance keeps its full value until the drain is `-Vtd` above
  the gate.
- A `PIGBT` is the mirrored `NIGBT` of the same card. LTspice 26 agrees at low voltage only: at -300 V its gate-drain
  capacitance has grown to 1750 pF (here it falls to 17 pF, as that of the `NIGBT`), and with the gate off it conducts 0.5 A
  (here 3 uA, as the `NIGBT`; default card).
- Words the model does not have (vendor files carry some) are ignored with a `NOTICE`, as in LTspice. `ic=` on a `Z` line is
  refused.
- The model has no diode from emitter to collector: add one, as in LTspice.
- `.hb` and what builds on it (`.ac ... hb`, `.noise ... hb`) refuse an IGBT: use `.tran ... steady` (4.7). `emc` does so by itself.

**Circuits written for SIMPLIS.** A file with the line `*?@ Start SIMPLIS` near its top (the vendor libraries carry it) may use
the basic parts of SIMPLIS. They run in the ordinary engine, with `.tran` as for any other deck. Read are: `L` and `C`, here without
LTspice's hidden 1 mOhm; `R`, `C`, `L` of straight lines (`VPWLR`, `IPWLR`, `PWLC`, `PWLL`); `S` switches (`VCSW`, `ICSW`) and `Q`
switches (`VCQPOS`, `VCQNEG`, `ICQPOS`, `ICQNEG`); multipliers and dividers (`MULTIPLIER`, `MULTx_DIVy`, `MULT_THEN_DIV_BY_SQUARE`);
sources with named parameters (`SAW TRI SQU PUL SIN COS EXP PWL`); the logic parts `!D` (`INV COMP XOR ANDk NANDk ORk NORk SRFF
CLK_SRFF CLK_JKFF CLK_DFF CLK_TFF LATCH`); `.INIT`.

- A parameter that is missing or not known is refused by name, never skipped.
- `EXP` falls from the value it has reached, not from its end value as LTspice's `EXP` does.
- `IC=` of a switch is a suggestion: it counts only while the control lies inside the hysteresis at the start.
- A flip-flop with S = R = 1 keeps its state (LTspice's `SRFLOP` resets). Flip-flops in a row on one clock shift by one place per
  edge. `DELAY=` moves every pulse, also one shorter than the delay; without it a part switches at once.
- A ring of logic parts with a delay starts from its `IC=` values: a warning says that there is no operating point. A ring without
  any delay and without a stable state stops with an error: give one part a `DELAY=`.
- `PUL` takes `DRATIO=`, or `T_RISE= T_FALL= PWIDTH=`, where `PWIDTH` is the time at `V2` without the edges.
- Finished netlists are read as well: `X1 a b SUBCKT=name`, `S1 cntl_var_type=N num_cntl_items=2 a b c d MODEL=name`. A `DELAY=`
  of a switch other than 0 is refused.
- `F` and `H` may name any element for their current, also a resistor or a switch (`F1 a b !R1 2`).
- Vertical edges take 1 ps. A square wave with `DELAY=0` starts at `V2`: its first edge counts as done.
- `.TRAN 10m 2m`, the larger time first, runs to 10 ms and keeps the result from 2 ms on (`tstop tsave`).
- `.POP TRIG_GATE=X1.!D1 TRIG_COND=0_TO_1 MAX_PERIOD=10u` finds the settled state as `.pop` does (4.14), from one edge of that logic
  part to the next; `POP_ITRMAX`, `POP_OUTPUT_CYCLES` and `POP_CONVERGENCE` are its `passes`, `cycles` and `tol`. Options that
  only say what is printed or kept are named in one `NOTICE`.
- `.AC DEC 25 100 200k` beside `.POP` gives the answer of the settled circuit (4.14, `.ac` with `.pop`), from sources like
  `VAC 11 5 AC 1 0`. Give a `.TRAN` a file of its own.
- A main file needs no marker line when it has a `.POP TRIG_GATE=`, an `.INIT` or the option `PSP_NPT`.
- A `Q` switch of `LEVEL=2` conducts `GAIN` times the control above its opening threshold, at most what `RSAT` and `VSAT` allow,
  and blocks backwards. `IFLOW=` is read only where it says the same as the level: `BIDIR` with `LEVEL=1` and `VSAT=0`, `UNIDIR`
  with `LEVEL=2`.
- Refused: `COS` with `OFF_UNTIL_DELAY=YES` and a delay, `!T`, `M-L1-L2`, another `LEVEL` or `IFLOW`, four-quadrant multipliers.

**Digital parts of these files.** Read are gates (`d_and d_or d_xor d_buffer`), flip-flops (`d_dff d_tff d_srff d_jkff`),
latches (`d_srlatch d_srlatch_en d_dlatch`), counters (`d_up_counter d_down_counter d_updown_counter`), constants (`d_constant`),
pulses (`d_pulse`) and comparators of two numbers (`d_d_comparator`). A net between digital pins only is a logic state: `V(net)`
shows 0 or 1, not a voltage. At any other node an input has a resistance and a threshold with hysteresis (an open one is unknown;
an open set or reset is off), an output is `VOL` or `VOH` behind `ROUT`; an output changes at once, without a rise time. A pulse
shorter than the delay of a part does not come through. A clock edge counts only when the data stand for `SETUP_TIME` before and
`HOLD_TIME` after it, the enable for `ENABLE_DELAY` before it, and the clock pulse lasts `MIN_CLK`; otherwise the state stays as
it was.

Digital parts with plain cards (`A1 [a b] y model`) also run: gates, `d_buffer d_inverter`, `d_dff d_tff`, `d_pullup d_pulldown` and
the bridges `adc_bridge adc_schmitt dac_bridge` (an `adc` also between two nodes, `%gd a b`). Where such a part meets an analog
node, a bridge is put in: the models `<family>_adc` and `<family>_dac`, so include the library that has them. An input between its
two thresholds is unknown (`V(net)` 0.5).
A `d_logic_block` works by the text between `.file name` and `.endf` that its model names: registers, tables and assignments. In
it, outputs that are switched off (`.EN`), `DEVICE[]`, `BITWISE=` and tables that can be written are refused by name, and so is a text whose
registers feed each other without end.
Open collector, tristate and `STORED_DELAY` are refused by name.

### 4.3 Declines

A deck that uses something fastspice does not reproduce exactly is not run: fastspice exits 3,
prints one line per finding on stderr and writes the short `.log` LTspice writes for a rejected
deck (`Fatal Error: <finding>`):

```console
$ fastspice -b an_ac_ac2.net
fastspice: declined:
  lt:analysis:multiple at /path/an_ac_ac2.net:6: a second analysis card .ac: LTspice stops ("Previous analysis already found: .ac dec 5 1 1k")
$ echo $?
3
```

The key (`lt:<area>:<item>`) names the feature; the message says why. Common prefixes:
`lt:elem:`, `lt:model:`, `lt:option:`, `lt:adev:`, `lt:print:`, `lt:tran:`, `lt:ac:`, `lt:dc:`,
`lt:fra:`, `lt:lib:`. What to do: rewrite the construct (e.g. a supported model level), or run
that deck in LTspice.

### 4.4 S-parameters (`.net`)

A deck with ports and an `.ac` sweep gives the S, Z, Y and H parameters of the network between
the ports. Three ways to write the ports are read. All mean the same network; one deck uses one of them.

```
* LTspice's .net, two ports          * a list of V sources with Rser=, any number of ports
V1 in 0 AC 1 Rser=50                 V1 in 0 AC 1 Rser=50
Rl out 0 50                          V2 o1 0 Rser=50
.net I(Rl) V1                        V3 o2 0 Rser=75
.ac dec 50 10meg 1g                  .net V1 V2 V3
                                     .ac dec 50 10meg 1g

* port elements and .lin (Xyce)      * RF ports and .sp (ngspice)
P1 in 0 port=1 AC 1                  V1 in 0 AC 1 portnum 1
P2 out 0 port=2 z0=75                V2 out 0 portnum 2 z0 75
.lin                                 .sp dec 50 10meg 1g
.ac dec 50 10meg 1g
```

- In the list form the port number is the position in the list. In the other two it is the given number;
  the numbers must be 1 to N, each once.
- Reference impedance: `Rser=` of the source (or `z0=` on the `.net` card for all ports); `z0` of a port
  element or RF port, 50 ohm if missing. LTspice's own form uses `Rin=`/`Rout=`, else `Rser=` or the
  resistor, else 1 ohm with a notice.
- A port element and an RF port are voltage sources with `z0` in series in every analysis, also
  `.op` and `.tran`: the open port shows the full source voltage, the matched one half of it.
- File options of `.lin` are ignored with a notice: a deck does not choose the name of an output file.
- LTspice cannot run decks with `P ... port=`, `portnum`, `.lin` or `.sp`. Use the list form for a deck that
  must open there too: LTspice then computes the first port only.

**Results.** The `.raw` gets one column per parameter, named after the source of port 1:

| Columns | |
|---|---|
| `S11(v1)` `S21(v1)` ... | S for the reference impedances of the ports; `S21` is the wave out of port 2 for a wave into port 1 |
| `Z11(v1)` .. `Y11(v1)` .. | Z in ohm, Y in 1/ohm (from two ports on) |
| `H11(v1)` .., `Zin(v1)` `Yin(v1)` `Zout(v1)` `Yout(v1)` | two ports only; `Zin` has the other port terminated in its z0. One port: `S11`, `Zin`, `Yin`. More than two: `Zin1`, `Zin2`, ... |
| `K(v1)` `mu1(v1)` `mu2(v1)` `Gmax(v1)` | with `stab=1` on a two-port `.net` card: stability factors and maximum gain in dB |
| `NF(v1)` `NFmin(v1)` `Rn(v1)` `Gopt(v1)` | with `noise=1` on a two-port card: noise figure and its minimum in dB, noise resistance in ohm, best source reflection coefficient (complex) |

From ten ports on the two numbers are separated: `S10_2(v1)`. The `.log` lists the ports with number, name and reference impedance:

```
.net v1: 3 ports: 1 v1 50, 2 v2 50, 3 v3 75 ohm
```

**Noise figure.** `.net V1 V2 noise=1` (also `.lin noise=1`, and `.sp dec 50 10meg 1g 1` with
ngspice's `donoise` flag) adds the noise of a two-port. Port 1 is the source, port 2 the load.

- `NF` is for a source with the reference impedance of port 1. For another source reflection
  coefficient `G`: `F = Fmin + 4 (Rn/z0) |G - Gopt|^2 / ((1 - |G|^2) |1 + Gopt|^2)`, with `F` and `Fmin`
  as ratios, `10^(NF/10)`.
- The source is always at 290 K, as the noise figure is defined; the circuit has the temperature
  of the deck, 27 C by default. So a matched 10 dB attenuator shows 10.135 dB, and exactly
  10 dB with `.temp 16.85` (290 K).
- The noise sources are those of `.noise`. The resistors that belong to the ports (`Rser=`, the
  resistor of `I(Rl)`) are left out; bias and load resistors inside the network count.
- A device whose noise is not modelled (OTA, `Flux=` inductor, MOS level 2 and 3, BSIM3, BSIM4) stops
  the run, as in `.noise`; without `noise=1` the deck runs. Lossless lines, Laplace sources, logic
  A-devices and `Q=` capacitors have no noise, as in LTspice.
- Without transmission from port 1 to port 2 `NF` is infinite and the other three are NaN, with a notice.

**Touchstone file.** `fastspice -b filter.net --snp` also writes `filter.s2p` (`.s3p` for three
ports, and so on) for other RF tools. The numbers are exactly those of the `.raw`: real and
imaginary part, or with `--snp=ma` / `--snp=db` magnitude or dB and the angle in degrees.

- **0 Hz.** A sweep that leaves out 0 Hz, as every `.ac dec` does, gets one more row there, computed around the same
  operating point. Who uses the file in `.op` or `.tran` (4.6) then need not guess that value. The row is only in the
  file: `.raw`, `.log` and `.meas` keep the points of the sweep, and the noise parameters have no row at 0 Hz. Where S has
  no value at 0 Hz the row is left out and a notice says why. That is so when a port depends on the voltage of a node that
  only capacitors hold, for example a MOSFET gate behind a coupling capacitor without a bias resistor.
- Return loss, stability, gains, de-embedding and mixed mode: `fastspice analyze sparam` (5.7).
- `.net V1 V2 hb` on a `.hb` solution: large-signal S-parameters, see 4.8.
- Several `.net` cards give one file each, `filter.v1.s2p`; a `.step` run `filter.step1.s2p`, ...
- The file is Touchstone version 1. Only ports with different reference impedances need version 2
  (a notice says so); some programs cannot read that.
- With `noise=1` the file ends with the noise parameters (NFmin, Gopt, Rn). With a `.save` card
  this needs `NFmin`, `Rn` and `Gopt` on it.
- `--snp` replaces only files it wrote itself, and never a file that a deck of the run reads: such a
  run is refused before it starts. It needs the `.raw`, so it does not go with `--no-raw`
  or `--raw-stream`, and with a `.save` card all S-parameters must be on it.
- Python: `fastspice.run("filter.net", vectors="all").sparam` has `.f`, `.s`, `.z`, `.y`, `.h`, `.z0` and
  `.write("filter.s2p")` (the points of the sweep, without a row at 0 Hz), with noise also `.nf`, `.nfmin`, `.rn`, `.gopt`; `fastspice.SParams.read(path)` reads such a file. In the browser the file is among the
  downloads of the run.

Notes:

- `.save S21(v1) V(out)` keeps only the named columns. `.meas` reads them:
  `.meas ac il FIND db(S21(v1)) AT 100meg`, `.meas ac bw WHEN mag(S21(v1))=0.5 FALL=1`.
- The network is everything in the deck except the terminations: the `Rser=` of a source and the
  resistor of `I(Rl)` belong to the port, any other resistor to the network. `AC` values do not
  matter for these columns.
- Z does not exist for a lone series element, Y not for a lone shunt element. Such values are NaN
  with a notice. LTspice writes a very large number there. S always exists.
- Names, order and values are those of LTspice for its own form of the card. For a list of
  sources LTspice computes only the first port.
- A nonlinear circuit is linearized at its operating point, as in every `.ac` run.

### 4.5 Lossy coupled lines

A `W` card with `N=` is a line of N coupled conductors over a reference, in the syntax of the public
IBIS-ISS specification. Without `N=` it stays the current-controlled switch. LTspice cannot run it.

```
* constants                                      * a table over frequency
W1 a1 a2 0 b1 b2 0 N=2 L=0.12 RLGCMODEL=pair     W1 a1 a2 0 b1 b2 0 N=2 L=0.12 FILE="pair.rlgc"
.model pair W MODELTYPE=RLGC N=2
+ Lo=350n 70n 350n  Co=120p -9p 120p
+ Ro=5 0.5 5  Rs=6e-4 6e-5 6e-4  Gd=1.5e-11 -1e-12 1.5e-11
```

- Nodes: N conductors and the reference of the first end, then the same for the second end. `L=` is the
  length in m. `temp=` sets the temperature of the thermal noise.
- Matrices are per metre in SI units (H, F, ohm, S; `Rs` ohm/sqrt(Hz), `Gd` S/Hz), lower triangle row by row,
  coupling terms of C negative (Maxwell form). `Lo` and `Co` are required, `Ro Go Rs Gd` are 0 if missing.
- R(f) = Ro + sqrt(f) Rs with the matching internal inductance. G(f) = Go + f Gd with the C(f) that belongs to
  this loss: C is `Co` at 1 GHz, near which board makers state Dk and Df, and falls by 2.9 % per decade for a
  loss tangent of 0.02. f Gd holds within 1 % from 1 Hz to 15 GHz; outside the loss is smaller (6 % at 100 GHz,
  since a loss that grows without end has no C that belongs to it). A line with `Gd` > 0 says so in the log.
- `I1(W1)`, `I2(W1)`, ... are the currents into the nodes in the order of the card (the reference nodes have none).
- `.ac` uses the exact line, not a fit of its response. With a table R, L, G and C are those of the table at its rows,
  and between two rows a curve through both. `.noise` has one column per line.
- `.tran` needs a causal fit of the table. The log gives its largest errors at the rows: of the waves, of R and of the
  attenuation. A warning above 10 % means that the losses in `.tran` are not those of the table (R that falls with the
  frequency cannot be fitted); `.ac` is right then.
- `.tran` uses a passive model of the line (its delays plus poles) up to a highest frequency: `fmax=` on
  the card, else the end of the table, else the larger of 1000 / stop time and 1 / the fastest source edge. An
  error of the model above 1e-2 in S, or a model that cannot be made passive, stops the run.
- **Read the `.log` after the first run**: its `lossy line` lines give the highest frequency, delay and attenuation of the
  modes, Zc (for a pair also Zdiff and Zcomm), the largest S error of the model, and all warnings. The terminal shows
  only the warnings.
- Any number of conductors and of different delays works. The time of the fit grows with the conductors, the
  delays and the band. On one core 8 conductors take up to about 20 s, 16 conductors three to six minutes and 32
  conductors (six different delays) five minutes, with less than 200 MB. Usually a conductor needs only its nearest
  neighbours on each side. A fit of more than about ten seconds is announced with the expected time on one core
  of a PC of 2019 (a new one needs about half of it), and at a terminal the time so far is shown; Ctrl-C ends it.
- A line without a conductance to ground (`Go` = 0) has none in the model either: an open end keeps its DC voltage.
- An edge faster than 1/fmax gives a notice, one faster than 0.5/fmax a warning. A vertical step of a PWL source
  counts as an edge of 1/1000 of the delay of the line, at least 1 ps. Edges made inside the circuit (by a switch,
  logic, an IBIS driver, a transistor or a B source behind a slow source) are not seen by this rule: set `fmax=`
  to 1 / that edge. A circuit with switches, A parts or IBIS parts and no `fmax=` gets a notice.
- Crosstalk smaller than the S error of the model (typically 1e-3 of the swing) is not resolved.
- The model is checked for passivity at many frequencies and phases of the delays, not proven passive between them.
- No step is longer than the shortest delay, so a short line in a long run costs many points. Lines below a
  sixth of a wave at the highest frequency (1 rad) have no delay in the model and do not limit the step.

The table file is plain text:

```
# rlgc 1
conductors 2
unit f Hz  R ohm/m  L H/m  G S/m  C F/m
# f   R11 R21 R22   L11 L21 L22   G11 G21 G22   C11 C21 C22
0     5 0.5 5       ...
1e5   ...
```

The first three lines are required as shown (the units are fixed); one row per frequency, numbers without
suffixes. Ten rows per decade and a row for 0 Hz are recommended. L in the row `0` has almost no weight: a table
computed from R = Ro + sqrt(f) Rs has no true L there and may repeat `Lo` or the next row. Without a row for 0 Hz the log
warns and gives the R and G that are used there. Models of lines are kept for later runs (4.6). From Python:
`fastspice.write_rlgc("pair.rlgc", f, R, L, G, C)` with arrays of the shape K x N x N; it checks symmetry and
signs.

| message | meaning |
|---|---|
| `line:not-causal` | L(f) does not belong to R(f), or C(f) not to G(f), so the waves would be wrong by more than 5 % over the length (a warning from 1 %). Usual cause: a field solver wrote L or C as a constant. `causal=RG` on the card keeps R and G and computes L(f) and C(f) from them, equal to the table at its highest frequency |
| `line:dc-row` | no row for 0 Hz, and the other rows do not fix R or G there: add the row `0` |
| `line:definite`, `line:semidefinite`, `line:maxwell` | matrices that no passive line can have; the message names matrix and frequency |
| `line:file-missing`, `line:file` | the table is not found, or cannot be read |
| `line:frequency`, `line:rows` | its frequencies do not rise, or it has fewer than 4 rows |
| `line:model-error`, `line:model-passive` | no `.tran` model within 1 %, or none that is passive: another `fmax=` helps in most cases |

**LTspice's own lossy lines** run on the same element:

```
O1 in 0 out 0 cab                                P1 a1 a2 0 b1 b2 0 pair
.model cab LTRA(R=10 L=250n C=100p len=0.5)      .model pair CPL R=5 0 5 L=350n 70n 350n G=0 0 0
                                                 + C=120p -9p 120p length=0.5
```

- `O`: R, L, C, G per unit length, `len` = 1 if missing. Lines with L and C, RC lines (no L) and RG lines. LTspice stops
  when G stands together with L or C; here such a line runs, with a notice. `REL`, `ABS`, `NOCONTROL`, `LININTERP`,
  `COMPACTREL` and the other keys that steer LTspice's convolution have no effect. Currents `Ia(O1)` to `Id(O1)` as
  for the `T` line. No thermal noise, as in LTspice (a notice says so).
  An RC line in `.tran` follows the exact solution; LTspice 17.2.4 gives about 0 V or huge values for our test line,
  while its `.ac` of the same line is right.
- `P`: the matrices are upper triangles row by row (11 12 13 22 23 33), the order LTspice reads; a `W` line has lower
  triangles. `length=` may stand on the card. In LTspice only `.op` and `.tran` work with it, here all analyses.
- `fmax=` may stand on both cards, for decks that need not run in LTspice.

### 4.6 S-parameter file as a part

A Touchstone file (`.s1p`, `.s2p`, ..., version 1 or 2) can stand in the circuit like a subcircuit. In a schematic
use a symbol with the prefix `X`; LTspice draws such a deck but cannot run it.

```
X1 vdd 0 "cap.s2p" dc=open M=4     the file on the line of the part
```

What stands on several parts, or needs a shorter line, gets a name with a `.snp` card:

```
.snp CONN "connector.s4p" dc=thru
X1 a1 a2 b1 b2 CONN                every port against ground (N nodes)
X2 a1 a2 b1 b2 gnd2 CONN           common reference node last (N+1 nodes)
X3 p1 n1 p2 n2 p3 n3 p4 n4 CONN    a pair of nodes per port (2N nodes)
X4 vdd 0 CAP M=4                   four equal parts in parallel, port by port
```

| On the `.snp` card, or after the file on the `X` line | |
|---|---|
| `dc=` | S at 0 Hz: `open`, `short`, `thru` (each port wired to its partner), or `(S11, S12, S21, S22)`, real values row by row, which may use parameters. Without it the file decides (below) |
| `active=1`, `active=0` | the part has gain, or it has none. Without it the data decides |
| `maxerr=0.05` | largest error of the `.tran` model, 0.01 to 0.1. Without it 0.03 |
| `ports="names.txt"` | names of the ports, for wiring by name (below) |

- A file on the `X` line works in all forms of this section, also with ports by name and in a subcircuit. Its name ends in
  `.s1p`, `.s2p`, ... or `.fsmodel`; quotes are needed when it has spaces. A subcircuit or `.snp` card of exactly this name goes first.
- All analyses work: `.op`, `.dc`, `.tf`, `.ac`, `.noise` and `.tran`. `.ac` and `.noise` use the data of the file,
  `.tran` a model that is fitted to it.
- **Read the `.log` after the first run.** Everything fastspice has to say about a file is there, as `NOTICE` and `WARNING`
  lines that begin with `S-parameter file`. The terminal shows only the warnings, once per deck. What is said of more
  than three files in the same words is one line, `S-parameter files a.s2p, b.s2p, c.s2p and 297 more: ...`; a number
  that differs between them is there as a range, in a warning with the two files at its ends.
- The reference impedances come from the file and may differ per port. `M=` may be an expression.
- `I1(X1)`, `I2(X1)`, ... are the currents into the ports (with `M=` of all parts together).
- The form of Xyce is read too: `YLIN name p1 n1 p2 n2 MODEL` with `.model MODEL LIN TSTONEFILE=file`.

#### Ports by name

A board with many ports is safer to wire by name. When a new export has its ports in another order, the wiring stays right:

```
.snp BOARD "board.s50p"
X1 BOARD VIN=(in,0) VOUT=out "U1 VDD"=(a,b) 7=c rest=open
```

- `fastspice analyze sparam board.s50p --names` lists the ports and prints this `X` line with every port, to fill in.
- `PORT=(p,n)` gives both nodes of a port, `PORT=p` only one: the other is ground, or the node of `ref=gnd2`. **For a port
  between two pads write both nodes.** S-parameter files do not say which of their ports are of this kind.
- `PORT` is a name (upper or lower case; in quotes when it has spaces or signs) or the number of the port. In quotes it
  is always a name. Ports called `M`, `ref` or `rest` need quotes or their number, because `M=`, `ref=` and `rest=` have a meaning here;
  beside a file on the `X` line also `dc`, `active`, `maxerr`, `fmax` and `ports`.
- An unknown name, a port wired twice and a name that two ports share are errors. So is a port that is left out, unless
  `rest=open` is there: then the others stay open.
- When the ports have names, the `.log` lists the node at each of them, also for a part wired by position:
  `x1 (board.s50p): 1 VIN = in, 2 VOUT = out, ...`. Read it once to see that nothing is swapped. (At most three parts per file.)
- The names come from comment lines before the data: `! Port[1] = VIN`, `! Port 1: VIN` or `! Ports: 1=VIN, 2=VOUT`.
- `.snp BOARD "board.s50p" ports="names.txt"` takes them from a second file with one line per port, `1 = VIN`, and
  lines of comment that begin with `*`, `;`, `#` or `!`. It must name every port. Names that contradict those in the
  S-parameter file are an error.
- `ports=` also takes the port map that ADS writes beside its results: `design_dfs.cti` or `metadata.xml`.

#### A board with its capacitors as one smaller file

A study of a load often needs only a few ports of a board, and its capacitors stay as they are. Then save the board with the
capacitors fitted, once, and use that file. Here a board with six ports and three capacitors (files measured from the
line to ground: port 1 at the board, port 2 open) becomes a file with three ports:

```
* fitted.cir
.snp BOARD "board.s6p"
.snp C10U "c10u.s2p" dc=thru
.snp C1U "c1u.s2p" dc=thru
.snp C100N "c100n.s2p" dc=thru
XB BOARD VIN=in "U1 VDD"=u1 C1=a C2=b C3=c "U2 VDD"=u2
X1 a nc1 C10U
X2 b nc2 C1U
X3 c nc3 C100N
VIN in 0 AC 1 Rser=50
VU1 u1 0 Rser=50
VU2 u2 0 Rser=50
.net VIN VU1 VU2
.ac lin 201 1meg 1g
.end
```

`fastspice -b fitted.cir --snp` writes `fitted.s3p`; its ports are named after the sources: `XB BOARD vin=in vu1=u1 vu2=u2`.

- Sweep the frequencies of the board's file (here 201 points from 1 MHz to 1 GHz), so that nothing is interpolated.
- Check it once: `.ac` with a current source at `u1`, with the whole board and with the small file. Here the voltages at
  all three ports agree within 2e-12.
- The small file has a row at 0 Hz (4.4), so `.op` and the start of `.tran` need no `dc=`. That row is as good as the values that go
  into it: the run above warns that `board.s6p` has none at 0 Hz and names the resistances it takes instead.
- Between 0 Hz and its first point the small file knows nothing. Here 1 A into `u1` gives 6.98 mV at 1 kHz with both, and at 300 kHz
  6.87 mV instead of 6.89 mV; other capacitors can be further off. `.ac` warns: `it has no points between 0 Hz and 1 MHz, and its low
  end does not fix S there`, and `.tran` asks to `check that row`. If that range matters, take a board file that starts lower, or keep the
  capacitors as parts of their own.

#### What the file does not say

- **0 Hz.** `.op`, `.dc` and the start of `.tran` need S at 0 Hz. It is taken from `dc=`, else from the row at 0 Hz, else
  from the lowest points, with a warning:

  ```
  WARNING: S-parameter file cap.s2p: no value at 0 Hz; continued from the low end: port 1 to 2: open (S within 3.4e-6). ...
  ```

  If the lowest points do not show the value, the most likely one is taken: open for a part that acts as a
  capacitor there, else the resistance they lead to. The warning then says `taken as most likely`, with the reason.
  Check it, and write `dc=` if you know the part. A capacitor of low impedance (10 uF from 10 MHz on) is seen by its
  reactance, which rises towards 0 Hz, if the file has the digits for it. Where the rise is so small that it could be an
  error of the measurement, a warning gives the capacitance it would mean. A capacitor that acts only far below the first
  point cannot be seen.

  The resistances in these messages: `port 1 to 2` is what lies between the ports, `ports 1, 2 to ground: 5.000 mohm`
  what lies from each to ground with the other ports open. A capacitor to ground has to say `nothing to ground`.

  Noise in the file limits what a small resistance can be known to: at 50 ohm, noise of 1e-4 is about 10 mohm. The messages give this
  as `port 1 to 2: 7.763 mohm +- 7.1 mohm` (two standard deviations, from the noise that the points at the low end show). A large
  resistance reads `512.000 kohm (the noise allows all above 250 kohm)`. If more than 20 % of a small one is uncertain, a warning says
  `the noise of the data hides how large a small resistance is at 0 Hz`: set it with `dc=` if it matters. A file with fewer than 20 points
  does not show its noise.
  The loss of a capacitor at its resonance is limited in the same way, and no warning says so: with noise of 1e-4, 5 mohm can come out
  as 3.5 mohm. Measure such parts with the shunt method, or take the maker's file without noise.
- A row at 0 Hz that the other points do not lead to is used, with a warning (`check that row`).
- **Between two points** S follows a smooth curve through the points around, for a line with its delay taken out before. A
  line needs about 6 to 10 points per turn of the phase, a filter 3 to 5 points in its passband. With fewer a warning
  names the frequency and the error: `the points are too far apart near ...`. With `.tran` it says from which frequency on
  (`the points are too far apart from about 1.2 GHz on`): take more points there, best with linear steps, or a file that ends
  below. A supply plane has a resonance every few tens of MHz at 2 to 3 GHz; 200 logarithmic points do not show them, 200
  linear ones do.
- **Below the first point** S goes to the value at 0 Hz as a real part does: a capacitor stays that capacitor. If the lowest
  points do not fix this curve, a warning says how uncertain S is; use a file that starts lower. The file cannot show a value that
  changes down there: a ceramic capacitor of 100 nF measured from 1 MHz on can have 5 to 7 % more at 1 kHz.
- **Above the last point** `.ac` keeps the last value, with a warning.
- **Noise**: a passive part has the thermal noise of its losses at the temperature of the deck, a two-port file with a noise
  block has that noise. An active part without one has no noise of its own, so the result is a lower bound, and a warning
  says so. `active=1` makes a part active whatever its data shows. Noise values that no two-port can have (NFmin below 0 dB, |Gopt| of
  1 or more, Rn far too small for NFmin and Gopt) are left out, with a warning; with a slightly too small Rn the nearest possible
  values are used, also with a warning.
- **Gain.** A file with gain that transmits differently in the two directions (an amplifier, a transistor) counts as an
  active part. One that transmits alike in both counts as a passive part with a measurement error, unless most of
  the band has more than 10 % gain. A warning says what was taken.
- **Large boards.** A file is read and prepared once, however many parts, `.step` points or decks of one process use it. A
  board with 100 ports, 201 points and 300 capacitor files takes about 2 s before the first frequency.
- **Format errors.** `*` instead of `!` before the data, comments in quotation marks (`"! ..."`), and a typographic minus sign
  are read, with a notice. Anything else that breaks the format stops with the line number.
- **No option line.** If exactly one comment before the data holds a complete one (`!# Hz S RI R 50`), it is used, else the
  defaults (GHz, S, MA, 50 ohm). A warning says which.
- **Frequency unit.** If the heading of the columns names another unit than the option line (`# HZ S MA R 50`, then
  `!MHZ S11(MAG/ANG) ...`), the option line counts, and a warning names both. If the heading is right, correct the option line.

#### The model for `.tran`

The model is a sum of poles, corrected so that a passive part never delivers energy. It is fitted once per file and kept
for later runs (below). The log always says how good it is:

```
NOTICE: S-parameter file conn.s2p: model for .tran: order 24, error 5.6e-3 (max, S12 at 5 GHz), ...
NOTICE: S-parameter file conn.s2p: model for .tran: largest singular value 1.001259 before and 1.000000 after the correction, ...
NOTICE: S-parameter file conn.s2p: model for .tran: band 12.5 MHz to 5 GHz, 401 points; delays above 40.000 ns cannot be told ...
```

For a part that transmits alike in both directions the error is counted from the mean of S12 and S21, which removes part of the
noise of a measurement. Counted from the file itself, the model of a noisy file is up to about 1.17 times further off.

| Weighted error of the model | |
|---|---|
| up to 1 % | runs |
| 1 to 3 % | runs, with a warning: the error, where it is, and the frequency from which on the model leaves the data |
| above 3 %, or a single value of S off by more than 0.1 | refused, unless the file contradicts itself (below) (`snp:tran`). If a larger limit helps, the message names it: `maxerr=0.041 on the card accepts the model as it is, with a warning` |
| above 10 % | refused |

- **What to do about a refusal.** The message gives the reason. If the lower part of the band has a model, it names the frequency:
  cut the file there. A file with more points or less noise gives a closer model. If the message names two points between which the fit
  goes far above 1, the phase of the part turns too much from one to the next: more points there. `maxerr=` is right for a noisy measurement
  when the top of the band does not matter: the model is still made passive, and the warning says how far off it is.
  From `maxerr=0.03` on a single value may be off by 0.15. `maxerr=0.01` refuses everything above 1 %.
- **A file that contradicts itself** shows an S that no passive part can have: values cut to exactly 1, a calibration
  error, an answer before its cause. No model can follow it closely. If the model is about as near as any passive
  part can be, it runs up to an error of 10 %, with a warning:

  ```
  WARNING: S-parameter file conn.s2p: model for .tran: the file contradicts itself: every passive causal part is at least 5.4e-2 away from its S, most at S22; the model is off by 5.9e-2, ...
  ```

  How near this is to the real part is unknown: measure or simulate it again if the result matters, and do not use
  such a file in a supply path. A phase that runs backwards over the band points to a wrong sign or a wrong
  column; the refusal names the entry. A file that was measured from one side only (S12 and S22 are 1) is refused.
- **Parts with gain** are not made passive. The model is tested with 10 and 500 ohm at the ports. If it would oscillate there
  and the file does not show that, a model with less gain above the band is taken; if none helps, a warning says so, and above
  1 % error the run stops. Other loads and reactive ones are not tested: an oscillation in `.tran` can come from the
  model, so check it with `.ac`. A resonance between two points, which nothing in the file shows, stops the run for a part
  with gain; for a passive part it is a warning. The file itself can hint at one: `the file seems to have a resonance at ... that is
  narrower than the frequency grid`. That is a warning; a file with finer points around that frequency settles it.
- **Small impedances.** S hardly shows the milliohms of a large capacitor, a shunt or a power rail: an error of 0.0003 in S
  is 30 mohm. The fit follows them by themselves as far as the noise of the file allows, and the log compares them:

  ```
  NOTICE: S-parameter file cap.s2p: model for .tran: small Z and Y, model (data): port 1 to 2: C = 10.00 uF (10.00 uF); port 1 to 2: R = 2.999 mohm (3.000 mohm) at 2.239 MHz, ...
  ```

  | Off by more than | warning | refused |
  |---|---|---|
  | C or L of the lowest frequencies | 5 % | 20 % |
  | R or \|Z\| at a resonance | 20 % | 80 % |
  | frequency of a resonance | 5 % | never |

  If the message of a refusal names a value for `maxerr=`, the file runs with it, with a warning. That is right for a signal
  connection near 50 ohm, not for a supply path. Without a value in the message `maxerr=` does not help.
- **Fast edges.** The file says nothing above its last frequency `f_max`. A source edge faster than `1/f_max` gets a notice, one
  faster than `0.5/f_max` a warning. More points do not help, a higher last frequency does. For the same reason the voltage
  peak of a switch that interrupts the current of an inductive S-parameter part is not to be trusted: add the
  capacitance or the clamp of the real circuit.
- **Time.** Most fits take less than a second. One that may take more than ten seconds is announced with the expected
  time; at a terminal lines show that it still runs, and Ctrl-C ends it. After about five minutes of work on one core
  a model within the limits is taken as it is. There is no limit on ports, points or poles: 24 ports with 200 points take about
  20 s on one core, 64 ports with 400 points about 10 minutes and 1 GB; more cores shorten it. Measured files of that
  size can take far longer and several GB. With so many ports the error is up to about 1 %. Shorter: cut the file at the
  highest frequency you need.

**Long lines.** A sum of poles needs about two poles per turn of the phase. A file of **one uniform line** gets a real delay instead
when its phase turns more than 4 times, or when poles do not follow it: a cable or trace with equal ends, two ports, or
four ports of two equal coupled conductors (in any port order). The log names delay, impedance and loss:

```
NOTICE: S-parameter file cable.s2p: model for .tran: uniform line with a real delay: 9.998 ns, 50.0 ohm, 4.17 dB at 10 GHz (poles alone would need about 200)
NOTICE: S-parameter file cable.s2p: model for .tran: order 8/18/4, error against the file 1.4e-3 (max, S11 at 40 MHz), ...
```

- No time step is longer than the delay. This form was checked with files computed from exact lines, not with measured cables.
- A long file that is no such line (pads or connectors at its ends, two different lines in a row) stays with its
  poles. With more than 100 of them a warning says that the run is slow. Better: give pads and connectors files of their
  own, and the line as `W` with `N=` (4.5) or in its own file; or cut the file at a lower frequency.
- A long line and a small impedance in one file (a supply plane with a long trace): the time steps add a resistance to
  the small impedance, up to `(2 pi f h)^2/12` times the reference impedance at the frequency `f` with steps `h`, for example
  16 mohm with 50 ohm and 100 points per period. Use smaller steps or a file for each part.

#### Capacitors from their maker's files

Such a `.s2p` file was measured in one of two ways, and each needs its own connection:

```
X1 vdd 0 "cap_series.s2p" dc=open M=4      part between port 1 (at the rail) and port 2 (at ground)
X2 vdd nc2 "cap_shunt.s2p" dc=thru M=6     part from the line to ground (shunt-through): port 2 left open
```

- Which one is it? The notes of the file say so, and `fastspice analyze impedance cap.s2p` tells it from the data (in series
  S11 + S21 = 1 at every frequency, in shunt S21 - S11 = 1). `... cap.s2p series` or `... cap.s2p shunt` shows the impedance of
  the part (5.7). It must be capacitive at low frequencies, with the nominal value.
- The other connection is wrong without looking wrong: a series file with both ports at the rail carries no current, a
  shunt file with a port at ground shorts the rail. The log warns about both. Do not tie both ports of a shunt file to
  the rail: with `dc=thru` the current between them has no solution at 0 Hz.
- **Not in such files**: the loss of capacitance with DC voltage and temperature (a ceramic capacitor can lose more than half
  at its rated voltage), and the inductance of your pads and vias. Take the file for your bias if there is one, and add the
  mounting inductance in series.
- Shunt-through files are the better ones for low impedances, series files for high ones.

#### The model as a subcircuit or as a file

`fastspice snp` writes the `.tran` model without running a deck:

```
fastspice snp filter.s2p -o filt.lib dc=thru               a subcircuit for LTspice, ngspice and fastspice
fastspice snp connector.s4p -o connector.fsmodel dc=thru   a model file for the .snp card
```

`dc=`, `active=` and `maxerr=` mean the same as on the card. An existing file is replaced only if this command wrote
it. A file without a model for `.tran` is refused (exit code 3, nothing is written).

**Subcircuit** (`.lib`, `.sub` or `.cir`): R, C, E and G parts with plain numbers. It has the name of the output file. A deck for LTspice,
and the same one for ngspice:

```
* LTspice                                 * ngspice
.include filt.lib                         .include filt.lib
V1 s 0 PULSE(0 1 1n 0.2n 0.2n 4n 10n)     V1 s 0 PULSE(0 1 1n 0.2n 0.2n 4n 10n)
Rs s in 50                                Rs s in 50
X1 in out FILT                            X1 in out FILT
Rl out 0 50                               Rl out 0 50
.tran 0 20n 0 10p                         .tran 10p 20n
.end                                      .end
```

- `FILT` has a node per port against ground, `FILT_REF` a common reference node last, `FILT_PAIRS` two nodes per port.
- `.op`, `.dc`, `.ac` and `.tran` give the results of the model. **Not for `.noise`**: the resistors inside only compute.
- Such parts cannot have a real delay. For a long line the subcircuit has poles alone, a notice gives the error of
  both forms, and it is refused if poles do not follow the file.
- The number of parts grows with ports x ports x poles: about 1250 for 4 ports with 46 poles. In fastspice the `.snp`
  card is faster. Lossy lines (`W` with `N=`) cannot be exported.
- The comments at its top give version, reference impedances, errors, S at 0 Hz, all warnings and the SHA-256 of the source, not its name.

**Model file** (`.fsmodel`): `.snp CONN "connector.fsmodel"` takes it in place of the S-parameter file.

- `.tran` gives the same result as with the S-parameter file, bit for bit, on every machine, and nothing is fitted. `.ac` and `.noise`
  then use the model too, not the data; the log gives its error. The noise block of the S-parameter file is in the model file.
  Files made by versions up to 1.1.0 do not have it, and a notice says so: make them again if the part has noise data.
- `dc=`, `active=` and `maxerr=` belong to the command: they are part of the model, not of the card.
- The file has no file name and no data points in it, but **it still describes the part**: treat it like the S-parameter
  file. A damaged file, or one from a newer format, stops the run with the reason.
- `fastspice snp connector.fsmodel -o conn.lib` makes a subcircuit from it.

#### Fits are kept between runs

The first `.tran` run with an S-parameter file or a lossy line (4.5) fits the model. Later runs take it from a folder on
this computer and give the same result; the log then says `not fitted now: taken from the model cache`. The reason
why a file has no model is kept too.

| | |
|---|---|
| Where | folder `models` in `~/Library/Caches/fastspice` (macOS), `~/.cache/fastspice` or `$XDG_CACHE_HOME/fastspice` (Linux), `%LOCALAPPDATA%\fastspice\cache` (Windows) |
| What | one file per model, without the name or path of its source. On macOS and Linux only you can read them |
| When it is used | same data, same options and a version of fastspice with the same fit; otherwise the model is fitted again |
| Size | at most 512 MB, the ones unused for the longest time go first. `FASTSPICE_MODEL_CACHE_MAX=2000` sets another limit in MB |
| Another folder | `--model-cache FOLDER` or `FASTSPICE_MODEL_CACHE=FOLDER`; the option wins. With `--hosts` other machines use their own folder |
| Off | `--model-cache off` or `FASTSPICE_MODEL_CACHE=off`, also for the Python package |
| Clear it | delete the folder; nothing else is in it |

A folder that cannot be read or written, a full disk or a damaged file never stops a run: the model is fitted as without it.

#### Messages that stop the run

| message | meaning |
|---|---|
| `snp:tran` | no model for `.tran`; the message has the reason |
| `snp:dc`, `snp:active`, `snp:maxerr` | `dc=` with a wrong number of values, or with gain in a passive part, or on a model file; `active=` other than 0 or 1; `maxerr=` outside 0.01 to 0.1 |
| `snp:nodes`, `snp:m` | wrong number of nodes; `M=` not above 0 |
| `snp:file`, `snp:syntax`, `snp:param` | file missing or damaged; card not understood; unknown key on the card |

### 4.7 Stop at the steady state (`.tran ... steady`)

```
.tran 0 50m 0 steady              ; tstop = the longest time you accept
.tran 0 50m 0 steady wait         ; never computes the settled state ahead, only waits for it
.tran 0 50m 0 steady nodiscard    ; waits too, and keeps every row
.options sstol=1e-3               ; tolerance (this is the default)
```

The run ends when the circuit repeats itself from period to period, and 10 more periods are
written: the raw file holds these 10 periods, and `.meas`, `.four` and `fastspice analyze` see only
them. As with a tstart, and as in LTspice, the time in the file starts at 0; the log line and
`Offset` in the file's header give the real start. `.meas` cards for the start-up need `nodiscard`. With `wait`
or `nodiscard` the points are those of the same run without `steady`. If the circuit does not get there, the run goes to tstop,
every row is kept (after a computed state, see below, the rows from there on) and a NOTICE says why. Never read a result without this line of the `.log` (it
is on stderr too):

- `Steady state: stopped at t = ...`: with the number of periods, the signal that was farthest
  from its end, and the longest time constant that is covered.
- `NOTICE: lt:tran:steady: no early stop, the run went to tstop = ...`: with the reason.

**The settled state is computed where that is possible** (from version 1.2.0 on). A converter with a large output
capacitor or a slow control loop needs thousands of periods to settle, and the first ones already show where it goes.
fastspice follows the mean of every capacitor voltage and coil current from period to period. When they follow a
simple law, it computes where they end, goes on from there, and tests that the circuit stays there. If it does not, the run goes
back and waits. The result is judged by the same rule as before (below). Measured on 47 converters, supplies and
amplifiers that settle: 34,000 instead of 97,000 periods and about half the time; mean and RMS values differ by at most
0.07 % from waiting (the tolerance `sstol` is 0.1 %). A run whose end depends on small scatter can also take longer, up to 1.5 times.

- The `Steady state:` line says `the settled state was computed, not waited for`, from how many periods, and how many were
  run; or `only waited, nothing computed`, with the reason.
- The time of the stop in the log is the time in this shortened run, not the time the real circuit needs to settle.
  For that use `nodiscard`.
- It only waits when the circuit has its own clock (no periodic source), a line or another delay, an IBIS part, a counter that counts on,
  or no capacitor and no coil, and as long as an overshoot is still to come.
- `fastspice emc` does the same in its tests with a continuous tone.
- **A circuit with several settled states** (a latch, a protection that stays tripped, a load of constant power) can
  end in another one when a part of the start-up is left out. The rule about the overshoot is there for this, and 113 test runs of
  such circuits all ended where waiting ends. That is no proof: check such a circuit once with `steady wait`.

**What is tested.** The mean and the RMS value over each period of every node voltage and inductor
current. Two equal periods are not enough: a slow part (the DC current of a transformer, a large
output capacitor, a slow control loop) changes little per period and can still be far from its
end. The rule therefore estimates from the drift how far each signal can still move, and stops when
that is within `sstol` of the signal's largest value (plus `vntol` / `abstol`). At least 30 periods
are needed before the 10 that are kept, and 6 times the longest delay of a line, a `delay()` or a `laplace=` source: a wave on its way
shows nowhere. Up to version 1.1.0 a run could end before the wave arrived when a delay was longer than about 40 periods.

**The period** is the common period of the periodic V and I sources. Without such a source (a
controller with its own oscillator, an LC oscillator) the most regular voltage gives it. A `TONE`
source (4.8) counts with the period of its whole sum: with amplitude modulation that is one period
of the modulation, so 80 MHz with 1 kHz needs about 40 ms (at least 40 periods). After a
load step or the end of a PWL source the count starts again, so the run never ends before the last
event of a source. That holds for a damped `SINE` of frequency 0 too: its start `Td` is an event, and
one that grows never lets the run stop early. A `SINE` with a negative frequency has the period 1/|f|.

**No early stop** (the run goes to tstop, with the reason in the NOTICE): an expression reads
`time`; Verilog-A models; a PWL or `.fra` source that changes up to tstop; sources whose periods
have no usable common multiple (100 kHz and 100.1 kHz; a mains source beside a switching clock is
fine); no periodic source and no regular oscillation; sub-harmonic or chaotic operation; fewer than
10 periods left before tstop. A coarse time step can also keep a circuit from repeating itself: a
mains rectifier with 50 points per period scatters by 0.5 % at the default step and stops with
`Tmax` 50 us (`.tran 0 12 0 50u steady`). The NOTICE says so when the periods differ.

**What it cannot see:** an event that the circuit makes by itself later (a timer in a controller
that ends after the stop), and a drift smaller than the scatter of the periods with a time constant
longer than the one given in the log line. In doubt use `nodiscard` and compare with one longer run.

**Steady is not the same as right.** The rule compares periods that were all made with the same time
step and the same circuit, so it cannot see an error that every period has. Two of them can be
large where a resonance rings for hundreds of periods (quartz, tuned RF circuit, matching network,
supply line with ESD pulses on it):

- *Time step.* The integration rule detunes a resonance a little. The error falls with the square of
  the step. Example: Q = 1000 at 10 MHz with a detector, 100 points per period: the detected
  voltage is 31 % too high, with 1000 points 0.3 %.
- *Default inductor damping.* As in LTspice, an inductor without `Rpar` gets `Rpar = L*1e12` in `.tran`
  (1 Mohm at 1 uH). In the same example this takes 2.3 % off, at any time step. `.options fs_lrpar=0`
  turns it off, `Rpar=` on the inductor sets your own value. `.ac` has no such damping while `.tran`
  has it, so on such a circuit the two differ. As in LTspice, `I(L)` contains the current of this resistor
  (V/Rpar; 1 mA at 1 V across 1 nH), also in `.meas`, while a B source that reads `I(L)` gets the
  current of the inductance alone.

fastspice estimates both without extra work. Where one could count, it goes on after the 10 periods
that are kept, for 12 to 48 more with half the time step (up to 192 when it is not yet clear), and then without the damping, and compares the
signals you save. These periods are not in the `.raw`, `.meas` or the statistics, and the result
stays as it is. The log then says one of:

- `half the time step over 48 further periods showed no error above 1.00 %` (end of the
  `Steady state:` line).
- `WARNING: lt:tran:steady: the settled result depends on the time step: ...` with the value that moved
  and the maximum time step to set. The size of the error is given only if the value settled again
  within these periods; a circuit with a high Q takes far longer, and the message then says that
  the size cannot be told.
- `WARNING: lt:tran:steady: the default damping of inductor L1, Rpar = L*1e12 = ...` the same for the
  damping, with the inductor that loses most in it.
- `NOTICE: ...` instead of `WARNING` for an effect below `sstol` of the signal's largest value, such
  as millivolts of ripple on a supply, and for a check that could not be made.

To check a result yourself, run it again with half the maximum time step (4th number of `.tran`)
and with `.options fs_lrpar=0`, and compare. Do so where microvolts count: a shift of an operating
point that is far below `sstol` of the voltage itself (24 uV on 1.25 V) is not looked at. If the run
did not become steady at all, nothing is checked.

**Difference from LTspice:** LTspice leaves the decision to its models of switching controllers and
refuses a circuit without one; fastspice uses the rule above for every circuit, says in the log
what it did, and runs `steady` without `nodiscard` under `.step` too, where each step has its own
window.

### 4.8 Harmonic balance (`.hb`)

```text
.hb 100Meg                              ; one tone, 15 harmonics
.hb 80Meg order=63
.hb 100Meg 110Meg order=15,3 maxorder=9 ; two tones and their mixing products
.hb 1Meg order=63 wave                  ; also the waveforms of one period
.hb 10Meg osc=V(tank)                   ; an oscillator: 10 MHz is only a guess
```

`.hb` computes the settled state of a circuit under periodic sources directly, without simulating the
start. It suits what `.tran` is slow at: tones close to each other, a high Q, a long bias time
constant. Typical use: how far RF on a cable shifts a DC voltage, mixers, intermodulation.

- `order` = harmonics per tone (default 15 for one tone, 7 for several), `maxorder` = the highest
  sum of the indices of a mixing product (default: the largest order; 0 or 1: no products),
  `oversample` = time samples per tone, as a multiple of `2 order + 1` (default 4). One value counts
  for every tone.
- Tones can be multiples of each other or have a common divisor (1 kHz with 2 kHz, 700 Hz with 1 kHz): each
  frequency is one line. Tones close to each other are different tones, down to some 1e-13 of their
  frequency (half a hertz beside 4 THz). A multiple or a part written with 15 digits
  counts as exact (`.hb 10k 3333.33333333333`). If a tone differs from a multiple of another one by a little more than
  that, nobody can tell which is meant: `.hb: the frequencies differ from a common multiple
  by no more than some rounding steps` refuses the deck. Write such tones with one parameter: `.hb {f} {2*f}`.
  With `.step dec` or `.step oct` a whole number of decades or octaves from the start is exactly that
  frequency in a deck with `.hb`: a tone swept from 1 kHz is the fixed tone 10 kHz there. A computed value on a
  source (`SINE(0 1 {f+df})`) keeps all its digits in such a deck, as on the card; elsewhere it has 15, as in LTspice.
- Sources: a source must repeat with the tones or end, otherwise it is refused by name. `SINE` needs a
  frequency of the set (a tone, a harmonic or a product). `PULSE` with `Tperiod`, `PWL`
  with `REPEAT FOREVER (...) ENDREPEAT` and `EXP` with a period need a repetition rate in the set;
  `SFFM` needs its carrier and its signal frequency there. They enter with their exact Fourier
  series, so an edge costs no time points. What the order leaves out is said: `the harmonics of V1
  leave out x % (rms) of its waveform`, from 1 % on. Above 30 % (short pulses, few harmonics) it also says that
  the result cannot be trusted: nothing in the circuit has seen the pulses, so no size of the error can be told.
- A source that ends counts as the value it keeps, exactly as in `.tran` long after its end: a `PWL`
  as its last point (a supply that ramps up), a `PULSE` without `Tperiod` or after `Ncycles` as its
  first value, an `EXP` without a period too, a damped `SINE` as its offset, a `SINE` with `Ncycles` as
  the value after the last cycle. A `NOTICE` in the `.log` names each such source and the value. If no other
  source has a tone, the deck is refused.
- `WARNING: .hb: V3 is a PULSE without Tperiod that is not at 0 for 1 s: it counts as its final value 0 V` (also on
  stderr): such a source is something else for longer than a period of the lowest tone, before its end.
  A `PULSE(0 5 0 1u 1u 1)` as the start of a supply is meant as 5 V, but its final value is 0 V. Write the value
  that is meant as DC or as `PWL(0 0 1u 5)`. The same for a `PULSE` or a `SINE` with many `Ncycles` and for a
  long `EXP`.
- `TONE(...)` is a source word for this use, see "Tone sources" below.
- Result: `Plotname: Harmonic Balance`, complex, one point per frequency from 0 Hz. The 0 Hz
  point is the mean value; the shift by the RF is that value minus the `.op` value. The others are
  peak values with cosine reference: `v(t) = X(0) + sum Re(X(f) exp(j 2 pi f t))`.
- `.meas hb NAME FIND V(out) AT=0` gives the mean value, `AT=1Meg` that line (peak value and phase;
  `mag(...)`, `ph(...)`, `re(...)`, `im(...)` as in `.ac`). A frequency without a line is an error that
  names the nearest one, nothing is interpolated: give at least 9 digits, or an expression such as `AT={2*f1-f2}`.
- `.print hb V(out) I(R1) P(R1) {10*log10(P(R1)/1m)}` writes a table of the lines into the `.log`:
  mean value, then amplitude and phase. Lines where every item is below 1e-6 of its largest value
  are left out, with their number. It does not change which columns are saved.
- `db()`, `log10()` and `ln()` in `.print hb` and `.meas hb` are those of the size of a line: `db(-V(out))` of 1 V is 0 dB, a
  number without a phase; a line that is 0 has `-inf`. (`.meas ac` keeps LTspice's complex logarithm.)
- `P(name)`, in `.print hb` and `.meas hb`, is the power into an element at each line, `Re(V I*)/2`
  (at 0 Hz `V I`), summed over all terminals: negative where the element delivers. The sum over all
  lines, the mean power, is under the table. `P(X1)` is the power into a subcircuit. An element inside
  one (`P(X1.R1)`) needs its current saved: `.save V(*) I(1:R1)`. Not for `T` lines. `Rser`, `Lser`, `Rpar` and
  `Cpar` belong to their element. `I(V1)` of a source with `Cpar=` leaves the capacitor's current out: that is
  `I(V1#cpar)`, written beside it.
- `.print parts` writes a table with power, voltage and current of every part (below).
- `save` and `start=<file>`: keep a solution and start from it (below).
- `wave` also gives the waveforms, as the transient of one common period of the tones; `wave=5u`
  gives that length. They go to `deck.wave.raw`, and `.meas tran` and `.four` read them. Tones
  without a common period within 1000 periods of the lowest one need a length.
- Lines (`T`, `O`, `W`) and `.sNp` parts enter with their exact values at each frequency, as in
  `.ac`, without a fitted model. The devices are those of `.tran`.
- `LAPLACE` sources and `ddt`, `idt` and `delay` in expressions are exact at each line, without the time step
  of `.tran`. Not taken: a `LAPLACE` function with a pole at 0 Hz; an `idt` with a reset, or one whose
  result does not act back on its input (its mean value would be that of the start); a `delay`
  whose time changes; any of the three inside `Q=` or `Flux=`.
- `idt` and `delay` in an arm of `if()` whose condition changes are refused: `.tran` stops them while the arm is
  not selected. Write them outside of the `if()` if they are meant to run on. `ddt` runs on there, a
  `NOTICE` says so. A condition of numbers, parameters and `temp` alone does not change: only the arm that is
  taken counts. `x**y` for a negative `x` is what it is in `.tran`: a power with its sign if `y` is a whole number on the
  card, 0 if `y` is computed as the deck runs (`x**temp`, `x**if(temp>0,2,3)`).
- `time` in an expression works inside `sin()` and `cos()`, as `sin(2*pi*1Meg*time + x)`: its factor must be a
  constant and give a frequency of the set, `x` can be any signal. Every other use of `time` is refused.
- Switches without hysteresis (`Vh` or `Ih` zero or negative, PSpice's switches) and ideal diodes work.
  A switch that changes at one level (`Vh=0`, the default) and a comparison in an expression change between two
  time samples: the edge is right to one sample, and more harmonics bring it closer. What is on only between two
  samples (a window comparator at the top of a sine) is not in the result: compare with a higher `oversample=`.
  Their edges need many harmonics: in our buck converter example the mean output voltage was 1.1 % off with
  `order=127` and 0.1 % with `order=511`, both with a `WARNING`. A switch with hysteresis is refused.
  For hard switching `.tran ... steady` (4.7) is the better choice.
- Of the A-devices only the `OTA` works.
- Capacitors and inductors take all their parasitic parameters (`Rser`, `Lser`, `Rpar`, `Cpar`) as in
  `.ac`.
- Initial conditions (`.ic`, `IC=` of capacitors and inductors) are ignored with a `NOTICE`: the settled
  state does not depend on the start. If a circuit has several states, `.nodeset` selects one.
- Inductors have no parallel damping resistor in `.hb` and `.ac`. `.tran` gives them
  `Rpar = L*1e12` ohm (LTspice's default). At a high Q or at high harmonics the results differ for
  that reason; `.options fs_lrpar=0` takes the resistor out of `.tran` for a comparison.

**Tone sources.** `TONE(...)` writes a sine tone with its level as a power and with amplitude
modulation. V and I sources take it, in `.hb` and `.tran` with the same waveform. LTspice does not know it.

```text
V1 rf 0 TONE(100Meg v=0.5)                                  ; peak value 0.5 V
V1 rf 0 TONE(100Meg dbm=-10) TONE(110Meg dbm=-10) Rser=50   ; two tones, -10 dBm each into 50 ohm
V1 rf 0 0.7 TONE(80Meg dbm=10 z=50 am=0.8 fam=1k)           ; 80 % AM with 1 kHz on 0.7 V DC
```

- The first value is the frequency; `v=` (current source: `i=`) is the peak value, `ph=` the phase in
  degrees: `v sin(2 pi f t + ph)` from t = 0. Several `TONE` words add up. All values can be parameters.
- `dbm=` is the power that the resistance `z=` takes when it is connected to the source. Without `z=` it
  is `Rser=`: then the level is the available power, what a signal generator shows. With neither the
  card is an error, 50 ohm is never assumed. A voltage source has the peak value
  `sqrt(2 P z) (z + Rser) / z`, a current source `sqrt(2 P / z)`, with `P = 1 mW * 10^(dbm/10)`. The log
  says which peak value and which resistance were taken, once per source.
- `am=` (0 to 1, 80 % = 0.8) and `fam=` are depth and frequency of the modulation:
  `v (1 + am sin(2 pi fam t)) sin(2 pi f t + ph)`. The level is that of the carrier without modulation, so
  the peak with 80 % AM is 1.8 times higher. In `.hb` this is three tones, `f` and `f +- fam`; give the
  modulation as a tone of its own: `.hb 80Meg 1k order=15,3`. The sidebands are found from the two tones, also where
  `fam` is below a rounding step of `f`.
- The DC value of the card is the mean value in every analysis; the `.op` has it alone. (A `SINE` source takes
  its offset instead, and a DC value beside it counts in `.op` only.) To sweep it, make it a
  parameter: `V1 rf 0 {bias} TONE(...)`.

**Measures.** `.meas hb` has functions of its own beside `FIND`. LTspice does not know them.

```text
.meas hb dist THD V(out) AT=1Meg                              ; ratio: 0.01 is 1 %
.meas hb conv GAIN V(if) FROM=111Meg TO=11Meg IN=V(rf)        ; conversion gain in dB
.meas hb pout DBM P(RL) AT=100Meg                             ; power of one line in dBm
.meas hb oip3 IP3 V(out) AT=100Meg,101Meg Z=50                ; at the output, in dBm
.meas hb iip3 IP3 P(RL) AT=100Meg,101Meg IN=-P(V1)            ; at the input
.meas hb p1 P1DB P(RL) AT=100Meg IN=-P(V1)                    ; needs a .step of the level
```

| Function | Value |
|---|---|
| `THD` | `sqrt(A2^2 + A3^2 + ...) / A1` with the amplitudes of all harmonics of `AT=` that are in the result. The log names the highest. `{100*dist}` in a `.meas hb x PARAM` gives percent |
| `DBM` | `10 log10(P / 1 mW)` of the line `AT=` |
| `GAIN` | power at the output line minus power at the input line, in dB. Two voltages or two currents without `Z=`: `20 log10` of the ratio of their amplitudes |
| `IP3` | third-order intercept: the level at which a product with the slope 3 would reach the tones, `P + (P - Pim)/2`. `AT=` names the two tones. The products are `2f1-f2` and `2f2-f1` |
| `IP2` | second-order intercept, `P + (P - Pim)`, from `f2-f1` and `f1+f2` |
| `P1DB` | the level at which the gain is 1 dB below the gain at the lowest level of the `.step` |

- What is measured: a voltage, a current or a power, or a sum of them with constant factors
  (`V(a)-V(b)/2`). Products, quotients and functions of them have no lines that mean this and are refused by name.
- Power: a voltage with its resistance `Z=` (`|V|^2 / (2 Z)`), a current with `Z=`
  (`|I|^2 Z / 2`) or `P(name)`. The power counts into the element; what a source delivers is
  `-P(V1)`. `ZIN=` is the resistance for `IN=`, default the same as `Z=`. Without a resistance the card is an
  error, 50 ohm is never assumed. At 0 Hz the power is `V^2 / Z`.
- `P(V1)` of a source with `Rser=` is the power at its terminals: with `IN=-P(V1)` a gain counts from the
  power that goes in. ADS often counts from the available power of the source. That one is the `dbm=` of the source; the
  difference is the mismatch at the input.
- `FROM=` is the input line, or for `IP3` and `IP2` the two input tones, if it is not the output line
  (mixer). `TO=` is another word for `AT=`.
- `IP3`, `IP2` and `P1DB` are at the input if `IN=` is there, else at the output (`REF=OUT` with `IN=`:
  at the output too). `P1DB` always needs `IN=`.
- `IP3` and `IP2`: the log has both products with their levels and intercepts, and the lower intercept
  counts, with equal tones the one of the stronger product. Tones of different levels are allowed: for
  `2f1-f2` the level is `(2 P1 + P2)/3`, which gives the intercept of equal tones.
- **Slope.** An intercept is right only where the product really grows with the slope 3 (or 2). fastspice
  checks this between neighbouring levels of a `.step`. More than 0.2 off is a WARNING, and so is a run with one level. Two
  low levels are enough.
- `P1DB` has one value for the whole sweep, given at every step. It interpolates between the two steps around the point
  and warns when that is uncertain by more than 0.1 dB, and when the gain
  already moves by more than 0.05 dB between the two lowest levels. A gain that rises first is
  said. If the list ends below the point, the measurement fails with the compression reached.
- With several `.step` parameters `SWEEP=name` names the one that is the level: `IP3`, `IP2` and `P1DB`
  then work in each group of steps where only it changes.
- A line that is not in the result, or a product that falls on another one, is an error by name. A step without
  a solution has NaN and is named in a WARNING, and so is a step whose solution has a WARNING of its
  own (next paragraph).
- Another `.meas` can use the value of all of them except `P1DB`, which is known only after the last step.

Two examples are in `docs/examples/hb`: `amp_ip3.cir` and `amp_p1db.cir`, a transistor amplifier at
100 MHz. Their results: output IP3 16.0 dBm, input IP3 0.3 dBm, output IP2 26.3 dBm; 1 dB compression at
-13.4 dBm input and 1.3 dBm output.

**Start from an earlier solution.** `save` writes the settled spectrum to `<deck>.hbs`, `start=<file>` begins there.

```text
.hb 100Meg order=31 save                         ; amp_big.cir writes amp_big.hbs
.hb 100Meg 101Meg order=31,1 start=amp_big.hbs   ; amp_small.cir: a small second tone on top of it
```

The two decks are in `docs/examples/hb`: the gain of a -60 dBm signal beside one of 0 dBm in the amplifier of `amp_p1db.cir` is
12.5 dB, that of the strong signal 13.8 dB, and 15.7 dB without it.

- For long runs with small changes, for a circuit that does not converge from its operating point, and to choose between
  several settled states. The file is found like an `.include` file. It is text: one solution per `.step` point, and per
  driven port of `.net ... hb`, with every node voltage and branch current.
- Levels, values, parts, orders and tones may differ from the run that wrote it. Unknowns are found by name; a new one starts at its
  operating point. Tones of equal frequency belong together, then the others in their order; a new tone starts at zero.
- With `.step` a point starts from the solution with the same `.step` values, else from the point before it, else from the first
  solution of the file.
- The result does not depend on the file: it is solved to the same tolerance and checked in the same way. fastspice also goes the
  way without the file, first on few harmonics and from there on all. If that ends elsewhere, it goes it in full, and `WARNING: .hb: the circuit has more than one
  settled state, and start=... decides which one is found` gives the largest difference. The result is then the state that belongs
  to the file. Whether a state holds is a question of its own: see the stability check.
- A file that fits in part is used as far as it goes, and a `NOTICE` has the number of voltages, currents and frequencies that it
  has; a `NOTICE` also says when the solution of another `.step` point or port is taken. A file in which no node or no frequency
  of the circuit occurs is not used, with a `WARNING`.
- If the start leads nowhere, the run goes on from the operating point, with a `NOTICE`. A file that is missing or damaged is an error.

**Power, voltage and current of every part.** `.print parts` writes one row per part into the `.log`: mean, RMS and peak
value of the power into it, of its voltage and of its current. It works with `.hb` and with `.tran ... steady` (4.7).

```text
.print parts                 ; every part, also inside subcircuits
.print parts Q1 M* X1.*      ; only these; * and ? stand for any characters
```

- The largest mean power comes first; a part that delivers has a negative one. `P` counts all pins. `V` and `I` are
  those between the two pins; of a transistor `Vce` and `Ic`, or `Vds` and `Id`.
  `I` counts from the first pin to the second, also at a voltage-controlled switch, where `I(S1)` itself counts the other way
  (as in LTspice). The peak is the value with the largest magnitude, with its sign.
- Under the table is the sum of the mean powers: 0 when every part has a row. Parts whose currents are not all known (`T` lines, IBIS,
  Verilog-A) are named there.
- With `.hb` mean and RMS values come from the lines, peaks from the waveform over the common period of the tones. Without one
  within 1000 periods of the lowest tone there are no peaks. A `~` marks a peak that hangs on the highest lines, as at hard edges:
  it still moves with `order=`.
- With `.tran ... steady` the values are those of `.meas` (`AVG`, `RMS`, `MAX`) over the kept periods. Without `steady`, or if the run did
  not get there, a WARNING says that the time is no settled period.
- The voltages and currents in the table are saved too, whatever `.save` says, so the `.raw` file gets larger.
- LTspice calls node `n` inside `XU` `u:n`. If the circuit has another node of that name, `.hb` and `.print parts` write the
  inner one as `V(xu.n)`, and a `WARNING` names both. The same for elements, and for port currents: `Ix(a:b:p)` can be port `b:p`
  of `XA` or port `p` of `XA:B`, then written as `Ix(xa.b:p)` and `Ix(xa:b.p)`.

`docs/examples/hb/amp_parts.cir` is the amplifier of `amp_p1db.cir` at -20 and 5 dBm.

**Oscillators.** A circuit that oscillates by itself has no tone that a card could name. `osc=` finds the frequency:

```text
.hb 19Meg osc=V(c) order=31
.meas hb f0 PARAM OSCFREQ                      ; the frequency found
.meas hb vout DBM V(out) AT=OSCFREQ Z=50       ; the fundamental
.meas hb h2 FIND V(out) AT=2*OSCFREQ           ; the second harmonic
```

- The frequency of the card is where the search begins, `osc=` names a voltage that takes part in the oscillation: the tank, the gate
  of a crystal oscillator, any node of a ring. `V(a,b)` is a voltage between two nodes. Name a node of the resonator
  with a large swing: at one where the resonance is a short circuit (the inner end of a series resonator) the search refuses. Which
  of the good nodes it is changes only the phases: the fundamental of this voltage is a cosine. A differential oscillator
  (a cross-coupled pair) needs both sides, `osc=V(a,b)`: one side alone is refused.
- fastspice looks for a frequency at which the circuit amplifies its own noise at the operating point, within 30 % of the card's and, if
  there is none, from 1/30 to 30 times of it. From there it raises the amplitude until gain and loss are equal, and then solves for
  amplitude and frequency together. A high Q costs nothing extra: a crystal oscillator that `.tran` would follow for a million periods
  takes some milliseconds.
- The log has the result, and the `tones` of the `.hb:` line and all frequencies of the `.raw` are the ones found:
  `NOTICE: .hb: V(c) oscillates at 19788664.36 Hz with 1.646424 V (peak of this line); it starts at 2.026129e7 Hz`. Where
  the oscillation starts and where it ends can be far apart if the transistor has much more gain than needed.
- If an oscillation can start at several frequencies, the one nearest to the card's is computed, and a `NOTICE` names the others.
- `no oscillation found` is an error with the reason: nothing grows from the operating point, or nothing limits the amplitude. An oscillator
  that needs a push to start is not found, because the search begins at the operating point.
- The search can miss a narrow resonance that is far from the card's frequency. A crystal with Q = 100 000 is found from 1 % beside its
  frequency; still, give a crystal's own frequency on the card. A `NOTICE` says when the search could not look everywhere.
- The same circuit is solved once more with twice the harmonics. If the frequency moves by more than 10 ppm or a line by more than
  0.05 %, a `WARNING` says by how much.
- The stability of the oscillation is checked for slow changes of its amplitude only, and the log says so.
- With `.step` every point is searched on its own. `wave`, `.print parts` and `.meas hb` work as with a tone; write `AT=2*OSCFREQ` without
  braces, because braces are evaluated before the run. `.noise ... hb` gives the phase noise (4.10).
- Refused by name for now: further tones and sources that repeat, `.ac ... hb`, `.net ... hb`, `save` and `start=`.
- `docs/examples/hb/osc_colpitts.cir` is a Colpitts oscillator with three values of a capacitor: 19.79, 19.14 and 18.59 MHz.
- An inductor has 1 mohm in series unless it has `Rser=0`, as in LTspice (none in a model file written for SIMetrix): with a high Q this is seen in the amplitude.

**The lines by name.** For every `.step` point the `.log` says what the solution used, and which product of
the tones every line is:

```text
.hb: tones 100000000 110000000 Hz, order 15 3, maxorder 9, lines 0:0 -1:1 -2:2 ...
```

- `lines` has one entry per point of the `.raw`, in the same order: the index of every tone, `-1:1` for `f2 - f1`,
  `2:-1` for `2 f1 - f2`; with one tone a plain number. Where several products fall on one frequency there is one line, and
  the entry is the lowest of them.
- With `.ac ... hb` the line is `.ac hb: tones 100000000 Hz, order 31, maxorder 31`, with `.noise ... hb` it is
  `.noise hb: tones 100000000 Hz, order 31, maxorder 31, input at sideband 1`.
- This text is stable: programs can read it. The tones have all their digits.

**In Python.** Run with `vectors="all"`; `hb` is the spectrum. Names, units and signs are taken care of:

```python
r = fastspice.run("mixer.cir", vectors="all")
sp = r.hb                                    # stepped deck: r.steps[k].hb, or r.hb_steps for all
sp.tones, sp.f, sp.names                     # [1e8, 1.1e8], frequencies, ["DC", "f2-f1", ..., "2f1-f2", ...]
sp.phasor("V(if)", "f2-f1")                  # complex PEAK value, cosine reference
sp.amplitude("V(if)", 10e6), sp.dc("V(if)")  # peak value of a line, mean value
sp.dbm("V(if)", (-1, 1), z=50)               # power of the line in 50 ohm; also "P(R1)" without z
t, v = sp.waveform("V(if)")                  # one common period; or start=, stop=, points=, or t=
sp.thd("V(out)", "f1"), sp.gain("P(RL)", "f1", "-P(V1)")
```

- A line is named by its frequency in Hz, by the index of every tone, or by name. A line that is not in the
  result is an error with the nearest one.
- `thd`, `gain`, `dbm`, `ip3` and `ip2` are the functions of `.meas hb`, computed by the same code: the same numbers
  and the same messages. What needs several levels works on the whole sweep: `r.hb_steps.p1db("P(RL)", "f1", "-P(V1)")`,
  and `r.hb_steps.ip3(...)` checks the slope.
- `dbv` counts from the RMS value as an instrument does: 1 V peak is -3.01 dBV. `db(V(out))` in a `.meas` counts from the
  peak value.
- `r.sidebands` has the columns of `.ac ... hb` and `.noise ... hb`: `sb.get("V(out)", -1)` over `sb.f`, and
  `sb.frequency(-1)` is the signed frequency of that sideband.
- A WARNING of the run about its solution (too few harmonics, not stable, no solution at a `.step` point) comes as a Python
  warning when you take the spectrum, and stays in `sp.warnings`. A deck without any solution raises
  `SimulationFailed`; a point of a sweep without one has `solved` False, NaN values, and the result has `exit_code` 1.
  The NOTICE lines (stability not checked, lines above the order) are in `sp.notices`.

**In the browser.** The [playground](https://xuio.github.io/fastspice/) draws the lines as stems, names the one under the
cursor (`2f1-f2`), and has the waveform rebuilt from the lines as a second plot.

**Large-signal S-parameters.** `.net` with the word `hb` drives every port of a list at a level of its own and
gives the wave ratios: input match and gain of an amplifier at its real power, conversion of a mixer.

```text
V1  rf 0 TONE(110Meg dbm=-10) Rser=50    ; port 1: its frequency, its level, its reference impedance
V2  if 0 TONE(10Meg dbm=-20) Rser=50     ; port 2: here at another frequency
VLO lo 0 SINE(0 0.8 100Meg)              ; no port: always on
.hb 100Meg 10Meg order=15,5
.net V1 V2 hb
.meas hb conv FIND db(S21(v1)) AT=110Meg
```

- `Sij = b_i / a_j`: `a_j` is the wave that the source of port `j` sends at its frequency, `b_i` the wave that comes
  out of port `i` at the frequency of port `i`. Only port `j` is driven, all others end in their `Rser=`.
  There is one `.hb` solution per port, and one more without any port if other sources have a tone.
- **These are no linear S-parameters.** They hold for the levels they were computed with. In a real circuit all ports
  are driven at once, and then the waves do not add up. Cascading, de-embedding, another
  reference impedance, mixed mode, stability factors and passivity are wrong with them, and there are no Z, Y and H
  columns. At a small level the numbers are those of `.net` with `.ac`.
- A port is a voltage source with `Rser=` and one `TONE`. Its DC value is a bias and stays on in every run. `dbm=` without `z=` is
  the available power, `|a|^2 / 2`. The log states the level that counts and the frequency of every port:
  `.net hb v1: 2 ports: 1 v1 50 ohm -10 dBm available at 110000000 Hz, ...`. The phase `ph=` does not count: the driving wave has the phase 0.
- Result: one point, at the frequency of port 1, with the columns `S11(v1)`, `S21(v1)`, ... and the input impedance under
  drive `Zin(v1)`, `Zout(v1)` (three and more ports: `Zin1(v1)`, `Zin2(v1)`, ...), each at the frequency and level of its own
  port. For the spectrum itself take the `.net` card out.
- Between two frequencies the phase is that of the line at `t = 0`, with the other sources as they are
  written. At `f_RF - f_LO` it is the phase of the input minus that of the oscillator, at `f_LO - f_RF` the opposite:
  there it turns the other way when the phase of the input moves.
- `.step` sweeps level and frequency. `--snp` writes a Touchstone file: the `.step` parameter that moves the frequency
  is its frequency axis, every value of the others gives a file. `Rser=` of a port must be the same in all rows of a file. A comment names the levels. fastspice warns
  when it reads such a file and keeps the comment in the files it makes from it; other programs do not see it.
  In Python `sparam` has them too, with the levels in `large_signal`; what is right for linear
  networks only (`renormalize`, `cascade`, `deembed`, `mixed`, `z`, ...) warns.
- `WARNING: .net hb: too few harmonics or time samples` names the S-parameter that would change and by how much. It looks at
  the line of the port itself, also where that is small beside an oscillator. `... is only known to about 1e-4` means a level too
  low beside the other signals; `... put a line on 2e6 Hz at port v2 without any port driven` means that a
  harmonic of the oscillator falls on the frequency of a port and is counted in. `... is lost in the rounding of the voltages of
  its nodes` means a level 1e12 times below the bias, the oscillator or a common voltage at the port.
  `... is lost in the rounding of the voltage of node a` is the same at a node inside the circuit:
  its rounding is followed to the output, with all gain on the way. `... would change by about 1.6 with the instants of
  switching where they are` means a hard switch or comparator that switches between two time samples: a higher `order=` or
  `oversample=` helps. A level too low to move that instant by a sample is not seen at all, and the S-parameter can be 0: use a
  larger level, or `.ac ... hb` for a small signal.
- Not taken: `z0=`, `noise=1`, `stab=1`, an output `V(..)` or `I(R..)`, a port with several tones or with `am=`.

`docs/examples/hb/amp_ls.cir` is the amplifier of `amp_p1db.cir` between two ports, from -30 to 5 dBm.

**Find a level.** `fastspice level` finds the level at which a `.meas` result crosses a limit: the RF
level that shifts a DC voltage by 50 mV, or the 1 dB compression point.

```text
fastspice level rf_shift.cir --param lvl --levels 1m,10m,100m,1,3 --meas vc --change 50m
fastspice level amp.cir --param pin --levels -30:10:5 --meas gain --drop 1
```

```text
.step f=1e7
           lvl             vc
         0.001        3.95836
           ...
      0.307422         3.9088
      0.309179        3.90797  crossed
           ...
Result: lvl = 0.309179 (vc 3.90797); the last level before it: lvl = 0.307422 (vc 3.9088)
```

- `--param` is a `.param` of the deck that no `.step` sweeps. `--levels` takes values and ranges
  `FROM:TO:STEP`. The search goes in the order of the list, so a falling list searches downwards.
- Limits: `--above X`, `--below X`, and against the value at the first level `--drop X`, `--rise X` or
  `--change X` (either direction). A list that begins where the result already moves gets a WARNING.
- All levels of the list run. Then the range between the first level that crosses and the good one before
  it is halved until the two are within `--tol`: a difference, or percent of the level. Default: 1 %, or
  1/1000 of the range of the list if it has levels that are 0 or negative (dBm). Both levels of the answer have run,
  nothing is interpolated.
- Every `.step` point of the deck, a frequency for example, gets its own answer.
- If the result comes back over the limit at a higher level of the list, a NOTICE says so. What happens between two levels
  of the list is not seen. A level without a solution is named; one inside the range that is being halved ends the
  search, and the answer is then the range that is left.
- WARNINGs of the runs that make the answer are printed with their level. `--json` gives every run.
- A complex result needs `--read mag` (or `db`, `phase`, `re`, `im`); the line at 0 Hz does not.
- It works for every analysis, takes the engine options and `--jobs` (same result), and writes no files.
  `P1DB` needs several levels in one run and cannot be used here: use `GAIN` with `--drop 1`.
- Exit code 0: found at every `.step` point; 7: not everywhere; 1: no run gave a result.

The first command is an example in `docs/examples/hb`: three frequencies, 0.31 V at 10 MHz, 0.37 V at 80 MHz and
0.96 V at 400 MHz.

**Tolerances and optimizer.** `.meas hb` results are goals of `fastspice tol` (5.11) and `fastspice opt` (5.10) like any
other `.meas`. Two examples for the amplifier `amp_ip3.cir` are in `docs/examples/hb`:

- `amp_tol.toml`: which parts move gain and intercept point? The output intercept point is 16.0 dBm; the current gain
  of the transistor (+-40 %) moves it by -2.5 to +1.3 dB, each base resistor (+-5 %) by about 1 dB, and the worst case
  found is 9.7 dBm.
- `amp_opt.toml`: the most gain that keeps 15 dBm and 8 mA. From 15.7 dB with RE = 47, RC = 220 to 22.5 dB
  with RE = 27, RC = 470.

What to know:

- `THD`, `GAIN`, `DBM`, `IP3`, `IP2` and `P1DB` are plain numbers. `FIND V(out) AT=0` is the mean value in volts. A line
  at another frequency is complex: a goal takes it in dB, with `part = "mag"` its peak value.
- A `.step` of the level is part of each run: `P1DB` and the slope check of the intercepts work as without a study, and a
  limit counts at the worst step.
- A run without a solution has no value and counts as bad, with the reason. A WARNING of single runs (too few harmonics, slope of an
  intercept) is in the report with the number of runs and the first of them; `opt` also names those of the best design.

**Messages.** After the solution fastspice solves the circuit further with twice the harmonics and twice the mixing order, on
other time samples at every step, and compares every column that is written (voltages, currents, ports):

Give an order at least as high as the highest harmonic that the circuit makes on purpose (a multiplier by 6: `order=6` or more): what
lies far above both sets is not looked for.

- `WARNING: .hb: too few harmonics` or `too few time samples per period`: a line of the result would change by more than
  0.05 % of the largest line of its own column. The message names the column, the frequency, the value now and the one with more
  harmonics, and the option. Hard clipping converges slowly with the order: the change is an estimate of the error, not a
  limit. If the time samples blur the comparison itself (a hard switch), or a large part of a source is left out, the
  message says that no size can be given. A current that changes by less than `abstol` is not reported.
- `NOTICE: .hb: lines above the order are not in the result`: the lines shown are right, but a column has more than 1 % of its
  largest line at a frequency that was left out.
- `WARNING: .hb: ... is decided by the last digits of the voltages`: an expression compares two values that are equal
  (`V(a)==1` with 1 V at `a`), or a step such as `floor()` lies exactly on a voltage.
- `WARNING: .hb: could not check whether the harmonics are enough`: the larger set is too large, or no solution was found on it.
- `NOTICE: .hb: no short way from the operating point, started from the last period of a .tran`: a clamp, a rectifier or a
  sharp limit is far from its operating point. fastspice ran a transient over some periods of the sources as a start, without
  `.ic` and with every source as `.hb` counts it; lines and accuracy are those of the card, and the result is checked like
  every other one.
- `WARNING: .hb: a .tran of this circuit repeats only every two periods of its sources`: the circuit can run at half the
  frequency of its sources (a divider, a loop that alternates), and the result is another solution without that line. Run
  `.hb` once more with the tone that is named.
- `WARNING: .hb: Newton's method finds no end at a limit without any width`: a limit such as `limit(300-1000*V(vc),0,100u)`
  switches within a microvolt. The voltages fit the currents to the part that is named, but the current of the limit
  itself can be further off and the harmonics are not checked. Compare with `.tran ... steady`.
- `no solution found: V(a,b) switches in every period within 2e-10 s, and the harmonics of this card follow no edge below
  4e-9 s`: this edge needs far more harmonics than the card has. Give a higher `order=`, or use `.tran ... steady`. A large
  circuit (about 1000 nodes and more) then gets one more try with four times the time samples instead of the long ways.
- `NOTICE: .hb: V(a,b) switches in every period within ... s: no solution on the 128 time samples of this card, one on 512`:
  the result is that of the card with more samples. `oversample=16` starts there.
- `no solution found ... the work limit is reached`: `.hb` ends after a fixed amount of work instead of trying for minutes.
  Use `.tran ... steady`.
- `... has no settled mean value` (no result), `WARNING: .hb: the mean value of ... is held by the very small conductances`: a
  direct current flows to a node that has only capacitors, so the voltage there never settles.

A small signal counts by itself: a line is compared with the largest line above 0 Hz of its own column, however large the mean
value or the other signals are. Below about 1e-13 of the largest voltage or current of the circuit nothing can be said.
What the check cannot see: a pulse of a device that lies between all samples. With one tone the result and its check use 3 or
more different sets of samples, together at least 5 times `oversample * (2 order + 1)` instants per period.

**Does the state hold?** `.hb` can find a state that the real circuit leaves at once: a regulator that
oscillates has one too. So fastspice follows small deviations through one whole period (Floquet
multipliers) and says

```text
WARNING: .hb: the solution is not stable: a small deviation at out grows at 4.65e+06 1/s and
oscillates near 1.329e+06 Hz; the circuit leaves this state, run .tran to see where it goes
```

- The numbers of the result are those of the state found; only `.tran` shows where the circuit goes.
- All frequencies are covered, from slow control loops to oscillations far above the last
  harmonic, also half the tone and other frequencies that belong to no line. The frequency and the
  rate describe the start of the motion, not the final oscillation.
- Each `.step` point is checked. No message means: the check was made and the state holds. For that,
  and for the WARNING, the growth has to be the same on two time grids (within 2 %) or converge over
  three; else finer ones are tried (up to 16 times the time steps of the result).
- `NOTICE: .hb: stability not decided:` with the numbers: what is not proved is said, it is neither
  "holds" nor "grows". Reasons: even the finest grids do not agree; the growth is too close to 0 to
  tell; a deviation grows by more than about 1e14 on the way through the period and falls again
  (rounding then hides the rest); an oscillation turns by more than a radian per time step while the
  circuit changes; a conductance in series with a coil, or a resistance beside a capacitor, changes
  its sign on the way through the period (the circuit has no solution at that instant); connected
  capacitors are so far apart in size that the small one ends in the rounding of the large one; or a part with active devices has too many states: more than about 100
  capacitors and inductors connected with each other at `order=15`, 60 at `order=63`. Parts of only
  resistors, capacitors, coils and diodes may have any size. Then compare with `.tran`.
- Not seen: growth below 1e-6 per (common) period (at 80 MHz slower than 80 1/s), gain in a pulse
  that is over within half a time sample (`oversample=` takes more of them), and loops without any
  capacitance or inductance, which have no motion in time (an ideal flip-flop).
- Several tones are checked if they are multiples of one frequency that is not too low: 100 and
  110 MHz repeat every 100 ns (10 MHz), and the check follows that whole time (up to 8192 time steps:
  highest product / common frequency up to about 2000). 10 MHz with 1 kHz beside it, or 100 and
  110.0001 MHz, are not checked. A linear circuit is always checked.
- `NOTICE: .hb: stability not checked:` with the reason in the log: a line, a delay, a Laplace
  function or an `.sNp` part in the circuit (the log names it), a loop through the instant of a hard switch (4.9), several tones without such a common
  period, too large. Then compare with `.tran`.
- `.options fs_hbstable=0` takes the check out. It changes no number of the result. It costs little
  for passive circuits of any size and small active ones, and up to some tenths of a second when 50 to
  100 capacitors and inductors are connected with active devices.

**Sweeps.** `.step` works as with every analysis, for example over the level of a source
(`V1 in 0 SINE(0 {lvl} 80Meg)`, `.step param lvl list 0.1 0.3 1 3 10`) or over a frequency
(`.hb {f}`). Each step starts from the solution of the step before it, in groups of eight; the first
step of a group starts from the operating point. The groups are fixed, so `--jobs` changes the time
and not one bit of the result. Against a run of one step alone a value can differ within the solver's
tolerance (below 1e-6 of the largest line in our tests).

A circuit can have several settled states (a resonance that bends over, a latch). A sweep stays on the one it
is on, as a slow change of the parameter would. At the end of each group this is checked: where the step before
leads to another solution than the operating point does (at any node), the next group runs again from there, and a
`NOTICE: .hb: the circuit has more than one solution at .step ...` says so once. The order of the values then
matters: a sweep up and a sweep down can differ. `.nodeset` selects a state; a step whose `.nodeset` differs from
that of the step before starts from the operating point with it.

A step without a solution does not end the sweep: all its values are NaN, a `WARNING: .hb: no
solution at .step ...` with the reason goes to the `.log` and to stderr, and the other steps are
complete. The exit code is then 1, with all outputs written.

**Declined, by name** (exit code 3; every reason at once, each with its first element): switches with hysteresis, coils on a magnetic core with hysteresis, IGBTs, A-devices other than the `OTA`, `.machine`, IBIS and Verilog-A
parts, the uses of `LAPLACE`, `idt`, `delay` and `time` named above, sources that repeat at another rate than
the tones.
If no solution is found the run fails and writes no result (a `.step` run goes on, see above). In both cases `.tran ... steady` (4.7)
is the way.

### 4.9 Small signals on a harmonic balance solution (`.ac ... hb`)

```text
.hb 80Meg order=63             ; the large signal: here a disturbance at 80 MHz
.ac dec 20 100 10Meg hb        ; the small signal: the AC values of the sources, as always
```

With the word `hb` at the end, `.ac` linearises the circuit along the solution of the deck's `.hb`
card instead of at the operating point. Typical use: gain or supply rejection WHILE a disturbance
is present, conversion gain of a mixer. Without the word nothing changes. The deck needs both
cards; messages about the large signal (4.8) appear here too. To see the large signal itself, take
the `.ac` card out.

**Sidebands.** The small signal enters at the swept frequency `f`. The large signal at `f1` moves a
part of the answer to `f + k f1`. The ordinary columns `V(out)`, `I(R1)` hold `k = 0`; the others
are named `V(out@-1)`, `V(out@1)` and so on, with two tones `V(out@1:-1)` for `f + f1 - f2`.

- The frequency `f + k f1` is signed. At a negative one the column holds the conjugate of the
  ordinary phasor: the real line lies at the absolute value, with the same size and the opposite phase.
- Written are the sidebands up to an index sum of 1 (every tone +-1). `.options fs_hbside=3` writes
  more, `fs_hbside=0` none. A sideband named in a `.meas` is always written. The log says how many
  are left out.
- The sidebands that are solved are the lines of the `.hb` set: `order=` and `maxorder=` there count
  for both. With tones that are multiples of each other several indices are the same signed
  frequency: that is one sideband, and it stands under each of these names. So a `.step` over a tone
  has the same columns in every run.
- If `2 f` is a multiple of the tone, two sidebands fall on one line of the real spectrum, `k = 0`
  and another one or two others. A NOTICE names them: the line then depends on the phase between small signal and tone. Close to such a
  frequency the answer can change quickly (bias networks see the small difference frequency), so
  choose a fine sweep there.

**Mixer.** The input is always at `k = 0`. With the LO at 100 MHz and the RF swept from 101 to
121 MHz, the IF from 1 to 21 MHz is the sideband `k = -1`:

```text
VLO lo 0 SINE(0.2 0.8 100Meg)
VRF rf 0 0 AC 1
.hb 100Meg order=31
.ac lin 11 101Meg 121Meg hb
.meas ac conv FIND mag(V(out@-1)) AT=111Meg   ; conversion gain to the IF at 11 MHz
```

For an RF below the LO the IF `f - 100Meg` is negative, see above; its size is right as it stands.

**Device currents** are written as in `.ac`. Not available are terminals of a nonlinear device that
share a node or ground (for example source and bulk of a MOSFET both at ground): NaN, with a NOTICE that
names them. A 0 V source in series measures such a current.

**Difference to `.ac`.** Without a large tone the results are those of `.ac`, with two exceptions for
MOSFETs, where `.ac` follows LTspice and `.ac ... hb` follows `.tran`: `.ac` leaves out the drain-source `gmin` (1e-12 S);
and for a level 1 MOSFET with `TOX` and a bulk above its source (`Vbs > 0`) the capacitive current at the bulk node
differs a little, `.ac ... hb` has the derivative of the charge `.tran` uses. Both hold for `.noise ... hb` (4.10) too.

**Messages.** After the sweep, fastspice solves up to three frequencies again with twice the
harmonics. `WARNING: .ac hb: too few harmonics for the small signal` means that a sideband would
change by more than 0.05 % of the largest one of its node; the message names the order to use.
If the devices make products of the small signal above those harmonics too (an expression with the 9th power of
the large signal at `order=3`), it goes on with larger sets that hold them. `could not check whether the harmonics are enough`
with `products above` in the text says that no set was large enough: run a larger order and compare.
`NOTICE: .ac hb: not clear whether the harmonics are enough` is for a small value beside large currents that
cancel: it would change by more than that, but rounding could do it too. Both values and the size of the rounding are
in the message; run the higher order to see which it is. A
`.loopgain` is checked by its own value, also at the frequency where it is nearest to 1.
Clipping needs more harmonics for the small signal than for the large one.

With a part from an S-parameter file, the messages about the ends of the file count the sidebands: an IF far
below the swept frequency can lie below the first point of the file.

**Loop gain with the RF on.** `.loopgain Vname` (5.7) works with `.ac ... hb`: the loop gain at the swept
frequency while the large signal is there, with its margins in the log. It is a figure for one wire, not the verdict:
energy also returns through the sidebands. Whether the state is stable is said by the check of `.hb` (4.8);
if that check says "not checked", a `.tran` of the same deck shows it. The sweep itself gives
numbers around an unstable state too.

**Hard switches.** A switch without hysteresis (`Vh=0`), or an expression that jumps, passes a small signal
from its input to its output, and one at its CONTROL moves the instant at which it switches: a pulse-width
modulator (a comparator with a ramp) has its gain, at every sideband. fastspice finds the instants on the finished
waveform, between the time samples too. An element that switches because another one does (a comparator that drives
the gate of a switch, directly or through a resistor and a capacitor) is followed with it. The number of sidebands
is that of `order=`: the pulses that a moving instant makes have a flat spectrum, so a result that sums over many
sidebands (noise that folds) needs a higher `order=` than a smooth circuit; the WARNING `too few harmonics` tells.
The same WARNING comes for a switch that closes onto a capacitor when the highest harmonic is not well above
`1/(2*pi*Ron*C)`: the error falls only with `1/order=` there.

For a level-1 switch in current limit (`Ilimit`), 4.9 and 4.10 pass signals and noise on with the slope that `.tran` uses, while plain
`.ac` and `.noise` use the current divided by the effective voltage of the switch. Both noise analyses take the noise of the
switch itself from that second value.

`cannot take s1: ...` names what has no answer or was not found:

- the control turns exactly where it switches (the top of a sine at the threshold): a small signal decides whether
  it switches at all. Move the threshold or the amplitude.
- a switch or an ideal diode that goes on and off again between two time samples (a clamp that conducts for a moment, with
  two tones): a higher `order=` or `oversample=`. (An expression with `if`, `u`, `floor` and the like is followed there.)
- voltages that jump at the instant are followed too: a switch into resistors, a half bridge, a buck converter with a
  diode, also with a small capacitance at the switched node. The exceptions are a jump that moves the control itself, another
  element at the same node that switches at the same instant by a control of its own (the legs of a full bridge do not touch
  each other and are followed), and an edge that is steep but no jump (`tanh`, a table, `Vh` below 0) and lies between two
  time samples. A small capacitance at the node helps, or a jump in place of the steep edge.
- a switched node with a small capacitance that only a resistor discharges, or a coil with little current, as slowly as the
  highest harmonic shows: `.tran ... steady` with a small tone on the control gives the gain.

Three WARNINGs belong to this. `it could not be shown that b1 does not switch between two time samples` names an
expression whose condition cannot be bounded (a function with a pole, for example). `conditions of b1 on different tones
overlap between the time samples` comes with several tones, when a good part of the result lies where two conditions meet:
a higher `oversample=`. `what a small signal does at an instant at which b1 switches is known roughly only` says how much
of the answer that is.

A smooth law whose peak is narrower than one sample (`1/(1e-6+V(g)**2)` where `V(g)` passes 0) is not looked for: compare
with a higher `oversample=`.

A transistor or diode that switches between two samples is not followed; a WARNING names it: compare with a higher order.
The check for stability says "not checked" if a loop runs through such an instant.

**A converter that sets its own pulse width.** With a plain comparison in the loop (`if`, a switch with `Vh=0`) `.hb` as a
rule finds no solution: the pulse width can only move in whole time samples, and the loop wants a value between them. The
message names the element. Give the comparison a small width for `.hb`, about 1 % of the ramp or less; for a switch
a `Vh` of about -10 % of the ramp:

```text
B1 sw 0 V=V(vin)*limit((V(c)-V(r))/10m+0.5,0,1)   ; .hb and .tran: ramp of 2 V, width 10 mV
B1 sw 0 V=V(vin)*if(V(c)>V(r),1,0)                ; .tran only: the plain comparison
```

`docs/examples/hb/regulator.cir` is a regulator from 12 V to 6 V at 333 kHz: its loop gain is 1 at 15.0 kHz with a phase margin of
11 degrees (little: the output rings), and 1 mV at the reference with 10 kHz gives 10.5 mV at the output, as `.tran` with the
plain comparison does. Take enough frequencies near the crossover: the margins are read between them.
With `order=255` the time samples show the edge and the stability is checked; with `order=63` it is "not checked".
Both forms work in `.tran`, whose time steps find the narrow edge too ("Comparators written as behavioral sources" in
chapter 6).

**Declined:** `.net`, `.lin` and `.sp` together with `.ac ... hb`, and everything `.hb` declines.

### 4.10 Noise while a large signal is on (`.noise ... hb`)

```text
VLO lo 0 SINE(0 0.8 100Meg)
VRF rf 0 0 AC 1 Rser=50
.hb 100Meg order=31                          ; the large signal
.noise V(out) VRF dec 10 100 10Meg hb 1      ; output 100 Hz to 10 MHz, input 100 MHz above it
.meas noise nf FIND V(nfssb) AT=1Meg
.meas noise total INTEG V(onoise) FROM 100 TO 1Meg
```

With the word `hb` at the end, `.noise` computes the noise along the solution of the deck's `.hb` card
instead of at the operating point: the noise figure of a mixer, the output noise of a regulator WHILE a
disturbance is present. Each device makes the noise of its momentary current, and noise from around every
line of the large signal is converted to the output. Without a large tone the results are those of `.noise`.

**The swept frequency is the OUTPUT frequency.** The number after `hb` says where the input is: with
`hb k` it is at `f + k f1`, with two tones `hb k1:k2` at `f + k1 f1 + k2 f2`; `hb` alone means `k = 0`, input
and output at the same frequency. The input frequency is signed: a negative one is the real line at its
absolute value. Example, LO at 100 MHz, output at 10 MHz: `hb 1` is an RF of 110 MHz, `hb -1` one of 90 MHz
(`10 - 100 = -90`). `.ac ... hb` (4.9) counts from the input instead: the same gain is `V(out@-1)`
at 110 MHz there.

**Columns** as in `.noise`, all in V/sqrt(Hz) at the output:

| Column | Meaning |
|---|---|
| `gain` | from the input at the sideband of the card to the output |
| `V(gain@-1)` | from the input at another sideband; which are written: as in 4.9 (`fs_hbside`, `.meas`) |
| `V(r1)`, `V(q1)`, `V(q1.sic)` ... | the share of a part and of its single sources |
| `V(onoise)`, `V(inoise)` | all sources together, and that divided by `gain` (in `.meas` without V(): `FIND gain AT=1k`, `MAX 20*log10(gain)`) |
| `V(nfssb)` | noise figure in dB: all output noise over the part that comes from the source resistor at the sideband of the card alone |
| `V(nfdsb)` | the same with the image `-k` counted as signal too (only with `k` other than 0; an image that is the input itself counts once) |

An element that makes no noise has no column (a coil without a resistance). In a run with `.step`, for `.noise` too, it
has one as soon as it makes noise in any step, with 0 in the others.

The two noise figures need `Rser=` on the input voltage source. The resistor counts with 290 K, as the
definition wants it, all others with the temperature of the circuit.

**Which noise figure is which.** `V(nfssb)` is the noise factor of the standards (Proc. IRE 45, July 1957, p. 983; Federal Standard
1037C): ALL noise at the output, over the part that the source at 290 K brings in at the input frequency. The
noise that the source sends in at the image and around the harmonics of the LO is in the numerator only. So a
mixer without noise of its own that takes both sidebands alike has 3 dB, and `V(nfdsb)`, where both sidebands
count as signal (as with a noise source on the input), 0 dB. A filter that keeps the image out brings
`V(nfssb)` down by itself when it is in the circuit. Some books leave the image noise of the source out of the numerator
as well: that number is `10*log10(F - G(image)/G(signal))` with `F = 10^(V(nfssb)/10)` and the squared gains `G`.
A resistor as the load makes noise like every part; write `noiseless` on it to leave it out, as `.net ... noise=1` does
with its output port. Where nothing converts, `V(nfssb)` is then the `NF` of `.net`.

**Flicker noise** is one slow process per device, multiplied by the momentary current with its sign. A current
that changes its direction without a mean value (a passive MOSFET mixer) therefore brings the flicker
noise to the tone and none of it to low frequencies. Real MOSFETs that are switched off for a part of the
period often have LESS flicker noise than this, because traps are emptied; no device model here has that.
At an output frequency that is a multiple of the tone a sideband stands at 0 Hz, where flicker noise is
infinite: NaN there, with a NOTICE.

**MOSFET and JFET in the linear region.** `.noise` uses the formula of LTspice, `8/3 k T gm`, which gives no channel
noise at all at `Vds = 0`. For a transistor that works as a switch that would be wrong, so `.noise ... hb`
takes the noise of the channel's conductance in the linear region, `4 k T gds` at `Vds = 0`, and meets the
formula of `.noise` where saturation begins. A NOTICE names the transistors and says how much the output
noise differs from that with the formula of `.noise`. `.options fs_noiselin=1` gives `.noise` (and the noise figures of
`.net`) the same channel noise and the same NOTICE; the default `0` keeps the results of LTspice. It applies to
level 1 MOSFETs, VDMOS and JFETs.

**Messages.** After the sweep, fastspice solves up to three frequencies again with twice the harmonics:
`NOTICE: .noise hb: too few harmonics for the noise` means that a column would change by more than 1 % of
itself (the gain of another sideband: 1 % of the largest one), names the one that changes most, and the order to use. With a
hard switch into a load far above its `Ron` the noise is too high at first and falls towards the right value only with
the root of the order: there twice the order shows a small part of what is missing. Another NOTICE says when a different sideband has more than ten times
the gain of the one on the card.

**Oscillators: phase noise.** With an oscillator (`.hb ... osc=`, 4.8) the same card gives the noise beside its line:

```text
.hb 19Meg osc=V(c) order=31
.noise V(c) Vcc dec 10 100 1Meg hb           ; 100 Hz to 1 MHz above the line; hb 2: above the second harmonic
.meas noise pn10k FIND V(ssb) AT=10k         ; dBc/Hz
```

- The swept frequency is the DISTANCE from the line, because nobody knows the frequency found before the run. The number after `hb`
  is the harmonic of the output, 1 if there is none. The sweep ends at half of the oscillator's frequency.
- `V(ssb)` is all noise at this distance above the line, over the power of the line, in dBc/Hz: what a spectrum analyser shows.
  `V(pn)` is the part of the phase alone. Close to the line both are the same; far away `V(ssb)` has the noise of the amplitude and
  what the circuit adds, and `V(pn)` goes on falling with 20 dB per decade. `V(onoise)`, `V(q1)` ... are as above.
- Nothing holds the phase of an oscillator, so noise makes it wander: its variance as a time grows by `c` per second. The log has `c`,
  its shares per part, the jitter of one period `sqrt(c T)`, and the distance up to which the line is flat, `pi i^2 f0^2 c` for harmonic
  `i`. With that corner the power of the line and its noise together stay the power it would have without noise (Demir, Mehrotra,
  Roychowdhury, IEEE Trans. Circuits Syst. I 47(5), 2000).
- Flicker noise makes 30 dB per decade. Where it alone moves the phase by more than 0.3 rad, the formulas do not hold: these rows
  are NaN, and a `NOTICE` says up to which distance. A `.meas noise` whose range touches them gives `nan` and says so: use `FROM`.
  Above it the values are the usual `L(f)`, half of the density of the phase. A spectrum analyser that looks for long also sees the
  line wander: up to about ten times that distance it can show several dB more.
- `gain` is from ripple of the source on the card, at the swept frequency itself, to the sideband above the line: with the supply
  as the source it shows how far the supply pulls the frequency, `gain = A K / (2 f)` with `K` in Hz/V and `A` the peak value of the line.
  Below the corner of the line `gain` and `V(inoise)` are not corrected: they go on as if the line had no width.
- `c` comes from one solution of the adjoint equations, the whole noise from the ordinary ones. Both are compared in every run and
  `c` once more with twice the harmonics: more than 1 % is a `WARNING`. Another one says when the time samples are too coarse to let the
  phase move freely, which happens with hard edges and few harmonics; what they add is taken out of the result.
- Not split into amplitude and phase noise: `V(ssb)` minus `V(pn)` also holds what the two have in common.
- In Python the columns are in `r.vectors` (`r.vectors["V(ssb)"]`); `r.sidebands` is for driven circuits only.
- `docs/examples/hb/osc_noise.cir` is the Colpitts oscillator of 4.8 with its phase noise.

**Not included:** the jitter of driven circuits, the split into amplitude and phase noise. Noise at the control of a
hard switch moves its instant and counts (4.9). Declined: devices without a noise model, as in `.noise`, and everything `.hb` declines.

### 4.11 Many runs from one settled state (`.tran ... save`, `start=`, `then=`)

A converter needs many clock periods to settle, and a load step, another load or a short circuit at its
output is over in a few of them. Settle once, and start every variant from there. The state is
complete: voltages, currents and everything a part remembers (charges, held values, waves on lines,
delays, states of switches, logic and state machines). Not in LTspice in this form.

**Variants of one deck**: `then=` on a card with `.step`.

```
.param Rload=10
.step param Rload list 10 5 2 0.1
.tran 0 50m 0 100n steady then=200u
```

The deck runs once without its `.step` cards until it is settled, here with `Rload=10`, the value of its
`.param`. Then every point goes on from that state for 200 us with its own value, which acts at once, as
a load step does. `--jobs` runs the points at the same time. Without `steady` the first run goes to tstop. To
settle every point with its own value, leave `then=` out.

Time saved, for a synchronous buck converter (12 V to 6 V, 100 kHz, 100 uH, 10 uF, ideal switches) with this
card, which settles after 3.35 ms. Compared are runs of 3.55 ms from 0 with the load step at 3.35 ms, one
thread, Mac with Apple silicon, best of 5:

| | from 0 every time | `then=200u` |
|---|---|---|
| 4 loads | 0.089 s | 0.030 s, 3 times faster |
| 4 loads at 8 phases, 32 points | 0.71 s | 0.067 s, 11 times faster |

The gain grows with the number of points and with the settling time in relation to `then=`.

`phases=8` (2 to 64; with `steady`) starts every point at 8 places of the clock period, for events that do
not care about the clock. They are the outermost `.step` level, the parameter `phase` = 0 to 7.

**Through a file**: `save` writes `<deck>.fst` next to the `.log`, `start=` reads it.

```
.tran 0 50m 0 100n steady save        ; at the settled point; without steady: at tstop
.tran 0 50m 0 100n save at=20m        ; at 20 ms, and the run goes on
.tran 0 200u 0 100n start=a.fst       ; 200 us from the state in a.fst
```

With `.step` the file has the state of every point, and a deck with the same `.step` values takes its own. With `then=`
it has the state all points start from. The file is for the version of fastspice that wrote it; it holds
names of nodes and parts, no paths. A damaged file and one of another version are refused.

**A source that starts with the variant**: the word `inject` at the end of a V or I source.

```
Iload out 0 PULSE(0 5 10u 100n 100n 50u 1) inject
```

Its times count from the start of the variant (or from the save point, in the run that saves on its way).
Before, it has its first value. PULSE, SIN, EXP with all six values and PWL; TONE where the run starts from a
state. All other sources go on in time: the clock of the converter keeps its phase.

**Times.** The time in the raw file starts at 0, as after `steady`, and `Offset` has the time of the state. `.meas`
counts on the same axis, and tstop, tstart and `at=` of the card do too.

**What may change.** Every value: R, L, C, model parameters, sources, temperature, switch and logic
parameters, options. A capacitor keeps its voltage and a coil its current, also when C or L changes. Parts
without a memory (R, sources, controlled sources) may be added or removed. The log names the parts that have
other values than in the state. **What cannot change** is refused with the name of the part: a new or a missing
capacitor, coil, transistor or gate, other nodes, a part of another family, a longer delay or another
impedance of a line, other data of an S-parameter part or of a lossy line, a series resistance of a capacitor
that is 0 on one side only. Put such a part into the first run already, with a harmless value: a switch that is open, `Rser=1u`,
the longest delay. A part of the same family with another function (an AND for an OR, a BUF for a SCHMITT) is
NOT refused: it runs from the state of the old one, and the log names it among the changed values.

A lossy line has a model up to the frequency that the fastest source needs. When the injected edge is faster
than every source of the first run, the run is refused with the value to give: `fmax=` on the line in both runs.

**Same bits.** A run from a file or from memory gives the same bits as the run that wrote the state on its way
and went on, on every machine and with any `--jobs`. Compared with a run WITHOUT a save point there is a small difference: the
time steps start again at the save point, so it is as large as the error of the time step (below 5e-4 of
the signal in the tests of all kinds of parts). The same maximum time step belongs to that: give Tmax, because its default is
tstop/1024.

**Is it settled?** `save at=` and `then=` without `steady` take the state as it is at that time; whether that is
settled only `steady` tests. Read its line in the log. When a value changes, what follows is the transient
after the change, and its end may be far from settled: a variant with another duty cycle or a larger output
capacitor needs its own time.

The first row is the saved point itself: a source or a part with another value acts from the second row on.
There the current of a B source with `ddt()` is shown without the part of `ddt()`; all rows after it are right.
The shown currents `I(B..)` and `Ix(..)` of the first two rows may differ in the last digits (about 1e-12 A) from
those of the run that saved on its way.
`I(L)` in the file contains the current of the default damping resistor (4.7), the state itself does not.

### 4.12 Schematics (`.asc`)

Every command that takes a deck also takes an LTspice schematic: `fastspice -b board.asc`, a study or an EMC plan
with `deck = "board.asc"`, `fastspice.run("board.asc")` in Python. The results are those of the netlist LTspice exports
for the sheet; the `.log` and `.raw` stand beside the schematic, which is never changed.

```console
$ fastspice netlist board.asc                # look at the netlist
$ fastspice netlist board.asc -o board.cir   # keep it, e.g. to change it by hand
```

**Symbols.** The sheet says where a part is, but its pins are in the symbol file (`.asy`). fastspice brings none of LTspice's
symbols along. It looks for them in this order: the folder of the schematic, each `--lib DIR` (its `sym` folder first), LTspice's own
library on this computer (not with `--no-ltspice-lib`). A symbol that is not where the sheet says is then looked for by its
file name in the whole symbol library. The basic parts (R, L, C, sources, diode, transistors, switch, ...) work without any
symbol file: fastspice knows where their pins are, and a note names each symbol it had to do that for. If another symbol is missing, the run
stops with its name and the folders searched. On a computer without LTspice, copy the missing `.asy` files into the
folder of the schematic, or copy LTspice's `lib` folder and give it with `--lib`; the parts need their models (`.lib`) from there anyway.

**Names.** Nets without a label are called as in LTspice (`N001`, `N002`, ...), so `V(n001)` in a `.meas` or a
plot is the same net. These numbers change when wires are moved: put a label on a net you want to look at. Part names get the
letter of their kind when they do not start with it: a transistor `T1` is `Q§T1`; chips and blocks always get an `X`: `U1` is
`XU1`. This is how LTspice XVII writes them; version 26 writes `X§U1`.

**Blocks** (a sheet inside a sheet). A symbol without a prefix stands for the schematic of the same name, which is looked for beside
the sheet and beside the symbol. Labels with the names of the symbol's pins are its connections. A space in the file name
is `§` in the netlist (`my§divider`); LTspice 26 exports no netlist for such a sheet. Values for it go into `SpiceLine` of
the symbol on the sheet (`Rload=50 Cout=22u`), and `.param` on the inner sheet gives their defaults. Of the directives on the inner sheet
those that describe the circuit count (`.param`, `.func`, `.model`, `.subckt`, `.lib`, `.inc`, `.ic`, `.nodeset`, `.global`). Analyses, `.options`, `.meas`, `.step` and
`.save` have no effect there, as in LTspice; a message says so. The nets inside are `V(xu1:name)`.

**Buses.** A label `D[0:3]` stands for four wires `D[0]`..`D[3]`, and `clk,data` for two. A part named `R[0:3]` is four parts: the first gets the first wire of
the bus, and so on, so on a label `D[3:0]` `R[0]` is at `D[3]`. If there are more parts than wires, the rest stays open; a single part gets the first wire. The
wire of a bus tap needs a label (`D[2]`), else it is not joined to the bus. All this is LTspice's way; when the numbers do not match, or a label is missing, a warning says so.

**Messages** name the line of the `.asc` file.

- A note names chip pins with nothing connected; a warning, the same for a basic part (often a wire that ends just beside the pin), a
  label that touches nothing, a bus that does not fit its part, and an attribute fastspice does not know.
- The run stops, with the reason, at anything that could change the circuit and is not understood: a missing symbol, two parts with one name.
  In blocks: a directive fastspice does not know there, a pin without its label or joined to ground beside other grounds, a pin that is a bus, gaps in the pin order. For these, export the netlist in LTspice (View > SPICE Netlist) and run that.
- Two labels on one wire join their nets on the whole sheet, `0` wins. Along a chain (`AGND` and `0` on one wire, `AGND` and `AREF` on another)
  LTspice 26 may leave `AREF` without ground; fastspice joins them as drawn and warns.
- Labels that look like automatic names: LTspice skips a number `N005` or `P001` that is also a label, and so does fastspice. Do not use
  a label like `NC_01`: LTspice does not join its pins, so they stay open here too, with a warning.
- A schematic cannot be included with `.inc` or `.lib`; include its netlist.

**Compared with LTspice.** The rules were checked on 7,597 public schematics against the netlists LTspice wrote for them:
in all of them the same pins are connected. About 290 netlists differ in a chip's line, because its symbol file changed between LTspice versions: use the
symbols and the models of the same version. Blocks, buses and odd names were checked with 36 sheets drawn for that.

### 4.13 Self-heating of a power part (`.heat`)

RDS(on), threshold voltage and diode voltage depend on the junction temperature Tj, and Tj depends on the loss. With one card per
part both are solved together:

```spice
M1 sw g 0 0 MYFET
.heat M1 foster=0.02,30u,0.15,1m,0.33,20m sink=1.5 csink=80 amb=40
```

| Word | Meaning |
|---|---|
| `foster=R1,tau1,R2,tau2,...` | the table of the data sheet, junction to case: K/W and seconds, up to 12 pairs |
| `cauer=R1,C1,R2,C2,...` | the ladder from the junction to the case: K/W and J/K |
| `rth=R` | only the final value is known: enough for `.op`, `.dc` and `.tran ... steady` |
| `sink=R` `csink=C` | case to ambient: pad or insulator plus heat sink, K/W and J/K. Without `sink=` the case stays at `amb` |
| `amb=T` | ambient temperature in °C, default the temperature of the deck |
| `case=NODE` | instead of `sink=`: the case is a node of the circuit where 1 V is 1 °C, 1 A is 1 W and 1 F is 1 J/K |
| `tjmax=T` | the limit, default 175 |

Values may be expressions in `{}`. The part can be R, D, Q, J, M, Z or a subcircuit X, also one inside a subcircuit (`.heat x1.m1 ...`). `V(m1:tj)` and `V(m1:tc)` are
junction and case in °C: columns of the `.raw`, for `.meas` and for expressions. The log says for every part

```
.heat M1: Tj mean 109.60 C, peak 110.98 C at 20.0000 s, end 110.98 C; mean loss 46.7839 W
.heat M1: Zth junction to case, one pulse, K/W: 1us 0.0010, 10us 0.0095, 100us 0.0637, ..., settled 1.0000
```

**Several parts on one heat sink:** give each `case=hs` and write the sink as ordinary parts:

```spice
.heat M1 foster=0.02,30u,0.4,10m case=hs
.heat D1 foster=0.05,40u,0.9,12m case=hs
Rsink hs air 0.8
Csink hs 0 150
Vair air 0 40
```

With `uic` this sink starts at the `IC=` of its capacitor, 0 °C without one, and the parts at their `amb=`: for a cold start at 40 °C write
`Csink hs 0 150 IC=40` and `amb=40` on both cards (a WARNING says when they differ by more than 1 K). With `startup` a DC source such as `Vair` rises from 0:
write `Vair air 0 PWL(0 40)`.

A part with `m=3` is three equal parts: each has the network of the card, all sit on the one sink.

**A part that is a subcircuit** (`.heat X1 ...`), as most models of power transistors are: everything inside has the one
temperature Tj. Its transistors, diodes and resistors with `tc=` follow it, and so does `temp` in the expressions of its B, E, G and R parts. The loss is what comes in over the pins, V times I, with
what the capacitances store for a moment. Refused with the reason: a value that is computed from `temp` before the run (a `.param`, the value of a C or L), Verilog-A, IBIS and A-devices inside, a model in which nothing
knows the temperature, and one with thermal pins of its own (`Tj`, `Tcase`): connect those to R, C and V. A value handed in from outside
that was computed from `temp` there stays as it is.

**Check the table with the curve.** Many data sheets print a table "Ri, τi" beside the drawing of a *ladder* in which `Ci = τi/Ri`. Read as `foster=` such
a table gives far too much for short pulses (2.5 times in one example). Therefore the log prints Zth for one pulse: compare two or
three values with the curve of the data sheet. If they do not fit, write the same table as a ladder:
`cauer=0.02,{30u/0.02},0.4,{10m/0.4}`.

**What you get**

- `.op`, `.dc`: the temperature at which loss and cooling balance. `.op` also gives the loop gain in the log: the part of a small rise of Tj that comes back as
  additional heat. At 0.5 every kelvin from outside becomes 2 K, at 1 there is no balance.
- `.tran`: the true Tj at every time of the simulated time. It starts at the balance of the operating point, with `uic` at ambient temperature (for a
  short circuit or a start from cold). Between two points `.meas` reads a straight line: with long steps give a maximum time step.
- `.tran ... steady`: the settled temperature of a circuit that switches in microseconds and heats for minutes, with the ripple of Tj in the
  kept periods. When the circuit is steady, the temperatures at which the mean losses balance with the cooling are put in and the run goes on from there, until
  they fit within 0.1 K; usually three to seven rounds. The log gives the loss at the first temperature beside the final one, and the loop gain. Take
  tstop long enough for all rounds (it is only an upper limit); a WARNING says when it was too short. The cooling may then have only
  R, C, V and I with constant values. With `rth=` the ripple is not known, the mean is.
- There is no heating curve over minutes for a circuit that switches in microseconds.

**Warnings and stops**

- Tj above `tjmax`: a WARNING with the part, the temperature, and in `.tran` the time. The result is there.
- More than 100 K above `tjmax`, or thermal runaway (the loss rises faster with Tj than the cooling takes away): the run stops with an error. What was calculated until then is kept.
- A model that does not know the temperature: Tj may come out **too low**. Most VDMOS models have a constant RDS(on), because `trd1=` is
  missing on the `.model` card (typical 5m to 8m, per K). A WARNING says so when RDS(on) at 10 V gate rises by less than 10 % from ambient to Tj, 25 K apart or more: compare RDS(on)
  at Tj with the data sheet. An R without `tc=` gets the same warning (`tc=0` if it really is constant), and every Z, because the turn-off of the
  IGBT model is as fast hot as cold: give `tau=` for the hot part. For a subcircuit the loss itself is
  looked at, in `.op` and with `steady`: a WARNING when it changes by less than 10 % from ambient to Tj.

**Limits.** Not with `.ac`, `.noise`, `.tf`, `.hb`, `.fra` and `.pop`. A part with `.heat` cannot have
`temp=` on its line. The package has one temperature for the whole chip. A `.tran` with `.heat` needs an operating point: for a circuit that has none (a free-running oscillator, a latch that reads its own output) the run stops with a message about the balance of the temperatures; write `uic` on the `.tran` line then. A heated transistor costs about two to three times the time of the same one without.

### 4.14 The settled state of a switching circuit (`.pop`)

```
.pop V(clk)=0.5 rise maxperiod=3u              ; alone: writes 5 settled periods
.pop V(clk)=0.5 rise maxperiod=3u cycles=2     ; 2 periods
.tran 0 200u                                   ; with a .tran: this run starts settled
```

A converter with a large output capacitor and a slow loop needs thousands of periods until it
repeats. `.pop` computes the state it ends in: it runs one period, looks how the voltages of the
capacitors and the currents of the coils at its end follow those at its start, corrects the start
and repeats this until both are the same. Tens of periods are enough for a circuit with a few
capacitors and coils; each of them costs one more period for the first correction.

A period goes from one trigger to the next: the time at which `V(node)` passes `level`, `rise` (the
default) or `fall`. A clock, a ramp or the output of a comparator is a good trigger. The period
need not be known, so a circuit that sets its own frequency works too. Time 0 of the result is the
trigger.

| Key | Meaning |
|---|---|
| `maxperiod=` | the longest time from one trigger to the next (needed); the first pulses of the run may be up to 20 times longer |
| `tol=1e-9` | settled when no state changes by more than this part of itself over a period |
| `passes=20` | corrections at most |
| `cycles=5` | periods written when the deck has no `.tran` |
| `onfail=0` | no settled state found: 0 stops with an error, `-1` runs 100 `maxperiod`, a time runs that long, both from where the search ended and with a WARNING |
| `uic` | the search starts as `.tran ... uic` does, from the `IC=` values |

What the `.log` says:

- `pop: settled state found: ...` with the periods run, the period, the largest change of a state over
  it, and which. `left to the settled state`: how far a voltage or current still moves when
  everything that keeps something is corrected once more, as a part of itself.
- `NOTICE: settled state found: ..., above tol`: the change does not fall any more, it is the noise of
  the time steps (below 1e-6).
- `WARNING: .pop: this periodic state is unstable`: a small change of it is larger one period later,
  by the factor given. The state exists, but a real circuit leaves it. A `.tran` from it leaves
  it too.
- `.pop: no settled state found: ...` (an error, or a WARNING with `onfail=`) names the state that did
  not repeat. A circuit that oscillates at half its clock frequency has none for one period: put the trigger on a signal of
  half the frequency.

Sources must repeat with the period (`PULSE` with a period, `SINE`, `EXP` and `PWL` that end). What
happens once, for example a load step, is held at its first value until the settled state is found
and starts with the run. A `PULSE` with a longer period that has no edge and no ramp during the whole search is held
too, for the `.ac` as well; one NOTICE names it with its period and value. `.pop` sets `.options fs_bloc=2 fs_swlocj=5`
(section 6 has the first), which place the edges of gates and of switches exactly, because a start can
only be corrected when every edge follows it smoothly. The step is at most 1/500 of the period;
`Tmax` of the `.tran` makes it smaller. A source with `IDLE_IN_POP=YES` (SIMPLIS files) is held too.
Not with `.heat`.

**`.ac` with `.pop`** gives the answer of the switching circuit itself to small tones, for example the
loop gain of a converter:

```
VAC fb out 0 AC 1
.pop V(clk)=0.5 rise maxperiod=3u
.ac dec 20 100 200k
```

There is no averaged model: at each frequency one period is run with a small tone on the `AC` sources,
and one for every state moved a little; both together give the answer to a tone that lasts for ever. The sampling of the
modulator is in it, also above half the clock frequency. Every result is the part at the frequency of
the tone. An `AC` source needs a DC value only, no `SINE` or `PULSE` of its own. The loop gain here is
`-V(out)/V(fb)`; `.loopgain` and `.net` do not go with `.pop`.

Every point is computed with two sizes of the tone, a factor 10 apart. Where they differ by more than
0.1 dB or 1 degree a third one is tried; if no two agree, `WARNING: .ac with .pop: V(x) is not settled
at 14 of 84 frequencies ...` names each signal concerned, the frequencies and the difference. Do not
read a crossover or a margin from that signal there.

The charge of a MOSFET or diode and the integral of `idt` count as states too when more than 1 % of a
change is left of them after a period. The waves on a line do not. `.ac` around an unstable state (see the
WARNING above) is computed as well: the gain of a loop that is not stable.
When no settled state is found, `.ac` ends with that error, also with `onfail=`: there are no numbers.

### 4.15 Factors on C, R and L inside a model (`.scale`)

The capacitance of a ceramic capacitor falls with DC bias, temperature and age, the inductance of a coil with current. A maker's model
often gives the value of a new part at 0 V. One card in the deck changes it, the model file stays as it is:

```spice
V1 in 0 AC 1
X_C7 in 0 CER10U
.lib cer.lib
.scale X_C7 C=0.38
.ac list 10k
.meas ac c find abs(im(I(V1)))/(2*pi*10k) at 10k
```

The part has 10 µF, 3 mOhm and 0.5 nH. The log names what was multiplied; the measured capacitance is 3.8 µF (-108.404 dB):

```
NOTE: fs:scale:done at cap.cir:5: .scale X_C7: C x 0.38 (1 value)
c: abs(im(i(v1)))/(2*pi*10k)=(-108.404dB,0°) at 10000
```

- One or more parts, then one or more of `C=`, `R=`, `L=`. A pattern works as in `[tolerance]` (5.11): `.scale X_C* C=0.6`; `*` stands for any characters except
  the dot, `X1.XC3` is a part inside `X1`, the exact name beats a pattern. The card with the exact name then counts alone.
  A chip `U1` of a schematic is `XU1` (4.12).
- A factor may be an expression: with `.param k=0.6` and `C={k}`, `.step`, `fastspice opt` and `fastspice tol` move it.
- Every C, R and L in the part is multiplied, after the model's own expressions, also in subcircuits inside it. `Rser=` and `Rpar=` follow
  `R=`, `Lser=` follows `L=`, `Cpar=` follows `C=`. The coupling of a `K` stays. `R=` also reaches helper resistors of a model (1 MOhm to ground, thermal networks).
- A C with `Q=` and an L with `Flux=` are multiplied too, with a `NOTICE`: if the model already contains the DC bias, a factor for the bias
  would count it twice.
- Not multiplied, with a `WARNING` that names them: controlled sources (a model may make its capacitance with them: check the part with `.ac`), lines, coils on a magnetic
  core, Verilog-A, IBIS and S-parameter parts, and with `C=` or `R=` diodes, transistors and switches. `R=1.2` on the model of a power transistor reaches only
  the resistors around the channel: its on-resistance does not rise by 20 %.
- Refused: a part that is not a subcircuit, an S-parameter file as a part, a factor that is not above 0, a letter that finds nothing to multiply (`R=1.1` in a model without R),
  a part inside another scaled one, two cards for one part, and the card in a library file.

## 5. Outputs

What a run writes is in 5.1 to 5.5. The rest of the chapter are tools: 5.6 and 5.7 work on the result of a finished
run (or run the deck first), 5.8 and 5.9 deal with library files, 5.10 and 5.11 run a deck many times.

An output never overwrites its input: when an output path (`.log`, `.raw`, `.stats.json`,
`--raw-stream`, `--jobs-report`, `--bin` of `fft` and `analyze stft`, or
`--export` of `analyze sparam`) is an input deck or the
file that is read, also through a link, the command stops with a usage error (exit 2) before any
file is touched.

### 5.1 `.log`

LTspice 17 format, UTF-16LE: program line, `Circuit:`, `Start Time:`, solver and option lines,
operating-point status, per-step lines (`.step rl=1000`), `.meas` results, `.four` tables,
warnings and notices LTspice also writes, `Total elapsed time: <s> seconds.` The elapsed time
covers the whole job from reading the deck through the simulation, the `.meas` evaluation and the
output files up to writing the log; process start-up is not in it. A failed run (exit
1) writes the lines so far and LTspice's `Fatal Error:` line (`Fatal Error: Analysis:  Time step
too small; time = <t>, timestep = <h>`); it never has a `Total elapsed time` line. Read it with
`iconv -f UTF-16LE -t UTF-8 deck.log`.

### 5.2 `.raw`

LTspice binary raw format (header text in UTF-16LE, binary values; float32 unless `numdgt>=7`
or `--raw-double`; AC complex double). LTspice's viewer and LTspice raw readers open it. Variable
names and order follow LTspice (`time`, `V(node)`, `I(R1)`, device currents). A dot in the name of a part or node
(`R_a.b`) belongs to the name: `I(R_a.b)`. Stepped runs hold
all points, as LTspice. A `.hb ... wave` run also writes `deck.wave.raw` (4.8; not with `--no-raw`
or a stream). `.savebias` and `.wave` write the files they
name (4.1). Not written: `.op.raw`, `.fft` (see section 9).

Write while simulating: the `.raw` is written during the run, so a viewer can open it early.
A failed run leaves no `.raw` (an old one is removed first); a killed run leaves one whose
`No. Points:` reads `incomplete`. Outputs of an earlier run (`.log`, `.raw`, `.stats.json`) are
removed before a deck runs, so a failed run never leaves stale files that look like its own.

### 5.3 `--raw-stream` (FSRS-1)

`--raw-stream PATH|-` sends the same waveform as a framed stream to a file, FIFO or stdout
(`-`) while the run proceeds, instead of writing `deck.raw`. FSRS-1 is fastspice's own format
(LTspice tools do not read it). One deck per process; not with `--no-raw` or `--hosts`.
Converting a complete stream back gives the `.raw` of the same run byte for byte.

Layout (all integers little-endian): a 16-byte preamble (`FSRSTRM\0`, `u16` major 1, `u16`
minor 0, `u32` 0), then frames of a 16-byte header (`[u8;4]` tag, `u32` flags, `u64` payload
length) and the payload. Flag bit 0 = optional: skip an unknown optional frame; an unknown
non-optional tag is an error.

| Tag | Payload |
|---|---|
| `HEAD` | `u32` variables, `u32` record bytes, `u8` form (0 float32, 1 double, 2 complex), 3 zero bytes, `u32` header length, the `.raw` header text (`No. Points:` reads `stream`) |
| `STEP` | stepped runs, before each point's rows: `u64` point index, `u64` first row, `u32` label length, UTF-8 label (`rl=1000`) |
| `ROWS` | `u64` first row, `u32` n, `u32` 0, n records exactly as in the `.raw` |
| `END` | last frame of a complete run: `u64` rows, `u64` points, `u64` record bytes, `u64` frames |
| `ERRO` | last frame of a failed run: `i32` exit code, `u32` 0, `u64` rows sent, `u32` length, UTF-8 message; a deck that does not load sends only `ERRO` |

A stream without `END`/`ERRO` is truncated. Minimal reader (Python 3, tested on v1 output):

```python
import struct, sys

def frames(f):
    pre = f.read(16)
    assert pre[:8] == b"FSRSTRM\0" and struct.unpack("<H", pre[8:10])[0] == 1
    while True:
        h = f.read(16)
        if len(h) < 16:
            raise EOFError("TRUNCATED: no END/ERRO frame")
        tag, flags, n = struct.unpack("<4sIQ", h)
        yield tag.rstrip(b" \0").decode(), flags, f.read(n)  # "END" is padded to 4 bytes

f = sys.stdin.buffer if sys.argv[1] == "-" else open(sys.argv[1], "rb")
for tag, flags, p in frames(f):
    if tag == "HEAD":
        nvars, reclen, form, hlen = struct.unpack("<IIB3xI", p[:16])
        names = [l.split("\t")[2] for l in p[16:16 + hlen].decode("utf-16-le").splitlines()
                 if l.startswith("\t") and len(l.split("\t")) > 3]
        print("variables:", names, "record bytes:", reclen, "form:", form)
    elif tag == "STEP":
        idx, first, ln = struct.unpack("<QQI", p[:20])
        print("step", idx, p[20:20 + ln].decode())
    elif tag == "ROWS":
        first, n, _ = struct.unpack("<QII", p[:16])
        print("rows", first, "..", first + n - 1)
    elif tag == "END":
        print("end: rows=%d points=%d" % struct.unpack("<QQ", p[:16]))
        break
    elif tag == "ERRO":
        code, _, rows, ln = struct.unpack("<iIQI", p[:20])
        print("failed, exit", code, p[20:20 + ln].decode())
        sys.exit(1)
    elif not flags & 1:
        raise ValueError("unknown frame " + tag)
```

```console
$ fastspice -b four_l7.net --raw-stream four_l7.fsrs
$ python3 fsrs_read.py four_l7.fsrs
variables: ['time', 'V(s)', 'V(b)', 'I(D1)', 'I(R1)', 'I(V1)'] record bytes: 28 form: 0
step 0 rl=1000
rows 0 .. 1507
step 1 rl=2000
rows 1508 .. 3015
end: rows=3016 points=2
```

Each record is the `.raw` record: the axis then the variables, in the value form of `HEAD`
(float32 records store `time` as a double).

### 5.4 `.meas`

Results go to the `.log` as LTspice prints them (`a1: AVG(v(out))=0.30076 FROM 0 TO 0.001`); a
failed measurement is reported as LTspice reports it, and stepped runs tabulate each
measurement over the steps. Evaluation follows LTspice 17.2.4, including its float32 values;
`--meas-f64` evaluates on double values instead.

**Small averages of fast-switching signals.** Before `.meas` (and before writing the `.raw`), fastspice
blends each saved point with its neighbours, as LTspice does ("modified trap"). On a signal with fast
edges and few points per edge, a small `AVG` or `INTEG` can come out wrong although the simulation
is right. Example (`tl_pll_bjt`, the average of `V(pdp)-V(pdn)` from 40 to 50 ms, fastspice 1.0.4):

| Measurement | Average |
|---|---|
| `.meas AVG`, default time steps | 22 mV |
| integrator inside the circuit, default time steps | -7.0 mV |
| `.meas AVG`, maximum time step 20 ns (converged) | -7.4 mV |
| `.meas AVG`, default time steps, 0 V sources (below) | -7.2 mV |
| `.meas AVG`, maximum time step 100 ns | -7.1 mV |

Ways around it:

- `--option fs_meassmooth=0` (or `.options fs_meassmooth=0` in the deck): `.meas` reads the values before the
  blending. The simulation and the `.raw` do not change. Use it for `AVG` and `INTEG`. A current that
  alternates from step to step (a voltage source directly across a capacitor) is then also seen as
  it is by `MAX`, `MIN`, `PP`, `RMS` and `FIND`. LTspice refuses a deck that
  sets an option it does not know, so use the command-line form for a deck that has to run in both.
- Connect a 0 V source from the measured node to an otherwise unused node: `VRAW out out_raw 0`. The
  nodes of independent voltage sources are not blended, and the simulation itself does not change.
  This was measured with fastspice only, not with LTspice.
- Set a smaller maximum time step (`.tran 0 50m 0 100n`).

`.options method=trap` and `.options plotwinsize=0` do not change the blending.

**Harmonic balance.** `.meas hb` reads the lines of `.hb` and has the functions `THD`, `GAIN`, `DBM`, `IP3`, `IP2` and
`P1DB` (4.8, "Measures").

**`max()`, `min()`, `limit()`, `>` and `<` in `.meas ac` and `.meas hb`.** Values in dB, logarithms and real numbers are
compared with their sign: `max(db(V(out)),-60)` of -20 dB is -20 dB. A signal such as `V(out)` counts by its magnitude,
and a `NOTICE: core:meas:order` names the measurement; write `mag()`, `re()` or `db()` to say what you mean.
LTspice 17.2.4 fails such `.meas ac` cards. `.meas ac x MAX db(V(out))` ignores the sign, as LTspice does (of 0 to -40 dB it
gives -40 dB); the same NOTICE then says what the largest value is. `MAX mag(V(out))` has no such trap.
In `.meas tran`, `dc` and `op`, `db(V(a))` is the dB of the magnitude, also of a negative voltage (-0.1 V is -20 dB), and
counts with its sign everywhere; LTspice fails `db()` there.
A signal that is exactly 0 at a point (often the first one: 0 Hz, t = 0) has the level minus infinity there. In `.meas ac`,
`MAX` and `PP` skip that point, and `AVG`, `RMS` and `INTEG` give `nan`. In `.meas tran` and `dc` it counts as -1e308, which
makes such averages useless. A NOTICE says so; `FROM` and `TO` leave the point out.

**Operating point.** `.meas op x FIND V(out)` fails as in LTspice (`FIND can not be evaluated over an
interval`); write `.meas op x PARAM V(out)`.

**Differences of nodes.** A node that a voltage source holds is not blended, other nodes are (LTspice does the same).
`V(a,b)` between such a node and another one is therefore wrong by what the blending changes on one side only, in
`.meas` and in the `.raw` alike. That matters when both swing far within a few time steps: a 12 V difference
under an 8 kV discharge once read 19.55 V. Use a smaller maximum time step there, or measure across a part that the
current flows through. `fastspice emc` blends both nodes alike.

### 5.5 `--stats` and `deck.stats.json`

`--stats` prints one line per step on stderr (`fastspice: step 0: spec FSSPEC-2 tier T1 points
251 rejected 1 iterations 504 (op 0) g6 0 lu auto`) and writes `deck.stats.json` (also for a
failed run). Top-level keys: `spec`, `mode`, `wall_s` (the job's wall time up to writing the
stats file) and its parts `load_wall_s` (reading and loading the deck), `sim_wall_s` (simulating
every point), `meas_wall_s` (`.meas` evaluation) and `output_wall_s` (the rest of the output
writing), `nsteps`, the summed counters (points,
rejected points, Newton iterations, loads, solves, guard counters `g2_*`, `g6_*`, `g12_*` ...),
`steps` (one object per `.step` point) and, on failure, `failed` (`step`, `label`, `message`,
`t`). Counters are diagnostics; the guard counters count the safety checks of section 6.
The `*_wall_s` times and timing-dependent counters vary from run to run; every other value is
reproducible.

### 5.6 EMI receiver (`fastspice emi`)

`fastspice emi run.raw TRACE... [options]` runs an emulated CISPR 16-1-1 EMI receiver on the
transient of a `.raw` (written by fastspice or LTspice) and compares it with the CISPR 32 /
EN 55032 conducted mains-port limits. It is post-processing only: the deck needs no extra
command (it stays portable to LTspice) and the simulation output is unchanged. The same code
runs in the browser build (web package `emiInThread`).

```
fastspice -b adapter.net
fastspice emi adapter.raw --lisn "V(lisn_l),V(lisn_n)" --from 0.5m --to 1.5m
```

- Input: the receiver input voltage, normally the 50 ohm measuring port of a LISN
  (V-network) per line, read in dBuV (RMS); the limits apply to these lines. A current reads
  in dBuA (no limits). `--lisn L,N` adds the common mode (L + N) / 2 and differential mode
  (L - N) / 2 of the pair (readings only).
- Window (`--from`, `--to`; default the whole run, the intersection of all `.step` runs): treated
  as one period of a repeating signal. A real test sweeps whole mains cycles; a window inside
  the bridge conduction interval reads QP / AVG higher than a full cycle.
- `--period T` says after which time the signal repeats: the window is cut at its start to whole
  periods, and a burst reads the same wherever it lies in it. Without it nobody knows whether the
  two ends fit together, so the first and the last 50 us (at most 5 % of the window) are faded and
  read too low. A line that passes that way is measured once more without fading; when it would
  then be over a limit it is `INCOMPLETE`, and the notice names the frequency.
- `--every T`: **what the window holds comes only every T seconds**, and T is longer than the window (a burst every
  100 ms, a load that switches once a second). Simulate a few ms with the event in it:
  `fastspice emi run.raw "V(rx)" --from 1m --to 4m --every 100m`. All detectors then read what a receiver reads that
  waits long enough; without the option the window counts as the whole period, and the event as one every 3 ms.
  - Until the next event the signal goes on **as in the last quarter of the window**: silence after a burst, the steady
    operation after a load step. So the window needs a short rest before the event (at least a sixteenth of it) and a
    longer one after it (at least a quarter), and **everything that happens within T has to be in it**: the load
    switching on and off again. What is not simulated cannot be seen.
  - No `PASS` (`INCOMPLETE`) when the end has not come to rest, when the window ends in another state than it begins (both:
    more than 2 dB, looked at down to 20 dB below the limit), or when something over the limit is in the outermost moments,
    which are not read (band B 0.19 ms, band A 6.3 ms at each end). A `FAIL` is then one only if it fails with silence
    between the events too.
  - The shortest window is 1.27 ms in band B and 53 ms in band A. Not together with `--period`.
  - How exact: a 24 V to 5 V buck with an event every 25 ms, 4 ms simulated, against a run of 75 ms: the quasi-peak within
    0.11 dB, the average within 0.4 dB down to 20 dB below its limit. Further below it is less exact: 0.8 dB on the worst
    weak line between two harmonics.
  - The average is the highest indication of the meter, as the standard wants it for rare events; from T = 1 s on (band B; the
    others 3 s) one event is as good as many: a longer T lowers the readings only a little (band B: by less than 0.3 dB).
  - **Tell the laboratory T.** CISPR 16-2-1 (6.6.3, 8.3) wants a receiver to stay at each frequency for longer than the time
    between two events. A scan with a shorter dwell time sees the event only by luck and may read less than this.
  - **Clicks** (CISPR 14-1: short, rare, counted per minute, with a higher limit of their own) are not covered: every event
    is held against the stricter limit for continuous disturbance.
- A line that does not fit into the window a whole number of times (a second converter with its own
  clock) reads the same average in every window: without `--period` the average is that of the
  window alone, its ends are not joined. With `--period T`, a line that is no multiple of 1/T is
  looked at where it could reach the average limit: a steady one over the limit is a `FAIL`,
  otherwise the verdict is `INCOMPLETE` when the average could be over it. The average that is shown for such a line is up
  to about 1 dB too low, so it is over the limit by up to 1 dB more than the table says: leave `--period` out to read it.
- Two lines very close together (two converters at almost the same frequency) beat slowly, and a window
  that is shorter than the beat reads the average too high or too low, by many dB when they are equally
  strong. Such a window shows that the size of the line changes slowly. Without `--period`, an average below its
  limit is therefore held against what it can be if the change goes on over up to 5 windows: when that is over the
  limit, the verdict is `INCOMPLETE`. Over up to 20 windows it is a `NOTICE`, and the `PASS` stays. The 5 and the
  20 are our choice, from no standard. The message says how high the average can be; a longer `.tran` settles it.
  A converter that is still settling, or that repeats less than about 1.5 times in the window, looks the same.
  **What no window can show:** a beat much longer than 20 windows leaves the line steady in the window. If two
  clocks on the board may run that close to each other, make the window longer than their beat (1 / their difference).
  The quasi-peak and the peak are not checked in this way.
- The `.raw` of an ordinary run is smoothed as LTspice's is (section 5.4, "Small averages"): a narrow spike on uneven time steps then
  gets another area. On our buck with a recovering diode the line at 400 kHz read 0.8 dB too low, and from 2 MHz on there were
  lines of 39 dBuV that do not exist. `.options method=gear`, or a 0 V source from every measured node to an unused
  node (`VRAW rx rx_raw 0`), gave the right level within 0.1 dB. `fastspice analyze` reads the same smoothed values.
- Bands (`--band`): auto = B (150 kHz - 30 MHz, 9 kHz RBW) plus A (9 - 150 kHz, 200 Hz) when the
  window is at least 25 ms; C (30 - 300 MHz) and D (0.3 - 1 GHz, both 120 kHz) on request (no
  limits there). Scan step RBW / 2 (`--scan-step`). Gaussian RBW filter; detectors PEAK, QP
  (charge / discharge and critically damped meter, run to periodic steady state) and AVG
  (`--det`, default `qp,avg`). QP meets the pulse response of CISPR 16-1-1 in all bands. `--qp-model exponential` is
  the detector up to version 1.1.0: a steady line reads the same on it, fast pulse trains up to 0.7 dB higher, slow
  ones (20 Hz and below) up to 1.6 dB lower in band B and 2.2 dB lower in bands C and D.
- Final table (`--rows`, default 6 per line and run): the worst local margins of the pre-scan,
  each re-tuned like a receiver's final measurement (peak search within one scan step, then
  QP / AVG there), margin = limit - reading (negative = over the limit). `--rows` changes the
  length of the table only: the verdict looks at every reading.
- Verdict per line and overall: `FAIL` when any reading is over a limit, those at the ends and steps
  of the limits and between two points of the scan included. `PASS` when everything that could
  fail was looked at with an error smaller than the margin. Otherwise `INCOMPLETE`, with the reason:
  part of the range was not measured or is not resolved by the time step, `--scan-step` is above
  RBW / 2, `--det` leaves out a detector that has a limit (`qp` alone does when it stays below the average
  limit), or the time step can hide more
  than the margin.
- Time-step check: the largest spacing h of the stored points inside the window resolves up to
  1 / (2 h) (Nyquist; at 30 MHz h must be at most 16.7 ns). Below it a tone reads too low as well:
  the straight lines between the points take 40 log10(sinc(f h)) dB (given back when all steps are
  equal), the integration of the run up to twice that, and uneven steps some more: together up to
  8.7 (a + a^2 / 2) dB with a = 1.3 (pi f h)^2, 0.2 dB at 10 MHz and 1.8 dB at 30 MHz for 4 ns.
  A margin smaller than this is no pass.
  Above the resolved range the readings come from
  linear interpolation (usually too low): stderr and the table print an `UNDERSAMPLED` notice,
  the rows there are marked `(unresolved)` (`"resolved": false` in JSON), and a passing
  line is `INCOMPLETE`, never `PASS`. Fix: `.options maxstep=16n` (or smaller) and, for LTspice
  raws, no waveform compression (`.options plotwinsize=0`).
- Output: a readable table; `--json` (format `fastspice-emi-1`: runs, lines, rows, worst
  pre-scan margins, resolution, notices; `--scan` adds every pre-scan point) or `--csv` (final
  rows, or the pre-scan with `--scan`). `.step` runs carry the labels of the `.log` next to the
  raw; `--steps 1,3` selects runs.
- Exit codes: 0 ok, 2 usage (unknown trace: the available ones are listed), 4 raw missing or
  unreadable. The verdict changes the exit code only with `--fail-on-limit`: 7 FAIL,
  8 INCOMPLETE.
- Known model limits: none for the pulse weighting of the default detector (`--qp-model diode`): it is within the
  tolerance of CISPR 16-1-1 for pulses from 1 Hz to 1 kHz and for a single one, bands A to D. `--qp-model exponential`
  is within it in band A only. Against its reading at 100 Hz it is too low from 10 Hz down in band B and from 20 Hz
  down in C and D: at 1 Hz by 3.0 and 3.8 dB, where 2 dB are allowed. Switching-converter harmonics read QP about
  equal to PEAK and are not affected.

### 5.7 Post-processing analyses (`fastspice analyze`)

`fastspice analyze KIND SOURCE SIGNAL... [options]` runs a post-processing analysis (crate
fs-analysis) on the transient of a finished run. The same code runs in the CLI, in Python
(`fastspice.analyze(kind, source, signals, **options)`, the JSON as a dict) and in the browser
(`Fastspice.analyze(raw, kind, opts)` of the web package, in a worker). No netlist command is
needed (decks stay LTspice-portable).

Kinds: `settle`, `stats`, `jitter`, `eye`, `stability` (AC), `stft`, `distortion`, `noise` (transient or
`.noise`), `power`, `sparam` (S-parameters; command line and Python), `impedance` (supply impedance, PDN; command
line and Python); `fastspice analyze KIND --help` lists the options of each.

- SOURCE: a `.raw` (fastspice or LTspice) is read. Any other path is a deck: it is simulated
  first with the default options of `fastspice -b DECK` (in one process and thread; same
  notices on stderr, same exit code when it fails; the `.raw` next to the deck is
  overwritten), then analysed.
- Common options: signals as positional names or `--signal S` (repeatable, case-insensitive),
  `--from` / `--to` (window in s), `--steps 1,3`, `--json`, `--fail`, `--no-ltspice-lib`.
- Output: `.meas`-style lines (per `.step` run under a `.step` header), or with `--json` the
  document `fastspice-analysis-1`: `kind`, `source`, `options` (as applied, defaults filled in),
  `runs` (one per `.step` run: `step`, `label`, `status` ok / failed, `error`, results,
  `notices`), `summary`. SI units; a value that could not be computed is `null` and a notice
  says why. Notices also go to stderr whatever the format.
- Exit codes: 0 ok, 2 usage (unknown trace: the available ones are listed), 4 raw missing,
  unreadable or without a transient, the simulation's own code when a deck source fails, 9 a
  negative result with `--fail` (without it a negative result never changes the exit code).
  7 and 8 are reserved (`fastspice emi`).

#### `settle`

`settle`: has the circuit reached its periodic (or DC) steady state, and from when?

```
fastspice analyze settle flyback.raw "V(out)" --period-from "V(gate)" --json
fastspice analyze settle amp.raw "V(out)" --freq 1k --tol 1e-4 --cycles 10
```

- Cycles: with `--freq F` every 1/F, anchored at the end of the window (a DC signal works
  here: it is settled from the first cycle). Otherwise the rising crossings of
  `--period-from S` (default the first signal) through `--level` (default the middle of its
  range over the last half of the window), re-armed below level - `--hyst` (default 5 % of
  that range). A signal with fewer than 3 crossings (a DC or monotone signal) has no period:
  the run is `failed` with a "no period" notice, never a guessed period; use `--freq`. Crossing
  intervals that spread more than 5 % over the last half of the window (ringing through the
  level, cycle skipping, variable frequency) fail the run the same way, with an "irregular
  period" notice and no settle time (the cycles stay in the JSON, `"irregular": true`); use
  `--freq`, a `--level` / `--hyst` that ignores the ringing, or a cleaner `--period-from`.
  If the clock changes during the run (light load to full load, a frequency step), a notice says from
  when on the period is constant: nothing counts as settled before that, and the window starts after
  it. `analyze distortion` takes only the cycles after the change too.
- Per cycle: mean, RMS, max and min of the waveform (piecewise linear between the stored
  points, as `.meas AVG / RMS` read it).
- Criterion: settled from cycle j when every later cycle k has, for each metric (`--metrics`,
  default all), both |M_k - M_k-1| and |M_k - M_last| <= `--tol` x s + `--abstol`, with
  s = max |y| over the final cycle (reported as `scale`), over at least `--cycles N` cycles
  (default 5, the final one included). The second rule catches a slow drift whose single
  steps are each below tol. `settle_time` is the start of cycle j; `window` is the whole-cycle
  window after it (`--window-cycles K` for the last K cycles), the window an FFT or RMS
  measurement should use. Otherwise `NOT SETTLED` with the worst metric of the last failing
  cycle (`worst`), never a settle time. A run settled from the first whole cycle says so (the
  true settle time may be earlier).
- A settled signal is also given to the rule of `.tran ... steady` (4.7, tolerance `--tol`). A
  notice `settled, but it still drifts` says that a slow part may end outside the tolerance:
  simulate longer. It needs at least 24 cycles; with fewer nothing is said.

#### `stats`

`stats`: statistics over the runs of a `.step` / Monte Carlo sweep, of `.meas` results and of
trace metrics.

```
fastspice analyze stats mc.raw --meas vout,gain --limit vout:0.9:1.1 --json
fastspice analyze stats mc.log --meas fc --percentiles 5,50,95 --bins 20
fastspice analyze stats mc.raw --signal "V(out)" --metric max,pp --from 1m --fail
```

- SOURCE may also be the run's `.log`: `.meas` results come from the `.log` next to the raw
  or deck, trace metrics from its `.raw`. `--meas LIST` (comma list, repeatable; default every
  measurement of the `.log` unless `--signal` is given); `--signal S --metric LIST` measures a
  trace per run over `--from` / `--to`: `max`, `min`, `pp`, `mean`, `rms`, `final` (mean and
  RMS exact for the piecewise-linear waveform); the quantity is named e.g. `max(V(out))`.
- Per quantity: mean, sigma (sample, n - 1), min / max with their runs, percentiles
  (`--percentiles`, default 1,5,25,50,75,95,99; linear between closest ranks, R-7), a
  histogram (`--bins`, default ceil(sqrt(valid runs)), at most 50), and the finite-difference
  sensitivity to each `.step` parameter (`--no-sens` turns it off).
- `--limit NAME:LO:HI` (either side may be empty, e.g. `gain::3`; comma list or repeated):
  yield, Cp / Cpk and the worst-case run (no Cp and Cpk when all values are equal: there is no
  spread to compare with). `--complex db|phase` picks the part of a complex AC
  `.meas` result such as `FIND V(out)` (default db). `mag()`, `ph()`, `re()`, `im()`, numbers and
  `PARAM` of those keep their value, and `db()` stays the dB it is, although the `.log` shows
  each of them as `(xdB,y°)`. The `.log` has six digits; `.options measdgt=12` gives more.
- A FAILed, missing or NaN value is counted and reported (stderr and JSON), never used and
  never dropped. A `.log` tabulates a FAILed step as 0: such zeros are kept and reported unless
  `--zero-failed` (a 0 of a FROM / TO measurement whose TO is 0 is always a FAILed step).
- JSON: `runs` (per run `step`, `label`, `status`, `params`, `values`), `quantities` (the
  statistics above per quantity), `summary` (`runs`, `quantities`, `invalid_values`,
  `all_valid`, `all_pass`: null without limits). `--fail`: exit 9 when a value is missing,
  failed or NaN, or a run is outside its limits.

#### `jitter`

`jitter`: edge timing of a clock or data signal (common textbook definitions, stated exactly
in the module docs of fs-analysis `jitter`; no standard text in the project's sources).

```
fastspice analyze jitter pll.raw "V(vco)" --settle --json
fastspice analyze jitter clk.raw "V(clk)" --edges both --freq 100meg --bins 40
fastspice analyze jitter link.raw "V(rx)" --data --freq 1g
```

- Edges: crossings of `--level` (default as `settle`) at the interpolated time, re-armed
  beyond level -+ `--hyst`; `--edges rising` (default), `falling` or `both`. An edge counts when
  its crossing is in the window, also when it began before the window.
- Period jitter (RMS = standard deviation, 1/N; pk-pk) of the periods between edges of the
  same polarity; cycle-to-cycle jitter (RMS, max |.|) of adjacent periods; TIE against an
  ideal clock: a least-squares fit, or with `--freq F` the fixed frequency F (least-squares
  phase), RMS, pk-pk and a histogram (`--bins`); duty-cycle distortion (DCD, from the phases
  of rising and falling edges) and the duty cycle.
- `--data --freq BITRATE`: data edges on a UI grid; TIE and DCD only.
- `--settle`: the window starts at the signal's settle time (the `settle` criterion;
  `--tol`, `--cycles` apply); a signal that does not settle fails instead of reporting the
  jitter of its start-up. `--series` adds the edge times and TIE values to the JSON.
- Loud failures: too few edges, a missing / runt edge in a clock, two data edges in one UI.
  A notice says when the estimated linear-interpolation error of the edge times is not small
  against the measured jitter: a transient's edge jitter can be the time step's, not the
  circuit's; refine the `.tran` maximum step and compare.

#### `eye`

`eye`: the eye diagram of a two-level (NRZ) data signal, with a pass / fail mask (exact
definitions and their sources: module docs of fs-analysis `eye`).

```
fastspice analyze eye link.raw "V(rxp)-V(rxn)" --freq 1g --from 20n
fastspice analyze eye link.raw "V(rx)" --clock "V(ck)" --mask rx.mask --fail
fastspice analyze eye link.raw "V(rx)" --freq 1g --bins 200,100 --bin eye.f32 --json
```

- SIGNAL: a trace, a difference `A-B` of two traces, or `V(a,b)` (= V(a) - V(b)).
- Bit timing: `--freq BITRATE` or `--ui T` on a fixed grid (`--ref fit`: the value is nominal
  and fitted to the edges); `--clock S` triggers on the edges of a clock, one per bit
  (`--edges rising|falling|both`), so jitter common to clock and data cancels; without the
  three the unit interval (UI) is measured from the data edges and a notice says so. The phase
  puts the mean crossing at x = 0 UI; the eye centre is x = 0.5. Each bit draws x = -0.5 to 1.5.
- `--settle` (`--tol`, `--cycles`) starts at the settle time of the clock (without `--clock`: of
  the signal, which must then be periodic); for a data signal `--from` is the usual way.
- Every number is computed on the straight lines between the time points, never from a count
  of points, so it does not depend on how dense the time steps are, only on how well they
  follow the waveform (a notice says when the edge times may be off by the time step).
- Numbers: level 1 / level 0 (mean over the central 20 % of the bit) and their sigma,
  amplitude; eye height = (level 1 - 3 sigma1) - (level 0 + 3 sigma0); Q = amplitude / (sigma1 +
  sigma0); crossing level (also in percent) and time; jitter at the crossing, RMS and peak-peak;
  eye width = UI - 6 x RMS jitter; rise / fall time (`--rise-levels`, default 20,80 % of the
  amplitude); the measured opening at the sampling point `--sample` (default 0.5 UI): lowest 1 -
  highest 0, and UI - peak-peak jitter. `--level` / `--hyst`: decision threshold and hysteresis.
- Your own equaliser in front of the eye, off by default (definitions, formulas and sources:
  module docs of fs-analysis `equalizer`). It is not the vendor's receiver, and nothing is tuned for
  you. A DDR5 eye that is closed at the pin can be fine inside the chip, so neither the plain nor the
  equalised eye is a DDR5 pass or fail; every equalised report and picture says so.
  - CTLE, H(s) = g (1 + s/wz) / ((1 + s/w1)(1 + s/w2)): `--ctle-poles F1,F2` in Hz with
    `--ctle-zero F` or `--ctle-peaking DB` (largest gain above the DC gain), and `--ctle-gain DB` (at DC,
    default 0). The output is exact at every time point for the straight lines between the
    points, with points added where it curves. It starts settled at the first stored value. The
    clock of `--clock` is not equalised.
  - DFE: `--dfe D1,D2,...` subtracts D1 x the last bit + D2 x the one before + ... (a 1 counts +1, a 0
    counts -1), in the signal's unit, from each bit's start to the next. It decides at `--sample`
    against `--level`. A tap is half the post-cursor that a single 1 leaves in that later bit.
    Bits at the start that depend on the unknown bits before the window are not counted: the count
    starts where all possible earlier bits lead to the same decisions. Where that never happens
    (taps so large that the feedback holds itself), or cannot be shown (more than 16 taps, large for the signal),
    it is an error.
  - A wrong decision goes into the next bits. The sent bits are not known, so wrong decisions are
    not counted; decisions within `--hyst` of the level are, with a warning, and the eye then has
    no height, Q or opening. `dfe`: `weak_decisions`, `first_weak`, `min_margin`,
    `changed_decisions` (against no feedback), `lead_in_bits`; `options.equalizer.dfe.error_shift`: the
    most one wrong decision moves a later bit.
  - With a DFE there is no crossing, jitter, rise / fall time or 6 sigma width (the feedback
    switches at the bit start); the opening width is the time around the sampling point in which
    every bit is on its side of the level. With `--clock` the bits differ in length; the opening ends
    with the shortest one, because there the feedback of the next bit starts.

  ```
  fastspice analyze eye link.raw "V(rx)" --freq 5g --ctle-peaking 6 --ctle-poles 2.5g,10g --dfe 30m,10m
  ```
- The opening is that of the bits simulated, not of every possible pattern: use a pattern with
  long runs and single bits. Bits are the decided ones; bit errors are not detected.
- No result is `null` with a notice, never a wrong number: fewer than 10 bits, no edges, a bit
  rate the edges do not fit, a closed eye (height, width, opening), no spread (Q).
- `--mask FILE`: every bit is tested against the regions of a text file you write (no mask of
  any standard is shipped). An invented example:

  ```
  # one statement per line, '#' starts a comment, SPICE suffixes allowed
  x ui            # polygon times: ui (default) or s from the crossing
  y volt          # levels: volt (default, the trace's unit) or norm (level 0 = 0, level 1 = 1)
  margin 0        # percent; --margin P overrides it
  top 0.6         # the waveform must stay at or below
  bottom -0.6     # ... at or above
  polygon 0.3,0 0.4,0.15 0.6,0.15 0.7,0 0.6,-0.15 0.4,-0.15
  ```

  Polygons are convex, vertices X,Y in order; a waveform inside one is a hit, touching the edge
  is not. A margin of P percent scales each polygon by 1 + P/100 about the mean of its vertices
  and moves a limit by P percent of its distance to the level it guards towards that level: level 1
  for `top`, level 0 for `bottom`. Result: the number of bits that hit, the first hit (time, x,
  level), and the largest margin that still passes, per region and in total; the JSON also has
  each region as tested (`polygon` vertices in UI and level, or the `limit`).
- Density grid (the picture): `--bins NT,NL` time bins over 2 UI x level bins (default 200,100),
  `--range LO,HI` levels (default the traces' range plus 10 %); each value is the fraction of
  the time bin that the traces spend in that level bin, so a time bin sums to 1. In the JSON as
  `grid.density[time][level]`, or with `--bin FILE` as little-endian f32 (run, signal, time
  bin, level bin) with each signal's `offset`; `--no-grid` leaves it out. `--max-cells C` as
  `stft` (default 4194304; refused with exit 2).
- JSON per run and signal: `ui`, `bit_rate`, `clock`, `bits`, `ones`, `zeros`, `level1`,
  `level0`, `sigma1`, `sigma0`, `amplitude`, `height`, `width`, `crossing`, `jitter_rms`,
  `jitter_pkpk`, `rise_time`, `fall_time`, `q`, `opening`, `open`, `mask`, `grid`; `summary`: the
  worst values over all runs, `all_open`, `mask_pass` (null without a mask), `mask_hits`,
  `mask_first_hit` (`step`, `signal`, `t`), `mask_max_margin_percent`.
- In the browser playground: Analyze view, analysis "Eye" (picture with the mask over it, the same
  engine code).
- `--fail`: exit 9 when a signal has no eye, an eye is closed, or a bit hits the mask. A closed
  eye fails whatever the mask says (one with only top and bottom limits does not see it). A mask file with a mistake is a usage error (exit 2, with the line), a missing one
  exit 4.

#### `stability`

`stability`: loop / AC stability metrics of the AC sweep of a `.raw` (or of a deck simulated
first), per `.step` run.

```
fastspice analyze stability probe.raw                      # every .loopgain probe
fastspice analyze stability loop.raw "V(x)/V(y)" --min-pm 45 --min-gm 10 --json
fastspice analyze stability amp.raw "V(out)" --input response --bw-drop 3
fastspice analyze stability ldo.raw "-V(fb)/V(inj)" --from 10 --to 10meg --fail
```

- SIGNAL is the loop gain T (default) or, with `--input response`, a response. Without SIGNAL
  every `loopgain(...)` column of the run is analysed (the `.loopgain` card, below). `A/B` is the
  ratio of two traces (e.g. a Middlebrook injection; same as `A --denom B`), a leading `-` or
  `--negate` uses -T (when the measured ratio carries the loop's inversion).
- `--input loop`: crossover, phase margin, -180 deg frequency, gain margin, Q from the phase
  margin, and the -3 dB bandwidth / peaking / Q of the closed loop T / (1 + T). `--input
  response`: bandwidth / peaking / Q of the trace itself. `--bw-drop DB` is the bandwidth drop
  below the level at the first point (default 3.0103, half power); `--from` / `--to` are a
  frequency window in Hz here.
- Crossings are interpolated linearly in log10 f; the phase is unwrapped from the first point
  in (-180, 180]; PM is wrapped into (-180, 180]; the -180 deg crossings are those of
  -180 + 360 k. A sweep point on `--from` or `--to` is inside the window.
- A sweep can be too coarse to tell the phase: where it steps by more than 90 deg from one point to the next, a margin
  there is `not decided`, not a number, and the run does not pass. A margin that is interpolated between points more
  than an octave apart comes with a notice. 20 points per decade or more avoid both.
- Verdict: a loop run passes when it has a crossover, PM >= `--min-pm` and GM >= `--min-gm`
  (defaults 0, 0), or no -180 deg crossing in the sweep. `--fail`: exit 9 when a run does not
  pass or failed.
- Every -180 deg crossing counts and the lowest gain margin decides, also below the crossover, where the gain is
  still above 0 dB and the margin negative. So a conditionally stable loop (its phase passes -180 deg there and comes
  back before the crossover) does not pass with the default `--min-gm 0` although it is stable; a notice lists all
  its margins. Once you know that it is stable (Nyquist plot, or a load step in `.tran`), set `--min-gm` below the
  lowest one, for example `--min-gm -60` for -52 dB. The limit holds for all crossings, so then check the margin
  above the crossover yourself (`phase_crossovers` in the JSON).
- JSON per run: `signal`, `points`, `f_min`, `f_max`, `loop` (margins and crossings),
  `closed_loop` / `response` (bandwidth, peaking, Q), `pass`; `summary`: `runs`,
  `failed_runs`, the worst phase / gain margin (with their runs), the crossover and bandwidth
  range, `max_peak_db`, `all_pass`.
- Of a `.fra` run, SIGNAL is the measured gain of a device: `gain_1` for `@1`. LTspice's gain is
  -T, so give `-gain_1`. SOURCE is the deck, its `.raw` or the `.fra_1.raw` itself:

  ```
  fastspice analyze stability buck.net -gain_1 --min-pm 45 --json
  ```

  `.ac` cannot give the loop gain of a switching converter, `.fra` can; with `.step` over load and
  input voltage the run has one result per step, with its label (`rl=1`). Each step costs a whole
  transient: use `--jobs`. Within one step the circuit settles only once, during `delay` and the
  first frequency; all frequencies follow in the same run. The `.log` has the same margins in the tables `PhaseMargin_<n>` and
  `GainMargin_<n>`. (They can differ slightly: the `.log` interpolates as LTspice does. As LTspice,
  the tables give `inf` for both margins when the gain does not fall through 0 dB; a NOTICE then gives the
  gain margin if the phase crosses -180 deg.)
- `.fra` finds the clock of the converter from its PULSE sources (up to 1.2.0 it did not, and a tone of
  a few millivolts or less gave wrong gains). A converter that makes its own clock, or a pulse source with a
  number of pulses, is not recognized: set the step limit yourself, `.fra dTmax=20n` for 500 kHz (1/100 of the
  period). `WARNING: FRA Instance 1: do not trust the result at ...` names the frequencies at which
  the result is lost in something else: try another `pp0`, a longer `tsettle` or a larger `tavgmin`.
  If the run stops with `Timestep too small`, or a NOTICE says that it was repeated with the normal steps, look for a switch node without any capacitance (ideal switch, ideal
  diode and inductor only) and give it a real one, for example 10 pF to ground.
- The same step limit helps when you put a small sine into a switching converter yourself in a `.tran`:
  without it the switching instants scatter by about 0.1 ns, which can hide a response to 1 mV or less.
- Exit code 4 also when the raw has no AC sweep and no FRA result next to it.

**Loop gain probe (`.loopgain`).** One card in an `.ac` deck gives the loop gain at a point of
the closed loop, with the loading and the reverse transmission at that point included. Nothing
is cut, no large L or C is needed, and no other result of the run changes.

```
* op-amp with a loaded output
Ga p 0 fb 0 1m
Rp p 0 100meg
Cp p 0 159.155p
E1 x 0 p 0 1
Ro x y 100
Vp y yb 0             ; 0 V source in series with the loop's wire
CL yb 0 10n
RL yb 0 1k
R2 yb fb 10k
R1 fb 0 1k
Ri fb 0 100k
.ac dec 100 1 1g
.loopgain Vp
.meas ac fc WHEN mag(loopgain(vp))=1
.meas ac pm FIND 180+ph(loopgain(vp)) WHEN mag(loopgain(vp))=1
.end
```

The `.raw` gets the column `loopgain(vp)` (also when `.save` does not list it), and the `.log` one
line per probe and `.step` run:

```
Loop gain vp: F(0dB) = 74.791 kHz, Phase Margin = 67.0 degrees, Gain Margin not found (phase does not cross -180 degrees).
```

A sweep that is too coarse around the crossover gives `Phase Margin not decided` and a WARNING instead of a number.

`fastspice analyze stability deck.raw` without a SIGNAL reports every probe of the deck.
The two `.meas` lines give the same numbers, interpolated linearly between two sweep points. As
LTspice does for every `.ac` result, the log shows the margin in dB (`36.5271dB` = 67.04);
`.options meascplxfmt=cartesian` shows real and imaginary part instead.

- *Where to put it.* In series with a wire that carries the whole feedback signal: every path from
  the output back to the input has to go through the source. The impedances on both sides and the
  direction of the source do not matter. If a second path leads around the source, the result is
  the loop gain of that wire only. A source that is in no loop gives a loop gain near 0, and the
  message says that it stays below 0 dB.
- *Several loops.* The probe measures its own wire with all other loops closed. **A good margin at
  one wire does not prove that the circuit is stable.** Example, a slow outer loop around an inner
  loop that is unstable on its own:

  | Probe in | Phase margin | |
  |---|---|---|
  | the wire of the outer loop only | +90.05 deg | looks perfect, but the circuit oscillates |
  | the wire of the inner loop only | -95.8 deg | unstable |
  | the wire both loops share | -7.06 deg | unstable, the right answer for the whole circuit |

  Probe the wire that all loops share. Where there is none, probe every loop.
- *Differential circuits.* One source in each of the two wires and `.loopgain V1 V2 dm` for the
  differential loop, `.loopgain V1 V2 cm` for the common-mode loop (both cards may be given). Both
  sources must point the same way along the signal; fastspice cannot detect a wrong one. One probe
  in only one of the two wires gives neither of the two loop gains.
- *Sign.* The loop gain is positive at DC for negative feedback, the critical point is -1 and the
  phase margin is phase + 180 degrees, as in `analyze stability`; do not use `--negate`. The
  `gain_n` trace of `.fra` has the opposite sign.
- *The source.* Any independent voltage source between two nodes, neither of them ground. A source
  inside a subcircuit is named with its path, `.loopgain x1.vp` (as for `.noise`; an unknown name
  lists the sources there are); the card itself stands at the top level of the deck. Its DC
  and `AC` values keep their meaning. Its `Rser` counts as part of the circuit on the side of the
  second node; `Cpar` is declined because it bridges the probe.
- *With a disturbance.* With `.ac ... hb` the loop gain is that while the RF is on (4.9).
- *Switching converters.* `.ac` sees every switch frozen in its state at the operating point, so
  the result is not valid for a switching circuit; a notice names the parts. Use an averaged model,
  or `.fra` with an `@` device, which measures the loop in the running transient.
- *LTspice* does not know the card: 17.2.4 writes "Unknown control card" to its log and runs the
  deck without the loop gain. `.meas` lines that use `loopgain(...)` do not work there.
- Without `.ac` in the deck the card is ignored with a notice, so a deck can be switched between
  `.tran` and `.ac`. A frequency at which the loop gain is infinite is written as NaN, with a
  notice.

#### `stft`

`stft`: short-time FFT (spectrogram) of a transient: per frame the `fastspice fft` amplitude
spectrum of [t0, t0 + frame] in dB (trace unit, peak), a frames x bins grid per signal and run,
plus each frame's peak bin (DC excluded).

```
fastspice analyze stft buck.raw "V(sw)" --frame 20u --fmax 5meg --json
fastspice analyze stft chirp.raw "V(out)" --overlap 0.75 --window blackman --bin grid.f32 --json
```

- Frames: `--frame T` (default the shortest selected window / 16), `--hop T` (default
  frame x (1 - overlap)) or `--overlap R` (0 <= R < 1, default 0.5); `--points N` FFT points per
  frame (a power of two from 4 to 1048576; default the smallest power of two >= the stored
  points of a frame, 64 to 65536); `--window rect|hann|hamming|blackman` (default hann);
  `--fmin` / `--fmax` the reported range (default DC to Nyquist).
- Size guard: `--max-cells C` (default 4194304 values of the whole grid); above it the
  analysis is refused with exit 2 unless `--decimate`, which raises the hop by the smallest
  integer factor that fits (a notice says so; frames are never truncated).
- JSON: the frame and bin axes in `options` (as applied), per run and signal `name`, `unit`,
  `status`, `db` (the grid); `summary`: `runs`, `failed_runs`, `all_ok`, `frames` (per run).
  With `--bin FILE` the grid goes to FILE as little-endian f32 (run, signal, frame, bin order)
  and the JSON has each signal's offset (in values) instead of the `db` arrays.

#### `distortion`

`distortion`: harmonic distortion of a sine, per signal and `.step` run: fundamental, harmonics
(amplitude, dBc, phase in the `.four` convention), THD (orders 2..N, LTspice's "Partial
Harmonic Distortion"), THD+N, SINAD, SNR, SFDR, ENOB; with `--tones` the two-tone
intermodulation products and IMD.

```
fastspice analyze distortion amp.raw "V(out)" --freq 1k --harmonics 9 --json
fastspice analyze distortion amp.raw "V(out)" --cycles 10 --window blackman --band 20,20k
fastspice analyze distortion mixer.raw "V(if)" --tones 1meg,1.1meg --fail
```

- `--freq F` the fundamental (default from the signal's rising crossings); `--tones F1,F2`
  two-tone mode (excludes `--freq`); `--harmonics N` (default 9, as `.four`); `--cycles N` the
  last N whole periods of the window (default all); `--window` (default rect over whole
  periods, as `.four`; or hann, hamming, blackman); `--points N` FFT length, a power of two
  (default automatic, 1024 .. 1048576); `--band LO,HI` the band of THD+N / SINAD / SNR / SFDR
  (default DC to Nyquist).
- A fundamental (or tone) whose RMS is at or below 1e-6 x the signal's RMS (DC included) counts
  as absent (`FUNDAMENTAL_FLOOR` in fs-analysis, shared with `power`): no ratio to it is
  computed; the signal has no result (`status` failed, the error and a notice say why).
- A harmonic at or above the Nyquist frequency (half of points / window) cannot be seen; what is there
  folds back onto other frequencies. A notice says from which order on; THD then holds only the
  orders below, and there is no THD when already the second is missing. Raise `--points`.
- JSON per run and signal: `name`, `unit`, `status`, the analysed periods and window,
  `fundamental`, `harmonics`, `thd`, `thd_db`, `thd_n`, `thd_n_db`, `sinad_db`, `snr_db`,
  `sfdr_db`, `spur_freq`, `enob` (two-tone: `imd`, `imd_db`, `imd2_dbc`, `imd3_dbc`);
  `summary`: `runs`, `ok_runs`, `all_ok`, `max_thd`, `max_thd_n` (two-tone: `max_imd`).
  `--fail`: exit 9 when a signal has no result.
- LTspice `.four F N -1` analyses the whole run, a non-integer number of periods (the `.log`
  shows e.g. N-Period=5.30). `analyze distortion` always uses whole periods (rect window over
  whole periods, as `.four` with a positive N-period), so results on such decks differ; use the
  `.four` card itself for the LTspice-compatible value.

#### `noise`

`noise`: noise of a transient (Welch power spectral density and RMS noise per band), or band
integration of a `.noise` spectrum (the raw's `.noise` plot, e.g. `V(onoise)` in
unit/sqrt(Hz): the band RMS is the integral of the squared density, LTspice's INTEG of a
`.noise` trace).

```
fastspice analyze noise adc.raw "V(out)" --from 1m --band 20,20k --band 1k,10k --json
fastspice analyze noise adc.raw "V(out)" --fs 1meg --segment 4096 --window blackman
fastspice analyze noise lna.raw "V(onoise)" --band 10k,1meg
```

- Transient: `--fs F` resampling rate (default the mean point rate of the window);
  `--segment N` Welch segment length, a power of two (default: >= 7 half-overlapped segments);
  `--window` (default hann); `--no-detrend` keeps each segment's mean; `--from` / `--to`
  (transient only).
- `--band LO,HI` a band in Hz (repeatable; default the whole spectrum but DC). In a transient each
  bin of the spectrum counts with the part of its width df = fs / segment that lies inside the
  band; a band narrower than df has no result and a notice (take a longer `--segment`).
- JSON per run and signal: `name`, `unit`, `status`, `welch` (transient: segment, segments,
  df, `psd`), `bands` (`lo`, `hi`, `power`, `rms`); `summary`: `runs`, `ok_runs`, `all_ok`,
  `max_rms`. `--fail`: exit 9 when a signal has no result.
- Exit code 4 also when the raw has neither a transient nor a `.noise` plot.

#### `power`

`power`: power of voltage / current pairs over whole cycles after the settle time
(definitions: fs-analysis module `power`).

```
fastspice analyze power psu.raw --pair "in=V(l,n);-I(V1)" --pair "out=V(out);I(Rload)" --input in --output out --freq 50
fastspice analyze power pfc.raw --pair "in=V(l,n);-I(V1)" --freq 50 --iec61000-3-2 C --json
fastspice analyze power buck.raw --pair "q1=V(sw,0);I(Q1)" --no-settle --window-cycles 20
```

- `--pair NAME=V;I` (repeatable, or a comma list): V a trace or `V(a,b)` (= V(a) - V(b)), I a
  trace, `-I(X)` negated (a source's current counts into its + terminal: the input power of V1
  is `V(..);-I(V1)`). A device pair (v across, i through) gives its total loss (no switching /
  conduction split).
- Per pair: P = mean(v i), Vrms, Irms, S = Vrms Irms, PF = P / S, phi1 and DPF = cos phi1 of
  the fundamentals, Q1 = V1 I1 sin phi1, N = sqrt(S^2 - P^2) (nonactive power; no Budeanu Q),
  THD of v and i (orders 2..40). `--input N --output N`: efficiency P_out / P_in and the loss
  P_in - P_out.
- Cycles: `--freq F` or the rising crossings of `--period-from` (default the first pair's
  voltage; `--level` / `--hyst` as `settle`). Every pair's v and i must meet the settle
  criterion (`--tol`, `--abstol`, `--cycles`; defaults 1e-3, 0, 5); the window is the whole
  cycles after the settle time (`--window-cycles K` the latest K), or with `--no-settle` the
  latest whole cycles without the check (a notice says so).
- `--iec61000-3-2 A|B|C|D`: the harmonic currents 2..40 of the input pair (or `--iec-pair N`)
  against the IEC 61000-3-2 limits of that class, PASS / FAIL with the margin per order;
  `--power W` the rated power for the class rules (default the measured P),
  `--fundamental-current A` the Class C manufacturer fundamental current (default the measured
  I1).
- Fundamental floor (as `distortion`): a fundamental whose RMS is at or below 1e-6 x the
  signal's RMS counts as absent. THD is then null with a notice (also phi1 / DPF); IEC
  61000-3-2 Class C with an unresolved measured fundamental gives NO VERDICT (JSON `"pass":
  null`) - give `--fundamental-current`.
- JSON per run: `settle_time`, `window`, `pairs` (`name`, `v`, `i`, `p`, `vrms`, `irms`,
  `s`, `pf`, `phi1`, `dpf`, `q1`, `n`, `thd_v`, `thd_i`, ...), `efficiency`, `iec61000_3_2`
  (per order current, limit, margin; `pass`); `summary`: `runs`, `ok_runs`, `all_ok`,
  `iec_pass` (null without `--iec61000-3-2`). `--fail`: exit 9 when a run has no result or the
  IEC verdict is FAIL.

#### `sparam`

`sparam`: S-parameters of a Touchstone file or of a run with ports (4.4): RF quantities, checks,
de-embedding, chains, other reference impedances, mixed mode.

```
fastspice analyze sparam lna.s2p --at 2.4g --noise-circles 1,1.5
fastspice analyze sparam board.s50p --names                            # its ports, and an X line for them (4.6)
fastspice analyze sparam new.s50p --against old.s50p                   # what changed
fastspice analyze sparam filter.net --from 90meg --to 110meg
fastspice analyze sparam meas.s2p --deembed 1=cable.s2p --deembed 2=cable.s2p:2-1 --export dut.s2p
fastspice analyze sparam pair.s4p --mixed 1-3,2-4 --ports d1,d2 --csv
```

- SOURCE: a file (`.sNp`, `.ts`), a `.raw`, or a deck, which is simulated first. There is no SIGNAL.
  `run.raw:v3` picks one network of a run with several, else all are reported. An LTspice `.raw` does
  not state the impedances of the ports: give them with `--z0 50` or `--z0 50,75`.
- The text shows the checks and the extreme values with their frequencies. `--at F` prints every
  quantity at the data point next to F (nothing is interpolated). `--csv` and `--json` have every
  quantity at every frequency. In JSON a value that is infinite or does not exist is `null`.

| Column | Meaning |
|---|---|
| `S21_db` `S21_deg` | magnitude and phase; insertion loss is `-S21_db` |
| `RL1_db` `VSWR1` | return loss `-20 log10 \|S11\|` (positive for a passive port) and standing wave ratio |
| `Zin1_re_ohm` `Zin1_im_ohm` | impedance at the port, the other ports terminated |
| `GD21_s` at `GD_f_hz` | group delay between a frequency and the next one, at the middle of the two |
| `K` `delta` `mu1` `mu2` | Rollett factor, `\|S11 S22 - S12 S21\|`, and the mu factors. `mu1 > 1` alone means unconditionally stable; `K > 1` needs `delta < 1` in addition |
| `MSG_db` `MAG_db` `Gmax_db` | maximum stable gain; maximum available gain, only where `mu1 >= 1`; the one of the two that applies |
| `GT_db` `GA_db` `GP_db` | transducer, available and operating power gain for the source `--gs MAG,DEG` and the load `--gl MAG,DEG` (reflection coefficients, default 0 = matched) |
| `CS_re` `CS_im` `CS_r`, `CL_...` | stability circles in the plane of the source and of the load: centre and radius. `CS_stable_outside` 1: the terminations outside the circle are the stable ones, 0: those inside |
| `NFmin_db` `Gopt_mag` `Gopt_deg` `Rn_ohm` | noise parameters: minimum noise figure, the source reflection that gives it, noise resistance |
| `NF_db`, `CN1.5dB_re` ... | noise figure for the source `--gs`; circles of the noise figures `--noise-circles 1.5` |

`NF_db` of a run without `--gs` is the value the run computed. Next to a short or a shunt at port 1 the noise is not contained in
NFmin, Gopt and Rn (they are differences of nearly equal numbers): then `NF_db` for another source and the circles are not defined, a
notice says so, and written `.s2p` files leave these rows out.

Those from `K` on are for two-ports, port 1 is the input. The noise rows need noise parameters in the data (a
file with a noise block, a run with `noise=1`, 4.4); the text says `noise parameters: none` otherwise. They have their own frequencies (own rows in the CSV).

**A block of a library** as a file, without a deck: `--part` names the `.subckt`, `--port` and `--pin` say what is at its pins.

```
fastspice analyze sparam filter.lib --part LCFILT                      # its pins and parameters, and a line to fill in
fastspice analyze sparam filter.lib --part LCFILT --port in --port out --port a,b --pin vcc=5 --pin gnd=0 \
                         --from 10k --to 1g --export lcfilt.s3p
```

- `--port in` is a port between the pin and ground, `--port a,b` one between two pins, for example at a winding. Their order gives the
  port numbers, and their names (`in`, `out`, `a_b`) go into the file, where 4.6 finds them. All have 50 ohm or the one value of `--z0`.
- A port `a,b` holds for a circuit that connects `a` and `b` only to each other. If yours ties `b` to ground, do the same here:
  `--port a --pin b=0`. Else the stray capacitance to ground is counted wrongly, and a resonance of the winding moves.
- A part of the block that hangs on nothing, like a winding of its own, is tied to ground at one pin (`Vt2 pin2 0 0` in the deck). No
  current flows there, so S stays exact. If the run still stops with `singular AC matrix`, a source in the block reads the voltage of
  such a part to elsewhere, or the part has no pin: use ports with one pin, or tie a pin of that part with `--pin NAME=0`.
- `--pin vcc=5` is an ideal 5 V source, which is ground for the signal: what the real supply does at high frequency is not in the
  file. A pin that matters there becomes a port. `--pin x=open` leaves it open, `--pin rest=open` all that are not named.
- `--param C=2u` sets a parameter of the block.
- The sweep goes from `--from` to `--to` with `--points` per decade (default 100). That is enough for a resonance with a quality of
  about 60 (with the ports closed). Between every two points 17 more are computed and compared with what a reader of the file
  (4.6) gets there. If S is off by more than 0.001, a warning gives the largest error, its frequency and ports, and the `--points` to try.
  The row at 0 Hz comes with it (4.4).
- With transistors or diodes in the block the file holds for small signals at the pin voltages given, and a notice names them.
- The comments of the file have the deck, so that the run can be repeated.

**Changes** are applied in this order:

| Option | |
|---|---|
| `--deembed 1=cable.s2p` | remove a fixture from port 1. Port 1 of the file is the instrument side, `cable.s2p:2-1` turns it round. A coupled fixture for two ports: `1,2=fix.s4p:1,2-3,4`, file ports 1, 2 outside and 3, 4 at the device |
| `--embed 1=cable.s2p` | add a fixture: the exact opposite |
| `--cascade next.s2p` | connect port 1 of a two-port to port 2 of the network |
| `--renorm 75` or `50,75` | convert to other reference impedances; for a mixed-mode file those of the lines, so 75 gives a pair 150 ohm (differential) and 37.5 ohm (common) |
| `--mixed 1-3,2-4` | differential and common mode: logical port 1 is line 1 (+) and 3 (-), port 2 is 2 (+) and 4 (-). Names: `Sdd21` differential, `Scc21` common, `Scd21` differential in, common out. The impedances become 2 z0 and z0/2. There is no default pairing: 1-2,3-4 is as common, and the wrong one gives plausible curves |
| `--ports 2,1` or `d1,d2` | keep these ports, in this order, the others stay terminated. `d1,d2` is the differential two-port, with stability and gain |
| `--from` `--to` | frequency range |

- `--export out.s2p` of a deck adds the row at 0 Hz as `--snp` does (4.4); the checks and tables do not contain it. A
  range that begins above 0 Hz (`--from`), a `.raw` and a fixture without 0 Hz give none.
- `--export out.s2p` writes the result (`--format ri`, exact; `ma`, `db`). Mixed-mode data and
  different impedances need version 2 of the format, with a notice.
- The frequencies of a fixture must be those of the network. A fixture with much loss makes errors of the
  measurement larger, 100 times for 20 dB per side, and more where its inner side and the device reflect; from there on a notice
  tells the factor (for small errors, in the worst direction). Where the
  fixture transmits nothing the values are lost: `null`, a notice, exit 9 with `--fail`, no export.
- Fixtures and chains drop the noise parameters (a notice says so); `--renorm` converts them.

**Checks:**

| Check | Value | Limit |
|---|---|---|
| `passivity` | largest singular value of S, minus 1 | 1e-5 |
| `reciprocity` | largest `\|Sij - Sji\|` | 1e-5 |
| `symmetry` | largest change of S when the ports change places: 1 and 2, or `--symmetry 1-3,2-4` | 1e-5 |
| `causality` | share of clockwise rotation of the curves in %: an indicator, not a proof; not decided if the frequency steps are too large for one of the curves or its turning is hidden by noise, which is no failure. Curves that stay below 1e-5 do not count | 80 |

- They judge **the points of the data**. Between two points or outside the range a network can still be
  active; this command does not look there.
- All are printed. `--require LIST` (or `none`) names those that must pass, `--fail` makes a failure exit
  9. A file must pass passivity and causality by default, so give `--require none` for an amplifier;
  for a run nothing is required.
- `--limit passivity=1e-3` changes a limit. A lossless line written with 5 digits misses passivity by
  about 1e-5 from rounding alone.

**Two files compared.** `--against OLD` tells what changed between two exports of a board, here 1 mohm more in one of 15
capacitors, exported with the ports in another order:

```
fastspice analyze sparam board_b.s16p --against board_a.s16p
```

```
DIFFERS: largest |dS| = 5.624e-5, S(U5 VDD, U5 VDD) at 15.985 MHz (limit 1e-5)
NEW board_b.s16p
OLD board_a.s16p
  16 port(s) compared, paired by name
  14 port(s) have another number than in OLD
  201 frequencies from 1 MHz to 1 GHz
port pairs above the limit: 132, the largest differences:
  |dS| 5.624e-5 at 15.985 MHz   S(U5 VDD, U5 VDD); Z old 2.4541e-2 - j8.2667e-3, new 2.4671e-2 - j6.8654e-3 ohm
  |dS| 3.623e-5 at 15.985 MHz   S(U3 VDD, U5 VDD)
  ...
impedance at a port (the others terminated), the largest relative changes:
  5.495 % at 15.985 MHz   U5 VDD: old 2.4541e-2 - j8.2667e-3, new 2.4671e-2 - j6.8654e-3 ohm
  3.806 % at 15.985 MHz   U3 VDD: old 1.2156e-2 + j9.3497e-3, new 1.2589e-2 + j9.7411e-3 ohm
```

- Ports are paired by name if both files name all of theirs (4.6), else by number. Ports that only one file has, and names that
  are there twice, are listed and not compared; the files then never count as the same.
- `--limit diff=1e-3` changes the limit. S hardly shows the milliohms of a supply, so read the list of impedances too. A
  changed part can show more at a neighbour with a lower impedance than at its own port.
- Only the common frequency range is compared (`--from`, `--to` narrow it), at the points of the file with fewer points there. Where the
  other file has no such point it is interpolated, and the output gives the estimated error. `NOT CLEAR` means that the
  differences are not larger than that error.
- With other reference impedances OLD is converted to those of NEW.
- `--fail` makes everything but `SAME` exit 9. `--csv` has a row for every pair of ports, `--json` the ten largest.

**Table of part files.** `--parts` takes a folder or a list of files and prints a line for each:

```
fastspice analyze sparam --parts caps --sort value
```

```
  file            kind       measured  value   ESR      ESL     resonance   from   to     problems
* caps/c100n.s2p  capacitor  shunt     100 nF  20 mohm  250 pH  31.831 MHz  1 MHz  1 GHz  its comments say 470 nF
  caps/c1u.s2p    capacitor  shunt     1 uF    8 mohm   300 pH  9.189 MHz   1 MHz  1 GHz
  caps/c10u.s2p   capacitor  shunt     10 uF   4 mohm   400 pH  2.516 MHz   1 MHz  1 GHz
  caps/old.s2p    ?          ?         -       -        -       -           -      -      not read: line 2: "x" is not a finite number
4 file(s), 3 with a value, 1 not read, 1 far from the value in their comments (*)
```

- ESR and ESL are those at the resonance (ESL: the slope of the reactance there), the value is that of the lowest points. A file
  that ends below the resonance shows neither. Capacitors of a few pF can be measured badly at the lowest frequencies: where C
  is not the same there from point to point, it is taken above them, and the last column says so.
- The way of measuring, in series between the ports or from the line to ground (`shunt`), is found from the data. `?`: it is not
  clear there, for example because the part hardly changes the signal; `--measured series` or `--measured shunt` says it, for all files.
- The kind is not guessed either: a file that is inductive from its first point on may be a coil or a large capacitor above its
  resonance. The last column gives the reason.
- `*` marks a value more than a factor of 1.5 from the one in the comments of the file (`! 470 nF`). Capacitors at a bias
  voltage can be that far off and right.
- The last column also has the warnings of the reader and failed checks, shortened: `analyze sparam FILE` says more. `--fail` makes
  any entry there exit 9.
- Files with 3 or 4 digits show a small ESR badly, above all when measured in series or by reflection. `unsure, noise` is there where the
  noise shows it; rounding does not always show.
- `--csv` and `--json` have the numbers. `--list` prints the files as lines for a `[parts]` list of `fastspice opt`, to fill in.

**Impedance along a line.** `--tdr PORT` shows the impedance over time, as a time domain reflectometer does: a step goes into
the port, and what comes back tells where a trace, a via or a connector leaves its target. The example, a 50 ohm
trace with a narrow stretch and a via (`docs/examples/flows/trace.cir`; a `.sNp` file works the same way). The checks are printed before these lines:

```
fastspice analyze sparam trace.cir --tdr 1,target=50,tol=10%,er=4 --html trace.html
```

```
impedance from port 1, target 50.00 ohm +-10 %
FAIL: outside the tolerance at 2 place(s) up to 1.26 ns (94.51 mm)
  241 ps (18.09 mm) to 399 ps (29.90 mm): 62.00 ohm at 315 ps (23.62 mm)
  680 ps (50.94 mm) to 729 ps (54.63 mm): 39.50 ohm at 704 ps (52.79 mm)
edge 49.3 ps (10 to 90 %), the data from 20 MHz allows 49.3 ps; used up to 20 GHz
a stretch shorter than 49.3 ps (3.70 mm) shows less than 80 % of its deviation
S at 0 Hz: not in the data, continued from the lowest points; uncertainty at least +-0.01 ohm
times are there and back, distances one way at 1.4990e8 m/s
```

- The parts after the port, in any order: `target=` ohms (default: the reference of the port), `tol=` in percent (10 %), `rise=` the
  edge from 10 to 90 %, `er=` the dielectric constant that the wave sees, or `speed=` in m/s, for distances, `end=` the last time.
  For a pair: `--mixed 1-3,2-4 --tdr d1,target=100`.
- `--html FILE` writes the picture. `--json` has the curve (`tdr`: `places`, `data` with `t_s`, `ohm`, `distance_m`). `--fail`: exit 9 unless
  the verdict is PASS. Python: `sp.tdr("d1", target=100, tol=0.1, er=4)`, the same as a dict.
- **Resolution.** The highest frequency of the data limits the edge: 0.986 / f, 49 ps at 20 GHz. A shorter `rise=` is refused, a longer
  one shows what a slower signal sees. A place shorter than the edge (there and back) shows less than its real deviation; the report
  names the length.
- **0 Hz.** A step needs the low frequencies. S at 0 Hz is taken as in 4.6, and the report says from where. Data that starts above a
  tenth of the band is refused. Before the edge arrives nothing can come back: what the data shows there all the same is
  printed as `uncertainty at least +-x ohm` (JSON and Python: `uncertainty_ohm`), with a warning when it is more than half the
  tolerance. It is the least error to expect, not a bound: in our tests the reading was off by up to 7 times as much with files
  that start at 500 MHz, and up to 15 times from 1 GHz on. Every such file with an error above 0.5 ohm gave a warning.
- **Verdict.** `PASS`, `FAIL` with the places, or `UNDECIDED`: nothing is outside, but a warning says that the data is poor, or the
  tolerance is nearer than 5 times the printed uncertainty.
- **Length.** The frequency steps limit the time: 1 / (4 x step), 12.5 ns there and back for 20 MHz. The gap from 0 Hz to the first point
  counts as a step. A later `end=` is refused. A warning
  says when the line goes on after that.
- **Behind a strong jump** the values are less exact, as on an instrument: a part of the wave has already turned back, and
  reflections between two places arrive later as places of their own. In our test 50 ohm behind
  a stretch of 100 ohm read 53.8, and 60 ohm further on 58.2; behind 60 instead of 100 ohm, 50 ohm read 50.1.
  The first place is right; correct it first, or look from the other end too (`--tdr 2`). Losses of the line also raise the reading slowly
  with the distance.

JSON per run: `network`, `ports` (`name`, `z0`), `checks`, `deembed` (largest amplification, lost
points), `range` (extremes with frequencies; an infinite one, as `S21_db` in a notch, is `null` with its frequency, the text says `-inf`), `data` and `noise` (the columns); `summary`: `runs`, `all_ok`.

Python has the same tools as methods; each change returns a new object:

```python
sp = fastspice.SParams.read("meas.s2p")            # or fastspice.run("f.net", vectors="all").sparam
cable = fastspice.SParams.read("cable.s2p")
dut = sp.deembed({1: cable, 2: cable.flip()}).renormalize(75)
q = dut.quantities(gs=0.3j)                        # q["K"], q["Gmax_db"], q["GD21_s"], ...
dut.noise(circles=[1.5]), dut.check(require=["passivity", "reciprocity"])["ok"]
pair = fastspice.SParams.read("pair.s4p").mixed("1-3,2-4")     # pair.modes, pair.select("d1,d2")
```

Also `cascade`, `embed`, `window(start, stop)`, `single_ended()`.

#### `impedance`

`impedance`: supply impedance (PDN): does the supply network of a board stay below the target
impedance, seen from the chip?

```
fastspice analyze impedance board.net --target vdd=0.9,ripple=3%,step=10 --from 10k --to 50meg
fastspice analyze impedance pdn.raw "V(vdd)/I(I1)" --target 10k:5m,1meg:5m,100meg:0.5 --fail
fastspice analyze impedance board.s3p Z11 Z22 Z21 --target Z11=5m --target Z22=20m
fastspice analyze impedance cap.s2p shunt
```

- **What is measured.** Either a port per supply pin, `V1 vdd 0 AC 1 Rser=1` with `.net V1` (4.4), or a source of
  1 A into the pin, `I1 0 vdd AC 1`. `Z11`, `Z22`, ... is the impedance into a port with **all other ports open**,
  `Z21` the voltage at pin 2 for 1 A into pin 1. Without a name all `Zii` are checked. `V(vdd)/I(I1)` and
  `V(a,b)/I(I1)` work on every `.ac` run; `V(vdd)` alone stands for a source of 1 A. The voltage
  sources of the regulator need `AC 0` (or no AC value). Every `.step` run is checked.
- **Target**: `--target` with ohms (`10m`), with points `F:OHM` joined by straight lines in log-log scale (two points at
  the same frequency are a step), or from the design numbers: **target = vdd x ripple / step**, the allowed
  deviation of the supply over the load step. The formula is flat over frequency and takes the whole step at every
  frequency. `Z22=20m` is for one impedance. `--from` / `--to` limit the range; without them it is that of the
  points, for a flat target that of the data. At a step both values hold, so the smaller one decides, also at the first
  and last frequency of the range.
- **Verdict**: `PASS`; `FAIL` when a point, or the straight line between two points, is above the target;
  `UNDECIDED` when nothing is above but the data does not prove it: the target goes beyond the data, Z does not exist
  at a point (then nothing is known up to the points beside it either), or the estimated height of a resonance between two
  points (below) is above the target or too close to it: 10 % of what the estimate adds to the points counts as unsure.
  An estimate clearly below the target is a `PASS`, with that estimate in the margin.
  The line between two points is straight in log-log scale, in plain numbers where a value or the frequency is 0.
  `--fail`: exit 9 unless all pass.
- **Report**: the smallest margin (target over |Z|, in dB and as a factor) with its frequency, of the points and of the
  peaks between them (then marked `(estimated, between two points)` or, where the points nearly show the peak, `(fitted)`); every band above the target with
  its edges on the straight log-log line; the resonance peaks, the one nearest to the target first, with height,
  width and Q: the width between the two frequencies at which |Z| is 3 dB below the top, Q = f/width. Neither is given
  (JSON: `null`) where |Z| does not fall by 3 dB on both sides; |Z| at 0 Hz, from the row at 0 Hz or as the resistance at the lowest frequency.
- **Peaks between two points.** A sharp resonance can fall between two points, also two of them beside each other. Height
  and frequency are then estimated with a network of up to three resonances that has the values of all points around. When
  no such network fits, the two points are named: nothing shows then that there is no peak between them. The
  estimate is usually within a percent, but it is no simulation: at or near the target it gives `UNDECIDED` and the number of
  points per decade to use, and so does a pair of points without an estimate at any target. A smooth curve can stay open too below about 10 points per decade. Rule of
  thumb: 16 x Q points per decade show a peak within 1 %; `.ac dec 200` is right up to Q = 12. For
  `Z21` and for active networks fewer rules apply.
- **Files**: a one-port or reflection measurement at 50 ohm cannot resolve milliohms; a notice gives the uncertainty
  from the scatter of the file. Use two ports (shunt-through) for low impedances.
- JSON per run: `impedances` with `name`, `verdict`, `target` (`points`, `formula`, `range`, `covered`), `margin` (`between_points`: from an estimated peak), `above`, `open`
  (why it is undecided), `peaks`, `hidden`, `dc`, `data` (`f_hz`, `ohm`, `deg`, `target_ohm`, `margin_db`); `summary`:
  `runs`, `all_ok`. `--csv` has the columns of `data`. Python:
  `fastspice.analyze("impedance", "pdn.raw", ["Z11"], target=[(1e4, 5e-3), (1e8, 0.5)])`.

A capacitor written with `Lser=` gets a parallel capacitance of C/1000000, as in LTspice (the log says so). With large
capacitors it changes |Z| at high frequencies: 100 uF with 5 nH by 2 % at 100 MHz. An explicit `Cpar=1p` avoids it.

The board itself (plane pairs, vias) is the job of a field solver: put its `.sNp` file (4.6) or its R-L-C values into the
deck. Capacitors from maker's files: 4.6. Choosing values and counts: `docs/examples/opt/pdn.toml` (5.10).

### 5.8 Standard immunity test pulses (`fastspice pulses`)

```text
fastspice pulses list [--json]
fastspice pulses write <NAME | all> [--level N] [-o PATH]
```

A library of standard immunity test pulses as plain SPICE subcircuit files: no new netlist
command, so the same `.lib` runs in fastspice and LTspice. `write` creates one file per
waveform and level (`esd_contact_l2.lib` holds `.subckt esd_contact_l2 p n`); use it as

```text
.lib esd_contact_l2.lib
X1 pin 0 esd_contact_l2        ; p = output, n = return; swap the pins for negative polarity
```

| name | standard | levels (kV) | model, calibration load |
|---|---|---|---|
| `esd-contact` | IEC 61000-4-2:2008 | 2, 4, 6, 8 | ideal contact-discharge current (6.2) behind R_d 330 ohm; 2 ohm target |
| `esd-air` | IEC 61000-4-2:2008 | 2, 4, 8, 15 | APPROXIMATION: the contact waveform at the air voltage (the standard defines no air-discharge current) |
| `eft-pulse-power`, `eft-pulse-signal` | IEC 61000-4-4:2012 | 0.5-4, 0.25-2 | one 5/50 ns pulse, 50 ohm + 10 nF source; 50 ohm / 1000 ohm |
| `eft-power-5k`, `-100k`, `eft-signal-5k`, `-100k` | IEC 61000-4-4:2012 | as above | one burst of 75 pulses (15 ms at 5 kHz, 0.75 ms at 100 kHz) |
| `surge-cwg` | IEC 61000-4-5:2014+A1 | 0.5, 1, 2, 4 | combination wave 1.2/50 us open circuit, 8/20 us short circuit, 2 ohm |
| `surge-cdn-ll`, `-lg`, `-signal` | IEC 61000-4-5:2014+A1 | 0.5-2, 0.5-4, 0.5-4 | the generator behind the CDN coupling: 18 uF, 10 ohm + 9 uF, 40 ohm + 0.5 uF |
| `surge-telecom` | IEC 61000-4-5:2014+A1 Annex A | 0.5, 1, 2, 4 | 10/700 us open-circuit voltage, 5/320 us short-circuit current, 40 ohm (outdoor symmetrical telecom lines); element values FITTED |

ESD and EFT files are a PWL source sampled from the standard's ideal waveform equation
(interpolation error <= 0.1 % of the peak) behind the generator's source impedance; the ESD
source is scaled so that the current into the 2 ohm target is the ideal one (the electrode
voltage into a high-impedance load is not modelled). The surge generator is an RLC network
(charged capacitor, Rs1, Rm, Lr, Rs2) whose element values are fastspice's own fit to the
standard's front / duration times and to its limit for the back swing of the current, 30 % of the
peak (not values from the standard). Up to version 1.1.0 the current swung back by 37 %, through
18 uF by 49 %. The 10/700 us generator
(`surge-telecom`) has the topology of Annex A Figure A.1 with S1 open (charged Cc, Rs across
it, Rm1 = 15 ohm, Cs, Rm2 = 25 ohm); the figure prints no values, so Cc, Rs and Cs are
fastspice's own fit to Tables A.1 / A.2 (10/700 us, 5/320 us, 40 ohm effective impedance) and
the Annex E.3 / E.4 reference waveforms, not values from Figure A.1. The A.3.1 coupling network
(external 25 ohm per line, 20 mH decoupling) is not included. Each file's comments cite
the clause and table its numbers come from. Checked by `e2e_pulses` (fastspice) and against
LTspice 17.2.4 on the calibration loads, within the standards' tolerances.

Not implemented: ISO 7637-2/-3 and ISO 16750-2 automotive pulses (load dump). `--json` prints the catalogue (`fastspice-pulses-1`);
Python: `fastspice.pulses()`, `pulse_lib(name, level)`, `write_pulse(name, level, path)`;
web package: `Fastspice.pulses()` / `pulseLib(name, level)` (text for a run's `files`).

#### Test networks and adjustable generators (`fastspice networks`)

```text
fastspice networks list [--json]
fastspice networks write <NAME | all> [-o PATH]
fastspice networks field --length M --height M --radius M | --width M --azimuth DEG --elevation DEG --pol v|h --fmax HZ [-o PATH]
```

The circuits around the board in an EMC test, one `.subckt` per file, standard elements only
(fastspice and LTspice). Pins: `eut1..` = the board's wires, `ae1..` = the same wires on the
side of the supply or the other device, `ref` = the test ground plane, `rx` = the reading,
`src` = where the generator goes. `networks list` shows pins and parameters of each.

| names | what |
|---|---|
| `lisn_50u_1` to `_4` | mains V-network 50 ohm // 50 uH + 5 ohm, 1 to 4 wires, one `rx` per wire |
| `lisn_5u_1`, `_2`, `lisn_5u_1r_1`, `_2`, `lisn_delta` | 5 uH networks, without and with 1 ohm; delta network for DC ports |
| `aan_2_cat5`, ... | asymmetric network for 1, 2, 4 balanced pairs, unbalance of category 3, 5, 6 |
| `cdn_m1` to `_m3`, `cdn_af2`, `cdn_s1`, `_s2`, `_s4`, `cdn_t2`, `_t4`, `_t8` | conducted RF: supply wires, unscreened, screened, balanced lines; 150 ohm |
| `iclamp_N`, `emclamp_N` (N = 1 to 6, 9 wires) | conducted RF by a current clamp or an EM clamp: ideal, calibrated with 150 ohm on both sides |
| `burst_cdn_1` to `_5`, `burst_clamp_1`, `_2`, `_4` | burst onto supply wires; capacitive clamp on a cable (`cc` = capacitance to the cable) |
| `surge_cdn_ll`, `_ll_3` to `_5`, `surge_cdn_lg_1` to `_5`, `surge_cdn_signal_*`, `surge_cdn_arrestor_*`, `surge_cdn_telecom` | surge coupling with decoupling inductors |
| `ring_cdn_ll`, `ring_cdn_lg_1` to `_4`; `dosc_cdn_ll`, `dosc_cdn_slow_1` to `_4`, `dosc_cdn_fast_1` to `_4` | ring wave and damped waves onto supply wires (line to line, line to ground; all wires together) |
| `zref_2`, `zref_4` | flicker reference impedance, phase + neutral or three phases + neutral |
| `touch_unweighted`, `touch_perception`, `touch_letgo` | touch current, IEC 60990: `eut1` = the part that is touched, `ae1` = earth of the supply or a second part; `V(rx,ae1)/500` is the current |
| `dip` | dips, interruptions, variations of a supply wire, AC or DC, all by parameters (below) |
| `gen_hloop_sine`, `gen_hloop_pulse` | magnetic field (mains, A/m rms; pulse 8/20 us, A/m peak) into a loop: `p n` in series with the loop, `loop_area` in m2 must be given |
| `gen_esd_contact`, `gen_esd_air`, `gen_burst_*`, `gen_surge`, `gen_telecom*`, `gen_ring_*`, `gen_dosc_*` | generators: pins `p n`, `level` = set voltage in V (negative = other polarity), `t0` = start |

```text
.lib surge_cdn_lg_2.lib
.lib gen_surge.lib
Xc vin rtn  s1 s2  plane g  surge_cdn_lg_2      ; surge on vin, rtn only decoupled
Xg g plane gen_surge level=-1000 t0=1m
```

```text
Xd vin vin_supply 0 dip level=60 t0=100m hold=200m freq=50 phase=90   ; dip to 40 %, from the crest on
Xd vin vin_supply 0 dip level=100 t0=1m hold=10m open=1               ; DC interruption, wire open
Xd vin vin_supply 0 dip level=20 t0=1m fall=2 hold=1 rise=2           ; DC variation, ramps of 2 s
```

- `dip`: `level` = the part of the voltage that is lost in % (0 = no disturbance, negative = a
  rise). AC: it starts at the first moment from `t0` on where the mains is at the angle `phase`;
  `ph0` = the mains angle at time 0. `open=0` keeps the source at low impedance (it empties the
  board's capacitors), `open=1` opens the wire. The inrush current at the end is limited only by the
  impedances in your deck.
- `networks field` writes `field_line.lib`: a plane wave onto a wire or a trace over a plane, pins
  `eut1 ae1 ref src`. `V(src)` = field strength (1 V = 1 V/m, without the reflection from the
  plane), any waveform, for `.ac`, `.hb`, `.tran`. The loads go from `eut1` and `ae1` to `ref`.
  Line equations (Agrawal 1980) in air: no substrate, no radiation loss, no effect of the board on
  the field. Compared with a field solver (1 m wire): height up to 1/50 of the wavelength at
  `--fmax`: up to 3.5 dB off; up to 1/10: a warning, up to 7 dB off, either way; above: refused.
- The 50 ohm of the receiver (`rx`) and of the RF generator (`src` of a `cdn_*`) are inside: read
  `V(rx)` directly, drive `src` with a plain voltage source, tie `src` to `ref` when unused.
- `gen_esd_contact` is a circuit (150 pF, 330 ohm, strap, tip) that reacts to the load, unlike
  `esd-contact` above, which is right into 2 ohm only. Its other values are our own fit to the
  current into 2 ohm; how close it is to a real generator at other loads is not known.
- A surge with the supply connected is shorter than the open-circuit wave (28 instead of 50 us
  line to ground): the decoupling inductors carry part of it.
- A file that says `UNCONFIRMED` contains a number not yet compared with the standard's text, one that says `own
  choice` a value the standard leaves open.
- Checked by `e2e_networks`: impedances, transfer, waveforms, against the standards' tolerances.

### 5.9 IBIS model files (`fastspice ibis`)

```text
fastspice ibis list FILE [--json]
fastspice ibis check FILE [--model NAME] [--all] [--json] [--fail]
fastspice ibis edges FILE --model NAME [--corner typ|min|max] [--json]
```

IBIS files (`.ibs`, `.pkg`) hold the drivers and receivers a manufacturer publishes for the pins of a
chip. A deck uses them as parts:

```text
* driver, 50 ohm line, receiver with on-die termination
.ibis chip file="link.ibs"
X1 a  bit on  NC NC NC chip pin=1 supply=file        ; driver: rx is not used
T1 a 0 b 0 Z0=50 Td=0.4n
X2 b  off off rx NC NC chip pin=1 supply=file        ; receiver: the driver is off
Von on 0 1
Voff off 0 0
Vbit bit 0 PULSE(0 1 1n 50p 50p 0.575n 1.25n)
.tran 0 20n
```

The six pins are always `pad in en rx supply ground`, an unused one is `NC`. `in` and `en` are logic
inputs that switch at 0.5 V (`vlogic=` changes the 1 V level), `rx` is the logic output of the receiver, and
`V(x2.die)` is the voltage at the die, behind the package. The most used parameters:

| | |
|---|---|
| `pin=A7` or `model=NAME` | what to use; with a pin, its package comes along |
| `select=NAME` | the entry of a model selector (drive strength, termination); without it an error lists them |
| `odt=NAME` | termination model while the driver is off, for files that have it as a model of its own |
| `corner=min` | `min` slow and weak, `max` fast and strong; `corner={k}` with `.step param k list 0 1 2` runs all three |
| `supply=file` | ideal supply of the corner; otherwise connect `supply` and `ground` |
| `pkg=none` | without the package; `pkg=pin` uses the simple values instead of a package model |

| `component=NAME` | needed when the file has several components; also on the `.ibis` card |
| `pkg_corner=`, `c_comp=` | corner of the package values alone; replaces the die capacitance of the file |
| `vref=1.2` | the receiver switches at this voltage, without hysteresis |

`corner=` can also stand on the `.ibis` card, for all its parts. A complete example with an
invented file is `tests/decks/ibis/link.net`; its eye in all three corners:

```text
fastspice analyze eye tests/decks/ibis/link.net "V(x2.die)" --freq 1.6g --from 5n
```

- The log names what each part uses (model, corner, supplies, capacitance, package and where it comes
  from) and every contradiction in the file that concerns it.
- Contents that would change the waveform and are not supported stop the run with the line of the file:
  models of type `Series` and `Series_switch` (bus switches, series resistors: use an ordinary R, or a switch part),
  drivers with `[Driver Schedule]`, fall-back submodels, SPICE or AMS bodies (`[External Model]`).
- An IBIS part does not run IBIS-AMI programs. A model with `[Algorithmic Model]` works as a plain IBIS model, with a notice:
  the eye is the one without the equalizers of transmitter and receiver. `fastspice link` (5.14) can run them.
- In some files the waveforms contradict each other or `C_comp`. The notice `switching-range` tells which of two
  things was done: the switches of the driver are limited (levels are right, the shape of the edge can be off by 20 % of
  the swing and more), or they follow the waveforms of the file and a run is right only near the load of those
  waveforms. Look at the replay error of `ibis check FILE --model NAME`. In both cases the pad stays bounded at every load.
- The warning `pushes-away` names a table that drives the pad away from its supplies (wrong sign). With a weak load such a
  pad runs away beyond half a supply; correct the file.
- `en` may switch during a transient, for example to write and then read on one line
  (`tests/decks/ibis/turnaround.net`). IBIS files have no timing for it, so fastspice assumes one and says so in the
  log: the output turns off and on as in an edge of the driver, terminations fade in and out during the same
  time. Do not judge the exact turnaround time by it.
- Bus holds and pulsed clamps (submodels that the pad voltage switches) are simulated.
- `rx` needs the levels `Vinl` and `Vinh` of the file (missing ones are taken as 0.8 V and 2.0 V, with a notice). A file
  with levels of a differential pair only (`Vdiff_ac`) says nothing about one pin: a connected `rx` stops the run there.
  Compare the two pads yourself, `B1 out 0 V=if(V(x1.die)>V(x2.die),1,0)`.
- An `.ibis` or `.snp` name must not also be the name of a subcircuit: the deck is refused, rename the card.
- **Crosstalk in the package**: when the file (or a `.pkg` file next to it) has a coupled package model,
  the parts that use one `.ibis` name and one component are the pins of one chip and couple to each other. Nothing has to be
  written for it; a second chip gets its own `.ibis` line, even with the same file.

  ```text
  .ibis U1 file="dram.ibs"
  .ibis U2 file="dram.ibs"
  X1 dq0 in0 en NC vddq 0 U1 pin=A7        ; coupled to X2
  X2 dq1 in1 en NC vddq 0 U1 pin=B7
  X3 far 0 0 rx vddq 0 U2 pin=A7           ; another chip
  ```
- **Supply noise**: with `[Composite Current]` in the file the supply pin also draws the current of the
  pre-driver. Connect `supply` and `ground` to your model of the supply network; `ibis list` shows which pins
  share a supply bus.
- **DDR5**: the features DDR5 files use were not tested with real DDR5 files, and the equalizer of a DDR5
  receiver is not part of an IBIS model without AMI: the eye at its pad says little about its margin.
- Currents: `I1(X1)` is the current into the `pad` pin: into the die and into the capacitor of the package, its
  couplings to other pins included. `I4`, `I5` and `I6` belong to `rx`, `supply` and `ground`; `I6` contains the
  capacitor of the package too, so their sum is 0 for a part without coupled pins. With `supply=file` `I5` is what the
  ideal supply inside the part gives; `I6` is then without its return, so the ground pin carries
  `I5 + I6`. `.meas` reads all of them.
- `odt=`: while the driver is off, the clamps of that model count with their transit times (`[TTgnd]`, `[TTpower]`),
  which act as a capacitance. `C_comp` stays that of the driver (a notice gives both when they differ).
- `V(x1.die)` follows the file. A driver whose speed depends on its load is right only near the
  loads of its waveforms; `ibis check` shows how well other loads fit.

The commands show what is in a file and whether it can be trusted.

`list` prints components with their signal pins and supply buses, model selectors with the text of each choice,
and all models with type, supply and what they contain.

`check` compares the parts of each model that describe the same thing, in all three corners, and replays
the waveforms of the file with the switching functions it makes from them (lines wrapped here):

```text
warning: line 300: model DQ: rising waveform (min): the I/V tables settle +0.0585 V before and
  +0.0386 V after the edge away from it, up to 21.6 % of its swing. The settled levels of a run
  follow the I/V tables. V_fixture is given for typ only and typ fits: V_fixture_min and
  V_fixture_max are probably missing [fixture-corner]
notice: line 672: model DQ: submodel DQ_odt (static clamp) is active only while the buffer does
  not drive (receiving or switched off). It is an on-die termination of about 48 ohm to 0.60 V:
  a simulation that ignores submodels shows no termination here [submodel]
replay of 12 waveforms used for the solution: error median 0.48 %, 95 % below 17.45 %, largest
  21.58 % of the swing
```

- The replay error is a part of the swing. Up to about 2 % is normal; it mostly shows how
  well waveforms and I/V tables agree. "Other waveforms" were not needed for the solution: a large
  error there means that the speed of the driver depends on its load, and a simulation is right only
  near the load of the waveforms used.
- Data are reported, never changed. A file without findings is consistent; that does not prove
  that it describes the real part.
- The first 3 findings of a kind are printed with a count; `--all` prints every one, `--model NAME`
  checks one model and lists each of its waveforms.
- `--fail` gives exit code 9 when there is a finding of level error, for use in scripts. Other
  exit codes: 2 usage or unknown model, 3 not an IBIS file, 4 I/O error.
- `edges` prints `ku(t)` and `kd(t)`, the shares of the pull-up and pull-down tables after the input
  switched, as a run uses them: columns for plotting.
- Python: `fastspice.ibis.load(FILE)` with `components`, `pins()`, `selectors`, `model(NAME).edges(CORNER)`
  and `check()`.
- `--json`: `fastspice-ibis-1` (`kind` = `list`, `check` or `edges`), all findings with `level`, `code`, `line`,
  `subject`, `message`.

### 5.10 Optimizer (`fastspice opt`)

`fastspice opt STUDY.toml` changes values of a deck until its `.meas` results meet your limits, and
makes one of them as small or large as possible if you ask for it. The deck stays as it is and
stays valid for LTspice; the study file next to it says what may change and what is wanted. In
Python: `fastspice.optimize(deck, param={...}, goal={...})` with the same names and rules. Five
examples are in `docs/examples/opt/`; `pdn.toml` chooses values and counts of decoupling capacitors for a target
impedance, `parts.toml` real parts from a list (below).

```toml
deck = "buck.cir"
seed = 1                   # random numbers of the search, always printed

[optimize]                 # optional
max_designs = 600          # default 200 per parameter, at least 400
# method = "auto"          # or "simplex", "cma", "random"

[param]                    # what may change
R1   = { min = "1k",   max = "100k", start = "10k",  series = "E24" }
C1   = { min = "100p", max = "100n", start = "4.7n", series = "E12" }
Nph  = { min = 1, max = 4, integer = true }
Vref = { min = 0.6, max = 1.2 }
Rl   = { values = [1, 2.2, 5] }

[goal]                     # .meas names of the deck
overshoot = { max = 0.05 }
offset    = { min = "-1m", max = "1m" }
loss      = "minimize"     # at most one; or "maximize"

[condition]                # optional: every goal must hold at every combination
temp = [-40, 25, 85]
V1   = [4.5, 5.5]
```

**Give the points of a curve as limits of their own.** One `.meas` and one goal per point tell the
search where the curve is off and to which side. An RC filter with four free values met six points of
a curve after 7 designs; with one error number for the whole curve as the goal to minimize, it took
88 designs to come as close.

**Names** of `[param]` and `[condition]`: `R1` (value of a part), `x1.r3` (in a subcircuit), `V1`
(DC value), `M1(W)`, `2N2222(BF)` (a model, for all parts that use it), `Q1(BF)` (for this
transistor only), a global `.param`, `temp`. A name with a dot or parentheses needs quotes.
Series: E3 to E192. Without a series a value is free; for `min` above 0 and `max` at least 10 times
`min` the search uses a logarithmic scale (`log = true` or `false` overrides this).

**Start value.** A start near a rough hand calculation helps more than any setting. Without `start`
the search begins at the value the deck has, so it is enough to put the calculated values into the
deck. The middle of the range is used, with a notice, when that value is outside `min` to `max` or
is not one number (it depends on another searched parameter, on a condition or on `.step`). The
report says for each parameter where its start came from.

**Goals.** A limit counts at its worst value over all conditions and all `.step` points of the
deck. A design that meets all limits always beats one that does not. Among designs that miss a
limit the smaller violation wins, measured in units of the limit (of half the width for a range);
for a limit of 0 give the unit yourself: `{ max = 0, scale = "1m" }`. A complex `.meas ac` result
is read in dB (a card that gives the logarithm itself, `db(V(out))` or `20*log10(V(out))`, also inside `if()` or a
`.func`, is read as it is); `part = "mag"`, `"phase"`, `"re"` or `"im"` reads something else.

**End the run where the last `.meas` ends.** Each design costs a full run, so a `.tran` that ends at
the last `TO` or `AT` saves time in every one of them. Then give a maximum time step as well
(`.tran 0 100m 0 10u`): the default one depends on the stop time, and the values would change with
it.

An optimizer exploits weak goals. Also limit what you take for granted: that an oscillation is
steady (amplitude now against amplitude earlier), that the output has settled, that a current stays
in the range of the part.

**How it searches.** If all combinations of the allowed values fit into `max_designs`, it runs them
all. Else, with limits only (nothing to minimize or maximize), it goes along slopes: it moves each
value once by 2 % of its range, forecasts every goal at every condition with straight lines, runs
the design with the best forecast and corrects the lines with the result. Smooth goals often need
fewer than 30 designs that way. Where the forecasts do not come true (a goal that jumps, or one that
no value moves), the search goes on without slopes from the best design; the second line of the
report says which way it went. `method = "simplex"` never uses slopes.

With a goal to minimize, and after the slopes, it uses the Nelder-Mead simplex method with restarts,
from 6 parameters on followed by CMA-ES. Without a goal to minimize it stops at the first design
that meets all limits; with one it stops when all limits are met and the last 50 designs per
parameter (at least 100) brought nothing better. The designs tried depend on the study and the seed,
not on `--jobs`. One design takes one run per combination of the conditions.

**The report**

```
buck_filter.toml: ALL LIMITS MET after 185 designs, 370 runs (221 answered from earlier ones), stopped: no better design in the last 150. seed 1
best design (34):
  Lx  3.3u  start 4.7u (study file)
  Cx  330u  start 100u (study file)
  N   4     start 3 (study file)
  goal   value     wanted    margin
  droop  0.09795   <= 0.1    2 %                     Rl=3.3
  over   0.02511   <= 0.1    75 %                    Rl=33
  rip    0.004625  <= 0.01   54 %                    Rl=3.3
  dil    1.45      <= 1.5    3.3 %                   Rl=3.3
  cost   3.049     minimize  (start design: 0.9801)  Rl=3.3
One step up or down in each parameter (6 designs): 4 of 6 miss a limit, none is better
  Lx 2.7u: dil 1.772 (limit <= 1.5)
  ...
```

It lists the best values, each goal with its margin, and what happens one step up or down in each
parameter: a design at the edge of what is allowed looks perfect until a part is one value off.
WARNING lines name parameters without effect and other doubtful points, and the WARNINGs of the runs. The best design found is
not proven to be the best possible one.

**Real parts from a list.** `[parts]` holds lists of parts, and each place on the board takes one of them
(`docs/examples/opt/parts.toml`):

```toml
[parts]
small = [
  { part = "C100N", area = 0.5, cost = 0.004 },
  { part = "C1U",   area = 0.5, cost = 0.009, file = "more.lib" },
  { part = "part.s2p dc=open", area = 0.6, cost = 0.05 },
  "open",                          # nothing on this place
]

[param]
X7 = { parts = "small" }           # the line X7 p4 0 C100N of the deck
X8 = { parts = "small", start = "open" }

[goal]
worst = { max = 1 }                # a .meas of the deck
total.cost  = "minimize"           # sums over the places
total.area  = { max = 16 }
total.count = { max = 7 }          # places that are not open
```

- A place is an X line at the top level of the deck; a line `C7 p4 0 1u` is rewritten as `X7 p4 0 PART`.
- `part` is what stands behind the nodes on that line: a subcircuit with its parameters (`CAP C=1u ESR=5m`), or an
  S-parameter file (4.6). `file` names a library to read it from, looked up from the folder of the study file; an
  S-parameter file is looked up from the folder of the deck, as on the line itself.
- `.scale X7 C=0.6` in the deck (4.15) scales whatever subcircuit is on that place; an open place has nothing to scale.
- `area` and `cost` are plain numbers in your units; an entry needs them only if a goal uses the total.
- Next to places, other parameters need a series, `values` or `integer`.
- Every part is built into the circuit once before the first run, so a wrong name or number of pins shows at once.

`fastspice opt parts.toml` prints:

```
parts.toml: ALL LIMITS MET after 1141 designs, 1151 runs (270 answered from earlier ones), stopped: no better design in the last 930. seed 1
best design (211):
  X1  BULK                         start BULK (deck)
  X2  CAP C=2.1u ESR=4m ESL=0.35n  start C10U (deck)
  X3  C10U                         start C10U (deck)
  X4  open                         start C1U (deck)
  X5  C10U                         start C1U (deck)
  X6  C10U                         start C100N (deck)
  X7  C1U                          start C100N (deck)
  X8  C10U                         start C100N (deck)
  goal         value  wanted    margin
  worst        0.993  <= 1      0.7 %
  total.cost   0.449  minimize  (start design: 0.35)
  total.area   15.3   <= 16     4.4 %
  total.count  7      <= 7      0 %
Every other part at every place, one at a time (20 designs), none is better. The closest:
  X1  C10U  worst 10.08 (limit <= 1)
  X2  C1U   worst 1.012 (limit <= 1)
  X3  C1U   worst 1.133 (limit <= 1)
  X4  -     every other one is ruled out by a total
  X5  C1U   worst 1.138 (limit <= 1)
  X6  C1U   worst 1.138 (limit <= 1)
  X7  open  worst 1.299 (limit <= 1)
  X8  C1U   worst 1.123 (limit <= 1)
designs that got no run: 487 over the limit of a total, 42 with a worse total than a design that meets all limits
Best design found, not proven to be the best possible.
```

Counting all combinations outside fastspice gave the same least cost, 0.449; several choices reach it.

If all combinations of the lists fit into `max_designs` (default 300 per parameter), each of them is run or ruled out by
its totals, and the report says PROVEN. Otherwise a genetic search runs, and its answer is not proven to be the best
possible; another `--seed` is a cheap second opinion. Give supply planes that share no place a study each: with four planes and
tight limits in one study, one search in eight found no valid design in 4,000 runs. If no design meets all limits, the report
says so and shows how close each goal came by itself, but no parts.
The tolerance check (below) works with the parts found; it cannot name anything inside a place (`"X7.C1"`).

**Tolerance check of the best design.** With a `[tolerance]` or `[group]` table in the study file
(5.11; `runs`, `dist`, `[yield]` and `[alternative]` work too) the best design goes through the
tolerance study when the search is done, with the values found as nominal values. `adjust.toml`
searches the divider of an adjustable regulator:

```toml
[param]
Ra = { min = "1k", max = "470k", series = "E24" }
Rb = { min = "1k", max = "470k", series = "E24" }

[goal]
vout = { min = 3.135, max = 3.465 }
idiv = "minimize"

[tolerance]
"R*" = "1%"
Vref = "1%"
Ib   = "50%"               # bias current of the ADJ pin
Rl   = "0"                 # not a part of the board

[yield]
min = 0.99
```

```
adjust.toml: ALL LIMITS MET, TOLERANCE CHECK MISSED after 227 designs, 228 runs (260 answered from earlier ones), stopped: no better design in the last 100. seed 1
best design (127):
  Ra  470k  start 5.1k (deck)  upper end of its range
  Rb  390k  start 3k (deck)
  goal  value     wanted          margin
  vout  3.226     3.135 to 3.465  55 %
  idiv  4.205e-6  minimize        (start design: 0.0004177)
...
Best design found, not proven to be the best possible.

Tolerance check of design 127: MISSED. The goal missed most often is vout; ib contributes most to its spread (97 %)
adjust.toml: YIELD 67.9 % (95 % interval: 64.91 % to 70.79 %), 679 of 1000 boards are good; required 99 %: MISSED
...
vout, limits 3.135 to 3.465: nominal 3.2263
  boards: mean 3.2293, sigma 0.13685, 2.9672 to 3.5032, Cpk 0.22972
  error budget                  lower limit  upper limit    share
  ib +-50 %                        -0.23499     +0.23499   97.4 %
  vref +-1 %                      -0.027563    +0.027563    1.4 %
...
```

The search is right about the nominal circuit: large resistors save current. The check shows the
price: the bias current through `Ra` now decides the output voltage. With `max = "47k"` for `Ra`
both parts pass.

The check only reports. It never changes the design, and nothing of it goes back into the search: to
get another design, change the limits or ranges. It does not run when the best design misses a
limit already. Its runs are in a file of their own; when a later search ends at another design, that file
starts over by itself.

| File | Content |
|---|---|
| `STUDY.runs.jsonl` | every run with its values and results. The same command goes on from here after Ctrl-C or a crash; a changed deck or study needs `--restart` |
| `STUDY.best.raw`, `.log` | the best design, run once more (with conditions `STUDY.best.1.raw`, ...) |
| `STUDY.runK.raw`, `.log` | design K, with `--run K` |
| `STUDY.tol.runs.jsonl` | every run of the tolerance check |
| `STUDY.tol.runK.raw`, `.log` | run K of the tolerance check, with `--tol-run K` |

The report does not show warnings about the models of S-parameter files and lossy lines (4.5, 4.6): they are in
`STUDY.best.log` and, for every run, in `STUDY.runs.jsonl`. Run the deck once by itself to see them on the terminal.

**Decks with S-parameter files** (`.ac` alone, linear parts, a `.save` line with at most 16 columns): from 50 runs on,
the search solves only the parts that change; the rest of the circuit is solved once.
What is reported comes from runs of the whole circuit, which must agree within 1e-9; else there is a WARNING, and all
runs solve the whole circuit. `.options fs_acshort=0` turns it off.

Options: `--max-designs N`, `--jobs N|auto|max` (default `auto`) or `--hosts HOST,...` (the runs on
several machines, section 7), `--seed N`, `--restart`, `--run K`, `--tol-run K`, `--json`, `--lib DIR`, `--no-ltspice-lib`. Exit codes: 0 all limits met, 7
finished but a limit is missed, by the best design or in its tolerance check (the first line says
which), 1 no design gave a result, 2 wrong study file (nothing ran), 3 and 4 as for `run`,
70 internal error, 130 Ctrl-C.

Decks with random values from `mc()`, `flat()` or `gauss()` are refused before the first run: write
plain values. `rand()`, `random()`, `white()` and the COUNTER parameter `pseudo` are allowed, here and
in `fastspice tol`: their numbers depend on the argument only, so every run sees the same noise.

**Two traps of `.meas`** (LTspice does the same):

- In a plain `.step` deck `.meas x param {R1*2}` takes the value of the LAST step point for every
  point; without the braces, `.meas x param R1*2`, each point takes its own. In a study every run
  is a circuit of its own, so both forms are right there. Prefer the form without braces.
- Inside `.meas` the names `e`, `k`, `pi`, `q`, `time` and `freq` are built-in values even if the
  deck has a parameter of that name. The optimizer warns; rename the parameter.

### 5.11 Tolerance study (`fastspice tol`)

`fastspice tol STUDY.toml` runs a deck many times with its parts moved inside their tolerances and
answers three questions: which part matters (error budget), how many boards will be good (Monte
Carlo), and how bad it can get (worst-case search). The deck stays as it is and stays valid for
LTspice. In Python: `fastspice.tolerance(deck, tolerance={...}, goal={...})` with the same names and
rules. Three examples are in `docs/examples/tol/`.

```toml
deck = "filter.cir"
runs = 1000                     # random boards (default 1000)
seed = 1                        # always printed
# dist = "uniform"              # default for all parts; or "normal", "corner"

[tolerance]
"R*"  = "1%"                    # the resistors of the board
"C*"  = { tol = "10%", dist = "normal" }
C7    = { plus = "80%", minus = "20%" }
R5    = { tol = "0.1%", series = "E96" }   # nominal goes to the nearest E96 value first
VOS   = "2m"                    # an amount; needed where the nominal value is 0
"2N2222(BF)" = "50%"
R9    = "0"                     # stays exact

[group.divider]                 # parts that match each other
parts = ["R1", "R2"]
tol   = "1%"                    # each of them
ratio = "0.1%"                  # against each other

[condition]                     # optional: every board runs at every combination
temp = [-40, 25, 85]
V1   = [4.5, 5.5]

[goal]                          # .meas names of the deck
gain  = { min = 9.5, max = 10.5 }
noise = { max = "20u" }

[yield]
min = 0.99                      # optional: the share of good boards you need
```

The study file is that of the optimizer (5.10): one file may hold the tables of both, and `fastspice opt`
then ends with this study for the best design. Names, `[goal]`,
`part` and `[condition]` mean the same. `*` stands for any characters except the dot, so `R*` leaves the
resistors inside a subcircuit alone (a NOTICE counts them; `"x1.R*"` reaches them). The exact name beats
a pattern. Without `[goal]` every `.meas` is reported and nothing is judged.

**Distributions.** `uniform`: every value between the limits is equally likely. `normal`: around the
middle of the limits, sigma a third of the tolerance (or `sigma = "0.2%"`), cut at the limits. `corner`:
one of the two limits. Real parts differ; uniform is the careful choice.

**Report** (`regulator.toml`, some lines left out)

```
regulator.toml: YIELD 99.8 % (95 % interval: 99.28 % to 99.98 %), 998 of 1000 boards are good; LIMITS MISSED

2 boards are not good: 2 outside a limit
  board 18 (run 92 temp=85): vout 3.3604; vref +0.94924 %, r2 -0.89102 %, r1 +0.83124 %, vos -0.0029883

vout, limits 3.26 to 3.36 at temp=-40: nominal 3.3082
  boards: mean 3.3086, sigma 0.020871, 3.2627 to 3.3578, Cpk 0.77542
  error budget                  lower limit  upper limit    share
  vref +-1 %                      -0.033082    +0.033082   88.4 %
  r2 +-1 %                       +0.0081659   -0.0080042    5.2 %
  explained: 100.0 % of the spread of the boards
  worst found, smallest: 3.2553 (run 3039 at temp=-40), limit 3.26: MISSED
    temp=-40 vref=2.475 vos=0.003 r1=3207.6 r2=10100
```

- **Yield.** A board is good only if it meets every goal at every condition and `.step` point; a run that
  fails or gives no value counts as bad, and the report says how many there are ("35 without a value"). NaN,
  infinity and the 1e308 that LTspice writes for a division by zero are no value. The interval says how sure the number is: 1,000 good boards of
  1,000 show 99.63 % or more, not 100 %. With `[yield] min` the lower end of the interval must reach
  it; "NOT DECIDED" counts as missed, and the report says how many boards without a bad one it takes
  (for 99 %: 368).
- **Error budget.** What each part does alone at its two limits, and its share of the spread. Look at
  `explained` first: near 100 % the list is complete. Below 90 % the parts act together, as in a filter
  of high Q (`bandpass.toml`: 30 %); then `--freeze 5` runs the same boards with one part exact and
  shows what that part really does. Effects within the numerical noise of the simulation are not
  ranked. "both to one side" means that the worst value may lie inside the range of that part.
- **Worst found.** With few parts all combinations of lower limit, nominal and upper limit run at every
  condition (up to 256 combinations, five parts, and 2048 runs with all conditions), with a few more parts all corners.
  Beyond that a search starts at the corner the budget points to and goes on from there; a notice then says what
  was left out. It is the worst value
  found, not a proof that nothing is worse: an extreme may lie between the limits. The values are printed as a deck takes them. With
  many parts and slow decks `--starts 1` needs far fewer runs; it is reliable only while every part
  always pulls the same way.
- A range as a condition, `V1 = { min = 3, max = 6 }`, is searched like a tolerance but not drawn for the
  boards. It sets the value, as a list does, and a tolerance of the same part belongs to that value: with 10 % the
  largest supply is 6.6 V. If the circuit fails at an end of the range, the report halves the way from the deck's value ten
  times and prints the last good and the first bad value: where does the circuit stop working? A second
  failing stretch closer to nominal is not looked for.
- A tolerance in percent belongs to the amount of a value: -5 V with +10 % is -5.5 V, with -10 % -4.5 V.

**Other parts on the same boards**

```toml
[alternative.D1]
"BAT54"  = { model = "BAT54", file = "bat54.lib", tolerance = { "D1(IS)" = "50%" } }
[alternative.C2]
"X7R 10%" = { value = "100n", tol = "10%" }
```

Each alternative runs on the same random boards as the deck's own part, so small differences show
with few boards. The table gives yield, mean, sigma and worst value of each, the boards that are good
with one of the two only, and the mean difference per board with its 95 % interval. `combine = true` in
`[alternative]` runs all combinations. Only parts at the top level of the deck can be exchanged; an X
part takes another subcircuit, D, Q, J, M, S and W another `.model`, all others a `value`. A
`[tolerance]` line for the model of the exchanged part (`"D1(IS)"`) belongs to the deck's own part: give
the alternative its own. The exit code judges the deck's own parts. `file` is looked for next to the study
file, then where the deck's own `.lib` cards look.

**Files.** Every run goes to `STUDY.runs.jsonl`, one JSON object per line. After Ctrl-C or a crash the
same command goes on from there; a changed deck, study file or option needs `--restart`. The results
depend on the study and the seed, not on `--jobs`. A WARNING in runs
of the study is at the end of the report: in how many runs, the first of them and its text there, one line per kind.
`--print K` prints all of run K.

Options: `--only budget|worst|mc`, `--runs N`, `--seed N`, `--freeze N`, `--starts N`, `--restart`, `--json`,
`--run K` (run K again with its waveforms: `STUDY.runK.raw` and `.log`), `--print K` (its values),
`--deck K` (run K as a deck), and the options of `fastspice run` for libraries, dialect, `--mode`,
`--option` and `--jobs`, or `--hosts HOST,...` for the runs on several machines (section 7). Exit codes: 0 finished
and met, 7 finished but a limit or the required yield is missed, 1 the circuit gives no result with its
nominal values, 2 wrong study file, 3 and 4 as for `run`, 70 internal error, 130 Ctrl-C. Without
`[yield]` every run counts for exit code 7, also the worst case that was found.

**A run as a deck.** `--deck 517` writes `STUDY.run517.cir` next to the deck: the deck with the values and
parts of run 517 typed in, to open in LTspice or to go on with. Comments and all other cards stay. An
included file in which a value changes is written into the deck; a part with model parameters of its own
gets its own `.model NEW ako:OLD (...)`. The new deck is run once and kept only if it gives the results
of the journal. A part or model inside a subcircuit cannot be typed in, since its card stands for every
instance; the message names it.

**Hints.** In a deck with `.op` a goal can name the value itself: `"V(out)" = { min = 2.4 }`, no `.meas`
needed (for `fastspice opt` too). As a card, `.meas op x find V(out)` has no value in LTspice's rules;
write `max V(out)`. A goal in dB of a value near zero (a common-mode rejection) cannot be split into shares: measure
the ratio itself. `mc()`, `flat()` and `gauss()` in the deck are refused: a study draws its own values.
`DEV=` and `LOT=` in `.model` cards are not read as tolerances.

### 5.12 EMC test plan (`fastspice emc`)

`fastspice emc PLAN.toml` puts EMC test networks at the ports of a board, runs every test at every
level and says what passes and by how much. The deck stays as it is: the board with its supply and
loads. Boards with one fault each are in `docs/examples/emc/`; `dc_board.toml` there is
a complete example with emission, ESD, burst, surge and conducted RF; its 36 runs take some 10 seconds.

```toml
deck = "converter.cir"

[board]
plane = { C = "100p" }          # capacitance between board and ground plane; or "direct"
strays = { en = "2p", sw = "10p" }    # from single nodes to the plane, in every test
# ground = "agnd"               # instead of plane: node 0 of the deck is the ground plane, see below

[port.dcin]
wires = ["vin"]
return = "0"                    # default: the ground of the board; "plane": the cable has none
outside = ["Vin"]               # parts of the deck that are not on the board

[pass.enable]                   # what must not happen
signal = "V(en)"
min = 1.2
outside_for = "5n"

[test.burst]
levels = [500, 2000]            # V
find = "lowest"                 # optional: search the lowest failing level; "each": of every criterion

[variant.cap]                   # optional: everything again with a change
Cen = "10n"
```

**What happens.** The parts named in `outside` move behind the coupling network of the test (`vin` becomes
`vin_emc` on their side), the generator is added, and the board runs once without a disturbance, then at
every level and polarity. `fastspice emc --tests` lists the kinds of tests:

| `type` | What | Own keys |
|---|---|---|
| `burst` | 5/50 ns, 61000-4-4. Supply port: all wires and the return through 33 nF. Signal port: the capacitive clamp around the cable | `rate` = `"5k"` or `"100k"` (default); `pulses` (default 75, a whole burst); for the clamp `far` (needed): what ties the other device to the ground plane, `{ C = "100p" }` (in all, whatever the number of wires) or `"direct"`; `clamp_C`: clamp to cable, default 100 pF. Known limit: at the far end of the clamp, into 50 ohm, the pulse rises in 6.9 ns, the standard allows 3.5 to 6.5 ns (with a transducer plate in the clamp it is inside, 6.4 ns) |
| `esd`, `esd-air` | 61000-4-2, one discharge into each wire, or into the nodes `at` (the shell of a connector is usually the return). `esd-air` is an ESTIMATE: the standard describes no current for it | `at = ["dp", "0"]`; `cable_L` (needed for a wire with outside parts): inductance of the cable per wire, about 1 uH per metre |
| `esd-plane` | a discharge into a coupling plane next to the board | `board_C`, `plane_C` (needed): from that plane to the ground of the board and to the ground plane; `nodes = { nrst = "0.5p" }` |
| `surge` | 61000-4-5. Supply: 1.2/50 us between every two lines and from every line to ground, at 0, 90, 180, 270 degrees on an AC port. Signal: every line to ground, 40 ohm + 0.5 uF. Telecom pair: 10/700 us | `coupling` = `"line-line"`, `"line-ground"`, or `"shield"` (2 ohm and 18 uF into the return); `earth = true`: the return is protective earth; `through = "arrestor"` (signal) |
| `ring-wave` | 100 kHz, 61000-4-12, supply ports, as `surge` | `coupling`, `earth`, `impedance` = 12 (default) or 30 |
| `damped-oscillation` | one damped wave, 61000-4-18, supply ports, all lines together | `freq`: of `"100k"`, `"1meg"` (both are the default), `"3meg"`, `"10meg"`, `"30meg"`; `coupling = "line-line"` (100k and 1meg), `earth` |
| `dips` | dips, interruptions, variations of the mains, 61000-4-11. The level is the voltage LOST in % | `periods` or `duration`; `fall`, `rise`: ramps; `open = true`: the wire opens (only with a loss of 100 %, also of the row `level`); `up = true`: the voltage rises; `wire`, `against` |
| `dc-dips` | the same on a DC supply. An ESTIMATE, never PASS or FAIL: its edges, their load and the overshoot are numbers of the 2000 edition of 61000-4-29 from secondary sources, not compared with the text. A dip of your own cards (`own`, `split = true`) has a verdict | `duration` and the others of `dips` |
| `magnetic-field` | field of the mains in A/m rms, 61000-4-8, into loops of the board, in both directions and at its worst phase to the mains (see "Phases") | `loops` (needed), `freq` (default: `mains`, else 50 and 60), `duration`, `short = true`: table of the 1 to 3 s field |
| `impulse-field` | field pulse 8/20 us in A/m peak, 61000-4-9 | `loops` (needed) |
| `conducted-emission` | what the board sends into its lines, against `limits`; see "Emission" below | `limits`, `period`, `to`, `length`, `rows`, `earth`, `category` |
| `radiated-emission` | ESTIMATE of the field of a cable and of loops on the board, 30 MHz to 1 GHz | `limits`, `distance` in m (both needed); `loops`, `curves`; `period`, `to`, `length`, `rows`. The port or the test needs a cable, a loop or a curve, see "Emission" |
| `disturbance-power` | power on a cable in the absorbing clamp, 30 to 300 MHz; the port needs a `cable` (below) | `limits`, `period`, `to`, `length`, `rows`, `earth` |
| `harmonics` | harmonic currents of a mains port, 61000-3-2 | `class` = `"A"` to `"D"` (needed); `power`: rated W; `fundamental`: rated current in A; `length`, `rows` |
| `touch-current` | current through a person who touches the board at the mains, IEC 60990, against your limit; see "Touch current" below | `voltage`, `tolerance`, `neutral`, `earth`, `at` (all needed) |
| `flicker` | voltage changes of a load that switches, 61000-3-3, behind the reference impedance | `states`, `sequence`, `nominal` (needed), `repeat`, `switching`; see "Emission" |
| `conducted-rf` | a tone from 150 kHz to 80 MHz with 80 % AM on the cable, 61000-4-6. The level is the generator's open-circuit voltage, rms without modulation | `freq`, `clock`, `method`, `modulation`, `dwell` (below); `coupling` = `"cdn"` (default), `"em-clamp"`, `"current-clamp"` (the other end of the cable: 150 ohm in all, N x 150 ohm at each of N wires); `other`: the port whose cable ends in 150 ohm (through 47 nF: its DC voltage stays) |
| `common-mode` | a tone from 15 Hz to 150 kHz on all lines together, 61000-4-16. The level holds at 15 Hz and from 15 kHz on, with a tenth of it from 150 Hz to 1.5 kHz | those of a tone; `profile = false`: the same voltage at every frequency; `dc = "50m"` adds DC of both polarities for that time; `other` |
| `differential-mode` | a tone from 2 to 150 kHz in series with the first wire of a supply port, 61000-4-19. `level = N` falls from 9 to 95 kHz as in the standard, to a fifth (level 4: to a half); a level in V is the same at every frequency | those of a tone; `impedance` (default 10 ohm): that of the generator; the supply current passes it through a coil |
| `radiated-rf` | a field from 80 MHz to 1 GHz with 80 % AM in V/m, 61000-4-3, into the cable or a line of the port. An ESTIMATE | those of a tone; `shielding` in dB, one number or `{ freq = [80e6, 1e9], db = [30, 10] }`: yours, not computed; `waves` for a line |
| `own` | a disturbance you draw | `cards`: parts that use `{emc_level}`, `{emc_sign}`, `{emc_t0}`; `length`: how long it lasts; `split = true` moves the outside parts to `WIRE_emc`. The ground plane is the node `emc_ref` |

```toml
[port.mains]
wires = ["l", "n"]
outside = ["V1"]
mains = 50                      # Hz: AC port; V1 is SINE(0 325 50)

[test.surge]
earth = true                    # the return is protective earth
coupling = "line-ground"
level = 3                       # of the standard

[test.dip]
type = "dips"
levels = [30]                   # % lost: 70 % remain
periods = 25

[test.hum]
type = "magnetic-field"
levels = [3, 30]
loops = [{ part = "R5", area = 2e-4 }]     # m2; the voltage stands in series with R5
```

- **`level = N`** takes the level of the standard and the ones below it. For `surge` and `ring-wave` a number
  is another voltage between lines than to ground, so it needs one `coupling`. For `dips` it is one row of
  the table with its duration: 1 = 100 % for half a period, 2 = 100 % for 1, 3 = 60 % for 10 (60 Hz: 12),
  4 = 30 % for 25 (30), 5 = 20 % for 250 (300) periods, 6 = interruption, 250 (300) periods. Numbers that have not been
  compared with the text of the standard yet are named in the notes of the result as UNCONFIRMED, values that the
  standard leaves open as own choice. The slow waves of `damped-oscillation` (100k, 1meg) have no level 4.
  `esd` follows the edition of 2008, not that of 2025 with its second peak of the current.
- **Phases** of `dips`, `surge` and `ring-wave` count from time 0, so the mains source must be a sine without delay and
  phase; one that is not is refused. For all other tests `emc` finds the zero crossing of the source itself:
  - A field or a tone whose frequency is that of a source of the board, a whole multiple of it (6 times as well as 100
    times) or in the ratio of small whole numbers to it (mains, ripple, `clock`) is at the same few places whenever the source
    comes to the same point again, and only `settle` would decide at which. It starts at
    phases at most 30 degrees apart; the report names the worst one: `phase 60 deg`, in degrees of the disturbance
    after the upward zero crossing of the source. Between two steps its share of a peak can be 3.4 % larger. With
    `polarity = "both"` half a turn is enough, 6 runs per polarity. At another frequency the two pass each other in the run,
    nothing is stepped, and a note says so.
  - `burst`, `esd`, `damped-oscillation`, `impulse-field`, `esd-plane` and `own` are short against the mains: on an AC port
    they start at 0, 90, 180 and 270 degrees of it. On another port of a board with a sine source they start once,
    and a note says so.
  - Where no mains decides, the same tests start at 8 phases of the clock of the board, 45 degrees apart: a converter is
    not equally sensitive all the time. The clock is the slowest `PULSE` or repeating `EXP` source with at least two
    periods in `settle`; the phases count from its rising edge, the report names the worst one, and `phases = [0]` goes
    back to one. `emc` lets the board settle once for all of these runs, when it can show that nothing of the disturbance is
    there before its start. For a converter that needs 2 ms to settle, 90 runs on one thread took 3.6 s instead of 28 s. A converter that makes its clock itself, without such a source, is met at one phase only.
  - `phases = [90]` in the test replaces these steps. `emc` knows `SIN`, `PULSE`, `SFFM`, a repeating `EXP` and every line of a
    `TONE` with its modulation, also in subcircuits and with rates that are parameters. A part whose value is an expression of
    `time`, and a `PWL` that goes up and down again and again, have no rate that can be read: a note names them, a field
    counts them as equal, for a tone `clock` gives the rate.
  - `shift` compares each of these runs with the board without the disturbance over the same time, and the board alone has
    to meet the criteria in every one of these windows.
- **Loops**: `part` is any part in the loop, `area` in m2 (over a plane: length x height; no default); optional
  `node` (which end, for parts with more than two), `turns`, `angle` in degrees between the field and the axis
  of the loop, `axis = "x"`: one set-up per direction; `around`: length once around the loop in m. The words are the same
  for `magnetic-field`, `impulse-field` and `radiated-emission`, so one list serves all three. What a test has no use for
  is named in its notes: the radiated estimate reads every loop in its worst direction (no `angle`, no `axis`) and needs
  a part with two pins. Field tests and `esd-plane` act on the board and run once.
  A plan with nothing but these (`radiated-emission` only with `loops` or `curves`) needs no `[port.NAME]`.
- **Node 0 is the ground plane.** Some decks have the board on a ground of its own, such as `agnd`, and what ties it
  to the plane between `agnd` and node 0. Then write `[board] ground = "agnd"` and neither `plane` nor `strays`:
  the deck has them. The generators stand on node 0 and the ports return to `agnd` unless they say otherwise. Write
  the criteria against the ground of the board: `V(out,agnd)`. `emc` smooths both nodes of such a difference alike.
  The `.raw` of the same deck does not (as in LTspice, the nodes of a voltage source are left out): with `agnd`
  swinging by 750 V the plotted difference was 7 V too high in our test board. `.options method=gear` avoids that.
- **A cable as one line** (all its wires together, or its screen): `wires = ["s"]` with `return = "plane"` says that
  there is no conductor back but the plane. Networks and clamps take the one line. The tests that need a voltage between
  the wires and their return (`dips`, `dc-dips`, `flicker`, `harmonics`, `differential-mode`) are reported as NOT RUN there.
- **A line that is the ground plane** (a return on node 0 with `plane = "direct"`) gets no common-mode disturbance:
  `burst`, `damped-oscillation`, `conducted-rf` and `common-mode` drive the other lines with all of it, and a note says so.
- **A disturbance that does not arrive** is no pass: when voltage and current at the lines of the board both stay
  below 1 % of what the calibration of these four tests has, the test is INCOMPLETE. `common-mode` needs a supply that
  is isolated from the plane; a source outside between a line and the plane shorts the test voltage, so it is NOT RUN.
  An ideal source on the board between a line and the return or the plane (also through resistors up to 1 mohm) holds that
  line whatever comes from outside: INCOMPLETE too, with the name of the source. Often it is the supply of a second
  wire that `outside` forgot. On a board that floats over the plane (`plane = { C = ... }`) a source of 0 V to the return is a
  second ground wire, and only a `V` source of another voltage counts for the tests against the plane.
- **Every phase** is judged in a time of its own,
  from its start to `tail` after its end, however many phases the test has. A dip ends with its last edge, and
  `after` counts from there.
- **The end of a run.** After a pulse, a dip or a discharge the board is watched for `tail`, and for at least 1.25 times
  `after` or `outside_for`. A run that keeps its limits is a pass only when the board rests at its end: every judged signal is
  inside its limits, has less than 1 % of the way to its limit still to go, and a power with an `energy` limit is
  that of the undisturbed board. Otherwise the run is done again with 4 and then 16 times the `tail`. A signal that still
  moves then makes the test INCOMPLETE, and the reason names it; `tail` gives it more time. A magnetic field stays to the end of the
  run: there the board has to rest with the field on, a longer run has 4 and 16 times the whole time of the field, and
  `energy` is only that of the run. The program compares three equal
  parts of the time after the disturbance: a change below 0.1 % of the way to the limit from one to the next is none. The mean
  for `shift` goes from the start of the disturbance to `tail` after it, in a longer run to its end.
  A board that still moves on without the disturbance had not started when the test began: a WARNING names the signal and
  `settle`.
- **Time steps.** While a pulse lasts a step is at most a small part of its front (surge 0.1 us, ring wave 0.04 us, ESD 0.035 ns),
  whatever `settle` and `tail` are. `max_step` makes the steps of the whole run smaller.
- **Resonances between two test frequencies.** A test with a tone goes from one frequency to the next, and a resonance of the
  board can lie between them. So before the runs a small-signal analysis goes from the disturbance to every judged signal on a fine
  grid. Where the path has a peak at least 1 % above its values at the test frequencies on both sides, the peak becomes a test
  frequency too. The result calls it "our own": a laboratory that keeps to the steps of the standard does not
  stop there. The analysis takes the board at its operating point, at every `[condition]`: a resonance that is there only while
  the board switches, or only at the full level, is not found. Where it is not possible, a note says that only the listed frequencies
  were looked at. A product (a power) can be largest where neither its voltage nor its current is: a note says so.
- **Sampled inputs.** An ADC sees a tone near a multiple of its sampling rate as a slow error that no averaging removes, and
  the mean of the pin does not show it. With `sample` in a `[pass.NAME]`, `shift` is how far a reading can be off:
  ```toml
  [pass.reading]
  signal = "V(adc)"
  sample = { rate = "1meg", average = 16, bits = 12, range = 3.3 }
  shift = "4 lsb"               # or "3m" in volts; bits and range are for lsb only
  ```
  `rate` is how often this one pin is sampled: with 8 channels in turn an eighth of the rate of the ADC, for a delta-sigma
  converter its modulator clock. `average` (default 1) is the number of samples in a reading, or the ratio of a decimation filter.
  The row says what the frequency is to the ADC: `counts as 3 x 1 MHz, 16 samples averaged, 291 LSB (allowed 4), reading error 234 mV`.
  - A test frequency within 1 % of a multiple counts as on it, because the steps of a laboratory can meet it. **From about
    50 times the rate on every frequency counts as a multiple**, and averaging helps nowhere. Multiples that a coarse list
    of `freq` jumps over are tested too, each at least 1.25 times the one before; `--list` shows them. One single frequency gets none.
  - No sampling is simulated: the lines of the settled signal that averaging keeps are added up, as if they all met at their
    worst. The result is never too good. Away from a multiple a FAIL can be too strict, mostly by up to a factor of 2: a
    larger `average` (if the ADC has it) shows whether averaging decides, a run of your own at that frequency, with a sample-and-hold,
    the exact error.
  - The ripple of the board itself is in the number; from a quarter of it on the row says how much. With the mains as the clock
    of the board averaging is not counted, and the row says so.
  - Pulses (burst, surge, ESD, dips) are NOT RUN with such a criterion: whether a sample hits a pulse is chance. Name the criteria of
    those tests in `pass = [...]`. One hit moves a reading of N samples by the height of the pulse divided by N.
  - A logic input that is read by a clock needs no `sample`: `min` and `max` already are its worst case.
  - Not included: jitter, the kick of the sampling capacitor (unless it is in the deck), averaging later in software, and a
    resonance of the board at half the rate only.
- **Empty lists** that choose something (`ports`, `pass`, `waves`, `phases`, `levels`) are an error of the plan; leave the key
  out for the default.
- **`cable`** of a port is one table for `radiated-emission`, `disturbance-power` and `radiated-rf`:
  `cable = { length = 1, board = 0.16 }` in m. `board` is the length of the board behind the connector. Both decide the result
  of the radiated tests, so they have no default there; `disturbance-power` does not need them. `height` (0.8) and `radius` (1 mm)
  have the same default in all three tests, and the notes say when it was used. Also `end` = `"open"` (default), `"ground"` or the
  ohms to the ground plane, `drop`, `pair` (100 ohm: a wire with the return) and `screen = true`.
- **Tones** (`conducted-rf`, `radiated-rf`, `common-mode`, `differential-mode`) are judged in the settled state while the tone
  is there. `freq` is a list or `{ from = "150k", to = "80meg", step = "1%" }`; without it all frequencies of the
  standard run. The run is a `.hb` where that takes the board, else a `.tran ... steady`; `--list` says which one,
  why, and what a run costs, and `method = "hb"` or `"tran"` sets it. A board with a switch, logic or a source that
  repeats at a rate of its own (a clock, the pulses of a converter) needs `.tran`:
  name a few frequencies and its `clock = "500k"`, then the test frequencies move to parts of it (without `freq` the
  test is NOT RUN, it would take days). `[port.NAME] cdn = "cdn_af2"` names the network of a signal cable; supply
  ports take `cdn_mN`. `[pass]` with `after` is not possible: a tone has no afterwards.
  - **Two ways.** The worst case of every port runs again in the other way and with the real modulation. The
    result is in the notes; more than 5 % apart is a WARNING with both numbers. When the board passes by the first way and
    breaks a limit by the second, the lower levels run in the second way too, down to the needed one: "passes to" is the highest
    level that holds in both, and when that is below the needed level the test is INCOMPLETE. Variants and the other cases have no second run. A `.hb` that warns is repeated
    with more harmonics (63, 255) until the criteria read the same within 2 %, then by `.tran`; on a large
    board only as far as a fixed amount of work reaches, else by `.tran` at once. A warning about a
    signal that no criterion reads becomes a note. `at` in the report says which way gave the value. What is still in doubt is INCOMPLETE.
  - **Settled** is what the criteria read, not the test's own network: its chokes can take far longer
    than the board. A `.tran` ends by itself when every node is steady. One that goes to its end counts when what the
    criterion's signal can still move does not carry it over a limit, from either side. The report gives that distance with
    the value: `.tran over 400 periods, it can still move by up to 12 mV`. It comes from the values of every period: how
    far they moved, how that slows down and how much they scatter; what does not clearly slow down goes on for 100 times
    the run. If the rest could turn the verdict, the test is INCOMPLETE. The reason then has the best value so far, which
    is no pass.
  - **A voltage that is no criterion's signal** can switch something later, an enable pin that charges slowly for example. When
    one clearly drifts and within 10 times the run could move by more than 10 % of its value and 1 % of the largest voltage of
    the board, a PASS becomes INCOMPLETE and the reason names it. A FAIL stays. **The limit of this rule:** a voltage that has moved by
    less than about 1 % of its value does not block a PASS, a little over 2 % when it grows very fast, though it can switch something
    later. When it could do so within 100 times the run, or its growth can be seen at all, the row of the PASS names it:
    `but run 5: V(en) of the board drifts: moved by 0.3 % of its value so far, could move on by up to 30 % if it is up to 100 times slower than the run; budget = 4 shows it`
    (`later` in `--json`). Such a PASS holds for the time that was simulated: run it longer.
    A voltage that jumps only in the last few periods of the run and scatters at the same time can be missed, without any line; a longer
    run (`budget`) shows it. Below that a note names the voltage.
  - **A longer run**: every `.tran` with a tone ends after a fixed amount of work (time steps times unknowns), but not before 100 periods
    of the tone. `budget = 4` in the test runs it 4 times as long; `tail` gives its longest time instead, with no limit on the work. A
    slow part, a rectifier that charges for about as long as the run or longer, needs it unless its limit is far away.
  - **What a run does not show**: a part of the board that needs over 100 times as long; a drift that adds up to less than
    about 1.5 times the jitter from period to period (over 100 periods; 0.4 times over 2000); a slow part behind a fast one
    that fades the other way (the distance is then up to 1.2 times too small). A longer run shows all three.
  - **Modulation.** The run holds the peak of the 80 % AM, 1.8 times the level; `modulation = "none"` leaves it out.
    The 1 kHz needs a tone above 1 kHz. Up to 30 kHz there is no second run with the real modulation.
  - **Time outside** a limit is its share of the time `dwell` (default 0.5 s) at one frequency.
- **`radiated-rf`** needs the wiring in the port; without it, it is NOT RUN. The report names the error and
  what is not included (loops on the board, resonances of an enclosure).
  - `cable = { length = 1, board = 0.16 }` (m; `board`: the length of the board behind the connector): board and
    cable are the antenna, 30 MHz to 1 GHz, geometry error about 7 dB. The other keys are above.
    The field comes from its worst direction. The current splits evenly over the wires and the return; a screen
    takes all of it, and what it lets through is not included.
  - `line = { length = 0.1, height = 1e-3, width = 1e-3 }` (or `radius`): one wire or trace over the return, as long as
    it is lower than 1/10 of the wavelength. `waves = [{ azimuth = 90, elevation = 45, pol = "h" }]` replaces the four
    directions that run by default; azimuth 0 comes from the far end.
- **ESD, surge, burst** use one discharge, one surge, one burst per run; the pauses are not simulated.

A plan may name kinds that are not available yet; they are reported as NOT RUN.

**Keys**

| Table | Keys |
|---|---|
| top | `deck`; `preset` and `leave_out` (below); `settle`: time before the disturbance (default: the stop time of the deck's `.tran`); `max_step`; `max_steps`: accepted steps plus Newton iterations of one run; `time_limit`: seconds one run may take |
| `[board]` | `plane` = `"direct"` or `{ C = "100p" }`, `strays` = `{ NODE = "2p" }`; or, when node 0 of the deck is the ground plane, `ground` = the node of the board's own ground |
| `[port.NAME]` | `wires`, `return` (a node, or `"plane"`), `outside` (`[]`: none), `kind` = `supply` (default), `signal` or `telecom`, `mains` (Hz), `cdn` (network of the cable for RF tests), `cable` (radiated tests and `disturbance-power`), `line` (for `radiated-rf`) |
| `[pass.NAME]` | `signal`: voltages and currents with `+ - * /`, `abs`, `min`, `max`; then `min`, `max` with `outside_for` (sum of the time outside, default 0) or `after` (outside is allowed until this long after the disturbance), `shift` (change of the mean against the run without disturbance; with `after` from then on), `peak` (largest magnitude), `energy` (J, for a signal in watts); `sample` makes `shift` the error of an ADC, see *Sampled inputs* |
| `[test.NAME]` | `type` (default: the name), `ports` (default: all), `levels` or `level = 3` (of the standard), `needed` (default: the highest level), `find` = `"lowest"` or `"each"`, `polarity` = `"+"`, `"-"` or `"both"`, `phases` (degrees, see "Phases"), `pass` (default: all), `tail`: time after the disturbance (default: `settle`) |
| `[variant.NAME]` | new values (`C1 = "100n"`), other models (`D1 = { model = "BAT54", file = "bat54.lib" }`), `add` and `remove`: lists of cards and of parts |
| `[condition]` | lists of values: every run at every combination, as in 5.11 |

**Report** (`converter.toml`, some lines left out)

```
converter.toml: 1 of 1 tests FAILED

port  test         criterion  word  passes to  fails from  needed  margin       at
dcin  burst        enable     FAIL  -          500 V       2000 V  <= -12.0 dB  100 kHz, polarity -, 100.124 us, outside for 707.506 ns (allowed 5 ns), run 3
dcin  burst        output     PASS  2000 V     -           2000 V  >= +0.0 dB   100 kHz, polarity -, shift 221.495 mV (allowed 500 mV), run 5
dcin  burst + cap  enable     PASS  2000 V     -           2000 V  >= +0.0 dB   100 kHz, polarity +, outside for 0 s (allowed 5 ns), run 8
```

Emission tests have a table of their own, with a reading and its limit (`buck_input.toml`):

```
port  test           quantity    word  reading    limit      margin    at
dcin  supply         average     FAIL  86.4 dBuV  47.9 dBuV  -38.6 dB  line 0, 399.75 kHz, common mode 44.9 dBuV, differential mode 86.3 dBuV, run 0
dcin  supply + coil  average     PASS  44.7 dBuV  47.9 dBuV  +3.2 dB   line vin, 399.75 kHz, common mode 41.5 dBuV, differential mode 34.3 dBuV, run 1
```

- **Long plans.** From 10 s on a line on stderr says every 10 s which run it is at. A run over `max_steps` or
  `time_limit` ends, and what needed it is INCOMPLETE. `max_steps` gives the same report on every machine,
  `time_limit` depends on how fast the machine is and on what else runs there. A reason that several criteria share
  stands once below the table.
- **Words.** FAIL: a criterion is broken at a level up to `needed`. INCOMPLETE: a run that was needed gave no
  result, so nobody knows. NOT RUN: left out or not available yet. ESTIMATE: a kind of test that can
  only estimate; it says "over" or "under the limit by x dB", never PASS or FAIL.
- **Margin** against `needed`. `<=`: it fails there and the next good level is more than 5 % lower, so the
  true margin is this or worse. `find = "lowest"` closes the gap down to 5 % for the criterion that fails first;
  the others keep the gap between the levels at which all their cases ran. `find = "each"` closes it for every
  criterion, with a search for each. `>=`: nothing failed. When a level below the failing one gave no result, the
  row says so: the lowest failing level may be lower than the one shown.
- **Variants in dB.** With a variant the report of an emission test has a table "Variant minus base": the highest
  reading of each range (1, 2, 5 per decade) without and with the change, and the difference. It shows the ranges
  where one of the two is less than 20 dB below its limit, each with the frequency of its highest reading: a harmonic
  right at a border shows in both ranges. `--json` has all of them (`changes`). "within 0.9 dB":
  that much the time step and what had not settled can add to the difference.
- **The board without a disturbance** has to meet every criterion, else nothing else runs.
- **The analysis** of your deck is not used: a test has a `.tran` of its own. From yours it takes the stop time
  (as `settle`), the largest step, `startup` and `uic`. `steady` is not used, and a notice says so.
- **What it does not say.** A result holds for the circuit as modelled. Coupling that is not in the deck
  (cables, traces, the housing) is not in the result, and no part is damaged in a simulation: compare the
  peak currents and energies in the report with the data sheets (R, C, L, D and subcircuits with two pins
  at the port, with a variant also those it adds). It does not replace the laboratory.
- **A peak near its limit is looked at twice.** A narrow peak can read too low at the default accuracy: in 2889 readings of our test boards
  about 5 % were off by more than 3 %, single ones by far more. So a pulse run whose `peak` is between 0.5 and 1.1 times its limit runs once more
  with `reltol = 1e-5`, in an ESD or a burst also with a largest step (100 ns, 2.5 us), and that peak counts. The same goes for `min` and `max` without `outside_for` or `after`; there the way from
  the undisturbed board to the limit counts. The row says so: "run again finer as run 41: 1.62 A before". A PASS can become a FAIL by it, and a FAIL a PASS.
  The finer run may take 10 times the steps of the first one. When it does not get to its end, the first reading stays and the row says "not checked
  finer"; a peak within 10 % of its limit is INCOMPLETE then. In an ESD the voltage right at the port rings within 0.1 ns: a value printed without a
  finer run can be up to 9 % off there, with one it was within 0.4 % on 48 boards. That run takes long when the deck settles for long: 0.1 s with 1 ms, 2 to
  5 s with 100 ms.
- **What stays open with peaks.** The peak currents of the parts under the table are those of the first run. A peak that the first run
  misses altogether is not found: a converter with 105 A in the first run really had 1300 A for some nanoseconds. And a few peaks (1.4 % of our
  readings, for example in a clamp diode) change with every accuracy. If such a part matters, repeat the test with `.options reltol=1e-5` in the deck.

**Presets.** `preset = "61000-6-1"` at the top of the plan (or a list of several) stands for the tests a
product standard asks for. There are `61000-6-1` and `61000-6-2` (immunity: homes, industry), `61000-6-3`
(emission, homes), `cispr35`, `cispr14-2`, `61326-1` and `301489-1`; `--tests` lists them. A supply port with
`mains` counts as AC, one without as DC.

- Tests that a level alone describes are added to the plan with a quarter, half and all of that level: burst
  and conducted RF. Their name is the preset, the kind and the port (`61000-6-1 burst-dc`). The burst of `cispr35`,
  `cispr14-2` and `301489-1` has 5 kHz, as these standards ask; the others leave 5 or 100 kHz open and get 100 kHz.
- Everything else is listed as left out, with what the standard asks for: where an ESD goes or how a surge is
  coupled is your decision. Write it as a `[test.NAME]`. Your own test of a kind always replaces the one of the
  preset. The row counts as left out, and the report says why, when your test looks at less: a lower level, a burst with
  another rate, fewer than 75 pulses or one polarity, conducted RF without the whole range from 150 kHz to 80 MHz in
  steps of 1 % or without modulation, a magnetic field without 50 or 60 Hz (on a port with `mains`: without that one).
- **A plan with something left out does not pass** (INCOMPLETE, exit code 8). `leave_out = ["surge"]` takes a
  kind of test out on purpose; it stays in the list and does not count. The same goes for ports the plan does
  not have and for rows your own test may or may not cover (one `dips` test, four asked for). The first line of
  the report gives their number: "3 of the preset not judged".
- The criterion letter (A, B, C) is in the notes of the test. The program applies your `[pass.NAME]` as written.
- The lists are compared with the editions that `--tests` names. What a list does not cover is in the notices of the
  report. Two DC levels of `61000-6-2` (burst, surge to ground) are not built in: take them from the standard and write
  the test yourself, until then they stay left out. `61326-1` is the table for industrial locations; basic and controlled environments ask for less.
  `61000-6-3`: a DC port counts when its cable is longer than 3 m; from 3 to 30 m the range starts at 60 / length MHz.

**Speed.** `--jobs N` does N runs at the same time, whatever test they belong to; `--jobs-mem` limits their
memory together. The report, the journal and the page are the same bytes for every N.

**Emission.** The board runs once, without a level. The type `conducted-emission` puts the network of the
limits into the lines of the port and reads it with the receiver of 5.6:

```toml
[test.supply]
type = "conducted-emission"
limits = "cispr32b"             # the names of `fastspice emi --limits`
period = "2.5u"                 # after this time the disturbance repeats: one switching period
```

- **`limits`** decide the set-up: a V-network 50 uH in every line and the return, a delta network, an asymmetric network
  (`category` = 3, 5 or 6 of the cable), a current probe, a voltage probe or a CDNE.
- **Below 150 kHz**, `limits = "iec61000-6-3"` starts at 9 kHz (AC mains, quasi-peak with 200 Hz, 120.5 to 110 dBuV up to
  50 kHz, 104 to 80 up to 150 kHz). IEC 61000-6-3:2026 is for products in homes **without an emission standard of their
  own**; CISPR 32, CISPR 11 and most of CISPR 14-1 start at 150 kHz, and a report on a mains port reminds you of it.
  `iec61000-6-3-drives` is for uninterruptible supplies and speed-controlled drives (110 to 82.5 dBuV from 50 kHz on); the
  standard wants that written in the test report and in the manual. The values are from the first print (2026-04); the
  corrected print of 2026-11 has not been compared.
- **Your own limits**: a file, or the same rows in the plan as a list. A name with a dot is a file, found from the folder
  of the plan. The numbers here are invented, not those of a standard:

  ```text
  unit dBuV                     # or dBuA, dBpW, dBuV/m
  with lisn                     # dBuV only: lisn, delta, aan, probe or cdne
  quasi-peak 150k 500k 71 61    # from, to, level there and there: straight over log f
  quasi-peak 500k 30meg 58      # one level; two rows that meet make a step
  peak 150k 30meg 80
  ```

  `limits = "mine.lim"`, or `limits = ["unit dBuV", "with lisn", "average 150k 30meg 50"]`, and
  `fastspice emi run.raw "V(rx)" --limits mine.lim` (which needs no `with`). dBuA goes with the current probe, dBpW with
  `disturbance-power`, dBuV/m with `radiated-emission` and a row `distance 3` (m), and is used at that distance only.
  - What no row covers has no limit; holes between rows are in the notes. A row below 9 kHz or above 1 GHz is INCOMPLETE there.
  - The receiver has the bandwidths of CISPR 16-1-1: a standard with other ones (vehicles, military) is not covered by its
    limits alone.
  - `--explain`, `--filter` and `--check-parts` refuse limits with `peak` rows.
- **`period`**: without it the period is taken from the currents of the port. A port with `mains = 50` reads whole
  mains periods and needs `earth`: the node of the protective earth, or `"none"`.
  Give the time after which **everything** on the board repeats. A line of a second clock that is no multiple of
  1 / `period` is a FAIL when it is steady and over the average limit; when the window only allows an average over the
  limit, the row is INCOMPLETE. Without `period`, a slow change inside the window that could bring the average over the
  limit is INCOMPLETE too, or a remark in the row when only a very slow beat could (5.6, "Two lines very close together").
- **`every`**: what happens in the run comes only once in this time, longer than the run (a burst, a load step and its way
  back): `every = "100m"` with `length = "3m"`. The last `length` seconds of the run are read, so the event has to begin a
  little later than `settle`. Rules and limits as for `--every` in 5.6; `period` then only marks readings that are no harmonic
  of it. Not for a port with `mains` yet, and not together with `--explain`.
- **`to`** leaves out what lies above a frequency, which allows larger time steps; `length` is the time that is read
  (default: what the receiver needs), `rows` the number of readings in the report (6).
- **Settled**: the run is read only where the currents of the port repeat. A slow drift that is left makes the
  readings uncertain, and a margin smaller than that is INCOMPLETE. The coils of the network ring with the input
  capacitors of the board for milliseconds when the converter starts from zero current: give a longer `settle`, or let
  the run start with the mean current, as in `buck_input.cir`.
- **Time step**: up to 30 MHz the run needs steps of 4 ns, which the test sets. A reading is a little too low near the
  end of the range, at most by the number in "may read too low by"; a margin smaller than that is INCOMPLETE. The same goes
  for a range that the length or the step of the run does not resolve, with the value that is needed. A reading marked "no harmonic of 400 kHz"
  does not belong to the period: when nothing on the board has that frequency, the edges are too steep for the step; make
  `max_step` smaller.
- **Weak lines** are nearly as exact as strong ones: on a buck and a flyback converter, with and without a filter, every line
  down to 40 dB below the limit was within 0.4 dB of a run with tight tolerances. A line below 0 dBuV can be wrong by more;
  if you want to know it, put `.options reltol=1e-4` into the deck.
- **Narrow spikes** need their full area. The emission tests, harmonics and flicker therefore read the values as they were solved,
  without the output smoothing of an ordinary run (section 5.6). The `.raw` of `--run K` of such a test holds the same
  values, and `fastspice emi` reads the same level from it.
- **A diode with recovery (`TT`) that is switched off hard, with neither a snubber nor the capacitance of the parts in the
  deck, has no reliable level**, with `method=gear` neither: the spike (120 V on the 24 V rail of our test board) comes out
  different in every period. Put in the snubber or the capacitances.
- With two lines the report splits a reading into common and differential mode; `--html` draws the spectrum with its limits.

**Where a peak comes from.** `--explain PORT@FREQ` takes one reading of a `conducted-emission` test apart; without `@FREQ`
the one with the smallest margin. **There is no answer for noise behind a mains rectifier, or for noise that goes through
another diode that conducts for a part of the time**, nor where the receiver takes in several lines of the spectrum at once: the
sources would get the wrong names, so the command says why and stops there. A diode or transistor against wrong polarity in
the supply line is no such case. When a port has tests of both kinds, emission and immunity, `--only TEST` says which one is meant.

```
fastspice emc board.toml --explain dcin@500k
```

It prints the sources with their share of the reading, what the reading does without each of them, the mode, and the way
over the parts to the receiver. "Held back by" names parts without which the source would be at least 10 dB stronger. Then
the test runs again with one part 10 % larger at a time, up to 12 parts; the number of runs and the time are printed first.
`--parts C1,Lf` runs these, `--parts "stray sw"` a capacitance of `strays`, `--parts none` none. `--json` has the same as data,
`--html FILE` as a page.

- **How.** The run is repeated with the currents of all parts that are not linear. Of a switch or a diode the end that moves
  more counts as a voltage source ("node sw"), the other end as a current source ("current of S1"), each with what was
  recorded. The rest of the board is linear, so the shares add up to 100 %. A share below 0 cancels a part of the others.
  Parts inside a `.subckt` are one source, "inside X1".
- **What in time.** When one thing stands out, "in time:" names it: the ringing after an edge, with its frequency and the
  time until a third (1/e) is left; one edge that makes at least 80 % of the line, with what rings after it; or the switching
  itself, where shorter fast edges would not raise the line (it does not say that slower ones would not lower it). A ramp longer than 5 % of the period
  is not looked at here: made as fast as the others, it can raise the line. Times count from
  the start of the period, and periods from 0 s of the run. The direction of a current is that of `I(..)` as plotted, so the
  current of a switch can fall at turn-on. "Without it" is calculated from the curves, and the figure, which is in `--json`,
  can be 10 dB too large or more: damp the ringing and run the test again to know. The frequency is that of the run: with 13
  time steps per period of the ringing it was 2 % below that of the circuit; a smaller `max_step` brings it closer. With two edges or ringings alike, or a
  curve that does not repeat, there is no such line. A converter drawn as a behavioural current source (`B1 in 0 I=..`) counts
  as the voltage of its node: a ringing in its current is not named, and a capacitor right at that node is missing under
  "held back by". Draw it as an independent source `I` instead. Conducted limits of CISPR 32 end at 30 MHz, so a faster ringing shows up
  only with limits that go further, as in CISPR 25.
- **It checks itself.** The sources have to add up to the reading within 1 dB, else there is no answer but the reason, and
  the exit code is 8.
- **Several lines at once** are in the receiver on mains ports, and when the switching frequency is below its bandwidth: 9 kHz up
  to 30 MHz, 120 kHz above. There and for noise through a diode `--parts` with a list still runs the test again.
- The change of a part is measured, not calculated. A rerun without a reading says why. The runs are not in the journal.

**Why an immunity test fails.** `--explain PORT` at a port with a pulse or radio-frequency test takes the lowest level that
fails and says which part reacts first, over which parts the disturbance gets there, and what other part values do. **It is made
for clamps, regulators, sensors, logic inputs and interfaces. In the control loop of a converter most parts switch all the time;
they are not judged, and often there is no answer.** `PORT@LEVEL` or `PORT@FREQ` takes another run that fails.

```
$ fastspice emc board.toml --explain dcin
burst/dcin/100 kHz at 2000 V, 100 kHz, polarity -: output fails, V(out) falls to 11.43 V (limit 11.7 V), 1.002 us after the start
Bc reacts first
reacts first  Bc at 21.79 ns: its output goes from 5 V to 0 V
              held back: V(out) 11.95 V, passes
follows       S1 at 98.62 ns: the current into it at vin goes from 598.4 mA to 11.15 mA
              held back: V(out) 11.95 V, passes
also reacts   D7 at 935 ps: the current into it at v5 goes from 0 A to -401 mA
              held back: V(out) 11.51 V, still fails
not judged: none
judged: D7, Bc, S1
way           outside > stray en 401.3 mA > en > D7 401 mA > v5 > B5 401 mA > ground
              without stray en: V(out) 11.95 V, passes
part x 2, run again:
  stray en    V(out) 11.26 V, fails
  Cen         V(out) 11.18 V, fails
  R3          the board fails without the disturbance
  R4          V(out) 11.23 V, fails
holds for the circuit as modelled
```

- **Held back** means: the part answers the disturbance in proportion, as it does to a very small one, and does not switch,
  clamp or saturate. Its supply current and its bias stay. The test runs again with every part held back alone. A part that is
  needed for the failure, and that still reacts when the others are held back, reacts first; the times in the list do not
  decide that. "Protects": without it the reading is worse.
- **Several parts**: "have to react, one is not enough" (hold one of them, and the test passes), or "each alone is enough"
  (all of them need a remedy). "No part has to react": the voltage gets there through linear parts only; the way says how.
- **No name without proof.** Each run is done with two sizes of the small disturbance, which have to agree. If they do not, or
  if a part that is not judged may be the reason, the answer is "not found" with the reason, and the exit code is 8.
- **Not judged** are parts that switch or oscillate without the disturbance, `.machine` and Verilog-A parts, and parts whose
  current another part reads. They are listed by name. A `.subckt` with a part that is not linear counts as one part.
- **The way** is the current that the disturbance adds, at the moment when most of it enters the node in question; it follows
  the largest share only. "Not found" there means that this current comes from a capacitor or a coil of the board itself. The last part
  before the node is then taken out, and the test runs again.
- **Part x 2** runs the test with twice the value, for up to 6 parts on the way, or for those of `--parts` (none: `--parts none`).
  (For an emission peak it is 10 % more: there small steps count.)
- For radio frequency the times are left out, and the runs use `.tran ... steady`, also when the test itself uses `.hb`. When the
  board settles slowly, these runs can end before the last few per cent of the way: a line "beside the board at rest" then has their
  own reading, and one that is too close to its limit to tell is "undecided". Dips are not
  explained, and the browser version cannot do it.
- The answer holds for the circuit as modelled: a chip without a model of its inputs cannot react, and no part breaks.

**A filter for a port.** `--filter PORT` works out one EMI filter for a DC port from the `conducted-emission` test, writes the
deck with it and runs the test again:

```
fastspice emc buck.toml --filter dcin                  # docs/examples/emc
fastspice emc buck.toml --filter dcin --html buck.html # with the spectrum before and after
```

```toml
[filter.dcin]                       # optional, and so is every key
margin = 6                          # dB below the limit
y = { max = "2.2n", to = "plane" }  # Y capacitor of each line, to the plane or to a node; without it there is none
vin_min = 18                        # lowest supply voltage, for the stability of the converter
l_max = "100u"                      # largest coil; also x_max
```

- **Only the run of the whole circuit gives the verdict.** The calculated margin beside it says how well the two agree. When
  the run misses the margin, the need goes up at that frequency. When it has not come to rest, as larger parts take longer,
  the same filter runs again with three times the `settle`. There are at most three runs, and every one is shown.
- **How.** The run gives voltage and current of the port at every harmonic, and the linear network of the board its impedance.
  A design for a source of 50 ohm instead failed by 18 to 25 dB on three converters. The filter has an X capacitor, a
  common-mode choke and a coil, all E6 values, and a damping branch. When one stage is not enough it says why, and two equal
  stages follow; they share the `y` you allow.
- **Stability.** A converter takes more current when its voltage falls, and swings with a filter whose impedance comes close to
  its input resistance. The filter stays at half of that or less. This is calculated: **the run with the V-network does not show
  it**, because the network damps too. A 19.6 W converter at 24 V passed the emission test with its filter also without the
  damping branch, but on the supply alone the voltage then swung up without end, and with the branch it stayed at rest. To see
  it, run `buck.filter.cir` with a `.tran`; the model must take constant power, a fixed current source cannot swing. The
  capacitor at the input counts, also behind a diode against wrong polarity (anode at the wire); when the board shows none, the
  report says `STABILITY NOT KNOWN`. A converter with a very small input resistance swings with the 50 uH of the V-network
  itself: then there is no reading, and the message says so.
- **Written:** `buck.filter.cir` with the filter as a `.subckt`, and `buck.filter.toml`. The next `--filter` writes over them, so
  keep a copy when you put in values of your own. Your deck stays as it is, and so does a file with one of these names that is
  not from `--filter`. The `[measured.NAME]` tables are left out, as they were measured without the filter. The other tests, as
  surge or burst, did not run with the filter; `fastspice emc buck.filter.toml` does that.
- **Not in the result:** coils that lose their value with current, and the layout. The parts have typical stray values.
- **No filter** for mains ports (a bridge that conducts for a part of the time has no fixed impedance) and where two stages are
  not enough: then the mode, the missing dB and the frequency are named.

**Parts that are too ideal.** When `--check-parts` finds nothing, that is no proof that the deck is complete: it does not know
the length of supply and ground wires, it does not look at the capacitance and recovery of diodes and switches or into a
`.subckt`, and it does not see two missing values that matter only together. What it does look at, for every
`conducted-emission` test of the plan (`--port NAME`: of one port):

```
fastspice emc board.toml --check-parts
```

- a capacitor without series inductance (`Lser`, or a coil up to 100 nH of its own in the deck),
- a coil from 1 uH without winding capacitance (`Cpar`, or a capacitor across it),
- a node without a capacitance to the ground plane (`strays`).

Each gets a typical value, alone and never together with another one: a part the high value of the table, a node the low
one. It is named when a range of the spectrum then reads at least 3 dB worse and is less than 10 dB below its limit. At most five are named, the worst first, each with a real run for a low and
a high value: the readings and margins in the table are measured. "This PASS hangs on it" means that one of these runs breaks a limit.

| Missing | Typical values | From |
|---|---|---|
| inductance of a capacitor up to 22 uF | 1 / 3 nH | AVX, 0603 to 1206; high: with 2 mm of trace |
| of a larger one | 10 / 30 nH | Cornell Dubilier, electrolytic with radial leads |
| capacitance of a coil | 5 / 10 pF | Bourns SRR1260, 10 to 100 uH; outside of that rough |
| of a choke from 1 mH | 20 / 100 pF | TI SLYP762, Fairchild Power Seminar |
| of a node to the plane | 0.5 / 16 pF | 1 cm2 of copper; a TO-220 on an insulated heat sink |

The result of the plan stays as it is, and the runs are not in the journal. Put the values of your board into the deck or into
`strays` and run the plan again. The way of a disturbance is calculated as in `--explain`, so the same boards get no answer
(exit code 8): several lines of the spectrum in the receiver at once, as on mains ports, a test with the key `every`, or a sum
that misses the reading by more than 1 dB. The number of runs and the time are printed first, and each result as soon as it is there;
`--jobs N` does several at once. A plan without any `strays` has a line about this check under "Hints"; it does not count for the result.

**ESD: put the nanohenries in.** `--check-parts` looks at emission tests only and does not do this for you. When the peak of an
`esd` test counts, give the capacitors their `Lser` and the clamp diodes the inductance of their leads (a coil in series, 1 nH per
mm of trace). `usb_device.toml` with an ESD test of 4 kV (`cable_L = "1u"`) added: the supply behind C1 jumps by 0.15 V when C1 is
ideal, by 25 V with 1 nH and by 84 V with 3 nH. A limit with `shift`, or with an `outside_for` of some 10 ns, does not see so
short a spike; `peak` does.

**A measurement beside the simulation.** `--measured scan.csv`, or a table in the plan, puts a trace or a list of peaks from
the laboratory beside the spectrum of a `conducted-emission`, `radiated-emission` or `disturbance-power` test:

```toml
[measured.bench]
file = "scan.csv"
# only with several emission tests or lines:   test = "supply"   port = "dcin"   line = "vin"
# only when the file does not say it:          unit = "dBuV"   detector = "peak"   frequency = "MHz"
#   decimal = ","   column = "3" (number or title)   trace = 2   impedance = 50   clock = "402k"
# add = 10                                     dB to add to every level
```

The report has the largest differences and the median of every range, `--json` every line, `--html` both curves. **The verdict stays
that of the simulation**, also when the measurement passes. With conditions, the run with the smallest margin
counts; it is simulated once more for the comparison.

- **Files.** Any text table with a frequency and a level column: comma, semicolon, tab or blanks, decimal point or comma, Hz to GHz, with
  other lines around it. Tested with files written after the Rohde & Schwarz and Keysight manuals, not yet with a file from an
  instrument. The report says how the file was understood; what it does not say is asked for, not guessed. PDF and
  spreadsheet files are refused: export as CSV.
- **Factors.** The readings must already contain the factors of the cable and the network, or be corrected by the number in
  `add`. The same difference everywhere (above 6 dB) is pointed out, not corrected. Levels in dBm become dBuV only when the file or
  the plan gives the impedance.
- **Detector.** Peak is compared with peak, quasi-peak with quasi-peak, average with average; the limit beside a peak is that for
  quasi-peak.
- **Clock.** The converter on the bench does not run at exactly the frequency in the deck. Its clock is looked for within 3 %, and
  line 21 is compared with line 21. When the measurement does not show one clear
  clock (few or many foreign peaks, spread spectrum), the command asks for `clock`.
- **Noise.** In a trace, a line less than 6 dB above the level between the lines is marked "<": it is at most that high. A list of
  peaks does not show its noise.
- **Several lines at once** in the bandwidth (mains rectifiers, a clock below 27 kHz, above 30 MHz below 360 kHz), a test with
  `every`, or a trace with too wide steps: the highest levels of each third-octave are compared. A line at a border can then count in the next one.
- The table changes no run: the runs of the journal stay valid when it is added or changed (in a JSON plan they do not; use
  `--measured`).

**Values that nobody knows.** Strays and the inductance of a capacitor or a trace are in no data sheet. A table `[fit]` looks for 1 to 4 of
them, so that the spectrum of a `conducted-emission` test comes close to the measurement, and says which of them the
measurement really fixes:

```toml
[fit]
"stray sw" = ["0.05p", "5p"]     # a node of [board] strays: lowest and highest value
"C2(Lser)" = ["0.3n", "15n"]     # names as for --parts; also a .param
```

- **FIXED**: the value and its range. **ONLY A LIMIT**: "below 2n". **NOT FIXED**: every value fits as well when the others follow, so no number is
  given. A value may need another one to be fixed: two strays at the same node only show their sum.
- **Range.** Each value is moved away while the others are fitted again, until the rms of the differences is 1.5 dB worse than the best.
- **Check.** Every fourth third-octave is never used in the fit. When it does not get better by at least half as much as the rest, or
  when less than three quarters of all lines come within 2.5 dB, no value is given. The report then says where it fits worst; a
  part is probably missing in the deck (`--check-parts`, `--explain`).
- **How far to trust it.** In drawn cases with known values about 2 of 100 values called FIXED were outside their range, most of them
  with a part missing in the deck. In the worst kind, a coil missing in the supply wire of a board without a filter, it was 18 of 100: another value
  takes the place of the missing part, and the fit looks good. So the ranges hold only if the deck has every part that matters for these
  lines; the report and `--json` (`condition`) say so with the values. A board without a filter is refused more often, also with a complete
  deck, because small errors of its parts move sharp resonances. The cases were calculated, not measured on a board.
- **Needs** at least 6 lines above the noise for each value, and single lines of the clock (no third-octaves). In a list of peaks
  leave out what is only noise: the program cannot see that there. Each value needs about
  30 whole runs, at most 100; number and time are printed first, `--jobs N` does the first ones side by side. The runs are not in the journal, so take
  the table out when you are done.
- The deck and the verdict stay as they are. The report prints the FIXED values as lines to copy into the plan.

**Touch current** is what flows through a person who touches the housing or the output of equipment at the mains.
`touch-current` puts the measuring networks of IEC 60990:2016 there:

```toml
[pass.hand]
touch = "perception"            # the network: also "let-go" or "unweighted"
peak = "..."                    # A, and/or rms: your limit, from the standard of the product

[test.touch]
type = "touch-current"
voltage = 230                   # rated voltage, V rms; for a range both ends: [100, 240]
tolerance = [...]               # %, from the same standard; 0 for none
neutral = "n"                   # which wire of the port
earth = "0"                     # the node of the board at the protective earth, or "none"
at = ["0", "out", ["out", "0"]] # what can be touched; a pair: one hand on each
```

- **The limit is yours.** IEC 60990 has the networks, not the limits. IEC 62368-1, IEC 60335-1, IEC 60730-1 and IEC 61558-1 set limits
  for these networks, and say which one, peak or rms, and how far the mains is off. IEC 61010-1 has networks of its own; the one for wet
  locations is another circuit. Patient currents of medical equipment (IEC 60601-1) are not covered.
- **Runs.** Every part in `at`, both polarities, and with an earth three states: all closed, earth open, neutral open. The last two are fault
  conditions, for which a product standard can have a limit of its own. The report has the worst case of every limit; the journal beside the plan has all of them.
- **The mains** is a source of the test: the parts in `outside` are cut off, and their impedance is not in the result. A supply that
  regulates can be worse at its lowest voltage: name that one too, for example with a negative `tolerance`. The notes list every voltage that was run.
- **Stray capacitance has to be in the deck.** Without the capacitance between the windings of the transformer the result is too LOW.
  Every report says so. `strays` of `[board]` go to the ground plane of the EMC tests and do not count here.
- **Reading.** The last three periods of the mains, in the settled state; a current that still changes is INCOMPLETE. The runs have `reltol = 1e-4`, or that of the deck when it is tighter. `peak` is
  the largest magnitude behind the network, and `rms` times 1.41 only for a sine. The weighted value is not the current itself: that one is `unweighted`.
- `[pass.NAME]` with `touch` is for this test only, and this test reads no other `[pass.NAME]`. One phase with a neutral at earth: three phases,
  a supply without earth (IT) and DC are not covered, nor is the current in the protective conductor.

**Harmonics** need a port with `mains` and a supply without impedance of its own (a plain sine source). The settled
mains periods of the run stand for the measuring time of the standard, so a load that changes is not covered. Up to
75 W (lighting: 5 W) there are no limits, and the test passes and says so.

**The radiated estimate** never passes or fails: it says how far a reading is over or under the limit, and its error line
says 7 dB for the geometry alone. It needs a cable, a loop, or both:

```toml
[port.usb]
cable = { length = 1, board = 0.1, height = 0.8, radius = "1m" }    # m; also drop = 0.8, end = "ground"

[test.field]
type = "radiated-emission"
limits = "cispr32b-radiated"
distance = 3
loops = [{ part = "L1", area = 1e-4 }]    # m2; the current of L1 flows in this loop
```

- **Cable** (its table is above): what drives it is the voltage between the board and the ground plane. It comes from what your deck and
  `[board] strays` say: the capacitance of a switching node to its surroundings, or a voltage along the ground of the
  board. A board without such a path gets no estimate (INCOMPLETE), not a small one.
- **`distance`** counts from the edge of the set-up, board and cable together, as in the standard: the antenna goes around
  both on a circle and never comes closer to the end of a long cable.
- **`board`** is the length of the board behind the connector. The program takes the board as a wire of this length over
  the floor of the test site and does not use `[board] plane`. A wide board has more capacitance and radiates more: up
  to 7 dB for 10 x 10 cm and a cable of 1 m, below the first resonance of the cable.
- **Loops** end where they are longer than a third of the wavelength; the range above is listed as open.
- Not in it: other cables, heat sinks, slots, resonances of the board and of its housing, and anything above 1 GHz.
- **Your own curves**: the field over the current or voltage that makes it, from a field solver or from two scans of the
  laboratory. The reading of the run plus the curve is the estimate, again without a verdict:

  ```toml
  curves = [
    { name = "heat sink", per = "V(sw,0)", file = "heatsink.csv", unit = "V/m", excited = "1 V", accuracy = 4 },
    { name = "cable", per = "I(L2)", field = { file = "field.csv" }, current = { file = "probe.csv" } },
  ]
  ```

  - `per` is what drives the field in the run: `I(PART)` or `V(a,b)`.
  - **Field solver**: a table of frequency and field. Units: V/m, mV/m, uV/m, dBuV/m, dB(1/m), dB(ohm/m), or V for field times distance
    (`unit = "V"`). `excited` is what the solver drove at that place, "1 A" or "1 V"; both count as amplitude or both as rms. For a
    wave or a power into a port, `excited = { wave = "1 V" }` or `{ power = "1 W", field = "peak" }` (or `"rms"`) needs the
    reflection too: `s1p = "port.s1p"`.
  - **Two scans** of the same device with the same receiver, detector and steps: the field in dBuV/m and the current in dBuA. A frequency
    counts when both levels are 10 dB above the noise, so the noise costs less than 0.5 dB. `noise = "off.csv"` in `field` and in
    `current` is a scan with the device off; without it the levels around a peak stand for the noise. The other keys are those of
    `[measured.NAME]`.
  - A curve counts as the highest field over height, direction and polarisation of the antenna, over the reflecting floor, at the
    `distance` of the test. For a curve in free space give `add = 6`. A curve is never converted to another distance or cable.
  - Points more than 10 % apart in frequency are not joined: such a range is open, as is what lies beyond the ends.
  - With two curves or more there is also the largest possible sum: that of their readings, as if all phases were the worst.
  - The current in the run has to be that of the real set-up: the deck needs the impedance of the cable there. The `cable` of the port is
    not estimated in a test with curves; give it a test of its own.

**Flicker** cannot simulate two hours. One run shows every state of the load, which the deck switches itself; the plan says
where the states are in the run and in what order and for how long they follow each other:

```toml
[test.flicker]
nominal = 230                   # V rms, phase to neutral
states = { on = ["40m", "200m"], off = ["300m", "400m"] }    # from, to in seconds of the run
sequence = [["on", 2], ["off", 10]]    # s; again and again, or once with repeat = false
switching = "any"               # or "manual", "attended": more is allowed for dmax
```

A state starts where the load switches, so that an inrush current counts; at the end of its time the voltage has to stand still.
With `repeat = false` the voltage before the first state is the nominal one: switching on counts as a change. A voltage that never
stands still for a second has no steady value to count from; the time beyond 3.3 % is then the longest one below the highest voltage.

`--list` prints every run before anything starts, `--deck K` writes run K as a deck that LTspice reads too,
`--run K` repeats it with `.raw` and `.log`. `--html FILE` writes one page with the waveforms of the worst
cases, `--json` the format `fastspice-emc-1`. `--only TESTS` and `--port NAME` run a part of the plan. The
journal `PLAN.runs.jsonl` works as in 5.11: the same command goes on after an interruption, `--restart`
starts over.

**Tuning a board: `--tune`.** Change a part, run `fastspice emc PLAN.toml --tune`, look at the report, change again. It runs only
what the verdict rests on, so no `[variant]`, `[measured.NAME]` or `[fit]`, and puts all those cases into one order: the least margin of the last normal test first.
It **ends at the first FAIL**, exit code 7. The first line of the report says how far it got, and nothing is said about tests that are not
finished. Without a FAIL every case runs, so a PASS is that of the normal test, with the same numbers. The order comes from
`PLAN.runs.jsonl`, whatever the deck was then; without that file it is the order of the plan. It has no influence on a result, only on how
soon a FAIL is seen. `--tune` writes no journal and changes none. `--tune --run K` repeats run K with its waveforms. At the end one
normal test with `--restart` adds the variants and brings the journal, and so the order, up to date.

**Tolerances of the parts: `--boards N`.** A test with the values of the deck says nothing about the boards of a series. Write the tables
`[tolerance]`, `[group.NAME]` and `dist` of `tol` (5.11) into the plan, and `fastspice emc PLAN.toml --boards 50` tests 50 boards with random parts:

```toml
[tolerance]
"C*" = "20%"
L1 = "20%"
"stray sw" = "50%"              # a stray of [board]; only its full name means it
```

`docs/examples/emc/buck_input.toml` with `L1` = 22 uH in the deck, `"C*"` and `"L*"` = `"20%"` and `"R*"` = `"1%"` (`board.toml` is a copy of it):

```
board.toml: PASS 50 of 50 boards: 93 % to 100 % of all boards (95 % confidence)

supply/dcin  PASS 50 of 50 boards: 93 % to 100 % of all boards (95 % confidence)
  margin      deck +3.2 dB, median +3.1 dB, worst found +1.3 dB (board 3); 94 % of all boards are no worse than that
  decided by  399.75 kHz on 36, 4.4 MHz on 14 boards
  goes with   c2 (smaller value: less margin), c1 (smaller value: less margin), l1 (smaller value: less margin)

50 boards of seed 1, 0 from the journal. --board K tests one of them with its report
```

- **What a board is.** All parts are drawn at once, then the whole normal test runs, with the same verdict: `--board 31` repeats board 31 with its
  report, also with `--html`, `--run K` and `--deck K` (and the same `--seed`). Left out are `[variant]` and levels above the `needed` one. Without `--boards`
  the tables change nothing.
- **PASS n of N** counts boards, and the range says what that means for all boards: with 50 good ones of 50 at least 93 % are good. An INCOMPLETE
  board counts as bad for the lower end and as good for the upper end.
- **margin** is the smallest one of a board, over all frequencies and lines of the test, so not always at the frequency that decides with the parts of
  the deck; `decided by` counts them. Immunity tests give the reading in per cent of its limit, and for `min` and `max` the way from the
  undisturbed board to the limit; with conducted RF such a `min` or `max` without `outside_for` has no number, only its verdict. "Worst found" is not the worst
  possible: the line says how many of all boards are no worse.
- **goes with** names parts whose value and the margin go together over these boards (rank correlation). That is a hint and no proof: with many parts
  a small one gets in now and then. Set its tolerance to `"0"` and run again to see what it does. When all boards are within 0.5 dB (5 % of
  the limit) no part is named.
- **How many boards?** 50 are a good number. With 20 a part that makes a third of the spread is found in about half of the studies, with 50 in 98 %.
  It costs N times the normal test: the first line says how long one board takes. A supply filter took 1.2 s per board, a converter with 6 ms of settling
  8 s, a sensor board with conducted RF 147 s, of which RF was 136 s: `--only` picks the tests. The boards run side by side on all cores.
- **Why it matters.** The RF test of that sensor board (`dc_board.toml` with a clamp diode added at the supply) reads 0.7 mV of 50 mV with the parts of the
  deck, 1 % of the limit. With the tolerances above, board 1 of 12 FAILs with 78 mV, and three more read 38 to 77 % of the limit: the report names `c6`,
  1 nF at the sensor input, which is 20 % below its value on board 1. At 5 % above it the reading is almost nothing.
- `PLAN.boards.jsonl` keeps every finished board: the same command goes on after an interruption, and `--boards 100` after 50 adds
  50. `--seed S` draws other boards. When the board with the parts of the deck is INCOMPLETE or breaks a criterion without a disturbance, no other one is tested.
- Exit codes as for `tol`: 0 all boards PASS, or the lower end of the share reaches `[yield] min`; 7 not so; 8 no board FAILs but some are INCOMPLETE.

One test needs no plan:

```
fastspice emc board.cir --test burst --port "vin,0" --outside Vin --plane 100p --level 500,2000 --pass "V(en) > 1.2"
```

**JSON plan, Python, browser.** A plan can also be a JSON file with the same names (`fastspice emc PLAN.json`).
In Python the tables are arguments, `passed` stands for `[pass.NAME]`, and no journal is written:

```python
r = fastspice.emc(
    "converter.cir",
    port={"dcin": {"wires": ["vin"], "outside": ["Vin"]}},
    board={"plane": {"C": "100p"}, "strays": {"en": "2p", "sw": "10p"}},
    passed={"enable": {"signal": "V(en)", "min": 1.2, "outside_for": "5n"}},
    test={"burst": {"levels": [500, 2000]}},
    variant={"cap": {"Cen": "10n"}})
print(r)                                   # the report; r.ok, r.failed, r.table()
r.save_run(r.failed[0]["rows"][0]["run"], "bad.raw")
```

`fastspice.emc("converter.toml")` reads a plan file. `tune=True` is `--tune`; `tune=r` also takes the order from `r`, the result of the step
before:

```python
r = fastspice.emc("converter.toml")
while not r.ok:
    change_a_part(r)                       # your own function: writes the deck
    r = fastspice.emc("converter.toml", tune=r)
```

In the browser package it is `Fastspice.emc(plan, { files })`.

Exit codes: 0 every test with a verdict passed, 1 the board breaks a criterion without a disturbance, 2 wrong
plan, 3 invalid deck, 4 file, 7 a test failed, 8 nothing failed but a test is incomplete, not available or left out
of a preset, or nothing has a verdict.

### 5.13 Memory interface test (`fastspice ddr`)

`fastspice ddr PLAN.toml` sends bit patterns over all data lines and strobes of a memory interface at once, times every received
bit by its received strobe, and says per line how open the eye is and whether it keeps your limits. Every case runs twice:
with the supply network of the deck, and with an ideal supply at the chips. The difference is what the supply costs.

The command is in the released programs, the Python wheels, the npm package and the playground. A program built from the
public source refuses it by name.

The deck is the interface as it is: drivers and receivers (usually `.ibis` parts, 5.9), lines (`W`, `T` or an `.snp` file), packages,
regulator, planes, capacitors. `docs/examples/ddr/` has one with 8 data lines, a strobe pair and invented chips:

```toml
deck = "memory.cir"
rate = 2400e6                   # bits per second and line
settle = "20n"                  # the supply comes to rest before the first bit

[supply.vddq]
voltage = "{vddq}"              # of the ideal supply: a number, or an expression of the deck
power = ["vddc", "vddm"]        # the supply nodes AT THE CHIPS, inside the packages
ground = ["vssc", "vssm"]       # their grounds; leave it out when that is node 0
max_noise = "160m"              # optional limit, peak to peak

[strobe.dqs]
write = { source = "Vwt", inverse = "Vwc", at = "V(xmt.die,xmc.die)" }
read = { source = "Vrt", inverse = "Vrc", at = "V(xct.die,xcc.die)" }

[line.dq0]                      # one table per data line
write = { source = "Vw0", at = "V(xm0.die,vssm)" }
read = { source = "Vr0", at = "V(xc0.die,vssc)" }

[test.write]
values = { wr = 1 }             # parameters of the deck that set the direction
launch = 0.5                    # the strobe leaves half a bit after the data
sample = "trained"              # the receiver samples so many UI after its strobe arrives
level = "trained"               # reference level in V

[limit]
mask = { width = 0.32, height = "208m" }  # UI and V, around sampling time and level
setup = "60p"
hold = "60p"

[pattern]
use = ["prbs", "together", "bursts", "blocks"]
bursts = [2, 4, 8, 16]

[condition]
corner = [0, 1, 2]              # everything at each value, all combinations
```

`source` is a voltage source of the deck whose value the command replaces with bits: 0 V and `high` (default 1 V, what the
`in` pin of an `.ibis` part expects), with edges of `edge` UI (default 0.1). Its `Rser=` and `Cpar=` stay.
`at` is where the bits arrive: a voltage, or the difference of two. For a strobe pair it must be the difference of its halves: the strobe edge
is its passage through 0.

**What is reported**, per line the worst case of all patterns and conditions, with the same case at the ideal supply:

| | |
|---|---|
| height | lowest 1 minus highest 0 at the sampling time |
| setup | from the latest arrival of any bit at the level to its sampling time |
| hold | from the sampling time to the earliest end of any bit |
| width | setup + hold, when `[limit]` has `width` |
| mask margin | how much larger the mask could be in both directions before a bit touches it, in % of the mask |
| supply | noise peak to peak, lowest, highest and mean voltage at each chip, and the mean below that of the ideal supply |

- **Received signals only.** Bit times come from the received strobe: jitter that strobe and data have in common cancels, as in the
  chip. One bit is judged per strobe edge, rising and falling. The first and last two bits of a pattern are sent, not judged.
- **The received bits must be the pattern**, begun at any of its bits. A line that arrives with wrong bits in an open eye is a FAIL
  with their count, and the number and time of the first. A delay of whole bits between data and strobe
  is not seen: a memory controller trains it away.
- **Longest board**: bits and strobe may arrive up to 3 ns and 4 bits after they were sent (3 ns are about 45 cm of line); later is INCOMPLETE.
- **Patterns**, `bits` each (default 254, twice a PRBS7): `prbs` (every line at another place of the sequence), `together` (all lines the
  same bits), `single` (one run per line, in which all other lines send its inverse), `bursts` (all lines 1010... for N bits,
  then 0 for N bits, and again), `blocks` (all lines 1 for N bits, then 0 for N bits, and again). Without `[pattern]`: `prbs`, `together` and `single`.
- **`trained`** level and sampling time are centred in the eye of the first pattern of every condition, for the real and the
  ideal supply apart, and kept for the other patterns. Centred is not the best possible. With numbers instead the receiver is fixed.
- **Ideal supply**: `voltage` at every node of `power` and 0 V at every node of `ground`. A supply that costs less than nothing is
  possible: a higher voltage at the driver opens the eye.
- **Which burst shakes the supply most** depends on its resonances: the worst repeats at one of them. `bursts` is a list of N, or
  `{ from = 2, to = 32 }`: every N up to 8, then four to the octave. All of them are simulated. A table shows for every length
  how often it repeats (bit rate / 2N), the largest noise and the smallest height, setup and hold, and the report names the worst
  length and says so when it is the end of the list. `fastspice analyze impedance` (5.7) shows the resonances themselves.
  A terminated line takes its current from the level and not from the edges, so there `blocks` are the hard case, and `bursts` where nothing
  terminates the line. Compared with all 16.7 million patterns that three terminated lines can repeat every 8 bits, bursts and blocks
  together reached 95 % or more of the largest possible noise, bursts alone often only 52 to 74 %. The exception is a resonance at one third of
  the bit rate, where they reached 68 %: no length repeats every 3 bits.
- **Movement of the edges by the supply** is missing for IBIS drivers (below). With a number from your chip vendor you can estimate it: `estimate =
  { at = "vddc", delay_per_volt = "200p" }` in `[test.write]` (the supply node of the driver, and the delay in s per V; 200p is 0.2 ps/mV) adds
  a line with this number times the noise at that node. It is an estimate, stands apart, and changes no result and no verdict.
- `valid` in `[limit]` asks for more than the level itself: a 1 is there from `level + valid` on, a 0 below `level - valid`.
- **PASS** needs a result of every run and some room to each limit. Otherwise the line is INCOMPLETE; a smaller `max_step` (default
  1/40 UI) helps when the room is small.
- The ideal supply takes no part in the verdict.

**Estimate of the error ratio.** With a table `[errors]` the report adds an estimate.

```toml
[errors]
ratio = 1e-16                   # what you allow: one wrong bit in 10^16
noise = "2m"                    # noise at the input of the receiver, V rms: yours, from its data sheet
jitter = "1.5p"                 # jitter between strobe and data in the receiver, s rms: yours; 0 for none
bits = 20000                    # random bits per line and condition (default 20000)
```

COUNTED is what the simulation did; a bit that arrives wrong is a FAIL. ESTIMATE is a calculated range that rests on your two
numbers: PASS when its upper end keeps `ratio`, FAIL when its lower end does not, else INCOMPLETE (give more `bits`). Below 1e-16
there is no verdict. Jitter and noise of the drivers and the clock are not in it, unless your numbers have them.

**What the result does not say.**

- It holds for the simulated bits. Other patterns can be worse, and no bit error rate follows from it.
- The limits are yours. No limits or masks of a memory standard are built in.
- The delay of an IBIS driver does not change with its supply, since the file has no such data. What the supply costs in setup and hold is
  therefore a lower bound. The notes of the report also name chips whose file has no `[ISSO PU]`, `[ISSO PD]` or
  `[Composite Current]`, chips that are not fed from a node of `[supply]`, and a chip without a capacitor between supply and ground (the
  capacitance on the die), each with its effect.
- The equalizer of a DDR5 receiver is not part of an IBIS model (5.9).

**In the example** all 16 lines (8 written, 8 read) pass; its 120 runs take about 30 s on four cores. The report begins with

```
PASS: 16 of 16 lines pass

test   line  result  height    supply costs  setup     supply costs  hold      supply costs  mask margin ... worst case
write  dq0   PASS    296.7 mV  27.2 mV       164.6 ps  18.8 ps       184.5 ps  3.29 ps       13 %        ... run 21: together, corner 1
write  dq1   PASS    271.1 mV  -3.36 mV      151.3 ps  18.5 ps       171.7 ps  3.19 ps       5 %         ... run 21: together, corner 1
```

The slow corner with all lines switching together is the worst for the eye, bursts of 2 bits are for the supply noise at the memory
(151 mV). Two changes in the deck show what the supply network does:

- Less capacitance on the chips (`Cc` 100p and `Cm` 60p in place of 250p and 150p): the noise rises to 382 mV, every line loses
  15 to 48 mV of height and 16 to 30 ps of setup, and 14 of the 16 lines fail.
- 0.5 nH in the supply pins of both packages (`Lpc`, `Lpm`): the heights hardly change, but the supply now takes up to 32 ps
  from the setup, and four lines fail when the memory sends.

`--list` prints every run before anything starts, `--deck K` writes run K as a deck with its pattern in it, `--run K` repeats it with
`.raw` and `.log`. `--html FILE` writes one page with the eye of every line in its worst case, drawn with both supplies; `--json` the format
`fastspice-ddr-1`. `--only write` runs one direction. The journal `PLAN.runs.jsonl` works as in 5.11.

`--tune` is for the steps of tuning a board, as in 5.12: all cases with the supply of the deck in one order, the least margin of the last normal
test first, and it ends at the first FAIL. The runs with the ideal supply do not decide and are left out, so the report does not say
what the supply costs. The first pattern of every condition always runs first, because the sampling is trained on it. A PASS needs every
case, and `[errors]` too, which runs last.

In Python the tables are arguments, and no journal is written:

```python
r = fastspice.ddr("memory.toml")           # a plan file, or the deck with rate=, supply=, line=, ...
print(r)                                   # the report; r.ok, r.failed, r.lines, r.supplies, r.table()
r = fastspice.ddr("memory.toml", tune=r)   # after a change: --tune, in the order that r gives
r.save_run(r.lines[0]["worst"][0]["run"], "worst.raw")
```

In the npm package it is `Fastspice.ddr(plan, { files })`.

Exit codes: 0 every line passed, 2 wrong plan, 3 invalid deck, 4 file, 7 a line or a supply failed, 8 nothing failed but a result is
incomplete.

### 5.14 Eye of a data link (`fastspice link`)

`fastspice link PLAN.toml` says how open the eye of a fast data link is in the worst case, and how often a bit is decided wrong, also at
1e-12, where no simulation of bits gets to. It simulates single steps only, a few seconds in all, and adds up what every bit before and
after, on the line itself and on its neighbours, does to one received bit.

That holds for a **linear channel** with **two-level data**: lines (`W`, `T`), S-parameter files, packages, R, L, C. The command tests it: one
more run has steps on all sources at once, and its output must be the sum of the single ones. If it differs by more than 1 % of the swing, the
result is INCOMPLETE and there are no numbers. Then use `.tran` with random bits and `analyze eye` (5.7). For transistor or IBIS drivers and for
supply noise there is `fastspice ddr` (5.13).

The command is in the released command line programs, as `fastspice.link(...)` in the Python package and as `Fastspice.link(plan, { files })` in
the npm package. A program built from the public source refuses it by name.

`docs/examples/link/` has a pair of 60 cm at 16 Gb/s with a second pair beside it:

```toml
deck = "link.cir"
rate = 16e9                       # bits per second

[line.rx]                         # a line that is judged; there may be several, each is a neighbour of the others
source = "V1"                     # the voltage source of the deck that sends; the command puts its steps there
inverse = "V2"                    # the one that sends the inverse (for a pair)
at = "V(r1,r2)"                   # where the bits arrive

[neighbour.beside]                # only disturbs
source = "V3"
inverse = "V4"

[transmitter]
low = 0                           # voltage of the sources for a 0 (default 0) and for a 1
high = 0.8
edge = "12p"                      # default: a tenth of a bit
taps = [-0.05, 0.8, -0.15]        # de-emphasis, in the order it is sent: here one bit before, the bit itself, one after
jitter = "0.3p"                   # of every edge, s rms

[receiver]
ctle = { zero = 1e9, poles = [4e9, 10e9], gain = -3 }     # as in analyze eye (5.7), Hz and dB
dfe = ["15m", "8m"]              # volts taken off for the last bit and the one before
sample = "trained"                # or UI after the start of the bit
level = "trained"                 # or V
noise = "6m"                      # at the decision, V rms: yours, from the data sheet; without it no error ratio
jitter = "0.4p"                   # of the sampling time, s rms

[limit]                           # at least one
errors = 1e-12                    # part of the bits that may be wrong
height = "20m"                    # of the worst case
# width = "30p"
# bits = 1e6                      # only with the model of a chip maker that works on a stream of bits, see below

[condition]                       # every combination is a result of its own
crx = ["0.3p", "0.6p"]
```

With an S-parameter file no deck is needed. This table takes the place of `deck` and `[line]`:

```toml
[channel]
file = "board.s4p"
through = ["1,3 > 2,4"]           # from ports 1 and 3 to ports 2 and 4; "1 > 2" for a single line; more entries are more lines
z = 50                            # ohm at every port, at the sender, the receiver and the ports that are not named
```

**The order of the ports** is not the same in all files: with four ports 1-2 3-4, 1-3 2-4 and 1-4 2-3 are all common. The command compares
`through` with the file. If most of what enters a port leaves at another one than you named, it stops and names the ports that belong together.
A pair that arrives inverted is calculated, with a warning. Another warning comes when the coupling between the conductors looks as if the
pair began at the wrong end of one of them; then look at the drawing of the part.

`[channel]` cannot set `dc=`, `maxerr=` or `active=` (4.6). For them write the small deck yourself and use `deck` and `[line]`:

```
.snp BOARD "board.s4p" dc=thru
X1 p1 p2 p3 p4 BOARD
V1 s1 0 0
R1 s1 p1 50
V3 s3 0 0
R3 s3 p3 50
R2 p2 0 50
R4 p4 0 50
```

The model of a large file can take minutes the first time, and the command says so (4.6). It is kept for the next plan, unless the model
cache is off.

**The equaliser as the program of a chip maker (IBIS-AMI)**

Makers of SerDes chips describe their equalisers by two files: a program library (`.dll` for Windows, `.so` for Linux) and a text file `.ami` with
its parameters. **Such a program runs with your rights.** It can read, change and delete your files and use the network. fastspice keeps it
out of its own process and limits its time and memory, but that is no sandbox. Use only files whose source you trust.

```toml
[transmitter.model]               # in place of `taps`
ami = "maker_tx.ami"
program = "maker_tx_x64.so"       # for this computer
set = { swing = 3, taps = { "-1" = -0.05 } }       # your values by the names of the .ami; all others keep their default

[receiver.model]                  # in place of `ctle` and `dfe`
ami = "maker_rx.ami"
program = "maker_rx_x64.so"
```

- Nothing starts until you say so: the first time, the command stops, prints the SHA-256 of the program and asks for **`--trust`**. It remembers the
  sum (file `trusted-models` beside the key of `fastspice id`), and compares it before every single start. A changed file asks again.
  Other libraries the program loads itself are not compared.
- `--list` shows the parameter text each model gets and starts nothing. A value outside the range or list of the `.ami` is refused. A name that
  occurs in two branches is written with the branch: `"filter.gain" = -3`.
- The model gets the answers of the channel to an impulse and gives them back equalised (`AMI_Init`). The sender's model gets those of its line and
  what it couples into the others, the receiver's model all that arrive. The sender of a `[neighbour]` gets the first judged line as its own, because its
  own is not in the plan. All senders have the same model and values, and so have all receivers.
- A model may choose settings of its own from what it gets. fastspice does not search for values.
- With `[receiver.model]` the `level` counts from the middle between the two levels.
- **A model and `[transmitter] jitter`**: for the error ratio the model is asked for its filter with a unit impulse as one more neighbour, or in a call of its
  own when it takes no more (`Max_Init_Aggressors`; a NOTICE says so). The edges move behind the taps of the sender, as with `taps`; moved in front of them they
  gave a smaller ratio in our cases (a third to a half of it at 0.15 UI, nearly the same at 0.05 UI). The feedback of a receiver does not move.
- That works for a sender that is a row of taps one bit apart, and for a receiver that is a filter with feedback. For others (taps half a bit apart, a pole in
  the sender, a receiver that clips, a model that changes its setting when it is asked) there is no error ratio: with a limit for `errors` the eye is
  INCOMPLETE with the reason, height and width are judged as always. Write `jitter = 0` and keep a margin of your own, or describe the sender by `taps` and the
  receiver by `ctle` and `dfe`.
- With models of our own the ratio was compared with counted wrong bits in 11 cases, 0.02 to 0.15 UI of jitter and ratios from 1e-3 to 1e-5: it was 0.96 to
  1.05 times the counted one, and the counts themselves are uncertain by 1 to 3 %. Ratios below 1e-5 were not counted behind a
  model; there it was compared with an exact calculation only, in two plans with 0.008 UI of jitter (2e-11 and 6e-16): the lower
  end of the printed range was within 1 % of it, the upper end 7 to 12 % too large.

Every call is a process of its own (`fastspice-ami`, beside `fastspice`) in a new empty folder that is removed after it, without your environment
variables. What is enforced:

| | |
|---|---|
| time | 60 s per call, for a stream of bits per block of about 1024 bits, then the model and what it has started are stopped (as long as that has not left its process group). `FASTSPICE_AMI_SECONDS` sets another limit |
| memory | looked at every 5 ms, the call ends above 2 GB: on Linux the main memory the model uses, on the Mac also what the system has compressed or moved to the disk, on Windows the memory it was given (through Wine the main memory). Not counted: other programs it starts |
| files | on Linux and the Mac no file above 1 GB; nothing on Windows and through Wine |
| answer | each call is made twice and must give the same (to 1e-18 V or s); numbers only, and nothing outside its data |

A model that breaks one of these, crashes, ends itself or refuses its parameters gives INCOMPLETE with the reason (exit code 8). One that cannot be loaded
ends the command before anything is simulated (exit code 4). On Linux many models need the C++ library `libstdc++.so.6`: `fastspice` finds it where the
system keeps it, and names it when it is missing.

**NOTICE** lines stand right below the result. Read them:

- **Jitter and noise that the `.ami` names are shown and not added.** The plan decides: write `[transmitter] jitter`, `[receiver] jitter` and `noise`. If the
  `.ami` names one and the plan has no such key, the error ratio is not judged (INCOMPLETE); write 0 if you want none.
- The circuit part of a model (`Tx_V`, `Tx_R`, `Rx_R`, `Ts4file`, the `.ibs` file) is not used: the driver and the termination are those of your deck.
- `the model X says: "..."`: a message of the model beside a good answer. Read it: a model may say so when it could not read one of your values and took their
  own, or when it chose a setting itself.

**Models that work on a stream of bits (`AMI_GetWave`)**

Many models have their DFE and their clock recovery in a part that takes the received wave itself, block after block. What such a part does to
a single impulse says nothing, so there is no worst case and no calculated error ratio. The command sends fixed random bits through the
models of the senders, the channel and the model of the receiver, and says what it has seen.

- **A model with this part only** (`Init_Returns_Impulse False`): say for how many bits the result has to hold, `[limit] bits = 1e6` (1e4 to 1e8).
  The headline is then `PASS in 1000000 bits`, and in place of `height` and `width` there are **height seen** and **width seen**.
- **The eye that is seen is not the worst case.** On a channel with a long tail and two neighbours 1e6 random bits had an eye of 264 to 270 mV, and the worst
  case was 212 mV. More bits get closer, slowly. Keep a margin.
- **Error ratio**: the mean over the bits that were seen, with your `noise` and `[receiver] jitter`, and a range that holds with 95 %. Without a wrong bit in N
  nothing below about 9/N is known, because wrong bits come in groups: `none in ... (below 9.0e-6)` for 1e6. A limit for `errors` below that bound is never a PASS; the message says how many
  bits it takes. Ratios such as 1e-12 cannot be shown in this way.
- **A model with both parts** keeps the result of its start call, worst case and all, and 10000 bits check it (`[limit] bits`: more, which finds smaller differences and takes longer; some models need minutes). If the stream of bits gives a smaller
  eye than the worst case at the sampling times of the model's clock, the result is INCOMPLETE, and the line says which times these were. If the check itself is not possible, because the part crashes, takes too long or loses the bits, the result stays, with a
  WARNING. If the start call gives its input back unchanged, the equaliser is in the other part, and `[limit] bits` is needed.
- **The clock.** A receiver that recovers the clock says when each bit is sampled. Then write `sample = "trained"`; a number is refused. The first bits do
  not count: as many as the `.ami` says (`Ignore_Bits`), and those the channel needs.
- **`[transmitter] jitter`** does not move the edges of these bits. If it is not 0 there is no error ratio, and with a limit for `errors` the eye is INCOMPLETE.
- Before a run that takes more than about a minute the command says how long, from its first blocks. Ctrl-C ends it and the models.

Refused by name: more than two levels, repeaters, a receiver that needs a clock from outside (`Rx_Use_Clock_Input`), link training, `AMI_Resolve`,
models that need files beside them (`Supporting_Files`), a start call with fewer neighbours than the plan has (`Max_Init_Aggressors`; with a part for bits only it gets its own line alone, and a
NOTICE says so), 32-bit programs. Models run on
Windows x64 and Linux x64, because makers have programs for those, and on a Mac with Apple silicon through Wine; not on Linux arm64, not in the browser and not in the Python package.
The limits above were tested on Linux, the Mac and Windows with models of our own that crash, hang and so on. Models of a chip maker were run too, 64 for
Windows and 31 for Linux. Of the 47 for Windows that take a stream of bits and are no repeaters, 42 gave an eye; the others were too slow, had an amplitude of 0 as their default, or were run
faster than their part. With most of them 1e5 bits took 2 to 190 seconds, the slowest one needed 6 minutes for 1e4: begin with `bits = 1e4`.

**A `.dll` on a Mac with Apple silicon or on Linux x64: through Wine**

[Wine](https://www.winehq.org) runs programs for Windows on other systems. It is not part of fastspice: if a Wine that runs x64 programs is installed, fastspice
uses it for a `.dll` without a further option. A `.so` for Linux runs on Linux only; for the Mac take the `.dll` of the same model.

- fastspice takes the first `wine` in `PATH`; `FASTSPICE_WINE=/path/to/wine` names another one. It needs version 11.0 or later. A NOTICE in the result says which one ran.
- Tested, with models of our own: Wine 11.0 (stable) and 11.23 (development), both the builds for Intel Macs, on macOS 27.3 with Apple silicon; on Linux x86-64
  (NixOS, kernel 6.18) Wine 11.0. With models of a chip maker Wine 11.0 on the Mac gave the same eyes as Windows
  itself: 32 of 32 on a stream of bits, to the last digits printed.
- On the Mac those are programs for Intel processors and need Rosetta. Apple keeps Rosetta for general programs up to macOS 27. Wine for ARM processors has not been tried.
- **Wine is no protection.** What is said above holds here too: the model can read, change and delete your files and use the network. `--trust` and the comparison of
  the SHA-256 are the same.
- The first model takes some 15 seconds longer on the Mac, 5 on Linux: fastspice makes a folder for Wine, about 330 MB, on Linux 540 MB, `wine` in its cache folder
  (`~/Library/Caches/fastspice`, on Linux `~/.cache/fastspice`). Your own `~/.wine` is not used. The folder has no drive but `C:`, and Wine shows no windows and does not look at other disks. What a model writes to `C:`
  stays there for the next one; delete the folder and it is made anew.
- The last digits may differ from those on Windows: a model that takes `exp` or `sin` from Windows gets those of Wine. In our tests each of these was
  within one unit in the last place of the exact value.
- "needs a function of Windows that this Wine does not have": try a newer Wine, or run the plan on Windows.

**What the numbers mean**

- One bit does to the sample half of (step response now minus step response one bit earlier). `bit itself` is that of the judged bit, `own
  other bits` and `neighbours` the sums of the magnitudes of all others.
- **height** = 2 x (bit itself - own other bits - neighbours): no pattern gives less. **width** is the time over which that is above 0. Both are
  without noise and jitter. Their `+-` is the difference from the full time step and from a linear channel, not a statistical range.
- **error ratio**: the part of the bits decided wrong at the sampling time, for random and independent bits on all lines, with your noise and
  jitter (both Gaussian). It is a range: half and full time step, and the difference from a linear channel for and against you.
- **level down, level up**: how far the decision level may move until the error ratio is the allowed one.
- `trained`: the sampling time is the middle of the worst-case eye, the level is the middle between the two levels. A bit starts where half of
  its largest answer has arrived.
- **PASS**: the bad end of every range keeps its limit. **FAIL**: the good end of one breaks it. Between them INCOMPLETE.
- `rest after the runs`: a coupling capacitor or a long line moves the signal for longer than the runs last. What comes later is in the
  error ratio as noise and not in the worst case; the report says so when it is more than 0.1 % of the bit itself.

**What the result does not say**

- Data with long runs of the same bit (no scrambler, a line code) are not random: only the worst case holds for them. PAM4 is not
  available.
- Nothing is tuned. The equalisers have your numbers and are not those of a real chip. The DFE takes its taps off as if all bits before had been
  decided right.
- Jitter of the sender gives every edge a random time of its own, on all lines. Jitter that several edges have in common (a slow drift, a
  disturbed clock) is not in it. In our 53 checks with 0.001 to 0.15 UI of jitter and error ratios from 2e-13 to 0.05 the result was within
  1 % of an exact calculation. With `[transmitter] jitter` there may be 6 `taps` at most.
- Drivers are ideal sources with the resistors of your deck.

**In the example** both conditions pass; it takes about 6 s on one core. The report begins with

```
PASS: 2 of 2 eyes pass

line             result  height    width     error ratio         level down  level up  sampled at  level
rx at crx 3e-13  PASS    73.07 mV  32.66 ps  2.3e-21 to 4.6e-21  18.5 mV     18.5 mV   0.601 UI    0 V
rx at crx 6e-13  PASS    53.05 mV  31.73 ps  2.6e-16 to 2.7e-16  8.86 mV     8.86 mV   0.621 UI    0 V

what the sample is made of (distance from the middle):
line             bit itself  own other bits  neighbours       rest after the runs  not linear  time step
rx at crx 3e-13  118.9 mV    76.05 mV        beside 6.298 mV  269.7 mV             0.00 %      0.01 %
rx at crx 6e-13  113.3 mV    80.54 mV        beside 6.224 mV  269.7 mV             0.00 %      0.01 %
```

Without `taps`, `ctle` and `dfe` the other bits take 272 mV from a bit of 108 mV: the eye is closed and one bit in seven is wrong. The large
rest after the runs is the coupling capacitor of 220 nF, which moves the signal over thousands of bits.

`--list` prints the runs, `--deck K` writes run K as a deck, `--html FILE` a page with the worst-case eyes, `--json` the format `fastspice-link-1`.
There is no journal: a plan takes seconds.

In Python the tables are arguments. This is the example without its conditions:

```python
r = fastspice.link(
    "docs/examples/link/link.cir", rate=16e9,
    line={"rx": {"source": "V1", "inverse": "V2", "at": "V(r1,r2)"}},
    neighbour={"beside": {"source": "V3", "inverse": "V4"}},
    transmitter={"high": 0.8, "edge": "12p", "taps": [-0.05, 0.8, -0.15], "jitter": "0.3p"},
    receiver={"ctle": {"zero": 1e9, "poles": [4e9, 10e9], "gain": -3}, "dfe": ["15m", "8m"],
              "sample": "trained", "level": "trained", "noise": "6m", "jitter": "0.4p"},
    limit={"errors": 1e-12, "height": "20m"})
print(r)                                   # the report; r.ok, r.failed, r.warnings
r.eyes[0]["height"], r.eyes[0]["error_ratio"]          # 0.0731 V, [2.3e-21, 4.6e-21]
```

The deck can be a `Circuit` (8.3), and `fastspice.link("link.toml")` reads a plan file. With an S-parameter file `channel={"file": ..., "through":
[...]}` takes the place of the deck and `line`. `html=` writes the page, `r.save_deck(k, "run.cir")` writes run k of `r.runs` as a deck. The
program that calls the models of chip makers is not in the Python package: a plan with `[transmitter.model]` or `[receiver.model]` is refused
with that reason (`StudyError`, `exit_code` 6). Use the command for it.

Exit codes: 0 every eye passed, 2 wrong plan, 3 invalid deck, 4 file, 7 an eye failed, 8 nothing
failed but a result is incomplete.

## 6. Messages

fastspice writes LTspice's own warnings where LTspice does, and its own lines on stderr and in the `.log`. Of the
lines about S-parameter files (4.6) and lossy lines (4.5) only the warnings are on stderr too, once per deck; the notices are in the `.log`.
With `.step`, a warning that the first point does not have ends with the first point that has it and the number of such
points: `(.step len=0.4; 2 of 5 points)`.

| Prefix | Meaning | What to do |
|---|---|---|
| `declined:` (exit 3) | the deck uses an unsupported or unreproducible feature | section 4.3 |
| `WARNING: Node X is floating` etc. | LTspice-style circuit warning | as in LTspice |
| `WARNING: Def Con ...`, `WARNING: G6 crawl: ...` | the step control forced steps without error control over an interval (LTspice's "Def Con"), or progressed very slowly | results there are less accurate; check with a smaller `maxstep`, or a smoother model |
| `WARNING: voltage jump ...`, `inaccurate linear solve ...`, `implausible node voltage ...` | a guard saw a possibly wrong point | compare with a smaller `maxstep` / LTspice |
| `NOTICE: G6 heightened gmin: ...` | points were solved with a large Def Con gmin shunt; the device laws there are off by about the named current | compare with a smaller `maxstep` or a smoother switch model |
| `NOTICE: core:meas:order: ...` | an `.ac` or `.hb` measurement compared complex signals by their magnitude, or took the `MAX` or `MIN` of a value in dB without its sign; in any analysis: a point where the signal is exactly 0 (minus infinity in dB) decides the result. With `.step` once per measurement on stderr, with the number of such points. Printed with `--notices summary` too | section 5.4 |
| `NOTICE: core:meas:switch-spike: ...` | a transient `.meas` MAX/MIN/PP extreme sits in a switch-closure spike right after an ideal S/W switch flip; its value depends on the time step. Printed with `--notices summary` too | section 9.1 |
| `NOTICE: fsmode=fast: fast mode was removed; ...` | the deck sets `fsmode=fast` (or `1`, also `--option fsmode=1`), removed in 1.0.5; the normal engine ran | drop the option; for very large linear networks see `fs_dtq` (section 8) |
| `NOTICE: core:tran:swloc-off: ...` | once per run with `.options fs_swloc=0` when an ideal switch that closes onto a capacitance flipped: the spikes are smeared, peaks after the flips may be underestimated. Printed with `--notices summary` too | section 9.1 |
| `NOTICE: G<n> ...`, `NOTICE: G-OPPIN ...` | a guard fired and handled the case; result-neutral information | none needed; it says what was done |
| `NOTICE: core:op:...`, `NOTICE: operating point found only by the OP last resort` | the operating point needed a fallback method | check the OP if it matters (`.op`) |
| `WARNING: core:op:beyond: ...` | the operating point has a node above 1 MV and above every source of the deck (above 1e12 where a behavioral source sets the node: there it is often a number). Once per run, with the largest node and the number of `.step` points. Where source stepping finds a point without such a voltage, that one is used, and `NOTICE: core:op:envelope` names both values (`.options fs_openv=0` keeps the first one) | do not use the results: look for a source or a gain without a limit, a division by 0 or a node without a load, then give it a limit or a resistor |
| `WARNING: G16 step cut: ...` | with `.options fs_g16cut`: a logic change stayed unresolved at the shortest step the cut takes | compare with a smaller `maxstep` (below, "Logic pulses shorter than the time step") |
| `WARNING: jumped edges: <source> went about N times ...` | a behavioral source with a narrow smooth edge (`limit`, `tanh`, `table`) changed its level between two time points, so the instants are off by up to a step. The deck sets `fs_bedge=0`, or the edges come too close together to be searched for | leave out `fs_bedge=0`, or set the `maxstep` the message names (below, "Comparators written as behavioral sources") |
| `NOTICE: <key> at <file>:<line>: ...` | the front end read a value or a card differently than written, or dropped it, as LTspice does without a word (`1.5.3k` is 1.5; `.op` next to `.tran`) | check the line. Equal messages are counted (`(12 times; see the .log)`); the `.log` lists up to 10 different ones per key |
| `NOTE: ...` (`.log` only) | how the front end read a card where nothing changed (an ignored `.backanno`, `plotwinsize`) | none needed |
| `WARNING: lt:elem:K:rounded-indefinite: ...` | the k values of three or more coupled inductors are too large for each other by about their rounding (0.707107 for 1/sqrt(2)) | lower one k in the last digit |
| `NOTICE: device ...`, `NOTICE: adev:...` | a device-level note (e.g. an A-device behaviour that is measured only partly) | the note names the device and the parameter |
| `NOTICE summary: <kind>: N line(s) not shown` | `--notices summary`: N notice lines of that kind were counted, not printed | read them in the `.log` |
| `Fatal Error:` in the `.log` | the run failed (exit 1) or was declined (exit 3) | the message names the cause |

**Peaks of a very fast ringing.** Think of an ESD pulse after 1 ms of quiet: the input rings with a
period of 90 ps, ten million times shorter than the run. At the default `reltol=1e-3` such a peak is a few
percent off, up to 8 % on 24 such boards. With `.options reltol=1e-5` it was within 0.5 % on all of
them, for about 5 times the time points. Up to 1.2.0 a smaller `reltol` alone did not help, because the first steps
after the corner of the source were too long to see the ringing (up to 5 % off); it also needed a small `maxstep`.
This is about a ringing that the corner of a source starts. One that a switch or a comparison starts in a long run can fall
between two time points: look at it in a short run, with a stop time of at most a few hundred periods of the ringing.

**Logic pulses shorter than the time step.** A pulse the circuit makes itself (the edge detector
of a flip-flop, a one-shot from gate delays) can fall between two time points; the latch behind it
then misses its clock and the run goes on with the wrong logic state. A sign of it is
`NOTICE: G16 long Newton path ...`, or a result that changes with `maxstep`. In this order:

1. Set a smaller `maxstep` (a fraction of the pulse width). Simple and reliable, slower everywhere.
2. Tighten `reltol` (e.g. `1e-3` instead of `3e-3`): the step control then often sees the edge.
3. `.options fs_g16cut=1` (off by default): fastspice repeats a step with a quarter of its length
   when logic changed state in it and the solver needed 8 or more iterations; another number sets
   that limit. It shortens the steps only around such events, down to 1/64 of the step. It does not
   see a pulse the solver crosses in fewer iterations, so check the result once against a smaller
   `maxstep`. The `.log` and stderr give the number of repeated steps; `WARNING: G16 step cut: ...`
   means some changes stayed unresolved. A circuit with constant fast logic activity can become
   much slower.

**Comparators written as behavioral sources.** `B1 cmp 0 V=if(V(ramp)>V(ctl),1,0)` switches in zero
time and has no capacitance. The step control finds the crossing and steps to it, so the flip
happens at the right instant at the default `maxstep`.

Each flip costs a few more time points. Most circuits need 1 to 2 % more. A long run in which many
such sources switch all the time can need much more: of our large test circuits with such sources
about one in eight needed over 25 % more points, the worst 60 to 90 % more. In most of these the
waveforms are clearly closer to the converged result; in some the extra points gain nothing.
`.options fs_bloc=0` switches the search off: the flip then takes effect at the end of the time
step it lies in, which in a PWM loop shows as jitter of the on-time and as too much output ripple.
That was the behavior up to 1.0.5, so results of such circuits differ slightly from that release.
`.options fs_bloc=2` places the edges of gates, SCHMITTs and flip-flops without `Td` just as exactly
(they otherwise switch at the end of a short time step, as in LTspice). They then switch 10 ps after
their input crossed, or after 1/10000 of the longest time step if that is shorter. So a latch may be
reset by the very current it switches off, and a flip-flop reads another one on the same clock as it
was before the edge. Gates that switch each other round and round end the run with an error that names
them: give one of them a `Td`.

A narrow smooth edge in place of the comparison, `limit((V(ctl)-V(ramp))/10m+0.5,0,1)` or a steep
`tanh`, `atan` or `table`, is found in the same way since 1.2.0 (`.options fs_bedge`, on by default).
Before, the time steps could pass over it without a word, and in a closed PWM loop the answer was up
to 4 times wrong. It costs 20 to 40 % more time points in such a regulator and none where a circuit
has no such edge. `.options fs_bedge=0` switches it off and gives the time steps of before; a run
that passed over many edges then says so: `WARNING: jumped edges: b1 went about ...`.

Not found is a pulse that begins and ends inside one time step (with `if()` neither), and an edge of
a source with `ddt()`, `idt()` or `delay()` in it or of the OTA's own `tanh`: there only a smaller
`maxstep` helps.

The guards (G-series) are fastspice's runtime safety checks on step control and Newton; each
has stated firing bounds. A guard never silently changes a result: it rejects a
point, retries, or stops loudly.

In Python, `Result.notices` has these runtime lines as dicts (`kind`, `severity`, `step`, `t`,
`count`, `message`), also for `run_many`, worker hosts and failed simulations. `kind` is the name
`--notices summary` uses (the lines of `fs_g16cut` have their own, `G16-cut`). `Result.warnings`
holds the netlist warnings
([crates/fs-py/README.md](../crates/fs-py/README.md)).

## 7. Multi-machine batch

`fastspice batch a.net b.net ... --hosts HOST,...` runs the decks of a batch on several
machines and writes every output next to its deck, as a local run would (identical except
dates and elapsed times). Every host needs the same fastspice build. The deck and everything it
includes are copied to each worker's cache; nothing else on the worker is read.

Host entries (`--hosts` is comma-separated; `--hosts-file FILE` has one per line, `#`
comments; quote a `--hosts` list in the shell):

| Entry | Meaning |
|---|---|
| `local` | this machine (`?jobs=N`) |
| `ssh://[user@]host[:port]` | started over `ssh` with key authentication; options `?jobs=N&mem=MIB&bin=PATH&cache=DIR&identity=FILE&os=windows\|posix&qos=utility\|background` (`os=windows` for Windows OpenSSH, with `bin=C:\path\fastspice.exe`; `qos`: see below) |
| `tcp://host[:port]` | a listening worker (`fastspice worker --listen`), port 47800 if omitted; `?fp=sha256:...` pins its fingerprint, or `?auth=none` for a `--no-auth` worker; plus `&jobs=N&mem=MIB` |

`qos=utility` runs a host's deck processes at nice 10 (macOS QoS utility, Windows below
normal), `qos=background` at nice 19 (macOS QoS background: efficiency cores, throttled I/O;
Windows idle), so a shared host stays responsive; results do not change. `local` takes it too;
a listening worker takes it as `--qos CLASS`.

The coordinator measures each host with a built-in probe deck, run once per slot at the same
time (the speed of one slot of the loaded host), and gives the long decks to the fast hosts: a
host leaves a deck to the hosts more than 1.25x faster when they would finish it sooner (after
their running decks and the decks ahead of it in the queue). The finished decks correct the
measured speed all the time, so a host that gets other work in the middle of a batch soon gets
fewer long decks, and its late ones are run again on a free host. When the run times are known
the first hosts wait a little for one that is still connecting (at most 2 % of the expected time
and 15 s), so the long decks do not all go to the host that answers first. The split follows
each host's share of the work, not the deck count: decks are queued largest first (by `estimates` in Python,
 else by the run times of earlier batches, else by deck plus include size), and the
fast hosts take them from the front, so a fast host may finish with fewer, longer decks than a
slow host with many short ones. The run times of the last 4096 decks are kept in the file
`runtimes` of the model cache folder (numbers only, no names or paths;
`FASTSPICE_MODEL_CACHE=off` turns it off too): a deck is known again by its contents, or by its
path after an edit. They only change the order of the queue. For new decks whose size says
little about their run time, pass `estimates=` (Python).

At the start the coordinator prints one line per probed host with its slots and speed
(`fastspice: --hosts NAME: 6 slot(s), speed 2.600 (probe deck 0.385 s per slot)`; speed = 1 /
probe seconds per slot), and at the end one line per host with the decks whose results came
from it, their summed wall time and that sum per slot (`fastspice: --hosts NAME: 40 deck(s),
812.400 s wall summed, 135.400 s per slot (6 slot(s), speed 2.600)`). Python `run_many(hosts=)`
prints the same lines and returns the end summary as `Results.hosts`.

**A machine drops out.** Its decks are done on the other machines, and the results stay the same. A
line names the machine and how many decks are done again. After three failed connections in a row
the batch goes on without it and tries it again after 10, 20 and 40 s, then every minute; a line
says when it is back. A machine that is switched off or whose network is gone is noticed after 60 s
without an answer. When no machine is left, the remaining decks fail with exit code 4.

**Several batches at once.** Batches that use the same machine as a host (several scripts, or two
coordinators with the same worker) share it, without anything to set up or to start. With large
decks (64 MB of working memory or more on average) all of them together get as many runs as the
machine has cores (without the efficiency cores of an Apple chip), because more runs than that bring
nothing and cost memory and, from about four batches on, time. Each batch gets an equal part, and what one does not use goes to the others. Small decks lose nothing when they
overlap, so they are not limited. `jobs=` stays the upper limit of its batch, no run is ever
stopped, and the memory limit is shared in the same way. A batch that gets fewer runs than it
could have says so once
(`fastspice: --hosts NAME: 4 of 8 runs for now, other batches there: 1`), and it gets them back
when the others end. Batches see each other through small files in the worker's cache folder, so
a batch with a `cache=` folder of its own does not take part, and neither do `--jobs` and
`run_many(jobs=)` without hosts. Scripts with only the wheel (see below) take part with
`hosts="local?jobs=4"` in place of `jobs=4`; the memory limit does not hold for them.

From Python, `local` needs no `fastspice` program: with only the wheel installed its decks run on
threads of the Python process, as with `jobs=`. The results are the same; the runs were 5 to 25 %
slower than in processes of their own (measured on an Apple M4 Pro), which you get with `exe=` or
with `fastspice` on the PATH (the same build). `qos=`, `mem=` and `cache=` on `local` need the
program too.

**Studies on several machines.** `fastspice tol` and `fastspice opt` take the same `--hosts`,
`--hosts-file` and `--ssh-cmd`; in Python `Study`, `tolerance` and `optimize` take `hosts=`,
`ssh_cmd=` and `exe=`:

```console
$ fastspice tol filter.toml --hosts "local,ssh://me@bigbox?jobs=16"
```

The study itself stays here, its runs go to the machines: report, numbers and `STUDY.runs.jsonl`
are the same as with `--jobs`. The deck and its files are sent once (models, S-parameter and
sound files, and the libraries that only an `[alternative]` names), then only the changed values
of each run. There is no probe deck: every machine gets runs from the start, and a free place
goes to the machine whose runs took the least time until then. A lost machine is handled as in a
batch (see above); when none is left, or none can store the files, the study ends with exit code 4
and goes on from its journal with the same command. The line at the end says how many runs each machine did. A deck with `.savebias` or
`.wave` is refused: it writes files of its own. The other commands do not take `--hosts`.

`--hosts` is not combined with `--jobs` (use `?jobs=` per host). `--ssh-cmd CMD` replaces the
`ssh` program and its options. `--remote-raw fetch` (default) returns the `.raw` files, `keep`
leaves them in the worker's cache, `drop` discards them.

Listening worker: `fastspice worker --listen ADDR:PORT [--allow FP]... [--authorized FILE]
[--no-auth] [--cache DIR] [--cache-max GIB] [--jobs N|auto|max] [--jobs-mem MIB] [--qos CLASS]`.
`--listen` takes an IP address and port (a bare port means `127.0.0.1:PORT`). It serves up to
eight coordinators at a time, each with a worker process of its own; one more gets "busy".
`--jobs N` and `--jobs-mem` hold for all of them together. Only a coordinator that finished the
handshake counts: a peer that connects and stays silent, or whose key is not accepted, does not
occupy the worker, and a handshake that takes more than 15 s in total is dropped. The connection
is always TLS 1.3:

- **Pinned (default):** both sides check each other's fingerprint. The worker accepts a
  coordinator listed by `--allow sha256:...` (repeatable) or in its `--authorized` file (one
  fingerprint per line; default `tls/authorized` in the fastspice config directory); the
  coordinator pins the worker with `?fp=sha256:...`. Get each machine's fingerprint with
  `fastspice id` on that machine.
- **No authentication:** `--no-auth` on the worker, `?auth=none` in the host entry. Encrypted,
  but anyone who can reach the port may use the worker; allowed on loopback and private
  addresses only, refused on a public address. Use only on a trusted local network.

`--cache DIR` is the worker's cache directory (a relative path counts from the directory the
worker starts in); `--cache-max GIB` (default 10) caps it, oldest files first. Ctrl-C on the coordinator ends the run and the
workers stop that run's decks.

Walkthrough (two machines; here run as two shells on one machine):

```console
# on the coordinator: its fingerprint
coord$ fastspice id
sha256:339c87be...5db6
# on the worker: allow that coordinator, listen
work$ fastspice worker --listen 127.0.0.1:47811 --allow sha256:339c87be...5db6 \
        --cache /var/tmp/fastspice-cache --cache-max 1 --jobs 2
fastspice worker: listening on 127.0.0.1:47811 (fingerprint sha256:<worker fp>)
# on the coordinator: hosts file, then the batch
coord$ cat hosts.txt
local
tcp://127.0.0.1:47811?fp=sha256:<worker fp>&jobs=2
coord$ fastspice batch rc.net four_l7.net --hosts-file hosts.txt
fastspice: 1 step(s), 2 measurement(s), 0 failed; log rc.log
fastspice: 2 step(s), 0 measurement(s), 0 failed; log four_l7.log
```

On a real network the worker listens on its LAN address (`--listen 10.0.0.5:47800`) and
the host entry is `tcp://10.0.0.5?fp=...`. `FASTSPICE_TLS_DIR` (section 8) moves the TLS
key and certificate.

Licences: the models and libraries your decks include (vendor models too) are copied to the
worker machines; whether their licences allow that is your responsibility.

## 8. Parallelism, determinism, environment

- **Determinism.** For a given deck and build, the waveform samples and measurement results are the
  same on every run and for every `--jobs N`. Dates, elapsed times and timing-dependent `--stats`
  values can vary. Across platforms see section 1. `--jobs N` parallelises `.step` points or
  decks; it never changes a result.
- **Single-thread speed** is the design goal: a single transient runs on one thread.
  `FASTSPICE_MT_THREADS=N|auto` (default 1) evaluates devices of one large deck on N threads
  (`auto`: up to 8); results stay bit-identical to 1 thread.
- **Very large linear RC/RLC networks** (power grids, extracted interconnect):
  `.options fs_dtq=1` (off by default) rounds the time steps down to a fixed grid so that matrix
  factorizations are reused; it changes the step sequence slightly. Below a few thousand
  unknowns it does not pay.
- **Speed figures** are LTspice's own logged `Total elapsed time` against fastspice's, with
  process wall time as a secondary figure. To compare on your own machine, time both programs
  as whole processes with an external timer (for example `hyperfine` or `/usr/bin/time`) on the
  same idle machine, over several runs.

User-facing environment variables:

| Variable | Meaning |
|---|---|
| `FASTSPICE_CPUS` | cap on the CPUs `--jobs auto\|max` use |
| `FASTSPICE_MT_THREADS` | device-evaluation threads of one deck (default 1, `auto`) |
| `FASTSPICE_TLS_DIR` | directory of this machine's TLS key/certificate (default `tls/` in the fastspice config directory: `~/Library/Application Support/fastspice` on macOS, `$XDG_CONFIG_HOME/fastspice` or `~/.config/fastspice` elsewhere) |
| `FASTSPICE_LU=t1\|t2\|auto` | linear-solver tier (default `auto`; a benchmarking switch, results identical) |

Other `FASTSPICE_*`/`FS_*` variables are developer diagnostics.

### 8.1 Sweeps and many runs

| You have | Use |
|---|---|
| one deck, some values to step | `.step` and `--jobs auto`; `--no-raw` if only the `.meas` values count |
| one deck, any list of value sets | `fastspice.Study` in Python (below) |
| tolerances, or values to find | `fastspice tol` (5.11), `fastspice opt` (5.10): they keep a record of every run and go on after an interruption |
| circuits that Python puts together | `fastspice.Circuit` with `run_many` (8.3) |
| many different decks | `fastspice batch`, `fastspice.run_many` in Python, other machines with `--hosts` (7) |

A run gives the same numbers in all of them, whatever `--jobs` says. Runs are independent: none starts
from the result of another one, unless you ask for it (8.2).

- **Memory:** `--jobs-mem` bounds parallel work, `--rows-mem` spills long transients to a
  temporary file. A `.step` run keeps the waveforms of the running points only, unless a `.raw`
  is written with `--jobs`: for large sweeps of `.meas` values use `--no-raw`.

**In Python**, `fastspice.Study` opens a deck once and runs it with changed values, without editing
the file. A failed run does not stop the others:

```python
import fastspice
s = fastspice.Study("filter.cir", jobs=8, goals={"gain": (9.5, 10.5)})
runs = [{}, {"R1": "4.7k"}, {"R*": fastspice.scale(1.01), "Q1(BF)": 80}, {"temp": 85}]
for r in s.run_batch(runs):
    print(r.index, r.status, r.values.get("gain"), r.reason)
```

Names: `R1`, `x1.r3`, `M1(W)`, `Q1(BF)` (this transistor only), `2N2222(BF)` (all that use the
model), a global `.param`, `temp`; `*` for any characters except the dot. Values: a number,
`scale(factor)`, `add(amount)`. `r.applied` has the numbers used: typed into the deck they give
the same result. A wrong name is an error before anything runs. `hosts=["local", "ssh://me@bigbox"]`
in place of `jobs=` does the runs on several machines (section 7). Details: the Python package's
README.

### 8.2 Settle once, then many runs from there

A switching converter needs milliseconds to settle, and what you want to see afterwards often lasts microseconds. In Python,
`fastspice.settle` runs the deck once until it has settled and keeps the complete state of the circuit in memory. Any
number of runs go on from it.

```
* buck.net: 12 V to 5.9 V, 100 kHz
.param Rload=5
Vin vin 0 12
Vg gate 0 PULSE(0 5 0 100n 100n 4.9u 10u)
S1 vin sw gate 0 SWH
S2 sw 0 0 gate SWL
L1 sw out 100u Rser=50m
C1 out 0 10u
R1 out 0 {Rload}
Iinj 0 out 0
.model SWH SW(Ron=10m Roff=100meg Vt=2.5 Vh=0)
.model SWL SW(Ron=10m Roff=100meg Vt=-2.5 Vh=0)
.tran 0 50m 0 100n
.end
```

```python
import fastspice

s = fastspice.settle("buck.net")                  # ends as soon as the circuit has settled
print(s.time, s.period, s.v("out"), s.i("L1"))

r = s.run(200e-6, params={"Rload": 2})            # a load step at the start of the run
r.vectors["time"], r.vectors["V(out)"]            # times count from the state

loads = [dict(params={"Rload": v}) for v in (10, 5, 3, 2)]
for q in s.run_many(loads, tstop=200e-6, jobs=4): # on 4 threads, results in the order of the list
    print(min(q.vectors["V(out)"]))

d = r.minus(s.run(200e-6))                        # what the load step alone does

tone = dict(sources={"Iinj": "SIN(0 0.1 7k)"})    # a test current of 0.1 A, 7 kHz, that begins with the run
e = s.run(2e-3, **tone).minus(s.run(2e-3))        # its share alone, without the ripple of the converter
late = e.vectors["time"] > 1e-3                   # when the start of the tone has died away
print(max(e.vectors["V(out)"][late]) / 0.1)       # the output impedance at 7 kHz: 3.4 ohm

for p in s.phases(8):                             # the same step at 8 places of the clock period
    print(max(p.run(200e-6, params={"Rload": 2}).vectors["I(L1)"]))
```

How much time it saves, measured with this deck: 40 load steps of 200 us each, on an Apple M4. "Whole runs" are 40 runs that
each settle first (1.73 ms) and then step the load.

| Threads | Whole runs | One settled state | |
|---|---|---|---|
| 1 | 0.58 s | 0.065 s | 9 times faster |
| 4 | 0.15 s | 0.037 s | 4 times faster |

`V(out)` of both is the same within 0.03 mV. The gain grows with the ratio of the settling time to the time you look at.

- **The end of the settling** is found as `.tran ... steady` does it, the settled state computed where that is possible (4.7;
  `steady wait` on the `.tran` card of the deck turns that off). A Python warning says when the circuit had not settled by
  `tstop` (default: that of the deck). `settle(deck, at=2e-3)` takes the state at a fixed time instead.
- **`params`** has the names and forms of `Study` (8.1). The change acts at the start of the run: capacitor voltages and coil
  currents go on from where they were, so what follows is the transient after the change. For the settled result with
  another value, settle again with `settle(deck, params={...})`.
- **`sources`** gives a V or I source of the deck another value or wave, written as on a source line. Time 0 of the wave is
  the start of the run. A source that is only there for this stands in the deck with the value 0, like `Iinj` above.
- **`run_many`** gives the same numbers for every order and number of `jobs`. A run that fails has `ok=False` and does
  not stop the others.
- **`r.state`** is the state at the end of a run, `s.advance(dt)` the one `dt` later. `s.phases(n)` needs the clock period that
  `settle` found and is refused without one.
- **`s.save("buck.fst")`** writes the state to a file, and `fastspice.load_state("buck.fst", "buck.net")` reads it, also one that
  `.tran ... save` wrote. The deck is needed because the file has the state only, and `params` that `settle` had must be given
  again. A file is for the version of fastspice that wrote it. The clock period is not in it, so `phases` is refused
  after loading.
- **`minus`** interpolates both runs linearly to the times of both, so its error is that of the two runs.
- **Vectors** are float64 here, because the difference of two runs is often smaller than the last digit of a float32.
- A deck with `.step` or a list of temperatures is refused.

### 8.3 Circuits built in Python

`fastspice.Circuit` is a netlist that is built by methods. `run`, `run_many`, `plan`, `Study`, `tolerance`,
`optimize`, `emc`, `ddr`, `settle` and `load_state` take it where they take the path of a deck, on several machines too (`hosts=`);
no file is written. One method per letter, the arguments in the order of the card:

```python
import fastspice

f, duty = 500e3, 0.25

def converter(n):
    """A buck converter with n phases, the same total inductance for every n."""
    c = fastspice.Circuit(f"{n} phases")
    c.V("vin", 0, 12, name="Vin")
    c.model("HI", "SW", Ron=10e-3, Roff=1e6, Vt=0.5)
    c.model("LO", "SW", Ron=10e-3, Roff=1e6, Vt=-0.5)
    for k in range(n):
        sw, clk = f"sw{k}", f"clk{k}"
        c.V(clk, 0, pulse=(0, 1, k / n / f, 5e-9, 5e-9, duty / f, 1 / f))
        c.S("vin", sw, clk, 0, "HI")
        c.S(sw, 0, 0, clk, "LO")
        c.L(sw, "out", n * 1e-6)
    c.C("out", 0, 100e-6, Rser=2e-3)
    c.R("out", 0, 0.1)
    c.tran(200e-6, tmax=20e-9)
    c.meas(ripple="PP V(out) FROM 180u", irms="RMS I(Vin) FROM 180u")
    return c

for r in fastspice.run_many(converter(n) for n in (1, 2, 3, 4)):
    print(r.deck, r.meas["ripple"], r.meas["irms"])

converter(4).save("four.net")       # an ordinary netlist, LTspice opens it
```

A block that is used more than once is an ordinary function. This one adds a snubber, and `copy` makes the variants:

```python
import fastspice

def snubber(c, node, r, cap):
    mid = c.node(f"{node}_snub")                     # a new node, with a number behind it when the name is taken
    c.R(node, mid, r)
    c.C(mid, 0, cap)

c = fastspice.Circuit("no snubber")
c.V("vin", 0, 24)
c.I("vin", "sw", 20)                                 # the load current
c.D("sw", "vin", "FW")
c.L("sw", "d", 5e-9, Rser=1e-3)                      # the loop of the layout
c.V("g", 0, pulse=(10, 0, 100e-9, 5e-9, 5e-9, 1e-6, 2e-6))
c.R("g", "gate", 2)
c.M("d", "gate", 0, "FET")
c.model("FW", "D", Is=1e-9, Rs=5e-3, Cjo=500e-12)
c.model("FET", "VDMOS", Vto=3, Kp=80, Rd=2e-3, Cgs="2n", Cgdmax="1n", Cgdmin="50p", Cjo="1n")
c.tran(400e-9, tmax=0.2e-9)
c.meas(peak="MAX V(d)")

variants = [c]
for r, cap in [(1, 1e-9), (2.2, 2.2e-9), (4.7, 4.7e-9)]:
    v = c.copy(f"{r} ohm, {cap:g} F")
    snubber(v, "d", r, cap)
    variants.append(v)
for r in fastspice.run_many(variants):
    print(r.deck, r.meas["peak"])
```

An existing deck is changed in the same way. What is not changed stays as it is, comments too:

```text
* leg.net
Vin vin 0 24
I1 vin sw 20
D1 sw vin FW
L1 sw d 5n Rser=1m        ; the loop of the layout
M1 d gate 0 0 FET
Vg g 0 PULSE(10 0 100n 5n 5n 1u 2u)
Rg g gate 2
.model FW D(Is=1n Rs=5m Cjo=500p)
.model FET VDMOS(Vto=3 Kp=80 Rd=2m Cgs=2n Cgdmax=1n Cgdmin=50p Cjo=1n)
.tran 0 400n 0 0.2n
.end
```

```python
import fastspice

for nh in (1, 3, 10):
    c = fastspice.Circuit.load("leg.net")
    node, pin = c.cut("M1.d")                        # opens the connection at the drain
    c.L(node, pin, nh * 1e-9, name="L_drain")
    c["Rg"].value = 4.7
    c.meas(peak="MAX V(M1_d)")                       # the voltage at the transistor itself
    print(nh, fastspice.run(c).meas["peak"])
c.save("leg_strays.net")
```

- **Parts:** `R C L K D Q J M Z S B E G F H T V I X`; every `key=value` of the card is a keyword (`Rser=5e-3`). A MOSFET without
  `bulk=` has it at the source. A node is a name or a number, `0` is ground, `None` a pin that is not connected.
- **Sources:** a direct value, `ac=1` or `ac=(1, 90)`, and one of `pulse=`, `sin=`, `exp=`, `pwl=(times, values)` (lists or
  numpy arrays). Any other wave is a text: `c.V("a", 0, "SFFM(0 1 1meg 2 100k)")`.
- **Cards:** `param model lib include options ic meas tran ac op subckt`. A `param`, `options`, `ic` or `meas` whose name exists, and
  a new analysis, take the place of the old card.
- **Everything else** is a line as in a netlist: `c.card(".dc V1 0 5 0.1")`. Only `card` takes whole lines; a line break or a `;`
  in any other text is an error.
- **Subcircuits:** `s = c.subckt("STAGE", "a", "b", cap=1e-9)` has the same methods; `c.X("in", "mid", s, cap=470e-12)` uses it.
- **Names of parts:** `name="R1"`, or by itself the letter and the first two nodes: `R_in_out`, a second one there `R_in_out_2`. So a
  part has the same name in every variant, and `I(R_in_out)` is always the same current.
- **Changes:** `c["R1"].value = 4.7e3`, `c["M1"].model = "FET_B"`, `c["C1"].params["Rser"] = 0.01`, `c.remove("C1")`, `c.copy("name")`.
  `c.cut("M1.d")` opens the connection at a pin and returns the two ends:
  `c.L(*c.cut("M1.d"), 5e-9, name="L_lead")` puts the inductance of the lead there.
- **`Circuit.load`** takes a netlist or a schematic (`.asc`); `save` always writes a netlist. It keeps every card it does not have to
  change byte for byte, and a changed card keeps its comment. Values are the texts of the deck (`"10u"`, `"{Rl}"`). Parts inside a
  `.subckt` of the deck and in files that it includes cannot be changed, and an error says so.
- **Files:** `print(c)` shows the netlist, `c.save("x.net")` writes it. The files of `lib` and `include` are looked for from the folder
  that was the current one when the circuit was made, or from `Circuit(name, folder=...)`.
- **Errors** name the line in Python as well as the one in the netlist:

```text
ParseError: lt:model:unresolved:D at buck:6: d_b_0: model NOPE not found
    made at buck.py:12
```

- **A node with one connection** is often a typing error, so a circuit from Python gives a Python warning that names such nodes and
  their parts. It is silent for `None` pins and for nodes that a `.meas` or a `card` names.
- **Numbers** are written as Python prints them (`5e-06`). LTspice's rule for reading numbers, which fastspice follows, can take such
  a text for the number next to it, 1 in the last digit of a double. The results have the same bits as those of a netlist with the same
  texts typed by hand. `10n` and `1e-08` are two texts, and the last digits of the results can differ.

### 8.4 From a Rust program

FastSPICE is a Rust library too. **Experimental:** what this section shows may change in a minor
version, never in a patch version. What the documentation of the crate (`cargo doc`) does not list
belongs to the `fastspice` program and may change at any time.

```toml
[dependencies]
fastspice = { package = "fs-cli", git = "https://github.com/xuio/fastspice", tag = "v1.3.0" }
```

On x86-64 the project also needs a file `.cargo/config.toml`; without it the build stops and says so:

```toml
[target.'cfg(target_arch = "x86_64")']
rustflags = ["-C", "target-cpu=x86-64-v3"]
```

`panic = "abort"` in the profile of the project is refused at compile time (not on WebAssembly): an
error inside one run must not end your program.

```rust
use fastspice::{Circuit, Error, Run};
use std::time::Duration;

fn main() -> Result<(), Error> {
    let c = Circuit::from_text(
        "* low pass\n.param c=1u\nV1 in 0 PULSE(0 1 0 1u 1u 1 2)\nR1 in out 1k\nC1 out 0 {c}\n.tran 5m\n.end")?;
    for farad in [0.5e-6, 1e-6, 2e-6] {
        let out = c.run(&Run::new().set("c", farad).time_limit(Duration::from_secs(10)))?;
        let v = out.step().real("V(out)").and_then(|v| v.last());
        println!("{farad:e} F: {v:?}");
    }
    Ok(())
}
```

| you want | call |
|---|---|
| read a file or a text | `Circuit::from_file(path)`, `Circuit::from_text(text)` |
| tell it where `.include` files are, or the dialect | `Circuit::options().folder(..).library_folder(..).dialect(..)` |
| change a parameter, part or source value for one run | `Run::new().set("R1", 2e3)`, `.scale("C1", 0.8)` |
| keep fewer vectors | `.vectors(&["V(out)"])`, `.no_vectors()` |
| run another analysis of the same circuit, which must have an analysis card already | `circuit.with_analysis(".ac dec 20 100k 1g")` |
| read a large model library once for many circuits | `Library::read(path)`, then `Circuit::options().library(&lib)` |
| end a run early | `.time_limit(duration)`, `.cancel(&cancel)` |
| the results | `out.step()`, or `out.steps()` with `.step`; then `value`, `real`, `complex`, `axis`, `meas` |

**Many runs.** A `Circuit` is read once, never changes and can be used from any number of threads;
`clone` is cheap. A run gives the same bits on every thread and in every order. A run uses one
thread unless you call `set_threads`. With a thread pool of your own, call `run` from it. Without
one, `run_many` does it:

```rust
let runs: Vec<Run> = (1..=100).map(|k| Run::new().set("c", 1e-8 * k as f64)).collect();
let results = c.run_many(&runs, 6, |i, r| eprintln!("run {i}: {}", if r.is_ok() { "done" } else { "failed" }));
```

A run that fails is an `Err` in its place; the others go on.

**Many circuits with parts from a large library.** Every circuit that includes a library file reads and
splits all of it again, some milliseconds for a file of 400 kB. `Library` does that once:

```rust
use fastspice::Library;

let lib = Library::read("models/parts.lib")?; // one section: read_section(path, "typ"); more files: read_all(&paths)
for part in ["PART_A", "PART_B"] {
    let c = Circuit::options().library(&lib).from_text(format!(
        "* one part\nVds d 0 0.1\nVgs g 0 10\nX1 d g 0 {part}\n.op\n.end"))?;
    println!("{part}: {:?} A", c.run(&Run::new())?.step().value("I(Vds)"));
}
```

- The results are those of a circuit whose first card, right after the title, is `.include` with this file. **Take that card
  out of the circuit**, or all definitions of the file count twice.
- A `Library` is cheap to clone, serves any number of threads and never changes. A later change of the file is not seen:
  read it again.
- An error in the library itself is an `Err` of `read`; an error in one part comes with the circuit that uses the part.
- The files are still read for every circuit, with the same results but no gain, if the circuit is a schematic or in
  ngspice's dialect (a `.control` block, or `Dialect::Ngspice`), and if the library includes a file that is not
  found from the library's own folder, includes the circuit's file, or has an encrypted file.
- For a few circuits, or a library of a few parts, the `.include` card is as good.

**Time limits.** `time_limit` and `cancel` end a run, whatever its analysis. No time limit covers the reading of a circuit
(`from_file`, `from_text`, `with_analysis`), and reading builds the circuit of every `.step` point once. Nor does it cover the gathering of the vectors at
the end: after a long sweep of a large circuit that takes as long as the sweep, unless a `.save` card names the few you need.

**In an async program** put a run on a blocking thread (tokio: `spawn_blocking`). A run that was
started does not end when its future is dropped; it ends by itself, by its time limit or by `Cancel`.

**From a settled state.** `settle` runs a switching converter until every period is the same. Any
number of runs go on from there, at the same time too, without starting it up again (section 8.2):

```rust
let converter = Circuit::from_file("buck.net")?;
let settled = converter.settle(&Run::new())?;
for amps in ["0.5", "1", "1.5"] {
    let step = Run::new().duration(200e-6).source("Iload", &format!("PULSE(0 {amps} 10u 100n 100n 1)"));
    let (out, _end) = settled.run(&step)?;
    let v = out.step().real("V(out)").unwrap_or_default();
    println!("{amps} A: lowest {:?} V", v.iter().copied().min_by(f64::total_cmp));
}
```

`State::to_text` and `Circuit::load_state` keep a state in a file.

**Errors.** An `Error` has one or more findings, each with a kind for a `match`
(`ErrorKind::Unresolved`, `NoOperatingPoint`, `TimeLimit`, ...), a stable code, the part, model or card it is about,
file, line and message. `Output::warnings` has the same shape. Names in `set`, `scale` and `source` that the circuit
does not have are errors; names in `vectors` that the run does not have are listed by `Step::missing`.

The library prints nothing, writes no file next to the circuit, and installs no panic hook. For very many
short runs an allocator such as `mimalloc` in your program gave 14 to 35 % more runs per second on 4 threads.

## 9. LTspice compatibility

- Reference: LTspice 17.2.4 in batch mode (`-b`). fastspice's defaults are LTspice's: modified
  trapezoidal integration, LTspice's time-step control and "Def Con" behaviour, its gmin and
  source stepping, its `.options` defaults, the default inductor `Rpar`, float32 `.raw` values
  and `.meas` on them, LTspice's `.log` text and `.raw` variable names.
- Library search: `--lib` directories, then the local LTspice install's library folders when
  present (`--no-ltspice-lib` turns that off).
- Known deviations from LTspice 17.2.4: no `.op.raw`, extreme `R` values and a few A-device
  corner cases. fastspice also adds its own safety checks on step control and Newton (the
  guards of section 6); they reject a point, retry or stop loudly, never silently change a
  result.
- To compare with LTspice: run the deck in both (`LTspice -b deck.net` and `fastspice -b
  deck.net` on copies of the deck), then compare the `.meas` lines of the two `.log` files and
  the waveforms of the two `.raw` files (same variable names; the time points differ, so
  compare interpolated values or measurements, not rows).

### 9.1 FAQ: switch-closure spikes

An ideal S/W switch with `Vh >= 0` changes its resistance in zero time. When it closes onto a
node with capacitance (a diode's `Cjo`, a snubber cap), that capacitance charges through `Ron`
with `tau = Ron * C`, often picoseconds (0.8 ohm * 2 pF = 1.6 ps), and the initial current is
about `V / R_loop`. A `.meas MAX`/`MIN`/`PP` over that current or a node it disturbs then reports
the peak of a spike far shorter than any time step, so its value depends on the step:

- `.options fs_swloc=1` (the default since 1.0.3) locates the switch crossing and steps across
  it with a jump step of `maxstep * 10^-fs_swlocj` (`fs_swlocj` 1..9, default 1). This resolves
  the spike much better than LTspice's stepping, but the peak still depends on `maxstep`
  (measured 30-100 % of the converged value): check convergence with a smaller `maxstep`.
  Since 1.0.5 this also holds for curved controls (a sine, an exponential), for hysteresis and
  for switches that move their own control, and the output samples next to the flip are not
  smoothed, so averages over the switch current are no longer inflated by the spike. Such decks
  give other values than 1.0.4 and take more points.
  Since 1.2.0 a flip in the very first time step of a run is located too (not after `uic`); before, the
  switch flipped at the end of that step.
  A switch that cuts the current `I0` of an inductor with no capacitance at the node gives a
  voltage spike of up to `I0 * L * 1e12` for about 1 ps (the default damping resistance of an
  inductor, as in LTspice): that is the exact answer of such a circuit. Add the real stray
  capacitance or a snubber for a realistic peak.
- `.options fs_swloc=0` gives the LTspice 17.2.4 / fastspice 1.0.2 stepping and values; it
  smears the spike over a full step.
- fastspice prints `NOTICE: core:meas:switch-spike` (stderr, also with `--notices summary`, and
  in the `.log`) for each such `.meas`, in both modes. With `fs_swloc=0` the smeared spike is
  often no longer the extreme. So that mode also prints one `NOTICE: core:tran:swloc-off` per run
  when an ideal switch flipped whose two terminals are joined through a capacitance (a capacitor, a
  diode with `Cjo`/`TT`, or another charge-holding device, possibly in series with resistors and
  voltage sources; not through inductors or current sources). This looks at the circuit only, not
  at whether the step happened to resolve the spike.
- The `switch-spike` notice needs all of these: the extreme sits right after the switch flip
  (within the step size used around the flip, or the jump step for a located flip); the waveform
  has come back by at least half of the excursion at the end of that window (a level that stays
  switched is no spike); and the extreme beats every value outside the window by at least 1 % of
  the measured range.
- For a hardware-relevant value, model the real transition: a few nH of lead or trace
  inductance, an RC snubber at the switch node, a smooth switch (`Vh < 0`), or a MOSFET.

## 10. Four workflows from start to end

The decks are in `docs/examples/flows/`. Run the commands in that directory.

### 10.1 A converter with measured supply leads

*Question: how much does the switch node of a step-down stage ring because of its supply leads?*

You need the leads as a Touchstone file. Here a small circuit stands in for the measurement:

```
fastspice -b lead_make.cir --snp           # writes lead_make.s2p
```

1. **Look at the file before you use it.**

   ```
   fastspice analyze sparam lead_make.s2p --at 100meg
   ```

   Passivity and causality must pass; a file that fails here has a measurement or export problem.
   The last frequency limits what a transient can show: a file up to 2 GHz supports edges of about 0.5 ns.
2. **Put it into the circuit** (`stage.cir`):

   ```
   .snp LEAD "lead_make.s2p" dc=thru
   X1 in sup LEAD
   ```

   `dc=thru` says that the leads conduct at 0 Hz; the file starts at 1 MHz. (Without `dc=` the value is taken from the
   lowest points, with a warning.) The deck runs three times: `k=1` bridges the leads (ideal wiring), `k=2` has them in the circuit, `k=3` adds a ceramic capacitor
   at the stage.
3. **Run and read the log.**

   ```
   fastspice -b stage.cir
   ```

   | | highest voltage at the switch node | lowest voltage at the stage input |
   |---|---|---|
   | ideal wiring | 12.0 V | 12.0 V |
   | with the leads | 29.3 V | -21.5 V |
   | leads and 22 uF at the stage | 12.0 V | 12.0 V |

   So the leads alone would more than double the voltage at the switch, and the capacitor belongs right at the stage.
   Look at the notices about the model too. Here the model has order 13 and misses the file by at most 4.5e-5.
   Another line says that `dc=thru` is 2.4e-3 away from the first point of the file: small, so the choice fits.

What to know: the model is passive, so it cannot make the circuit oscillate by itself. If the run stops with
`snp:tran`, the message has the reason (4.6). Peaks of a fast ringing need a tighter tolerance: the deck sets
`.options reltol=1e-4`; with the default 1e-3 it shows 28.6 V and -19.2 V. Check your own deck the same way.

### 10.2 Coupled traces: delay, reflection, crosstalk

*Question: what does a fast edge on one trace do to its neighbour, and what does an open end do?*

`pair.cir` has two traces of 12 cm with their R, L, G and C per metre (from a field solver or a table of the board
maker). Trace 1 switches, trace 2 is quiet. `.step` runs both traces with 50 ohm at the end and open.

```
fastspice -b pair.cir
```

| | 50 ohm at the end | open end |
|---|---|---|
| `vfar`: highest voltage at the end of trace 1 | 0.495 V | 1.040 V, the wave is reflected and doubles |
| `near`: crosstalk at the driver side of trace 2 | 0.035 V | 0.182 V |
| `farmin`, `farmax`: crosstalk at the end of trace 2 | -0.192 V, +0.191 V | -0.369 V, +0.370 V |

The delay is 0.765 ns with 50 ohm at the end. The log gives the reason for the large crosstalk at the far end: the two ways
the pair can carry a wave (both traces together, or against each other) have different delays, 0.712 ns and
0.808 ns. The difference of 0.1 ns is as long as the edge, so the two parts no longer cancel at the end of the quiet trace.

- Is the band wide enough? `fmax=10g` belongs to edges of 0.1 ns. The log gives a notice when an edge is faster.
- Is the crosstalk real? The S error of the model is in the log, here 9.5e-4. Crosstalk below about that share of the
  swing is not resolved.
- Losses over frequency: replace the constants by a table (`FILE="pair.rlgc"`, 4.5).
- As a differential line: drive both inputs with opposite signs and look at `V(b1)-V(b2)`; `Zdiff` is in
  the log, here 97.5 ohm.

### 10.3 A digital link with IBIS parts

*Question: is the eye at the receiver open in all corners, and does a series resistor help?*

`link.cir` connects the driver and the receiver of an invented IBIS file with the traces of 10.2.

1. **Check the file.**

   ```
   fastspice ibis list ../../../tests/decks/ibis/link.ibs
   fastspice ibis check ../../../tests/decks/ibis/link.ibs
   ```
2. **Run all variants**: three corners times two resistors, on two cores.

   ```
   fastspice -b link.cir --jobs 2
   ```
3. **Look at the eye**, at the die and with a mask. `--from 5n` leaves out the start.

   ```
   fastspice analyze eye link.raw "V(x2.die)" --freq 1.6g --from 5n --mask rx.mask
   ```

| corner | series resistor | eye opening, height x width | jitter, peak to peak | mask |
|---|---|---|---|---|
| typ | none | 0.411 V x 587 ps | 38 ps | pass, 19 % margin |
| min | none | 0.313 V x 580 ps | 45 ps | fail |
| max | none | 0.517 V x 596 ps | 29 ps | pass, 44 % margin |
| typ | 15 ohm | 0.379 V x 590 ps | 35 ps | pass, 10 % margin |
| min | 15 ohm | 0.290 V x 583 ps | 42 ps | fail |
| max | 15 ohm | 0.472 V x 598 ps | 27 ps | pass, 28 % margin |

The answer: the eye is open everywhere, but the weak corner does not reach the levels of this mask, and a resistor makes that
worse. It takes 2 to 4 ps from the jitter, but also 7 to 9 % of the height. The far end is terminated on the die
already (`ibis check` shows about 50 ohm to 0.60 V), so there is little reflection left to remove.

What to know: `min` is the slow and weak corner, `max` the fast and strong one. The opening is that of the bits
simulated, not of every pattern. The mask is invented: take the limits of your receiver's data sheet. For your own equalizer in front of
the eye see 5.7; it is not the one inside the chip. DDR5 was not tested with real files (5.9).

### 10.4 Tolerances: what decides the accuracy, and how many boards are good?

*Question: a 10 mohm shunt and a difference amplifier must measure 5 A within 2 %. Which parts have to be good?*

`sense.cir` is a plain deck with one `.meas`. The study file next to it holds tolerances and limits.

```
fastspice tol sense.toml
```

```
sense.toml: YIELD 56.5 % (95 % interval: 53.36 % to 59.6 %), 565 of 1000 boards are good; LIMITS MISSED
...
  error budget                  lower limit  upper limit    share
  r4 +-0.5 %                      -0.058708    +0.058113   28.7 %
  r3 +-0.5 %                      +0.058404    -0.058414   28.7 %
  r2 +-0.5 %                      +0.046015    -0.046026   18.5 %
  r1 +-0.5 %                      -0.046257    +0.045786   18.1 %
  rsh +-1 %                       -0.024827    +0.024823    5.1 %
  vos +-0.0002                    +0.010128    -0.010129    0.9 %
```

Almost half of the boards fail, and the shunt is not the reason. The four resistors make up 94 % of the spread: the 12 V of
the line reach the output as soon as the two dividers differ. A better shunt would not help. What counts is
how well the resistors match each other.

`sense_net.toml` replaces the four resistors by a network of matched parts, searches the supply range from 2.4 to 3.6 V and
compares a second amplifier on the same boards:

```
fastspice tol sense_net.toml
```

```
sense_net.toml: YIELD 100 % (95 % interval: 99.63 % to 100 %), 1000 of 1000 boards are good; LIMITS MISSED
...
  worst found, smallest: 2.35 (run 1021), limit 2.45: MISSED
...
fails closest to nominal: run 1397: vout 2.4493
  vcc=2.49931640625

where a range stops working
  vcc: good at 2.5002 (run 1396), not at 2.4993 (run 1397: vout 2.4493); all else at nominal

other parts on the same boards
                       yield   good only here, only as in the deck
  as in the deck       100 %
  VOS=zero drift       100 %   0, 0: no difference
```

- **The match solves it.** All 1000 boards are good with resistors that are just as inaccurate on their own (0.5 %) but
  agree with each other within 0.02 %. Now the shunt makes up 84 % of what is left.
- **Where it stops working.** The boards run at the nominal supply; the range is searched on its own. At 2.4 V the amplifier
  runs into its supply and stops at 2.35 V. That is why the first line says `LIMITS MISSED` although the
  yield is 100 %. With all else at nominal the circuit needs a supply of at least 2.5 V. The report names the runs, so
  they can be repeated.
- **The better amplifier brings nothing here:** no board becomes good or bad with it.

To look into one board, repeat its run with waveforms: `fastspice tol sense.toml --run K`, with the run number from the
report. The numbers depend on the study file and its seed only, so a colleague gets the same run K.
`--deck K` writes that board as a deck of its own, with the values typed in, to open in LTspice.

What to know: the yield is as good as your assumption about the parts (uniform between the limits by default). "Worst
found" is not a proof. An accurate operating point matters when a study compares millivolts: the deck sets `.options reltol=1e-6`.
