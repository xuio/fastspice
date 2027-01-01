//! PSpice/ngspice compatibility constructs on small synthetic decks: parse and
//! elaborate only, no simulation.

use fs_front::library::Dialect;
use fs_front::{Deck, FrontOptions, Severity, load};
use fs_ir::{Instance, Value};

/// Load `body` as a deck in `dialect` (`None`: detected).
fn deck_as(tag: &str, body: &str, dialect: Option<Dialect>) -> Deck {
    let dir = std::env::temp_dir().join(format!("fs-pscompat-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let p = dir.join("deck.net");
    std::fs::write(&p, format!("* synthetic\n{body}\n.end\n")).expect("write");
    let o = FrontOptions {
        dialect,
        ..FrontOptions::default()
    };
    let d = load(&p, &o).expect("load");
    let _ = std::fs::remove_dir_all(&dir);
    d
}

/// Keys of the findings that stop a run.
fn stops(d: &Deck) -> Vec<&str> {
    d.diagnostics
        .iter()
        .filter(|x| x.severity >= Severity::Unsupported)
        .map(|x| x.key.as_str())
        .collect()
}

/// Message of the first finding `key`.
fn message<'a>(d: &'a Deck, key: &str) -> &'a str {
    d.diagnostics
        .iter()
        .find(|x| x.key == key)
        .map_or_else(|| panic!("no {key}: {:?}", d.diagnostics), |x| &x.message)
}

/// A FREQ table runs in `.op`, `.dc` and `.ac`; `.tran` is refused and names the way out.
#[test]
fn a_freq_table_has_no_tran() {
    for up in [Dialect::PSpice, Dialect::LtSpice] {
        let d = |card: &str| {
            let t = "V1 a 0 AC 1\nE1 b 0 FREQ {V(a)} = (1,0,0) (1k,-3,-45)\nR1 b 0 1k\n";
            deck_as(&format!("freq{up:?}"), &format!("{t}{card}"), Some(up))
        };
        assert_eq!(stops(&d(".ac dec 5 1 1k")), [""; 0]);
        let t = d(".tran 1m");
        assert_eq!(stops(&t), ["lt:abm:freq:tran"]);
        assert!(message(&t, "lt:abm:freq:tran").contains(".snp"));
    }
}

fn inst<'a>(d: &'a Deck, name: &str) -> &'a Instance {
    let mut it = d.circuits[0].instances.iter();
    it.find(|i| i.name == name).expect("instance")
}

fn num(i: &Instance, key: &str) -> Option<f64> {
    let p = i.params.iter().rev().find(|p| p.key == key)?;
    match p.value {
        Value::Num(v) => Some(v),
        _ => None,
    }
}

const DIALECTS: [Dialect; 3] = [Dialect::LtSpice, Dialect::PSpice, Dialect::Ngspice];

/// Keys of the warnings.
fn warnings(d: &Deck) -> Vec<&str> {
    d.diagnostics
        .iter()
        .filter(|x| x.severity == Severity::Warning)
        .map(|x| x.key.as_str())
        .collect()
}

