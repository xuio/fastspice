//! Expression semantics against the reference evaluator `meas.Env`.
//!
//! Fixtures (`tests/fixtures/expr/`, generated with the reference converter): the 39
//! LTspice-checked cases of its expression tests and 3000 seeded
//! random expressions over every operator and function. Each expression is evaluated by
//! fs-front as a `.param`-level constant (a V source value) and compared with Env's value
//! handed on the way LTspice hands a computed instance value on (15-digit text,
//! `fs_front::num::round15`).

use fs_front::num::round15;
use fs_front::{FrontOptions, Severity, load};

fn parse_hex(s: &str) -> f64 {
    match s {
        "nan" => return f64::NAN,
        "inf" => return f64::INFINITY,
        "-inf" => return f64::NEG_INFINITY,
        _ => {}
    }
    let (neg, s) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let s = s.strip_prefix("0x").expect("hex float");
    let (mant, exp) = s.split_once('p').expect("exponent");
    let (ip, fp) = mant.split_once('.').unwrap_or((mant, ""));
    let mut m: u64 = u64::from_str_radix(ip, 16).expect("int part");
    for c in fp.chars() {
        m = m * 16 + c.to_digit(16).expect("hex digit") as u64;
    }
    let mut e: i32 = exp.parse().expect("exp");
    e -= 4 * fp.len() as i32;
    let mut v = m as f64; // exact: m < 2^53
    while e > 0 {
        v *= 2.0;
        e -= 1;
    }
    while e < 0 {
        v *= 0.5;
        e += 1;
    }
    if neg { -v } else { v }
}

fn ulps(a: f64, b: f64) -> u64 {
    if a == b {
        return 0;
    }
    if a.is_sign_negative() != b.is_sign_negative() {
        return u64::MAX;
    }
    a.to_bits().abs_diff(b.to_bits())
}

struct Outcome {
    exact: usize,
    close: usize,
    bad: Vec<String>,
}

