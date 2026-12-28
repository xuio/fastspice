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
| [5 Outputs and tools](#5-outputs) | 5.1 to 5.5 files and `.meas`; 5.6 and 5.7 analyses of a finished run (EMI, eye, stability, S-parameters, ...); 5.8 and 5.9 pulses and IBIS files; 5.10 optimizer; 5.11 tolerance study |
| [6 Messages](#6-messages) | what warnings and notices mean |
| [7 Multi-machine batch](#7-multi-machine-batch) | decks on several machines |
| [8 Many runs, determinism, environment](#8-parallelism-determinism-environment) | sweeps, parallel runs, memory |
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
  been re-checked on the 1.1.0 release builds. x86-64 builds need an x86-64-v3 CPU (AVX2 and FMA).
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
| sweep a value, several cores | `.step` in the deck, `fastspice -b deck.net --jobs auto` | 3, 8.1 |
| run many decks, on this or several machines | `fastspice batch *.net --jobs auto`, `--hosts ...` | 7 |
| run one deck with thousands of value sets | Python: `fastspice.Study` | 8.1 |
| find part values that meet my limits | `fastspice opt study.toml` | 5.10 |
| know how many boards will be good, and which part matters | `fastspice tol study.toml` | 5.11, 10.4 |
| measure a number in a waveform | `.meas` in the deck | 5.4 |
| get S-parameters, impedances or a noise figure of a circuit | `.net V1 V2` with `.ac` | 4.4 |
| write them to a Touchstone file | `fastspice -b deck.net --snp` | 4.4 |
| look at a Touchstone file, de-embed it, make it differential | `fastspice analyze sparam file.s4p` | 5.7 |
| use a measured or extracted file as a part, also in `.tran` | `.snp` card and an `X` part | 4.6, 10.1 |
| simulate lossy coupled traces or a cable | `W` part with `N=` | 4.5, 10.2 |
| use an S-parameter file in LTspice or ngspice | `fastspice snp part.s4p -o part.lib` | 4.6 |
| simulate a chip's driver and receiver | `.ibis` card and an `X` part | 5.9, 10.3 |
| see the eye diagram, with my own equalizer or a mask | `fastspice analyze eye run.raw SIGNAL` | 5.7, 10.3 |
| know the loop gain and phase margin of an amplifier or regulator | `.loopgain Vname` with `.ac` | 5.7 |
| the same for a switching converter | `.fra` with an `@` part, `fastspice analyze stability` | 5.7 |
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
`batch`, `worker`, `id`, `ir`, `emi`, `analyze`, `opt`, `tol`, `fft`, `pulses`, `ibis`, `snp`, `completions`,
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
| `fastspice emi run.raw TRACE...` | EMI receiver on a transient `.raw`: CISPR 16-1-1 pre-scan, final table and CISPR 32 verdict (section 5.6). |
| `fastspice analyze KIND run.raw\|deck SIGNAL...` | Post-processing analyses, e.g. `settle`: settled state, settle time, whole-cycle window (section 5.7). |
| `fastspice opt STUDY.toml` | Optimizer: finds part values that meet limits on `.meas` results (section 5.10). |
| `fastspice tol STUDY.toml` | Tolerance study: which part matters, how many boards will be good, how bad it can get (section 5.11). |
| `fastspice fft run.raw TRACE...` | Amplitude spectra of a `.raw`'s traces (the web view's FFT). |
| `fastspice pulses list`, `fastspice pulses write NAME` | Standard immunity test pulses (IEC 61000-4-2/-4/-5) as `.lib` subcircuits. |
| `fastspice snp FILE.sNp -o OUT.lib [dc=..] [maxerr=..] [active=0\|1]` | The `.tran` model of an S-parameter file as a SPICE subcircuit for LTspice and ngspice, or with `-o OUT.fsmodel` as a model file (section 4.6). |
| `fastspice ibis list FILE`, `ibis check FILE`, `ibis edges FILE --model NAME` | Contents, consistency and switching functions of an IBIS buffer model file (section 5.9). |
| `fastspice completions zsh\|bash` | Print a shell completion script (see "Shell completion" below). |
| `fastspice help [COMMAND]`, `--help`, `--version` | Help, version. |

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
| `--jobs N\|auto\|max`, `-j` | 1 | `.step` points of one deck on N threads, or several decks on N worker processes. Outputs are identical to `--jobs 1`. `auto`: one per performance/physical core; `max`: every CPU; both stay within the CPU allocation (affinity, cgroup quota, `FASTSPICE_CPUS`). `fastspice -b sweep.net --jobs 4` |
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
| `--rows-mem MIB` | 1024 | Memory for a transient's stored rows; beyond it they spill to a temporary file next to the deck. |

Multi-machine options (section 7): `--hosts HOST,...`, `--hosts-file FILE`,
`--ssh-cmd CMD`, `--remote-raw fetch|keep|drop`. Worker options: `--listen`, `--allow`,
`--authorized`, `--no-auth`, `--cache`, `--cache-max`, `--jobs`, `--jobs-mem`.

### 3.1 Exit codes

| Code | Meaning |
|---|---|
| 0 | ok |
| 1 | simulation failed (e.g. "Time step too small", no operating point) |
| 2 | usage error (bad option or value) |
| 3 | declined: the deck uses something fastspice does not reproduce, or does not parse (keys on stderr) |
| 4 | I/O error |
| 5 | check-mode mismatch (`--mode check`) |
| 6 | component unavailable |
| 70 | internal error |

Several decks: every deck runs; the exit code is the first failing deck's, in deck order.
Ctrl-C ends a run with the shell's usual SIGINT status 130.

## 4. Netlist support

fastspice reads LTspice syntax (`.net`, `.cir`; the netlist LTspice writes from a
schematic) including the PSpice model files LTspice decks include.

### 4.1 Directives

| Accepted | Notes |
|---|---|
| `.tran` `.op` `.ac` `.dc` `.noise` `.tf` | one analysis per deck, as LTspice (a second is declined `lt:analysis:multiple`; `.op` beside another one is ignored with a notice) |
| `.tran ... steady`, `.options sstol` | ends the run at its periodic steady state (4.7) |
| `.four` (`.fourier`) | Fourier table in the `.log` |
| `.meas` (`.measure`) | FIND/WHEN/DERIV, MAX/MIN/PP/AVG/RMS/INTEG, PARAM, RISE/FALL/CROSS/LAST/TD |
| `.step` | parameter sweeps with `list`, linear, `dec`/`oct` |
| `.fra` with `@` devices | LTspice frequency-response analysis; also writes `deck.fra_<n>.raw` files. With `.step`: one result per step (section 5.7, `stability`) |
| `.net`, `.lin`, `.sp` | S, Z, Y and H parameters of the `.ac` run (4.4) |
| `.loopgain Vname`, `.loopgain V1 V2 dm` (or `cm`) | fastspice only: the loop gain of the `.ac` analysis at a voltage source, as column `loopgain(vname)` (5.7, "Loop gain probe") |
| `.param` (`.params`) `.func` | expressions, user functions |
| `.include` (`.inc`) `.lib` `.hdl` | `.lib` file sections; `--lib` adds search directories |
| `.loadbias` | reads the file as `.include` does, which is what LTspice does: its `.nodeset`/`.ic` lines (and any other card) act |
| `.model` `.subckt`/`.ends` `.global` | |
| `.snp` | names an S-parameter file for X parts (4.6); not in LTspice |
| `.ibis` | names an IBIS file for X parts (5.9); not in LTspice |
| `.options` (`.option`, `.opt`) | LTspice option keys and fastspice's own, which begin with `fs_`; an unknown key or an invalid value is declined (`lt:option:<key>`) |
| `.ic` `.nodeset` `.temp` `.save` `.print` | without `uic`, `.ic` holds its nodes in the operating point and the first transient step releases them. A fast release is resolved. `.print` items follow LTspice's rules (some patterns declined `lt:print:item`) |
| `.softstart s` | scale of `softstart(a, b)` in `.param` and in the value of a V or I source: `a` when it exceeds `s`, else `b`, at most `s` (without the card `s = 1`); a plain number, the first card counts |
| `.machine` `.state` `.rule` `.output` | LTspice state machines |
| `.end` `.title` | |

Ignored with a `NOTE` in the `.log` (no effect on results, as in a batch LTspice run): `.backanno`,
`.probe`, `.text`, `.width`, `.plot`, `.alias`/`.endalias`. `.savebias` and `.wave` are ignored with
a `NOTICE`: LTspice writes a file there, fastspice does not (a `.loadbias` of that file needs one
written by LTspice).
An unknown dot card is an error.

### 4.2 Elements and models

| Letter | Element |
|---|---|
| R C L K | resistor, capacitor, inductor (LTspice `Rser`/`Rpar`/`Cpar` forms), coupling |
| V I | independent sources: DC, AC, PULSE, SINE, EXP, SFFM, PWL (two points at one time are a vertical edge: the value before it at that time, the one after it from there on) |
| E F G H | controlled sources (`POLY`, `VALUE`, `TABLE`, `LAPLACE` forms as LTspice) |
| B | behavioural source `V=`/`I=` (functions below). One that jumps, like `if(V(a)>V(b),1,0)`, switches at the instant of the crossing (chapter 6, "Comparators") |
| D | diode, LTspice ideal diode |
| Q | BJT (`NPN`, `PNP`, `LPNP`) |
| J | JFET (`NJF`, `PJF`) |
| M | MOSFET: level 1, 2, 3; BSIM3 (level 7, 8, 49); BSIM4 4.6.1 (level 14, 54); VDMOS |
| S W | voltage/current-controlled switch (LTspice `SW`/`CSW`, PSpice `VSWITCH`/`ISWITCH`) |
| T | lossless transmission line |
| O | LTspice's lossy line (`.model ... LTRA`), also as an RC line without L (4.5); all analyses |
| W with `N=` | lossy coupled lines from R, L, G, C per metre (4.5); all analyses |
| X with a `.snp` card | an S-parameter file as a part (4.6); all analyses |
| P | port `P1 a 0 port=1 z0=50`: a voltage source with `z0` in series (4.4); with a `CPL` model a coupled lossy line (4.5) |
| X | subcircuit; driver or receiver of an IBIS file (5.9) |
| A | LTspice A-devices (below) |
| N | Verilog-A module via `.hdl` |

Other letters (e.g. `U`, `Z`) are declined: `lt:elem:U ... element type U is not
supported`. An unsupported MOSFET level declines `lt:model:<type>:level<n>`.

- **Verilog-A.** Variables that keep a value between time points (latches, peak detectors,
  counters) change only at accepted points.
  - `@(initial_step)` also runs at t = 0 of a `.tran ... uic`. With an analysis list
    (`@(initial_step("tran"))`) it runs only in those analyses.
  - Integer parameters round a real value to the nearest integer (`k=2.7` is 3).
- **Laplace sources** with a pole in the right half plane (`1/(1-1u*s)`, usually a sign error) run
  as written, with a `NOTICE: device lt:laplace:unstable`.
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
- **`FREQ` tables** on E and G sources are declined in every analysis (`ps:abm:freq`,
  `lt:abm:freq`).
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

LTspice A-devices: gates (`BUF`, `AND`, `OR`, `XOR`), `SCHMITT` triggers, flip-flops (`DFLOP`,
`SRFLOP`), `COUNTER`, `PHASEDET`, `PWMLATCH`, timers and oscillators (`TIMER`, `EXTOSC`) as used
in LTspice's controller models, `OTA`, `VARISTOR`, `SAMPLEHOLD`, `MODULATOR` and `DAC5`. A type
or parameter fastspice does not cover (e.g. `INV`, `MODULATE`, `MODULATE2`, `OTA2`) is declined
with `lt:adev:<DEV>` or `lt:adev:param:<param>`.

Behavioural expressions (`B` sources, `{...}` parameters, `.func`): `abs sqrt exp ln log log10
sin cos tan asin acos atan atan2 sinh cosh tanh asinh acosh atanh hypot min max limit pwr pwrs
pow sgn u stp uramp int floor ceil round buf inv uplim dnlim ddt sdt idt delay absdelay table
if`, the arithmetic, comparison and logic operators, `time`, `V()`, `I()`. In `B` sources also
`smallsig()` (1 in `.ac` and `.noise`, else 0) and the random functions `rand(x)`, `random(x)`
(smooth) and `white(x)` (smooth, between -0.5 and 0.5), one number per integer part of `x`.
LTspice's random numbers are not known: fastspice uses its own, uniform and the same in every run,
and says so (`lt:func:rand`). The `COUNTER` parameter `pseudo` works the same way
(`lt:adev:COUNTER:pseudo`). Compare averages and spectra of such circuits with LTspice, not single
values.

The JFET ionization current (`Alpha`, `Vk`) flows in saturation only (PSpice's equation). LTspice
keeps the last saturation value outside it, which depends on the path of its iteration; a notice
(`lt:model:JFET:alpha`) marks such a model.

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

- Return loss, stability, gains, de-embedding and mixed mode: `fastspice analyze sparam` (5.7).
- Several `.net` cards give one file each, `filter.v1.s2p`; a `.step` run `filter.step1.s2p`, ...
- The file is Touchstone version 1. Only ports with different reference impedances need version 2
  (a notice says so); some programs cannot read that.
- With `noise=1` the file ends with the noise parameters (NFmin, Gopt, Rn). With a `.save` card
  this needs `NFmin`, `Rn` and `Gopt` on it.
- `--snp` replaces only files it wrote itself, and never a file that a deck of the run reads: such a
  run is refused before it starts. It needs the `.raw`, so it does not go with `--no-raw`
  or `--raw-stream`, and with a `.save` card all S-parameters must be on it.
- Python: `fastspice.run("filter.net", vectors="all").sparam` has `.f`, `.s`, `.z`, `.y`, `.h`, `.z0` and
  `.write("filter.s2p")`, with noise also `.nf`, `.nfmin`, `.rn`, `.gopt`; `fastspice.SParams.read(path)` reads such a file. In the browser the file is among the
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
  loss tangent of 0.02. A line with `Gd` > 0 says so in the log.
- `I1(W1)`, `I2(W1)`, ... are the currents into the nodes in the order of the card (the reference nodes have none).
- `.ac` uses the exact line, not a fit of its response. `.noise` has one column per line.
- `.tran` uses a passive model of the line (its delays plus poles) up to a highest frequency: `fmax=` on
  the card, else the end of the table, else the larger of 1000 / stop time and 1 / the fastest source edge. An
  error of the model above 1e-2 in S, or a model that cannot be made passive, stops the run.
- **Read the `.log` after the first run**: its `lossy line` lines give the highest frequency, delay and attenuation of the
  modes, Zc (for a pair also Zdiff and Zcomm), the largest S error of the model, and all warnings. The terminal shows
  only the warnings.
- Any number of conductors and of different delays works. The time of the fit grows with the conductors, the
  delays and the band. On one core 8 conductors take up to about 20 s, 16 conductors three to six minutes and 32
  conductors (six different delays) five minutes, with less than 200 MB. Usually a conductor needs only its nearest
  neighbours on each side. A fit of more than about ten seconds is announced with the expected time, and at a
  terminal the time so far is shown; Ctrl-C ends it.
- An edge faster than 1/fmax gives a notice, one faster than 0.5/fmax a warning. Edges made inside the circuit (a
  fast switch behind a slow source) are not seen by this rule: set `fmax=` to 1 / that edge. A circuit with
  switches and no `fmax=` gets a notice.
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
.snp CONN "connector.s4p" dc=thru
X1 a1 a2 b1 b2 CONN                every port against ground (N nodes)
X2 a1 a2 b1 b2 gnd2 CONN           common reference node last (N+1 nodes)
X3 p1 n1 p2 n2 p3 n3 p4 n4 CONN    a pair of nodes per port (2N nodes)
X4 vdd 0 CAP M=4                   four equal parts in parallel, port by port
```

| On the `.snp` card | |
|---|---|
| `dc=` | S at 0 Hz: `open`, `short`, `thru` (each port wired to its partner), or `(S11, S12, S21, S22)`, real values row by row, which may use parameters. Without it the file decides (below) |
| `active=1`, `active=0` | the part has gain, or it has none. Without it the data decides |
| `maxerr=0.05` | largest error of the `.tran` model, 0.01 to 0.1. Without it 0.03 |

- All analyses work: `.op`, `.dc`, `.tf`, `.ac`, `.noise` and `.tran`. `.ac` and `.noise` use the data of the file,
  `.tran` a model that is fitted to it.
- **Read the `.log` after the first run.** Everything fastspice has to say about a file is there, as `NOTICE` and `WARNING`
  lines that begin with `S-parameter file`. The terminal shows only the warnings, once per deck.
- The reference impedances come from the file and may differ per port. `M=` may be an expression.
- `I1(X1)`, `I2(X1)`, ... are the currents into the ports (with `M=` of all parts together).
- The form of Xyce is read too: `YLIN name p1 n1 p2 n2 MODEL` with `.model MODEL LIN TSTONEFILE=file`.

#### What the file does not say

- **0 Hz.** `.op`, `.dc` and the start of `.tran` need S at 0 Hz. It is taken from `dc=`, else from the row at 0 Hz, else
  from the lowest points, with a warning:

  ```
  WARNING: S-parameter file cap.s2p: no value at 0 Hz; continued from the low end: port 1 to 2: open (S within 3.4e-6). ...
  ```

  If the lowest points do not show the value, the most likely one is taken: open for a part that acts as a
  capacitor there, else the resistance they lead to. The warning then says `taken as most likely`, with the reason.
  Check it, and write `dc=` if you know the part. A series capacitor that acts far below the first point cannot be seen.
- A row at 0 Hz that the other points do not lead to is used, with a warning (`check that row`).
- **Between two points** S follows a smooth curve through the points around, for a line with its delay taken out before. A
  line needs about 6 to 10 points per turn of the phase, a filter 3 to 5 points in its passband. With fewer a warning
  names the frequency and the error: `the points are too far apart near ...`.
- **Below the first point** S goes to the value at 0 Hz as a real part does: a capacitor stays that capacitor. If the lowest
  points do not fix this curve, a warning says how uncertain S is; use a file that starts lower.
- **Above the last point** `.ac` keeps the last value, with a warning.
- **Noise**: a passive part has the thermal noise of its losses at the temperature of the deck, a two-port file with a noise
  block has that noise. An active part without one has no noise of its own, so the result is a lower bound, and a warning
  says so. Noise values that no two-port can have are left out, with a warning.
- **Gain.** A file with gain that transmits differently in the two directions (an amplifier, a transistor) counts as an
  active part. One that transmits alike in both counts as a passive part with a measurement error, unless most of
  the band has more than 10 % gain. A warning says what was taken.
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

| Weighted error of the model | |
|---|---|
| up to 1 % | runs |
| 1 to 3 % | runs, with a warning: the error, where it is, and the frequency from which on the model leaves the data |
| above 3 %, or a single value of S off by more than 0.1 | refused, unless the file contradicts itself (below) (`snp:tran`). If a larger limit helps, the message names it: `maxerr=0.041 on the card accepts the model as it is, with a warning` |
| above 10 % | refused |

- **What to do about a refusal.** The message gives the reason. If the lower part of the band has a model, it names the frequency:
  cut the file there. A file with more points or less noise gives a closer model. `maxerr=` is right for a noisy measurement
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
.snp CSER "cap_series.s2p" dc=open     part between port 1 and port 2
X1 vdd 0 CSER M=4                      port 1 at the rail, port 2 at ground

.snp CSHU "cap_shunt.s2p" dc=thru      part from the line to ground (shunt-through)
X2 vdd nc2 CSHU M=6                    port 1 at the rail, port 2 left open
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
  then use the model too, not the data; the log gives its error.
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
.tran 0 50m 0 steady nodiscard    ; the same, but keep every row
.options sstol=1e-3               ; tolerance (this is the default)
```

The run ends when the circuit repeats itself from period to period, and 10 more periods are
written: the raw file holds these 10 periods, and `.meas`, `.four` and `fastspice analyze` see only
them. As with a tstart, and as in LTspice, the time in the file starts at 0; the log line and
`Offset` in the file's header give the real start. `.meas` cards for the start-up need `nodiscard`. The points are
those of the same run without `steady`. If the circuit does not get there, the run goes to tstop,
every row is kept and a NOTICE says why. Never read a result without this line of the `.log` (it
is on stderr too):

- `Steady state: stopped at t = ...`: with the number of periods, the signal that was farthest
  from its end, and the longest time constant that is covered.
- `NOTICE: lt:tran:steady: no early stop, the run went to tstop = ...`: with the reason.

**What is tested.** The mean and the RMS value over each period of every node voltage and inductor
current. Two equal periods are not enough: a slow part (the DC current of a transformer, a large
output capacitor, a slow control loop) changes little per period and can still be far from its
end. The rule therefore estimates from the drift how far each signal can still move, and stops when
that is within `sstol` of the signal's largest value (plus `vntol` / `abstol`). At least 30 periods
are needed before the 10 that are kept.

**The period** is the common period of the periodic V and I sources. Without such a source (a
controller with its own oscillator, an LC oscillator) the most regular voltage gives it. After a
load step or the end of a PWL source the count starts again, so the run never ends before the last
event of a source.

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

**Difference from LTspice:** LTspice leaves the decision to its models of switching controllers and
refuses a circuit without one; fastspice uses the rule above for every circuit, says in the log
what it did, and runs `steady` without `nodiscard` under `.step` too, where each step has its own
window.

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
names and order follow LTspice (`time`, `V(node)`, `I(R1)`, device currents). Stepped runs hold
all points, as LTspice. Not written: `.op.raw`, `.fft`, `wavefile=` (see section 9).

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

**Operating point.** `.meas op x FIND V(out)` fails as in LTspice (`FIND can not be evaluated over an
interval`); write `.meas op x PARAM V(out)`.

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
- Bands (`--band`): auto = B (150 kHz - 30 MHz, 9 kHz RBW) plus A (9 - 150 kHz, 200 Hz) when the
  window is at least 25 ms; C (30 - 300 MHz) and D (0.3 - 1 GHz, both 120 kHz) on request (no
  limits there). Scan step RBW / 2 (`--scan-step`). Gaussian RBW filter; detectors PEAK, QP
  (charge / discharge and critically damped meter, run to periodic steady state) and AVG
  (`--det`, default `qp,avg`).
- Final table (`--rows`, default 6 per line and run): the worst local margins of the pre-scan,
  each re-tuned like a receiver's final measurement (peak search within one scan step, then
  QP / AVG there), margin = limit - reading (negative = over the limit).
- Verdict per line and overall: `FAIL` when a row is over a limit; `INCOMPLETE` when no row is
  over but part of 150 kHz - 30 MHz was not measured or is not resolved by the time step;
  otherwise `PASS`.
- Time-step check: the largest spacing h of the stored points inside the window resolves up to
  1 / (2 h) (Nyquist; at 30 MHz h must be at most 16.7 ns). Above it the readings come from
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
- Known model limits: the QP pulse weighting is within the CISPR 16-1-1 tolerance at 20 Hz -
  1 kHz repetition and about 0.5 dB low at 2 - 10 Hz; switching-converter harmonics
  read QP about equal to PEAK and are not affected.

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
  yield, Cp / Cpk and the worst-case run. `--complex db|phase` picks the part of an AC `.meas`
  result (default db).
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
  beyond level -+ `--hyst`; `--edges rising` (default), `falling` or `both`.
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
    Bits at the start that depend on the unknown bits before the window are not counted; taps so
    large that the feedback holds itself are an error.
  - A wrong decision goes into the next bits. The sent bits are not known, so wrong decisions are
    not counted; decisions within `--hyst` of the level are, with a warning, and the eye then has
    no height, Q or opening. `dfe`: `weak_decisions`, `first_weak`, `min_margin`,
    `changed_decisions` (against no feedback), `lead_in_bits`; `options.equalizer.dfe.error_shift`: the
    most one wrong decision moves a later bit.
  - With a DFE there is no crossing, jitter, rise / fall time or 6 sigma width (the feedback
    switches at the bit start); the opening width is the time around the sampling point in which
    every bit is on its side of the level.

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
  and moves a limit by P percent of its distance to the mean level towards that level. Result:
  the number of bits that hit, the first hit (time, x, level), and the largest margin that
  still passes, per region and in total; the JSON also has each region as tested (`polygon`
  vertices in UI and level, or the `limit`).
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
  -180 + 360 k.
- Verdict: a loop run passes when it has a crossover, PM >= `--min-pm` and GM >= `--min-gm`
  (defaults 0, 0), or no -180 deg crossing in the sweep. `--fail`: exit 9 when a run does not
  pass or failed.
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
  transient: use `--jobs`. The `.log` has the same margins in the tables `PhaseMargin_<n>` and
  `GainMargin_<n>`. (They can differ slightly: the `.log` interpolates as LTspice does.)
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
- `--band LO,HI` a band in Hz (repeatable; default the whole spectrum but DC).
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

Those from `K` on are for two-ports, port 1 is the input. The noise rows need noise parameters in the data (a
file with a noise block, a run with `noise=1`, 4.4); the text says `noise parameters: none` otherwise. They have their own frequencies (own rows in the CSV).

**Changes** are applied in this order:

| Option | |
|---|---|
| `--deembed 1=cable.s2p` | remove a fixture from port 1. Port 1 of the file is the instrument side, `cable.s2p:2-1` turns it round. A coupled fixture for two ports: `1,2=fix.s4p:1,2-3,4`, file ports 1, 2 outside and 3, 4 at the device |
| `--embed 1=cable.s2p` | add a fixture: the exact opposite |
| `--cascade next.s2p` | connect port 1 of a two-port to port 2 of the network |
| `--renorm 75` or `50,75` | convert to other reference impedances |
| `--mixed 1-3,2-4` | differential and common mode: logical port 1 is line 1 (+) and 3 (-), port 2 is 2 (+) and 4 (-). Names: `Sdd21` differential, `Scc21` common, `Scd21` differential in, common out. The impedances become 2 z0 and z0/2. There is no default pairing: 1-2,3-4 is as common, and the wrong one gives plausible curves |
| `--ports 2,1` or `d1,d2` | keep these ports, in this order, the others stay terminated. `d1,d2` is the differential two-port, with stability and gain |
| `--from` `--to` | frequency range |

- `--export out.s2p` writes the result (`--format ri`, exact; `ma`, `db`). Mixed-mode data and
  different impedances need version 2 of the format, with a notice.
- The frequencies of a fixture must be those of the network. A fixture with much loss makes errors of the
  measurement larger, 100 times for 20 dB per side; from there on a notice tells the factor. Where the
  fixture transmits nothing the values are lost: `null`, a notice, exit 9 with `--fail`, no export.
- Fixtures and chains drop the noise parameters (a notice says so); `--renorm` converts them.

**Checks:**

| Check | Value | Limit |
|---|---|---|
| `passivity` | largest singular value of S, minus 1 | 1e-5 |
| `reciprocity` | largest `\|Sij - Sji\|` | 1e-5 |
| `symmetry` | largest change of S when the ports change places: 1 and 2, or `--symmetry 1-3,2-4` | 1e-5 |
| `causality` | share of clockwise rotation of the curves in %: an indicator, not a proof; not decided if the frequency steps are too large | 80 |

- They judge **the points of the data**. Between two points or outside the range a network can still be
  active; this command does not look there.
- All are printed. `--require LIST` (or `none`) names those that must pass, `--fail` makes a failure exit
  9. A file must pass passivity and causality by default, so give `--require none` for an amplifier;
  for a run nothing is required.
- `--limit passivity=1e-3` changes a limit. A lossless line written with 5 digits misses passivity by
  about 1e-5 from rounding alone.

JSON per run: `network`, `ports` (`name`, `z0`), `checks`, `deembed` (largest amplification, lost
points), `range` (extremes with frequencies), `data` and `noise` (the columns); `summary`: `runs`, `all_ok`.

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
  points, for a flat target that of the data.
- **Verdict**: `PASS`; `FAIL` when a point, or the straight line between two points, is above the target;
  `UNDECIDED` when nothing is above but the data does not prove it: the target goes beyond the data, Z does not exist
  somewhere, or a resonance between two points may be above. `--fail`: exit 9 unless all pass.
- **Report**: the smallest margin (target over |Z|, in dB and as a factor) with its frequency; every band above the target with
  its edges on the straight log-log line; the resonance peaks, the one nearest to the target first, with height, Q and
  width (f/Q); |Z| at 0 Hz, from the row at 0 Hz or as the resistance at the lowest frequency.
- **Peaks between two points.** A sharp resonance can fall between two points. Its height and frequency are then estimated from
  the points around it, or, if that is impossible, the two points are named. The estimate is usually within a few
  percent, but it is no simulation, so it gives `UNDECIDED` and the number of points per decade to use. Rule of
  thumb: 16 x Q points per decade show a peak within 1 %; `.ac dec 200` is right up to Q = 12. For
  `Z21` and for active networks fewer rules apply.
- **Files**: a one-port or reflection measurement at 50 ohm cannot resolve milliohms; a notice gives the uncertainty
  from the scatter of the file. Use two ports (shunt-through) for low impedances.
- JSON per run: `impedances` with `name`, `verdict`, `target` (`points`, `formula`, `range`, `covered`), `margin`, `above`, `open`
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
standard's front / duration times (not values from the standard). The 10/700 us generator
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
- IBIS-AMI programs are not run. A model with `[Algorithmic Model]` works as a plain IBIS model, with a notice:
  the eye is the one without the equalizers of transmitter and receiver.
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
- An `.ibis` or `.snp` name must not also be the name of a subcircuit: the deck is refused, rename the card.
- **Crosstalk in the package**: when the file (or a `.pkg` file next to it) has a coupled package model,
  the parts that use one `.ibis` name are the pins of one chip and couple to each other. Nothing has to be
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
Python: `fastspice.optimize(deck, param={...}, goal={...})` with the same names and rules. Four
examples are in `docs/examples/opt/`; `pdn.toml` chooses decoupling capacitors for a target impedance.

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
is read in dB; `part = "mag"`, `"phase"`, `"re"` or `"im"` reads something else.

An optimizer exploits weak goals. Also limit what you take for granted: that an oscillation is
steady (amplitude now against amplitude earlier), that the output has settled, that a current stays
in the range of the part.

**How it searches.** If all combinations of the allowed values fit into `max_designs`, it runs them
all. Else it uses the Nelder-Mead simplex method with restarts, from 6 parameters on followed by
CMA-ES. Without a goal to minimize it stops at the first design that meets all limits; with one it
stops when all limits are met and the last 50 designs per parameter (at least 100) brought nothing
better. The designs
tried depend on the study and the seed, not on `--jobs`. One design takes one run per combination
of the conditions.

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
WARNING lines name parameters without effect and other doubtful points. The best design found is
not proven to be the best possible one.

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

Options: `--max-designs N`, `--jobs N|auto|max` (default `auto`), `--seed N`, `--restart`,
`--run K`, `--tol-run K`, `--json`, `--lib DIR`, `--no-ltspice-lib`. Exit codes: 0 all limits met, 7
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
  fails or gives no value counts as bad. The interval says how sure the number is: 1,000 good boards of
  1,000 show 99.63 % or more, not 100 %. With `[yield] min` the lower end of the interval must reach
  it; "NOT DECIDED" counts as missed, and the report says how many boards without a bad one it takes
  (for 99 %: 368).
- **Error budget.** What each part does alone at its two limits, and its share of the spread. Look at
  `explained` first: near 100 % the list is complete. Below 90 % the parts act together, as in a filter
  of high Q (`bandpass.toml`: 30 %); then `--freeze 5` runs the same boards with one part exact and
  shows what that part really does. Effects within the numerical noise of the simulation are not
  ranked. "both to one side" means that the worst value may lie inside the range of that part.
- **Worst found.** The search starts at the corner the budget points to and goes on from there; with
  few parts it runs all combinations of lower limit, nominal and upper limit. It is the worst value
  found, not a proof that nothing is worse. The values are printed as a deck takes them. With
  many parts and slow decks `--starts 1` needs far fewer runs; it is reliable only while every part
  always pulls the same way.
- A range as a condition, `V1 = { min = 3, max = 6 }`, is searched like a tolerance but not drawn for the
  boards. The report then names the failing run closest to nominal: where does the circuit stop working?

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
depend on the study and the seed, not on `--jobs`. The report does not show warnings about the models of
S-parameter files and lossy lines (4.5, 4.6): they are in `STUDY.runs.jsonl` and in what `--print K` prints. Run the
deck once by itself to see them on the terminal.

Options: `--only budget|worst|mc`, `--runs N`, `--seed N`, `--freeze N`, `--starts N`, `--restart`, `--json`,
`--run K` (run K again with its waveforms: `STUDY.runK.raw` and `.log`), `--print K` (its values),
`--deck K` (run K as a deck), and the options of `fastspice run` for libraries, dialect, `--mode`,
`--option` and `--jobs`. Exit codes: 0 finished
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
| `NOTICE: core:meas:switch-spike: ...` | a transient `.meas` MAX/MIN/PP extreme sits in a switch-closure spike right after an ideal S/W switch flip; its value depends on the time step. Printed with `--notices summary` too | section 9.1 |
| `NOTICE: fsmode=fast: fast mode was removed; ...` | the deck sets `fsmode=fast` (or `1`, also `--option fsmode=1`), removed in 1.0.5; the normal engine ran | drop the option; for very large linear networks see `fs_dtq` (section 8) |
| `NOTICE: core:tran:swloc-off: ...` | once per run with `.options fs_swloc=0` when an ideal switch that closes onto a capacitance flipped: the spikes are smeared, peaks after the flips may be underestimated. Printed with `--notices summary` too | section 9.1 |
| `NOTICE: G<n> ...`, `NOTICE: G-OPPIN ...` | a guard fired and handled the case; result-neutral information | none needed; it says what was done |
| `NOTICE: core:op:...`, `NOTICE: operating point found only by the OP last resort` | the operating point needed a fallback method | check the OP if it matters (`.op`) |
| `WARNING: G16 step cut: ...` | with `.options fs_g16cut`: a logic change stayed unresolved at the shortest step the cut takes | compare with a smaller `maxstep` (below, "Logic pulses shorter than the time step") |
| `NOTICE: <key> at <file>:<line>: ...` | the front end read a value or a card differently than written, or dropped it, as LTspice does without a word (`1.5.3k` is 1.5; `.op` next to `.tran`) | check the line. Equal messages are counted (`(12 times; see the .log)`); the `.log` lists up to 10 different ones per key |
| `NOTE: ...` (`.log` only) | how the front end read a card where nothing changed (an ignored `.backanno`, `plotwinsize`) | none needed |
| `WARNING: lt:elem:K:rounded-indefinite: ...` | the k values of three or more coupled inductors are too large for each other by about their rounding (0.707107 for 1/sqrt(2)) | lower one k in the last digit |
| `NOTICE: device ...`, `NOTICE: adev:...` | a device-level note (e.g. an A-device behaviour that is measured only partly) | the note names the device and the parameter |
| `NOTICE summary: <kind>: N line(s) not shown` | `--notices summary`: N notice lines of that kind were counted, not printed | read them in the `.log` |
| `Fatal Error:` in the `.log` | the run failed (exit 1) or was declined (exit 3) | the message names the cause |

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
| `local` | this machine |
| `ssh://[user@]host[:port]` | started over `ssh` with key authentication; options `?jobs=N&mem=MIB&bin=PATH&cache=DIR&identity=FILE&os=windows\|posix&qos=utility\|background` (`os=windows` for Windows OpenSSH, with `bin=C:\path\fastspice.exe`; `qos`: see below) |
| `tcp://host[:port]` | a listening worker (`fastspice worker --listen`), port 47800 if omitted; `?fp=sha256:...` pins its fingerprint, or `?auth=none` for a `--no-auth` worker; plus `&jobs=N&mem=MIB` |

`qos=utility` runs a host's deck processes at nice 10 (macOS QoS utility, Windows below
normal), `qos=background` at nice 19 (macOS QoS background: efficiency cores, throttled I/O;
Windows idle), so a shared host stays responsive; results do not change. `local` takes it too;
a listening worker takes it as `--qos CLASS`.

The coordinator measures each host with a built-in probe deck, run once per slot at the same
time (the speed of one slot of the loaded host), and gives the long decks to the fast hosts: a
host leaves a deck to the hosts more than 1.25x faster when they would finish it sooner (after
their running decks and the decks ahead of it in the queue). The split follows each host's
share of the work, not the deck count. Decks are queued largest first (by `estimates` in Python,
else by deck plus include size), and the fast hosts take them from the front. So a fast host may
finish with fewer, longer decks than a slow host with many short ones. When file size is a poor
measure of a deck's run time, pass `estimates=` (Python) to order the queue.

At the start the coordinator prints one line per probed host with its slots and speed
(`fastspice: --hosts NAME: 6 slot(s), speed 2.600 (probe deck 0.385 s per slot)`; speed = 1 /
probe seconds per slot), and at the end one line per host with the decks whose results came
from it, their summed wall time and that sum per slot (`fastspice: --hosts NAME: 40 deck(s),
812.400 s wall summed, 135.400 s per slot (6 slot(s), speed 2.600)`). Python `run_many(hosts=)`
prints the same lines and returns the end summary as `Results.hosts`.

`--hosts` is not combined with `--jobs` (use `?jobs=` per host). `--ssh-cmd CMD` replaces the
`ssh` program and its options. `--remote-raw fetch` (default) returns the `.raw` files, `keep`
leaves them in the worker's cache, `drop` discards them.

Listening worker: `fastspice worker --listen ADDR:PORT [--allow FP]... [--authorized FILE]
[--no-auth] [--cache DIR] [--cache-max GIB] [--jobs N|auto|max] [--jobs-mem MIB] [--qos CLASS]`.
`--listen` takes an IP address and port (a bare port means `127.0.0.1:PORT`). It serves one
coordinator at a time; a second gets "busy". Only a coordinator that finished the handshake
counts: a peer that connects and stays silent, or whose key is not accepted, does not occupy the
worker, and a handshake that takes more than 15 s in total is dropped. The connection is always
TLS 1.3:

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
| many different decks | `fastspice batch`, `fastspice.run_many` in Python, other machines with `--hosts` (7) |

A run gives the same numbers in all of them, whatever `--jobs` says. Runs are independent: none starts
from the result of another one.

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
the same result. A wrong name is an error before anything runs. Details: the Python package's
README.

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
fails closest to nominal: run 15: vout 2.35
  vcc=2.4

other parts on the same boards
                       yield   good only here, only as in the deck
  as in the deck       100 %
  VOS=zero drift       100 %   0, 0: no difference
```

- **The match solves it.** All 1000 boards are good with resistors that are just as inaccurate on their own (0.5 %) but
  agree with each other within 0.02 %. Now the shunt makes up 84 % of what is left.
- **Where it stops working.** The boards run at the nominal supply; the range is searched on its own. At 2.4 V the amplifier
  runs into its supply and stops at 2.35 V. That is why the first line says `LIMITS MISSED` although the
  yield is 100 %. The report names the run, so it can be repeated.
- **The better amplifier brings nothing here:** no board becomes good or bad with it.

To look into one board, repeat its run with waveforms: `fastspice tol sense.toml --run K`, with the run number from the
report. The numbers depend on the study file and its seed only, so a colleague gets the same run K.
`--deck K` writes that board as a deck of its own, with the values typed in, to open in LTspice.

What to know: the yield is as good as your assumption about the parts (uniform between the limits by default). "Worst
found" is not a proof. An accurate operating point matters when a study compares millivolts: the deck sets `.options reltol=1e-6`.