/// `R n1 n2 value model` is `R n1 n2 model value`, except in an LTspice deck: LTspice
/// 17.2.4 ignores the model there (e2e_pscompat.rs), with a warning here.
#[test]
fn resistor_model_after_value() {
    for (k, dl) in DIALECTS.into_iter().enumerate() {
        let run = |tag: &str, line: &str, model: &str| {
            deck_as(
                &format!("rm{k}{tag}"),
                &format!(".param RV=100\nV1 in 0 1\n{line}\n{model}\n.op"),
                Some(dl),
            )
        };
        let m = ".model RMOD R (TC1=0.001 TC2=1u)";
        let lt = dl == Dialect::LtSpice;
        let folded = run("ref", "R1 in 0 RMOD 100", m);
        assert_eq!(stops(&folded), [""; 0]);
        assert_eq!(num(inst(&folded, "r1"), "mtc1"), Some(0.001));
        let want = if lt {
            run("bareref", "R1 in 0 100", m)
        } else {
            folded
        };
        let ignored: &[&str] = if lt {
            &["lt:elem:R:model-ignored"]
        } else {
            &[]
        };
        for (j, l) in ["R1 in 0 100 RMOD", "R1 in 0 {RV} rmod"].iter().enumerate() {
            let d = run(&format!("a{j}"), l, m);
            assert_eq!(stops(&d), [""; 0], "{l}");
            assert_eq!(warnings(&d), ignored, "{l}");
            assert_eq!(inst(&d, "r1").params, inst(&want, "r1").params, "{l}");
        }
        // other trailing words keep their meaning next to the model
        let d = run("kv", "R1 in 0 100 RMOD temp=50 m=2", m);
        let r = inst(&d, "r1");
        assert_eq!(
            (r.temp, r.m, num(r, "value")),
            if lt {
                (None, 1.0, Some(100.0)) // LTspice drops the rest of the line too
            } else {
                (Some(50.0), 2.0, Some(100.0))
            }
        );
        let d = run("nl", "R1 in 0 100 noiseless", ".model noiseless R (TC1=1)");
        assert_eq!(num(inst(&d, "r1"), "noiseless"), Some(1.0));
        assert_eq!(num(inst(&d, "r1"), "mtc1"), None);
        // the model's R: replaced by the value in ngspice, declined in PSpice files
        let d = run("scale", "R1 in 0 100 RMOD", ".model RMOD R (R=2)");
        if dl != Dialect::PSpice {
            assert_eq!(num(inst(&d, "r1"), "value"), Some(100.0));
        } else {
            assert_eq!(stops(&d), ["lt:elem:R:model"]);
        }
        // a number after the model is no second value
        let d = run("two", "R1 in 0 100 RMOD 200", m);
        if lt {
            assert_eq!(num(inst(&d, "r1"), "value"), Some(100.0));
        } else {
            assert_eq!(stops(&d), ["syntax:elem:R"]);
        }
        // an unknown word or another family's model stays an unknown parameter, which the
        // device declines (`lt:elem:R:rmod`)
        for (t, m) in [("u", ""), ("d", ".model RMOD D (IS=1f)")] {
            let d = run(t, "R1 in 0 100 RMOD", m);
            assert_eq!(num(inst(&d, "r1"), "rmod"), Some(1.0));
        }
        let d = run("c", "C1 in 0 1u CMOD", ".model CMOD CAP (C=1)");
        assert_eq!(stops(&d), [""; 0]);
        assert_eq!(num(inst(&d, "c1"), "value"), Some(1e-6));
        let d = run("l", "L1 in 0 1u LMOD", ".model LMOD IND (L=1)");
        if lt {
            assert_eq!(warnings(&d), ["lt:elem:L:model-ignored"]);
        } else {
            assert_eq!(stops(&d), ["lt:elem:L:model"]);
        }
    }
    // LTspice: a bare name as the value stays an error with a model behind it
    let d = deck_as(
        "bare",
        ".param RV=100\nV1 in 0 1\nR1 in 0 RV RMOD\n.model RMOD R (TC1=1m)\n.op",
        Some(Dialect::LtSpice),
    );
    assert_eq!(stops(&d), ["lt:elem:R:bare-name"]);
}