fn run(fixture: &str, tag: &str) -> Outcome {
    let root = fs_spec::manifest_dir!().join("../..");
    let text = std::fs::read_to_string(root.join("tests/fixtures/expr").join(fixture)).unwrap();
    let j: serde_json::Value = serde_json::from_str(&text).unwrap();
    let params = j["params"].as_object().unwrap();
    let cases = j["cases"].as_array().unwrap();
    let mut deck = String::from("* expression oracle\n.param");
    for (k, v) in params {
        deck.push_str(&format!(" {k}={}", v.as_str().unwrap()));
    }
    deck.push('\n');
    for (i, c) in cases.iter().enumerate() {
        deck.push_str(&format!(
            "V{i} n{i} 0 {{{}}}\n",
            c["expr"].as_str().unwrap()
        ));
    }
    deck.push_str(".tran 1u\n.end\n");
    let dir = std::env::temp_dir().join(format!("fs-front-expr-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("oracle.net");
    std::fs::write(&path, deck).unwrap();
    let d = load(&path, &FrontOptions::default()).unwrap();
    let c = &d.circuits[0];
    let mut by_line = std::collections::HashMap::new();
    for g in &d.diagnostics {
        if g.severity >= Severity::Unsupported {
            if let Some(l) = g.loc {
                by_line.insert(l.line, g.message.clone());
            }
        }
    }
    let mut out = Outcome {
        exact: 0,
        close: 0,
        bad: Vec::new(),
    };
    for (i, case) in cases.iter().enumerate() {
        let e = case["expr"].as_str().unwrap();
        let want = round15(parse_hex(case["value"].as_str().unwrap()), true);
        let line = i as u32 + 3;
        let got = c
            .instances
            .iter()
            .find(|x| x.name == format!("v{i}"))
            .and_then(|x| x.source.as_ref())
            .and_then(|s| s.dc);
        let Some(got) = got else {
            out.bad.push(format!(
                "{e}: no value ({})",
                by_line.get(&line).cloned().unwrap_or_default()
            ));
            continue;
        };
        if (got.is_nan() && want.is_nan()) || got == want {
            out.exact += 1;
        } else if got.is_finite()
            && want.is_finite()
            && (ulps(got, want) <= 4 || (got - want).abs() <= 1e-14 * want.abs())
        {
            // a few-ulp libm difference can move the 15th digit of the hand-over
            out.close += 1;
        } else {
            out.bad.push(format!("{e}: got {got:e}, Env {want:e}"));
        }
    }
    std::fs::remove_dir_all(&dir).ok();
    out
}

#[test]
fn ltspice_39_cases() {
    let o = run("ltspice39.json", "39");
    assert!(o.bad.is_empty(), "mismatches:\n{}", o.bad.join("\n"));
    assert_eq!(o.exact + o.close, 39);
    // every one of the 39 is bitwise equal to Env
    assert_eq!(o.exact, 39, "{} only within 4 ulp", o.close);
}

/// Known, documented semantic differences from Env:
/// - `min`/`max`/`limit`/`uramp` follow the spec's `a > b ? a : b` instead of numpy's NaN
///   propagation;
/// - LTspice's parameter context, where it differs from Env (probes
///   `tests/decks/front/parity/ctx_*_p`): `pwrs(0,y<0)` = inf, `asin`/`acos` clamp,
///   `acosh(x<1)` = 0, `pow(x<0, frac)` = 0, `ln(0)` = -inf (Env: NaN for all), `pwrs`;
/// - spellings LTspice does not resolve in a parameter (`&& || ?: !=`, `**` of a negative base
///   with a non-integer exponent): declined, never silently evaluated (probes `syn*_p_*`).
fn known_difference(e: &str) -> bool {
    ["min(", "max(", "limit(", "uramp("]
        .iter()
        .any(|f| e.contains(f))
        || ltspice_param_rule(e)
        || e.contains("no value (LTspice")
        || e.contains("no value (?:")
        // meas.Env sorts table points; LTspice reads them as written (probes
        // fe2/expr/ts_*, fs-expr `prim::table`): only strictly increasing x points agree
        || unsorted_table(e)
        || e.contains("non-integer exponent")
        || mixed_bool_chain(e)
}

/// `e` uses at least two different ones of the binary `|`, `^`, `&` (not `||`/`&&`): LTspice
/// gives them one precedence level, left-associative (probes
/// `tests/decks/front/exprbool`), Env keeps C's `|` < `^` < `&`.
fn mixed_bool_chain(e: &str) -> bool {
    let b = e.as_bytes();
    let single = |c: u8| {
        (0..b.len())
            .any(|i| b[i] == c && (i == 0 || b[i - 1] != c) && (i + 1 == b.len() || b[i + 1] != c))
    };
    b"|^&".iter().filter(|&&c| single(c)).count() >= 2
}

/// Some `table(x, x1, y1, ...)` in `e` has x points that are not strictly increasing numbers.
fn unsorted_table(e: &str) -> bool {
    let low = e.to_ascii_lowercase();
    let mut rest = low.as_str();
    while let Some(k) = rest.find("table(") {
        let body = &rest[k + 6..];
        let (mut depth, mut end, mut parts, mut start) = (0i32, body.len(), Vec::new(), 0);
        for (i, c) in body.char_indices() {
            match c {
                '(' => depth += 1,
                ')' if depth == 0 => {
                    end = i;
                    break;
                }
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(&body[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        parts.push(&body[start..end]);
        let xs: Vec<Option<f64>> = parts
            .iter()
            .skip(1)
            .step_by(2)
            .map(|p| p.trim().parse().ok())
            .collect();
        if xs.iter().any(|x| x.is_none()) || xs.windows(2).any(|w| w[1] <= w[0]) {
            return true;
        }
        rest = &body[end.min(body.len())..];
    }
    false
}

fn ltspice_param_rule(e: &str) -> bool {
    // pwrs(0, y): LTspice's x < 0 ? -|x|**y : x**y (pwrs(0,-1) = inf, probe ctx_pwrs0_p) gives
    // pwrs(0,0) = 1 where Env's sgn(x)*|x|**y gives 0
    e.contains("pwrs(")
        || e.contains("Env NaN")
            && [
                "pwrs(", "asin(", "acos(", "acosh(", "pow(", "ln(", "log(", "log10(", "**",
            ]
            .iter()
            .any(|f| e.contains(f))
}

#[test]
fn random_differential() {
    let o = run("random.json", "rnd");
    let real: Vec<&String> = o.bad.iter().filter(|b| !known_difference(b)).collect();
    eprintln!(
        "random expressions: {} exact, {} within 4 ulp, {} differ ({} explained: NaN rules of min/max/limit/uramp, LTspice parameter rules and declines)",
        o.exact,
        o.close,
        o.bad.len(),
        o.bad.len() - real.len()
    );
    for b in o.bad.iter().take(40) {
        eprintln!("  {b}");
    }
    assert!(
        real.is_empty(),
        "unexplained mismatches:\n{}",
        real.iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
}
