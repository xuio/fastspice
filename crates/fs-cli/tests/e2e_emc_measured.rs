//! `[measured.NAME]` and `--measured`: a trace made from the levels of the simulation, with another
//! clock, noise and one line that is higher, against real runs.

use fs_libm::{exp, log10, pow};
use serde_json::Value as Json;

#[allow(dead_code)] // the numbers of emission tests
mod emc_dir;
use emc_dir::{Dir, near};

/// As in `e2e_emc_explain.rs`: 66.52 dBuV at 1 MHz on the return, by hand.
const TWO: &str = "* two sources
V1 vin 0 24
Cin vin 0 100n
Rin vin 0 10k
Va a 0 PULSE(0 10 0 20n 20n 480n 1u)
Ra a 0 1k
Ib vin 0 PULSE(0 5m 0.13u 20n 20n 280n 1u)
.tran 0 20u
.end
";

fn plan(period: &str) -> String {
    format!(
        "deck = \"b.cir\"\nsettle = \"100u\"\n[board]\nplane = {{ C = \"100p\" }}\nstrays = {{ a = \
         \"1p\" }}\n[port.dcin]\nwires = [\"vin\"]\noutside = [\"V1\"]\n[test.t]\ntype = \
         \"conducted-emission\"\nlimits = \"cispr32b\"\nperiod = \"{period}\"\n"
    )
}

fn json(d: &Dir, args: &str) -> (i32, Json) {
    let (code, out, err) = d.emc(&format!("{args} --json"));
    let j = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
    (code, j)
}

fn put(d: &Dir, name: &str, text: &str) {
    std::fs::write(d.0.join(name), text).unwrap();
}

/// (frequency, measured, simulated, noise) of every level.
fn levels(j: &Json) -> Vec<(f64, f64, f64, bool)> {
    let l = j["measured"][0]["levels"].as_array().unwrap();
    let n = |p: &Json, k: &str| p[k].as_f64().unwrap();
    (l.iter())
        .map(|p| {
            (
                n(p, "frequency"),
                n(p, "measured"),
                n(p, "simulated"),
                p["noise"] == true,
            )
        })
        .collect()
}

fn said(j: &Json, what: &str) {
    assert!(j["measured"][0]["said"].to_string().contains(what), "{j}");
}

/// A trace of a receiver: `lines` (Hz, dBuV) in 9 kHz over noise at `floor`.
fn trace(lines: &[(f64, f64)], floor: f64) -> String {
    let mut s = String::from(
        "Type;OWN 1;\nx-Unit;Hz;\ny-Unit;dBuV;\nDetector;QUASI PEAK;\nTransducer;NET;\nRBW;9000;Hz\n\
         Values;7463;\n",
    );
    for i in 0..7463 {
        let f = 150e3 + 4e3 * f64::from(i);
        let line = |l: &(f64, f64)| {
            let d = (f - l.0) / 9e3;
            pow(10.0, l.1 / 10.0) * exp(-2.77 * d * d)
        };
        let ripple = f64::from(i * 7919 % 13) / 6.0 - 1.0;
        let p = pow(10.0, (floor + ripple) / 10.0) + lines.iter().map(line).sum::<f64>();
        s += &format!("{f:.6};{:.6};\n", 10.0 * log10(p));
    }
    s
}

