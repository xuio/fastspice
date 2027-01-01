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

/// Equal but for the last bit (`10u` is 10 times 1e-6).
fn same(a: f64, b: f64) {
    assert!((a / b - 1.0).abs() < 1e-15, "{a} {b}");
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
    // a .VAR of the top level does not exist inside a subcircuit
    assert_eq!(num(c, "xg.r1", "value"), 1000.0);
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
    // (the VCSW switch of the deck is read: section 7)
    assert_eq!(
        u,
        ["sx:prim:icqneg:iflow", "sx:xspice:d_osc"],
        "{:#?}",
        bad(&d)
    );
    assert!(keys(&d, Severity::Error).is_empty(), "{:#?}", bad(&d));
}

#[test]
fn error_while_max_and_nesting() {
    let d = deck("sx_err");
    let e = keys(&d, Severity::Error);
    assert_eq!(e, ["sx:pp:error", "sx:pp:while-max"], "{:#?}", bad(&d));
    assert!(
        d.diagnostics
            .iter()
            .any(|x| x.key == "sx:pp:error" && x.message.contains("R must be positive"))
    );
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

/// SX-2: a library file without the marker is told by its cards; the deck that includes it stays
/// LTspice and sets the variables on its X lines, with or without `vars:`.
#[test]
fn a_library_without_the_marker() {
    let d = deck("lt_nomark");
    assert!(bad(&d).is_empty(), "{:#?}", bad(&d));
    let c = &d.circuits[0];
    same(num(c, "x1.l1", "value"), 10e-6);
    same(num(c, "x2.l1", "value"), 22e-6);
    same(num(c, "x2.l1", "ic"), 2e-3);
    same(num(c, "x3.l1", "value"), 4.7e-6);
}

/// What switches the dialect on, and what does not: the same card in a file that LTspice or
/// ngspice could mean differently stays refused.
#[test]
fn only_a_library_with_simetrix_cards_is_simetrix() {
    let dir = std::env::temp_dir().join(format!("fs-sx2-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("d.net");
    let run = |lib: &str| {
        std::fs::write(dir.join("m.sub"), lib).unwrap();
        std::fs::write(&p, "* t\n.include m.sub\nV1 a 0 1\nX1 a 0 S\n.op\n.end\n").unwrap();
        let d = load(&p, &FrontOptions::default()).unwrap();
        keys(&d, Severity::Unsupported)
    };
    for lib in [
        ".subckt S a b\n.node_map P a\nR1 a b 1k\n.ends\n",
        ".subckt S a b vars: q=1\nR1 a b {q}\n.ends\n",
        ".subckt S a b\n.var q=2\nR1 a b {q}\n.ends\n",
        ".subckt S a b\n.if {1}\nR1 a b 1\n.endif\n.ends\n",
    ] {
        assert!(run(lib).is_empty(), "{lib}: {:?}", run(lib));
    }
    for lib in [
        ".var q=2\n.subckt S a b\nR1 a b 1k\n.ends\n",
        ".subckt S a b\n.if (1)\nR1 a b 1\n.endif\n.ends\n",
    ] {
        assert_eq!(run(lib), ["sx:dialect"], "{lib}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `.SIMULATOR SIMPLIS` at the top of a library and `temperature` in its expressions; a file with
/// parts for two programs is refused.
#[test]
fn a_library_for_one_program() {
    let dir = std::env::temp_dir().join(format!("fs-sx3-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("d.net");
    std::fs::write(
        &p,
        "* t\n.include m.sub\nV1 a 0 1\nX1 a 0 S\n.temp 50\n.op\n.end\n",
    )
    .unwrap();
    let part =
        ".SUBCKT S a b\n.param r={temperature*10}\nR1 a b {r}\nR2 a b {temperature}\n.ENDS\n";
    let run = |lib: String| {
        std::fs::write(dir.join("m.sub"), lib).unwrap();
        load(&p, &FrontOptions::default()).unwrap()
    };
    let d = run(format!(".SIMULATOR SIMPLIS\n{part}.SIMULATOR DEFAULT\n"));
    assert!(bad(&d).is_empty(), "{:#?}", bad(&d));
    assert_eq!(num(&d.circuits[0], "x1.r1", "value"), 500.0);
    // on the element itself it is the run-time temperature, as `temp` is
    let r2 = |d: &Deck| {
        let c = &d.circuits[0];
        let i = c.instances.iter().find(|i| &*i.name == "x1.r2").unwrap();
        format!("{:?} {:?}", i.kind, i.params)
    };
    let t = run(format!(
        ".SIMULATOR SIMPLIS\n{}",
        part.replace("{temperature}", "{temp}")
    ));
    assert_eq!(r2(&d), r2(&t));
    let two = format!(".SIMULATOR SIMPLIS\n{part}.SIMULATOR SIMETRIX\n{part}");
    assert_eq!(keys(&run(two), Severity::Unsupported), ["sx:dot:simulator"]);
    // `default` does not make the two parts one program
    let two = format!(".SIMULATOR SIMETRIX\n.SIMULATOR DEFAULT\n{part}.SIMULATOR SIMPLIS\n");
    assert_eq!(keys(&run(two), Severity::Unsupported), ["sx:dot:simulator"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `&&`, `||` and `=` in the element expressions of a SIMetrix file: `&&` binds tighter.
#[test]
fn boolean_operators_of_simetrix_expressions() {
    let dir = std::env::temp_dir().join(format!("fs-sx4-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("d.net");
    std::fs::write(&p, "* t\n.include m.sub\nV1 a 0 1\nX1 a 0 S\n.op\n.end\n").unwrap();
    let lib = ".SUBCKT S a b params: x=1\n.NODE_MAP P a\nR1 a b {if(x=1||x=2&&x=3,10,20)}\n.ENDS\n";
    std::fs::write(dir.join("m.sub"), lib).unwrap();
    let d = load(&p, &FrontOptions::default()).unwrap();
    assert!(bad(&d).is_empty(), "{:#?}", bad(&d));
    assert_eq!(num(&d.circuits[0], "x1.r1", "value"), 10.0);
    // IFF is IF, unless the file has a function of that name
    for (func, r) in [("", 30.0), (".FUNC IFF(c,p,q) {c+p+q}\n", 71.0)] {
        let lib = format!(
            ".SUBCKT S a b params: x=5\n.NODE_MAP P a\n{func}\
             R1 a b {{IFF((x>=1 && x<4 || x>=5 && x<9), 30, 40)}}\n.ENDS\n"
        );
        std::fs::write(dir.join("m.sub"), lib).unwrap();
        let d = load(&p, &FrontOptions::default()).unwrap();
        assert!(bad(&d).is_empty(), "{:#?}", bad(&d));
        assert_eq!(num(&d.circuits[0], "x1.r1", "value"), r);
    }
    // also in a file without a mark of SIMetrix, where `&&` stays refused elsewhere
    let plain = |v: &str| {
        let lib = format!(".SUBCKT S a b params: x=5\n.param r={{{v}}}\nR1 a b {{r}}\n.ENDS\n");
        std::fs::write(dir.join("m.sub"), lib).unwrap();
        load(&p, &FrontOptions::default()).unwrap()
    };
    let d = plain("IFF((x>=1 && x<4 || x>=5 && x<9), -1, 1) + 41");
    assert!(bad(&d).is_empty(), "{:#?}", bad(&d));
    assert_eq!(num(&d.circuits[0], "x1.r1", "value"), 40.0);
    for no in [
        "IFF(x>1, 1, 2) + if(x>1 && x<9, 1, 2)",
        "IFF(y, 1, 2)}\n.param y={x>1 && x<9",
    ] {
        assert!(!bad(&plain(no)).is_empty(), "{no}");
    }
    // `^` is no exclusive or there: refused, not computed
    std::fs::write(
        dir.join("m.sub"),
        ".SUBCKT S a b\n.NODE_MAP P a\nB1 a b V={V(a)^2}\n.ENDS\n",
    )
    .unwrap();
    let d = load(&p, &FrontOptions::default()).unwrap();
    assert_eq!(keys(&d, Severity::Unsupported), ["sx:expr:caret"]);
    // EXP falls by another formula in SIMPLIS than in LTspice: refused, not computed
    std::fs::write(
        dir.join("m.sub"),
        ".SUBCKT S a b\n.NODE_MAP P a\nI1 a b EXP(0 1 1u 1u 5u 1u)\n.ENDS\n",
    )
    .unwrap();
    let d = load(&p, &FrontOptions::default()).unwrap();
    assert_eq!(keys(&d, Severity::Unsupported), ["sx:src:exp"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Variables that the schematic sets are refused with all their names, and work from the X line.
#[test]
fn variables_of_the_schematic_are_named() {
    let dir = std::env::temp_dir().join(format!("fs-sx5-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("d.net");
    let lib = ".subckt S a b vars: r=1k\n.if {act=='SIM'}\n.var k={ninv+1}\nR1 a b {r*k}\n\
               .endif\n.ends\n.subckt Q a b\n.node_map P a\nS1 a b a b M\n.model M CLK_TFF_SR\n.ends\n";
    std::fs::write(dir.join("m.sub"), lib).unwrap();
    let run = |x: &str| {
        std::fs::write(
            &p,
            format!("* t\n.include m.sub\nV1 a 0 1\n{x}\n.op\n.end\n"),
        )
        .unwrap();
        load(&p, &FrontOptions::default()).unwrap()
    };
    let b = bad(&run("X1 a 0 S"));
    assert!(b[0].contains("to set act, ninv:"), "{b:?}");
    let d = run("X1 a 0 S vars: act='SIM' ninv=2");
    assert!(bad(&d).is_empty(), "{:#?}", bad(&d));
    assert_eq!(num(&d.circuits[0], "x1.r1", "value"), 3000.0);
    assert_eq!(
        keys(&run("X1 a 0 Q"), Severity::Unsupported),
        ["sx:prim:clk_tff_sr"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two preprocessor decks with the values that the original program's own preprocessor writes for
/// them (2026-12-31).
#[test]
fn preprocessor_values_of_the_original_program() {
    let dir = std::env::temp_dir().join(format!("fs-sx6-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("d.net");
    let lib = ".node_map x y\n.VAR n=3\n.VAR a={2*pi}\n.VAR b={sqrt(16)+n^2}\nR1 1 0 {a}\nR2 1 0 {b}\n\
               .VAR i=1\n.WHILE {i<=n}\nR1{i} 1 0 {i*1K}\n.VAR i={i+1}\n.ENDWHILE\n\
               .IF {n>5}\nC1 1 0 1n\n.ELSE\nC3 1 0 3n\n.ENDIF\nX1 1 2 DIV vars: k=2\n\
               .SUBCKT DIV 1 2\n.VAR a={k*1K}\nR1 1 2 1K\n.IF {k==2}\nR2 2 0 {a}\n.ELSE\nR2 2 0 1\n\
               .ENDIF\n.ENDS DIV\n";
    std::fs::write(dir.join("m.sub"), lib).unwrap();
    std::fs::write(&p, "* t\n.include m.sub\nV1 1 0 1\n.op\n.end\n").unwrap();
    let d = load(&p, &FrontOptions::default()).unwrap();
    assert!(bad(&d).is_empty(), "{:#?}", bad(&d));
    let c = &d.circuits[0];
    let theirs: f64 = "6.28318530717959".parse().unwrap();
    assert!((num(c, "r1", "value") - theirs).abs() < 1e-14);
    for (r, v) in [
        ("r2", 13.0),
        ("r11", 1e3),
        ("r12", 2e3),
        ("r13", 3e3),
        ("c3", 3e-9),
    ] {
        same(num(c, r, "value"), v);
    }
    assert_eq!(num(c, "x1.r2", "value"), 2000.0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `IC=` in a SIMetrix file belongs to `.tran` alone: `IC=0` of a coil does not cut the operating
/// point's current.
#[test]
fn an_initial_condition_is_for_tran_only() {
    let dir = std::env::temp_dir().join(format!("fs-sx7-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("d.net");
    let lib = ".subckt S a b vars: USEIC=1 IC=0\n.if {USEIC}\nL1 a b 1u IC={IC}\n.else\nL1 a b 1u\n\
               .endif\n.ends\n";
    std::fs::write(dir.join("m.sub"), lib).unwrap();
    let ic = |an: &str| {
        let t = format!("* t\n.include m.sub\nV1 a 0 1\nR1 b 0 1\nX1 a b S\n{an}\n.end\n");
        std::fs::write(&p, t).unwrap();
        let d = load(&p, &FrontOptions::default()).unwrap();
        assert!(bad(&d).is_empty(), "{:#?}", bad(&d));
        let c = &d.circuits[0];
        let l = c.instances.iter().find(|i| &*i.name == "x1.l1").unwrap();
        l.params.iter().any(|p| &*p.key == "ic")
    };
    assert!(ic(".tran 1u"));
    assert!(!ic(".op"));
    assert!(!ic(".ac dec 1 1 10"));
}

/// Coils of a SIMetrix file have no resistances but their own; those of the deck keep LTspice's.
#[test]
fn coils_of_simetrix_files_are_ideal() {
    let dir = std::env::temp_dir().join(format!("fs-sx8-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("d.net");
    let lib = ".subckt S a b vars: q=1\nL1 a c 1u\nL2 c d 1u Rser=5 Rpar=1k\n{'L'&3} d b 1u\nC1 a b 1n\n.ends\n";
    std::fs::write(dir.join("m.sub"), lib).unwrap();
    std::fs::write(
        &p,
        "* t\n.include m.sub\nV1 a 0 1\nL9 a b 1u\nR1 b 0 1\nX1 b 0 S\n.tran 1u\n.end\n",
    )
    .unwrap();
    let d = load(&p, &FrontOptions::default()).unwrap();
    assert!(bad(&d).is_empty(), "{:#?}", bad(&d));
    let c = &d.circuits[0];
    assert_eq!(num(c, "x1.l1", "rser"), 0.0);
    assert_eq!(num(c, "x1.l1", "rpar"), 0.0);
    assert_eq!(num(c, "x1.l2", "rser"), 5.0);
    assert_eq!(num(c, "x1.l3", "rser"), 0.0);
    for n in ["l9", "x1.c1"] {
        let i = c.instances.iter().find(|i| &*i.name == n).unwrap();
        assert!(!i.params.iter().any(|p| matches!(&*p.key, "rser" | "rpar")));
    }
    // `ICMODE=` marks the coil of a library that has no other mark, not one of the deck
    std::fs::write(
        dir.join("m.sub"),
        ".subckt S a b\nL1 a b 1u ICMODE=0\n.ends\n",
    )
    .unwrap();
    std::fs::write(
        &p,
        "* t\n.include m.sub\nV1 a 0 1\nL9 a b 1u ICMODE=0\nX1 b 0 S\n.tran 1u\n.end\n",
    )
    .unwrap();
    let d = load(&p, &FrontOptions::default()).unwrap();
    assert!(bad(&d).is_empty(), "{:#?}", bad(&d));
    let c = &d.circuits[0];
    assert_eq!(num(c, "x1.l1", "rser"), 0.0);
    let l9 = c.instances.iter().find(|i| &*i.name == "l9").unwrap();
    assert!(!l9.params.iter().any(|p| &*p.key == "rser"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `.WHILE` has no maximum of its own; a loop that does not end is an error, not a value.
#[test]
fn while_loops_run_to_their_end() {
    let dir = std::env::temp_dir().join(format!("fs-sx9-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("d.net");
    std::fs::write(&p, "* t\n.include m.sub\nV1 a 0 1\nX1 a 0 S\n.op\n.end\n").unwrap();
    let run = |cond: &str| {
        let lib = format!(
            ".subckt S a b vars: i=0 k=0\n.WHILE {{{cond}}}\n.VAR k=0\n.WHILE {{k<2}}\n.VAR k={{k+1}}\n\
             .ENDWHILE\n.VAR i={{i+1}}\n.ENDWHILE\nR1 a b {{i+1}}\n.ends\n"
        );
        std::fs::write(dir.join("m.sub"), lib).unwrap();
        load(&p, &FrontOptions::default()).unwrap()
    };
    assert_eq!(num(&run("i<150").circuits[0], "x1.r1", "value"), 151.0);
    let d = run("1");
    assert_eq!(keys(&d, Severity::Error), ["sx:pp:while-max"]);
    let e = d.diagnostics.iter().find(|x| x.key == "sx:pp:while-max");
    assert!(e.unwrap().loc.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A `.VAR` of the top level is unknown inside a subcircuit (its own of that name counts), and it
/// does not replace a parameter of the deck.
#[test]
fn top_level_variables_stay_on_the_top_level() {
    let dir = std::env::temp_dir().join(format!("fs-sx10-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("d.net");
    let run = |deck: &str, body: &str, vars: &str| {
        let lib = format!(".VAR g=5\n.SUBCKT S a b vars: q=1 {vars}\n{body}\n.ENDS\n");
        std::fs::write(dir.join("m.sub"), lib).unwrap();
        let t = format!("* t\n.include m.sub\n{deck}\nV1 a 0 1\nX1 a 0 S\n.op\n.end\n");
        std::fs::write(&p, t).unwrap();
        load(&p, &FrontOptions::default()).unwrap()
    };
    let d = run("", "R1 a b {g}", "g=2");
    assert!(bad(&d).is_empty(), "{:#?}", bad(&d));
    assert_eq!(num(&d.circuits[0], "x1.r1", "value"), 2.0);
    let d = run("", "R1 a b {g}", "");
    assert_eq!(keys(&d, Severity::Unsupported), ["sx:pp:var-scope"]);
    let d = run("", ".IF {g==5}\nR1 a b 1\n.ELSE\nR1 a b 2\n.ENDIF", "");
    assert_eq!(keys(&d, Severity::Error), ["sx:pp:expr"]);
    let d = run(".param g=7", "R1 a b {q}", "");
    assert_eq!(keys(&d, Severity::Unsupported), ["sx:pp:var-param"]);
    let _ = std::fs::remove_dir_all(&dir);
}
