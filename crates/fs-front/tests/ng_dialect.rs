//! ngspice dialect: the probe `tests/decks/front/ng/ng_expr.cir` against
//! ngspice 47's `.op` values (`tests/fixtures/ngspice/front/ng/ng_expr.nglog`, `ngspice -b` on an x86-64 Linux host):
//! every V source's DC value (numparam context) and every B/E source's constant expression
//! (B-source context) equals the node voltage ngspice printed. Also checks the dialect switch:
//! detection by `.control`, the forced option, and the `.control` block notes/declines.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use fs_expr::{Canon, EvalOut, T0};
use fs_front::library::Dialect;
use fs_front::{Deck, FrontOptions, Severity, load};
use fs_ir::{Circuit, ExprId, Value};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn load_as(p: &Path, dialect: Option<Dialect>) -> Deck {
    let fo = FrontOptions {
        dialect,
        ..FrontOptions::default()
    };
    load(p, &fo).expect("load")
}

fn keys(d: &Deck, sev: Severity) -> Vec<String> {
    d.diagnostics
        .iter()
        .filter(|x| x.severity >= sev)
        .map(|x| x.key.clone())
        .collect()
}

/// `name = value` lines of an ngspice `print all` log (lower case).
fn ng_values(text: &str) -> HashMap<String, f64> {
    text.lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(" = ")?;
            Some((k.trim().to_ascii_lowercase(), v.trim().parse().ok()?))
        })
        .collect()
}

fn eval_const(c: &Circuit, e: ExprId) -> f64 {
    let canon = Canon::new(&c.exprs, &[e]).expect("supported");
    assert!(canon.vars.is_empty(), "not a constant expression");
    let pars = vec![0.0; canon.pars.len()];
    let mut o = EvalOut::default();
    T0::new(&canon).eval(&canon, &[], &pars, &mut o);
    o.values[0]
}

fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
    std::fs::create_dir_all(dir).expect("dir");
    let p = dir.join(name);
    std::fs::write(&p, text).expect("write");
    p
}

#[test]
fn expressions_follow_ngspice() {
    let p = root().join("tests/decks/front/ng/ng_expr.cir");
    let fx = root().join("tests/fixtures/ngspice/front/ng/ng_expr.nglog");
    let want = ng_values(&std::fs::read_to_string(&fx).expect("fixture"));
    let d = load_as(&p, None);
    assert!(
        keys(&d, Severity::Unsupported).is_empty(),
        "{:?}",
        keys(&d, Severity::Note)
    );
    assert!(keys(&d, Severity::Notice).contains(&"ng:control".to_string()));
    let c = &d.circuits[0];
    let mut checked = 0;
    let mut bad = vec![];
    for i in &c.instances {
        let first = i.name.chars().next().unwrap_or(' ');
        let got = match first {
            'v' => i.source.as_ref().and_then(|s| s.dc),
            'b' | 'e' => i.params.iter().find_map(|p| match p.value {
                Value::Expr(e) => Some(eval_const(c, e)),
                Value::Num(v) if p.key != "m" => Some(v),
                _ => None,
            }),
            _ => continue,
        };
        let node = &c.unknowns[i.terminals[0] as usize].name;
        let Some(&w) = want.get(&node.to_ascii_lowercase()) else {
            panic!("{}: node {node} not in the ngspice log", i.name)
        };
        let got = got.unwrap_or_else(|| panic!("{}: no value", i.name));
        checked += 1;
        // ngspice prints 16 significant digits (numdgt=16)
        if (got - w).abs() > 1e-14 * fs_spec::fmax(w.abs(), 1.0) {
            bad.push(format!("{} ({node}): ours {got:e}, ngspice {w:e}", i.name));
        }
    }
    assert_eq!(checked, 37, "instances checked");
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn dialect_switch() {
    let dir = std::env::temp_dir().join(format!("fs_ng_dialect_{}", std::process::id()));
    // `^` is XOR in LTspice decks, power once ngspice is forced
    let plain = write(
        &dir,
        "plain.cir",
        "t\n.param a = 2^3\nv1 n 0 {a}\nr1 n 0 1\n.op\n.end\n",
    );
    let dc = |d: &Deck| {
        d.circuits[0].instances[0]
            .source
            .as_ref()
            .and_then(|s| s.dc)
    };
    assert_eq!(dc(&load_as(&plain, None)), Some(0.0));
    assert_eq!(dc(&load_as(&plain, Some(Dialect::Ngspice))), Some(8.0));
    // an included file of an ngspice run is read as ngspice too
    write(&dir, "inc.lib", ".param b = 2^3^2\n");
    let inc = write(
        &dir,
        "inc.cir",
        "t\n.include inc.lib\nv1 n 0 {b}\nr1 n 0 1\n.op\n.control\nrun\n.endc\n.end\n",
    );
    assert_eq!(dc(&load_as(&inc, None)), Some(64.0));
    // a control block that runs an analysis itself declines
    let ctl = write(
        &dir,
        "ctl.cir",
        "t\nv1 n 0 1\nr1 n 0 1\n.control\nop\nprint all\n.endc\n.end\n",
    );
    assert!(
        keys(&load_as(&ctl, None), Severity::Unsupported)
            .contains(&"ng:control:analysis".to_string())
    );
    // .if is ngspice's own conditional, not the SIMetrix card
    let cif = write(
        &dir,
        "if.cir",
        "t\n.if (1)\nr2 n 0 1\n.endif\nv1 n 0 1\nr1 n 0 1\n.op\n.control\nrun\n.endc\n.end\n",
    );
    let k = keys(&load_as(&cif, None), Severity::Unsupported);
    assert!(
        k.contains(&"ng:dot:if".to_string()) && !k.contains(&"sx:dialect".to_string()),
        "{k:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
