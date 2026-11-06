//! `.options fs_accept09=1` (probes q6/q7): LTspice accepts a
//! converged step only when the LTE estimate allows `newh > 0.9 h`; the default rule accepts from
//! `0.5 h` (G5-guarded). On the chirp RC deck LTspice 17.2.4 takes 1041 points (run;
//! fastspice 0.9 rule 1043, default 833); the 0.9 rule lands
//! within 2 % of that, the default takes clearly fewer. Skips when the deck is not present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn points(args: &[&str]) -> Option<u64> {
    let src: PathBuf = fs_spec::manifest_dir!().join("../../tests/decks/accept/acc_chirp_rc.net");
    if !fs_spec::test_input(&src) {
        return None;
    }
    let tag = args.join("").replace(['-', '='], "");
    let dir = std::env::temp_dir().join(format!("fs-e2e-acc09{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("acc_chirp_rc.net");
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .args(["--no-raw", "--stats"])
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    let k = stats.find("\"points\":").expect("points in stats");
    let v: String = stats[k + 9..]
        .chars()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    Some(v.parse().unwrap())
}

#[test]
fn accept09_matches_ltspice_point_count() {
    let Some(def) = points(&[]) else {
        return;
    };
    let a09 = points(&["--option", "fs_accept09=1"]).unwrap();
    let lt = 1041.0;
    assert!(
        (a09 as f64 - lt).abs() <= 0.02 * lt,
        "fs_accept09=1: {a09} points, LTspice {lt}"
    );
    // the band voltage-jump rejection (fs_bandv) judges the band steps across which the
    // chirp's node moves more than half its scale: the default keeps fewer points than the 0.9
    // rule (978 vs 1043 at the default fs_bandv=5; 959 at fs_bandv=3); without
    // it the band takes clearly fewer (833)
    assert!(
        (def as f64) < 0.97 * a09 as f64,
        "default rule: {def} points (expected fewer than the 0.9 rule's {a09})"
    );
    let nov = points(&["--option", "fs_bandv=0"]).unwrap();
    assert!(
        (nov as f64) < 0.9 * lt && nov < def,
        "fs_bandv=0: {nov} points (expected clearly fewer than LTspice's {lt} and the default {def})"
    );
    let off = points(&["--option", "fs_accept09=0"]).unwrap();
    assert_eq!(off, def, "fs_accept09=0 is the default");
    // the LT-compat step rules carry the 0.9 h acceptance; the deck is linear, so their
    // hard itl4 cut never fires and the run is the fs_accept09=1 run
    let lts = points(&["--option", "fs_ltstep=1"]).unwrap();
    assert_eq!(lts, a09, "fs_ltstep=1 includes fs_accept09=1");
    let lts0 = points(&["--option", "fs_ltstep=1", "--option", "fs_accept09=0"]).unwrap();
    assert_eq!(lts0, def, "an explicit fs_accept09=0 wins over fs_ltstep=1");
}
