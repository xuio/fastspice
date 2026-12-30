//! `fastspice tol` and `fastspice opt` over `.meas hb` results (docs/USER-GUIDE.md 4.8): known
//! answers, and the WARNING of a single run in the report.

mod common;
use fs_libm::log10;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::process::Command;

struct Done {
    code: i32,
    out: String,
    err: String,
    journal: String,
}

/// `fastspice KIND a.toml ARGS` with these two files.
fn study(kind: &str, deck: &str, toml: &str, args: &str) -> Done {
    let d = TempDir::new("hbstudy");
    std::fs::write(d.path().join("a.cir"), deck).unwrap();
    std::fs::write(d.path().join("a.toml"), format!("deck = \"a.cir\"\n{toml}")).unwrap();
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(d.path())
        .args([kind, "a.toml"])
        .args(args.split_whitespace())
        .output_timeout()
        .expect("spawn fastspice");
    let journal = std::fs::read_to_string(d.path().join("a.runs.jsonl")).unwrap_or_default();
    Done {
        code: o.status.code().unwrap_or(-1),
        out: String::from_utf8_lossy(&o.stdout).into_owned(),
        err: String::from_utf8_lossy(&o.stderr).into_owned(),
        journal,
    }
}

impl Done {
    /// The values of the `.meas` `name` in all runs and `.step` points of the journal.
    fn all(&self, name: &str) -> Vec<f64> {
        let mut out = vec![];
        for l in self.journal.lines().skip(1) {
            let run: serde_json::Value = serde_json::from_str(l).unwrap();
            let points = run["points"].as_array().unwrap().iter();
            for v in points.flat_map(|p| p["values"].as_array().unwrap()) {
                out.extend(v[1].as_f64().filter(|_| v[0] == name));
            }
        }
        assert!(!out.is_empty(), "no {name}: {}", self.journal);
        out
    }
    fn says(&self, text: &str) {
        assert!(self.out.contains(text), "{text}: {}{}", self.out, self.err);
    }
}

fn range(v: &[f64]) -> (f64, f64) {
    (v.iter()).fold((f64::MAX, f64::MIN), |r, x| {
        (fs_spec::fmin(r.0, *x), fs_spec::fmax(r.1, *x))
    })
}

fn near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} {b}");
}

/// Square law: rectified DC `k a^2 / 2`; a cubic: intercept `4/3 |a1/a3|`.
const POLY: &str = "* t\n.param k=2\n.param c=0.4\nV1 in 0 TONE(100Meg v={a}) TONE(101Meg v={a})\n\
    R1 in 0 50\nB1 sq 0 V=1+k*V(in)**2\nB2 out 0 V=10*V(in)-c*V(in)**3\n\
    .step param a list 0.01 0.02\n.hb 100Meg 101Meg order=5 maxorder=7\n\
    .meas hb dc FIND V(sq) AT=0\n.meas hb i3 IP3 V(out) AT=100Meg,101Meg Z=50 IN=V(in)\n\
    .meas hb g GAIN V(out) AT=100Meg IN=V(in)\n.end\n";

#[test]
fn worst_case_of_hb_measures() {
    let toml = "[tolerance]\nk = \"10%\"\nc = \"20%\"\n[goal]\ndc = { max = 1.00085 }\n\
        i3 = { min = 24 }\ng = { min = 19.9 }\n";
    let t = study("tol", POLY, toml, "--only worst --starts 1");
    // dc = 1 + k a^2 (two tones): 1.0008 at a = 0.02, 1.00088 with 1.1 k
    assert_eq!(t.code, 7, "{}{}", t.out, t.err);
    let (lo, hi) = range(&t.all("dc"));
    near(lo, 1.0 + 1.8e-4, 1e-9);
    near(hi, 1.0 + 8.8e-4, 1e-9);
    let ip = |c: f64| 10.0 * log10(4.0 / 3.0 * 10.0 / c / 100.0 / 1e-3);
    let (lo, hi) = range(&t.all("i3"));
    near(lo, ip(0.48), 3e-3);
    near(hi, ip(0.32), 3e-3);
    // a mean value is a voltage and no level in dB
    t.says("1.0008");
    assert!(!t.out.contains("have a WARNING"), "{}", t.out);
    let four = study("tol", POLY, toml, "--only worst --starts 1 --jobs 4");
    assert_eq!((&t.out, &t.journal), (&four.out, &four.journal));
}

