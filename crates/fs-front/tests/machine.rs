//! `.machine` blocks in the front end: the IR of
//! the probes `tests/decks/front/fe2/machine/` and the refusal keys of every form not probed.

use std::path::PathBuf;

use fs_front::{Deck, FrontOptions, Severity, load};
use fs_ir::{InstKind, Instance, Value};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn probe(name: &str) -> Option<Deck> {
    let p = root().join(format!("tests/decks/front/fe2/machine/{name}.net"));
    fs_spec::test_input(&p).then(|| load(&p, &FrontOptions::default()).expect("load"))
}

/// A deck from text in a fresh directory (with optional extra files).
fn text(name: &str, body: &str, files: &[(&str, &str)]) -> Deck {
    let dir = std::env::temp_dir().join(format!("fs-front-machine-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (n, t) in files {
        std::fs::write(dir.join(n), t).unwrap();
    }
    let p = dir.join(format!("{name}.net"));
    std::fs::write(&p, body).unwrap();
    let d = load(&p, &FrontOptions::default()).expect("load");
    std::fs::remove_dir_all(&dir).ok();
    d
}

fn problems(d: &Deck) -> Vec<(Severity, String)> {
    d.diagnostics
        .iter()
        .filter(|x| x.severity >= Severity::Unsupported)
        .map(|x| (x.severity, x.key.clone()))
        .collect()
}

fn machines(d: &Deck) -> Vec<&Instance> {
    d.circuits[0]
        .instances
        .iter()
        .filter(|i| i.kind == InstKind::LtMachine)
        .collect()
}

#[test]
fn probes_elaborate() {
    let dir = root().join("tests/decks/front/fe2/machine");
    if !fs_spec::test_input(&dir) {
        return;
    }
    let mut n = 0;
    for e in std::fs::read_dir(&dir).unwrap().flatten() {
        let p = e.path();
        let name = p.file_stem().unwrap().to_string_lossy().into_owned();
        if p.extension().is_none_or(|x| x != "net")
            || name.starts_with("m26")
            || name.starts_with("m28")
            || name.starts_with("m37")
        {
            continue;
        }
        let d = load(&p, &FrontOptions::default()).expect("load");
        assert!(problems(&d).is_empty(), "{name}: {:?}", problems(&d));
        // headers: any keyword starting with `.mach` (m36)
        let blocks = std::fs::read_to_string(&p)
            .unwrap()
            .lines()
            .filter(|l| l.trim_start().to_ascii_lowercase().starts_with(".mach"))
            .count();
        assert!(!machines(&d).is_empty() && blocks > 0, "{name}");
        if name.starts_with("m36") {
            assert_eq!(machines(&d).len(), blocks, "{name}");
        }
        n += 1;
    }
    assert!(n >= 40, "{n} decks");
}

#[test]
fn forms_ir() {
    let Some(d) = probe("m32_forms") else { return };
    assert!(problems(&d).is_empty(), "{:?}", problems(&d));
    let m = machines(&d);
    assert_eq!(m.len(), 1);
    let m = m[0];
    assert_eq!(m.name, "x1.@machine1");
    let c = &d.circuits[0];
    let key = |k: &str| m.params.iter().filter(|p| p.key == k).collect::<Vec<_>>();
    // `.machine tripdt={th*1u}` with th = 0.5
    assert!(matches!(key("tripdt")[0].value, Value::Num(v) if (v - 0.5e-6).abs() < 1e-21));
    let states: Vec<(String, f64)> = key("state")
        .iter()
        .map(|p| match &p.value {
            Value::List(l) => match l.as_slice() {
                [Value::Str(n), Value::Num(v)] => (n.clone(), *v),
                _ => panic!(),
            },
            _ => panic!(),
        })
        .collect();
    // names case-folded, values from parameters, `;` comments dropped
    assert_eq!(
        states,
        vec![("s0".into(), 0.0), ("s1".into(), 1.0), ("s2".into(), 3.0)]
    );
    let rules: Vec<(f64, f64)> = key("rule")
        .iter()
        .map(|p| match &p.value {
            Value::List(l) => match l.as_slice() {
                [Value::Num(f), Value::Num(t), Value::Expr(_)] => (*f, *t),
                _ => panic!(),
            },
            _ => panic!(),
        })
        .collect();
    assert_eq!(rules, vec![(0.0, 1.0), (1.0, 2.0), (-1.0, 0.0)]);
    assert_eq!(key("output").len(), 8);
    // terminals: (p_k, ground) pairs; `(p2, g)` and `(p8,g)` with g = the subcircuit's ground pin
    let node = |n: &str| c.unknowns.iter().position(|u| u.name == n).unwrap() as u32;
    let want: Vec<u32> = (1..=8).flat_map(|k| [node(&format!("o{k}")), 0]).collect();
    assert_eq!(m.terminals, want);
}

#[test]
fn subcircuit_instances() {
    let Some(d) = probe("m17_subckt") else { return };
    let names: Vec<&str> = machines(&d).iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["x1.@machine1", "x2.@machine1"]);
}

