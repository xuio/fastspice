//! `fastspice analyze eye` end to end on a 1 Gbit/s differential link (`eye/link.net`: PRBS-7,
//! matched lines, RC receiver, `.step` over the capacitance): the levels of the matched line, the
//! opening of the one-pole channel, difference signals, clock trigger, mask verdicts and exit
//! codes, `--bin` against the inline grid, and the usage / I/O errors.

mod common;
use fs_spec::OutputTimeout as _;
use serde_json::Value;
use std::path::Path;
use std::process::Command;

const DECK: &str = include_str!("eye/link.net");
const MASK: &str = include_str!("eye/example.mask");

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

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("no number: {v}"))
}

fn write(dir: &Path, name: &str, text: &str) -> String {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p.to_str().unwrap().to_string()
}

#[test]
fn eye_of_a_differential_link() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-eye-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = write(&dir, "link.net", DECK);
    let mask = write(&dir, "rx.mask", MASK);
    let raw = dir.join("link.raw");
    let r = raw.to_str().unwrap();
    // the deck as the source: simulated first
    let base = ["--freq", "1g", "--from", "4n"];
    let args = |s: &[&'static str]| -> Vec<&str> {
        [&["analyze", "eye", r, "V(op)-V(on)"][..], &base[..], s].concat()
    };
    let (c, out, e) = fastspice(&[
        "analyze",
        "eye",
        &deck,
        "V(op)-V(on)",
        "--freq",
        "1g",
        "--from",
        "4n",
        "--no-ltspice-lib",
    ]);
    assert_eq!(c, 0, "{e}");
    assert_eq!(out.matches(".step cl=").count(), 2, "{out}");
    assert!(out.contains("eye_height(V(op)-V(on))="), "{out}");

    let j = json(&args(&["--json", "--bins", "50,40"]));
    assert_eq!(j["kind"], "eye");
    assert_eq!(j["summary"]["all_open"], true);
    let runs = j["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2);
    for (run, cl) in runs.iter().zip([2e-12, 5e-12]) {
        let s = &run["signals"][0];
        assert_eq!((&s["status"], &s["unit"]), (&"ok".into(), &"V".into()));
        // one pole behind the matched line: tau = (50 || 50 + 100) CL, levels -+0.5 V
        let tau = 125.0 * cl;
        // worst case 1 - 2 exp(-s / tau) of the 1 V swing, s = 0.5 UI after the mean crossing;
        // the 0.1 ns source edge delays the exponential by its half length to second order
        let t = f(&s["crossing"]["time"]) - 1.3e-9;
        let since = 0.5e-9 + (t - (t / 1e-9).floor() * 1e-9);
        let want = 1.0 - 2.0 * fs_libm::exp(-since / tau);
        let got = f(&s["opening"]["height"]);
        assert!((got - want).abs() < 0.02, "CL {cl:e}: {got} vs {want}");
        assert!(f(&s["level1"]) > 0.3 && f(&s["level1"]) < 0.501);
        assert!((f(&s["level1"]) + f(&s["level0"])).abs() < 0.03);
        assert!((f(&s["crossing"]["level"])).abs() < 0.02);
        assert_eq!(s["grid"]["density"].as_array().unwrap().len(), 50);
    }
    let h = |k: usize| f(&runs[k]["signals"][0]["height"]);
    assert!(h(0) > h(1), "more capacitance, less eye");

    // V(a,b) is the same signal; one side alone has half of it
    let k = json(&[
        "analyze",
        "eye",
        r,
        "V(op,on)",
        "V(op)",
        "--freq",
        "1g",
        "--from",
        "4n",
        "--json",
        "--no-grid",
        "--steps",
        "1",
    ]);
    let s = &k["runs"][0]["signals"];
    assert_eq!(s[0]["height"], runs[0]["signals"][0]["height"]);
    assert!(s[0]["grid"].is_null());
    assert!((f(&s[1]["amplitude"]) - 0.5 * f(&s[0]["amplitude"])).abs() < 1e-3);

    // the clock gives the same eye as the known rate; the measured rate too, with a notice
    let k = json(&[
        "analyze",
        "eye",
        r,
        "V(op)-V(on)",
        "--clock",
        "V(ck)",
        "--from",
        "4n",
        "--json",
        "--no-grid",
        "--steps",
        "1",
    ]);
    let s = &k["runs"][0]["signals"][0];
    assert!((f(&s["ui"]) - 1e-9).abs() < 1e-14);
    assert!((f(&s["height"]) - h(0)).abs() < 1e-3);
    assert_eq!(s["clock"]["name"], "V(ck)");
    let (c, out, e) = fastspice(&["analyze", "eye", r, "V(op)", "--from", "4n", "--json"]);
    assert_eq!(c, 0, "{e}");
    assert!(e.contains("unit interval measured from the edges"), "{e}");
    let k: Value = serde_json::from_str(&out).unwrap();
    assert!((f(&k["runs"][0]["signals"][0]["ui"]) - 1e-9).abs() < 2e-12);

    // --bin: the same grid as f32
    let bin = dir.join("eye.f32");
    let b = bin.to_str().unwrap();
    let mut a = args(&["--json", "--bins", "50,40", "--bin"]);
    a.push(b);
    let jb = json(&a);
    let bytes = std::fs::read(&bin).unwrap();
    assert_eq!(bytes.len(), 2 * 50 * 40 * 4);
    let g = &jb["runs"][1]["signals"][0]["grid"];
    assert!(g["density"].is_null());
    let off = g["offset"].as_u64().unwrap() as usize;
    assert_eq!(off, 50 * 40);
    let inline = &runs[1]["signals"][0]["grid"]["density"];
    for (t, l) in [(0, 3), (25, 20), (25, 35), (49, 5)] {
        let i = 4 * (off + t * 40 + l);
        let v = f32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
        assert_eq!(v, f(&inline[t][l]) as f32);
    }

    // mask: passes as drawn, hits just above the reported margin; --fail exits 9
    let with = |s: &[&'static str]| -> Vec<&str> {
        let mut a = args(s);
        a.extend(["--mask", &mask]);
        a
    };
    let j = json(&with(&["--json", "--no-grid"]));
    let m = |k: usize| &j["runs"][k]["signals"][0]["mask"];
    assert_eq!(m(0)["pass"], true, "{}", m(0));
    let margin = f(&m(0)["max_margin_percent"]);
    assert!(margin > 0.0);
    let (c, _, _) = fastspice(&with(&["--steps", "1", "--fail"]));
    assert_eq!(c, 0);
    // just inside / outside the reported margin
    for (d, code) in [(-0.01, 0), (0.01, 9)] {
        let p = format!("{}", margin + d);
        let mut a = with(&["--steps", "1", "--fail"]);
        a.extend(["--margin", &p]);
        let (c, out, _) = fastspice(&a);
        assert_eq!(c, code, "margin {p}: {out}");
    }
    let mut a = with(&["--fail"]);
    a.extend(["--margin", "150"]);
    let (c, out, _) = fastspice(&a);
    assert_eq!(c, 9);
    assert!(out.contains("mask(V(op)-V(on))=FAIL: "), "{out}");
    assert!(out.contains(", first at t="), "{out}");

    // errors: unknown trace, bad mask, missing mask, size guard, missing raw
    let bad = write(&dir, "bad.mask", "polygon 0,0 1,1\n");
    for (a, code, want) in [
        (
            vec!["analyze", "eye", r, "V(op)-V(nope)"],
            2,
            "no trace V(op)-V(nope)",
        ),
        (
            vec!["analyze", "eye", r, "V(op)", "--mask", &bad],
            2,
            "line 1: ",
        ),
        (
            vec!["analyze", "eye", r, "V(op)", "--mask", "/nonexistent"],
            4,
            "mask",
        ),
        (
            vec!["analyze", "eye", r, "V(op)", "--json", "--max-cells", "10"],
            2,
            "--max-cells 10",
        ),
        (
            vec!["analyze", "eye", "/nonexistent.raw", "V(op)"],
            4,
            "nonexistent",
        ),
        // 0.7 Gbit/s is not the rate of the signal: no eye, exit 9 with --fail
        (
            vec!["analyze", "eye", r, "V(op)", "--freq", "0.7g", "--fail"],
            9,
            "no common phase",
        ),
    ] {
        let (c, _, e) = fastspice(&a);
        assert_eq!(c, code, "{a:?}: {e}");
        assert!(e.contains(want), "{a:?}: {e}");
    }
    let (c, out, _) = fastspice(&["analyze", "eye", "--help"]);
    assert!(c == 0 && out.contains("--rise-levels"), "{out}");
    std::fs::remove_dir_all(&dir).ok();
}

