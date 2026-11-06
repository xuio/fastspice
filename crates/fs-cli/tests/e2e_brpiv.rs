//! Branch pivot rule: a 0 V probe
//! source next to a sub-mOhm resistor at ~20 V. The structural matching pivoted the probe's branch
//! column on the terminal row carrying the 1/Rs conductance, so the probe current (~1 nA, a
//! reverse diode's leakage) came out of cancellation (noise ~eps * V / Rs: 5e-3 relative at
//! 1 mOhm, "Timestep too small" at 10 uOhm and 100 nOhm). LTspice is exact; the .meas results
//! must match its (decks `tests/decks/core/brpiv_*`, fixtures
//! `tests/fixtures/ltspice/core/brpiv_*.log`, LTspice 17.2.4 on an Apple M4 Mac). `brpiv_rs1m` is the silent
//! case (no error, I(Vp) off by 4e-3); `brpiv_rs100n_n10cfirst` is the control with the other
//! unknown order, exact with and without the rule.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// `name: ...=value` lines of a .meas log section, lower-case names.
fn meas(log: &str) -> Vec<(String, f64)> {
    log.lines()
        .filter_map(|l| {
            let (n, rest) = l.split_once(':')?;
            let v = rest.split('=').nth(1)?.split_whitespace().next()?;
            Some((n.trim().to_lowercase(), v.parse().ok()?))
        })
        .filter(|(n, _)| n.starts_with("ip"))
        .collect()
}

fn ours(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("fs-e2e-brpiv-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(root().join(format!("tests/decks/core/{name}.net")), &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
    std::fs::remove_dir_all(&dir).ok();
    log
}

#[test]
fn branch_probe_current_matches_ltspice() {
    let mut bad = vec![];
    for name in [
        "brpiv_rs1m",
        "brpiv_rs10u",
        "brpiv_rs100n",
        "brpiv_rs100n_n10cfirst",
    ] {
        let p = root().join(format!("tests/fixtures/ltspice/core/{name}.log"));
        let lt = meas(&fs_out::log::decode_log(
            &std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display())),
        ));
        assert_eq!(lt.len(), 3, "{name}: LTspice .meas {lt:?}");
        let o = meas(&ours(name));
        for (n, b) in &lt {
            let Some(&(_, a)) = o.iter().find(|(m, _)| m == n) else {
                bad.push(format!("{name}: no {n}"));
                continue;
            };
            // the cancellation noise was >= 5e-3 relative; LTspice and the rule agree to ~1e-5
            if (a - b).abs() > 1e-4 * b.abs() {
                bad.push(format!("{name} {n}: ours {a:e} LTspice {b:e}"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
