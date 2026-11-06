//! Subcircuit calls with the subcircuit name repeated among the nodes (`X1 a b DIV DIV`, backlog
//! C10) through the real `fastspice -b` binary against the LTspice 17.2.4 fixtures
//! `tests/fixtures/ltspice/devprobe/x_name*`: surplus trailing tokens equal to the name (any
//! case) are dropped down to the port count; anything else with a wrong node count is LTspice's
//! fatal port mismatch (`lt:elem:X:ports`).
mod common;

use common::{fixture, real, rel, run_deck, try_run_deck_with};

#[test]
fn repeated_name_matches_ltspice() {
    let mut decks = 0;
    for n in [1, 2, 5, 6, 7, 9, 10, 11] {
        let name = format!("x_name{n}");
        let Some((names, rows)) = fixture(&name) else {
            eprintln!("skip {name}: fixture not present");
            continue;
        };
        let run = run_deck(&name, &[]).expect("deck present");
        let p = &run.plots[0];
        let mut cols = 0;
        for (j, c) in names.iter().enumerate() {
            if !c.starts_with("v(") {
                continue;
            }
            cols += 1;
            let ours = real(p, c)[0];
            assert!(
                rel(ours, rows[0][j], 1e-12) <= 1e-9,
                "{name} {c}: {ours} vs LTspice {}",
                rows[0][j]
            );
        }
        assert!(cols >= 2, "{name}: {cols} columns");
        decks += 1;
    }
    eprintln!("x_name: {decks} decks compared");
}

#[test]
fn other_surplus_nodes_are_port_mismatches() {
    // LTspice 17.2.4: "Port(pin) count mismatch" for each of these
    let decks = [
        "x_name3",
        "x_name4",
        "x_name8",
        "x_name12",
        "x_ports",
        "x_ports_few",
    ];
    for name in decks {
        let r = try_run_deck_with(name, &[], |t| t).expect("deck present");
        let err = r.err().unwrap_or_else(|| panic!("{name} must fail"));
        assert!(err.contains("lt:elem:X:ports"), "{name}: {err}");
    }
}
