//! Part of the fastspice BSIM4 port, derived from the UC Berkeley BSIM4.6.1 model (developed
//! by the UC Berkeley BSIM Research Group). Copyright 2006 Regents of the University of
//! California; used under the BSIM4 terms of use (B4TERMS_OF_USE), reproduced in `mod.rs` and
//! `NOTICE.txt` next to this file. Not MIT-0 (THIRD_PARTY.md).
//!
//! Sub-task A gates: b4set.c defaults, b4temp.c + b4check.c messages against
//! the LTspice fixtures `tests/fixtures/ltspice/devprobe/bsim4_chk_*.json`, finite size records.

use super::defs::{Inst, Model, NMOS};
use super::params::{Ty, set_inst, set_model};
use super::setup::{Msg, inst_defaults, model_defaults, nodes};
use super::temp::temp;
use crate::diode::CTOK;

const T27: f64 = 27.0 + CTOK;

fn root() -> std::path::PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// SPICE number with scale suffix (enough for the probe decks).
fn num(s: &str) -> f64 {
    let t = s.to_ascii_lowercase();
    let end = t
        .char_indices()
        .find(|&(i, c)| {
            !(c.is_ascii_digit()
                || c == '.'
                || c == '-'
                || c == '+'
                || (c == 'e'
                    && t[i + 1..]
                        .starts_with(|d: char| d.is_ascii_digit() || d == '-' || d == '+')))
        })
        .map(|(i, _)| i)
        .unwrap_or(t.len());
    let v: f64 = t[..end].parse().unwrap_or_else(|_| panic!("number {s}"));
    let sfx = &t[end..];
    let k = if sfx.starts_with("meg") {
        1e6
    } else if sfx.starts_with("mil") {
        25.4e-6
    } else {
        match sfx.chars().next() {
            Some('f') => 1e-15,
            Some('p') => 1e-12,
            Some('n') => 1e-9,
            Some('u') => 1e-6,
            Some('m') => 1e-3,
            Some('k') => 1e3,
            Some('g') => 1e9,
            Some('t') => 1e12,
            _ => 1.0,
        }
    };
    v * k
}

fn kv(tok: &str) -> Option<(String, &str)> {
    let (k, v) = tok.split_once('=')?;
    Some((k.to_ascii_lowercase(), v))
}

/// Model card -> Model (b4mpar.c semantics: TNOM in Celsius is stored in Kelvin).
fn model_from(line: &str) -> (String, Model) {
    let mut toks = line.split_whitespace();
    toks.next(); // .model
    let name = toks.next().unwrap().to_ascii_lowercase();
    let typ = toks.next().unwrap().to_ascii_lowercase();
    let mut m = Model::default();
    m.type_ = if typ == "pmos" { -1.0 } else { NMOS };
    m.type_given = true;
    for t in toks {
        let Some((k, v)) = kv(t) else { continue };
        if k == "level" {
            continue;
        }
        if k == "version" {
            assert_eq!(set_model(&mut m, &k, 0.0), Some(Ty::S));
            continue;
        }
        let x = num(v);
        assert!(set_model(&mut m, &k, x).is_some(), "model param {k}");
    }
    (name, m)
}

struct Deck {
    models: Vec<(String, Model)>,
    insts: Vec<(String, String, Inst)>, // (name, model, inst)
}

fn deck(file: &str) -> Deck {
    let text = std::fs::read_to_string(root().join("tests/decks/devprobe").join(file)).unwrap();
    // join '+' continuations
    let mut lines: Vec<String> = Vec::new();
    for l in text.lines() {
        if let Some(rest) = l.strip_prefix('+') {
            lines.last_mut().unwrap().push_str(&format!(" {rest}"));
        } else {
            lines.push(l.to_string());
        }
    }
    let mut d = Deck {
        models: vec![],
        insts: vec![],
    };
    for l in &lines {
        let lo = l.to_ascii_lowercase();
        if lo.starts_with(".model") {
            d.models.push(model_from(l));
        } else if lo.starts_with('m') {
            let toks: Vec<&str> = l.split_whitespace().collect();
            let mut h = Inst::default();
            for t in &toks[6..] {
                let (k, v) = kv(t).unwrap();
                assert!(set_inst(&mut h, &k, num(v)).is_some(), "inst param {k}");
            }
            d.insts.push((
                toks[0].to_ascii_lowercase(),
                toks[5].to_ascii_lowercase(),
                h,
            ));
        }
    }
    d
}

