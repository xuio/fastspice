//! `.fra` with `.step` end to end on the public decks `tests/decks/fra/fra_st_*.net`:
//! - one `<deck>.fra_<n>.raw` per device with every step's rows back to back and the margin
//!   tables of the `.log`, as LTspice 17.2.4 (fixtures `tests/fixtures/ltspice/fra/fra_st_*`);
//! - every step is the bytes of a separate run with its values, for every `--jobs`, with and
//!   without a `.raw`, and through `--step-only` / `--step-merge`;
//! - the measured gain is the circuit's closed form;
//! - a failing step in the middle leaves no FRA raw, and a run clears an earlier run's.
//!
//! Skips when the decks are not present (nix build without `tests/`).

mod common;
use fs_out::plot::{Column, Plot};
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

impl Dir {
    fn new(tag: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-e2e-frast-{tag}-{}", common::tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

fn fixtures() -> PathBuf {
    common::root().join("tests/fixtures/ltspice/fra")
}

fn deck(name: &str) -> Option<String> {
    fs_spec::read_test_input(common::root().join(format!("tests/decks/fra/{name}.net")))
}

fn spawn(args: &[&str]) -> Output {
    Command::new(fs_spec::bin_exe!("fastspice"))
        .args(args)
        .output_timeout()
        .expect("spawn fastspice")
}

/// `fastspice -b <dir>/<name>.net ARGS` on `text`; it must succeed. Its stderr.
fn run(dir: &Dir, name: &str, text: &str, args: &[&str]) -> String {
    let p = dir.file(&format!("{name}.net"));
    std::fs::write(&p, text).unwrap();
    let mut a = vec!["-b", p.to_str().unwrap()];
    a.extend(args);
    let o = spawn(&a);
    let e = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(o.status.success(), "{name} {args:?}: {:?} {e}", o.status);
    e
}

fn plots(p: &Path) -> Vec<Plot> {
    let b = std::fs::read(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    fs_out::raw::read_raw(&b).unwrap().plots
}

/// The data bytes of a raw (after `Binary:`).
fn body(p: &Path) -> Vec<u8> {
    let b = std::fs::read(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let m: Vec<u8> = "Binary:\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let i = b.windows(m.len()).position(|w| w == m).unwrap();
    b[i + m.len()..].to_vec()
}

fn fra_files(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".fra_") && n.ends_with(".raw"))
        .collect();
    v.sort();
    v
}

fn log(p: &Path) -> String {
    fs_out::log::decode_log(&std::fs::read(p).unwrap())
}

/// `text` without its `.step` cards, each swept parameter set by a `.param`.
fn separate(text: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for l in text.lines() {
        if l.starts_with(".step") || l.starts_with(".param") {
            continue;
        }
        if l == ".end" {
            for (n, v) in values {
                out.push_str(&format!(".param {n}={v}\n"));
            }
        }
        out.push_str(l);
        out.push('\n');
    }
    out
}

/// The margin tables: (heading, rows of (step, value, at)).
type Table = (String, Vec<(usize, f64, f64)>);

fn tables(log: &str) -> Vec<Table> {
    let mut v: Vec<Table> = Vec::new();
    let mut on = false;
    for l in log.lines().map(|l| l.trim_end_matches('\r')) {
        if let Some(n) = l.strip_prefix("Measurement: ") {
            on = n.starts_with("PhaseMargin_") || n.starts_with("GainMargin_");
            if on {
                v.push((n.to_string(), vec![]));
            }
        } else if on && !l.starts_with("  step") {
            let c: Vec<&str> = l.split('\t').collect();
            let [k, x, f] = c[..] else {
                on = false;
                continue;
            };
            let num = |s: &str| {
                let s = s.trim_end_matches("dB").trim_end_matches('\u{b0}');
                s.parse::<f64>().unwrap()
            };
            let row = (k.trim().parse().unwrap(), num(x), num(f));
            v.last_mut().unwrap().1.push(row);
        }
    }
    v
}

fn z(c: &Column, j: usize) -> (f64, f64) {
    match c {
        Column::Real(v) => (v[j], 0.0),
        Column::Complex(v) => (v[j].re, v[j].im),
    }
}

fn db_deg(z: (f64, f64)) -> (f64, f64) {
    (
        20.0 * fs_libm::log10(fs_libm::hypot(z.0, z.1)),
        fs_libm::atan2(z.1, z.0).to_degrees(),
    )
}

#[test]
fn stepped_fra_matches_ltspice() {
    for name in ["fra_st_load", "fra_st_nest", "fra_st_en"] {
        let Some(text) = deck(name) else { return };
        let d = Dir::new(name);
        run(&d, name, &text, &[]);
        let lt = log(&fixtures().join(format!("{name}.log")));
        let us = log(&d.file(&format!("{name}.log")));
        let steps = |l: &str| -> Vec<String> {
            l.lines()
                .filter(|l| l.starts_with(".step ") || l.starts_with("FRA "))
                .map(|l| l.trim_end_matches('\r').to_string())
                .collect()
        };
        // the same lines; LTspice prints a step's schedule before its `.step` line
        let (mut a, mut b) = (steps(&us), steps(&lt));
        assert_eq!(a.len(), b.len(), "{name}");
        a.sort();
        b.sort();
        assert_eq!(a, b, "{name}");
        let (a, b) = (tables(&us), tables(&lt));
        assert_eq!(
            a.iter().map(|t| &t.0).collect::<Vec<_>>(),
            b.iter().map(|t| &t.0).collect::<Vec<_>>(),
            "{name}: tables and their order"
        );
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(x.1.len(), y.1.len(), "{name} {}", x.0);
            for (p, q) in x.1.iter().zip(&y.1) {
                assert_eq!(p.0, q.0, "{name} {}", x.0);
                assert_eq!(p.1.is_finite(), q.1.is_finite(), "{name} {}", x.0);
                if q.1.is_finite() {
                    assert!((p.1 - q.1).abs() < 0.1, "{name} {}: {p:?} {q:?}", x.0);
                    assert!(
                        (p.2 / q.2 - 1.0).abs() < 2e-3,
                        "{name} {}: {p:?} {q:?}",
                        x.0
                    );
                }
            }
        }
        for f in fra_files(&d.0) {
            let (p, q) = (plots(&d.file(&f)), plots(&fixtures().join(&f)));
            // LTspice's header of a device disabled in the first step says 1 variable
            if name == "fra_st_en" && f.contains("fra_2") {
                assert_eq!((p.len(), p[0].npoints()), (1, 4), "{f}");
                continue;
            }
            assert_eq!(p.len(), q.len(), "{f}: steps");
            for (k, (p, q)) in p.iter().zip(&q).enumerate() {
                assert_eq!(p.names, q.names, "{f}");
                assert_eq!(p.npoints(), q.npoints(), "{f} step {k}");
                // the last point is LTspice's biased first one
                for j in 0..p.npoints() - 1 {
                    let (a, b) = (db_deg(z(&p.cols[1], j)), db_deg(z(&q.cols[1], j)));
                    let dp = (a.1 - b.1 + 540.0).rem_euclid(360.0) - 180.0;
                    assert!(
                        (a.0 - b.0).abs() < 0.1 && dp.abs() < 1.0,
                        "{f} step {k} point {j}: {a:?} vs LTspice {b:?}"
                    );
                }
            }
        }
    }
}

/// The gain of `fra_st_load` is -T with T = 100 k / ((1 + s R1 C1) (1 + s (R2 || RL) C2)),
/// k = RL / (R2 + RL): divider, two poles.
#[test]
fn stepped_gain_is_the_closed_form() {
    let Some(text) = deck("fra_st_load") else {
        return;
    };
    let d = Dir::new("cf");
    run(&d, "x", &text, &[]);
    let p = plots(&d.file("x.fra_1.raw"));
    assert_eq!(p.len(), 3);
    for (p, rl) in p.iter().zip([1e3, 3e3, 1e4]) {
        let k = rl / (1e3 + rl);
        for (j, &f) in p.x().iter().enumerate() {
            let w = 2.0 * std::f64::consts::PI * f;
            let (a, b) = (w * 1e3 * 159.155e-9, w * 1e3 * k * 795.775e-12);
            let db = 20.0
                * (fs_libm::log10(100.0 * k) - 0.5 * fs_libm::log10((1.0 + a * a) * (1.0 + b * b)));
            let deg = 180.0 - (fs_libm::atan(a) + fs_libm::atan(b)).to_degrees();
            let g = db_deg(z(&p.cols[1], j));
            assert!(
                (g.0 - db).abs() < 0.05 && (g.1 - deg).abs() < 0.3,
                "RL={rl} f={f}: {g:?} vs {db} dB {deg} deg"
            );
        }
    }
}

/// Every step is the bytes of a separate run with its values, whatever runs it.
#[test]
fn every_step_is_a_separate_run() {
    type Case = (
        &'static str,
        &'static [&'static str],
        &'static [&'static [(&'static str, &'static str)]],
    );
    let cases: &[Case] = &[
        (
            "fra_st_load",
            &["1"],
            &[&[("RL", "1k")], &[("RL", "3k")], &[("RL", "10k")]],
        ),
        (
            "fra_st_nest",
            &["1", "2", "3"],
            &[
                &[("G", "50"), ("CP", "800p")],
                &[("G", "100"), ("CP", "800p")],
                &[("G", "50"), ("CP", "1.6n")],
                &[("G", "100"), ("CP", "1.6n")],
            ],
        ),
        ("fra_st_en", &["1", "2"], &[&[("EN", "0")], &[("EN", "1")]]),
        ("fra_st_buck", &["1"], &[&[("RL", "1")], &[("RL", "3")]]),
    ];
    std::thread::scope(|s| {
        for (name, devs, points) in cases {
            s.spawn(move || {
                let Some(text) = deck(name) else { return };
                let d = Dir::new(&format!("sep-{name}"));
                let mut want: Vec<Vec<u8>> = vec![vec![]; devs.len()];
                for (k, v) in points.iter().enumerate() {
                    let n = format!("one{k}");
                    run(&d, &n, &separate(&text, v), &[]);
                    for (w, dev) in want.iter_mut().zip(*devs) {
                        w.extend(body(&d.file(&format!("{n}.fra_{dev}.raw"))));
                    }
                }
                let stream = d.file("stream.fsrs");
                let stream = stream.to_str().unwrap().to_string();
                let mut logs: Vec<String> = vec![];
                for (n, args) in [
                    ("j1", vec!["--jobs", "1"]),
                    ("j4", vec!["--jobs", "4"]),
                    ("no1", vec!["--jobs", "1", "--no-raw"]),
                    ("no4", vec!["--jobs", "4", "--no-raw"]),
                    ("st", vec!["--raw-stream", &stream]),
                    ("sm", vec!["--rows-mem", "1"]),
                    ("ck", vec!["--mode", "check"]),
                ] {
                    run(&d, n, &text, &args);
                    for (w, dev) in want.iter().zip(*devs) {
                        let f = format!("{n}.fra_{dev}.raw");
                        assert!(body(&d.file(&f)) == *w, "{name}: {f} differs");
                    }
                    let l = log(&d.file(&format!("{n}.log")));
                    // the tables and everything per step; not the date and time lines
                    let i = l.find(".step ").unwrap();
                    let j = l.find("Total elapsed").unwrap();
                    logs.push(l[i..j].to_string());
                }
                for l in &logs[1..6] {
                    assert_eq!(l, &logs[0], "{name}: log");
                }
            });
        }
    });
}

