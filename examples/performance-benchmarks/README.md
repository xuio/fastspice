# How many designs can I check per second?

Install the [Python wheel](../../README.md#install) and `python -m pip install psutil`.
From the repository root on an idle machine, run

```sh
python examples/performance-benchmarks/run.py > results.jsonl
```

The default run measures single-deck latency, then 1,000 and 10,000 independent transients
at 1, 2, 4, 8 and 16 workers. Each configuration runs three times after a local warm-up.
Report the median seconds and verified designs per second per configuration, CPU model,
OS, build, and any CPU limits. The script emits every trial and exits nonzero if any
measurement fails verification. Use `--counts 1 10 --jobs 1 2 --repeat 1` for a smoke test.

Each deck varies the [RC step](../batch-simulation/nominal.net) resistance by 0.1 Ω
starting at 1 kΩ. The script compares the measured output at 101 µs with the analytic
response for an ideal step at 1 µs. A 100 µV tolerance accounts for the 1 ns rise time
and interpolation. Failed counts include missing and inaccurate results. Declines are
separate. This workload measures short simulations where overhead matters. The
[long transient benchmark](../../README.md#performance) exercises different workloads.

Timing includes reading inputs and returning measurements through the Python API.
Deck generation, validation and writing the JSONL are outside the timed interval.
No raw files are requested. Local RSS is sampled every 10 ms across the process tree.
It includes the Python runtime and cached memory, may double-count shared pages and
can miss brief spikes. Use separate invocations to isolate memory usage.

## Multiple machines

With the matching CLI on PATH, add `--hosts 'local?jobs=2'` for a coordinator baseline.
Then add an authorized worker with `--hosts 'local?jobs=2,ssh://lab?jobs=4'`.
Use the same builds on both machines. Compare distributed rows with identical counts.
These timings include worker startup, speed probes and transfer. Record the topology
alongside the results. Hostnames are omitted from JSONL and remote RSS is excluded.
