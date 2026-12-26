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

## Reference run on Apple M4 Pro

The [PyPI wheel](https://pypi.org/project/fastspice/1.0.4/) ran 10,000 independent RC
transients in **1.15 seconds** with 16 workers. All 10,000 measurements passed on each
trial. The eight-worker median was within 2% of that time. For the smaller batch,
eight workers finished fastest. A single warmed-up `run()` took 4.83 ms at the median.

| Workers | 1,000 decks | 10,000 decks | Verified decks/s at 10k | Peak local RSS at 10k |
|---:|---:|---:|---:|---:|
| 1 | 0.256 s | 2.704 s | 3,698 | 786 MiB |
| 2 | 0.180 s | 1.906 s | 5,246 | 788 MiB |
| 4 | 0.138 s | 1.387 s | 7,210 | 790 MiB |
| 8 | 0.101 s | 1.171 s | 8,542 | 792 MiB |
| 16 | 0.117 s | 1.150 s | 8,695 | 798 MiB |

[All 33 trials](m4-pro-v1.0.4.jsonl) used the default command above on a 12-core
Apple M4 Pro with 24 GiB RAM, macOS 27.2.1, CPython 3.12.13, FastSpice 1.0.4 and
psutil 7.2.2. The table shows median times across three trials and the highest
sampled RSS per worker count. Each run returned measurements in memory. All
165,003 measurements passed. These absolute times apply to this small circuit
and exclude netlist generation and waveform export.

## Multiple machines

With the matching CLI on PATH, add `--hosts 'local?jobs=2'` for a coordinator baseline.
Then add an authorized worker with `--hosts 'local?jobs=2,ssh://lab?jobs=4'`.
Use the same builds on both machines. Compare distributed rows with identical counts.
These timings include worker startup, speed probes and transfer. Record the topology
alongside the results. Hostnames are omitted from JSONL and remote RSS is excluded.
