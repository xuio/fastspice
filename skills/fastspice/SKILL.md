---
name: fastspice
description: Run LTspice-compatible netlists with FastSpice, screen batches of circuit variants, and check measurements or waveforms using its CLI or Python API. Use for parameter searches, regression checks, and parallel simulation of .net or .cir decks and .asc schematics.
---

# FastSpice

Check `fastspice --version` or `python -c "import fastspice; print(fastspice.__version__)"`.
Use the CLI and Python binding independently. FastSpice 1.2.0 and later accept LTspice
`.asc` schematics directly. Keep custom `.asy` symbols and model files with the schematic.
Inspect connectivity with `fastspice netlist board.asc`. Older versions need an exported netlist.

## Choose a run

- Keep inputs and relative includes together. The CLI writes beside each deck and removes earlier
  outputs. Use a fresh directory and distinct stems when preserving results or generating variants.
- Test one representative deck with `fastspice -b design.net`. For one deck with many
  `.step` points, add `--jobs auto`. For independent decks, run
  `fastspice batch designs/*.net --jobs auto --notices summary --jobs-report jobs.jsonl`.
  Bound concurrency with `--jobs N` and memory admission with `--jobs-mem MIB`.
- For many short decks or when only measurements matter, use
  `fastspice.run_many(paths, jobs=4, timeout=60)`. Choose the timeout per deck. Results are in
  input order. Request only needed vectors, e.g. `vectors=["time", "V(out)"]`.
  Use `fastspice.plan(path)` to check unsupported constructs before a large search.
- Use `--hosts` only with authorized workers. It copies netlists and included files. Match
  engine builds and set per-host concurrency, e.g. `--hosts 'local?jobs=2,ssh://lab?jobs=4'`.

## Search and verify

- [Study examples](https://github.com/xuio/fastspice/tree/main/examples/design-search)
  cover filter optimization, component tolerances and converter losses. Run in a new output
  directory. Compare every hard constraint before ranking. Keep rejected designs separate
  from failed simulations. Recheck the winning circuit and report model assumptions.
- For unexpected switching results, reduce the maximum time step and repeat over the same
  measurement interval. Record both results. Preserve every device and original model.
  Check the [known discrepancies](https://github.com/xuio/fastspice/blob/main/docs/VALIDATION.md).
- To confirm in LTspice on macOS, use the original deck and model paths with
  [LTspice MCP](https://github.com/xuio/ltspice-mcp). Compare identical units and time windows.

## Interpret results

1. Check every deck. CLI codes are 0 success, 1 simulation failure, 2 usage, 3 unsupported,
   4 I/O. A batch returns the first failure in input order. In parallel JSONL reports, read
   records with `deck` and `code` and match by `i`. Skip scheduler metadata. Serial runs
   can omit the report. Never reuse an earlier report.
2. In Python inspect `result.ok`, `exit_code`, `message`, `decline_keys`, `warnings` and
   `notices`. Retain the unsupported feature key rather than silently dropping a model.
3. Validate each required measurement independently. Check `failed_meas`, missing keys and
   nonfinite values. `meas` keys are lowercase. Stepped values are lists and can contain
   `None`. AC measurements can be complex. Apply the requested limits in the correct units.
4. Report simulated, declined, failed and out-of-spec counts separately. Keep the winning
   deck, parameters, measurements, version and command. Recheck it with requested vectors.
   Use `fastspice help analyze` for JSON waveform analysis.

[Install and examples](https://github.com/xuio/fastspice#install) ·
[Python API](https://github.com/xuio/fastspice/tree/main/crates/fs-py)
