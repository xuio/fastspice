//! Limit lines of the user in the emission tests of `fastspice emc` and in `fastspice emi`. All
//! limit numbers here are invented.

use fs_emi::limits::{self, Detector};
use fs_libm::{log10, sqrt};
use fs_spec::OutputTimeout as _;
use serde_json::Value as Json;
use std::process::Command;

mod emc_dir;
use emc_dir::{Dir, at, near, run};

/// 1 mA rms of 1 MHz into the network, and as much of 1.002 MHz.
const ONE: &str = "I1 vin 0 SINE(0 1.41421356m 1meg)\n";
const TWO: &str = "I1 vin 0 SINE(0 1.41421356m 1meg)\nI2 vin 0 SINE(0 1.41421356m 1.002meg)\n";

fn deck(sources: &str) -> String {
    format!("* t\nV1 vin 0 24\nR1 vin 0 1meg\n{sources}.tran 1.2m\n.end\n")
}

fn plan(limits: &str) -> String {
    format!(
        "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.dcin]\nwires = [\"vin\"]\n\
         outside = [\"V1\"]\n[test.e]\ntype = \"conducted-emission\"\nperiod = \"500u\"\n\
         limits = {limits}\n"
    )
}

/// The first row of a detector: reading and limit.
fn first(j: &Json, detector: &str) -> Option<(f64, f64)> {
    let l = j["tests"][0]["rows"].as_array().unwrap();
    let r = l.iter().find(|r| r["criterion"] == detector)?;
    Some((r["reading"].as_f64()?, r["limit"].as_f64()?))
}

/// 1 mA rms in the V-network at 1 MHz, dBuV.
fn level() -> f64 {
    let x = 2.0 * std::f64::consts::PI * 50.0;
    let z = 50.0 * sqrt(25.0 + x * x) / sqrt(55.0 * 55.0 + x * x);
    20.0 * log10(1e-3 * z / 1e-6)
}

/// Two equal lines in one bandwidth beat: with the filter tuned between them each is 0.297 dB low
/// (6.02 dB at 4.5 kHz, growing with the square), so the peak is 5.72 dB above one of them. Tuned
/// to one line, the average of the beat is that line alone or a little more, never 5 dB.
#[test]
fn the_peak_has_its_own_limits() {
    let all = r#"["unit dBuV", "with lisn", "peak 150k 30meg 98", "average 150k 30meg 98"]"#;
    let (code, j) = run("ownpeak", &deck(TWO), &plan(all));
    let (peak, limit) = first(&j, "peak").unwrap_or_else(|| panic!("{j}"));
    near(peak, level() + 5.72, 0.2, "peak");
    near(limit, 98.0, 1e-9, "limit");
    let (average, _) = first(&j, "average").unwrap();
    assert!(average < level() + 2.5, "{average}");
    assert!(first(&j, "quasi-peak").is_none(), "{j}");
    // only the peak is over its limit
    assert_eq!(code, 7, "{j}");
    let notes = j["tests"][0]["notes"].to_string();
    assert!(
        notes.contains("limits of the user for peak, average"),
        "{notes}"
    );
    // peak rows alone, with room
    let only = r#"["unit dBuV", "with lisn", "peak 150k 30meg 103"]"#;
    let (code, j) = run("ownonly", &deck(TWO), &plan(only));
    assert_eq!(code, 0, "{j}");
    assert!(
        first(&j, "average").is_none() && first(&j, "peak").is_some(),
        "{j}"
    );
}

/// The rows of a built-in table as the user's own: the same readings, limits and margins, bit for
/// bit.
#[test]
fn the_same_as_a_built_in_table() {
    let t = limits::find("cispr11b").unwrap();
    let mut file = String::from("unit dBuV\nwith lisn\n");
    for d in [Detector::QuasiPeak, Detector::Average] {
        for s in t.line(d) {
            file += &format!("{} {:?} {:?} {:?} {:?}\n", d.name(), s.f0, s.f1, s.l0, s.l1);
        }
    }
    let d = Dir::new("ownsame", &deck(TWO), &plan("\"mine.lim\""));
    std::fs::write(d.0.join("mine.lim"), file).unwrap();
    let (code, own) = d.json();
    let (other, built_in) = run("ownsame", &deck(TWO), &plan("\"cispr11b\""));
    assert_eq!(code, other);
    let rows = |j: &Json| j["tests"][0]["rows"].clone();
    assert!(!rows(&own).as_array().unwrap().is_empty());
    assert_eq!(rows(&own), rows(&built_in));
}

