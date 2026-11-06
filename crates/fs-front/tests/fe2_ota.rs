//! OTA parameter forms in fs-front: the type is accepted, `ibuck` stays text,
//! noise values with blanks around operators join into one text value. Synthetic inline decks.

use fs_front::{Deck, FrontOptions, Severity, load};
use fs_ir::{Instance, Value};

fn load_text(name: &str, text: &str) -> Deck {
    let dir = std::env::temp_dir().join(format!("fs-fe2-ota-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("{name}.net"));
    std::fs::write(&p, text).unwrap();
    let d = load(&p, &FrontOptions::default()).expect("load");
    std::fs::remove_dir_all(&dir).ok();
    d
}

fn param<'a>(i: &'a Instance, key: &str) -> Option<&'a Value> {
    i.params
        .iter()
        .rev()
        .find(|p| p.key == key)
        .map(|p| &p.value)
}

#[test]
fn ota_forms() {
    let d = load_text(
        "forms",
        "* OTA forms\nV1 a 0 1\nR1 o 0 1k\nR2 a o 1k\n\
         A1 0 a 0 0 0 0 o 0 OTA g=1u linear en=16n + 50f*freq enk=20 Vlow=-20m Vhigh=20m\n\
         A2 0 a 0 0 0 0 o 0 OTA g=1u en= 1n + 128n/ (1.1+ (min(freq,1.5k)/800)**1.8) Ibuck=I7(A1)\n\
         A3 0 a 0 0 0 0 o 0 OTA g=1u en=70.5n -5.5p*min(max(freq,100),8k) Ibuck=I(R1)-I(R2) asym\n\
         .tran 1u\n.end\n",
    );
    let errs: Vec<_> = d
        .diagnostics
        .iter()
        .filter(|x| x.severity >= Severity::Unsupported)
        .map(|x| (x.key.clone(), x.message.clone()))
        .collect();
    assert!(errs.is_empty(), "{errs:?}");
    let c = &d.circuits[0];
    let get = |n: &str| c.instances.iter().find(|i| i.name == n).unwrap();
    let a1 = get("a1");
    assert_eq!(param(a1, "enk"), Some(&Value::Num(20.0)));
    assert_eq!(param(a1, "vlow"), Some(&Value::Num(-20e-3)));
    assert!(matches!(param(a1, "en"), Some(Value::Str(s)) if s.contains("50f*freq")));
    let a2 = get("a2");
    assert!(matches!(param(a2, "en"), Some(Value::Str(s)) if s.ends_with("**1.8)")));
    assert_eq!(param(a2, "ibuck"), Some(&Value::Str("I7(A1)".into())));
    let a3 = get("a3");
    assert!(matches!(param(a3, "en"), Some(Value::Str(s)) if s.contains("-5.5p")));
    assert_eq!(param(a3, "ibuck"), Some(&Value::Str("I(R1)-I(R2)".into())));
    assert_eq!(param(a3, "asym"), Some(&Value::Num(1.0)));
    // no current-sense elements for the Ibuck currents
    assert!(c.instances.iter().all(|i| !i.name.contains('#')));
}