/// `T_ABS` of a D, Q or M model is its devices' temperature, also under `.temp` and
/// `.step temp`; the model reaches the device without it. An ngspice deck declines it (not probed).
#[test]
fn semiconductor_model_t_abs() {
    let cases = [
        ("d1", "D1 a 0 MX", "D (IS=1f TNOM=25"),
        ("q1", "Q1 a b 0 MX", "NPN (BF=50"),
        ("m1", "M1 a b 0 0 MX", "NMOS (LEVEL=1 VTO=1"),
        ("m1", "M1 a b 0 0 MX", "NMOS (LEVEL=3 VTO=1"),
    ];
    for (k, dl) in DIALECTS.into_iter().enumerate() {
        for (j, (name, line, model)) in cases.iter().enumerate() {
            let up = name[..1].to_uppercase();
            let run = |tag: &str, line: &str, extra: &str, temp: &str| {
                deck_as(
                    &format!("ta{k}{j}{tag}"),
                    &format!("V1 a 0 1\nV2 b 0 1\n{line}\n.model MX {model}{extra})\n{temp}\n.op"),
                    Some(dl),
                )
            };
            let key = format!("lt:model:{up}:t_abs");
            let d = run("s", line, " T_ABS=85", ".step temp list 0 100");
            if dl == Dialect::Ngspice {
                assert_eq!(stops(&d), [key.as_str()], "{line}");
            } else {
                assert_eq!(stops(&d), [""; 0], "{line}");
                assert_eq!(d.circuits.len(), 2);
            }
            for c in d.circuits.iter().filter(|_| dl != Dialect::Ngspice) {
                let i = c.instances.iter().find(|i| i.name == *name).unwrap();
                assert_eq!(i.temp, Some(85.0), "{line}");
                let m = &c.models[i.model.unwrap() as usize];
                assert!(m.params.iter().all(|p| p.key != "t_abs"), "{line}");
                assert!(!m.params.is_empty());
            }
            // without T_ABS nothing is set; T_REL_* stays on the model (the device declines)
            let d = run("n", line, " T_REL_GLOBAL=5", ".temp 50");
            let i = inst(&d, name);
            assert_eq!(i.temp, None);
            let m = &d.circuits[0].models[i.model.unwrap() as usize];
            assert!(m.params.iter().any(|p| p.key == "t_rel_global"));
            let d = run("z", line, " T_ABS=-273.15", "");
            assert_eq!(stops(&d), [key.as_str()], "{line}");
            // an instance temp= wins in LTspice; not probed elsewhere
            let d = run("t", &format!("{line} temp=50"), " T_ABS=85", "");
            if dl == Dialect::LtSpice {
                assert_eq!(stops(&d), [""; 0], "{line}");
                assert_eq!(inst(&d, name).temp, Some(50.0), "{line}");
            } else {
                assert_eq!(stops(&d), [key.as_str()], "{line}");
            }
        }
    }
    // LTspice has no T_ABS on these MOSFETs: ignored with one warning per model; a
    // model of an included PSpice library follows PSpice (P4, below)
    let mos = [
        ("M1 a b 0 0 MX l=1u w=1u", "NMOS (LEVEL=8", true),
        ("M1 a b 0 0 MX l=1u w=1u", "NMOS (LEVEL=14", true),
        ("M1 a b 0 0 MX", "NMOS (LEVEL=2 VTO=1", false),
        ("M1 a b 0 MX", "VDMOS (VTO=1", false),
    ];
    for (j, (line, model, bsim)) in mos.into_iter().enumerate() {
        let run = |dl| {
            let body = format!(
                "V1 a 0 1\nV2 b 0 1\n{line}\n{}\n.model MX {model} T_ABS=85)\n.op",
                line.replacen("M1", "M2", 1)
            );
            deck_as(&format!("mos{j}{dl:?}"), &body, Some(dl))
        };
        let d = run(Dialect::LtSpice);
        assert_eq!(stops(&d), [""; 0], "{model}");
        assert_eq!(warnings(&d), ["lt:model:M:t_abs-ignored"], "{model}");
        let i = inst(&d, "m1");
        assert_eq!(i.temp, None, "{model}");
        let m = &d.circuits[0].models[i.model.unwrap() as usize];
        assert!(m.params.iter().all(|p| p.key != "t_abs"), "{model}");
        let d = run(Dialect::PSpice);
        if bsim {
            assert!(stops(&d).contains(&"lt:model:M:t_abs"), "{model}");
        } else {
            assert_eq!(inst(&d, "m1").temp, Some(85.0), "{model}");
        }
        let d = run(Dialect::Ngspice);
        assert!(stops(&d).contains(&"lt:model:M:t_abs"), "{model}");
    }
    // inherited by an AKO model
    let d = deck_as(
        "ako",
        "V1 a 0 1\nD1 a 0 MY\n.model MX D (IS=1f T_ABS=85)\n.model MY AKO:MX D (N=2)\n.op",
        None,
    );
    assert_eq!(inst(&d, "d1").temp, Some(85.0));
}

