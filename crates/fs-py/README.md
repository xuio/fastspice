# fastspice for Python

Python binding of the fastspice circuit simulator (PyO3 + maturin). One abi3 wheel per platform
for CPython >= 3.9; numpy is optional.

Install from [PyPI](https://pypi.org/project/fastspice/) on macOS arm64 or Linux x86-64/arm64.

```sh
python -m pip install fastspice
```

[Run the examples](../../examples/) for parallel design screening, optimization and regression checks.
To build from source, run `pip install ./crates/fs-py` in a checkout
of the repository (needs a Rust toolchain, 1.93 or newer).

```python
import fastspice

r = fastspice.run("deck.net", vectors=["time", "V(out)"])
r.meas["t50"], r.vectors["V(out)"], r.stats["points"], r.spec_version

results = fastspice.run_many(paths, jobs=8, timeout=60)  # input order; failures are results
p = fastspice.plan("deck.net")                            # decline keys + structure hash
```

## How it runs a deck

Every deck goes through `fs_cli::job::run_job`, the CLI's own job logic (fs-cli is a library
too, `crates/fs-cli/src/lib.rs`): fs-front load, fs-core per `.step` point, fs-out
modified-trap smoothing and `.meas` via `finish_job`, with the same options. Nothing is
reimplemented here, so a result equals `fastspice -b` on the same deck: same `.meas` floats
(same function on the same data), same `.log` text (with `log=True`), vectors bitwise equal to
the `.raw` columns, same engine counters as `--stats`, same error classification (the
exceptions carry the CLI's exit code and message). No files are written (`log=True` writes a
temporary file that fs-out produces and fs-cli reads back and removes).

## API

### `run(path, *, mode="run", spec=None, vectors=None, timeout=None, lib_dirs=(), meas_precision=None, raw_double=False, log=False, raise_on_error=True, raw_dir=None) -> Result`

