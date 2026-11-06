//! The OP method order: after a failed direct Newton, LTspice
//! 17.2.4 runs its gmin stepping (first diagonal 10 S, raised to 100 S ... while none
//! converged) before source stepping. `fastspice -b` on the probes
//! `tests/decks/core/oporder/*.net` against LTspice's logs (`tests/fixtures/ltspice/core/oporder/`)
//! Each probe is `B1 x 0 I=V(x)**p` fed from 10 V through 1 Ohm, whose direct Newton
//! from x = 0 needs ~2.3p iterations (> 49, so it fails): p = 41, 61 (gmin stepping from 10 S),
//! 81 (LTspice raises the first diagonal to 100 S), 81 with `gminsteps=0` (source stepping) and
//! 81 with `srcsteps=0` (gmin stepping). Before our gmin stepping from 1e-3 S failed on
//! these and source stepping found the OP. Skips when the decks are not present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

const GMIN: &str = "Gmin stepping succeeded in finding the operating point.";
const SOURCE: &str = "Source stepping succeeded in finding the operating point.";

/// Run `fastspice -b` on a copy of the deck; `(success, stderr, log)`.
fn run(name: &str) -> Option<(bool, String, String)> {
    let src = root().join(format!("tests/decks/core/oporder/{name}.net"));
    if !src.exists() {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-oporder-{name}-{}", common::tmp_tag()));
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
    let p = root().join(format!("tests/fixtures/ltspice/core/oporder/{name}.log"));
    fs_out::log::decode_log(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display())))
}

/// The value of the `V(x)` line of an operating-point listing.
fn vx(log: &str) -> f64 {
    let l = log
        .lines()
        .find(|l| l.trim_start().starts_with("V(x)"))
        .unwrap_or_else(|| panic!("no V(x) line:\n{log}"));
    l.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// The OP path is LTspice's on every probe (the fixtures say what the table says) and the OP
/// value agrees.
#[test]
fn op_method_order_matches_ltspice() {
    // (deck, LTspice's OP path)
    let cases = [
        ("g41", GMIN),
        ("g61", GMIN),
        ("g81", GMIN),
        ("g81_nogmin", SOURCE),
        ("g81_nosrc", GMIN),
    ];
    for (name, want) in cases {
        let lt = lt_log(name);
        assert!(lt.contains(want), "{name}: fixture lacks {want:?}");
        assert!(
            lt.contains("Direct Newton iteration failed"),
            "{name}: fixture: the direct Newton did not fail"
        );
        let Some((ok, err, log)) = run(name) else {
            return;
        };
        assert!(ok, "{name}: {err}");
        assert!(log.contains(want), "{name}: want {want:?}, log:\n{log}");
        let (a, b) = (vx(&log), vx(&lt));
        assert!(
            (a - b).abs() <= 1e-5 * b.abs(),
            "{name}: V(x) {a} vs LTspice {b}"
        );
    }
}
