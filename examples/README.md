# FastSpice examples

Start with a [filter or converter design search](design-search/) or
[check your own decks](compatibility/) before a long simulation.
The smaller exercises below use the same two RC networks.

Run from the [repository root](../README.md#install). The CLI and Python package install
separately. All examples use local files and workers by default. Both input decks drive
a 100 nF capacitor with a 1 V step. At 100 µs after the rising edge, a 1 kΩ resistor gives
about 0.6321 V and a 2 kΩ resistor gives 0.3935 V.

| Goal | Command | Expected result with v1.0.4 |
|---|---|---|
| [Batch simulation](batch-simulation/) | `bash examples/batch-simulation/run.sh` | Two vout lines, both jobs successful |
| [Distributed simulation](distributed-simulation/) | `bash examples/distributed-simulation/run.sh` | Two host records with code 0 |
| [Python automation](python-automation/) | `python examples/python-automation/run.py` | Voltages and waveform sample counts |
| [Agent screening](ai-agent-workflow/) | `python examples/ai-agent-workflow/run.py` | JSONL, keep nominal and reject slow |
| [Parameter optimization](parameter-optimization/) | `python examples/parameter-optimization/run.py` | 1,440 Ω minimizes the error over 101 choices |
| [Monte Carlo](monte-carlo/) | `python examples/monte-carlo/run.py` | Seed 42, 59 of 100 trials in range |
| [Circuit regression](circuit-regression-testing/) | `python examples/circuit-regression-testing/check.py` | Both measurements within 100 µV of the analytic response |
| [spicelib integration](spicelib/) | `python examples/spicelib/run.py` | RawRead reports a final voltage near 0.95 V |
| [Throughput](performance-benchmarks/) | `python examples/performance-benchmarks/run.py --counts 10 --jobs 1 2` | JSONL with zero failed or declined runs |

The agent example accepts a directory argument. Supply one scalar `.meas TRAN vout` per
netlist. A design outside 0.60–0.65 V is a valid rejection. Missing measurements and
simulation errors cause a nonzero exit after all results have been printed.

Pass e.g. `'local?jobs=2,ssh://lab?jobs=4'` to the distributed script to add an authorized
SSH worker running the same build. This copies both decks to the worker.

For spicelib, install the CLI on PATH and `python -m pip install spicelib==1.6.5`.
Import [FastSpice](spicelib/fastspice_simulator.py) alongside your script and pass it to
`SimRunner(simulator=FastSpice)`. Use exported netlists and `RawRead(raw, dialect="ltspice")`.
The other Python examples use the FastSpice wheel. The benchmark also needs `psutil`.
