# FastSpice changes

[All releases and checksums](https://github.com/xuio/fastspice/releases)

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