/// The browser build's way to run points side by side: `--step-only i`, then `--step-merge`.
#[test]
fn step_only_and_merge_give_the_same_fra_raws() {
    let Some(text) = deck("fra_st_nest") else {
        return;
    };
    let d = Dir::new("split");
    run(&d, "a", &text, &[]);
    let p = d.file("b.net");
    std::fs::write(&p, &text).unwrap();
    let p = p.to_str().unwrap();
    for i in ["0", "1", "2", "3"] {
        let o = spawn(&["-b", p, "--step-only", i]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    let o = spawn(&["-b", p, "--step-merge"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    for n in ["fra_1.raw", "fra_2.raw", "fra_3.raw", "raw"] {
        let (a, b) = (
            body(&d.file(&format!("a.{n}"))),
            body(&d.file(&format!("b.{n}"))),
        );
        assert!(a == b, "{n} differs");
    }
}

/// A step that fails ends the run as without `.fra`: no FRA raw, and those of an earlier run
/// are gone; the failed `.log` names the step.
#[test]
fn failing_step_in_the_middle_leaves_no_fra_raws() {
    let Some(text) = deck("fra_st_load") else {
        return;
    };
    let d = Dir::new("fail");
    run(&d, "x", &text, &[]);
    assert_eq!(fra_files(&d.0), ["x.fra_1.raw"]);
    // two ideal sources in parallel that agree except at RL = 3k
    let bad = text.replacen(
        "\n.fra",
        "\nV8 q 0 1\nV9 q 0 {if(RL==3k,2,1)}\n.options noopiter\n.fra",
        1,
    );
    for jobs in ["1", "4"] {
        // the earlier run's file again
        std::fs::write(d.file("x.net"), &text).unwrap();
        run(&d, "x", &text, &[]);
        std::fs::write(d.file("x.net"), &bad).unwrap();
        let p = d.file("x.net");
        let o = spawn(&["-b", p.to_str().unwrap(), "--jobs", jobs]);
        let e = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success(), "--jobs {jobs}: {e}");
        assert_eq!(fra_files(&d.0), [""; 0], "--jobs {jobs}: {e}");
        assert!(log(&d.file("x.log")).contains("Fatal Error:"));
    }
}

/// `analyze stability`: per step one result with its label, of a deck, its transient raw or an
/// FRA raw; a device without points in a step gives a notice instead of a wrong label.
#[test]
fn analyze_stability_gives_every_step() {
    let Some(text) = deck("fra_st_load") else {
        return;
    };
    let d = Dir::new("stab");
    run(&d, "x", &text, &[]);
    let want = tables(&log(&d.file("x.log")));
    for src in ["x.net", "x.raw", "x.fra_1.raw"] {
        let p = d.file(src);
        let p = p.to_str().unwrap();
        let o = spawn(&["analyze", "stability", p, "-gain_1", "--json"]);
        let e = String::from_utf8_lossy(&o.stderr);
        assert!(o.status.success(), "{src}: {e}");
        let j: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        let runs = j["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 3, "{src}");
        for (k, (r, l)) in runs
            .iter()
            .zip(["rl=1000", "rl=3000", "rl=10000"])
            .enumerate()
        {
            assert_eq!(r["step"], k + 1, "{src}");
            assert_eq!(r["label"], *l, "{src}");
            let pm = r["loop"]["phase_margin"].as_f64().unwrap();
            assert!((pm - want[0].1[k].1).abs() < 0.2, "{src} step {k}: {pm}");
        }
    }
    let p = d.file("x.net");
    let o = spawn(&["analyze", "stability", p.to_str().unwrap(), "-gain_7"]);
    assert_eq!(o.status.code(), Some(2));
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(e.contains("gain_7") && e.contains("fra_1.raw"), "{e}");
    let Some(text) = deck("fra_st_en") else {
        return;
    };
    let e = run(&d, "en", &text, &[]);
    assert!(e.contains("FRA-STEPS") && e.contains("fra_2.raw"), "{e}");
    let p = d.file("en.fra_2.raw");
    let o = spawn(&[
        "analyze",
        "stability",
        p.to_str().unwrap(),
        "-gain_2",
        "--json",
    ]);
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(e.contains("lists 2 .step points"), "{e}");
    let j: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(j["runs"][0]["label"].is_null());
}

/// `.fra` and `.loopgain` in one stepped deck: the FRA run ignores the probe with a
/// notice and keeps its results and labels; switched to `.ac`, the probe gives the same margins
/// per step, and `analyze stability` finds each result by its own rule.
#[test]
fn loopgain_probe_next_to_a_stepped_fra() {
    let Some(text) = deck("fra_st_load") else {
        return;
    };
    let d = Dir::new("lg");
    run(&d, "x", &text, &[]);
    let probe = text
        .replace("E3 A 0 n4 0 1", "E3 A0 0 n4 0 1\nVp A0 A 0")
        .replace(".fra\n", ".fra\n.loopgain Vp\n");
    assert!(probe.contains("Vp A0 A 0") && probe.contains(".loopgain Vp"));
    let e = run(&d, "p", &probe, &[]);
    assert!(e.contains(".loopgain Vp ignored"), "{e}");
    let (a, b) = (
        tables(&log(&d.file("x.log"))),
        tables(&log(&d.file("p.log"))),
    );
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(&b).flat_map(|(x, y)| x.1.iter().zip(&y.1)) {
        // (inf: a step without a gain margin)
        let same = x.1 == y.1 || (x.1 - y.1).abs() < 1e-3;
        assert!(same && x.0 == y.0, "{x:?} {y:?}");
    }
    let stability = |src: &str, more: &[&str]| {
        let p = d.file(src);
        let o = spawn(&[&["analyze", "stability", p.to_str().unwrap()], more].concat());
        let t = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (o.status.code(), t(&o.stdout), t(&o.stderr))
    };
    // no signal: a FRA result has no probe column, the message names its trace
    let (code, _, e) = stability("p.raw", &[]);
    assert_eq!(code, Some(2), "{e}");
    assert!(
        e.contains("no loopgain(...) column") && e.contains("-gain_1"),
        "{e}"
    );
    let ac: String = (probe.lines().filter(|l| !l.starts_with(".meas")))
        .map(|l| match l {
            ".fra" => ".ac dec 50 1k 1meg\n".to_string(),
            l => format!("{l}\n"),
        })
        .collect();
    for jobs in ["1", "3"] {
        // the same name again: the FRA raws of the run before are gone
        run(&d, "p", &ac, &["--jobs", jobs]);
        assert_eq!(fra_files(&d.0), ["x.fra_1.raw"]);
        let l = log(&d.file("p.log"));
        assert_eq!(l.matches("Loop gain vp: F(0dB)").count(), 3, "{l}");
        let (code, out, e) = stability("p.raw", &["--json"]);
        assert_eq!(code, Some(0), "{e}");
        let j: serde_json::Value = serde_json::from_str(&out).unwrap();
        let runs = j["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 3);
        for (k, (r, l)) in (runs.iter())
            .zip(["rl=1000", "rl=3000", "rl=10000"])
            .enumerate()
        {
            assert_eq!(
                (&r["label"], &r["signal"]),
                (&l.into(), &"loopgain(vp)".into())
            );
            let pm = r["loop"]["phase_margin"].as_f64().unwrap();
            assert!((pm - a[0].1[k].1).abs() < 0.3, "step {k}: {pm} {:?}", a[0]);
        }
    }
}

/// T = A / (1 + jf/1k)^3 with A = 0.5 and 0.8 stays below 0 dB; its phase crosses -180 deg at
/// 1732 Hz with the gain A / 8: 24.08 and 20 dB. LTspice 17.2.4 writes `inf` in both
/// tables, so the tables stay and a NOTICE per step gives the number.
#[test]
fn a_gain_margin_without_a_crossover() {
    let mut text =
        String::from("* t\n@1 x in fstart=500 fend=4k oct=12 tsettle=4m pp0=20m\nRin in 0 1meg\n");
    for (i, (from, gain)) in [("in", "{av}"), ("p1", "1"), ("p2", "1")]
        .iter()
        .enumerate()
    {
        let i = i + 1;
        text += &format!(
            "E{i} d{i} 0 {from} 0 {gain}\nR{i} d{i} p{i} 1k\nC{i} p{i} 0 159.154943091895n\n"
        );
    }
    text += "E4 x 0 p3 0 -1\n.step param av list 0.5 0.8\n.fra dTmax=2u\n.end\n";
    let d = Dir::new("gm");
    run(&d, "x", &text, &[]);
    let l = log(&d.file("x.log"));
    assert_eq!(l.matches("\tinf\tinf").count(), 4, "{l}");
    let gm: Vec<f64> = (l.lines())
        .filter(|l| l.starts_with("NOTICE: FRA Instance 1:"))
        .map(|l| {
            let v = l.split_once("Gain Margin = ").unwrap().1;
            assert!(v.contains("1.73") && v.contains("kHz"), "{l}");
            v.split_once(" dB").unwrap().0.parse().unwrap()
        })
        .collect();
    assert_eq!(gm.len(), 2, "{l}");
    for (gm, a) in gm.iter().zip([0.5, 0.8]) {
        assert!((gm - 20.0 * fs_libm::log10(8.0 / a)).abs() < 0.15, "{gm}");
    }
}

/// `@2` is off in the first step, and a device that is off stands elsewhere in the list: every
/// step's currents are under their own names in the one `.raw` of the run.
#[test]
fn currents_keep_their_names_when_the_devices_change_places() {
    let Some(text) = deck("fra_st_en") else {
        return;
    };
    for jobs in ["1", "4"] {
        let d = Dir::new("names");
        run(&d, "x", &text, &["--jobs", jobs]);
        let p = plots(&d.file("x.raw"));
        assert_eq!(p.len(), 2);
        for (k, p) in p.iter().enumerate() {
            let col = |n: &str| {
                let c = (p.names.iter()).position(|m| m.eq_ignore_ascii_case(n));
                &p.cols[c.unwrap_or_else(|| panic!("{n} in {:?}", p.names))]
            };
            let mut top = [0.0f64; 2];
            for (n, (a, b, i)) in [("V(n1)", "V(n2)", "I(R1)"), ("V(m1)", "V(m2)", "I(R11)")]
                .into_iter()
                .enumerate()
            {
                let (a, b, i) = (col(a), col(b), col(i));
                for j in 0..p.x().len() {
                    let (v, i) = (z(a, j).0 - z(b, j).0, z(i, j).0);
                    assert!(
                        (v / 1e3 - i).abs() < 1e-9 + 1e-5 * i.abs(),
                        "--jobs {jobs}, step {k}, point {j}: {v} V over 1k, {i} A"
                    );
                    top[n] = fs_spec::fmax(top[n], i.abs());
                }
            }
            // (the second loop only moves with its own source)
            assert!(top[0] > 1e-6 && (top[1] > 1e-6) == (k == 1), "{top:?}");
        }
    }
}
