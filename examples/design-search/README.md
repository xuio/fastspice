# Search real circuit designs

Install the [Python wheel](../../docs/INSTALL.md#python) and run from the project root.
Each command creates a new directory. Existing directories are protected.

```sh
python examples/design-search/run.py filter out/filter --jobs 4
python examples/design-search/run.py buck out/buck --jobs 4
```

## Filter a noisy sensor input

The search simulates 360 loaded RLC low-pass networks with a 10 kΩ load.
Require gain ≥ 0.90 at 1 kHz, gain ≤ 0.08 at 10 kHz and peak gain ≤ 1.05
on a 40 points/decade grid from 100 Hz to 100 kHz. Among passing designs,
minimize gain at 10 kHz. The nominal winner in 1.0.4 was **220 Ω, 22 mH and 680 nF**.
Nine candidates passed. The winner passed all 256 additional seeded trials with
independent uniform R ±1%, L ±10% and C ±5% variation. This sample estimates
sensitivity to those assumptions. Real inductors have resistance and parasitics.

## Tune a 12 V to 5 V converter

The 54 candidates vary pulse width, inductance and capacitance at 200 kHz.
Keep outputs within 5 V ±50 mV and ripple ≤50 mV peak to peak.
Rank by average output power divided by average input power over the
40 periods from 2.8 to 3.0 ms. Two additional periods keep the measurement
endpoint inside the transient. The 1.0.4 winner used **2,140 ns, 68 µH and 22 µF**, giving
5.020 V and 6.89 mV ripple. 38 candidates passed.

Replaying that same winning deck in LTspice 17.2.4 on macOS gave 5.02025 V
and 6.88756 mV ripple. For this comparison, both simulators measured the
same 200 µs interval with a 50 ns maximum timestep.

This model uses an ideal pulse source with switch resistance, winding resistance
and capacitor ESR. Efficiency includes those losses only. It excludes gate drive,
switching and core losses. Check steady state, device stresses and a detailed
switch model before using the result in hardware.

## Use the output with an agent

Read `summary.json` for the count, version and winner. Inspect `results.jsonl`
for each candidate's parameters, measurements and decision. Smaller scores rank
higher. Never rank an error or decline. Exit 1 indicates an incomplete batch,
exit 2 indicates no passing design or an invalid invocation. The best accepted
deck is rerun before writing `best.net`. Open it in the [playground](https://xuio.github.io/fastspice/)
or rerun in LTspice with the same model assumptions.

Try this task with the [FastSpice skill](../../skills/fastspice/).

> Run the filter study with four workers in a new directory. Report the three
> passing designs with the lowest 10 kHz gain. Show the difference in peak gain.
> Then repeat with a 5 kΩ load in a separate copy. Summarize the trade-off and
> keep both winning netlists. Report any missing or invalid measurements.
