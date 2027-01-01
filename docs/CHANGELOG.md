# FastSpice changes

[All releases and checksums](https://github.com/xuio/fastspice/releases)

## [1.3.0](https://github.com/xuio/fastspice/releases/tag/v1.3.0) · 1 January 2027

1.3.0 reads more models of chip makers, shows the impedance along a line, and can be used from a Rust program. The eye test for data links
got three additions, and very fast ringing after a source edge is now followed from its first step.

**If you used 1.2.0, read "Changed results" first.** A few circuits with very short source edges give slightly different numbers.

### New

**More models of chip makers run**
- Many model files are written for other simulators. fastspice now reads more of their forms, in most cases with a warning that says how a line was understood.
- Tables over frequency: `E1 a b FREQ {V(in)} = (1k,0,0) (1Meg,-40,-90)`, also on `G`, in `.op`, `.dc`, `.ac`, `.noise` and `.hb`. In `.ac` they agree with LTspice 26.
- MOSFET models of level 1 and 3 with `IS=0`, `N`, `RG`, `RB`, and at level 3 `RDS`. The reference temperature may be called `T_MEASURED`, on diodes also `TREF`.
- Charges and sources: `G1 a b Q={expr}`, `cur=`, `vol=`, `chg=`, and functions written as `.param f(x)=...`.
- Subcircuits in an included file that end with `.end`, parameters after `params:` without `=`, `VSWITCH` models with `VT` and `VH`, `.options Thev_Induc=1`,
  and model words that LTspice ignores too.
- A node between two diodes that both block no longer stops the operating point. A warning names the node and how uncertain its voltage is.
- An operating point with an impossible voltage (above 1 MV and above every source of the circuit) now gives a warning that names the node and its value.
- Where source stepping finds an operating point without such a voltage, that point is used, and a notice names both values (`.options fs_openv=0` keeps the first one).
- How to call it: `.include` or `.lib` as always. The full list is in the user guide, section 4.2.

**Files written for PSpice**
- A model file or a deck in PSpice form now has the meaning it has there: powers with `^`, ideal coils, the switch with `VT` and `VH`, `STP(0)` = 1, `TABLE()` with points in any order,
  `GMIN` and `VT` as names, `PBSW` of MOSFET level 3, and `OPTIONAL:` nodes.
- What changes for files that ran before stands in "Changed results". LTspice and ngspice files are read as before.

**Files written for SIMetrix and SIMPLIS**
- Their model libraries are recognized when a deck includes them, also without a marker line: `.IF ... THEN`, `.WHILE`, `.VAR`, `vars:` on an `X` line, `.node_map`, `ICMODE=`, MOSFET level 17.
- Coils whose model is a formula of the frequency (`U` part with a `LAPLACE` model, with `sqrt(s)` and `ln(s)`) run in `.ac` and in `.tran`. A coil whose inductance rises with the frequency is refused in `.tran`.
- SIMPLIS cards for coils, capacitors, switches, transistor switches, sources and `.INIT` run in the ordinary engine.
- Logic parts, parts given by straight lines, `.POP` with `TRIG_GATE=` and the digital parts of both programs (gates, flip-flops, latches, counters, comparators) run too.
- Logic blocks run too: `d_logic_block` with its text between `.file name` and `.endf` (registers, tables, assignments). Refused by name: outputs that are switched off (`.EN`), `DEVICE[]`, `BITWISE=`, tables that can be written.
- `.AC` after `.POP` in such a main file gives the answer of the settled switching circuit to small tones, for example its loop gain.
  The voltages of the main circuit can usually be read from a few kHz upwards. Where two sizes of the test tone do not agree within 0.1 dB and 1 degree, a warning names each output with its range of frequencies:
  do not read a crossover or a margin there.
- Refused by name: the ideal transformer `!T`, and `.AC` together with `.TRAN` in one file.

**The settled state of a converter, and its loop gain: `.pop`**
- `.pop V(clk)=0.5 rise maxperiod=3u` computes the settled state of a switching circuit directly instead of waiting for it. A state that is not stable gets a warning with the factor by
  which a disturbance grows per period.
- With `.ac` in the same deck you get the answer of the switching circuit itself to small tones, for example its loop gain, also above half the clock frequency. No averaged model is needed.
  Our test circuits with a known formula agree within 0.1 %.
- Not with `.heat`, and not with lossless lines, whose waves never settle.

**Extracted boards with many ports and part files**
- S-parameter files are read and prepared once, however many parts, `.step` points or decks use them. A made-up board with 50 ports and 300 capacitor files needs 0.03 s of processor time
  per variant instead of about 0.45 s, and one with 100 ports is loaded in 1.1 s instead of 4.5 s (Apple M6). The results are the same to the last bit.
- Ports can be wired by name: `X1 BOARD VIN=(in,0) VOUT=out "U1 VDD"=(a,b) rest=open`. The names come from the comments in the S-parameter file or from a second file (`ports="names.txt"`, also the
  port map `design_dfs.cti` or `metadata.xml` that ADS writes). An unknown, double or forgotten port is an error, and the log lists which node is at which port.
  `fastspice analyze sparam board.s50p --names` lists the ports and prints the line to fill in.
- An S-parameter file can stand directly on the line of the part: `X1 vdd 0 "cap.s2p" dc=open M=4`. A `.snp` card is only needed when several parts share a long line.
- The log stays short with hundreds of files: what is said in the same words of more than three files is one line, with the range of the numbers. For a board with 300 capacitor files these are 2 lines instead of 302.
- `.tran` with an S-parameter file of a supply plane: where the points of the file are far apart the model now uses fewer poles, so some files that were refused now run. A WARNING says from which frequency on the points are too far apart. On made-up
  planes with 12, 24 and 50 ports the voltage dip after a load step followed an exact calculation within 0.4 to 0.7 % of the swing; the slow droop at the end was up to 6 % off (-9.69 mV instead of -10.33 mV).
  The model of 50 ports takes about 85 s of processor time once and is then kept on disk. A file that stops at 1 GHz or contradicts itself can still be refused in `.tran`; `.ac` takes it.
- `.scale X_C7 C=0.62 R=1.1` puts factors on the C, R and L inside a maker's part, for DC bias, temperature or age, without a change of its file. Patterns, `.step`, `opt` and `tol` work with it.
  What cannot be scaled, such as controlled sources and junction capacitances, is named in a WARNING. S-parameter files as parts are refused.
- `fastspice analyze sparam new.s50p --against old.s50p` compares two files: whether they differ, at which port pair and frequency most, and how the impedance at the ports changed. Ports are paired by name;
  other frequencies and reference impedances are converted.
- `run_many` with S-parameter files on macOS and Linux: a large file that many decks use is checked once and not for every deck, about half the time per deck in our measurements. On Windows nothing changes.
- S-parameter files written by `--snp` and by `analyze sparam DECK --export` now have a row at 0 Hz, computed at the same operating point. A circuit that uses the file then has the right DC value without `dc=`.
  Where there is no value at 0 Hz the row is left out, and a notice names the node.
- **Table of part files:** `fastspice analyze sparam --parts FOLDER` prints one line for every S-parameter file: capacitor, coil or resistor, its value, ESR, ESL and resonance, and what is wrong with the file. `--list` writes these lines as a parts list. The guide shows how to save a board together with its capacitors as one smaller file.
- **Real parts from a list:** `fastspice opt` with `[parts]` chooses real parts. Each place on the board takes one entry of a list: a subcircuit from a library, an S-parameter file, or `"open"` (nothing fitted).
  Limits and goals can be the sums `total.area`, `total.cost` and `total.count` next to every `.meas` of the deck, for example the impedance of a supply against its target. In Python: `fastspice.optimize(deck, parts={...}, ...)`.
  If all combinations fit into `max_designs`, the answer is the proven best and the report says so. Otherwise it is the best one found, and the report says that too. A place must be an `X` line at the top level of the deck.
- `.ac` with S-parameter files and lines is faster, because 16 frequencies are solved together: 50 variants of a `.step` need 18 % less processor time with a 50-port file and 29 % less with an 80-port file. The results are the same to the last bit.
- **A block of a library as an S-parameter file:** `fastspice analyze sparam filter.lib --part LCFILT --port in --port out --pin gnd=0 --from 10k --to 1g --export lcfilt.s2p`. Every pin becomes a port, gets a voltage or
  is left open; a forgotten pin is an error that lists the missing ones. The port names go into the file. With transistors or diodes inside, the file holds for small signals at the pin voltages given, and a notice says so.
  A switching converter cannot be described by S-parameters.
- **Faster searches in `opt`** on boards with S-parameter files when only some parts change: a search over 10 places with 8 real parts each (3,000 designs) takes 7 s instead of 82 s with a 50-port board file, and 1.8 s instead of 7.7 s
  with 20 ports, on one core of an Apple M6. The numbers of the best design come from a run of the whole circuit. `.options fs_acshort=0` in the deck switches it off.

**Large and distributed studies**
- Long runs and large sweeps need less memory: only the waveforms that are asked for or that a `.meas` reads are kept. A run from Python that stores more than 1 GiB of waveforms puts the rest into a temporary file,
  which is removed afterwards, and a notice names its folder. In our examples a long run from Python that asks for two waveforms needed 134 instead of 1,261 MB, and a sweep of 2,000 points with its waveform file on 8 processes 178 instead of 1,049 MB.
- Runs on several machines: a machine that drops out of a batch or `run_many` is used again when it is back (tried after 10, 20 and 40 s, then every minute). The message says how many runs are done again. A machine that goes silent
  no longer stops a study on the others.

**Your own limit lines and radiated curves for emission tests**
- `limits = "mine.lim"` in an EMC plan, or `fastspice emi run.raw "V(rx)" --limits mine.lim`: a short text file with quasi-peak, average and peak rows. The conducted tests give PASS or FAIL against them;
  the radiated test stays an estimate with a margin. The receiver has the bandwidths of CISPR 16-1-1, so standards with other ones (vehicles, military) are not covered by their limits alone.
- `curves` in a `radiated-emission` test take what you know about your own set-up: the field at the antenna over the current or voltage that makes it. A curve comes from a field solver (V/m, dBuV/m, field times distance, or
  already per volt or ampere) or from two scans in your laboratory, field and current. fastspice asks for the unit and the excitation when the files do not say them.
- The result is an estimate in dB against the limit, never PASS or FAIL. A curve holds for its distance and its cable and is not converted to others. Ranges without points stay open. With several curves the report shows each one
  by itself and the largest possible sum.

**Self-heating of power parts (experimental).** Many circuits still stop at the start of `.tran`, always with a message; see "Known limits" for how often and for what helps. With one card per part, `.heat M1 foster=0.02,30u,0.15,1m,0.33,20m sink=1.5`, voltages, currents and the junction temperature are solved together, so RDS(on), threshold and loss are those of the hot part. It takes the thermal table of the data sheet (`foster=` or `cauer=`) or only `rth=`, several parts on one heat sink, and transistors, diodes, resistors, IGBTs or whole subcircuits. `.op` and `.dc` give the balance of loss and cooling with the loop gain, `.tran` the junction temperature over the simulated time, and `.tran ... steady` the settled temperature of a switching converter with its ripple. A WARNING says when a part gets hotter than `tjmax` or when its model hardly knows the temperature; a thermal runaway stops the run. Refused by name: `.ac`, `.noise`, `.tf`, `.hb`, `.fra` and `.pop`, and subcircuits with Verilog-A, IBIS or A-devices inside or with values that are computed from `temp` before the run. There is no heating curve over minutes for a circuit that switches in microseconds.

**Impedance along a line: `fastspice analyze sparam FILE --tdr PORT`**
- Shows where a trace, a via or a connector leaves its target, as a time domain reflectometer does. It takes an S-parameter file or a deck with `.net`:
  `fastspice analyze sparam trace.s2p --tdr 1,target=50,tol=10%,er=4 --html trace.html`
- For a pair: `--mixed 1-3,2-4 --tdr d1,target=100`. `--fail` ends with exit code 9 when a place is outside the tolerance. In Python: `sp.tdr("d1", target=100, er=4)`.
- The report names each place with its time, its distance and its impedance. The highest frequency of the file sets the shortest place that can be seen, and the report says how
  short that is.
- On ideal lines it was within 0.02 ohm of an own calculation, and within 0.016 ohm of LTspice 26.

**FastSPICE from a Rust program (experimental)**
- Read a circuit once, run it with other values on any number of threads, and get waveforms, `.meas` results, warnings and errors as Rust values:
  `Circuit::from_file("buck.net")?.run(&Run::new().set("R1", 2e3))?`
- `run_many` does many runs, `with_analysis` another analysis of the same circuit. `settle` lets a converter settle once and starts any number of runs from there.
- `Library::read` reads a large model file once for many circuits. With a made-up library of 398 kB an `.op` circuit takes 66 us instead of 3.4 ms (one thread, Apple M6).
- The results have the bits of the command line program: 3,434 test circuits, on a Mac and on Linux x64. A time limit or a cancel also ends a run whose many `.step` points are still being read.
- To use it, add `fastspice = { package = "fs-cli", git = "https://github.com/xuio/fastspice", tag = "v1.3.0" }` to `Cargo.toml`. User guide 8.4.
- Experimental means that names may change in a minor version, never in a patch version.

**Data links in Python: `fastspice.link(...)`**
The eye test of `fastspice link`, with the tables of the plan as arguments, or `fastspice.link("link.toml")`. The numbers are those of the command. Plans with
IBIS-AMI models need the command.

**Error ratio with a chip maker's model and jitter of the sender**
- Until now a plan with an IBIS-AMI model and `[transmitter] jitter` gave no error ratio. Now `fastspice link PLAN.toml` works it out, without a new key.
- It works for a sender that is a row of taps one bit apart, and a receiver that is a filter with feedback. For other models the result is INCOMPLETE with the reason;
  height and width are judged as always.
- In 11 cases with models of our own the ratio was 0.96 to 1.05 times that of counted wrong bits, for ratios from 1e-3 to 1e-5.

**IBIS-AMI models that work on a stream of bits**
- Many models of receivers have their equaliser and their clock recovery in a part that takes the received wave itself (`AMI_GetWave`). `fastspice link` now runs them, with one new line in the plan:
  `[limit] bits = 1e6`. The headline is then `PASS in 1000000 bits`.
- The report gives the eye that was seen in these bits, and the mean error ratio with its 95 % range. The eye that is seen is not the worst case: keep a margin. Without a wrong bit in 1e6 bits only
  "below 9e-6" is known, so a limit such as 1e-12 is never a PASS here.
- With a model of our own the height agreed with an own calculation within 0.031 %, the width within 0.003 %, and the error ratio within 2 % of counted wrong bits.
- Repeaters and models that need a clock from outside are refused by name.

**Touch current: `touch-current` in `fastspice emc`**
- How much current flows through a person who touches the housing or the output of a device at the mains, with the three measuring networks of IEC 60990:2016.
  It runs both polarities, and with earth or neutral open, and names the worst case of each limit.
- The limit and the tolerance of the mains come from you, from the standard of your product: IEC 60990 has the networks, not the limits.
- The capacitance between the windings of the transformer has to be in the deck; without it the result is too low. Every report says so.
- The networks agree with the reference values of the standard within 0.15 % from 50 Hz to 1 MHz. `fastspice networks` prints them for other decks.

**IBIS-AMI models for Windows on other systems, through Wine**
- If Wine 11.0 or later is installed, `fastspice link` runs a `.dll` on a Mac with Apple silicon and on Linux x64.
- There is nothing to switch on: write the `.dll` as `program` in the plan. `FASTSPICE_WINE=/path/to/wine` chooses a Wine. It is not part of fastspice.
- On the Mac the tested Wine builds are for Intel processors and need Rosetta. The first model takes some 15 seconds longer, and the folder for Wine needs about 330 MB (Linux x64: 5 seconds, 540 MB).
- In 32 plans with models of our own all 679 numbers were the same as without Wine, on the Mac and on Linux x64 (NixOS, Wine 11.0).

### Smaller additions

- The npm package now has ready functions with types for the data link test (`link`) and the memory interface test (`ddr`), with the same numbers as the command line.
- On Macs with an M6 chip `--jobs auto` now runs 6 circuits at once instead of 2: it left out the four Performance cores, also in 1.1.0 and 1.2.0. 120 small circuits take 0.30 instead of 0.73 seconds,
  120 large ones 12.8 instead of 27.7 seconds. The results are the same.
- `[fit]` in an EMC plan: a good fit is no longer refused when the lines kept for the check were already close at the start.
- The time limit of a run also holds while deeply nested `.func` calls are worked out.
- Deeply nested `.if` blocks in a file written for SIMetrix give an error; before, they could end the program.

### Changed results

- **Very fast ringing after a source edge in `.tran`.** After a long quiet time the first steps behind an edge were too long, and a smaller `reltol` did not help. Now the first
  step follows the edge and not the stop time. With `.options reltol=1e-5` the peak of a ringing circuit was up to 21 % off before, and is now within 1 % of the
  exact solution; ESD peaks went from up to 5 % off to within 0.5 %.
- **What that changes:** 19 of our 3,418 public test circuits, all with source edges that are very short against the run or the step before them. One of them ends with an error as before.
  The other 18 were compared with runs in small steps: 3 came nearer, 4 went further away, 9 are as near as before within 2 %, and 2 allow no
  statement. So the gain is sure only together with a small `reltol`.
- **Known error in 1.1.0 and 1.2.0, fixed: a switch with hysteresis in a falling `.dc` sweep.** When the control fell through the upper threshold, the switch turned off there (`VT+VH`)
  instead of at the lower one (`VT-VH`), without a warning. `.tran` and rising sweeps were right. The same happened to a `SCHMITT` A-device, and to both in a falling `.dc temp` sweep.
- **Known error in 1.1.0 and 1.2.0, fixed: diodes almost without a drop at other temperatures.** Chip models write an ideal diode with a very small emission coefficient, `N=0.03` or `N=0.001`. Away from
  the model's reference temperature such a circuit often stopped with an error, for example at `.temp 40` or `.temp 125`. Now it runs. The drop still follows `N`; the saturation current of a diode
  with `N` of 0.1 or less changes with the temperature as with `N=1`, and a warning says so. With `N=0.1` the numbers change: 1 mA at 40 °C gives 69 mV instead of 23 mV. Nothing changes at the reference temperature.
  With `N` a little above 0.1 the formula gives senseless saturation currents when hot. Above 1e9 A the run now stops with an error that names the model; before, it could go on with a junction that blocks nothing.
- **Known error in 1.1.0 and 1.2.0, fixed: the current of a grounded subcircuit pin beside an S-parameter part.** When a subcircuit contains an S-parameter part, `Ix(X1:pin)` of a pin connected to ground
  could count another element twice, without a warning. Node voltages and the currents of the elements were right.
- **Known error in 1.2.0, fixed: `timeout=` in Python** did nothing in `.ac`, `.dc`, `.noise`, `.hb` and `.tf`: the run went on to its end. Now it ends there too.
- **Known error in 1.1.0 and 1.2.0, fixed: S-parameter files whose first frequency lies far below the second one** (more than 20 times, for example 1 kHz, then steps of 10 MHz). Between these two points `.ac`, `.noise` and `.net` could be wrong without a warning. From the second point on the results were right.
- **Known error in 1.1.0 and 1.2.0, fixed: the causality check of `analyze sparam`** could call a file not causal because of a quiet S-parameter (below about -60 dB) that is mostly noise, and `--fail` failed it.
  Such noise no longer decides, and values below 1e-5 do not count. Real violations are still found. A fine ripple in measured data that is larger than its noise can still give `looks not causal`: the check is an indicator, not a proof.
- **Known error in 1.1.0 and 1.2.0, fixed: a constant voltage error at `reltol=1e-5` and smaller.** A circuit with a diode, BJT, JFET or MOSFET of level 1 to 3 could take one uncontrolled time step at a
  source edge, and node voltages were off by a constant from there on (example: 3.6 mV at a gate node with 700 pF). That step is now controlled. At the default `reltol` the
  waveforms of 2 of 3,425 public test circuits changed, and both are as near to the exact result as before.
- **Known error up to 1.2.0, fixed: `.fra` on switching converters with a small tone.** A tone of about 20 mV or less could give a gain that was wrong by up to 20 dB, without a warning. Such runs now take
  about twice as many time points, and a WARNING names frequencies that cannot be trusted. A converter that makes its own clock is not recognized: set `.fra dTmax=` to 1/100 of the switching period.
- **Known error up to 1.2.0, fixed: `^` in PSpice files.** `.param X={2^3}` gave 0 instead of 8, without a warning; only `VALUE=` and `LAPLACE` read a power. Now `^` is the power in every expression of a PSpice file.
- **Power MOSFETs and other parts from PSpice libraries: the hidden 1 mOhm of their coils is gone, also in an LTspice deck.** LTspice gives every coil without `Rser` 1 mOhm, and 1.2.0 did so too. A vendor model has such a
  coil in its drain and source leads, so it showed 2 mOhm too much: a part of 4 mOhm looked like 6 mOhm, and conduction losses came out up to twice as high. PSpice libraries now have ideal coils, as their makers mean them. A notice
  counts them; `Rser=1m` on the coil brings LTspice's value back. Coils in LTspice files keep the 1 mOhm.
- **PSpice files, what else changes.** Powers go from left to right (`2**3**2` = 64) and take the size of a negative base (`(-2)**3` = 8). An open `VSWITCH`
  or `ISWITCH` without `ROFF` has 1 MOhm, with `VT` or `IT` 1e12 ohm. `K`, `Q` and `E` are no constants: a file that gives them no value stops with a message. When the deck and a calling subcircuit both have a
  parameter, the deck's is used, with a warning.
- **`fastspice link` with a chip maker's model.** A model that has both parts is now also run for 10,000 bits; when they show a smaller eye, the result is INCOMPLETE where 1.2.0 said PASS. **1.2.0 could say PASS
  for an eye without the equaliser** when the first part of a model gives its input back unchanged; now the plan is asked for `[limit] bits`. Below 4.9 Gb/s the time steps are finer (example at 1 Gb/s:
  width 993.21 ps instead of 993.05). Plans without a model give the same output byte for byte.
- **Known error in 1.1.0 and 1.2.0, fixed: a rare wrong operating point.** When every method for the operating point failed and a function source jumped at a voltage that no solution satisfies,
  the last step used the value a source has in `.tran`: `I1 0 out 10k PULSE(7k ...)` counted as 7 kA in `.op`, and a `.dc` sweep could show 0 V at such a point, without a warning.
- **A resistor with two numbers,** `R1 a b 1183 3.569e-3`: the second one is TC1 when it is at most 0.1 in size and smaller than the first, with a warning. Every other pair is read as before: the last number is the value.
- **A resistor with exactly three numbers,** `R1 a b 0.55 -2e-3 1e-5`, is now value, TC1 and TC2, with a warning. Before, the last number was taken as the value. LTspice 26
  refuses the line.
- Circuits that were refused because of the model forms above now run. No test circuit that ran before changed because of them.

### Known limits

- **`.heat` is experimental in this release: a run with `.tran` often stops at the start** when a heated part is switched off there. The message names temperatures that are far too hot,
  a thermal runaway at the start, or temperatures that were not found. In 216 circuits with values like those of real parts (30 to 1200 V, with package inductances) this happened in 63
  with `.heat X1` and in 112 with `.heat X1.M1`. We saw no wrong start temperature without a message. What helps: with `.heat X1` add `.options gmin=1e-10` (10 of the 216 still stopped,
  all half bridges with two heated parts); or start with `.tran ... uic` (2 of 216, with both forms). `uic` starts with empty capacitors and coils: in a half bridge at a high
  voltage the surge at the start can heat the parts by itself, so let such a circuit settle first. A fix is being worked on.
  With `.heat X1` a run can also take 100 times as long as without it when the part switches a plain resistor: 24 of 72 small circuits of this kind were that slow. In the example we looked at closely, `.heat X1.M1`
  was as fast as usual, and so was the circuit with a coil in series with the resistor.
- **Ringing that a switch or a comparator starts** in a very long run can still fall between two time points. In our tests such peaks were often a third to a half too low, and in single
  cases also with `reltol=1e-5`. LTspice 26 does the same. Give a largest step in `.tran` and `.options reltol=1e-5`, or look at the ringing in a short run.
- **The switching loss of very fast edges** can be far off at the default accuracy, as with 1.2.0. In 600 small circuits with edges of 5 to 100 ns the loss measured with `.meas` was
  typically 1 to 3 % off, in 53 of them more than 10 % and in the worst one 74 %, mostly too high. LTspice 26 was off by 9 to 125 % on eight of the worst. With
  `.options reltol=1e-5` all 600 were within 3 %.
- **ESD peaks** can be up to 8 % off at the default accuracy. `.options reltol=1e-5` cures it (within 0.5 % on 24 boards), for about 5 times the time points.
- **Wine is no protection against a harmful model.** Such a model is a program that runs with your rights: it can read, change and delete your files and use the network. As before it
  starts only after `--trust`.
- **IBIS-AMI models of a chip maker** were run as well as our own. Of 47 Windows models that take a stream of bits, 42 gave an eye, and 32 of 32 gave the same eye through Wine on a Mac as on
  Windows. All were models of one maker, without neighbouring lines in the bit stream. Eleven models were also run on Windows 11 with an x64
  processor: ten gave the same result as through Wine, and one was stopped after 18 minutes without a result (through Wine it needs 8). Not tested: Wine for ARM processors. Linux arm64 cannot run such models.
- **Error ratios below 1e-5 behind a model** were not counted, only compared with an exact calculation in two plans. The upper end of the printed range was up to 12 % too large there.
- **Impedance along a line:** behind a strong jump the values are less exact, as on an instrument: 50 ohm behind a stretch of 100 ohm read 53.8. The first place is right. A file
  that starts at a high frequency, such as 1 GHz, or has coarse steps can be many ohms off, more than the printed uncertainty; a warning comes with it, and the verdict is then UNDECIDED, never PASS. One port per call.
- **`FREQ` tables** are refused in `.tran`; use the S-parameter file itself there. `.op` and `.dc` take the first row of the table, where LTspice 26 takes a gain of 1.
- **`N` in a level 3 MOSFET model** is used here and not in LTspice 26: the current of the body diode differs.
- **Digital parts of SIMetrix and SIMPLIS files** that are refused by name: open collector and tristate outputs, `d_osc`, `d_mux`, `clk_dff_sr`, converters with a lookup table, and a `STORED_DELAY` other than 0.
- The limits of 1.2.0 that are not named here still hold.

### Speed

- Long simulations take about as long as with 1.2.0: eleven of twelve circuits were within 2 %. One kind needs more time points: a run more than ten million times longer than the
  edges of its sources, for example 20 ms with a clock of 1 ns edges. Such a circuit took 8 % more points. This is the price of the correct peaks after such an edge, see "Changed results".
- The Python package for Linux x86-64 is now built with PGO, too: 1.129 times as fast as the same source without it (95 % range 1.126 to 1.131). The packages for macOS and Linux arm64
  are built without it, as in 1.2.0.
- Browser: in Chrome a simulation takes about 1.3 times as long as with the native program built without PGO (geometric mean of 13 circuits on an M4 Mac), about as with 1.2.0. In Safari, whose
  engine lacks some of the instructions, expect about twice the time.
- The programs are built with profile-guided optimization (PGO). Speed against the same source without PGO, on circuits that were not used for the training:

| Platform | Speed-up from PGO (geometric mean) | 95 % range |
|---|---|---|
| Linux x86-64 | 1.134 | 1.131 to 1.136 |
| Linux arm64 | 1.080 | 1.053 to 1.106 |
| macOS arm64 | 1.084 | 1.080 to 1.088 |
| Windows x64 | not measured | |
| Windows arm64 | 1.070 | 1.048 to 1.093 |

### Packages

- Command line programs for the five platforms of the table, Python wheels, the npm package and the browser playground.
- The magnetic core coil and `fastspice ddr` are in all of them, `fastspice link` in the command line programs and now also in the Python wheels, the npm package and the playground. The crates and a build from source, and so
  the Rust library, do not contain these three and say so by name.
- For IBIS-AMI models keep the helper beside `fastspice`: `fastspice-ami` on Linux x64, `fastspice-ami.exe` for Windows models. The archives for Windows x64, macOS arm64 and Linux x64
  hold it.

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
