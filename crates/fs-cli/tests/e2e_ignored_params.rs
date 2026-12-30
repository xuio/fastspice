//! `m=` and `temp=` on every kind of element either change the result, or the deck is
//! declined, or the log names the element and the parameter that is ignored.

mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::path::Path;
use std::process::Command;

/// Name, card (`out`, `in`, `o2` have resistors to ground), whether the temperature matters.
const CARDS: [(&str, &str, bool); 24] = [
    ("r", "RX out 0 1k tc=1m", true),
    ("c", "CX out 0 1n tc=1m", true),
    ("l", "LX out 0 1m", false),
    ("d", "DX out 0 DM", true),
    ("ideal d", "DX out 0 DI", false),
    ("q", "QX out out 0 QM", true),
    ("m", "MX out out 0 0 MM l=1u w=10u", true),
    ("j", "JX out 0 0 JM", true),
    ("s", "SX out 0 in 0 SM", true),
    ("w", "WX out 0 V1 WM", true),
    ("b i", "BX out 0 I=V(out)*1m", true),
    ("b v", "BX o2 0 V=V(out)", true),
    ("b r", "BX out 0 R=1k+V(in)", true),
    ("e", "EX o2 0 out 0 2", true),
    ("g", "GX out 0 out 0 1m", true),
    ("f", "FX out 0 V1 0.1", true),
    ("h", "HX o2 0 V1 10", true),
    ("i", "IX out 0 1m", true),
    ("v", "VX o2 0 1", true),
    ("t", "TX out 0 o2 0 Z0=50 Td=1n", true),
    ("a", "AX in 0 0 0 0 0 o2 0 BUF", true),
    ("k", "L1 out 0 1m\nL2 o2 0 1m\nKX L1 L2 0.5", true),
    ("laplace", "EX o2 0 out 0 Laplace=1/(1+1u*s)", true),
    ("vdmos", "MX out out 0 VM", true),
];

/// The result line and the whole log; `None`: declined.
fn run(dir: &Path, k: usize, card: &str) -> Option<(String, String)> {
    let deck = format!(
        "* one element\nV1 in 0 PULSE(0 1 0 1u 1u 1 2)\nR1 in out 1k\nR2 out 0 10k\nR3 o2 0 1k\n\
         {card}\n.model DM D(Is=1e-9)\n.model DI D(Ron=100 Roff=1Meg Vfwd=0.2)\n\
         .model QM NPN(Bf=50)\n.model MM NMOS(Vto=0.3 Kp=1m)\n.model JM NJF(Beta=1m Vtotc=-2m)\n\
         .model VM VDMOS(Vto=0.3 Kp=1 Vtotc=-2m)\n\
         .model SM SW(Ron=1k Roff=1Meg Vt=0.5)\n.model WM CSW(Ron=1k Roff=1Meg It=10u)\n\
         .tran 0 5u 0 50n\n.meas tran a FIND V(out) AT 3u\n.meas tran b FIND V(o2) AT 3u\n\
         .options measdgt=12\n.end\n"
    );
    let f = format!("k{k}.net");
    std::fs::write(dir.join(&f), deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(dir)
        .args(["-b", &f])
        .output_timeout()
        .expect("run fastspice");
    if !out.status.success() {
        return None;
    }
    let log = std::fs::read(dir.join(format!("k{k}.log"))).unwrap();
    let log = fs_out::log::decode_log(&log);
    let lines = log
        .lines()
        .filter(|l| l.starts_with("a: ") || l.starts_with("b: "));
    Some((lines.collect::<Vec<_>>().join("\n"), log))
}

#[test]
fn m_and_temp_are_used_or_named() {
    let d = TempDir::new("ignored_params");
    for (k, (what, card, warm)) in CARDS.iter().enumerate() {
        let (plain, log) =
            run(d.path(), k, card).unwrap_or_else(|| panic!("{what}: {card} does not run"));
        assert!(!log.contains("is ignored"), "{what}: {log}");
        for p in ["m=2", "temp=77"] {
            if p == "temp=77" && !warm {
                continue;
            }
            let Some((with, log)) = run(d.path(), k, &format!("{card} {p}")) else {
                continue; // declined
            };
            let named = log.contains(&format!("x: {p} is ignored"));
            assert!(
                (with != plain) != named,
                "{what} {p}: changed {}, named {named}\n{log}",
                with != plain
            );
        }
        // values that change nothing have no line
        for p in ["m=1", "temp=27"] {
            if let Some((with, log)) = run(d.path(), k, &format!("{card} {p}")) {
                assert_eq!(with, plain, "{what} {p}");
                assert!(!log.contains("is ignored"), "{what} {p}: {log}");
            }
        }
    }
}
