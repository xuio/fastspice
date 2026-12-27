# FastSpice changes

[All releases and checksums](https://github.com/xuio/fastspice/releases)

## Unreleased

- Connected the editor, gallery and optimizer. Run 100, 1,000 or 10,000 simulations
  across seven circuit studies or a custom netlist. Compare worker counts, pin a
  waveform and export measurements, a Python script or instructions for an agent.
- Added a netlist preflight tool, filter tolerance study and converter design search.
- Documented the default-step boost converter discrepancy and a tested workaround.
- Added installation options for [CI and containers](INSTALL.md#continuous-integration).

## [1.0.5](https://github.com/xuio/fastspice/releases/tag/v1.0.5) · 27 December 2026

Fixed switching transients, startup from `.ic`, bias loading and state handling
in Verilog-A models. Large grids run faster. Recheck results from affected
circuits, especially peak currents near switch transitions. See the
[boost converter example](VALIDATION.md#known-discrepancy-in-the-synchronous-boost-converter)
for a remaining timestep sensitivity.

## [1.0.4](https://github.com/xuio/fastspice/releases/tag/v1.0.4) · 26 December 2026

Fixed numerical issues affecting some AC and noise analyses, improved PSpice
model support and clarified command-line diagnostics. Recheck stored baselines
for affected circuits. The linked release notes list the affected features.

## [1.0.3](https://github.com/xuio/fastspice/releases/tag/v1.0.3) · 3 December 2026

First public release. Includes the native simulator, Python bindings and browser build.
