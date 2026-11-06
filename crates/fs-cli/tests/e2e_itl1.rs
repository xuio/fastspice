//! The OP direct Newton's iteration limit: `fastspice -b` on the
//! probes `tests/decks/core/itl1/i<p>_<itl1>.net` against LTspice 17.2.4's logs
//! (`tests/fixtures/ltspice/core/itl1/`). Each probe is `B1 x 0 I=V(x)**p` fed from
//! 10 V through 1 Ohm with `.options gminsteps=0` (and `itl1=<itl1>` unless 0), whose pure
//! Newton from x = 0 needs a known iteration count N(p) (21: 49, 22: 51, 23: 54, 24: 56, 27: 63,
//! 30: 70, 40: 93, 43: 100). LTspice's direct Newton succeeds iff N(p) < max(itl1, 50) (default
//! 50; a solve converging on iteration max(itl1, 50) fails), else source stepping finds the OP.
//! The pairs sit on both sides of the limit: default, itl1 = 3 (raised to 50), 55, 70 (converges
//! on iteration 70), 100 (converges on iteration 100). Skips when the decks are not present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

const DIRECT: &str = "Direct Newton iteration for .op point succeeded.";
const SOURCE: &str = "Source stepping succeeded in finding the operating point.";

/// Run `fastspice -b` on a copy of the deck; `(success, stderr, log)`.
fn run(name: &str) -> Option<(bool, String, String)> {
    let src = root().join(format!("tests/decks/core/itl1/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-itl1-{name}-{}", common::tmp_tag()));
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

fn lt_log(name: &str) -> String {
    let p = root().join(format!("tests/fixtures/ltspice/core/itl1/{name}.log"));
    fs_out::log::decode_log(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display())))
}

/// The OP path (direct Newton or source stepping) is LTspice's on every probe, and the fixture
/// says what the table below says (the fixtures are the evidence for the expectations).
#[test]
fn direct_newton_limit_matches_ltspice() {
    // (deck, LTspice's direct Newton succeeds)
    let cases = [
        ("i21_0", true),
        ("i22_0", false),
        ("i21_3", true),
        ("i22_3", false),
        ("i23_55", true),
        ("i24_55", false),
        ("i27_70", true),
        ("i30_70", false),
        ("i40_100", true),
        ("i43_100", false),
    ];
    for (name, direct) in cases {
        let lt = lt_log(name);
        let want = if direct { DIRECT } else { SOURCE };
        assert!(lt.contains(want), "{name}: fixture lacks {want:?}");
        let Some((ok, err, log)) = run(name) else {
            return;
        };
        assert!(ok, "{name}: {err}");
        assert!(log.contains(want), "{name}: want {want:?}, log:\n{log}");
        if !direct {
            assert!(
                !log.contains(DIRECT),
                "{name}: direct Newton succeeded:\n{log}"
            );
        }
    }
}