/// The user's equaliser on the same link, a channel with one pole of tau = 125 ohm x CL and a
/// swing of 1 V: a CTLE whose zero is that pole removes it; a DFE with the first two post-cursors of
/// the pole leaves the main cursor less the rest of the tail.
#[test]
fn eye_behind_the_users_equaliser() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-eyeq-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = write(&dir, "link.net", DECK);
    let (c, _, e) = fastspice(&["-b", &deck, "--no-ltspice-lib"]);
    assert_eq!(c, 0, "{e}");
    let raw = dir.join("link.raw");
    let r = raw.to_str().unwrap();
    let run = |step: &str, extra: &[&str]| {
        let mut a = vec!["analyze", "eye", r, "V(op)-V(on)", "--freq", "1g"];
        a.extend(["--from", "4n", "--level", "0", "--steps", step]);
        a.extend(extra);
        fastspice(&a)
    };
    let signal = |step: &str, extra: &[&str]| {
        let (c, out, e) = run(step, &[&["--json", "--no-grid"], extra].concat());
        assert_eq!(c, 0, "{e}");
        let j: Value = serde_json::from_str(&out).unwrap();
        (j["runs"][0]["signals"][0].clone(), j["options"].clone(), e)
    };
    let opening = |s: &Value| f(&s["opening"]["height"]);

    // CL = 2p: tau = 0.25 ns
    let zero = format!("{}", 1.0 / (2.0 * std::f64::consts::PI * 0.25e-9));
    let ctle = ["--ctle-zero", &zero, "--ctle-poles", "600g,6g"];
    let (s0, o0, e0) = signal("1", &[]);
    let (s1, o1, e1) = signal("1", &ctle);
    // the pole alone: 1 - 2 exp(-s / tau), s = the sampling time after the start of the bit
    let t = f(&s0["crossing"]["time"]) * 1e9 - 1.3;
    let want = 1.0 - 2.0 * fs_libm::exp(-(0.5 + t - t.floor()) / 0.25);
    assert!((opening(&s0) - want).abs() < 0.02, "{s0}");
    assert!((opening(&s1) - 1.0).abs() < 1e-4, "{s1}");
    assert!(f(&s1["jitter_pkpk"]) < 0.1 * f(&s0["jitter_pkpk"]));
    // off by default: no word of it
    assert!(o0.get("equalizer").is_none() && s0.get("dfe").is_none() && !e0.contains("equaliser"));
    assert!(o1["equalizer"]["note"].as_str().unwrap().contains("vendor"));
    assert!(e1.contains("no DDR5 pass or fail"), "{e1}");

    // CL = 5p: tau = 0.625 ns
    let x = |t: f64| fs_libm::exp(-t / 0.625);
    let (s0, _, _) = signal("2", &[]);
    let t = f(&s0["crossing"]["time"]) * 1e9 - 1.3;
    let s = 0.5 + t - t.floor();
    let post = (1.0 - x(1.0)) * x(s);
    let taps = format!("{},{}", 0.5 * post, 0.5 * post * x(1.0));
    let (s2, o2, _) = signal("2", &["--dfe", &taps]);
    let want = 1.0 - x(s) - x(s + 2.0);
    assert!(
        (opening(&s2) - want).abs() < 0.02,
        "{} vs {want}",
        opening(&s2)
    );
    assert!(opening(&s2) > opening(&s0) + 0.15, "{s0}");
    assert_eq!(s2["dfe"]["weak_decisions"], 0);
    assert!(s2["crossing"].is_null() && s2["jitter_rms"].is_null());
    assert_eq!(o2["equalizer"]["dfe"]["taps"].as_array().unwrap().len(), 2);
    let (c, out, _) = run("2", &["--dfe", &taps, "--fail"]);
    assert_eq!(c, 0, "{out}");
    assert!(out.contains("equalizer: DFE taps ") && out.contains("not the vendor's receiver"));
    assert!(out.contains("dfe_decisions(V(op)-V(on))="), "{out}");
    // taps larger than the signal hold themselves: no eye, exit 9 with --fail
    let (c, _, e) = run("2", &["--dfe", "-3", "--fail"]);
    assert!(c == 9 && e.contains("holds itself"), "{e}");
    let (c, _, e) = run("2", &["--ctle-zero", "1g"]);
    assert!(c == 2 && e.contains("--ctle-poles"), "{e}");
    std::fs::remove_dir_all(&dir).ok();
}

