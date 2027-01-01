//! A hysteresis `SW` switch interrupting an inductor current
//! (latch, 4.9 G4 crossing-only switch decision, 4.9 G12). Decks
//! `tests/decks/sw_interrupt/`, LTspice 17.2.4 fixtures `tests/fixtures/ltspice/sw_interrupt/`.
//! Skips when the decks are not present.
//!
//! - `interrupt_vs_ltspice` (`sx_*`): the run neither creeps toward the threshold (Zeno steps,
//!   an external deck before the latch) nor collapses its step after the flip (order-1 restart across the
//!   jump, before V1): point count within 10 % of LTspice's, no step below 1e-14 s after the
//!   flip, the inductor current at the flip and the turn-off instant as LTspice's;
//! - `floating_cluster_stays_bounded` (`sc_*`): 1.3e12 V before V1 (round-off chaos after
//!   1e-16 s steps); now bounded, no G12 firing. The remaining peak gap to LTspice (sc_nodz
//!   1.9e4 V vs 903 V, sc_dz 1.0e4 V vs 121 V) is LTspice's default inductor `Rpar` (open),
//!   so the bound here is loose;
//! - `implausible_value_warns` (`g12_kick`): a 3e7 V LC ring on a 1 V circuit is reported in
//!   the log, on stderr and in stats.json (G12, warn only);
//! - `g12_stop_ends_the_run` (`g12_stop`, `g12_stop_off`): a jump beyond the G12 limit within
//!   one round-off-scale step stops the run (G12 stop), unless `.options fs_g12stop=0`.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::read_raw;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn col<'a>(p: &'a Plot, n: &str) -> &'a [f64] {
    match p.column(n) {
        Some(Column::Real(v)) => v,
        _ => panic!("no column {n} in {:?}", p.names),
    }
}

struct Run {
    code: i32,
    stderr: String,
    log: String,
    stats: String,
    raw: Option<fs_out::raw::RawFile>,
}

fn run(name: &str) -> Option<Run> {
    let src = root().join(format!("tests/decks/sw_interrupt/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-swint-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--stats")
        .output_timeout()
        .expect("spawn fastspice");
    let raw = std::fs::read(deck.with_extension("raw"))
        .ok()
        .and_then(|b| read_raw(&b).ok());
    let log = std::fs::read(deck.with_extension("log")).unwrap_or_default();
    let log = String::from_utf16_lossy(
        &log.chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect::<Vec<_>>(),
    );
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    Some(Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        log,
        stats,
        raw,
    })
}

/// The integer counter `key` of a stats.json text.
fn counter(stats: &str, key: &str) -> Option<u64> {
    let at = stats.find(&format!("\"{key}\":"))? + key.len() + 3;
    let s = stats[at..].trim_start();
    s[..s.find(|c: char| !c.is_ascii_digit())?].parse().ok()
}

fn interp(t: &[f64], y: &[f64], x: f64) -> f64 {
    let k = t.partition_point(|&v| v < x).clamp(1, t.len() - 1);
    let (t0, t1) = (t[k - 1], t[k]);
    if t1 == t0 {
        return y[k];
    }
    y[k - 1] + (y[k] - y[k - 1]) * (x - t0) / (t1 - t0)
}

/// Switch state through the 0 V meters (LTspice smooths currents, not these node voltages):
/// the first point after `t0` where the switch resistance exceeds 1 kOhm (Ron = 0.5, Roff = 1G),
/// and the inductor current (through the 330 Ohm resistor) per point.
fn turn_off(p: &Plot, t0: f64) -> (f64, Vec<f64>) {
    let t: Vec<f64> = col(p, "time").iter().map(|v| v.abs()).collect();
    let (qa, sb, s, ch) = (
        col(p, "v(qa)"),
        col(p, "v(sb)"),
        col(p, "v(s)"),
        col(p, "v(ch)"),
    );
    let i: Vec<f64> = (0..t.len()).map(|k| (s[k] - ch[k]) / 330.0).collect();
    let k = (0..t.len())
        .find(|&k| t[k] > t0 && i[k] != 0.0 && ((qa[k] - sb[k]) / i[k]).abs() > 1e3)
        .expect("the switch turns off");
    (t[k], i)
}