| argument | meaning (CLI equivalent) |
|---|---|
| `mode` | `"run"` (fast tier), `"ref"` (T0), `"check"` (both in lockstep) (`--mode`) |
| `spec` | spec version name, case-insensitive; default `fastspice.SPEC_VERSION` (FSSPEC-2; `--spec`) |
| `vectors` | `None` (only `.meas`), `"all"`, a name or a list of names (`"time"`, `"V(out)"`, `"I(R1)"`, case-insensitive) |
| `timeout` | wall seconds for this deck (library only; see Invariants) |
| `lib_dirs` | LTspice library directories (`--lib`) |
| `meas_precision` | `None` (LTspice's rule: float32 unless `numdgt >= 7`), `"f32"`, `"f64"` (`--meas-f32`/`--meas-f64`) |
| `raw_double` | vectors (the `.raw`) in double (`--raw-double`) |
| `log` | also return the `.log` text |
| `raise_on_error` | raise on failure (default) or return a `Result` with `ok=False` |
| `raw_dir` | an existing directory: also write the `.raw` there as `<deck stem>.raw` (FRA raws `<stem>.fra_<dev>.raw`), the CLI's bytes except the `Date:` line; an earlier one goes first, a failed run leaves none; `Result.raw_path` |

`Result` fields: `deck`, `ok`, `error` (class), `failure` (label), `exit_code` (what `fastspice
-b` exits with), `message` (the CLI's error text), `meas`, `failed_meas`, `vectors`,
`missing_vectors`, `stats`, `steps`, `stepped`, `mode`, `spec_version`, `decline_keys`,
`declines`, `warnings`, `notices`, `meas_diags`, `raw_double`, `meas_precision`, `tstart`, `log`,
`wall_s`;
methods `exception()`, `raise_for_error()`, `to_dict()`, `bool(r) == r.ok`.

- **`.meas`:** unstepped decks: `meas[name] -> float` (complex for AC), FAILed measurements
  absent and listed in `failed_meas`. Stepped decks: `meas[name] -> [value or None per step]`.
  Per step always `steps[k].meas` (dict) plus `steps[k].meas_errors` (`"fail: NoCrossing"`,
  `"error: ..."`). Names lower case. Values are what `.meas` computed on the values LTspice
  stores (float32 unless `numdgt >= 7`).
- **Vectors:** numpy arrays when numpy is importable (read-only views of the native buffer;
  `copy()` to modify), else Python lists (complex numbers for complex columns). Values as the
  `.raw` stores them: the axis (`time`) and every column of a double raw as float64, the other
  columns as float32 (dtype `float32`). `.ac`: the axis `frequency` is float64 (the `.raw` stores
  it complex with imaginary part 0), every other column complex128. Exception: with `tstart > 0` the `.raw` stores
  `time - tstart` (and an `Offset:` header); vectors hold the absolute time. Unstepped:
  `vectors[name] -> array`; stepped: `vectors[name] -> [array per step]`; `steps[k].vectors`.
- **Notices:** `notices` lists what the engine reported while it ran (the `NOTICE` and `WARNING`
  lines of stderr and the `.log`), whatever `notices=` prints. `warnings` holds the findings on
  the netlist; they are not repeated in `notices`. A value or card that was read differently than
  written (`1.5.3k` is 1.5) is a notice. Each entry is a dict:
  - `kind`: `"G16"`, `"G16-cut"`, `"G6"`, `"core:op:..."`, `"MEAS-DEG"`, a device key, the key of a
    netlist message (`"lt:value:trailing-dot"`) or `"other"`;
  - `severity`: `"warning"` (a possibly wrong or less accurate result) or `"notice"`;
  - `step`: index into `steps`, `None` for the whole deck;
  - `t`: time of the first event in s, or `None`;
  - `count`: number of events;
  - `message`: the line.

  There is one entry per line, with two exceptions: G16's lines of a step are one entry with the
  total count, and equal lines (or lines that differ only in their numbers and name a count) of a
  step add up. A failed simulation has the notices up to its failure (`step` may be the failed
  step). A decline, timeout, cancellation or check mismatch has none.
  `sum(n["count"] for n in r.notices if n["kind"] == "G16")` counts the G16 events of a run;
  the steps `.options fs_g16cut` repeats (`"notice"`) or leaves unresolved (`"warning"`) are
  entries of their own, `kind` `"G16-cut"`.
- **Stats:** `stats` are the counters of `deck.stats.json` summed over the steps (`points`,
  `rows`, `rejected`, `rejected_newton`, `rejected_lte`, `iterations`, `op_iterations`, `loads`,
  `solves`, `reorders`, `pivot_failures`, `lu_fallbacks`, `newton_failures`, the guard counters
  `g1` ... `g8_excluded`, `lu_iterations`, `lu_t2_iterations`, `lu_jit_compiles`,
  `lu_jit_errors`) plus `nsteps`; `steps[k].stats` per point and `steps[k].summary` (the
  `--stats` line: spec, tier, LU tier, libm shim). `fastspice.NONDETERMINISTIC_STATS` lists the
  counters that may differ between runs of the same deck in one process (the T2 code cache is
  shared, background compiles attach at a nondeterministic step); results never do. The
  stats-only counters (`valt_*`, `blend_alt_*`) are always computed, as with `--stats`. A failed
  run has no `stats` (the CLI's `--stats` failing-step counters stay CLI-only); its `message`
  is the CLI's error text without the `--stats` `step N:` line.
- **Errors:** `error` / exception (all subclasses of `FastspiceError`, with `.result`,
  `.exit_code`, `.failure`):

| `error` | exception | CLI exit | `failure` |
|---|---|---|---|
| `parse` | `ParseError(DeckError)` | 3 | `parse error` |
| `declined` | `Declined(DeckError)` (`.keys`, `.findings`) | 3 | `declined` |
| `convergence` | `SimulationFailed` | 1 | `op failed`, `timestep too small`, `rescue budget`, `fp environment`, `no analysis`, `engine internal` |
| `mismatch` | `CheckMismatch` | 5 | `check mismatch` |
| `timeout` | `Timeout` (also a `TimeoutError`) | (124) | `timeout` |
| `unavailable` | `Unavailable` | 6 | `unavailable` |
| `internal` | `InternalError` (a panic: a bug) | 70 | `internal error` |
| `io` | `FastspiceIOError` (an `OSError`), `DeckNotFoundError` (a `FileNotFoundError`) | 4 | `io error`, `not found` |

  A parse error is a deck finding of severity `error` (not understood); a decline one of
  severity `unsupported` (understood, not implemented: `lt:...`, `core:analysis:ac`, device
  declines). Findings are dicts `{key, severity, loc, message, text}`; `text` is the CLI's line.
  Invalid arguments raise `ValueError`; Ctrl-C raises `KeyboardInterrupt` after cancelling.

### `run_many(paths, jobs=None, *, <run options>, raise_on_error=False) -> list[Result]`

Runs the decks on `jobs` worker threads (default: `os.cpu_count()`-like available parallelism),
results in input order. Each deck gets its own `timeout`. With `raise_on_error=True` the first
failure in input order is raised after all decks finished.

Multi-host: `run_many(paths, *, <run options>, hosts=[...], ssh_cmd=None, exe=None, estimates=None,
progress=None, cancel=None)` runs the decks on worker hosts with the CLI's `--hosts` coordinator
(fs-cli `dist`, same host entries: `local?jobs=N`, `ssh://user@host?jobs=&bin=`, `tcp://...`).
Each worker's deck process runs the same in-memory job as a local `run_many` (fs-cli `pyres`,
result file `deck.fspy`), so every `Result` equals the local one, plus `.host`. Every host must
run this build (handshake). No deck simulates in this process unless `local` is listed (the CLI
falls back to this process for decks every host failed on; here they fail with `unavailable`).
`exe`: the `fastspice` CLI of this build for `local` (default `$FASTSPICE_EXE`, else PATH).
`estimates={path: seconds}` starts the long decks first. The split follows each host's share
of the work (measured speed x slots), not the deck count. Decks are queued largest first and the
fast hosts take the front, so a fast host may run fewer, longer decks. The coordinator prints one
stderr line per host with its slots and speed at the start, and one with its decks, summed wall
time and wall time per slot at the end. The returned list (`Results`) has that end summary as
`.hosts` (`[{host, slots, speed, decks, wall_s, per_slot_s}]`; `None` without `hosts=`). `progress(event)` runs on the calling
thread; Ctrl-C or an exception in it stops the batch (remote units killed) and raises; a set
`cancel` (`threading.Event`) returns the finished results and `cancelled` for the rest. No
`.raw` is written or transferred (vectors come in memory via `vectors=`) unless `raw_dir=` is
given: then the hosts return each `.raw` as the CLI fetches it. `run_many(raw_dir=...)` refuses
(ValueError) two decks with the same stem. A host entry's `?qos=utility|background` runs its
deck processes at a lower priority (nice 10 / 19, macOS QoS utility / background, Windows below
normal / idle; results do not change).

### `plan(path, *, spec=None, lib_dirs=()) -> Plan`

Front end plus fs-core's planner per `.step` point, no simulation. `Plan.ok`,
`decline_keys`, `declines`, `warnings`, `structure_hash` (first point), `points` (`params`,
`structure_hash`, `values_hash`, `decline`), `spec_version`. Front-end findings come first (the
CLI stops there); otherwise every point's decline, deduplicated: the CLI reports the first one
it reaches, which is the first in this list. Hashes are fs-ir `hash_structure` / `hash_values`
(`crates/fs-ir/src/hash.rs`), 16 hex digits, stable across platforms and runs.
Unreadable decks raise; parse errors and declines are results. `inputs`: the include closure
as the loader opened it (`path`, `canonical`, `sha256`, `size` per file, load order; the table
a `hosts=` bundle carries), `content_hash`: sha256 over the files' contents in load order
(paths and options excluded; equal for byte-identical deck and include files); a missing
include is not in it (the plan is a parse error); both `None` when a file of the closure cannot
be read (a missing deck, a read error, a non-UTF-8 path).

Also: `fastspice.SPEC_VERSION`, `SPEC_VERSIONS`, `__version__`.


## Invariants

- **Same results as the CLI:** the job code is fs-cli's; fs-py only converts. Tests check `.log`
  text, `.raw` bits vs vectors, `--stats` counters and error classification on the public decks.
- **Determinism:** results do not depend on `jobs`, the order of completion or the thread a deck
  ran on (each job has its own `Sim`; the only shared state is the T2 code cache, which does not
  change results). Result lists are in input order.
- **Panics never abort the interpreter:** every job runs under `catch_unwind` on its worker
  thread (plus fs-cli's boundaries around the front end, engine and output stage); a panic
  becomes `InternalError` with its location. A process-wide panic hook is chained in front of
  the existing one to record the location (per thread); it still calls the previous hook (which
  prints the panic message to stderr). `panic = "abort"` builds are rejected at compile time.
  Not catchable in Rust: stack overflow (workers get 64 MiB of stack, the CLI's main thread has
  8 MiB) and allocation failure.
- **GIL:** released while decks run; the waiting thread re-acquires it every 50 ms to check
  signals. Worker threads never touch Python objects.
- **Timeout and cancellation** (`fs_cli::job::Control`): checked before loading, before every
  `.step` point, at every Newton iteration inside the engine (fs-core `Sim::set_interrupt`:
  operating point and its homotopies, every transient step including those before `tstart`)
  and at every 8th output row, so a timeout or Ctrl-C takes effect within one Newton iteration.
  The stop unwinds out of the engine (no panic hook runs) and the job's `Sim` is dropped. The
  hook is installed only with a timeout or cancel flag and never changes a result.
- **FP environment:** worker threads inherit the creating thread's FP environment; if a library
  loaded into the interpreter enabled flush-to-zero, G0 fails the run (`SimulationFailed`,
  failure `fp environment`) instead of computing different numbers.
- **Platform:** no Unix-only APIs (temporary `.log` in `std::env::temp_dir()`, paths via
  `os.fspath`); Windows wheels: see the table below.


## Build and test

```sh
cargo build --release -p fs-cli                 # the CLI the tests compare against
python -m venv .venv && .venv/bin/pip install maturin pytest numpy
.venv/bin/maturin build --release -m crates/fs-py/Cargo.toml -o target/wheels
.venv/bin/pip install target/wheels/*.whl
.venv/bin/pytest crates/fs-py/tests   # FS_BIN_EXE_fastspice / FS_REPO_ROOT override the CLI / repo paths
```

- fs-py is a workspace member; pyo3 has `extension-module` and `abi3-py39`, so
  `cargo build/clippy/test --workspace` needs no Python. The crate has no Rust tests: the job
  API is tested in fs-cli and the binding by pytest.
- With Nix: `nix build .#fastspice-py` builds the wheel and installs the package for the pinned
  python3.
- Platforms: macOS arm64, Linux x86-64 and arm64 (manylinux2014), Windows x64 and arm64.
  x86-64 wheels need an x86-64-v3 CPU (AVX2, FMA); `import fastspice` checks the CPU before the
  native module loads and raises a clear error on an older one.
