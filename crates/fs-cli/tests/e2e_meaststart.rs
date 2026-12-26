//! `.meas` of a `.tran` with tstart > 0 measures, as LTspice 17.2.4, on `time - tstart`
//! over the saved rows only: windows and points inside `0..tstop - tstart` measure, FROM/TO/AT
//! given in absolute time beyond that span (or below 0) FAIL, TD beyond the span finds no
//! crossing, and a WHEN level reached only before tstart FAILs. Checked against the LTspice log
//! of tests/decks/meas/meaststart (every measurement, values within 2e-3 relative; a
//! measurement LTspice FAIL'ed must fail here too); the out-of-range FAILs are explained on
//! stderr (`meas:tstart-axis`, once per card; the .log stays LTspice's).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// (log, stderr) of a fastspice batch run of tests/decks/meas/<name>.net.
fn run(name: &str) -> (String, String) {
    let src = root().join(format!("tests/decks/meas/{name}.net"));
    let dir = std::env::temp_dir().join(format!("fs-e2e-meaststart-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{name}: {err}");
    let log = fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
    std::fs::remove_dir_all(&dir).ok();
    (log, err)
}

/// `(name, Some(value), is_when_time)` for `name: <expr>=<v> ...` / `name=<v> ...` /
/// `name: (cond) AT <t>`, `None` for a FAIL'ed one.
fn results(log: &str) -> Vec<(String, Option<f64>, bool)> {
    let mut v = Vec::new();
    for l in log.lines() {
        if let Some(n) = l
            .strip_prefix("Measurement \"")
            .and_then(|r| r.strip_suffix("\" FAIL'ed"))
        {
            v.push((n.to_lowercase(), None, false));
            continue;
        }
        let Some(end) = l.find([':', '=']) else {
            continue;
        };
        let name = &l[..end];
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let head = l
            .find(" FROM ")
            .or_else(|| l.find(" at "))
            .or_else(|| l.find(" AT "))
            .map_or(l, |p| &l[..p]);
        let is_time = l.contains(" AT ") && !l.contains(" FROM ");
        let val = match l.split_once(" AT ") {
            Some((_, t)) if is_time => t.trim().parse::<f64>().ok(),
            _ => head
                .rfind('=')
                .and_then(|eq| head[eq + 1..].trim().parse::<f64>().ok()),
        };
        if let Some(x) = val {
            v.push((name.to_lowercase(), Some(x), is_time));
        }
    }
    v
}

#[test]
fn tstart_meas_match_ltspice() {
    let p = root().join("tests/fixtures/ltspice/meas/meaststart.log");
    let lt = results(&fs_out::log::decode_log(
        &std::fs::read(p).expect("LT fixture"),
    ));
    assert_eq!(lt.len(), 32, "LT fixture parsed {} results", lt.len());
    let (log, err) = run("meaststart");
    let ours = results(&log);
    let mut bad = Vec::new();
    for (name, want, is_time) in &lt {
        let got = ours.iter().find(|(n, ..)| n == name).map(|(_, x, _)| *x);
        // a WHEN time also within 1e-7 s (0.05 % of the 0.2 ms saved span: step placement)
        let floor = if *is_time { 1e-7 } else { 0.0 };
        let ok = match (want, got) {
            (None, Some(None)) => true,
            (Some(w), Some(Some(g))) => {
                let tol = 2e-3 * if w.abs() > 1e-6 { w.abs() } else { 1e-6 };
                (g - w).abs() <= if tol > floor { tol } else { floor }
            }
            _ => false,
        };
        if !ok {
            bad.push(format!("{name}: LT {want:?} ours {got:?}"));
        }
    }
    assert!(bad.is_empty(), "mismatches:\n{}", bad.join("\n"));
    // the FROM/TO/AT FAILs are explained on stderr, once per card; the no-crossing FAILs
    // (TD or level beyond the saved span) are not
    let hinted: Vec<&str> = err
        .lines()
        .filter(|l| l.contains("meas:tstart-axis"))
        .collect();
    for m in [
        "abs_in",
        "rel_strad",
        "rel_neg",
        "abs_to",
        "abs_max",
        "find_abs",
        "r_neg",
    ] {
        let card = format!(".meas tran {m} ");
        assert_eq!(
            hinted.iter().filter(|l| l.contains(&card)).count(),
            1,
            "{m}: {hinted:#?}"
        );
    }
    assert_eq!(hinted.len(), 7, "{hinted:#?}");
    assert!(
        hinted[0].contains("0..0.0002 s") && hinted[0].contains("tstart = 0.0007 s"),
        "{}",
        hinted[0]
    );
}