/// Node numbers as the caller fills them (b4set.c aliasing for nodes it does not create).
fn fill_nodes(h: &mut Inst, n: super::setup::Nodes) {
    (h.dnode, h.gnodeext, h.snode, h.bnode) = (1.0, 2.0, 3.0, 4.0);
    h.dnodeprime = if n.dprime { 5.0 } else { h.dnode };
    h.snodeprime = if n.sprime { 6.0 } else { h.snode };
    h.gnodeprime = if n.gprime { 7.0 } else { h.gnodeext };
    h.gnodemid = if n.gmid { 8.0 } else { h.gnodeext };
    h.dbnode = if n.dbnode { 9.0 } else { h.bnode };
    h.bnodeprime = if n.bnodeprime { 10.0 } else { h.bnode };
    h.sbnode = if n.sbnode { 11.0 } else { h.bnode };
    h.qnode = if n.qnode { 12.0 } else { 0.0 };
}

/// Run setup defaults + temp for every instance; messages in order.
fn run(d: &Deck) -> (Vec<Msg>, usize) {
    let mut msgs = Vec::new();
    let mut models = d.models.clone();
    for (_, m) in models.iter_mut() {
        model_defaults(m, T27, &mut msgs);
    }
    let mut ok = 0;
    for (iname, mname, h0) in &d.insts {
        let m = &mut models.iter_mut().find(|(n, _)| n == mname).unwrap().1;
        let mut h = h0.clone();
        inst_defaults(m, &mut h, &mut msgs);
        let n = nodes(m, &h, false, &mut msgs);
        fill_nodes(&mut h, n);
        if let Ok(pp) = temp(m, &mut h, T27, T27, iname, mname, &mut msgs) {
            ok += 1;
            let dbg = format!("{pp:?}{h:?}");
            assert!(
                !dbg.contains("NaN") && !dbg.contains("inf"),
                "{iname}: non-finite record"
            );
        }
    }
    (msgs, ok)
}

fn fixture_msgs(name: &str) -> Vec<String> {
    let p = root()
        .join("tests/fixtures/ltspice/devprobe")
        .join(format!("{name}.json"));
    let j: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
    let log: Vec<String> = match &j["log"] {
        serde_json::Value::Array(a) => a.iter().map(|v| v.as_str().unwrap().to_string()).collect(),
        v => v.as_str().unwrap().lines().map(str::to_string).collect(),
    };
    log.into_iter()
        .filter(|l| l.starts_with("Fatal") || l.starts_with("Warning"))
        .filter(|l| !l.starts_with("Warning: LTspice uses BSIM4 version"))
        .map(|l| l.trim_end().to_string())
        .collect()
}

#[test]
fn bare_nmos_defaults() {
    let mut m = Model::default();
    let mut msgs = Vec::new();
    model_defaults(&mut m, T27, &mut msgs);
    assert!(msgs.is_empty());
    assert_eq!(m.type_, NMOS);
    assert_eq!(
        (m.mobmod, m.capmod, m.diomod, m.rdsmod, m.rgatemod, m.permod),
        (0.0, 2.0, 1.0, 0.0, 0.0, 1.0)
    );
    assert_eq!((m.paramchk, m.binunit), (1.0, 1.0));
    assert_eq!(m.toxe, 30.0e-10);
    assert_eq!(m.toxp, m.toxe);
    assert_eq!(m.vth0, 0.7);
    assert_eq!(m.u0, 0.067);
    assert_eq!(m.tnom, T27);
    let mut h = Inst::default();
    inst_defaults(&m, &mut h, &mut msgs);
    assert_eq!((h.l, h.w, h.nf), (5.0e-6, 5.0e-6, 1.0));
    assert_eq!(h.sd, 2.0 * m.dmcg);
    let n = nodes(&m, &h, false, &mut msgs);
    assert!(!n.dprime && !n.sprime && !n.gprime && !n.qnode && !n.bnodeprime);
    // bare card: temp + check pass and the record is finite
    let pp = super::temp::temp(&mut m, &mut h, T27, T27, "m1", "x", &mut msgs).expect("temp");
    assert!(pp.leff > 0.0 && pp.weff > 0.0 && pp.u0temp.is_finite() && pp.vfbzbfactor.is_finite());
    assert!(msgs.iter().all(|m| !m.fatal), "{msgs:?}");
}