/// A step, a slope and a hole; what the receiver does not read is open.
#[test]
fn rows_holes_and_what_is_not_read() {
    let file = "# invented numbers\nunit dBuV\nwith lisn\nquasi-peak 500k 2meg 100 88\n\
                quasi-peak 2meg 5meg 80   # a step\naverage 10meg 2g 70\n";
    let d = Dir::new("ownrows", &deck(ONE), &plan("\"mine.lim\""));
    std::fs::write(d.0.join("mine.lim"), file).unwrap();
    let (code, j) = d.json();
    // straight over log f: half way from 500 kHz to 2 MHz is 1 MHz
    let l = j["tests"][0]["rows"].as_array().unwrap();
    let r = (l.iter())
        .find(|r| (r["limit"].as_f64()).is_some_and(|l| (l - 94.0).abs() < 0.01))
        .unwrap_or_else(|| panic!("{j}"));
    assert!(at(r, "frequency").starts_with("999.9"), "{r}");
    near(r["reading"].as_f64().unwrap(), level(), 0.2, "reading");
    let text = j.to_string();
    assert!(text.contains("none from 5 MHz to 10 MHz"), "{text}");
    assert!(
        text.contains("limits from 500 kHz to 2 GHz: the receiver reads from 9 kHz to 1 GHz"),
        "{text}"
    );
    assert_eq!(code, 8, "{text}");
    // another file is not the old run
    let (_, _, err) = d.emc("");
    assert!(!err.contains("journal"), "{err}");
    std::fs::write(d.0.join("mine.lim"), file.replace("80 ", "81 ")).unwrap();
    let (code, _, err) = d.emc("");
    assert!(code != 0 && err.contains("--restart"), "{code} {err}");
}