/// PSpice reading rule P4: the file of the card decides, not the deck. The same library, read as PSpice
/// (marked header) and as LTspice (no marker), included by an LTspice deck.
#[test]
fn file_of_the_card_decides() {
    let dir = std::env::temp_dir().join(format!("fs-pscompat-lib-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let run = |tag: &str, head: &str, mos: &str, r: &str, top: &str| {
        let lib = format!(
            "{head}\n.subckt S d g s\nM1 d g s s MX\nD1 d s DX\nR1 g s 100 RX\n\
             .model MX NMOS ({mos} T_ABS=85)\n.model RX RES ({r})\n.ends\n\
             .model DX D (T_ABS=85)\n.model RY RES (TC1=1m)\n"
        );
        std::fs::write(dir.join(format!("{tag}.lib")), lib).expect("write");
        let p = dir.join(format!("{tag}.net"));
        let deck = format!("* t\nV1 a 0 1\nX1 a a 0 S\n{top}\n.lib {tag}.lib\n.op\n.end\n");
        std::fs::write(&p, deck).expect("write");
        load(&p, &FrontOptions::default()).expect("load")
    };
    let find = |d: &Deck, n: &str| {
        let i = d.circuits[0].instances.iter().find(|i| i.name.contains(n));
        i.expect("instance").clone()
    };
    let (ps, lt) = ("* PSpice library", "* library");
    let l2 = "LEVEL=2";
    let d = run("ps", ps, l2, "TC1=2m", "");
    assert_eq!(stops(&d), [""; 0]);
    assert_eq!(warnings(&d), [""; 0]);
    assert_eq!(find(&d, "m1").temp, Some(85.0));
    assert_eq!(find(&d, "d1").temp, Some(85.0));
    assert_eq!(num(&find(&d, "r1"), "mtc1"), Some(2e-3));
    let d = run("lt", lt, l2, "TC1=2m", "");
    assert_eq!(stops(&d), [""; 0]);
    let mut w = warnings(&d);
    w.sort_unstable();
    assert_eq!(w, ["lt:elem:R:model-ignored", "lt:model:M:t_abs-ignored"]);
    assert_eq!(find(&d, "m1").temp, None);
    assert_eq!(find(&d, "d1").temp, Some(85.0));
    assert_eq!(num(&find(&d, "r1"), "mtc1"), None);
    // two readings are possible in a PSpice file: a decline
    let d = run("psr", ps, l2, "R=2", "");
    assert_eq!(stops(&d), ["lt:elem:R:model"]);
    let d = run("psb", ps, "LEVEL=8", "TC1=2m", "");
    assert!(stops(&d).contains(&"lt:model:M:t_abs"));
    // LTspice cards of the deck on models of the PSpice library
    let d = run("top", ps, l2, "TC1=2m", "Rt a 0 100 RY\nDt a 0 DX temp=50");
    assert_eq!(stops(&d), [""; 0]);
    assert_eq!(warnings(&d), ["lt:elem:R:model-ignored"]);
    assert_eq!(find(&d, "dt").temp, Some(50.0));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A deck whose subcircuit holds `params` and `body`, instantiated two levels deep.
fn assert_deck(tag: &str, dl: Dialect, params: &str, body: &str, xargs: &str) -> Deck {
    deck_as(
        tag,
        &format!(
            ".param TOP=5\nV1 in 0 1\nXA in 0 WRAP\n.subckt WRAP a b\nX1 a b S1 {xargs}\n.ends\n\
             .SUBCKT S1 1 2 PARAMS: RVAL=100\n+ {params}\n{body}\nR1 1 2 {{RVAL}}\n.ENDS\n.op"
        ),
        Some(dl),
    )
}

/// `ERROR(cond, "message")` as a parameter value, false and true, read by nothing.
#[test]
fn assertion_parameter() {
    for (k, dl) in DIALECTS.into_iter().enumerate() {
        let run = |tag: &str, params: &str, body: &str, xargs: &str| {
            assert_deck(&format!("as{k}{tag}"), dl, params, body, xargs)
        };
        let plain = run("ref", "P1={1}", "", "");
        assert_eq!(stops(&plain), [""; 0]);
        let no = r#"P1={1} ERROR={ERROR(1==0,"ZERO VALUED COMPONENT")}"#;
        let yes = r#"P1={1} ERROR={ERROR(RVAL<=TOP*30,"ZERO VALUED COMPONENT")}"#;
        if dl == Dialect::Ngspice {
            for (t, p) in [("n", no), ("y", yes)] {
                let d = run(t, p, "", "");
                assert_eq!(stops(&d), ["ng:expr:assert"]);
                assert!(message(&d, "ng:expr:assert").contains("xa.x1"));
            }
            continue;
        }
        // false: the same circuit as without it, wherever and however often it is written
        for (j, (p, b)) in [
            (no, ""),
            (r#"E={STOP(RVAL<1,"a) b (c, d=2 {")} P1=1"#, ""),
            (r#"ERROR={ERROR(0,"a")} ERROR={error (0, "b")}"#, ""),
            ("P1=1", r#".param E={ERROR(RVAL<1,"x) y=3 (")} Q=2"#),
            ("P1=1", r#".param E=ERROR(P1>1,"it's")"#),
        ]
        .iter()
        .enumerate()
        {
            let d = run(&format!("f{j}"), p, b, "");
            assert_eq!(stops(&d), [""; 0], "{p} {b}: {:?}", d.diagnostics);
            assert_eq!(inst(&d, "xa.x1.r1").params, inst(&plain, "xa.x1.r1").params);
        }
        // true: an error with the instance and the message
        for (j, (p, b, word)) in [
            (yes, "", "ERROR"),
            (r#"E={STOP(1,"ZERO VALUED COMPONENT")}"#, "", "STOP"),
            (
                "P1=1",
                r#".param E={ERROR(P1,"ZERO VALUED COMPONENT")}"#,
                "ERROR",
            ),
            (
                r#"E={ERROR(1,"ZERO VALUED COMPONENT")} E={ERROR(0,"b")}"#,
                "",
                "ERROR",
            ),
        ]
        .iter()
        .enumerate()
        {
            let d = run(&format!("t{j}"), p, b, "");
            assert_eq!(stops(&d), ["ps:assert:error"], "{p} {b}");
            let x = d.diagnostics.iter().find(|x| x.key == "ps:assert:error");
            assert_eq!(x.expect("found").severity, Severity::Error);
            let m = message(&d, "ps:assert:error");
            assert!(
                m.starts_with("xa.x1,") && m.ends_with(&format!("{word}: ZERO VALUED COMPONENT")),
                "{m}"
            );
        }
        // the condition sees the instance's values; a value for the assertion replaces it
        assert_eq!(stops(&run("x1", yes, "", "PARAMS: RVAL=1k")), [""; 0]);
        assert_eq!(stops(&run("x2", yes, "", "PARAMS: ERROR=0")), [""; 0]);
        // at the top level
        let d = deck_as(
            &format!("top{k}"),
            ".param E={ERROR(2>1,\"bad deck\")}\nV1 a 0 1\nR1 a 0 1\n.op",
            Some(dl),
        );
        assert_eq!(stops(&d), ["ps:assert:error"]);
        assert!(message(&d, "ps:assert:error").ends_with("ERROR: bad deck"));
    }
}

/// What an assertion cannot decide stops the run, read or not.
#[test]
fn assertion_unsupported_is_loud() {
    for (k, dl) in [Dialect::LtSpice, Dialect::PSpice].into_iter().enumerate() {
        for (j, (p, r, want)) in [
            // unknown name, no number, no message end, a cut comment, extra argument
            (r#"E={ERROR(NOPE>1,"m")}"#, "RVAL", None),
            (
                r#"E={ERROR(1e308*1e308*0,"m")}"#,
                "RVAL",
                Some("ps:assert:nan"),
            ),
            (r#"E={ERROR(1==0,"m)}"#, "RVAL", Some("syntax:expr")),
            (r#"E={ERROR(1==0,"a; b")}"#, "RVAL", Some("syntax:expr")),
            (r#"E={ERROR(1==0,"m",2)}"#, "RVAL", Some("syntax:expr")),
            (r#"E={ERROR("m",1==0)}"#, "RVAL", Some("syntax:expr")),
            // part of a larger expression; its value read
            (
                r#"E={1+ERROR(1==0,"m")}"#,
                "RVAL",
                Some("ps:expr:assert-nested"),
            ),
            (
                r#"E={ERROR(1==0,"m")}"#,
                "RVAL+E",
                Some("ps:expr:assert-value"),
            ),
            // strings elsewhere stay a syntax error
            (r#"E={abs("m")}"#, "RVAL+E", Some("syntax:expr")),
            (r#"E={1 "m"}"#, "RVAL+E", Some("syntax:expr")),
        ]
        .iter()
        .enumerate()
        {
            let d = assert_deck(&format!("al{k}{j}"), dl, p, &format!("R2 1 2 {{{r}}}"), "");
            let s = stops(&d);
            assert!(!s.is_empty(), "{p}");
            if let Some(w) = want {
                assert!(s.iter().all(|x| x == w), "{p}: {s:?}");
            }
        }
    }
}

/// Settings of PSpice's own solver and output file do not stop a PSpice deck and are named
/// in one notice; a setting that can change a result does, and so do all of them elsewhere.
#[test]
fn settings_of_a_pspice_deck() {
    let ckt = "V1 a 0 1\nR1 a b 1k\nC1 b 0 1u IC=0.25\n.lib \"nom.lib\"\n";
    let set = ".OPTIONS ADVCONV STEPGMIN\n.options PREORDER THREADS= 8 RELTOL=1m LIST\n\
               .AUTOCONVERGE ITL1=1000 ITL2=1000 ITL4=1000 RELTOL=0.05 ABSTOL=1.0E-6 VNTOL=.001 \
               PIVTOL=1.0E-10\n.options advconv\n";
    let tran = ".EXTERNAL INPUT a\n.TRAN/OP 0 1m 0 1u SKIPBP\n";
    let d = deck_as("set", &format!("{ckt}{set}{tran}"), Some(Dialect::PSpice));
    assert_eq!(stops(&d), [""; 0]);
    let m = message(&d, "ps:settings-not-used");
    assert!(
        m.starts_with("not used: ADVCONV, STEPGMIN, PREORDER, THREADS, LIST, .AUTOCONVERGE, .EXTERNAL, /OP OF .TRAN ("),
        "{m}"
    );
    assert_eq!(
        d.diagnostics
            .iter()
            .filter(|x| x.key == "ps:settings-not-used")
            .count(),
        1
    );
    assert!(message(&d, "lt:include:missing").contains("--lib"));
    let c = &d.circuits[0];
    assert_eq!(c.options.reltol, Some(1e-3));
    assert!(c.options.other.is_empty(), "{:?}", c.options.other);
    assert!(matches!(
        c.analyses[0],
        fs_ir::Analysis::Tran { uic: true, .. }
    ));
    // not in the list: left for the core, which declines it by name
    let d = deck_as(
        "res",
        &format!("{ckt}.options icres=1\n{tran}"),
        Some(Dialect::PSpice),
    );
    assert_eq!(&*d.circuits[0].options.other[0].key, "icres");
    // every other deck as before
    for up in [Dialect::LtSpice, Dialect::Ngspice] {
        let d = |t: &str| deck_as(&format!("set{up:?}"), t, Some(up));
        let o = d("V1 a 0 1\nR1 a 0 1k\n.options advconv\n.op");
        assert_eq!(&*o.circuits[0].options.other[0].key, "advconv");
        assert_eq!(
            stops(&d("V1 a 0 1\nR1 a 0 1k\n.tran 1m skipbp")),
            ["syntax:tran"]
        );
        assert_eq!(
            stops(&d("V1 a 0 1\nR1 a 0 1k\n.lib nom.lib\n.op")),
            ["lt:include:missing"]
        );
        for w in ["autoconverge", "external", "tran/op"] {
            let a = d(&format!("V1 a 0 1\nR1 a 0 1k\n.{w} 1m\n.op"));
            assert!(stops(&a)[0].ends_with(&format!(":dot:unknown:{w}")));
        }
    }
}

/// Without PSpice's library a part that only it defines stops the run, whatever its kind.
#[test]
fn a_part_of_the_missing_library_stops() {
    for part in [
        "D1 a 0 D1N4148",
        "Q1 a a 0 Q2N2222",
        "X1 a 0 uA741",
        "R1 a 0 RMOD 1k",
        "C1 a 0 CMOD 1u",
        "L1 a 0 LMOD 1u",
        "S1 a 0 a 0 SMOD",
        "L1 a 0 1u\nL2 a 0 1u\nK1 L1 L2 0.9 KCORE",
        "L1 a 0 10\nK1 L1 0.9 KCORE",
    ] {
        let t = format!("V1 a 0 1\nR9 a 0 1k\n{part}\n.lib \"nom.lib\"\n.op");
        let d = deck_as("nom", &t, Some(Dialect::PSpice));
        println!("{part}: {:?}", d.diagnostics);
        assert!(!stops(&d).is_empty(), "{part}: {:?}", d.diagnostics);
    }
}