/// A stepped deck: every eye belongs to the run it is printed for. The signal is 1010... with an
/// amplitude of `A` volt, edges of 200 ps and ones that last `d = A x 20 ps` longer than a bit of
/// 1 ns. The rising edge `x / 200 ps` and the falling one `1 - (x - d) / 200 ps` of the eye meet at
/// `x = 100 ps + d / 2`, at `1/2 + d / 400 ps = 0.5 + 0.05 A` of the amplitude. There all crossings
/// fall together (no jitter, the opening is a whole bit wide), and in the middle of the bit the
/// opening is `A`. LTspice runs the list upwards whatever its order.
#[test]
fn eye_of_every_step() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-eyest-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = write(
        &dir,
        "step.net",
        "* clock\n.param A=1\n.step param A list 3 1 2\n\
         V1 a 0 PULSE(0 {A} 0.2n 200p 200p {0.8n+A*20p} 2n)\nR1 a 0 1k\n.tran 0 60n 0 25p\n.end\n",
    );
    let j = json(&[
        "analyze",
        "eye",
        &deck,
        "V(a)",
        "--freq",
        "1g",
        "--json",
        "--no-grid",
        "--no-ltspice-lib",
    ]);
    let runs = j["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 3);
    for (r, a) in runs.iter().zip([1.0, 2.0, 3.0]) {
        let s = &r["signals"][0];
        let near =
            |v: &Value, want: f64, tol: f64| assert!((f(v) - want).abs() < tol, "{v} {want}");
        assert_eq!(
            r["label"].as_str().unwrap().to_lowercase(),
            format!("a={a}")
        );
        near(&s["opening"]["height"], a, 1e-6 * a);
        near(&s["crossing"]["level"], a * (0.5 + 0.05 * a), 1e-6 * a);
        near(&s["jitter_pkpk"], 0.0, 1e-14);
        near(&s["opening"]["width"], 1e-9, 1e-14);
    }
    std::fs::remove_dir_all(&dir).ok();
}
