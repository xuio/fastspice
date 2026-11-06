//! A-device parameter forms: what fs-front hands to the fs-dev kinds. Pure IR checks
//! on synthetic inline decks; LTspice semantics of each type are probed by the kinds' own
//! probes (`tests/decks/front/fe2/`).

use fs_front::{Deck, FrontOptions, Severity, load};
use fs_ir::{Instance, Value};

fn load_text(name: &str, text: &str) -> Deck {
    let dir = std::env::temp_dir().join(format!("fs-fe2-adev-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("{name}.net"));
    std::fs::write(&p, text).unwrap();
    let d = load(&p, &FrontOptions::default()).expect("load");
    std::fs::remove_dir_all(&dir).ok();
    d
}

fn errors(d: &Deck) -> Vec<(String, String)> {
    d.diagnostics
        .iter()
        .filter(|x| x.severity >= Severity::Unsupported)
        .map(|x| (x.key.clone(), x.message.clone()))
        .collect()
}

fn param<'a>(i: &'a Instance, key: &str) -> Option<&'a Value> {
    i.params
        .iter()
        .rev()
        .find(|p| p.key == key)
        .map(|p| &p.value)
}

#[test]
fn parameter_forms() {
    let d = load_text(
        "forms",
        "* A-device parameter forms\n.param vv=2\nV1 a 0 1\nR1 q 0 1k\n\
         A1 a 0 0 0 0 0 q 0 SCHMITT Vt = 0.5, Vh = 0.1, Vhigh={vv} Trise=1n\n\
         A2 a 0 0 0 0 0 q2 0 BUF tbl(1 2, 3 {vv}) Flag Ref=V(a)>0.5 Link=A1\nR2 q2 0 1k\n\
         .tran 1u\n.end\n",
    );
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    let c = &d.circuits[0];
    let a1 = c.instances.iter().find(|i| i.name == "a1").unwrap();
    assert_eq!(param(a1, "vt"), Some(&Value::Num(0.5)));
    assert_eq!(param(a1, "vh"), Some(&Value::Num(0.1)));
    assert_eq!(param(a1, "vhigh"), Some(&Value::Num(2.0)));
    let a2 = c.instances.iter().find(|i| i.name == "a2").unwrap();
    assert_eq!(
        param(a2, "table"),
        Some(&Value::List(vec![
            Value::Num(1.0),
            Value::Num(2.0),
            Value::Num(3.0),
            Value::Num(2.0)
        ]))
    );
    assert_eq!(param(a2, "flag"), Some(&Value::Num(1.0)));
    assert!(matches!(param(a2, "ref"), Some(Value::Expr(_))));
    assert_eq!(param(a2, "link"), Some(&Value::Str("a1".into())));
}

#[test]
fn hidden_and_unknown_types() {
    let d = load_text(
        "hidden",
        "* hidden type\nV1 a 0 1\nA1 a 0 0 0 0 0 q 0 \u{fd}\u{fd}\u{fd} Vt=1\nR1 q 0 1k\n\
         A2 a 0 0 0 0 0 q 0 FROBNICATE\n.tran 1u\n.end\n",
    );
    let keys: Vec<String> = errors(&d).into_iter().map(|e| e.0).collect();
    assert!(keys.contains(&"lt:adev:hidden".to_string()), "{keys:?}");
    assert!(keys.contains(&"lt:adev:FROBNICATE".to_string()), "{keys:?}");
}

/// The masked type name in the plain models (six equal masked bytes in a latin-1 file) goes to
/// fs-dev as the PWM latch `pwmlatch`; the internal name spelled in a netlist stays
/// an unknown type.
#[test]
fn masked_type_maps_to_the_pwm_latch() {
    let dir = std::env::temp_dir().join(format!("fs-fe2-adev-pwmlatch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("masked.net");
    let mut b: Vec<u8> = b"* masked type\nV1 a 0 1\nA1 a 0 0 0 0 0 q 0 ".to_vec();
    b.extend_from_slice(&[0xfd; 6]);
    b.extend_from_slice(b" Vt=-.5 minon=50n Nobreak\nR1 q 0 1k\n.tran 1u\n.end\n");
    std::fs::write(&p, &b).unwrap();
    let d = load(&p, &FrontOptions::default()).expect("load");
    std::fs::remove_dir_all(&dir).ok();
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    let a1 = d.circuits[0]
        .instances
        .iter()
        .find(|i| i.name == "a1")
        .unwrap();
    assert_eq!(param(a1, "type"), Some(&Value::Str("pwmlatch".into())));
    assert_eq!(param(a1, "vt"), Some(&Value::Num(-0.5)));
    assert_eq!(param(a1, "nobreak"), Some(&Value::Num(1.0)));

    let d = load_text(
        "pwmlatchname",
        "* spelled\nV1 a 0 1\nA1 a 0 0 0 0 0 q 0 pwmlatch Vt=1\nR1 q 0 1k\n.tran 1u\n.end\n",
    );
    let keys: Vec<String> = errors(&d).into_iter().map(|e| e.0).collect();
    assert!(keys.contains(&"lt:adev:PWMLATCH".to_string()), "{keys:?}");
}
