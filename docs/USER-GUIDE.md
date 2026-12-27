# fastspice user guide

fastspice is a headless circuit simulator for LTspice-style netlists (and the PSpice model
libraries they include). It reads the same `.net`/`.cir` decks as `LTspice -b`, writes the same
`.log` and `.raw` files, and stops with a clear reason ("declines") on anything it does not
reproduce. This guide covers every user-visible feature of version 1.

The quickest way to see it work is the browser playground,
[xuio.github.io/fastspice](https://xuio.github.io/fastspice/): the same engine compiled to
WebAssembly, running on your machine.

Contents: 1 Install · 2 Quick start · 3 CLI reference · 4 Netlist support · 5 Outputs ·
6 Messages · 7 Multi-machine batch · 8 Parallelism, determinism, environment ·
9 LTspice compatibility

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
  been re-checked on the 1.0.5 release builds. x86-64 builds need an x86-64-v3 CPU (AVX2 and FMA).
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

## 3. CLI reference

`fastspice --help` prints a one-screen overview: the commands, the common options, examples
and the exit codes. `fastspice help COMMAND` (or `fastspice COMMAND --help`) prints a
command's full options, grouped, with an `Advanced` group for the rarely needed ones;
`fastspice help analyze KIND` the options of one analysis. This section explains them.
Options apply to `run`/`-b`/`batch` unless noted. A deck file named like a command (`run`,
`batch`, `worker`, `id`, `ir`, `emi`, `analyze`, `fft`, `pulses`, `completions`, `help`) is
given as `./NAME`.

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
| `fastspice fft run.raw TRACE...` | Amplitude spectra of a `.raw`'s traces (the web view's FFT). |
| `fastspice pulses list`, `fastspice pulses write NAME` | Standard immunity test pulses (IEC 61000-4-2/-4/-5) as `.lib` subcircuits. |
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
| `.tran` `.op` `.ac` `.dc` `.noise` `.tf` | one analysis per deck, as LTspice (a second is declined `lt:analysis:multiple`) |
| `.four` (`.fourier`) | Fourier table in the `.log` |
| `.meas` (`.measure`) | FIND/WHEN/DERIV, MAX/MIN/PP/AVG/RMS/INTEG, PARAM, RISE/FALL/CROSS/LAST/TD |
| `.step` | parameter sweeps with `list`, linear, `dec`/`oct` |
| `.fra` with `@` devices | LTspice frequency-response analysis; also writes `deck.fra_<n>.raw` files |
| `.param` (`.params`) `.func` | expressions, user functions |
| `.include` (`.inc`) `.lib` `.hdl` | `.lib` file sections; `--lib` adds search directories |
| `.loadbias` | reads the file as `.include` does, which is what LTspice does: its `.nodeset`/`.ic` lines (and any other card) act |
| `.model` `.subckt`/`.ends` `.global` | |
| `.options` (`.option`, `.opt`) | LTspice option keys; an invalid value declines `lt:option:<key>:invalid` |
| `.ic` `.nodeset` `.temp` `.save` `.print` | without `uic`, `.ic` holds its nodes in the operating point and the first transient step releases them. A fast release is resolved. `.print` items follow LTspice's rules (some patterns declined `lt:print:item`) |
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
| B | behavioural source `V=`/`I=` (functions below) |
| D | diode, LTspice ideal diode |
| Q | BJT (`NPN`, `PNP`, `LPNP`) |
| J | JFET (`NJF`, `PJF`) |
| M | MOSFET: level 1, 2, 3; BSIM3 (level 7, 8, 49); BSIM4 4.6.1 (level 14, 54); VDMOS |
| S W | voltage/current-controlled switch (LTspice `SW`/`CSW`, PSpice `VSWITCH`/`ISWITCH`) |
| T | lossless transmission line |
| X | subcircuit |
| A | LTspice A-devices (below) |
| N | Verilog-A module via `.hdl` |

Other letters (e.g. `U`, `O`, `Z`) are declined: `lt:elem:U ... element type U is not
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
    `lt:elem:<D|Q|J|M>:extra-value`. It is declined with the same key when parameters follow it or
    when it follows the area.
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
with `lt:adev:<DEV>` or `lt:adev:<DEV>:<param>`.

Behavioural expressions (`B` sources, `{...}` parameters, `.func`): `abs sqrt exp ln log log10
sin cos tan asin acos atan atan2 sinh cosh tanh asinh acosh atanh hypot min max limit pwr pwrs
pow sgn u stp uramp int floor ceil round buf inv uplim dnlim ddt sdt idt delay absdelay table
if`, the arithmetic, comparison and logic operators, `time`, `V()`, `I()`.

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

## 5. Outputs

An output never overwrites its input: when an output path (`.log`, `.raw`, `.stats.json`,
`--raw-stream`, `--jobs-report`, or `--bin` of `fft` and `analyze stft`) is an input deck or the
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

Two ways around it:

- Connect a 0 V source from the measured node to an otherwise unused node: `VRAW out out_raw 0`. The
  nodes of independent voltage sources are not blended, and the simulation itself does not change.
  This was measured with fastspice only, not with LTspice.
- Set a smaller maximum time step (`.tran 0 50m 0 100n`).

`.options method=trap` and `.options plotwinsize=0` do not change the blending.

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

Kinds: `settle`, `stats`, `jitter`, `stability` (AC), `stft`, `distortion`, `noise` (transient or
`.noise`), `power`; `fastspice analyze KIND --help` lists the options of each.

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

`stability`: loop / AC stability metrics of the AC sweep of a `.raw` (or of a deck simulated
first), per `.step` run.

```
fastspice analyze stability loop.raw "V(x)/V(y)" --min-pm 45 --min-gm 10 --json
fastspice analyze stability amp.raw "V(out)" --input response --bw-drop 3
fastspice analyze stability ldo.raw "-V(fb)/V(inj)" --from 10 --to 10meg --fail
```

- SIGNAL is the loop gain T (default) or, with `--input response`, a response. `A/B` is the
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
- Exit code 4 also when the raw has no AC sweep.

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

## 6. Messages

fastspice writes LTspice's own warnings where LTspice does, and its own lines on stderr:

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
- **Memory:** `--jobs-mem` bounds parallel work, `--rows-mem` spills long transients to a
  temporary file.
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
