# What can I run with FastSpice?

Use this matrix to decide what to try first. A model family can have
unsupported parameters. Test your own deck and compare the measurements
that matter to your design.

| Input or analysis | Support | Boundary or check |
| --- | --- | --- |
| LTspice `.net`, `.cir`, `.asc` | Direct | A schematic needs the symbol files (`.asy`) of its chips. Keep includes beside the deck. |
| Operating point, transient, AC, DC, noise, transfer function | Yes | One analysis per deck. Multiple analyses produce `lt:analysis:multiple`. |
| `.step`, `.meas`, `.four`, `.fra` | Yes | Check individual sweep results. A successful solve may still have missing crossings. |
| Harmonic balance (`.hb`) | Yes | Switches with hysteresis, most A-devices, IBIS and Verilog-A parts are refused by name. |
| Coil on a magnetic core with hysteresis (`Hc=`, `Bs=`, `Br=`) | Released programs, Python wheels, npm package and playground | The crates and a build from source refuse it: `lt:elem:L:core`. |
| Memory interface test (`fastspice ddr`) | Released programs, Python wheels, npm package and playground | Your limits, no built-in ones of a standard. The crates and a build from source refuse the command by name. |
| Eye of a data link (`fastspice link`) | Released programs, Python wheels, npm package and playground | Linear channel, two-level data. The crates and a build from source refuse it by name. The models of chip makers (IBIS-AMI) need the command line program on Windows x64, Linux x64 or a Mac with Apple silicon; models for Windows run on the last two through Wine. |
| Sound files (`wavefile=`, `.wave`), `.savebias`, `.step param X file=` | Yes | `.wave` and `.savebias` write no file from Python; the browser package returns them in `result.files`. |
| IGBT (`Z`) | Yes | `NIGBT` and `PIGBT` models. |
| RLC, sources, diodes, switches, BJT, JFET | Yes | Match source edges, time intervals, parasitics and model defaults before comparing. |
| MOSFETs | Selected models | Levels 1–3, BSIM3, BSIM4 and VDMOS. Other levels can be declined. |
| PSpice libraries and subcircuits | Partial | Check include paths, library sections, temperature options and vendor extensions. |
| U element type, MESFET (`Z` with `NMF` or `PMF`) | Unsupported | Expect a diagnostic such as `lt:elem:U`. Never silently remove a device. |
| Drawing schematics, GUI edits, vendor-specific workflows | External tools | Use LTspice or [LTspice MCP](https://github.com/xuio/ltspice-mcp) for the original schematic. |

[Full syntax and limitations](USER-GUIDE.md#4-netlist-support) ·
[Preflight a directory without simulating it](../examples/compatibility/)

## Numerical validation

The reference values in [16 public analytical decks](../tests/decks/analytic/)
include the formula and both absolute and relative tolerances. The
[validation script](../examples/compatibility/validate.py) checks 55 scalar
measurements. It fails on missing or nonfinite measurements and errors
larger than `atol + rtol × abs(reference)`. To reproduce the report with
the 1.3.0 Python wheel in a fresh virtual environment, run from the project root.

```sh
python -m pip install fastspice==1.3.0
python examples/compatibility/validate.py
python examples/compatibility/validate.py --default-boost-step
```

| FastSpice 1.3.0 | Measurements in tolerance |
| --- | ---: |
| Public decks as written | 55 / 55 |
| Same decks with a 100 ns maximum timestep on the boost converter | 55 / 55 |

### Synchronous boost converter before 1.1.0

FastSpice 1.0.5 and older versions gave a mean inductor current of 0.690891 A on
[boost_sync.net](../tests/decks/analytic/boost_sync.net) at the default timestep. The averaged
model predicts 0.693385 A, and LTspice 17.2.4 measured 0.693162 A. The moment at which an ideal
switch turns on or off was found too coarsely. FastSpice 1.1.0 finds it inside the time step
and gives 0.693106 A. With a maximum timestep of 100 ns it gives 0.693117 A.

`validate.py` keeps the 100 ns limit so that it also passes with older versions.
`--default-boost-step` runs the deck as written.

For another switching circuit, compare at two or more maximum timesteps,
allow the circuit to settle and average over whole periods. Check the original
simulator with the same model files. Keep both sets of results when reporting
a discrepancy. Passing the fixture suite does not establish accuracy on
unrelated designs.

## Check a release

The [verification workflow](../.github/workflows/validate.yml) checks a Linux
wheel, the analytical fixtures with the documented step limit, and the two
design searches. The [setup action tests](https://github.com/xuio/setup-fastspice/actions/workflows/test.yml)
exercise released executables on five operating system and CPU combinations.
These checks cover different parts of the distribution.

[Report a reduced example](https://github.com/xuio/fastspice/issues/new?template=simulation.yml) ·
[Release history](CHANGELOG.md) · [Roadmap](ROADMAP.md)
