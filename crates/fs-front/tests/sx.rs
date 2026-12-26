//! SIMetrix/SIMPLIS dialect: the netlist preprocessor wired into
//! the loader and the elaborator, on the own test decks `tests/decks/front/sx/`.

use std::path::PathBuf;

use fs_front::library::Dialect;
use fs_front::{Deck, FrontOptions, Severity, load};
use fs_ir::{Circuit, Value};

fn deck(name: &str) -> Deck {
    let p = fs_spec::manifest_dir!()
        .join("../../tests/decks/front/sx")
        .join(format!("{name}.net"));
    load(&p, &FrontOptions::default()).unwrap()
}

fn keys(d: &Deck, sev: Severity) -> Vec<String> {
    d.diagnostics
        .iter()
        .filter(|x| x.severity == sev)
        .map(|x| x.key.clone())
        .collect()
}

fn bad(d: &Deck) -> Vec<String> {
    d.diagnostics
        .iter()
        .filter(|x| x.severity >= Severity::Unsupported)
        .map(|x| format!("{} {}", x.key, x.message))
        .collect()
}

/// The `value` (or `key`) parameter of instance `name`.
fn num(c: &Circuit, name: &str, key: &str) -> f64 {
    let i = c
        .instances
        .iter()
        .find(|i| &*i.name == name)
        .unwrap_or_else(|| {
            panic!(
                "{name} missing; have {:?}",
                c.instances.iter().map(|i| &*i.name).collect::<Vec<_>>()
            )
        });
    match i.params.iter().find(|p| &*p.key == key).map(|p| &p.value) {
        Some(Value::Num(x)) => *x,
        v => panic!("{name}.{key}: {v:?}"),
    }
}

#[test]
fn preprocessor_programs_run_per_instance() {
    let d = deck("sx_ok");
    assert!(bad(&d).is_empty(), "{:#?}", bad(&d));
    let c = &d.circuits[0];
    // LADDER N=4 RTOT=4k: R1..R4 of 1k from the .WHILE loop and the `{` lines
    for k in 1..=4 {
        assert_eq!(num(c, &format!("xl.r{k}"), "value"), 1000.0);
    }
    assert!(c.instances.iter().all(|i| &*i.name != "xl.r5"));
    // defaults N=3 RTOT=3k
    for k in 1..=3 {
        assert_eq!(num(c, &format!("xd.r{k}"), "value"), 1000.0);
    }
    assert!(c.instances.iter().all(|i| &*i.name != "xd.r4"));
    // .IF/.ELSE nesting, case-insensitive string ==, `!` line, pinnames: skipped
    assert_eq!(num(c, "xp1.r1", "value"), 2000.0);
    assert_eq!(num(c, "xp2.r1", "value"), 20000.0);
    assert_eq!(num(c, "xp3.r1", "value"), 1000.0);
    // a global .VAR seen through ExistVec and its value
    assert_eq!(num(c, "xg.r1", "value"), 2000.0);
    // a numeric var read by a .model
    assert!(c.instances.iter().any(|i| &*i.name == "xm.d1"));
    let m = c
        .models
        .iter()
        .find(|m| m.params.iter().any(|p| &*p.key == "is"))
        .expect("diode model");
    let is = m.params.iter().find(|p| &*p.key == "is").unwrap();
    assert_eq!(is.value, Value::Num(2e-15));
    // the trailer line is skipped with one warning; SIMetrix-only cards are notes
    assert_eq!(keys(&d, Severity::Warning), ["sx:trailer"]);
    let notes = keys(&d, Severity::Note);
    assert!(notes.iter().any(|k| k == "sx:dot:graph"), "{notes:?}");
    assert!(notes.iter().any(|k| k == "sx:dot:keep"), "{notes:?}");
    for f in [
        "sx:bang",
        "sx:pp:var",
        "sx:pp:while",
        "sx:pp:if",
        "sx:pp:textline",
        "sx:subckt:vars",
    ] {
        assert!(d.features.contains_key(f), "{f}");
    }
}

#[test]
fn simplis_primitives_decline_by_name() {
    let d = deck("sx_prim");
    let u = keys(&d, Severity::Unsupported);
    for k in ["sx:prim:vcsw", "sx:prim:icqneg", "sx:xspice:d_and"] {
        assert!(u.iter().any(|x| x == k), "{k}: {:#?}", bad(&d));
    }
    assert!(keys(&d, Severity::Error).is_empty(), "{:#?}", bad(&d));
}

#[test]
fn error_while_max_and_nesting() {
    let d = deck("sx_err");
    let e = keys(&d, Severity::Error);
    assert_eq!(e, ["sx:pp:error"], "{:#?}", bad(&d));
    assert!(
        d.diagnostics
            .iter()
            .any(|x| x.key == "sx:pp:error" && x.message.contains("R must be positive"))
    );
    assert_eq!(keys(&d, Severity::Warning), ["sx:pp:while-max"]);
    let d = deck("sx_nest");
    assert_eq!(
        keys(&d, Severity::Error)
            .iter()
            .filter(|k| *k == "sx:pp:nesting")
            .count(),
        2,
        "{:#?}",
        bad(&d)
    );
}

#[test]
fn dialect_is_detected_from_the_library_marker() {
    // the deck itself stays LTspice; the marked library is SIMetrix
    let dir = std::env::temp_dir().join(format!("fs-sx-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p: PathBuf = dir.join("m.net");
    std::fs::write(&p, "* t\n.var x=1\nR1 a 0 1k\nV1 a 0 1\n.op\n.end\n").unwrap();
    let d = load(&p, &FrontOptions::default()).unwrap();
    // without the marker the SIMetrix card still declines the deck (unchanged)
    assert!(
        keys(&d, Severity::Unsupported)
            .iter()
            .any(|k| k == "sx:dialect")
    );
    let fo = FrontOptions {
        dialect: Some(Dialect::Simetrix),
        ..FrontOptions::default()
    };
    let d = load(&p, &fo).unwrap();
    assert!(bad(&d).is_empty(), "{:#?}", bad(&d));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Dialect split of the parameter-list reading: a SIMetrix `.subckt`
/// and X line keep their unglued tokens, so `a=1 vars: b=2` is parameter `a` plus var `b`
/// (the glue would read `a` as `1 vars:`); an LTspice deck keeps the glue
/// (`P=2 + 3` is 5, `P=2 / 4` is 0.5).
#[test]
fn param_list_reading_is_split_by_dialect() {
    let d = deck("sx_mix");
    assert!(bad(&d).is_empty(), "{:#?}", bad(&d));
    let c = &d.circuits[0];
    assert_eq!(num(c, "x1.r1", "value"), 2000.0);
    assert_eq!(num(c, "x1.r2", "value"), 3000.0);
    assert_eq!(num(c, "x2.r1", "value"), 5000.0);
    assert_eq!(num(c, "x2.r2", "value"), 1000.0);

    let d = deck("lt_glue");
    assert!(bad(&d).is_empty(), "{:#?}", bad(&d));
    let c = &d.circuits[0];
    assert_eq!(num(c, "x1.r1", "value"), 500.0);
    assert_eq!(num(c, "x2.r1", "value"), 5000.0);
}
