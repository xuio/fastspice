//! `.print` items end to end against LTspice 17.2.4: expression items `{...}` save at
//! most one `V()`, the `V(*)` / `I(*)` / `IB(*)` wildcards save the top-level vectors of their
//! class, `W(*)` / `P(*)` nothing, and a `.print` that saves nothing is fatal ("Bad .save
//! request"). Probe decks `tests/decks/devprobe/print_*.net`, fixtures
//! `tests/fixtures/ltspice/devprobe/print_*.json` (LTspice 17.2.4 on an Apple M4 Mac).

mod common;

use common::*;

/// Probes LTspice runs that we decline on purpose, with the key. Since `V(*)` writes a
/// top-level T line's internal nodes (`V(t1#i1)`, `V(t1#int1)`, ...) and the internal nodes
/// of top-level devices (`V(q1#base)`, `V(d1#int1)`, ...) like LTspice, a BSIM4's and
/// a VDMOS body node behind Rb included; none declined now.
const DECLINED: &[(&str, &str)] = &[];

/// Fewest probes the test must find (no vacuous pass).
const MIN_PROBES: usize = 50;

/// The column names of a fixture (any plot type; [`fixture`] reads real rows only).
fn fixture_names(name: &str) -> Vec<String> {
    let p = root().join(format!("tests/fixtures/ltspice/devprobe/{name}.json"));
    let s = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{name}: {e}"));
    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
    (v["names"].as_array())
        .unwrap_or_else(|| panic!("{name}: no names"))
        .iter()
        .map(|n| n.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn print_items_save_what_ltspice_saves() {
    let dir = root().join("tests/fixtures/ltspice/devprobe");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        eprintln!("skip: fixtures not present");
        return;
    };
    let mut names: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_suffix(".json")
                .filter(|s| s.starts_with("print_"))
                .map(str::to_string)
        })
        .collect();
    names.sort();
    assert!(names.len() >= MIN_PROBES, "only {} probes", names.len());
    let mut fails = Vec::new();
    for name in &names {
        let log = fixture_log(name).unwrap_or_else(|| panic!("{name}: no fixture log"));
        let lt_fatal = log.iter().any(|l| l.starts_with("Fatal Error"));
        let run = try_run_deck_with(name, &[], |t| t)
            .unwrap_or_else(|| panic!("{name}: probe deck missing"));
        if let Some((_, key)) = DECLINED.iter().find(|(n, _)| n == name) {
            assert!(!lt_fatal, "{name}: LTspice fails, not a deliberate decline");
            match &run {
                Err(e) if e.contains(key) => {}
                _ => fails.push(format!("{name}: expected the decline {key}")),
            }
            continue;
        }
        if lt_fatal {
            match &run {
                Err(e) if e.contains("lt:print:empty") => {}
                Err(e) => fails.push(format!("{name}: fails, but not lt:print:empty: {e}")),
                Ok(_) => fails.push(format!("{name}: LTspice stops (Bad .save request), we run")),
            }
            continue;
        }
        let run = match run {
            Ok(r) => r,
            Err(e) => {
                fails.push(format!("{name}: LTspice runs, we fail: {e}"));
                continue;
            }
        };
        let lt_names = fixture_names(name);
        let plot = &run.plots[0];
        // the saved vectors (the axis aside; an operating point has none), case-insensitive as
        // in LTspice
        let axis = plot.axis.unwrap_or(usize::MAX);
        let skip = usize::from(plot.axis.is_some());
        let mut want: Vec<String> = lt_names
            .iter()
            .skip(skip)
            .map(|n| n.to_lowercase())
            .collect();
        let mut have: Vec<String> = (plot.names.iter().enumerate())
            .filter(|&(k, _)| k != axis)
            .map(|(_, n)| n.to_lowercase())
            .collect();
        // device-internal nodes (`V(q1#base)`): in LTspice's order, per device and within it
        if want.iter().any(|n| n.contains('#')) && want != have {
            fails.push(format!("{name}: column order {have:?}, LTspice {want:?}"));
            continue;
        }
        want.sort();
        have.sort();
        if want != have {
            fails.push(format!("{name}: columns {have:?}, LTspice {want:?}"));
            continue;
        }
        // the values: transient node voltages within 1 % of the LTspice span
        if lt_names[0] == "time" {
            let lt = fixture(name).unwrap_or_else(|| panic!("{name}: no fixture rows"));
            for n in plot
                .names
                .iter()
                .filter(|n| n.to_lowercase().starts_with("v("))
            {
                let lt_l = (
                    lt.0.iter().map(|c| c.to_lowercase()).collect(),
                    lt.1.clone(),
                );
                let (err, t) = tran_err(plot, &lt_l, &n.to_lowercase(), 1e-3);
                if err > 1e-2 {
                    fails.push(format!(
                        "{name}: {n} off by {err:.3e} of the span at t={t:e}"
                    ));
                }
            }
        }
    }
    assert!(
        fails.is_empty(),
        "{} of {} probes:\n{}",
        fails.len(),
        names.len(),
        fails.join("\n")
    );
}

/// A BSIM4 transient whose OP LTspice finds by inspection (".OP point found by
/// inspection." in the fixture log: every source 0 at t = 0) failed at t = 0 with `Eval(m6)`
/// (no OP load, so the first-step charge guard saw state1 = 0 against the zero-bias charges).
/// The deck of the `V(*)` probe with its top-level nodes printed instead, in check mode, every
/// rdsmod/rgatemod/rbodymod combination (all ran into the same failure), against the LTspice
/// 17.2.4 rows of the 1/1/1 deck for that one.
#[test]
fn bsim4_op_by_inspection_runs_like_ltspice() {
    let name = "print_vi_bsim4";
    let log = fixture_log(name).expect("fixture log");
    assert!(log.iter().any(|l| l == ".OP point found by inspection."));
    let lt = fixture(name).expect("fixture rows");
    let lt = (lt.0.iter().map(|c| c.to_lowercase()).collect(), lt.1);
    let mut fails = Vec::new();
    for flags in ["0 0 0", "1 0 0", "0 1 0", "0 0 1", "1 1 1"] {
        let f: Vec<&str> = flags.split(' ').collect();
        let edit = |t: String| {
            let t = t.replace(
                "rdsmod=1 rgatemod=1 rbodymod=1",
                &format!("rdsmod={} rgatemod={} rbodymod={}", f[0], f[1], f[2]),
            );
            assert!(t.contains(".print tran V(*)"));
            t.replace(".print tran V(*)", ".print tran V(a) V(b) V(d6)")
        };
        let run = match try_run_deck_with(name, &["--mode", "check"], edit).expect("deck") {
            Ok(r) => r,
            Err(e) => {
                fails.push(format!("{flags}: fails: {e}"));
                continue;
            }
        };
        if flags != "1 1 1" {
            continue;
        }
        let plot = &run.plots[0];
        for col in ["v(a)", "v(b)", "v(d6)"] {
            assert!(
                plot.names.iter().any(|n| n.to_lowercase() == col),
                "no {col}"
            );
            let (err, t) = tran_err(plot, &lt, col, 1e-3);
            eprintln!("{col}: {err:.3e} of the span (worst at t={t:e})");
            if err > 1e-2 {
                fails.push(format!("{col} off by {err:.3e} of the span at t={t:e}"));
            }
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}
