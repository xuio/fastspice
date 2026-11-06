//! `.meas` functions glued to their parenthesis (`AVG(v(out))`, `WHEN(v(out)=0.8)`)
//! measure like the spaced form, checked against the LTspice 17.2.4 log of
//! tests/decks/meas/meas_glued (every measurement, values within 2e-3 relative; a measurement
//! LTspice FAIL'ed must fail here too).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn run_log(name: &str) -> String {
    let src = root().join(format!("tests/decks/meas/{name}.net"));
    let dir = std::env::temp_dir().join(format!("fs-e2e-measglued-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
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

/// `(name, Some(value), is_when_time)` for `name: <expr>=<v> ...` / `name=<v> ...` /
/// `name: (cond) AT <t>`, `None` for a FAIL'ed (LTspice) or declined (fastspice) one.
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
        // fastspice declines a card it cannot parse with a named log error (meas:syntax)
        if let Some(n) = l
            .trim_start()
            .strip_prefix("Error: ")
            .and_then(|r| r.split_once(':'))
            .map(|(n, _)| n)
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
        // the value follows the last `=` before ` FROM`/` at`/` AT` (or the line end)
        let head = l
            .find(" FROM ")
            .or_else(|| l.find(" at "))
            .or_else(|| l.find(" AT "))
            .map_or(l, |p| &l[..p]);
        // a WHEN result is its time: `name: (cond) AT <t>`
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
fn glued_meas_functions_match_ltspice() {
    let p = root().join("tests/fixtures/ltspice/meas/meas_glued.log");
    let lt = results(&fs_out::log::decode_log(
        &std::fs::read(p).expect("LT fixture"),
    ));
    assert!(lt.len() >= 28, "LT fixture parsed {} results", lt.len());
    let ours = results(&run_log("meas_glued"));
    let mut bad = Vec::new();
    for (name, want, is_time) in &lt {
        let got = ours.iter().find(|(n, ..)| n == name).map(|(_, x, _)| *x);
        // a WHEN time also within 1e-6 s (0.05 % of the 2 ms run: step placement, not parsing)
        let floor = if *is_time { 1e-6 } else { 0.0 };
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
}
