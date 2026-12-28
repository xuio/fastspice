//! `fastspice ibis list` and `ibis check` end to end on files written by `fs_ibis::selfmade`
//! (invented circuits): contents, the replay report, findings with line and size, JSON, `--model`,
//! and every exit code.

mod common;
use fs_ibis::selfmade::{Contents, OdtForm, Toy, component, header, model};
use fs_spec::OutputTimeout as _;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn fastspice(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn json(args: &[&str]) -> Value {
    let (c, out, e) = fastspice(args);
    assert_eq!(c, 0, "{e}");
    serde_json::from_str(&out).unwrap()
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fs-e2e-ibis-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write(dir: &Path, name: &str, text: &str) -> String {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p.to_str().unwrap().to_string()
}

/// Two drivers and a termination in a submodel.
fn good() -> String {
    let odt = Contents {
        odt: Some((OdtForm::Submodel, 48.0)),
        ..Contents::default()
    };
    [
        header("good.ibs"),
        component("CHIP", &["DQ", "OD"]),
        model("DQ", &Toy::cmos(), &odt),
        model(
            "OD",
            &Toy::open_drain(),
            &Contents {
                length: 5e-9,
                ..Contents::default()
            },
        ),
        // the termination itself is written with its model
        "[End]\n".into(),
    ]
    .concat()
}

#[test]
fn contents_and_replay_of_a_consistent_file() {
    let d = dir("good");
    let f = write(&d, "good.ibs", &good());
    let (c, out, e) = fastspice(&["ibis", "list", &f]);
    assert_eq!((c, e.as_str()), (0, ""), "{out}");
    for s in ["component CHIP", "models", "submodel DQ_odt", "4 waveforms"] {
        assert!(out.contains(s), "{s}: {out}");
    }
    let j = json(&["ibis", "list", &f, "--json"]);
    assert_eq!(j["format"], "fastspice-ibis-1");
    assert_eq!(j["models"].as_array().unwrap().len(), 2);
    assert_eq!(j["models"][0]["submodels"][0], "DQ_odt");

    let (c, out, e) = fastspice(&["ibis", "check", &f, "--fail"]);
    assert_eq!((c, e.as_str()), (0, ""), "{out}");
    assert!(out.contains("2 models checked in 3 corners, 0 unusable"));
    assert!(out.contains("0 errors, 0 warnings"), "{out}");
    // which submodel holds the termination and when it acts
    let odt = out.lines().find(|l| l.contains("DQ_odt")).expect("ODT");
    assert!(odt.contains("does not drive"), "{odt}");

    let j = json(&["ibis", "check", &f, "--json"]);
    let ex = j["extractions"].as_array().unwrap();
    assert_eq!(ex.len(), 6, "2 models x 3 corners");
    for x in ex {
        let w = x["waveforms"].as_array().unwrap();
        assert_eq!(w.len(), 4);
        for w in w.iter().filter(|w| w["used"] == true) {
            assert!(w["error"].as_f64().unwrap() < 2e-3, "{x}");
        }
    }
    // one model: its waveforms line by line
    let (c, out, _) = fastspice(&["ibis", "check", &f, "--model", "OD"]);
    assert_eq!(c, 0);
    assert!(out.contains("1 model checked"), "{out}");
    assert_eq!(out.matches(" waveform in line ").count(), 12, "{out}");
    std::fs::remove_dir_all(&d).ok();
}

#[test]
fn contradictions_are_found_and_counted() {
    let d = dir("bad");
    let good = good();
    // the fixture of one waveform is wrong: the I/V tables settle elsewhere
    let n = good.find("V_fixture = 0").expect("fixture to ground");
    let bad = format!("{}V_fixture = 0.6{}", &good[..n], &good[n + 13..]);
    let f = write(&d, "levels.ibs", &bad);
    let j = json(&["ibis", "check", &f, "--json"]);
    let hit = j["findings"].as_array().unwrap();
    let hit: Vec<_> = hit.iter().filter(|q| q["code"] == "dc-levels").collect();
    assert!(!hit.is_empty(), "{j}");
    // within the waveform that was changed
    let line = bad[..n].lines().count() as i64;
    assert!((hit[0]["line"].as_i64().unwrap() - line).abs() <= 3, "{j}");

    // an unreadable number: an error of the model, not of the file
    let n = good.find("C_comp ").unwrap();
    let bad = format!("{}C_comp x1p{}", &good[..n], &good[n + 7..]);
    let f = write(&d, "number.ibs", &bad);
    let (c, out, _) = fastspice(&["ibis", "check", &f]);
    assert_eq!(c, 0, "{out}");
    assert!(out.contains("1 unusable"), "{out}");
    let (c, out, _) = fastspice(&["ibis", "check", &f, "--fail"]);
    assert_eq!(c, 9, "{out}");
    std::fs::remove_dir_all(&d).ok();
}

#[test]
fn exit_codes_of_wrong_calls_and_files() {
    let d = dir("codes");
    let f = write(&d, "good.ibs", &good());
    let text = write(&d, "text.ibs", "no keyword here\n");
    let gone = d.join("gone.ibs");
    let gone = gone.to_str().unwrap();
    for (args, code, what) in [
        (&["ibis"][..], 0, ""),
        (&["ibis", "--help"], 0, ""),
        (&["ibis", "show", &f], 2, "unknown action 'show'"),
        (&["ibis", "check"], 2, "needs a file"),
        (&["ibis", "check", &f, "--modle", "DQ"], 2, "--modle"),
        (&["ibis", "check", &f, "--model"], 2, "--model needs"),
        (&["ibis", "check", &f, "--model", "DX"], 2, "DQ"),
        (&["ibis", "list", &f, "--fail"], 2, "--fail"),
        (&["ibis", "list", &text], 3, "error: "),
        (&["ibis", "check", gone], 4, "error: "),
    ] {
        let (c, _, e) = fastspice(args);
        assert_eq!(c, code, "{args:?}: {e}");
        assert!(e.contains(what), "{args:?}: {e}");
    }
    std::fs::remove_dir_all(&d).ok();
}

/// `ibis edges`: the functions a run uses, exact at both ends.
#[test]
fn switching_functions() {
    let d = dir("edges");
    let f = write(&d, "good.ibs", &good());
    let j = json(&[
        "ibis", "edges", &f, "--model", "DQ", "--corner", "min", "--json",
    ]);
    assert_eq!((&j["kind"], &j["corner"]), (&"edges".into(), &"min".into()));
    for (edge, ku) in [("rising", [0.0, 1.0]), ("falling", [1.0, 0.0])] {
        let at = |k: &str| {
            let v = j[edge][k].as_array().unwrap();
            [v[0].as_f64().unwrap(), v[v.len() - 1].as_f64().unwrap()]
        };
        assert_eq!(at("ku"), ku);
        assert_eq!(at("kd"), [ku[1], ku[0]]);
        assert_eq!(at("t")[0], 0.0);
    }
    let (c, out, e) = fastspice(&["ibis", "edges", &f, "--model", "OD"]);
    assert_eq!((c, e.as_str()), (0, ""));
    assert_eq!(
        out.matches("edge (one waveform, one-sided driver)").count(),
        2,
        "{out}"
    );
    for (args, code) in [
        (&["ibis", "edges", &f][..], 2),
        (&["ibis", "edges", &f, "--model", "XX"][..], 2),
        (
            &["ibis", "edges", &f, "--model", "DQ", "--corner", "slow"][..],
            2,
        ),
        (&["ibis", "list", &f, "--corner", "min"][..], 2),
    ] {
        assert_eq!(fastspice(args).0, code, "{args:?}");
    }
}

/// Buses of `[Pin Mapping]` in the list, and the supply current next to the switching functions.
#[test]
fn supply_buses_and_supply_current() {
    let d = dir("buses");
    let o = Contents {
        composite: true,
        ..Contents::default()
    };
    let map =
        "[Pin Mapping] pulldown_ref pullup_ref\n1 VSSQ VDDQ\n2 VSSQ VDDQ\nV1 NC VDDQ\nG1 VSSQ NC\n";
    let s = [
        header("b.ibs"),
        component("CHIP", &["DQ", "DQ"]),
        map.into(),
        model("DQ", &Toy::cmos().with_predriver(), &o),
        "[End]\n".into(),
    ]
    .concat();
    let f = write(&d, "b.ibs", &s);
    let (c, out, _) = fastspice(&["ibis", "list", &f]);
    assert_eq!(c, 0);
    assert!(out.contains("  supply bus VDDQ: 1 2 V1\n"), "{out}");
    assert!(out.contains("  ground bus VSSQ: 1 2 G1\n"), "{out}");
    let j = json(&["ibis", "list", &f, "--json"]);
    let b = &j["components"][0]["supply_buses"];
    assert_eq!(
        (&b[0]["name"], &b[1]["side"]),
        (&"VDDQ".into(), &"ground".into())
    );
    let j = json(&["ibis", "edges", &f, "--model", "DQ", "--json"]);
    let i = j["rising"]["supply_i"].as_array().unwrap();
    assert!((i[0].as_f64().unwrap() - 1e-3).abs() < 1e-5, "{}", i[0]);
    let (_, out, _) = fastspice(&["ibis", "edges", &f, "--model", "DQ"]);
    assert_eq!(out.matches("pre-driver current").count(), 2);
    std::fs::remove_dir_all(&d).ok();
}