/// The compression point is one value of a whole sweep inside each run.
#[test]
fn compression_point_in_a_study() {
    let deck = "* t\n.param k=1\nV1 in 0 TONE(1Meg dbm={p} z=50)\nB1 out 0 V=tanh(k*V(in))\n\
        .step param p -30 15 1\n.hb 1Meg order=31\n\
        .meas hb p1 P1DB V(out) AT=1Meg Z=50 IN=V(in)\n.end\n";
    let toml = "[tolerance]\nk = \"10%\"\n[goal]\np1 = { min = 6 }\n";
    let t = study("tol", deck, toml, "--only budget");
    assert_eq!(t.code, 0, "{}{}", t.out, t.err);
    let (lo, hi) = range(&t.all("p1"));
    near(hi - lo, 20.0 * log10(1.1 / 0.9), 0.02);
}

#[test]
fn a_warning_of_a_run_is_in_the_report() {
    let deck = "* t\nV1 a 0 TONE(1Meg v=2)\nR1 a b 50\nD1 b 0 DX\nR2 b 0 10k\n\
        .model DX D(IS=1p N=1)\n.hb 1Meg order=3\n.meas hb dc FIND V(b) AT=0\n.end\n";
    let t = study(
        "tol",
        deck,
        "[tolerance]\nR1 = \"5%\"\n[goal]\ndc = { max = 0 }\n",
        "--only budget",
    );
    assert_eq!(t.code, 0, "{}{}", t.out, t.err);
    t.says("runs have a WARNING, first run 0: .hb: too few harmonics (order=3)");
    let o = study(
        "opt",
        deck,
        "[param]\nR1 = { values = [47, 100] }\n[goal]\ndc = \"maximize\"\n",
        "",
    );
    assert_eq!(o.code, 0, "{}{}", o.out, o.err);
    o.says("WARNING: the best design: .hb: too few harmonics (order=3)");
    o.says("WARNING: 2 of 2 runs have a WARNING, first run 0: .hb: too few harmonics");
    // a run without a solution is a run without a value, with its reason
    let deck = "* t\n.param a=0.1\nV1 in 0 TONE(1Meg v={a})\n\
        B1 out 0 I=V(out)*V(out)-V(out)+V(in)\n.hb 1Meg order=31\n\
        .meas hb d DBM V(out) AT=1Meg Z=50\n.end\n";
    let toml = "[param]\na = { values = [0.1, 0.4] }\n[goal]\nd = \"maximize\"\n";
    let o = study("opt", deck, toml, "--json");
    assert_eq!(o.code, 0, "{}{}", o.out, o.err);
    o.says("no solution found");
}

/// The power into a load is largest at 50 ohm; of the E24 values that is 51.
#[test]
fn matched_load() {
    let deck = "* t\nV1 in 0 TONE(100Meg dbm=0) Rser=50\nRL in 0 10\n.hb 100Meg order=3\n\
        .meas hb p DBM P(RL) AT=100Meg\n.meas hb d THD V(in) AT=100Meg\n.end\n";
    let toml = "[param]\nRL = { min = 10, max = 500, series = \"E24\" }\n\
        [goal]\np = \"maximize\"\nd = { max = 1m }\n"
        .replace("1m }", "\"1m\" }");
    let o = study("opt", deck, &toml, "--json");
    assert_eq!(o.code, 0, "{}{}", o.out, o.err);
    let best = o.out.split("\"value\":").nth(1).unwrap();
    assert!(best.starts_with("51"), "{}", o.out);
    let two = study("opt", deck, &toml, "--json --jobs 3");
    assert_eq!(o.journal, two.journal);
}

/// The examples of the guide.
#[test]
fn examples_of_the_guide() {
    let from = common::root().join("docs/examples/hb");
    let read = |n: &str| std::fs::read_to_string(from.join(n)).unwrap();
    let deck = read("amp_ip3.cir");
    let body = |n: &str| read(n).replace("deck = \"amp_ip3.cir\"", "");
    let t = study("tol", &deck, &body("amp_tol.toml"), "--starts 1 --runs 60");
    // a limit is missed
    assert_eq!(t.code, 7, "{}{}", t.out, t.err);
    t.says("oip3, at least 14 at pin=-30: nominal 16.007");
    t.says("q1(bf) +-40 %                     -2.4967      +1.2851   44.6 %");
    t.says("worst found, smallest: 9.7213");
    t.says("worst found, smallest: 13.805");
    let o = study("opt", &deck, &body("amp_opt.toml"), "");
    assert_eq!(o.code, 0, "{}{}", o.out, o.err);
    for text in [
        "RE  27 ",
        "RC  470 ",
        "oip3  19.28 ",
        "icc   0.007775 ",
        "gain  22.53 ",
    ] {
        o.says(text);
    }
    assert!(!o.out.contains("WARNING"), "{}", o.out);
}
