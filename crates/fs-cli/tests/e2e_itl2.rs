//! LTspice's `.options itl2`: the Newton limit of a `.dc` sweep
//! point. `fastspice -b` on the probes `tests/decks/core/itl2/t<p>_<itl2>.net` against
//! LTspice 17.2.4's logs (`tests/fixtures/ltspice/core/itl2/`). Each probe is `B1 x 0 I=V(x)**p` fed from V1 through 1 Ohm, `.dc V1 1 10 9` (one jump 1 V -> 10 V; the 10 V
//! point's pure Newton from the 1 V solution needs N(p) iterations: 3: 6, 7: 11, 13: 19) and
//! `.meas dc vx find V(x) at 10`. When `itl2 < N(p)` the continued Newton fails and LTspice
//! re-solves the point with its direct Newton from the iterate (log: "Direct Newton iteration
//! for .op point succeeded."), which converges further (p = 3: 2, the continued Newton's
//! 2.00072 is a separate stopping detail). The branch probes
//! `b_<itl2>.net` (`B1 x 0 I=V(x)**3-3*V(x)`, x^3 - 2x = V1, `.dc V1 -3 0.5 3.5`: the 0.5 V
//! point's continued Newton needs 5 iterations to the lower branch -1.267; an OP from x = 0
//! lands on -0.2587) show that the re-solve starts from the iterate, not from x = 0: LTspice
//! stays on the lower branch for every itl2; `itl2=5` converges on iteration 5
//! (no off-by-one, unlike the direct limit). Skips when the decks are not present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// `vx` of a log's `.meas` lines.
fn vx(log: &str) -> Option<f64> {
    log.lines().find_map(|l| {
        let (n, rest) = l.split_once(':')?;
        if !n.trim().eq_ignore_ascii_case("vx") {
            return None;
        }
        rest.split('=')
            .nth(1)?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    })
}

/// Run `fastspice -b` on a copy of the deck; `(success, stderr, log)`.
fn run(name: &str) -> Option<(bool, String, String)> {
    let src = root().join(format!("tests/decks/core/itl2/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-itl2-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    Some((
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        log,
    ))
}

/// `itl2` is accepted, and a point whose continued Newton fails stays on its branch: every
/// probe's `vx` equals LTspice's to its 6 printed digits (the branches differ by 1.0 V, the
/// x^p re-solve from the continued value by 4e-4 relative, 80x the tolerance).
#[test]
fn itl2_binds_the_dc_point_newton_as_in_ltspice() {
    // (deck, LTspice's first point is solved by its silent first attempt, limit itl2: the pure
    // Newton from x = 0 needs at most itl2 iterations; its log then has no line for point 1).
    // t3_5 (x^3+x=1, itl2=5) and b_2..b_10 (x^3-2x=-3) log point 1; t7_8, t13_12 and b_0
    // (default itl2 = itl1) do not: their one line (none for b_0) is the 10 V point's re-solve
    let cases = [
        ("t3_5", false),
        ("t7_8", true),
        ("t13_12", true),
        ("b_0", true),
        ("b_2", false),
        ("b_4", false),
        ("b_5", false),
        ("b_6", false),
        ("b_10", false),
    ];
    for (name, lt_first_silent) in cases {
        let p = root().join(format!("tests/fixtures/ltspice/core/itl2/{name}.log"));
        let lt = fs_out::log::decode_log(&std::fs::read(&p).unwrap());
        let want = vx(&lt).unwrap_or_else(|| panic!("{name}: no vx in the fixture"));
        let Some((ok, err, log)) = run(name) else {
            return;
        };
        assert!(ok, "{name}: {err}");
        let got = vx(&log).unwrap_or_else(|| panic!("{name}: no vx:\n{log}"));
        assert!(
            (got - want).abs() <= 5e-6 * want.abs(),
            "{name}: vx {got} vs LTspice {want}"
        );
        // One OP status line per point the continuation did not solve, as LTspice's, in
        // sweep order. LTspice logs no line for a first point that its silent first attempt
        // solved; ours always logs the OP's line (accepted deviation): that first
        // line is dropped from ours before comparing.
        let status = |s: &str| -> Vec<String> {
            s.lines()
                .map(str::trim)
                .filter(|l| {
                    l.ends_with("succeeded.")
                        || l.ends_with("succeeded in finding the operating point.")
                })
                .map(String::from)
                .collect()
        };
        let mut ours = status(&log);
        assert!(!ours.is_empty(), "{name}: no OP status line:\n{log}");
        if lt_first_silent {
            ours.remove(0);
        }
        assert_eq!(ours, status(&lt), "{name}: OP status lines, log:\n{log}");
    }
}
