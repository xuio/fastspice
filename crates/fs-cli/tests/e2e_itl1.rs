//! The OP direct Newton's iteration limit: `fastspice -b` on the
//! probes `tests/decks/core/itl1/i<p>_<itl1>.net` against LTspice 17.2.4's logs
//! (`tests/fixtures/ltspice/core/itl1/`). Each probe is `B1 x 0 I=V(x)**p` fed from
//! 10 V through 1 Ohm with `.options gminsteps=0` (and `itl1=<itl1>` unless 0), whose pure
//! Newton from x = 0 needs a known iteration count N(p) (21: 49, 22: 51, 23: 54, 24: 56, 27: 63,
//! 30: 70, 40: 93, 43: 100). LTspice's direct Newton succeeds iff N(p) < max(itl1, 50) (default
//! 50; a solve converging on iteration max(itl1, 50) fails), else source stepping finds the OP.
//! The pairs sit on both sides of the limit: default, itl1 = 3 (raised to 50), 55, 70 (converges
//! on iteration 70), 100 (converges on iteration 100).
//!
//! fastspice needs one iteration more than LTspice where the last one moved V(x) by more than the
//! function test allows (`V(x)**p` must agree with its tangent, which LTspice
//! does not test for a current source). The limit is the same, so a probe that LTspice converges on
//! its last allowed iteration (`i21_0`, `i21_3`, `i23_55`) takes source stepping here. The probes
//! next to them (N = 47 and 51: `i20_0`, `i20_3`, `i22_55`) pin the limit from below. On every probe
//! V(x) is the exact root of `x + x^p = 10` within 1e-7 V (before up to 9e-6 V). Skips when the decks are not present.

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

/// The OP path (direct Newton or source stepping) is LTspice's on every probe except the three
/// that need their last iteration for the function test (module text), and the fixture
/// says what the table below says (the fixtures are the evidence for the expectations).
#[test]
fn direct_newton_limit_matches_ltspice() {
    // (deck, LTspice's direct Newton succeeds, fastspice's does)
    let cases = [
        ("i20_0", true, true),
        ("i21_0", true, false),
        ("i22_0", false, false),
        ("i20_3", true, true),
        ("i21_3", true, false),
        ("i22_3", false, false),
        ("i22_55", true, true),
        ("i23_55", true, false),
        ("i24_55", false, false),
        ("i27_70", true, true),
        ("i30_70", false, false),
        ("i40_100", true, true),
        ("i43_100", false, false),
    ];
    for (name, lt_direct, direct) in cases {
        let lt = lt_log(name);
        let path = |direct: bool| if direct { DIRECT } else { SOURCE };
        let (want, lt_want) = (path(direct), path(lt_direct));
        assert!(lt.contains(lt_want), "{name}: fixture lacks {lt_want:?}");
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
