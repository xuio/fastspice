# What can I run with FastSpice?

Use this matrix to decide what to try first. A model family can have
unsupported parameters. Test your own deck and compare the measurements
that matter to your design.

| Input or analysis | Support | Boundary or check |
| --- | --- | --- |
| LTspice `.net`, `.cir` | Direct | Export the netlist from an `.asc` schematic first. Keep includes beside it. |
| Operating point, transient, AC, DC, noise, transfer function | Yes | One analysis per deck. Multiple analyses produce `lt:analysis:multiple`. |
| `.step`, `.meas`, `.four`, `.fra` | Yes | Check individual sweep results. A successful solve may still have missing crossings. |
| RLC, sources, diodes, switches, BJT, JFET | Yes | Match source edges, time intervals, parasitics and model defaults before comparing. |
| MOSFETs | Selected models | Levels 1–3, BSIM3, BSIM4 and VDMOS. Other levels can be declined. |
| PSpice libraries and subcircuits | Partial | Check include paths, library sections, temperature options and vendor extensions. |
| U, O and Z element types | Unsupported | Expect a diagnostic such as `lt:elem:U`. Never silently remove a device. |
| Schematics, GUI edits, vendor-specific workflows | External tools | Use LTspice or [LTspice MCP](https://github.com/xuio/ltspice-mcp) for the original schematic. |

[Full syntax and limitations](USER-GUIDE.md#4-netlist-support) ·
[Preflight a directory without simulating it](../examples/compatibility/)

## Numerical validation

The reference values in [16 public analytical decks](../tests/decks/analytic/)
include the formula and both absolute and relative tolerances. The
[validation script](../examples/compatibility/validate.py) checks 55 scalar
measurements. It fails on missing or nonfinite measurements and errors
larger than `atol + rtol × abs(reference)`. To reproduce the report with
the 1.0.5 Python wheel in a fresh virtual environment, run from the project root.

```sh
python -m pip install fastspice==1.0.5
python examples/compatibility/validate.py
python examples/compatibility/validate.py --default-boost-step
```

| Apple silicon, FastSpice 1.0.5 | Measurements in tolerance |
| --- | ---: |
| Public decks as written | 54 / 55 |
| Same decks with a 100 ns maximum timestep on the boost converter | 55 / 55 |

### Known discrepancy in the synchronous boost converter

On [boost_sync.net](../tests/decks/analytic/boost_sync.net) the default
FastSpice run measured 0.690891 A average inductor current. The averaged
model predicts 0.693385 A. LTspice 17.2.4 measured 0.693162 A at its default
timestep on the same deck. The 0.36% difference exceeds the fixture's 0.30%
tolerance. The default-step check above returns a nonzero exit code for that reason.

The first command runs this case using a temporary copy with
`.tran 0 20m 0 100n`. The current was 0.693117 A. Reducing the maximum
step to 50 ns and 20 ns gave 0.693116 A to six decimal places. This is a
workaround. The underlying FastSpice discrepancy remains under investigation.
The checked-in deck and tolerances are unchanged.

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
