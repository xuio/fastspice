//! Charge balance: only linear capacitors touch the node `g`, so their charge is the
//! integral of the source current, whatever the junction beside them does. A convergence test that
//! did not allow the rounding of the junction's charge cut the step after the source edge down to
//! 1e-18 s, and the forced step that followed took 2.5 pC too much out of the edge.

mod common;

use common::*;

/// Junctions of 300 pF at the node `d`.
const PARTS: [(&str, &str); 8] = [
    ("none", ""),
    (
        "level 1",
        "M1 d 0 0 0 X\n.model X NMOS(VTO=3.2 KP=12 CBD=300p)",
    ),
    (
        "level 2",
        "M1 d 0 0 0 X\n.model X NMOS(LEVEL=2 VTO=3.2 KP=1m CBD=300p)",
    ),
    (
        "level 3",
        "M1 d 0 0 0 X\n.model X NMOS(LEVEL=3 VTO=3.2 KP=1m CBD=300p)",
    ),
    ("npn", "Q1 d 0 0 X\n.model X NPN(IS=1e-15 CJC=300p)"),
    (
        "njf",
        "V9 n 0 -10\nJ1 d n 0 X\n.model X NJF(VTO=-2 BETA=1m CGD=300p)",
    ),
    ("diode", "D1 0 d X\n.model X D(IS=1e-14 CJO=300p)"),
    (
        "vdmos",
        "M1 d 0 0 X\n.model X VDMOS(VTO=3.2 KP=12 CJO=300p CGS=100p CGDMAX=300p CGDMIN=30p)",
    ),
];

#[test]
fn charge_behind_a_source_edge() {
    // 5 mA from 100 ns on, ramp 1 ns, until 200 ns
    let q = 5e-3 * (100e-9 - 0.5e-9);
    let mut bad = Vec::new();
    for (name, part) in PARTS {
        for vdd in [24.0, 1e-3] {
            for reltol in ["1e-3", "1e-4", "1e-5", "1e-6"] {
                for maxstep in ["10n", "2n", "0.5n"] {
                    let deck = format!(
                        "* charge balance\nV1 dd 0 {vdd:e}\nR1 dd d 8\nIG 0 g PULSE(0 5m 100n 1n 1n 8u 20u)\n\
                         C1 d g 100p\nC2 g 0 600p\n{part}\n.options plotwinsize=0 reltol={reltol}\n\
                         .tran 0 200n 0 {maxstep}\n.end\n"
                    );
                    let r = try_run_text("charge", &deck, &["--raw-double"])
                        .unwrap_or_else(|e| panic!("{name}: {e}"));
                    let end = |n: &str| *real(&r.plots[0], n).last().unwrap();
                    let (g, d) = (end("v(g)"), end("v(d)"));
                    let off = (600e-12 * g + 100e-12 * (g - d + vdd)) / q - 1.0;
                    let forced = r.log.contains("Def Con");
                    if off.abs() > 1e-4 || forced {
                        bad.push(format!(
                            "{name}, {vdd} V, reltol {reltol}, maxstep {maxstep}: {off:+.1e}, forced step {forced}"
                        ));
                    }
                }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