#[test]
fn what_is_missing_is_asked_for() {
    for (limits, want) in [
        (r#"["unit dBuV", "average 1meg 2meg 50"]"#, "with lisn"),
        (r#"["with lisn", "average 1meg 2meg 50"]"#, "unit dBuV"),
        (
            r#"["unit dBuV", "with lisn", "average 2meg 1meg 50"]"#,
            "row 3: the frequencies",
        ),
        (
            r#"["unit dBuV", "with lisn", "rms 1meg 2meg 50"]"#,
            "row 3: rms",
        ),
        (
            r#"["unit dBuV", "with lisn", "average 1meg 2meg"]"#,
            "row 3: average: need a row",
        ),
        (r#"["unit dBuV", "with lisn"]"#, "need a row"),
        (r#"["unit dBuV/m", "average 40meg 50meg 50"]"#, "distance 3"),
        (
            r#"["unit dBuV/m", "distance 3", "average 40meg 50meg 50"]"#,
            "not for this test",
        ),
        (
            r#"["unit dBuA", "with lisn", "average 1meg 2meg 50"]"#,
            "with is for dBuV",
        ),
        ("\"none.lim\"", "none.lim"),
    ] {
        let d = Dir::new("ownask", &deck(ONE), &plan(limits));
        let (code, out, err) = d.emc("--list");
        assert!(
            code == 2 && err.contains(want),
            "{limits}: {code} {out}{err}"
        );
    }
    // the work of these is with the quasi-peak and the average only
    let peak = r#"["unit dBuV", "with lisn", "peak 150k 30meg 103"]"#;
    let d = Dir::new("ownexp", &deck(ONE), &plan(peak));
    let (code, _, err) = d.emc("--explain dcin");
    assert!(code != 0 && err.contains("take the peak rows out"), "{err}");
}

#[test]
fn a_field_has_its_distance() {
    let plan = |d: &str| {
        format!(
            "deck = \"b.cir\"\n[test.f]\ntype = \"radiated-emission\"\ndistance = {d}\n\
             limits = [\"unit dBuV/m\", \"distance 5\", \"peak 30meg 200meg 44 40\"]\n\
             loops = [{{ part = \"L1\", area = 1e-4 }}]\nperiod = \"100n\"\n"
        )
    };
    let deck = "* t\nI1 0 a PULSE(0 1m 0 2n 2n 48n 100n)\nL1 a 0 10n\nR1 a 0 50\n.tran 20u\n.end\n";
    let (code, j) = run("ownfield", deck, &plan("5"));
    let (_, limit) = first(&j, "peak").unwrap_or_else(|| panic!("{code} {j}"));
    assert!((40.0..=44.0).contains(&limit), "{limit}");
    assert!(
        !j.to_string().contains("\"PASS\""),
        "an estimate has no verdict: {j}"
    );
    let (code, _, err) = Dir::new("ownfield", deck, &plan("3")).emc("--list");
    assert!(code == 2 && err.contains("for 5 m"), "{err}");
}

#[test]
fn one_trace_with_own_limits() {
    let d = Dir::new(
        "ownemi",
        "* t\nV1 a 0 SIN(0 10m 1Meg)\nR1 a 0 50\n.tran 0 1m 0 10n\n.end\n",
        "",
    );
    let file = |l: &str| std::fs::write(d.0.join("mine.lim"), l).unwrap();
    let go = |args: &str| {
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(args.split_whitespace())
            .current_dir(&d.0)
            .output_timeout()
            .unwrap();
        let s = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (o.status.code(), s(o.stdout), s(o.stderr))
    };
    assert_eq!(go("-b b.cir --no-ltspice-lib").0, Some(0));
    // 10 mV peak: 76.99 dBuV on every detector
    file("unit dBuV\naverage 150k 20meg 80\npeak 150k 20meg 76\n");
    let emi = "emi b.raw V(a) --period 1u --fail-on-limit --limits mine.lim";
    let (code, out, err) = go(&format!("{emi} --json"));
    let j: Json = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e} {out}{err}"));
    assert_eq!(
        (code, &j["verdict"]),
        (Some(7), &Json::from("FAIL")),
        "{out}"
    );
    let l = &j["runs"][0]["lines"][0];
    let p = &l["peak_rows"][0];
    near(p["peak"].as_f64().unwrap(), 76.99, 0.05, "peak");
    near(p["peak_margin"].as_f64().unwrap(), -0.99, 0.05, "margin");
    assert!(l["rows"][0]["qp_limit"].is_null(), "{l}");
    near(
        l["rows"][0]["avg_margin"].as_f64().unwrap(),
        3.01,
        0.05,
        "average",
    );
    let (_, out, _) = go(emi);
    assert!(
        out.contains("mine.lim, limits of the user") && !out.contains("inf"),
        "{out}"
    );
    assert!(
        out.contains(" PK ") && out.contains("pre-scan worst PK margin -0.9"),
        "{out}"
    );
    let (_, out, _) = go(&format!("{emi} --csv"));
    assert!(
        out.lines()
            .nth(1)
            .is_some_and(|l| l.ends_with("qp and avg")),
        "{out}"
    );
    assert!(
        out.lines().last().is_some_and(|l| l.ends_with("FAIL,peak")),
        "{out}"
    );
    file("unit dBuV\naverage 150k 20meg 80\npeak 150k 20meg 78\n");
    assert_eq!(go(emi).0, Some(0));
    // without an average limit the peak counts all the same
    file("unit dBuV\nquasi-peak 150k 20meg 80\npeak 150k 20meg 78\n");
    assert!(go(emi).1.contains("the verdict is QP and peak only"));
    file("unit dBuV\npeak 150k 20meg 78\n");
    assert!(go(emi).1.contains("the verdict is peak only"));
    file("unit dBuA\naverage 150k 20meg 80\n");
    assert!(go(emi).2.contains("they are in dBuA, and no trace is"));
}
