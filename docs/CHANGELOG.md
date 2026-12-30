# FastSpice changes

[All releases and checksums](https://github.com/xuio/fastspice/releases)

## [1.2.0](https://github.com/xuio/fastspice/releases/tag/v1.2.0) · 31 December 2026

The main theme is EMC: one plan file tests a board for emission and immunity, says where a problem comes from and works out a
filter. New besides: harmonic balance, coils on a magnetic core, eye tests for memory interfaces and data links, circuits written in Python.

**If you used 1.1.0, read two sections first:** "Changed defaults and results", and "Corrected results of 1.1.0". Some functions that were
new in 1.1.0 could give a wrong number or a wrong PASS without a message.

### New: EMC

**Test plans: `fastspice emc PLAN.toml`**
- One plan puts the test networks at the ports of a board, runs every test at every level and says PASS, FAIL, ESTIMATE, INCOMPLETE or
  NOT RUN, with the margin. It compares variants of the board and can search the lowest failing level.
- Immunity: burst, ESD, surge, ring wave, damped waves, voltage dips, magnetic fields, conducted and radiated RF, common-mode and
  differential-mode tones, and a disturbance of your own. Emission: conducted, disturbance power, radiated (estimate), harmonic currents, flicker.
- Pulses and magnetic fields are stepped through the phases of the mains or of the board's clock, so a weak moment is not missed. For tones it
  looks for resonances of the board between the test frequencies and tests at their peaks, too.
- PASS needs a board that rests at the end of the run. One that still moves is watched longer, then INCOMPLETE with the name of the signal.
- Limits, levels, networks and the lists of the presets are compared with the text of the standards; what a standard leaves open is named as
  own choice. Conducted emission on a mains port starts at 9 kHz with `limits = "iec61000-6-3"` (IEC 61000-6-3:2026).
- Vehicle tests are not included. A simulated PASS does not replace the test in a laboratory.

**Where does this emission peak come from? `--explain PORT@FREQ`**
Names the sources of one reading with their shares, the way to the receiver, and whether it is the switching, one edge or a ringing after it. Then
it runs the test again with single parts 10 % larger, so the effect of a part is measured. No answer for noise behind a mains
rectifier; when the sources do not add up to the reading within 1 dB, it says so and names none.

**Why does this immunity test fail? `--explain PORT`**
Takes the lowest level that fails and says which part reacts first, over which parts the disturbance gets there, and what twice the value of a part
does. Made for clamps, regulators, sensors, logic inputs and interfaces. Parts that switch all the time, as in the control loop of a converter,
are not judged, and then there is often no answer.

**A filter for a DC port: `--filter PORT`**
Works out one EMI filter from the emission test (X capacitor, common-mode choke, coil, damping, E6 values; Y capacitors if you allow them), writes the
deck with it and runs the whole circuit again; only that run gives the verdict. If one stage is not enough it takes two. Checked on one board
only for two stages. The stability of the converter behind the filter is only calculated: the emission run cannot show it. Coils that
saturate and the layout are not included. Not for mains ports.

**How many boards of a series pass? `--boards 50`**
Give the parts tolerances (`[tolerance]`, as in `fastspice tol`), and every random board goes through the whole test: share of good boards with its range, spread of the
margin, the frequencies that decide, and the parts whose value goes with the margin. `--board 31` shows one of them. On a circuit with a known formula, 24 boards
agreed within 0.05 dB. It costs N times the normal test. Not in Python and not in the browser.

**Tuning a board: `--tune`**
Change a part, run, look, change again: the cases with the least margin in the last test run first, and the command ends at the first FAIL. A PASS still
needs every case. In Python `tune=True`; also for `fastspice ddr`.

**Which parts are too ideal? `--check-parts`**
Gives capacitors a series inductance, coils a winding capacitance and nodes a capacitance to the ground plane, one at a time with typical values, and names those that would
spoil the emission result. When it finds nothing, that is no proof: supply and ground wires, diodes and switches are not looked at.

**A measurement beside the simulation: `--measured scan.csv`**
Puts a trace or a list of peaks from the laboratory beside the simulated spectrum, line by line, also when the real clock is up to 3 % off. A `[fit]`
table then looks for up to four unknown values, such as strays, and says which of them the measurement really fixes. It reads any text table with
frequency and level; tested with files written after instrument manuals, not yet with a file from an instrument. In calculated cases about 2 of
100 values called FIXED were outside their range, with a coil missing in the deck up to 18 of 100. The verdict stays that of the simulation.

**Inputs that an ADC samples: `sample = { rate = "1meg", average = 16 }`**
A tone near a multiple of the sampling rate becomes a slow error that no averaging removes. In a `[pass.NAME]` table, `shift` is now how far a reading can be off,
in volts or LSB. The largest error agrees with LTspice within 0.2 %. Away from a multiple a FAIL can be too strict. Pulses are not judged with it.

**Bursts and load steps that come rarely: `fastspice emi --every 100m`**
Simulate some milliseconds with the event in it, and the receiver reads as if it came every 100 ms; in a plan the key is `every`. Everything that happens in that time has
to be in the window. Clicks (CISPR 14-1) with their higher limits are not covered, and mains ports not in a plan.

### New: circuits and analyses

**Harmonic balance (`.hb`): the settled state under RF, without simulating the start**
- For what `.tran` is slow at: tones close to each other, high Q, long bias time constants. `.hb 100Meg 110Meg order=15,3`, sources `TONE(100Meg dbm=-10)`,
  results with `.meas hb` (THD, GAIN, DBM, IP3, IP2, P1DB) and `.print hb`.
- Small signals and noise while the large signal is on: `.ac ... hb`, `.noise ... hb`, loop gain. Large-signal S-parameters: `.net V1 V2 hb`.
- Oscillators: `.hb 10Meg osc=V(tank)` finds frequency, amplitude and harmonics, `.noise` the phase noise in dBc/Hz. Not yet: other tones beside
  an oscillator, small signals on top of it.
- Every solution is checked with twice the harmonics, and for stability; a doubtful one gets a WARNING with numbers. `save` and `start=FILE` keep and reuse a
  solution, `fastspice level` finds the level at which a result crosses a limit, `tol` and `opt` take `.meas hb` results as goals.
- Refused by name: switches with hysteresis, most A-devices, IBIS and Verilog-A parts. A PWM regulator needs a comparator with a small width
  (`docs/examples/hb/regulator.cir`). For hard switching `.tran ... steady` stays the better way.

**Circuits written in Python: `fastspice.Circuit`**
Build a circuit with one method per part (`c.R("in", "out", "4.7k")`), or load a deck, change values, open a connection to put a part in, and save it as an ordinary netlist.
It goes where a deck path goes today: `run`, `run_many`, `Study`, `tolerance`, `optimize`, `emc`, without temporary files. An error names the line of your script, and a node with
one connection only gets a warning. `c.card("...")` takes any other card. Not included: drawing, and changes inside a `.subckt` of a loaded deck.

**Coils on a magnetic core with hysteresis: LTspice's `Hc= Bs= Br= A= Lm= Lg= N=`**
Chokes and transformers that saturate, with remanence and core loss: inrush current, flux that walks away. Loops centred on zero agree with LTspice. For small loops on top of a
DC bias the path stays within about 5 % of the swing of LTspice's, and the loss can be up to 1.6 times LTspice's; the log says when it matters. Not in `.hb` and not with `K`.

**Memory interface test: `fastspice ddr PLAN.toml`**
Sends bit patterns over all data lines and strobes at once and says PASS, FAIL or INCOMPLETE per line: eye width and height, set-up and hold, your mask. Every case runs with the
real supply network and with an ideal one: the difference is what the supply costs. `[errors]` estimates the error ratio under supply noise, crosstalk and reflections;
noise and jitter of the receiver are numbers you give. An example with invented chips is in `docs/examples/ddr`.

**Eye of a fast data link: `fastspice link PLAN.toml`**
Says in seconds how open the eye is in the worst case and how often a bit is wrong, also at 1e-12, with neighbours, equalisers, noise and jitter. The channel is a deck or an S-parameter
file. It must be linear, which the command tests, and the data have two levels (no PAM4); nothing is tuned for you. Equalisers can also be IBIS-AMI models, on Windows x64 and
Linux x64 (glibc 2.17 or newer). This was tested with our own models only, on Linux x64 and on Windows 11 with x64 emulated on an ARM computer, not yet on an x64 Windows PC or with a chip maker's model. Such a model is a program that runs with your rights: it starts only after `--trust`, and only its first part is used.

**Settle once, run many variants from there (`.tran ... save`, `start=`, `then=`)**
- A converter settles over many periods, a load step is over in a few. In one deck: `.step` with `.tran 0 50m 0 100n steady then=200u`. In a file: `save` and
  `start=FILE.fst`. In Python: `s = fastspice.settle(deck)`, then `s.run(...)`. `phases=8` starts every variant at eight places of the period.
- 32 load steps of a converter ran 14 to 19 times faster on one thread and 5 to 8 times on four, against whole runs that settle first.
- Values may change between the runs; a new or missing capacitor, coil or transistor is refused by name.

**LTspice schematics directly: `fastspice -b board.asc`**
Every command that takes a deck also takes a schematic, with blocks, buses and own symbols. On 7,597 public schematics the same pins are connected as in LTspice's own
netlists. Symbols come from your LTspice installation or `--lib DIR`; the basic parts work without them.

**IGBT: `Z1 c g e model` with `.model name NIGBT(...)`**
The Hefner model with the parameters of LTspice's help: tail current, gate charge plateau, breakdown, noise. Reference is LTspice 26. A `PIGBT` is the mirror image of the
`NIGBT`; LTspice 26 gives other values for it at high voltage. Not in `.hb`.

**Time delays in transfer functions, and files**
- `laplace=` takes `exp(-s*T)` in `.tran`: dead time, computing time and the zero-order hold of a digital controller. `B` sources take `laplace=`, too.
- `wavefile="in.wav"` plays a sound file, `.wave` writes one. `.savebias` and `.loadbias` keep an operating point. `.step param x file=values.txt`
  takes the values from a file.

**Several machines**
- `fastspice tol` and `opt`, and `Study`, `tolerance` and `optimize` in Python, take `--hosts` or `hosts=`: the runs go to the machines, the study stays here, the
  report is the same. A lost machine is replaced by another one.
- Several scripts can use the same machine: with large decks they share its cores. A listening worker serves up to eight coordinators. A local host in Python
  needs only the wheel.

**Smaller additions**
- `.print parts`: power, voltage and current of every part, for `.hb` and `.tran ... steady`.
- `.options fs_noiselin=1`: channel noise of MOSFETs and JFETs in the linear region also in `.noise`. The default keeps the results of LTspice.
- Warnings about floating nodes and model parameters are now in the log of every analysis.
- `fastspice emi`: a slow beat between two lines that the recording is too short for is INCOMPLETE, or a NOTICE when it is only a little short.
- `.tran ... steady` gives fewer false warnings that the result depends on the time step.
- `B` sources: a short window like `if(time>1m & time<1.01m, ...)` with constant times is no longer stepped over.
- Runs that crept forward with the smallest time step get out of it in more cases. Large `.step` runs need less memory.
- An S-parameter file that has to be refused gets a message that names the two points between which the fit fails.

### Changed defaults and results

- **`.tran ... steady` computes the settled state** where it can, tests it, and goes on from there. Mean and RMS values change by up to 0.07 % (the tolerance is 0.1 %). Single runs
  can take longer. A circuit with several settled states can end in another one; in 113 test runs none did. `steady wait` is the old way. `emc` does the same for tones.
- **`.options fs_bedge` is on:** a comparator written with a narrow smooth edge, such as `limit()` or a steep `tanh()`, now switches at the right instant. In a closed PWM regulator the
  answer was up to 4 times wrong. Such regulators need 20 to 40 % more time points. `.options fs_bedge=0` is the old way. Sources with `ddt()`, `idt()` or
  `delay()` are left out.
- **The optimizer goes along slopes** when a study has only limits and nothing to minimize. It can end at another design that meets the limits. `method = "simplex"` is the old way.
- **Quasi-peak in `fastspice emi`** now meets the pulse table of CISPR 16-1-1 in all bands. Steady lines read the same, fast pulse trains up to 0.7 dB less, slow ones (20 Hz and
  below) up to 1.6 dB more in band B and 2.2 dB more in bands C and D. `--qp-model exponential` is the old detector.
- The current of a coil now contains the current of its default damping, as in LTspice.

### Known limits

- **Pulse peaks:** a narrow peak can read too low at the default accuracy. `emc` now looks twice: a peak between 0.5 and 1.1 times its limit is run again with a finer
  tolerance, and that reading counts. In an ESD the voltage right at the port was then within 0.4 % on 48 boards; a value printed without the second run can be up to 9 % off
  there. A peak that the first run misses altogether is still not found, and 1.4 % of our readings change with every accuracy. If
  such a part matters, put `.options reltol=1e-5` into the deck.
- **Very fast ringing in a long simulation:** after a corner of a source the first time step is at least 1/100,000 of the largest one (the stop time / 1024 when none is
  given). In a 2 ms run a ringing of 90 ps right after a pulse read up to 5 % wrong, with 1.1.0 too. Give a largest step in `.tran` (100 ns there: within 0.2 %).
  The ESD and burst tests of `emc` set it themselves in their second look.
- **Emission lines:** down to 40 dB below the limit they were within 0.4 dB of a run with tight tolerances. Lines below 0 dBuV can be wrong by more.
- **A diode with recovery (`TT`)** that is switched off hard, with neither a snubber nor the capacitance of the parts in the deck, has no reliable emission level.
- **`fastspice emi` on an ordinary `.raw`** can show false lines, or read a line too low, when the circuit makes narrow spikes, because that file is smoothed as LTspice's is. The emission
  tests of `emc` read the values as solved. Two ways round it: `.options method=gear`, or a 0 V source at the measured node.
- **Eye of a data link:** jitter of the sender gives every edge a random time of its own, and in 53 checks the error ratio was within 1 % of an exact calculation. Jitter that several
  edges share (a slow drift, a disturbed clock) is not in it. With jitter of the sender there may be 6 `taps` at most, and with an IBIS-AMI model there is no error ratio: a limit for
  it gives INCOMPLETE, height and width are judged as always.
- **Estimates only:** radiated tests, air discharge and dips on a DC supply (`dc-dips`) never say PASS or FAIL. The corrected print of IEC 61000-6-3 is not compared yet.
- A converter that makes its own clock, without a clock source in the deck, is tested with pulses at one phase only.
- A converter with a very small input resistance swings with the 50 uH of the V-network; then there is no emission reading, and the message says so.
- The optimizer finds the nearest answer; far starts, for example of a control loop, stay hard.
- A resonant line without any loss can grow very slowly in `.tran` (2.04 to 2.25 V in 480 delays). A loss of 0.1 % of the line impedance stops it.
- The models of some large S-parameter files still take more than a minute to make.

### Corrected results of 1.1.0

Independent checks found the errors below; they are corrected. **If you used one of these functions, please run the check again.**

**Emission check (`fastspice emi`): a PASS could be wrong**
- A line above half the reduced sample rate could hide a line in the band, or make one that is not there.
- A line next to a step of the limit was compared with the wrong side of the step.
- A burst at the start of the recording was partly faded out; the result depended on where it was.
- The average of a steady line read up to about 1 dB too low when it did not fit a whole number of times into a very short window (seen at about 0.56 ms).
- Lines near half the sample rate read up to 6.9 dB too low.
- The number of rows asked for (`--rows`) decided which lines were measured exactly.
- A coarse `--scan-step` left out most of the band and still said PASS.
- With only one detector (`--det qp` or `--det avg`) the verdict covered both limits.

**Tolerance study and optimizer (`fastspice tol`, `fastspice opt`, `analyze stats`)**
- Boards whose measurement gave no number were counted as good.
- The worst case could miss a corner: with several conditions, or with a part that has no effect at nominal.
- A goal with `db()` inside `if()`, `log10()` and similar was converted to dB twice.
- A supply given as a range got its tolerance added in another way than the same values as a list.
- `analyze stats` read results of `.ac` measurements twice as dB, also phases and real parts.
- The list of bad boards showed a condition that was not simulated, and "fails closest to nominal" was only the end of the range.
- Very small effects of a part were taken for numerical noise; `--freeze` could choose conditions; a constant result got a process capability.

**Supply impedance (`analyze impedance`)**
- PASS was possible although the impedance was above the target: at a step of the target, between a zero and the next point, beside an undefined
  point, and between coarse points with two resonances.
- Q and width of a resonance were those of the ideal resonance, not of the curve.
- With few points per decade, a peak between two points passed when its estimate was just below the target, and the smallest margin left it out (16.2 dB
  instead of 5.8 dB in one example).

**Loop gain and stability**
- `.loopgain` with too few points per decade gave a phase margin that could be wrong by a full turn.
- With several crossings the gain margin named the smallest amount instead of the lowest one.
- `.fra` with `.step` gave an infinite gain margin when the gain stays below 0 dB.
- `analyze stability --from` at a point of the sweep shifted the bandwidth.

**S-parameter files**
- A file without a row at 0 Hz of a large capacitor to ground was taken as a short at DC; with different port references it became a DC transformer.
- An ideal line leaked about 67 Mohm to ground in `.tran`. The error of a line model was checked in the wrong port reference.
- Noise: `active=1` was overruled for a small gain, `.fsmodel` lost the noise data, impossible noise data were accepted, the noise figure near a shunt was 0 dB.
- `analyze sparam`: stability factor and gain close to an open, `--renorm` on mixed-mode data, the warning of the de-embedding, the causality check of coarse
  files, smallest and largest values with exact zeros.
- The resistance at 0 Hz of a part of some milliohms now comes with its uncertainty.

**Lossy lines, IBIS, eye diagram**
- `W` lines from a table: `.ac` did not follow the rows of the table.
- `W` lines: the dielectric loss at low frequency was too small; a vertical step of a PWL source was not counted when the frequency range was chosen.
- IBIS: transit time of a terminator, pin currents with a package, supply current of ECL outputs, pad capacitance to the supply, two components under one
  `.ibis` line, thresholds of a differential receiver.
- Eye diagram: a decision feedback that can hold wrong decisions for ever was shown as open; opening, mask and jitter with an irregular clock or a time window.

**Other**
- `fastspice pulses surge-cwg` and `surge-cdn-*`: the current of the surge generator swung back too far, by 37 % of its peak into a short and 49 % through 18 uF;
  IEC 61000-4-5 allows 30 %. It is 12 and 26 % now; peak, front and duration were right. Files written with 1.1.0 keep the old values: write them again.
- `.tran ... steady` could stop before a late source with a frequency of 0, and too early when a cable or a delay is longer than about 40 periods of the signal;
  the output was then 0 V or half of its value.
- `E` and `G` sources with `laplace=` whose input expression contains a constant, such as `V(a)+1`: `.tran` started from an output of 0 instead of the settled one
  when all sources of the circuit are 0 at the start.
- The first transition of a comparator, and a flip of an ideal switch in the very first time step, were not placed exactly.
- `analyze settle` with a clock that changes, `analyze distortion` at half the sample rate, `analyze noise` at the ends of a band.
- `max()`, `min()` and comparisons in `.ac` measurements ordered negative levels by their size.
- In `.tran`, `.dc` and `.op` measurements the `db()` of a negative value was compared by the wrong number in `max()`, `min()`, `limit()`, `if()`, `abs()` and in
  `MAX`/`MIN` over a wave: with -0.1 V, `max(db(V(out)),-60)` gave -60 instead of -20. A sample that is exactly 0 gave no number, so `db(V(out))<-40` was false there.
- Stepped runs: when the order of the nodes or devices changed from one step to the next, the waveform file showed voltages or currents of the later steps under each
  other's names. Seen with a switch model whose `Lser` is stepped from 0, with a stepped `enabled=` of an `@` source for `.fra`, and with `.dc temp`.
  Measurements of `.step` runs were right.
- The current of a part with a dot in its name (`R_a.b`) was missing from the results. `.save V(c*)` was refused when a part's name starts with c.
- `.meas` reads all port currents that the raw file has. `.meas noise` knows the column `gain`, as LTspice does.
- `.noise` with a `.step` that adds a node inside a part (for example a series resistance stepped from 0) stopped with an error.
- `m=` and `temp=` on a switch are named as ignored.
- `analyze power`, Class C lamps from 5 to 25 W: the second way to pass could be refused although the current meets it, when the current lags a little.

### Speed

- **Settled state:** 47 converters, supplies and amplifiers with `.tran ... steady` take 27 s together instead of 47 s.
- **Optimizer, limits only:** over 192 starts the median went from 160 to 13 designs, and the limits were met 182 times instead of 176. 14 searches needed more designs.
- **Many large decks at once:** `--jobs 4` takes about 18 % less time.
- **The second look at pulse peaks** costs about 6 % more time over 208 test plans; no verdict of these changed.
- **Long simulations** run at about the speed of 1.1.0: 12 long circuits take the same time on average (0.1 % less), from 2 % less to 3 % more; Apple silicon, one core.
- **Browser:** the WebAssembly engine takes 1.5 times (Chrome) to 2.5 times (Safari) as long as the native program; with 1.1.0 it was 1.9 to 4.0 times.
- The programs are built with profile-guided optimization (PGO). Speed against the same source without PGO, on circuits that were not used for the training:

| Platform | Speed-up from PGO (geometric mean) | 95 % range |
|---|---|---|
| Linux x86-64 | 1.139 | 1.136 to 1.140 |
| Linux arm64 | 1.070 | 1.045 to 1.096 |
| macOS arm64 | 1.082 | 1.075 to 1.088 |
| Windows x64 | not measured | |
| Windows arm64 | 1.090 | 1.066 to 1.114 |

The Python wheels are built without PGO: a run inside Python needs 17 to 20 % more processor time than the command line program on Linux x86-64, and 1 to 3 % more on macOS.

### Packages

- Command line programs for the five platforms of the table, Python wheels, the npm package and the browser playground.
- The magnetic core coil and `fastspice ddr` are in all of them, `fastspice link` in the command line programs. The crates and a build from source do not contain
  these three and say so by name.
- For IBIS-AMI models keep the program `fastspice-ami` beside `fastspice`; it is in the archives for Windows x64 and Linux x64.

## [1.1.0](https://github.com/xuio/fastspice/releases/tag/v1.1.0) · 28 December 2026

New: S-parameters in and out (`.net`, Touchstone files as parts, de-embedding, mixed mode),
lossy coupled lines, an optimizer (`fastspice opt`), tolerance studies (`fastspice tol`),
eye diagrams, a loop gain probe (`.loopgain`) and the drivers and receivers of IBIS files as
parts. `.fra` runs with `.step`. More LTspice example circuits are accepted.
In `.tran` an S-parameter file runs if a model follows it within 3 %; above 1 % the log
warns. `maxerr=` on the `.snp` card changes the limit (0.01 to 0.1). Files without a value
at 0 Hz and files with gain run too, with a warning that says what was assumed. A warning
also comes when the column heading names another frequency unit than the option line, and
when a file without an option line has one in its comments, which is then used.
The `.tran` models of S-parameter files and lossy lines are kept between runs in the user's
cache folder (`fastspice/models`, at most 512 MB). `--model-cache off` or
`FASTSPICE_MODEL_CACHE=off` turns this off. `fastspice snp part.s4p -o part.fsmodel` writes
such a model as a file that a `.snp` card takes in place of the S-parameter file.
`fastspice snp part.s4p -o part.lib` turns an S-parameter file into a subcircuit of ordinary
R, C, E and G parts that runs in LTspice, ngspice and FastSpice.
`.tran ... steady` ends a run when the circuit repeats itself from period to period and
keeps the last 10 periods. `steady nodiscard` keeps all rows, `.options sstol` sets the
tolerance. The log says when and why the run stopped, or why it went on to the end.
Comparators written as behavioral sources (`V=if(V(a)>V(b),1,0)`) switch at the instant of
the crossing, not at the end of the time step. Results of such circuits change slightly
against 1.0.5. Most need 1 to 2 % more points, long runs in which many such sources switch
all the time 60 to 90 % at worst; `.options fs_bloc=0` restores the old behavior.

Fixed: `RCO` and `QCO` of bipolar transistors scale with the area. Recheck circuits whose
BJT model gives `RCO` and whose transistor has an area other than 1. The moment at which an
ideal switch turns on or off is now found inside the time step. Results of circuits with
ideal switches can change slightly. This resolves the boost converter discrepancy of 1.0.5.
The operating point of a circuit with a very high gain in a feedback loop could be wrong
without a message. Recheck circuits with B, E or G sources, OTA parts or Verilog-A amplifiers
whose gain is about 100,000 or more. A very few circuits with an extreme gain and no
capacitance now stop with a message in `.tran`.

Playground and examples:

- Connected the editor, gallery and optimizer. Run 100, 1,000 or 10,000 simulations
  across seven circuit studies or a custom netlist. Compare worker counts, pin a
  waveform and export measurements, a Python script or instructions for an agent.
- Added a netlist preflight tool, filter tolerance study and converter design search.
- Added installation options for [CI and containers](INSTALL.md#continuous-integration).

## [1.0.5](https://github.com/xuio/fastspice/releases/tag/v1.0.5) · 27 December 2026

Fixed switching transients, startup from `.ic`, bias loading and state handling
in Verilog-A models. Large grids run faster. Recheck results from affected
circuits, especially peak currents near switch transitions. See the
[boost converter example](VALIDATION.md#synchronous-boost-converter-before-110)
for a remaining timestep sensitivity.

## [1.0.4](https://github.com/xuio/fastspice/releases/tag/v1.0.4) · 26 December 2026

Fixed numerical issues affecting some AC and noise analyses, improved PSpice
model support and clarified command-line diagnostics. Recheck stored baselines
for affected circuits. The linked release notes list the affected features.

## [1.0.3](https://github.com/xuio/fastspice/releases/tag/v1.0.3) · 3 December 2026

First public release. Includes the native simulator, Python bindings and browser build.
