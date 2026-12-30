//! Test support: a minimal deck scanner for the public probe decks (the real front end is
//! fs-front; this only extracts `.param`, `.func`, `.meas` and the first analysis), and the
//! comparison rule.
#![allow(dead_code)]

use std::path::PathBuf;

use fs_out::AnalysisKind;
use fs_out::meas::{MeasEnv, MeasSpec, Num, ParamDef, parse_meas};
use fs_spec::{fmax, fmin};

pub fn fixtures() -> PathBuf {
    fs_spec::manifest_dir!().join("../../tests/fixtures/ltspice/meas")
}
pub fn decks() -> PathBuf {
    fs_spec::manifest_dir!().join("../../tests/decks/meas")
}

#[derive(Default, Debug)]
pub struct Deck {
    pub title: String,
    pub params: Vec<(String, ParamDef)>,
    pub funcs: Vec<(String, Vec<String>, String)>,
    pub meas: Vec<String>,
    pub analysis: Option<AnalysisKind>,
}

fn strip_comment(l: &str) -> &str {
    let mut depth = 0i32;
    for (i, c) in l.char_indices() {
        match c {
            '(' | '{' => depth += 1,
            ')' | '}' => depth -= 1,
            ';' if depth <= 0 => return &l[..i],
            _ => {}
        }
    }
    l
}

/// Split `a=1 b = {x*2}` into (name, value) pairs at top level.
fn assignments(s: &str) -> Vec<(String, String)> {
    let mut toks: Vec<String> = vec![];
    let mut cur = String::new();
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '(' | '{' => depth += 1,
            ')' | '}' => depth -= 1,
            _ => {}
        }
        if c.is_whitespace() && depth <= 0 {
            if !cur.is_empty() {
                toks.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        toks.push(cur);
    }
    let mut merged: Vec<String> = vec![];
    for t in toks {
        if let Some(m) = merged.last_mut() {
            if t.starts_with('=') || m.ends_with('=') {
                m.push_str(&t);
                continue;
            }
        }
        merged.push(t);
    }
    merged
        .into_iter()
        .filter_map(|t| {
            t.split_once('=')
                .map(|(a, b)| (a.trim().to_string(), b.trim().to_string()))
        })
        .collect()
}

pub fn scan(text: &str) -> Deck {
    let mut d = Deck::default();
    let mut lines: Vec<String> = vec![];
    for (i, raw) in text.lines().enumerate() {
        if i == 0 {
            d.title = raw.to_string();
            continue;
        }
        let l = strip_comment(raw).trim_end();
        if let Some(rest) = l.trim_start().strip_prefix('+') {
            if let Some(last) = lines.last_mut() {
                last.push(' ');
                last.push_str(rest);
            }
            continue;
        }
        lines.push(l.to_string());
    }
    for l in lines {
        let t = l.trim();
        if t.starts_with('*') || t.is_empty() {
            continue;
        }
        let low = t.to_lowercase();
        let word = low.split_whitespace().next().unwrap_or("");
        match word {
            ".param" | ".params" => {
                let rest = &t[word.len()..];
                for (k, v) in assignments(rest) {
                    d.params.push((k.to_lowercase(), ParamDef::Text(v)));
                }
            }
            ".func" => {
                let rest = t[5..].trim();
                if let Some(open) = rest.find('(') {
                    let name = rest[..open].trim().to_lowercase();
                    let close = rest.find(')').unwrap();
                    let args = rest[open + 1..close]
                        .split(',')
                        .map(|a| a.trim().to_lowercase())
                        .collect();
                    let body = rest[close + 1..].trim().trim_start_matches('=').trim();
                    let body = body
                        .strip_prefix('{')
                        .and_then(|b| b.strip_suffix('}'))
                        .unwrap_or(body);
                    d.funcs.push((name, args, body.to_string()));
                }
            }
            ".meas" | ".measure" => d.meas.push(t.to_string()),
            ".tran" | ".ac" | ".dc" | ".noise" | ".op" | ".tf" if d.analysis.is_none() => {
                d.analysis = AnalysisKind::from_keyword(&word[1..]);
            }
            _ => {}
        }
    }
    d
}

/// `.step a=1 b=-2` lines of an LTspice log, per step (names lower case; signed values).
pub fn step_lines(log: &str) -> Vec<Vec<(String, f64)>> {
    log.lines()
        .filter_map(|l| l.strip_prefix(".step "))
        .map(|rest| {
            rest.split_whitespace()
                .filter_map(|kv| kv.split_once('='))
                .map(|(k, v)| {
                    let (neg, body) = match v.strip_prefix('-') {
                        Some(b) => (true, b),
                        None => (false, v.strip_prefix('+').unwrap_or(v)),
                    };
                    let x = fs_out::si::si_value(body).unwrap_or(f64::NAN);
                    (k.to_lowercase(), if neg { -x } else { x })
                })
                .collect()
        })
        .collect()
}

/// The deck's parameters with step k's swept values.
pub fn env_for(d: &Deck, steps: &[Vec<(String, f64)>], k: usize) -> MeasEnv {
    let mut env = MeasEnv {
        params: d.params.clone(),
        funcs: d.funcs.clone(),
        probe_map: vec![],
        powers: vec![],
    };
    for (n, v) in steps.get(k).into_iter().flatten() {
        env.params.retain(|(p, _)| p != n);
        env.params.push((n.clone(), ParamDef::Value(*v)));
    }
    env
}

/// The deck's `.meas` cards after `{}` substitution with the last step (LTspice rule), parsed;
/// cards that do not parse are returned as errors.
pub fn specs_for(
    d: &Deck,
    default: AnalysisKind,
    steps: &[Vec<(String, f64)>],
) -> (Vec<MeasSpec>, Vec<String>) {
    let last = env_for(d, steps, steps.len().saturating_sub(1));
    let mut specs = vec![];
    let mut errs = vec![];
    for m in &d.meas {
        let (t, _) = fs_out::meas::braces::substitute(m, &last);
        match parse_meas(&t, default) {
            Ok(s) => specs.push(s),
            Err(e) => errs.push(format!("{m}: {e}")),
        }
    }
    (specs, errs)
}

pub const RTOL: f64 = 2e-5; // LTspice prints 6 significant digits
pub const ATOL: f64 = 1e-12;

/// `close()` of test_meas_vs_ltspice.py.
pub fn close(a: Option<Num>, b: Option<Num>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return a.is_none() && b.is_none();
    };
    match (a, b) {
        (Num::R(x), Num::R(y)) => {
            if x == y || (x.is_nan() && y.is_nan()) {
                return true; // equal (incl. inf) or both NaN (LTspice prints nan/inf)
            }
            (x - y).abs() <= RTOL * fmax(x.abs(), y.abs()) + ATOL
        }
        _ => {
            let (za, zb) = (a.to_c(), b.to_c());
            let (ma, mb) = (za.abs(), zb.abs());
            if ma < 1e-30 && mb < 1e-30 {
                return true;
            }
            let mag_ok = (ma - mb).abs() <= RTOL * fmax(ma, mb) * 10.0 + ATOL;
            let q = za.div(zb);
            let ph_ok = fmin(ma, mb) < 1e-9 || q.arg().abs() < 1e-4 * 57.3;
            mag_ok && ph_ok
        }
    }
}

pub fn show(v: Option<Num>) -> String {
    match v {
        None => "FAIL".into(),
        Some(Num::R(x)) => format!("{x:.6e}"),
        Some(Num::C(z)) => format!("({:.6e},{:.6e})", z.re, z.im),
    }
}
