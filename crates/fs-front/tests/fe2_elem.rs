//! Element and model fixes on the probes `tests/decks/front/fe2/elem/`
//! (generator `tests/decks/front/fe2/make_elem.py`), checked against LTspice 17.2.4's logs
//! (`tests/fixtures/ltspice/front/fe2/elem/`). Skips when the decks are not present (nix
//! build). End to end: `crates/fs-cli/tests/e2e_fe2_elem.rs`.

use std::path::PathBuf;

use fs_front::{Deck, FrontOptions, Severity, load};
use fs_ir::{Circuit, InstKind, Instance, Value};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn deck(name: &str) -> Option<Deck> {
    let p = root().join(format!("tests/decks/front/fe2/elem/{name}.net"));
    fs_spec::test_input(&p).then(|| load(&p, &FrontOptions::default()).expect("load"))
}

fn decode(b: &[u8]) -> String {
    if b.get(1) == Some(&0) {
        let u: Vec<u16> = b
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u)
    } else {
        b.iter().map(|&c| c as char).collect()
    }
}

fn lt_log(name: &str) -> Option<String> {
    let p = root().join(format!("tests/fixtures/ltspice/front/fe2/elem/{name}.log"));
    Some(decode(&fs_spec::read_test_bytes(p)?))
}

fn errors(d: &Deck) -> Vec<String> {
    d.diagnostics
        .iter()
        .filter(|x| x.severity >= Severity::Unsupported)
        .map(|x| format!("{:?} {} {}", x.severity, x.key, x.message))
        .collect()
}

fn has_key(d: &Deck, key: &str) -> bool {
    d.diagnostics
        .iter()
        .any(|x| x.severity >= Severity::Unsupported && x.key == key)
}

fn inst<'a>(c: &'a Circuit, name: &str) -> &'a Instance {
    c.instances
        .iter()
        .find(|i| i.name == name)
        .unwrap_or_else(|| panic!("no instance {name}"))
}

fn num(i: &Instance, key: &str) -> Option<f64> {
    i.params
        .iter()
        .rev()
        .find(|p| p.key == key)
        .and_then(|p| match p.value {
            Value::Num(v) => Some(v),
            _ => None,
        })
}

fn model_type<'a>(c: &'a Circuit, i: &Instance) -> &'a str {
    &c.models[i.model.expect("model") as usize].type_name
}

fn model_num(c: &Circuit, i: &Instance, key: &str) -> Option<f64> {
    c.models[i.model.expect("model") as usize]
        .params
        .iter()
        .rev()
        .find(|p| p.key == key)
        .and_then(|p| match p.value {
            Value::Num(v) => Some(v),
            _ => None,
        })
}

/// Decks LTspice runs (some with a non-fatal "Error on line" / "Unknown parameter" message
/// and the item ignored) that the front end declines on purpose, with the key.
const DECLINED: &[(&str, &str)] = &[
    // undocumented LTspice-internal element type (runs and draws current)
    ("ch_d6_kv", "lt:elem:Ö"),
    // `Ö§A3`: the bytes D6 A7 are valid UTF-8, so the file decodes as UTF-8 (open item of the
    // source decoder); declined either way
    ("ch_d6_sect", "*"),
    // source tables with further values or flags: not probed
    ("it_table_ac", "lt:elem:I:table-extra"),
    ("it_table_load", "lt:elem:I:table-extra"),
    // LTspice: "Unknown parameter table", runs a 0 V source
    ("it_v_table", "lt:elem:V:table"),
    ("vt_trigger", "lt:src:pwl:trigger"),
    // `ic=0 I=1m` gives 0 A in LTspice: not understood
    ("br_ic_before", "syntax:elem:B"),
    // LTspice: "Unknown parameter tnom" / "Unrecognized parameter -- ignored" / "Ignoring RES
    // parameter TC"
    ("rm_inst_tnom", "lt:elem:R:tnom"),
    // LTspice: `Unknown parameter "rpar"`/"cpar" on an I source, run without it
    ("i_rpar", "lt:elem:I:rpar"),
    ("i_rpar_dc", "lt:elem:I:rpar"),
    ("i_cpar", "lt:elem:I:cpar"),
    ("rm_model_foo", "lt:elem:R:model"),
    ("rm_model_foo_tc", "lt:elem:R:model"),
    ("rm_model_tc3", "lt:elem:R:model"),
    ("rm_model_tclist", "lt:elem:R:model"),
    // a resistance from RSH*L/W: not probed beyond one point
    ("rm_rsh_lw", "lt:elem:R:rsh"),
    // parasitics LTspice does not know on the source (T-d): "Unknown parameter"
    ("sp_i_cpar", "lt:elem:I:cpar"),
    ("sp_i_rpar", "lt:elem:I:rpar"),
    ("sp_i_rser", "lt:elem:I:rser"),
    ("sp_v_rpar", "lt:elem:V:rpar"),
];