#[test]
fn invalid_selector_warnings() {
    let mut m = Model::default();
    m.capmod = 3.0;
    m.capmod_given = true;
    m.mobmod = 3.0;
    m.mobmod_given = true;
    let mut msgs = Vec::new();
    model_defaults(&mut m, T27, &mut msgs);
    let t: Vec<&str> = msgs.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        t,
        [
            "Warning: mobMod has been set to its default value: 0.",
            "Warning: capMod has been set to its default value: 2."
        ]
    );
}

#[test]
fn chk_fixtures() {
    let names = [
        "delta_neg",
        "lpe0",
        "ndep_neg",
        "nfactor_neg",
        "noff_out",
        "pclm_neg",
        "toxe_neg",
        "toxe_thin",
        "toxp_zero",
        "u0_neg",
        "w0_neg",
    ];
    let mut bad = Vec::new();
    for n in names {
        let d = deck(&format!("bsim4_chk_{n}.net"));
        let (msgs, _) = run(&d);
        let got: Vec<String> = msgs.iter().map(|m| m.text.trim_end().to_string()).collect();
        let want = fixture_msgs(&format!("bsim4_chk_{n}"));
        if got != want {
            bad.push(format!("{n}:\n  got  {got:?}\n  want {want:?}"));
        }
        let fatal = msgs.iter().any(|m| m.fatal);
        assert_eq!(fatal, want.iter().any(|l| l.starts_with("Fatal")), "{n}");
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn dc_vgs_records_and_warnings() {
    let d = deck("bsim4_dc_vgs.net");
    let (msgs, ok) = run(&d);
    assert_eq!(ok, d.insts.len());
    let mut got: Vec<String> = msgs.iter().map(|m| m.text.trim_end().to_string()).collect();
    got.sort();
    got.dedup();
    let mut want = fixture_msgs("bsim4_dc_vgs");
    want.sort();
    want.dedup();
    assert_eq!(got, want);
}

#[test]
fn geo_basics() {
    use super::geo::*;
    let (mut a, mut b, mut c, mut d) = (0.0, 0.0, 0.0, 0.0);
    num_finger_diff(3.0, 0.0, &mut a, &mut b, &mut c, &mut d);
    assert_eq!((a, b, c, d), (2.0, 1.0, 2.0, 1.0));
    num_finger_diff(4.0, 1.0, &mut a, &mut b, &mut c, &mut d);
    assert_eq!((a, b, c, d), (2.0, 2.0, 4.0, 0.0));
    let mut msgs = Vec::new();
    let mut r = 0.0;
    rds_eff_geo(
        1.0, 0.0, 1.0, 0.0, 1e-6, 10.0, 1e-7, 0.0, 0.0, 1.0, &mut r, &mut msgs,
    );
    assert_eq!(r, 10.0 * 1e-7 / 1e-6);
    pa_eff_geo(
        1.0, 11.0, 0.0, 1e-6, 1e-7, 0.0, 0.0, &mut a, &mut b, &mut c, &mut d, &mut msgs,
    );
    assert_eq!(
        msgs.last().unwrap().text,
        "Warning: Specified GEO = 11 not matched"
    );
}