#[test]
fn a_trace_line_by_line() {
    let d = Dir::new("lab", TWO, &plan("1u"));
    let (plain, base) = json(&d, "");
    assert!(base.get("measured").is_none());
    // a list of peaks at every line gives the simulated levels
    let all: String = (1..30).map(|k| format!("{k},50\n")).collect();
    put(
        &d,
        "peaks.csv",
        &format!("Frequency (MHz),Quasi Peak (dBuV)\n{all}"),
    );
    let (code, j) = json(&d, "--measured peaks.csv");
    let sim = levels(&j);
    assert_eq!((code, sim.len(), &j["tests"]), (plain, 29, &base["tests"]));
    near(sim[0].2, 66.52, 0.15, "1 MHz");

    // the clock 1.2 % faster, line 5 7 dB higher, noise at 30 dBuV
    let up = |k: usize| if k == 4 { 7.0 } else { 0.0 };
    let lines: Vec<(f64, f64)> = (sim.iter().enumerate())
        .map(|(k, l)| (l.0 * 1.012, l.2 + up(k)))
        .collect();
    put(&d, "scan.csv", &trace(&lines, 30.0));
    // the table in the plan does not change the runs: they come from the journal
    let table = "\n[measured.bench]\nfile = \"scan.csv\"\ntest = \"t\"\n";
    put(&d, "a.toml", &format!("{}{table}", plan("1u")));
    let (code, j) = json(&d, "");
    assert_eq!((code, &j["tests"]), (plain, &base["tests"]));
    said(&j, "(+1.2");
    let got = levels(&j);
    for (k, l) in got.iter().enumerate() {
        // the noise is at 30 dBuV
        assert_eq!(l.3, sim[k].2 < 34.0, "{l:?}");
        let far = if l.3 { up(k) } else { l.1 - l.2 };
        near(far, up(k), 1.2, "difference");
    }
    let (_, text, err) = d.emc("--html p.html");
    let first = text.split("difference  limit\n").nth(1);
    assert!(
        first.is_some_and(|l| l.starts_with("5 MHz (line 5)")),
        "{text}{err}"
    );
    assert!(text.contains("from the journal"), "{text}");
    let page = std::fs::read_to_string(d.0.join("p.html")).unwrap();
    assert!(page.contains("<h2>Measurement bench") && page.contains("Dotted: measured"));
    // every single line goes down to the bottom on both sides
    let own = page.split("<h2>Measurement").nth(1).unwrap();
    let own = own.split("class=\"own\"").nth(1).unwrap();
    let own = own.split("/>").next().unwrap();
    assert!(own.matches(",236.0 ").count() >= 2 * sim.len(), "{own}");

    // a logarithmic sweep has steps of 500 kHz at the end: no single lines
    let log: String = (0..300)
        .map(|i| format!("{};50\n", 150e3 * pow(200.0, f64::from(i) / 300.0)))
        .collect();
    put(&d, "scan.csv", &format!("Hz;Peak dBuV\n{log}"));
    said(&json(&d, "").1, "third-octave");

    // 10 dB less everywhere: said, not corrected
    let less: Vec<(f64, f64)> = sim.iter().map(|l| (l.0, l.2 - 10.0)).collect();
    put(&d, "scan.csv", &trace(&less, 10.0));
    let (_, j) = json(&d, "");
    said(&j, "factor of the network");
    // nothing but noise: no comparison, the verdict is there
    put(&d, "scan.csv", &trace(&[], 30.0));
    let (code, j) = json(&d, "");
    let why = j["measured"][0]["no_comparison"].to_string();
    assert!(code == plain && why.contains("clock = "), "{why}");
}

/// 25 kHz: the bandwidth takes in more than one line, so the highest of each third-octave counts.
#[test]
fn third_octaves() {
    let d = Dir::new("lab", TWO, &plan("40u"));
    put(
        &d,
        "scan.csv",
        &trace(&[(1.01e6, 60.0), (3.03e6, 50.0)], 20.0),
    );
    let (_, j) = json(&d, "--measured scan.csv");
    let l = levels(&j);
    said(&j, "third-octave");
    let one = l.iter().find(|l| (l.0 - 1e6).abs() < 5e3).unwrap();
    near(one.1, 60.0, 0.3, "measured");
    near(one.2, 66.52, 0.3, "simulated");
}

/// What is wrong or missing is said before anything runs.
#[test]
fn asked_before_the_runs() {
    let d = Dir::new("lab", TWO, &plan("1u"));
    let rows = "1000000;50\n2000000;50\n3000000;50\n";
    for (file, table, want) in [
        (format!("Hz;Peak dBuA\n{rows}"), "", "has dBuA"),
        ("%PDF-1.7".into(), "", "PDF"),
        (
            format!("Hz;Peak dBuV\n{rows}"),
            "test = \"x\"",
            "there are 0",
        ),
        (String::new(), "detector = \"rms\"", "quasi-peak"),
        (String::new(), "colour = 1", "colour"),
        (rows.into(), "", "unit = "),
    ] {
        put(&d, "s.csv", &file);
        let t = format!("{}[measured.a]\nfile = \"s.csv\"\n{table}\n", plan("1u"));
        put(&d, "a.toml", &t);
        let (code, _, err) = d.emc("");
        assert!(code == 2 && err.contains(want), "{want}: {code} {err}");
        assert!(!d.0.join("a.runs.jsonl").exists());
    }
    // the page must not go over it
    let (code, _, err) = d.emc("--html s.csv");
    assert!(code == 2 && err.contains("the measurement"), "{err}");
}