/// Every probe: LTspice fatal => we decline; LTspice runs => we elaborate without errors
/// (except [`DECLINED`]; device-level declines are checked end to end).
#[test]
fn probes_follow_ltspice() {
    let dir = root().join("tests/decks/front/fe2/elem");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        eprintln!("skip: decks not present");
        return;
    };
    let mut names: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_suffix(".net").map(str::to_string)
        })
        .collect();
    names.sort();
    let mut bad = Vec::new();
    for name in &names {
        let log = lt_log(name).unwrap_or_else(|| {
            panic!("{name}: no LTspice fixture (run the capture, see make_elem.py)")
        });
        let d = deck(name).unwrap();
        let fatal = log.lines().any(|l| l.starts_with("Fatal Error"));
        if let Some((_, key)) = DECLINED.iter().find(|(n, _)| n == name) {
            if fatal {
                bad.push(format!("{name}: LTspice fails, not a deliberate decline"));
            } else if *key == "*" {
                if errors(&d).is_empty() {
                    bad.push(format!("{name}: expected a decline"));
                }
            } else if !has_key(&d, key) {
                bad.push(format!("{name}: expected {key}: {:?}", errors(&d)));
            }
            continue;
        }
        if fatal {
            if !d.has_errors() {
                bad.push(format!("{name}: LTspice stops, we accept it"));
            }
        } else if !errors(&d).is_empty() {
            bad.push(format!(
                "{name}: LTspice runs, we decline: {:?}",
                errors(&d)
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    assert!(names.len() >= 300, "{} probes", names.len());
}

/// Item 1: one model name for several model families: every element finds its family; the
/// last definition of a family wins; an S element in a subcircuit with only a local D model
/// of the name finds the global SW model.
#[test]
fn models_by_name_and_family() {
    let Some(d) = deck("dm_sw_d") else { return };
    let c = &d.circuits[0];
    assert_eq!(inst(c, "s1").kind, InstKind::LtSwitch);
    assert_eq!(model_type(c, inst(c, "s1")), "sw");
    assert_eq!(inst(c, "d1").kind, InstKind::IdealDiode);
    assert_eq!(model_type(c, inst(c, "d1")), "d");
    for (name, ron) in [("dm_d_sw", 100.0), ("dm_d_sw_d", 50.0), ("dm_d_d", 50.0)] {
        let d = deck(name).unwrap();
        let c = &d.circuits[0];
        assert_eq!(model_num(c, inst(c, "d1"), "ron"), Some(ron), "{name}");
    }
    // duplicate warning only within a family
    let warns = |n: &str| {
        deck(n)
            .unwrap()
            .diagnostics
            .iter()
            .filter(|x| x.key == "lt:model:duplicate")
            .count()
    };
    assert_eq!(warns("dm_sw_d"), 0);
    assert_eq!(warns("dm_d_sw_d"), 1);
    for (name, s, dd) in [
        ("dm_glob_sw_sub_d", "x1.s1", "x1.d1"),
        ("dm_glob_d_sub_sw", "x1.s1", "x1.d1"),
        ("dm_sub_sw_d", "x1.s1", "x1.d1"),
    ] {
        let d = deck(name).unwrap();
        let c = &d.circuits[0];
        assert_eq!(model_type(c, inst(c, s)), "sw", "{name}");
        assert_eq!(model_type(c, inst(c, dd)), "d", "{name}");
    }
    for (name, m) in [
        ("dm_vd_sw", InstKind::Vdmos),
        ("dm_sw_vd", InstKind::Vdmos),
        ("dm_nm_sw", InstKind::Mos1),
        ("dm_sw_nm", InstKind::Mos1),
    ] {
        let d = deck(name).unwrap();
        let c = &d.circuits[0];
        assert_eq!(inst(c, "m1").kind, m, "{name}");
        assert_eq!(model_type(c, inst(c, "s1")), "sw", "{name}");
    }
    let d = deck("dm_csw_sw").unwrap();
    let c = &d.circuits[0];
    assert_eq!(model_type(c, inst(c, "w1")), "csw");
    assert_eq!(model_type(c, inst(c, "s1")), "sw");
    // only a model of another family: LTspice's fatal "Unable to find definition of model"
    for name in ["dm_only_d_on_s", "dm_only_sw_on_d"] {
        let d = deck(name).unwrap();
        assert!(d.has_errors(), "{name}");
        assert!(
            lt_log(name)
                .unwrap()
                .contains("Unable to find definition of model")
        );
    }
}

/// Item 2: X with more or fewer nodes than ports is LTspice's fatal "Port(pin) count
/// mismatch" (also through a .lib file, nested, with params).
#[test]
fn subcircuit_port_count() {
    for name in [
        "xp_extra1",
        "xp_extra3",
        "xp_extra_num",
        "xp_extra_params",
        "xp_extra_kv",
        "xp_fewer",
        "xp_extra_lib",
        "xp_extra_nested",
    ] {
        let Some(d) = deck(name) else { return };
        assert!(has_key(&d, "lt:elem:X:ports"), "{name}: {:?}", errors(&d));
        assert!(
            lt_log(name).unwrap().contains("Port(pin) count mismatch"),
            "{name}"
        );
    }
}

/// Item 3: latin-1 element letters: Å/å and Ö/ö are LTspice-internal device types
/// (Unsupported), every other byte 0x80-0xFF is "Unknown SPICE device type" (Error).
#[test]
fn latin1_element_letters() {
    let Some(d) = deck("ch_c5_sub") else { return };
    assert!(has_key(&d, "lt:elem:Å"), "{:?}", errors(&d));
    let d = deck("ch_e5_sub").unwrap();
    assert!(has_key(&d, "lt:elem:Å"), "{:?}", errors(&d));
    let d = deck("ch_d6_kv").unwrap();
    assert!(
        d.diagnostics
            .iter()
            .any(|x| x.key == "lt:elem:Ö" && x.severity == Severity::Unsupported)
    );
    for name in ["ch_e9_sub", "ch_b5_sub", "ch_df_sub", "cs_c4", "cs_fc"] {
        let d = deck(name).unwrap();
        assert!(
            d.diagnostics
                .iter()
                .any(|x| x.severity == Severity::Error && x.key.starts_with("lt:elem:")),
            "{name}: {:?}",
            errors(&d)
        );
        assert!(
            lt_log(name).unwrap().contains("Unknown SPICE device type"),
            "{name}"
        );
    }
}

/// Item 4: `I n+ n- table(...)` is a behavioral current source of V(n+,n-); B sources with
/// `Rpar=` before `I=` and `I{...}`; Rpar folded into the expression.
#[test]
fn source_tables_and_b_forms() {
    for name in [
        "it_table_op",
        "it_table_tran",
        "it_tbl_comma",
        "it_tbl_upper",
        "it_table_sp",
        "it_table_eq",
        "it_table_param",
    ] {
        let Some(d) = deck(name) else { return };
        assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
        let c = &d.circuits[0];
        assert_eq!(inst(c, "i1").kind, InstKind::BehavioralI, "{name}");
    }
    for name in ["it_table_odd", "it_table_unsorted"] {
        let d = deck(name).unwrap();
        assert!(d.has_errors(), "{name}");
    }
    for (name, rpar) in [
        ("br_rpar_after", true),
        ("br_rpar_before", true),
        ("br_rpar_expr", true),
        ("br_curly", false),
        ("br_curly_if", false),
    ] {
        let d = deck(name).unwrap();
        assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
        let c = &d.circuits[0];
        let b = inst(c, "b1");
        assert_eq!(b.kind, InstKind::BehavioralI, "{name}");
        assert!(b.params.iter().all(|p| p.key != "rpar"), "{name}");
        // Rpar is the separate resistor `b1#rpar` (its current is part of I(B1))
        if rpar {
            assert_eq!(inst(c, "b1#rpar").kind, InstKind::Resistor, "{name}");
        }
        assert_eq!(c.instances.len(), 2 + usize::from(rpar), "{name}");
    }
    let d = deck("br_rpar_v").unwrap();
    assert!(has_key(&d, "lt:elem:B:V:rpar"));
}

/// Rpar=/Cpar= on an independent current source are LTspice's `Unknown parameter`
/// (logged as an error, the source runs without them: laptop probe, V(a) = 1 V for
/// `I1 0 a 1m Rpar=1k` into 1k): declined, never a synthesized parallel element.
#[test]
fn i_source_rpar_cpar_declined() {
    for (name, key) in [
        ("i_rpar", "lt:elem:I:rpar"),
        ("i_rpar_dc", "lt:elem:I:rpar"),
        ("i_cpar", "lt:elem:I:cpar"),
    ] {
        let d = deck(name).unwrap();
        assert!(d.has_errors(), "{name}");
        assert!(has_key(&d, key), "{name}: {:?}", errors(&d));
    }
}

/// Item 5: resistor models (TNOM, TCE, model x instance), `tc = a b c d` lists of any length,
/// `AC` resistance values.
#[test]
fn resistor_models_and_tc() {
    let Some(d) = deck("rm_tnom") else { return };
    let c = &d.circuits[0];
    let r = inst(c, "r1");
    assert_eq!(num(r, "tnom"), Some(17.0));
    assert_eq!(num(r, "mtc1"), Some(0.01));
    let d = deck("rm_tc_list_neg").unwrap();
    let r = inst(&d.circuits[0], "r1");
    let tc = r.params.iter().find(|p| p.key == "tc").expect("tc");
    match &tc.value {
        Value::List(l) => assert_eq!(l.len(), 4),
        v => panic!("tc {v:?}"),
    }
    let d = deck("rm_ac").unwrap();
    let r = inst(&d.circuits[0], "r1");
    assert_eq!(num(r, "value"), Some(1e3));
    assert!(r.params.iter().all(|p| p.key != "ac"));
}

/// Items 6 and 7: `.lib file section` and short PULSE lists are LTspice's fatal errors.
#[test]
fn lib_section_and_pulse_counts() {
    for name in [
        "ls_sec",
        "ls_sec_dq",
        "ls_sec_nested",
        "ls_sec_inc",
        "ls_sec_pspice",
        "ls_sec_plain",
    ] {
        let Some(d) = deck(name) else { return };
        assert!(has_key(&d, "lt:lib:open"), "{name}: {:?}", errors(&d));
    }
    for name in ["ls_inc_sec", "ls_inc_sq_sec"] {
        let d = deck(name).unwrap();
        assert!(has_key(&d, "lt:include:open"), "{name}: {:?}", errors(&d));
    }
    // the single-quoted form selects the section; only its definitions are read
    let d = deck("ls_sq_s2").unwrap();
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    let r = inst(&d.circuits[0], "x1.r1");
    assert_eq!(num(r, "value"), Some(2e3));
    for n in 0..5 {
        let name = format!("wv_pulse{n}");
        let d = deck(&name).unwrap();
        assert!(has_key(&d, "lt:src:pulse:args"), "{name}: {:?}", errors(&d));
    }
}

/// An X instance parameter that overrides a `.param` of the subcircuit body is a known
/// parameter (no `lt:elem:X:unknown-param` notice) and its value is used (LTspice 17.2.4:
/// V(o) = 2, V(p) = 1 with the body's vk = 10); a name the subcircuit neither declares nor
/// defines keeps the notice.
#[test]
fn x_param_overriding_a_local_param_is_known() {
    let Some(d) = deck("x_local_param") else {
        return;
    };
    let notes: Vec<&str> = d
        .diagnostics
        .iter()
        .filter(|x| x.key == "lt:elem:X:unknown-param")
        .map(|x| x.message.as_str())
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("zz"), "{notes:?}");
    let c = &d.circuits[0];
    assert_eq!(num(inst(c, "x1.r1"), "value"), Some(2e3));
    assert_eq!(num(inst(c, "x2.r1"), "value"), Some(1e3));
    let log = lt_log("x_local_param").unwrap();
    assert!(!log.contains("rror"), "{log}");
}
