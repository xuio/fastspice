//! Subcircuit port terminals for `Ix`: every terminal written as a port
//! inside an X instance, nested instances included, is tagged with that port.

use fs_front::{FrontOptions, load};
use fs_ir::Circuit;

fn circuit(name: &str, text: &str) -> Circuit {
    let dir = std::env::temp_dir().join(format!("fs-front-ix-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("d.net"), text).unwrap();
    let d = load(&dir.join("d.net"), &FrontOptions::default()).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    d.circuits
        .into_iter()
        .next()
        .map(std::sync::Arc::unwrap_or_clone)
        .unwrap()
}

/// (instance name, terminal position) of the terminals tagged with port `inst`:`port`.
fn terms(c: &Circuit, inst: &str, port: &str) -> Vec<(String, u32)> {
    let sp = c
        .ports
        .iter()
        .find(|p| p.inst == inst && p.port == port)
        .unwrap_or_else(|| panic!("no port {inst}:{port}"));
    let mut v: Vec<(String, u32)> = sp
        .terms
        .iter()
        .map(|&(i, t)| (c.instances[i as usize].name.to_string(), t))
        .collect();
    v.sort();
    v
}

fn t(n: &str, k: u32) -> (String, u32) {
    (n.to_string(), k)
}

#[test]
fn tied_ports_keep_their_terminals_apart() {
    let c = circuit(
        "tied",
        "* t\nV1 in 0 1\nR1 in a 1k\nX1 a a 0 s\n.subckt s A B G\nR1 A B 3k\nR2 B G 2k\n\
         R3 A G 4k\n.ends\n.op\n.end\n",
    );
    assert_eq!(terms(&c, "x1", "a"), [t("x1.r1", 0), t("x1.r3", 0)]);
    assert_eq!(terms(&c, "x1", "b"), [t("x1.r1", 1), t("x1.r2", 0)]);
    assert_eq!(terms(&c, "x1", "g"), [t("x1.r2", 1), t("x1.r3", 1)]);
}

#[test]
fn nested_terminals_reach_the_outer_port() {
    let c = circuit(
        "nested",
        "* t\nV1 in 0 1\nXU1 in 0 amp\n.subckt amp P N\nR1 P m 1k\nX2 m N ld\n.ends\n\
         .subckt ld A B\nR1 A B 1k\nR2 A 0 1k\n.ends\n.op\n.end\n",
    );
    assert_eq!(terms(&c, "xu1", "p"), [t("xu1.r1", 0)]);
    // R2's `0` is the global ground, not port B
    assert_eq!(terms(&c, "xu1", "n"), [t("xu1.x2.r1", 1)]);
    assert_eq!(
        terms(&c, "xu1.x2", "a"),
        [t("xu1.x2.r1", 0), t("xu1.x2.r2", 0)]
    );
}
