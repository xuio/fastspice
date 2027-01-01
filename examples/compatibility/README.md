# Can FastSpice run my netlist?

Install the [Python package](../../docs/INSTALL.md#python) and run from the repository root.

```sh
python examples/compatibility/check.py examples/batch-simulation examples/compatibility/step.asc
python examples/compatibility/check.py path/to/directory path/to/another.cir
```

FastSpice 1.2.0 and later read LTspice `.asc` schematics directly. The [RC example](step.asc)
uses built-in pin locations for basic parts. For custom symbols, keep the `.asy`
files and models with the schematic. Run `fastspice -b examples/compatibility/step.asc`
to measure about 0.6321 V at 101 µs.

The checker reads your input and its model includes locally. It plans each
sweep point without running a simulation. Each JSON line contains a status,
version, warnings and any diagnostic keys and locations. Directories are
non-recursive. Provide only trusted netlists, and review paths and model
names before sharing results.

| Status | Exit | Next step |
|---|---:|---|
| ready | 0 | Review warnings, run one design and check its measurements. |
| declined | 3 | Resolve the named unsupported feature or use the original simulator. |
| error | 1 | Check syntax, file format and relative model paths. |

An input error takes priority over a decline. Empty directories or invalid
arguments give exit 2. A successful plan checks front-end and solver support.
Convergence, measurement validity and agreement with another simulator still
require an actual run.

## Agent debugging exercise

Create a temporary copy of `examples/batch-simulation/nominal.net` and add
`U1 in out 0 missing` before `.end`. The checker should identify `lt:elem:U`.
Have the agent report the failing file, line and key, then retry with the
original file. Never silently remove a component to get a passing simulation.

[Support matrix and numerical validation](../../docs/VALIDATION.md)