#[test]
fn refusals() {
    if let Some(d) = probe("m26_unknown_state") {
        assert_eq!(
            problems(&d),
            [(Severity::Error, "lt:machine:rule:state".to_string())]
        );
    }
    if let Some(d) = probe("m28_dup_state") {
        assert_eq!(
            problems(&d),
            [(
                Severity::Unsupported,
                "lt:machine:state:duplicate".to_string()
            )]
        );
    }
    let head = "* t\nV1 in 0 1\nR1 o 0 1k\n";
    let tail = ".tran 1m\n.end\n";
    let cases: &[(&str, &str, Severity)] = &[
        (
            ".machine 1n 2n\n.state a 0\n.endmachine\n",
            "lt:machine:header",
            Severity::Unsupported,
        ),
        (
            ".machine foo=1n\n.state a 0\n.endmachine\n",
            "lt:machine:header",
            Severity::Unsupported,
        ),
        (
            ".machine 0\n.state a 0\n.endmachine\n",
            "lt:machine:tripdt",
            Severity::Unsupported,
        ),
        (
            ".machine\n.state a\n.endmachine\n",
            "lt:machine:state:form",
            Severity::Unsupported,
        ),
        (
            ".machine\n.state a 0\n.output o state\n.endmachine\n",
            "lt:machine:output:form",
            Severity::Unsupported,
        ),
        (
            ".machine\n.state a 0\n.output (o,0,1) state\n.endmachine\n",
            "lt:machine:output:form",
            Severity::Unsupported,
        ),
        (
            ".machine\n.state a 0\n.rule a a\n.endmachine\n",
            "lt:machine:rule:form",
            Severity::Unsupported,
        ),
        (
            ".machine\n.state a 0\n.foo 1\n.endmachine\n",
            "lt:machine:card:foo",
            Severity::Unsupported,
        ),
        (
            ".machine\n.state a 0\nR2 o 0 1\n.endmachine\n",
            "lt:machine:card:element",
            Severity::Unsupported,
        ),
        (
            // the deck's `.end` closes nothing: LTspice's "Bad closing machine syntax" (m37)
            ".machine\n.state a 0\n.output (o) state\n",
            "lt:machine:close",
            Severity::Error,
        ),
    ];
    for (k, (body, key, sev)) in cases.iter().enumerate() {
        let d = text(&format!("r{k}"), &format!("{head}{body}{tail}"), &[]);
        let p = problems(&d);
        assert!(p.contains(&(*sev, key.to_string())), "{body}: {p:?}");
    }
    // a `.machine` at the top level of a `.lib` file: not probed
    let lib =
        ".machine\n.state a 0\n.output (o) state\n.endmachine\n.subckt s a\nR1 a 0 1\n.ends\n";
    let d = text(
        "rlib",
        &format!("{head}.lib m.lib\n{tail}"),
        &[("m.lib", lib)],
    );
    assert!(problems(&d).contains(&(Severity::Unsupported, "lt:lib:dot:machine".to_string())));
    assert!(machines(&d).is_empty());
}

#[test]
fn state_without_states_is_left_to_the_device() {
    // m27: a machine without .state cards elaborates (outputs only)
    let Some(d) = probe("m27_nostates") else {
        return;
    };
    let m = machines(&d);
    assert_eq!(m.len(), 1);
    assert!(m[0].params.iter().all(|p| p.key == "output"));
}
