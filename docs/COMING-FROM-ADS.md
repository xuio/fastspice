# Coming from ADS

You know Advanced Design System (ADS) and want to do the same task with fastspice. This page says what a
thing is called here. ADS is a trademark of Keysight Technologies, Inc.; fastspice has no connection with
Keysight. The ADS names are those of the public 2011.01 manuals, newer versions may use others.

fastspice has no schematic and no data display. A circuit is a text file (a deck) in LTspice syntax; you
can draw it in LTspice. Results go to a `.raw` file for any LTspice viewer, to a Touchstone file, to
tables (`--csv`, `--json`) or to Python. The numbers in brackets are sections of the
[user guide](USER-GUIDE.md).

## Simulations

| In ADS | Here |
|---|---|
| S-parameter simulation (`S_Param`) | `.ac dec 100 10meg 1g` and `.net V1 V2` (4.4) |
| `Term`, with `Num` and `Z` | a source with `Rser=50` in the list of `.net`; or ports `P1 in 0 port=1 z0=50` and the card `.lin` instead of `.net` (4.4) |
| noise figure in the S-parameter simulation | `.net V1 V2 noise=1`: `NF`, `NFmin`, `Rn`, `Gopt` (4.4) |
| AC and DC simulation | `.ac`, `.op`, `.dc` (4.1) |
| transient simulation | `.tran` (4.1). The largest time step is the fourth number: `.tran 0 1u 0 10p`. `.tran 0 1m 0 steady` ends the run when the circuit has settled (4.7) |
| parameter sweep | `.step param Cx list 1p 2p 5p`; on several cores with `--jobs auto` (8.1) |
| `VAR`, equations | `.param` (4.1) |
| `MeasEqn` | `.meas` in the deck (5.4), `fastspice analyze` on the result (5.7), or Python |

## S-parameter files and networks

| In ADS | Here |
|---|---|
| `S2P`, `S4P`, ... `SnP` file component | `.snp CONN "conn.s4p"` once, then `X1 a1 a2 b1 b2 CONN` for each use (4.6) |
| its `Ref` pin | the common reference node, last on the `X` line; leave it out for ground (4.6) |
| the file in a transient simulation | the same part. A model is fitted to the file; the `.log` gives its error, and above 3 % the run is refused (4.6) |
| `De_Embed` | `fastspice analyze sparam meas.s2p --deembed 1=cable.s2p` (5.7) |
| `SnP_Diff`, mixed mode | `--mixed 1-3,2-4` (5.7). State the pairs, there is no default |
| `stos()`, `stoz()`, `stoy()` | `--renorm 75`; the columns `Z11(v1)`, `Y11(v1)`, ... of a run (4.4) |
| `stab_fact()`, `mu()`, `mu_prime()`, `max_gain()` | columns `K`, `mu1`, `mu2`, `Gmax_db` of `analyze sparam` (5.7) |
| `s_stab_circle()`, `l_stab_circle()`, `ns_circle()` | centre and radius as numbers: `CS_...`, `CL_...`, `--noise-circles 1,1.5` (5.7) |
| `vswr()`, `zin()` | `VSWR1`, `Zin1_re_ohm`, `Zin1_im_ohm` (5.7) |
| export of a Touchstone file | `fastspice -b filter.net --snp` (4.4), `--export out.s2p` (5.7) |

Which of `mu1` and `mu2` is which: `mu1 > 1` alone means unconditionally stable, and so does `mu2 > 1`.

## Lines, digital channels, supply

| In ADS | Here |
|---|---|
| ideal line | `T1 a 0 b 0 Z0=50 Td=1n` (4.2) |
| W-element with RLGC data | `W1 a1 a2 0 b1 b2 0 N=2 L=0.12 FILE="pair.rlgc"` (4.5) |
| `MLIN`, `MCLIN` and other lines from their geometry | not here: compute RLGC data or S-parameters with a field solver, then 4.5 or 4.6 |
| `IBIS_IO` and the other IBIS components | `.ibis chip file="part.ibs"` and `X1 pad in en rx vdd gnd chip pin=A7` (5.9) |
| eye probes, `eye()` | `fastspice analyze eye run.raw "V(rx)" --freq 1.6g`, with a mask file or your own equalizer (5.7) |
| supply impedance over frequency | `fastspice analyze impedance board.net --target 10m` (5.7) |
| `OscTest`, loop gain | `.loopgain Vname` at a 0 V source in the loop (5.7) |

## Optimization and yield

| In ADS | Here |
|---|---|
| optimization with `Goal` components | `fastspice opt study.toml`; a goal is a `.meas` name with `min` and `max` (5.10) |
| discrete values | `series = "E24"` or `values = [1, 2.2, 5]` (5.10) |
| Monte Carlo and yield analysis | `fastspice tol study.toml` (5.11) |
| statistical correlation (`StatCorr`) | `[group.NAME]`: parts that match each other (5.11). It has a tolerance for all and one against each other, not a free correlation number |
| sensitivity analysis | the error budget of the same report (5.11) |

The deck itself stays free of goals and tolerances: they are in the study file next to it.

## Three habits to change

- **`.ac` is linear.** Compression, mixing and intermodulation do not show in S-parameters. Use `.tran`, then
  `fastspice analyze distortion --tones 1meg,1.1meg` (5.7).
- **A file says nothing outside its band.** `.op` and `.tran` need a value at 0 Hz: if the file has none, it is
  continued from the lowest points, and a warning says what was taken and how sure it is. `dc=` sets it (4.6).
- **Ports are part of the deck.** A port resistor stays in `.op` and `.tran`, so an open port shows the full
  source voltage and a matched one half of it.

## What fastspice does not have

- harmonic balance, circuit envelope and other steady-state solvers (`.tran ... steady` only waits until the
  transient repeats itself, 4.7)
- electromagnetic simulation, layout, lines from their geometry
- a Smith chart or other data display
- IBIS-AMI models
- reading ADS netlists, workspaces, design kits, datasets or CITIfile data: write the circuit as an LTspice
  deck and the data as Touchstone files
