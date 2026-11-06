//! -c end to end: `fastspice -b` on the devprobe `.op` decks with an R that has
//! two plain values (LTspice 17.2.4 uses the last one) or a part-number-like value, every
//! value of LTspice's "Operating Bias Point Solution" table against ours.

mod common;

use common::*;

/// `(name, value)` rows of the LTspice log's operating point table.
fn lt_op(log: &[String]) -> Vec<(String, f64)> {
    let mut rows = Vec::new();
    let mut on = false;
    for l in log {
        if l.starts_with("Operating Bias Point Solution") {
            on = true;
            continue;
        }
        if !on {
            continue;
        }
        let w: Vec<&str> = l.split_whitespace().collect();
        match w.as_slice() {
            [n, v, _] if n.contains('(') => match v.parse::<f64>() {
                Ok(v) => rows.push((n.to_ascii_lowercase(), v)),
                Err(_) => break,
            },
            [] => continue,
            _ => break,
        }
    }
    rows
}

/// Compares every OP table value; returns the number of values compared.
fn check(name: &str, must: &[&str]) -> Option<usize> {
    let (Some(run), Some(log)) = (run_deck(name, &["--raw-double"]), fixture_log(name)) else {
        eprintln!("skip: {name} not present");
        return None;
    };
    let lt = lt_op(&log);
    assert!(!lt.is_empty(), "{name}: no OP table in the LTspice log");
    let p = run.plots.first().expect("one plot");
    let mut n = 0;
    for (col, want) in &lt {
        let Some(fs_out::plot::Column::Real(v)) = p.column(col) else {
            assert!(
                !must.contains(&col.as_str()),
                "{name}: no column {col}\n{}",
                run.log
            );
            continue;
        };
        // the LTspice log prints 6 significant digits
        let e = rel(v[0], *want, 1e-15);
        eprintln!("{name} {col}: ours {:e} LTspice {want:e} rel {e:.2e}", v[0]);
        assert!(e < 1e-5, "{name} {col}: ours {:e} LTspice {want:e}", v[0]);
        n += 1;
    }
    for m in must {
        assert!(lt.iter().any(|(c, _)| c == m), "{name}: LTspice has no {m}");
    }
    Some(n)
}

/// Two plain values on an R -> the last one, with a warning naming the dropped token.
#[test]
fn r_two_plain_values_take_the_last() {
    for name in [
        "valparse_r2_two",
        "valparse_r2_rkm_two",
        "valparse_r2_pn_nomod",
        "valparse_r2_pn_npn",
        "valparse_r2_pn_res_only",
        "valparse_rmod_pn",
    ] {
        let Some(n) = check(name, &["v(a)", "i(r1)"]) else {
            return;
        };
        assert!(n >= 2, "{name}: {n} values compared");
    }
    let run = run_deck("valparse_r2_two", &[]).expect("deck");
    let all = format!("{}{}", run.log, run.stderr);
    assert!(
        all.contains("dropped 1k, using the last one, 2k"),
        "no value-replaced warning:\n{all}"
    );
}

/// -c: part-number-like R values and diode areas (`2N3904` read as a number like LTspice).
#[test]
fn part_number_values_match_ltspice() {
    for (name, must) in [
        ("valparse_rval_pn", &["v(a)", "i(r1)"][..]),
        ("valparse_area_pn", &["v(a)", "i(d1)", "i(d2)"][..]),
    ] {
        let Some(n) = check(name, must) else {
            return;
        };
        assert!(n >= must.len(), "{name}: {n} values compared");
    }
}
