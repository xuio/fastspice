//! An LC oscillator must start. Deck
//! `tests/decks/core/lc_osc_startup.net`: a 50 MHz tank whose loop gain passes 1 at ~1.6 ms while
//! the step is 1 us. Until then the tank rings only at the uV level of the start-up seed; the
//! charge-unit G3 forced order 1 on that seed (tank-cap charge steps below `chgtol`, the
//! inductor flux) and damped it away: no oscillation, silently. Onset and late amplitude must
//! match LTspice 17.2.4 (fixture `tests/fixtures/ltspice/core/lc_osc_startup.log`)
//! within 10 %.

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
        .filter(|(n, _)| n == "ton" || n == "pplate")
        .collect()
}

#[test]
fn lc_oscillator_starts_like_ltspice() {
    let name = "lc_osc_startup";
    let p = root().join(format!("tests/fixtures/ltspice/core/{name}.log"));
    let lt = meas(&fs_out::log::decode_log(
        &std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display())),
    ));
    assert_eq!(lt.len(), 2, "{name}: LTspice .meas {lt:?}");
    let dir = std::env::temp_dir().join(format!("fs-e2e-lcosc-{}", common::tmp_tag()));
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
    let o = meas(&log);
    for (n, b) in &lt {
        let a = o
            .iter()
            .find(|(m, _)| m == n)
            .map(|x| x.1)
            .unwrap_or_else(|| panic!("{name}: no {n} (the oscillator did not start?)\n{log}"));
        assert!(
            (a - b).abs() <= 0.1 * b.abs(),
            "{name} {n}: ours {a:e} LTspice {b:e}"
        );
    }
}
