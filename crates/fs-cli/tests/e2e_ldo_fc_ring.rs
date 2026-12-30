//! trapezoidal ringing rectified by a behavioural clamp.
//! Deck `tests/decks/core/ldo_fc_ring.net`: a comparator snaps its stiff output node (4.5 ns)
//! while a limit()-clamped current of that node charges a 1 uF cap; an unrelated clamp flips on
//! every step. The chattering clamp used to fill the G4 suspension window, so the snap was
//! stepped across at order 2 (no order-1 restart): the stiff node rang step to step for seconds
//! and the clamp rectified the ringing into ~27.5 uA (V(nr) 4.13 V at 0.5 s instead of 1.4 V).
//! The .meas results must match LTspice 17.2.4 (fixture
//! `tests/fixtures/ltspice/core/ldo_fc_ring.log`).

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
        .filter(|(n, _)| n.starts_with("nr"))
        .collect()
}

fn ours(name: &str, abl: Option<&str>, args: &[&str]) -> String {
    let tag = format!("{}-{}", abl.unwrap_or("def"), args.len());
    let dir = std::env::temp_dir().join(format!("fs-e2e-ldofc-{name}-{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(root().join(format!("tests/decks/core/{name}.net")), &deck).unwrap();
    let mut cmd = Command::new(fs_spec::bin_exe!("fastspice"));
    if let Some(a) = abl {
        cmd.env("FASTSPICE_FS2_ABLATION", a);
    }
    let out = cmd
        .args(args)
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

fn check(abl: Option<&str>, args: &[&str]) -> Vec<String> {
    let name = "ldo_fc_ring";
    let p = root().join(format!("tests/fixtures/ltspice/core/{name}.log"));
    let lt = meas(&fs_out::log::decode_log(
        &std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display())),
    ));
    assert_eq!(lt.len(), 3, "{name}: LTspice .meas {lt:?}");
    let o = meas(&ours(name, abl, args));
    let mut bad = vec![];
    for (n, b) in &lt {
        let Some(&(_, a)) = o.iter().find(|(m, _)| m == n) else {
            bad.push(format!("{name}: no {n}"));
            continue;
        };
        // the rectified ringing put V(nr) 1.5..2.7 V high; settled values agree to a few mV
        if (a - b).abs() > 5e-3 * b.abs() {
            bad.push(format!("{name} {n}: ours {a:e} LTspice {b:e}"));
        }
    }
    bad
}

#[test]
fn rectified_trap_ringing_matches_ltspice() {
    let bad = check(None, &[]);
    assert!(bad.is_empty(), "{bad:#?}");
}

/// With G4's order-1 restarts off (ablation bit 64) the
/// snap is stepped across at order 2 and the stiff node rings; the clamp flips in lock-step
/// with the ringing, so G18's lock-step link rejects the ringing candidate and retries it at
/// order 1. Without that link (`fs_ghostb=0`) V(nr) runs away (4.13 V at 0.5 s).
/// The deck is `.tran ... UIC`; LTspice's first step after `uic` (the default)
/// no longer sets up the runaway even without the link, so the link is pinned under FSSPEC-1's
/// first step (`fs_uicfirst=0`), where it is still the only thing that stops it.
/// A located edge of the clamp ends the ringing too, so the link is tested without that.
#[test]
fn lock_step_clamp_ringing_is_caught_by_g18() {
    let bad = check(Some("64"), &["--option", "fs_bedge=0"]);
    assert!(bad.is_empty(), "{bad:#?}");
    let bad = check(
        Some("64"),
        &["--option", "fs_bedge=0", "--option", "fs_uicfirst=0"],
    );
    assert!(bad.is_empty(), "fs_uicfirst=0: {bad:#?}");
    let bad = check(
        Some("64"),
        &[
            "--option",
            "fs_bedge=0",
            "--option",
            "fs_uicfirst=0",
            "--option",
            "fs_ghostb=0",
        ],
    );
    assert_eq!(
        bad.len(),
        3,
        "fs_uicfirst=0 fs_ghostb=0 must leave the runaway: {bad:#?}"
    );
}
