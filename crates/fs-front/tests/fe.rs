//! Front-end fixes on the probes `tests/decks/front/fe/` (generator
//! `tests/decks/front/make_fe.py`), checked against LTspice 17.2.4's logs and raw headers
//! (`tests/fixtures/ltspice/front/fe/`). Skips when the decks are not present (nix build).

use std::path::PathBuf;

use fs_front::{Deck, FrontOptions, Severity, load};
use fs_ir::{Analysis, Circuit, InstKind, Instance, Value};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn deck(name: &str) -> Option<Deck> {
    let p = root().join(format!("tests/decks/front/fe/{name}.net"));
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
        String::from_utf8_lossy(b).into_owned()
    }
}

/// LTspice's log and the plot name of its `.raw` (None: no raw written).
fn lt(name: &str) -> Option<(String, Option<String>)> {
    let fix = root().join("tests/fixtures/ltspice/front/fe");
    let log = decode(&fs_spec::read_test_bytes(fix.join(format!("{name}.log")))?);
    let plot = std::fs::read(fix.join(format!("{name}.raw")))
        .ok()
        .and_then(|b| {
            decode(&b)
                .lines()
                .find_map(|l| l.strip_prefix("Plotname: ").map(|s| s.trim().to_string()))
        });
    Some((log, plot))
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

/// Decks LTspice runs (possibly with a non-fatal error message) that we decline on purpose,
/// with the key.
const DECLINED: &[(&str, &str)] = &[
    // LTspice: "Unknown parameter qb/mb" (non-fatal), runs with the first model
    ("mn_q_names", "lt:expr:unknown-name"),
    ("mn_m_names", "lt:expr:unknown-name"),
    // `1k $2k`: LTspice "Unknown parameter $2k" (non-fatal); `1k$2k` read as 1k
    ("dl_sp_attached", "syntax:elem:R"),
    ("dl_inline_nosp", "syntax:expr"),
    // .nodeset in a .lib file: not probed
    ("lb_d_nodeset", "lt:lib:dot:nodeset"),
    // .net adds two-port S/Z/Y/H parameter vectors to the AC plot
    ("an_net", "lt:dot:net"),
];

/// Decks LTspice stops on that we run (none since `.lib file section` is
/// `lt:lib:open`, a four-value PULSE `lt:src:pulse:args`, probes `tests/decks/front/fe2/elem/`).
const RUN_WHERE_LT_FAILS: &[&str] = &[];

/// Every probe: LTspice fatal => we decline; LTspice runs => we elaborate without errors
/// (except [`DECLINED`]), and the one analysis we keep is the one LTspice ran (raw plot name).
#[test]
fn probes_follow_ltspice() {
    let dir = root().join("tests/decks/front/fe");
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
    let mut checked = 0;
    for name in &names {
        let Some((log, plot)) = lt(name) else {
            panic!("{name}: no LTspice fixture (run the capture, see make_fe.py)");
        };
        let d = deck(name).unwrap();
        let fatal = log.lines().any(|l| l.starts_with("Fatal Error"));
        if let Some((_, key)) = DECLINED.iter().find(|(n, _)| n == name) {
            assert!(!fatal, "{name}: LTspice fails, not a deliberate decline");
            assert!(has_key(&d, key), "{name}: expected {key}: {:?}", errors(&d));
            checked += 1;
            continue;
        }
        if fatal {
            if RUN_WHERE_LT_FAILS.contains(&name.as_str()) {
                assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
            } else if log.contains("No analysis request found") && !d.has_errors() {
                // the job declines a circuit without analysis (core:noanalysis)
                assert!(d.circuits[0].analyses.is_empty(), "{name}");
            } else {
                assert!(d.has_errors(), "{name}: LTspice stops, we accept it");
            }
            checked += 1;
            continue;
        }
        assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
        let c = &d.circuits[0];
        if let Some(plot) = plot {
            let want = match plot.as_str() {
                "Transient Analysis" => "tran",
                "Operating Point" => "op",
                "AC Analysis" => "ac",
                "DC transfer characteristic" => "dc",
                "Transfer Function" => "tf",
                p if p.starts_with("Noise") => "noise",
                p => panic!("{name}: plot {p}"),
            };
            let got: Vec<&str> = c
                .analyses
                .iter()
                .map(|a| match a {
                    Analysis::Tran { .. } => "tran",
                    Analysis::Op => "op",
                    Analysis::Ac { .. } => "ac",
                    Analysis::Dc { .. } => "dc",
                    Analysis::Tf { .. } => "tf",
                    Analysis::Noise { .. } => "noise",
                })
                .collect();
            assert_eq!(got, vec![want], "{name}");
        }
        checked += 1;
    }
    assert!(checked >= 160, "{checked} probes checked");
}

/// Item 1: `.op` with another analysis is dropped (Note), two others are LTspice's fatal error.
#[test]
fn analysis_cards() {
    let Some(d) = deck("an_op_tran") else { return };
    assert!(
        d.diagnostics.iter().any(|x| x.key == "lt:op:with-analysis"),
        "{}",
        d.render_diagnostics()
    );
    assert!(matches!(
        d.circuits[0].analyses.as_slice(),
        [Analysis::Tran { tstop, .. }] if *tstop == 2e-3
    ));
    for n in [
        "an_tran_tran1",
        "an_tran1_tran",
        "an_tran_ac",
        "an_op_ac_tran",
        "an_dc_tran",
    ] {
        let d = deck(n).unwrap();
        assert!(has_key(&d, "lt:analysis:multiple"), "{n}: {:?}", errors(&d));
    }
    // .step: every point runs only the transient
    let d = deck("an_op_tran_step").unwrap();
    assert_eq!(d.circuits.len(), 2);
    for c in &d.circuits {
        assert!(matches!(c.analyses.as_slice(), [Analysis::Tran { .. }]));
    }
}

/// Item 2: an LTspice binary model file declines with one key, nothing read from it.
#[test]
fn encrypted_files() {
    let Some(d) = deck("enc_bin") else { return };
    let keys: Vec<&str> = d
        .diagnostics
        .iter()
        .filter(|x| x.severity >= Severity::Unsupported)
        .map(|x| x.key.as_str())
        .collect();
    assert_eq!(keys, vec!["lt:enc:binary"], "{}", d.render_diagnostics());
    let d = deck("enc_cdn_use").unwrap();
    assert!(has_key(&d, "lt:enc"));
    let d = deck("enc_cdn_inc").unwrap();
    assert!(has_key(&d, "lt:enc"));
    let d = deck("enc_cdn_plain").unwrap();
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
}

/// A subcircuit from an LTspice binary file: the consequential "not found" is only a Note.
#[test]
fn encrypted_file_consequences_are_notes() {
    let dir = std::env::temp_dir().join(format!("fs-front-fe-enc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut b = b"\r\n<Binary File>\r\n\r\n\x1a".to_vec();
    b.extend((0u8..=255).cycle().take(300));
    std::fs::write(dir.join("x.sub"), b).unwrap();
    std::fs::write(
        dir.join("d.net"),
        "* t\nV1 a 0 1\nX1 a 0 xsub\nD1 a 0 dx\n.lib x.sub\n.op\n.end\n",
    )
    .unwrap();
    let d = load(&dir.join("d.net"), &FrontOptions::default()).unwrap();
    let keys: Vec<&str> = d
        .diagnostics
        .iter()
        .filter(|x| x.severity >= Severity::Unsupported)
        .map(|x| x.key.as_str())
        .collect();
    assert_eq!(keys, vec!["lt:enc:binary"], "{}", d.render_diagnostics());
    std::fs::remove_dir_all(&dir).ok();
}

/// Item 3: model names that read as numbers; M/Q take the first position naming a model.
#[test]
fn numeric_model_names() {
    let Some(d) = deck("mn_d") else { return };
    let c = &d.circuits[0];
    let m = inst(c, "d1").model.unwrap();
    assert_eq!(c.models[m as usize].name, "300pa");
    let d = deck("mn_q_both").unwrap();
    let c = &d.circuits[0];
    let q = inst(c, "q1");
    assert_eq!(c.models[q.model.unwrap() as usize].name, "100");
    assert_eq!(q.terminals.len(), 3);
    assert_eq!(num(q, "area"), Some(2.0));
    let d = deck("mn_m_vd3").unwrap();
    let c = &d.circuits[0];
    assert_eq!(inst(c, "m1").kind, InstKind::Vdmos);
    // NMOS models at tokens 4 and 5: LTspice takes token 5 with 4 nodes
    for (p, model) in [("mn_m_nmos_names", "mb"), ("mn_m_nmos_bulk", "ma")] {
        let d = deck(p).unwrap();
        let c = &d.circuits[0];
        let m = inst(c, "m1");
        assert_eq!(c.models[m.model.unwrap() as usize].name, model, "{p}");
        assert_eq!(m.terminals.len(), 4, "{p}");
    }
    let d = deck("mn_s").unwrap();
    let c = &d.circuits[0];
    assert_eq!(c.models[inst(c, "s1").model.unwrap() as usize].name, "1k");
    // a value that reads as a number stays a value
    let d = deck("mn_r").unwrap();
    let c = &d.circuits[0];
    assert_eq!(num(inst(c, "r1"), "value"), Some(1000.0));
    assert!(inst(c, "r1").model.is_none());
}

/// An R with two plain values takes the LAST one like LTspice 17.2.4 (probes
/// `tests/decks/devprobe/valparse_r2_*`, fixtures `tests/fixtures/ltspice/devprobe/`), with a
/// warning naming the dropped token.
#[test]
fn resistor_second_plain_value_wins() {
    let probe = |name: &str| {
        let p = root().join(format!("tests/decks/devprobe/{name}.net"));
        fs_spec::test_input(&p).then(|| load(&p, &FrontOptions::default()).expect("load"))
    };
    if probe("valparse_r2_two").is_none() {
        return;
    }
    for (name, want, dropped) in [
        ("valparse_r2_two", 2000.0, "1k"),
        ("valparse_r2_rkm_two", 1000.0, "1k5"),
        ("valparse_r2_pn_nomod", 1000.0, "2N3904"),
        ("valparse_r2_pn_npn", 1000.0, "2N3904"),
    ] {
        let d = probe(name).expect("probe deck");
        assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
        assert_eq!(
            num(inst(&d.circuits[0], "r1"), "value"),
            Some(want),
            "{name}"
        );
        let w: Vec<&str> = d
            .diagnostics
            .iter()
            .filter(|x| x.severity == Severity::Warning && x.key == "lt:elem:R:value-replaced")
            .map(|x| x.message.as_str())
            .collect();
        assert_eq!(w.len(), 1, "{name}: {w:?}");
        assert!(
            w[0].contains(&format!("dropped {dropped},")),
            "{name}: {w:?}"
        );
    }
    // one plain value: no warning
    let d = probe("valparse_r2_pn_res_only").expect("probe deck");
    assert!(
        !d.diagnostics
            .iter()
            .any(|x| x.key == "lt:elem:R:value-replaced")
    );
}

/// `R n1 n2 model value`: value times the model's R; model TC at T_ABS.
#[test]
fn resistor_models() {
    let Some(d) = deck("mn_r_model") else { return };
    assert_eq!(num(inst(&d.circuits[0], "r1"), "value"), Some(6000.0));
    let d = deck("mn_r_tabs_tc").unwrap();
    let r = inst(&d.circuits[0], "r1");
    assert_eq!(num(r, "value"), Some(2000.0));
    // the model's coefficients as the device's mtc1/mtc2
    assert_eq!(num(r, "mtc1"), Some(0.01));
    assert_eq!(r.temp, Some(50.0));
    let d = deck("mn_r_tabs").unwrap();
    let r = inst(&d.circuits[0], "r1");
    // T_ABS alone: no DC effect, but the noise temperature (probe nz_tabs)
    assert_eq!(r.temp, Some(-273.15));
    assert_eq!(num(r, "mtc1"), None);
    let d = deck("mn_l_model").unwrap();
    assert!(has_key(&d, "lt:elem:L:model"));
}

/// Item 4: `.print` is `.save`.
#[test]
fn print_is_save() {
    let Some(d) = deck("pr_diff") else { return };
    let c = &d.circuits[0];
    assert_eq!(c.saves.len(), 2, "{:?}", c.saves);
    let d = deck("pr_none").unwrap();
    assert!(has_key(&d, "lt:print:empty"));
    let d = deck("pr_plot").unwrap();
    assert!(d.circuits[0].saves.is_empty());
}

/// Item 5: `$` comments.
#[test]
fn dollar_comments() {
    let Some(d) = deck("dl_inline_sp") else {
        return;
    };
    let c = &d.circuits[0];
    assert_eq!(num(inst(c, "r1"), "value"), Some(1000.0));
    let d = deck("dl_alone").unwrap();
    assert!(d.circuits[0].instances.iter().all(|i| i.name != "r2"));
    let d = deck("dl_g").unwrap();
    assert!(d.circuits[0].unknowns.iter().any(|u| u.name == "$g_x"));
    let d = deck("dl_inc").unwrap();
    assert!(d.circuits[0].instances.iter().all(|i| i.name != "x1.r9"));
}

/// Item 6: node groups.
#[test]
fn node_groups() {
    let Some(d) = deck("np_g") else { return };
    let c = &d.circuits[0];
    let g = inst(c, "g1");
    assert_eq!(g.kind, InstKind::Vccs);
    let names: Vec<&str> = g
        .terminals
        .iter()
        .map(|&u| c.unknowns[u as usize].name.as_str())
        .collect();
    assert_eq!(names, vec!["0", "o", "a", "b"]);
    let d = deck("np_poly_g").unwrap();
    assert_eq!(inst(&d.circuits[0], "g1").kind, InstKind::BehavioralI);
}

/// Library files: elements outside subcircuits of a `.lib` file are ignored.
#[test]
fn lib_files_contribute_definitions_only() {
    let Some(d) = deck("lb_lib_elem") else { return };
    assert!(d.circuits[0].instances.iter().all(|i| i.name != "r2"));
    let d = deck("lb_inc_elem").unwrap();
    assert!(d.circuits[0].instances.iter().any(|i| i.name == "r2"));
    let d = deck("lb_lib_tran").unwrap();
    assert!(matches!(d.circuits[0].analyses.as_slice(), [Analysis::Op]));
    let d = deck("lb_d_step").unwrap();
    assert_eq!(d.circuits.len(), 1);
    let d = deck("lb_i_step").unwrap();
    assert_eq!(d.circuits.len(), 2);
}