#[test]
fn interrupt_vs_ltspice() {
    let mut bad = Vec::new();
    for name in ["sx_base", "sx_vh0", "sx_vh5", "sx_vh5_g"] {
        let Some(r) = run(name) else {
            return;
        };
        if r.code != 0 {
            bad.push(format!("{name}: exit {}: {}", r.code, r.stderr));
            continue;
        }
        let ours = &r.raw.expect("our raw").plots[0];
        let lt =
            std::fs::read(root().join(format!("tests/fixtures/ltspice/sw_interrupt/{name}.raw")))
                .expect("LTspice raw");
        let lt = &read_raw(&lt).expect("raw").plots[0];
        let (to, tl) = (col(ours, "time"), col(lt, "time"));
        let ratio = to.len() as f64 / tl.len() as f64;
        if !(0.9..=1.1).contains(&ratio) {
            bad.push(format!("{name}: {} points, LTspice {}", to.len(), tl.len()));
        }
        let (off_o, i_o) = turn_off(ours, 1.2e-6);
        let (off_l, i_l) = turn_off(lt, 1.2e-6);
        let hmin = to
            .windows(2)
            .filter(|w| w[0] >= off_o)
            .map(|w| w[1] - w[0])
            .fold(f64::INFINITY, fs_spec::fmin);
        if hmin < 1e-14 {
            bad.push(format!("{name}: step {hmin:e} after the turn-off"));
        }
        // the turn-off within 0.5 ns of LTspice's (the control falls 5 V in 0.5 ns: LTspice
        // turns off inside the hysteresis band on a retry, ours at the first point past it)
        if (off_o - off_l).abs() > 0.5e-9 {
            bad.push(format!("{name}: turn-off at {off_o:e}, LTspice {off_l:e}"));
        }
        let tl: Vec<f64> = tl.iter().map(|t| t.abs()).collect();
        let (io, il) = (interp(to, &i_o, 1.2e-6), interp(&tl, &i_l, 1.2e-6));
        if (io - il).abs() > 1e-2 * il.abs() {
            bad.push(format!("{name}: i(L) at 1.2 us {io:e}, LTspice {il:e}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn floating_cluster_stays_bounded() {
    let mut bad = Vec::new();
    for name in ["sc_nodz", "sc_dz"] {
        let Some(r) = run(name) else {
            return;
        };
        if r.code != 0 {
            bad.push(format!("{name}: exit {}: {}", r.code, r.stderr));
            continue;
        }
        if counter(&r.stats, "g12_points") != Some(0) {
            bad.push(format!("{name}: G12 fired: {}", r.stderr));
        }
        let p = &r.raw.expect("our raw").plots[0];
        let t = col(p, "time");
        let hmin = t
            .windows(2)
            .map(|w| w[1] - w[0])
            .fold(f64::INFINITY, fs_spec::fmin);
        if hmin < 1e-15 {
            bad.push(format!("{name}: step {hmin:e}"));
        }
        let vmax = p
            .names
            .iter()
            .filter(|n| n.starts_with("v("))
            .flat_map(|n| col(p, n).iter())
            .fold(0.0f64, |m, v| fs_spec::fmax(m, v.abs()));
        // the IC = 15 kV storage capacitor is the largest legitimate node voltage
        if vmax > 1e5 {
            bad.push(format!("{name}: max |v| {vmax:e}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn implausible_value_warns() {
    let Some(r) = run("g12_kick") else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let w = "WARNING: implausible node voltage";
    assert!(
        r.stderr.contains(w) && r.stderr.contains("V(c)"),
        "{}",
        r.stderr
    );
    assert!(r.log.contains(w), "{}", r.log);
    assert!(
        counter(&r.stats, "g12_points").is_some_and(|n| n > 0),
        "{}",
        r.stats
    );
}

/// G12 stop: a node without capacitance jumps to ~3e11 V within
/// one 0.1 fs step (round-off scale): the run fails loudly (`diverged`, exit 1); with
/// `.options fs_g12stop=0` the same jump only warns (G12).
#[test]
fn g12_stop_ends_the_run() {
    let Some(r) = run("g12_stop") else {
        return;
    };
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert!(
        r.stderr.contains("solution diverged at t=1.0000000")
            && r.stderr.contains(": V(c) jumped to")
            && r.stderr.contains("run stopped (G12 stop)"),
        "{}",
        r.stderr
    );
    let Some(off) = run("g12_stop_off") else {
        return;
    };
    assert_eq!(off.code, 0, "{}", off.stderr);
    assert!(
        off.stderr.contains("WARNING: implausible node voltage") && off.stderr.contains("V(c)"),
        "{}",
        off.stderr
    );
    assert!(
        counter(&off.stats, "g12_points").is_some_and(|n| n > 0),
        "{}",
        off.stats
    );
}
