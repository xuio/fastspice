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

## FastSpice and LTspice on the same three circuits

[compare.py](compare.py) times both CLIs on the [public transient decks](../../tests/decks/bench/tierl/).
Use the release CLI and your own installation of LTspice. Each simulator must report
one thread in its log. On a Mac with both installed, run from the repository root.

```sh
python examples/performance-benchmarks/compare.py \
  --ltspice /Applications/LTspice.app/Contents/MacOS/LTspice \
  > comparison.jsonl
```

Pass `--fastspice` or `--ltspice` to select an executable outside PATH.
The script starts a fresh process for every run. It measures wall time around
`-b`, including startup, reading the deck, simulation and writing the waveform
and log. It alternates which simulator goes first on each trial. Both get the
same input bytes in separate temporary directories.

The script requires a nonempty raw file and every named measurement. Compare
the values in the JSONL separately. For each deck, divide LTspice’s median
time by FastSpice’s median time. Each deck has equal weight in the geometric
mean of the three ratios. This measures a different workload from the Python
batch above.

### Public transient results

[All 18 timed runs](transients-m4-pro-v1.0.4.jsonl) used FastSpice 1.0.4 and
LTspice 17.2.4 on a 12-core Apple M4 Pro running macOS 27.2.1. The native CLI
came from the macOS arm64 release archive. The amplifier results used the v1.0.4
deck with `I(VTA)` added at the start of its `.save` line; since v1.0.5 the deck
itself saves that current, at the end of the line. The programs ran sequentially,
each on one thread. Other applications were active on this laptop. Timings
varied, so the results include all three trials for each engine and circuit.

| Circuit | FastSpice median | LTspice median | Speedup |
| :--- | ---: | ---: | ---: |
| [CMOS filter bank](../../tests/decks/bench/tierl/tl_filtbank_b3.net) | 11.95 s | 39.56 s | 3.31× |
| [Class-AB amplifier](../../tests/decks/bench/tierl/tl_classab_bjt.net) | 14.71 s | 38.88 s | 2.64× |
| [Bipolar PLL](../../tests/decks/bench/tierl/tl_pll_bjt.net) | 13.38 s | 27.77 s | 2.08× |

![FastSpice and LTspice wall times for the three public circuits](../../docs/img/transients.svg)

The [12-circuit benchmark](../../README.md#performance) used FastSpice 1.0.0,
an Apple M4 and the best of three runs. This separate test uses
FastSpice 1.0.4 on the public subset with a different CPU and median timings.

### Measurement differences

All 20 named measurements were present and repeated across the three trials
within each simulator. The table shows selected results from the logs.

| Measurement | FastSpice | LTspice |
| :--- | ---: | ---: |
| Filter bank RMS output, band 5 | 0.356784 V | 0.356523 V |
| Amplifier channel 1 RMS | 10.7003 V | 10.699 V |
| Amplifier RMS supply current | 3.88975 A | 3.8897 A |
| PLL duration of 100 cycles | 793.648 µs | 793.651 µs |
| PLL average control voltage | 7.42217 V | 7.42617 V |
| PLL average differential detector voltage | 21.6004 mV | 1.7414 mV |

The PLL's `pdd_avg` is the mean of `V(pdp)-V(pdn)` from 40 to 50 ms.
The difference of **19.859 mV** is large relative to this near-zero signal.
Most of it is not a simulation error: both programs smooth the output before `.meas`,
which changes such a small average ([user guide, section 5.4](../../docs/USER-GUIDE.md#54-meas)).
With a very fine time step fastspice converges to **-7.4 mV**.
Inspect the raw traces if your design depends on detector offset. This
comparison records runtime and the requested scalar measurements. It does
not establish full waveform equivalence.
