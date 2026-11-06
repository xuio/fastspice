//! B-source run-time expression semantics against LTspice, bit level
//! Decks `tests/decks/front/exprrt/` (`.op`, every B source loaded by a
//! resistor), fixtures `tests/fixtures/ltspice/front/exprrt/`:
//! - `rt_clamp`: no output clamp; all-constant expressions unsaturated (1e250, 1e305);
//! - `rt_simplify`: `x/x` → 1 up to the operand order of `+`/`*`, `(1/x)*x` → 1, not `x*x/x`;
//! - `rt_sat`, `rt_satops`: per-op saturation at `|r| > 1e200` of `*`, `/`, unary minus and
//!   functions, `+`/`-`/`if` never;
//! - `rt_div0`: `a/0` = ±1e200 by the sign of `a` (a zero divisor's sign ignored), `0/0` = +0;
//! - `rt_combine`: constant factors of `*`/`/` chains and terms of `+` chains combined, `/c` as
//!   `*(1/c)` (bitwise, 8 node values).
//!
//! Every column of the operating point equals LTspice's within 4 ulp (LTspice writes the node as
//! its companion model `(f - J x) + J x`, which rounds differently from ours by a few ulp on
//! sums) or 1e-12 relative (LTspice's own Newton residue on `rt_clamp`/`rt_sat` rows reading
//! nodes near 1e10..1e250). Declared exceptions (open): `int`/`round` above 2^63
//! (LTspice converts through int64), saturation inside an expression whose output is not
//! saturated (`u06`: LTspice's Jacobian of a saturated op is 0, ours only at the root).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::read_raw;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn last(p: &Plot, c: &str) -> f64 {
    match p.column(c) {
        Some(Column::Real(v)) => *v.last().unwrap(),
        _ => panic!("no real column {c}"),
    }
}

fn ulps(a: f64, b: f64) -> u64 {
    let o = |x: f64| {
        let i = x.to_bits() as i64;
        if i < 0 { i64::MIN - i } else { i }
    };
    o(a).abs_diff(o(b))
}

/// Mismatching columns of deck `name` (ours vs LTspice), skipping names containing any `skip`.
fn mismatches(name: &str, skip: &[&str]) -> Option<Vec<String>> {
    let src = root().join(format!("tests/decks/front/exprrt/{name}.net"));
    let text = fs_spec::read_test_input(&src)?;
    let dir = std::env::temp_dir().join(format!("fs-e2e-exprrt-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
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
    let ours = read_raw(&std::fs::read(deck.with_extension("raw")).expect("raw")).expect("raw");
    std::fs::remove_dir_all(&dir).ok();
    let p = root().join(format!("tests/fixtures/ltspice/front/exprrt/{name}.raw"));
    let lt = read_raw(&std::fs::read(&p).expect("LT raw")).expect("LT raw");
    let (o, l) = (ours.plots.last().unwrap(), lt.plots.last().unwrap());
    let mut bad = vec![];
    for c in &l.names {
        let c = c.to_lowercase();
        if skip.iter().any(|s| c.contains(s)) {
            continue;
        }
        let (a, b) = (last(o, &c), last(l, &c));
        if !b.is_finite() {
            continue;
        }
        let ok = a.to_bits() == b.to_bits()
            || (a.is_finite()
                && (ulps(a, b) <= 4 || (a - b).abs() <= 1e-12 * fs_spec::fmax(a.abs(), b.abs())));
        if !ok {
            bad.push(format!("{name} {c}: ours {a:e} LTspice {b:e}"));
        }
    }
    Some(bad)
}

#[test]
fn runtime_expression_semantics_match_ltspice() {
    let mut bad = vec![];
    for (name, skip) in [
        ("rt_clamp", &[][..]),
        ("rt_simplify", &[][..]),
        ("rt_sat", &["u06"][..]),
        ("rt_satops", &["tint", "tround"][..]),
        ("rt_div0", &[][..]),
        ("rt_combine", &[][..]),
    ] {
        match mismatches(name, skip) {
            Some(b) => bad.extend(b),
            None => return,
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
