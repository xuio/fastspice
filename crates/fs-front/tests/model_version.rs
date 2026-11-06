//! `VERSION=4.7.0` on a model card: a dotted release number is kept as a
//! version string instead of failing as an expression (`syntax:expr`, seen on the ngspice
//! ISCAS/ro_17_4 BSIM4 decks and the BSIM3 `VERSION=3.2.4` form). LTspice reads the cards and
//! names the requested version verbatim in its BSIM4 version warning.

use fs_front::{Deck, FrontOptions, Severity, load};
use fs_ir::Value;

fn load_text(name: &str, text: &str) -> Deck {
    let dir = std::env::temp_dir().join(format!("fs-model-version-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("{name}.net"));
    std::fs::write(&p, text).unwrap();
    let d = load(&p, &FrontOptions::default()).expect("load");
    std::fs::remove_dir_all(&dir).ok();
    d
}

fn version(d: &Deck, model: &str) -> Option<Value> {
    let c = &d.circuits[0];
    let m = c.models.iter().find(|m| m.name == model)?;
    m.params
        .iter()
        .rev()
        .find(|p| p.key == "version")
        .map(|p| p.value.clone())
}

#[test]
fn dotted_version_is_a_string() {
    let d = load_text(
        "dotted",
        "* version forms\n\
         M1 d g 0 0 n1 W=1u L=1u\n\
         M2 d g 0 0 n2 W=1u L=1u\n\
         M3 d g 0 0 n3 W=1u L=1u\n\
         V1 d 0 1\nV2 g 0 1\n\
         .model n1 nmos level=8 version=3.2.4\n\
         .model n2 nmos level=8 VERSION = 4.7.0\n\
         .model n3 nmos level=8 version=3.2\n\
         .op\n.end\n",
    );
    let errs: Vec<_> = d
        .diagnostics
        .iter()
        .filter(|x| x.severity >= Severity::Unsupported)
        .map(|x| x.key.clone())
        .collect();
    assert!(errs.iter().all(|k| !k.starts_with("syntax")), "{errs:?}");
    assert!(matches!(version(&d, "n1"), Some(Value::Str(s)) if s == "3.2.4"));
    assert!(matches!(version(&d, "n2"), Some(Value::Str(s)) if s == "4.7.0"));
    // a plain number stays numeric
    assert!(matches!(version(&d, "n3"), Some(Value::Num(v)) if v == 3.2));
}
