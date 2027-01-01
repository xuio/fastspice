//! End to end: S-parameter files in `.tran`. The files are written by our own `--snp`; the
//! reference is the network itself. Decks with an element also run in check mode (T0 = T1).

mod common;

use std::process::Command;

use common::{Run, drop_zero_hz, interp, real, tmp_tag, try_run_text};
use fs_spec::OutputTimeout;

struct Dir(std::path::PathBuf);
impl Dir {
    fn new() -> Dir {
        let d = std::env::temp_dir().join(format!("fs-snptran-{}", tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn write(&self, name: &str, text: &str) -> String {
        let p = self.0.join(name);
        std::fs::write(&p, text).unwrap();
        p.display().to_string()
    }
    /// The two-port file `--snp` writes for `deck`, without its row at 0 Hz.
    fn file_of(&self, name: &str, deck: &str) -> String {
        let p = self.as_written(name, deck);
        drop_zero_hz(p.as_ref());
        p
    }
    /// The two-port file `--snp` writes for `deck`.
    fn as_written(&self, name: &str, deck: &str) -> String {
        let d = self.write(&format!("{name}.net"), deck);
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["-b", &d, "--snp"])
            .output_timeout()
            .expect("spawn fastspice");
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let p = self.0.join(format!("{name}.s2p"));
        assert!(p.exists());
        p.display().to_string()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn run(text: &str, args: &[&str]) -> Run {
    let mut a = vec!["--raw-double"];
    a.extend(args);
    try_run_text("snptran", text, &a).unwrap_or_else(|e| panic!("{e}\n{text}"))
}
fn fails(text: &str) -> String {
    match try_run_text("snptran", text, &[]) {
        Err(e) => e,
        Ok(r) => panic!("must not run:\n{text}\n{}", r.log),
    }
}

/// A lossy filter with a DC path, not symmetric.
const FILTER: &str = "\
.subckt filt a b
L1 a m 8n Rser=0.4
C1 m 0 3p Rser=0.2
R1 m 0 700
L2 m b 5n Rser=0.3
C2 b 0 2p Rser=0.1
.ends
";

fn filter(dir: &Dir) -> String {
    dir.file_of("filt", &filter_deck())
}
fn filter_deck() -> String {
    format!(
        "* file\nV1 a 0 AC 1 Rser=50\nXD a b filt\nV2 b 0 0 Rser=75\n{FILTER}.net V1 V2\n\
         .ac lin 300 20meg 6g\n.end\n"
    )
}

fn bench(dut: &str, edge: &str, load: &str, tran: &str) -> String {
    format!(
        "* bench\nV1 s 0 PULSE(0.2 1 0.5n {edge} {edge} 4n 9n)\nRs s in 20\n{dut}\nRl out 0 {load}\n\
         Cl out 0 1p\n{tran}\n.end\n"
    )
}

/// Largest difference of a column to the lines through the points of `b`.
fn differ(a: &Run, b: &Run, plot: usize, ca: &str, cb: &str) -> f64 {
    let (p, q) = (&a.plots[plot], &b.plots[plot]);
    let (tp, tq) = (real(p, "time"), real(q, "time"));
    let y = real(q, cb);
    let mut d = 0.0;
    for (t, v) in tp.iter().zip(real(p, ca)) {
        d = fs_spec::fmax(d, (v - interp(tq, y, *t)).abs());
    }
    d
}

/// The file as `--snp` writes it, with its row at 0 Hz: `.op`, `.ac` at 0 Hz and the start of `.tran` are those of
/// the circuit, and nothing is said about a value at 0 Hz.
#[test]
fn a_file_as_written_has_the_value_at_dc() {
    let dir = Dir::new();
    let el = format!(
        ".snp F \"{}\"\nX1 in out F",
        dir.as_written("filt", &filter_deck())
    );
    let own = format!("X1 in out filt\n{FILTER}");
    for (analysis, limit) in [
        (".op", 1e-9),
        (".ac list 0", 1e-9),
        (".tran 0 20n 0 5p", 1e-6),
    ] {
        let deck = |dut: &str| bench(dut, "0.5n", "300", analysis).replace("9n)", "9n) AC 1");
        let (a, b) = (run(&deck(&el), &[]), run(&deck(&own), &[]));
        let v = |r: &Run| match analysis.starts_with(".ac") {
            true => common::complex(&r.plots[0], "v(out)")[0],
            false => (real(&r.plots[0], "v(out)")[0], 0.0),
        };
        let (x, y) = (v(&a), v(&b));
        assert!(
            y.0 > 0.1 && (x.0 - y.0).abs() < limit && x.1.abs() < limit,
            "{analysis}: {x:?} {y:?}"
        );
        for words in ["0 Hz", "dc="] {
            assert!(!a.log.contains(words), "{analysis}: {words}\n{}", a.log);
        }
        if analysis.starts_with(".tran") {
            let d = differ(&a, &b, 0, "v(out)", "v(out)");
            assert!(d < 5e-3, "{d:e}");
        }
    }
}

#[test]
fn a_file_is_the_network() {
    let dir = Dir::new();
    let file = filter(&dir);
    let el = format!(".snp F \"{file}\"\nX1 in out F");
    let own = format!("X1 in out filt\n{FILTER}");
    let tran = ".tran 0 20n 0 5p";
    let a = run(&bench(&el, "0.5n", "300", tran), &[]);
    let b = run(&bench(&own, "0.5n", "300", tran), &[]);
    let (v, i) = (
        differ(&a, &b, 0, "v(out)", "v(out)"),
        differ(&a, &b, 0, "i1(x1)", "ix(1:a)"),
    );
    assert!(v < 5e-3 && i < 2e-4, "{v:e} V, {i:e} A");
    // starts at the operating point
    let start = |r: &Run| real(&r.plots[0], "v(out)")[0];
    assert!((start(&a) - start(&b)).abs() < 1e-4);
    for words in [
        "model for .tran: order",
        "singular value",
        "delays above",
        "no value at 0 Hz",
    ] {
        assert!(a.log.contains(words), "{words}\n{}", a.log);
    }
    assert!(!a.log.contains("source v1"), "{}", a.log);

    // own step control, all tiers, Gear, a start without operating point
    for (tran, limit) in [
        (".tran 20n", 4e-2),
        (".options method=gear\n.tran 20n", 8e-2),
        (".tran 20n uic", 4e-2),
    ] {
        let text = bench(&el, "0.5n", "300", tran);
        try_run_text("snptran", &text, &["--mode", "check"]).unwrap_or_else(|e| panic!("{e}"));
        let c = run(&text, &[]);
        let fine = tran.replace(".tran 20n", ".tran 0 20n 0 5p");
        let native = run(&bench(&own, "0.5n", "300", &fine), &[]);
        let v = differ(&c, &native, 0, "v(out)", "v(out)");
        assert!(v < limit, "{tran}: {v:e}");
        if tran.contains("uic") {
            // from 0, not from the operating point
            let v = real(&c.plots[0], "v(out)");
            assert!(v[1].abs() < 0.1 * start(&a), "{:e}", v[1]);
        }
    }
}

/// `.op` takes S(0) from the data, `.tran` starts from the model: the same point. A lossless through
/// path (norm of S(0) = 1) is the case where the model has to give way, by 1e-6.
#[test]
fn tran_starts_at_the_operating_point() {
    let dir = Dir::new();
    let mut thru = String::from("# MHZ S RI R 50\n");
    for k in 1..=60 {
        // a matched line of 0.1 ns
        let a = -std::f64::consts::TAU * 0.05e9 * f64::from(k) * 0.1e-9;
        let (c, s) = (fs_libm::cos(a), fs_libm::sin(a));
        thru += &format!("{} 0 0 {c} {s} {c} {s} 0 0\n", 50 * k);
    }
    for file in [filter(&dir), dir.write("thru.s2p", &thru)] {
        for dc in ["", " dc=thru"] {
            let el = format!(".snp F \"{file}\"{dc}\nX1 in out F");
            if dc == " dc=thru" && file.contains("filt") {
                // the filter is no through path: 0.7 ohm in series, 700 ohm to ground
                continue;
            }
            let first = |tran: &str| {
                let r = run(&bench(&el, "0.5n", "300", tran), &[]);
                ["v(in)", "v(out)", "i1(x1)", "i2(x1)"].map(|c| real(&r.plots[0], c)[0])
            };
            let (op, tran) = (first(".op"), first(".tran 1n"));
            for (a, b) in op.iter().zip(&tran) {
                assert!((a - b).abs() < 2e-6 * op[1], "{file}{dc}: {op:?} {tran:?}");
            }
        }
    }
}

/// `.step` points give the same bytes alone and with several workers.
#[test]
fn steps_and_jobs() {
    let dir = Dir::new();
    let file = filter(&dir);
    let el = format!(".snp F \"{file}\"\nX1 in out F");
    let text = bench(
        &el,
        "0.5n",
        "{r}",
        ".step param r list 50 100 300 1k\n.tran 10n",
    );
    let (a, b) = (run(&text, &["--jobs", "1"]), run(&text, &["--jobs", "3"]));
    assert_eq!((a.plots.len(), b.plots.len()), (4, 4));
    for (p, q) in a.plots.iter().zip(&b.plots) {
        let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(real(p, "time")), bits(real(q, "time")));
        assert_eq!(bits(real(p, "v(out)")), bits(real(q, "v(out)")));
    }
}

/// What a file cannot give is refused or named.
#[test]
fn verdicts() {
    let dir = Dir::new();
    let file = filter(&dir);
    let el = format!(".snp F \"{file}\"\nX1 in out F");
    let log = |edge: &str| run(&bench(&el, edge, "300", ".tran 2n"), &[]).log;
    let l = log("50p");
    assert!(
        l.contains("WARNING") && l.contains("source v1: edge 50.000 ps needs data to 20 GHz"),
        "{l}"
    );
    let l = log("0.2n");
    assert!(
        l.contains("source v1: edge 0.200 ns needs data to 5 GHz") || !l.contains("source v1"),
        "{l}"
    );

    // a wrong row at 0 Hz, near and far off: the model follows it, and the log says so with both values
    // for every port
    let text = std::fs::read_to_string(&file).unwrap();
    let at = (text.lines())
        .position(|l| !l.is_empty() && !l.starts_with(['!', '#', '[']))
        .unwrap();
    let text = text.replace("[Number of Frequencies] 300", "[Number of Frequencies] 301");
    let with = |row: &str| {
        let mut lines: Vec<&str> = text.lines().collect();
        lines.insert(at, row);
        let bad = dir.write("row.s2p", &(lines.join("\n") + "\n"));
        bench(
            &format!(".snp F \"{bad}\"\nX1 in out F"),
            "0.5n",
            "300",
            ".tran 2n",
        )
    };
    for l in [
        run(&with("0 0.18 0 0.905 0 0.905 0 -0.25 0"), &[]).log,
        run(&with("0 0.3 0 0.5 0 0.5 0 -0.3 0"), &[]).log,
    ] {
        assert!(
            l.contains("check that row")
                && l.contains("port 1: S")
                && l.contains("port 2: S")
                && l.contains("in the row"),
            "{l}"
        );
    }

    // gain, and data that is random: no model, and the reason
    let mut noise = String::from("# MHZ S RI R 50\n");
    let mut x = 1u32;
    for k in 0..60 {
        noise += &format!("{k}");
        for _ in 0..4 {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            noise += &format!(" {:.3}", f64::from(x >> 16) / 65536.0 * 0.6 - 0.3);
            noise += if k == 0 { " 0" } else { " 0.1" };
        }
        noise.push('\n');
    }
    let noise = dir.write("noise.s2p", &noise);
    let e = fails(&bench(
        &format!(".snp F \"{noise}\"\nX1 in out F"),
        "0.5n",
        "300",
        ".tran 2n",
    ));
    assert!(e.contains("no model for .tran"), "{e}");
}

/// A low pass in a file; from 3 GHz on with an answer before its cause, `slope` per GHz.
fn early_answer(dir: &Dir, name: &str, slope: f64) -> String {
    let mut text = String::from("# MHZ S RI R 50\n");
    for k in 0..=200 {
        let f = 0.03 * f64::from(k);
        let q = 0.7 / (1.0 + f * f / 25.0);
        let a = if f > 3.0 { slope * (f - 3.0) } else { 0.0 };
        let (re, im) = (
            q + a * fs_libm::cos(20.0 * f),
            -q * f / 5.0 + a * fs_libm::sin(20.0 * f),
        );
        text += &format!("{} 0.1 0 {re} {im} {re} {im} 0.1 0\n", 30 * k);
    }
    dir.write(name, &text)
}

/// A model that is 1 to 3 % off runs with a warning; `maxerr=0.01` keeps the narrow limit.
#[test]
fn a_small_error_is_a_warning() {
    let dir = Dir::new();
    let file = early_answer(&dir, "near.s2p", 0.01);
    // an amplifier: three times as much forward, nothing back
    let mut amp = String::new();
    for l in std::fs::read_to_string(&file).unwrap().lines() {
        let v: Vec<f64> = l.split(' ').filter_map(|x| x.parse().ok()).collect();
        if let [f, a, b, c, d, _, _, g, h] = v[..] {
            amp += &format!(
                "{f:e} {a:e} {b:e} {:e} {:e} 0 0 {g:e} {h:e}\n",
                3.0 * c,
                3.0 * d
            );
        } else {
            amp += &format!("{l}\n");
        }
    }
    let amp = dir.write("amp.s2p", &amp);
    let deck = |file: &str, key: &str| {
        let el = format!(".snp F \"{file}\" {key}\nX1 in out F");
        bench(&el, "0.5n", "300", ".tran 5n")
    };
    // with gain the same limit, and the warning says that the model is not made passive
    for (file, gain) in [(&file, false), (&amp, true)] {
        let r = run(&deck(file, ""), &[]);
        let l = (r.log.lines())
            .find(|l| l.contains("the model misses the data"))
            .unwrap_or_else(|| panic!("{}", r.log));
        assert!(l.contains("WARNING") && l.contains("GHz"), "{l}");
        assert_eq!(l.contains("its model is not made passive"), gain, "{l}");
        let v = real(&r.plots[0], "v(out)");
        assert!(v.iter().all(|v| v.abs() < 5.0));
    }
    let e = fails(&deck(&file, "maxerr=0.01"));
    assert!(e.contains("no model for .tran: fit error"), "{e}");
}

/// Points at 10^17 Hz are no measurement: the log says so once, whether there is a model or not, and
/// without `.tran` too.
#[test]
fn a_wrong_unit() {
    let dir = Dir::new();
    for (name, slope, key) in [("runs.s2p", 0.0, ""), ("refused.s2p", 0.03, "maxerr=0.02")] {
        let file = early_answer(&dir, name, slope);
        let text = std::fs::read_to_string(&file).unwrap();
        let mut far = String::from("# GHZ S RI R 50\n");
        for l in text.lines().skip(1) {
            let (f, rest) = l.split_once(' ').unwrap();
            far += &format!("{f}e4 {rest}\n");
        }
        let file = dir.write(name, &far);
        let deck = bench(
            &format!(".snp F \"{file}\" {key}\nX1 in out F"),
            "50f",
            "300",
            ".tran 500f",
        );
        let said = if slope > 0.0 {
            fails(&deck)
        } else {
            run(&deck, &[]).log
        };
        let times = |t: &str| t.matches("the unit in its line").count();
        assert!(said.contains("the unit in its line"), "{said}");
        let deck = deck.replace(".tran 500f", ".ac lin 3 1g 2g");
        let log = run(&deck, &[]).log;
        assert_eq!(times(&log), 1, "{log}");
        if slope == 0.0 {
            assert_eq!(times(&said), 1, "{said}");
        }
    }
}

/// `maxerr=`: a file whose upper part no model follows runs only if the card allows the error; the
/// refusal names the value, and the log says how far off the model is.
#[test]
fn a_wider_error_limit() {
    let dir = Dir::new();
    let file = early_answer(&dir, "odd.s2p", 0.03);
    let deck = |key: &str, what: &str| {
        let el = format!(".snp F \"{file}\" {key}\nX1 in out F");
        bench(&el, "0.5n", "300", what)
    };
    // an answer before its cause: without the key it runs, as near as any passive part can be
    let r = run(&deck("", ".tran 5n"), &[]);
    assert!(r.log.contains("the file contradicts itself"), "{}", r.log);
    let v = real(&r.plots[0], "v(out)");
    assert!(v.iter().all(|v| v.abs() < 1.5));
    let e = fails(&deck("maxerr=0.02", ".tran 5n"));
    for words in [
        "no model for .tran: fit error",
        "no model follows the data above",
        "cut the file there",
        "accepts the model as it is",
    ] {
        assert!(e.contains(words), "{words}\n{e}");
    }
    let at = e.find("; maxerr=").unwrap() + 9;
    let value = &e[at..at + e[at..].find(' ').unwrap()];
    let x: f64 = value.parse().unwrap();
    assert!(x > 0.03 && x < 0.1, "{value}");

    let r = run(&deck(&format!("maxerr={value}"), ".tran 5n"), &[]);
    let l = (r.log.lines())
        .find(|l| l.contains("the model misses the data"))
        .unwrap_or_else(|| panic!("{}", r.log));
    assert!(
        l.contains("WARNING") && l.contains("it leaves the data from") && l.contains("GHz"),
        "{l}"
    );
    let v = real(&r.plots[0], "v(out)");
    assert!(v.iter().all(|v| v.abs() < 1.5));

    // not enough, and outside of what the key allows
    let e = fails(&deck("maxerr=0.029", ".tran 5n"));
    assert!(e.contains(&format!("; maxerr={value} ")), "{e}");
    for bad in ["0.2", "0.005"] {
        let e = fails(&deck(&format!("maxerr={bad}"), ".tran 5n"));
        assert!(
            e.contains("0.01 to 0.1") && e.contains("0.03 is the rule"),
            "{e}"
        );
    }
    // the other analyses use the file
    let ac = |key: &str| {
        let r = run(&deck(key, ".ac lin 50 10meg 6g"), &[]);
        assert!(!r.log.contains("misses"), "{}", r.log);
        r.plots[0].clone()
    };
    assert_eq!(ac("").cols, ac("maxerr=0.1").cols);
}

/// A passive part whose data has 2 % too much runs in `.tran` with a model without gain, also if the row at
/// 0 Hz has it too; the log says what was taken, and `active=1` keeps the data as they are.
#[test]
fn a_passive_part_with_gain_in_its_data() {
    let dir = Dir::new();
    for zero in [1.0, 1.02] {
        let mut text = format!("# MHZ S RI R 50\n0 0 0 {zero} 0 {zero} 0 0 0\n");
        for k in 1..=100 {
            // a line of 50 ohm, 0.3 ns
            let f = 0.03 * f64::from(k);
            let a = -std::f64::consts::TAU * 0.3 * f;
            let (re, im) = (1.02 * fs_libm::cos(a), 1.02 * fs_libm::sin(a));
            text += &format!("{} 0 0 {re} {im} {re} {im} 0 0\n", 30 * k);
        }
        let file = dir.write("gain.s2p", &text);
        let deck = |key: &str| {
            let el = format!(".snp F \"{file}\" {key}\nX1 in out F");
            bench(&el, "0.5n", "50", ".tran 5n")
        };
        let r = run(&deck(""), &[]);
        assert!(
            r.log.contains("an error in the data of a passive part"),
            "{}",
            r.log
        );
        let v = real(&r.plots[0], "v(out)");
        assert!(v.iter().all(|v| v.abs() < 0.75), "{v:?}");
        let e = fails(&deck("maxerr=0.01"));
        assert!(e.contains("no model for .tran"), "{e}");
    }
}

/// A cable whose measured transmission is a little above 1 at most frequencies: its corrected model is
/// within 1e-6 of a lossless one at many places. Between loads of 100 times its impedance a pulse runs to
/// and fro some hundred times, so any gain left over adds up. At no time have the loads got more energy
/// than the source gave.
#[test]
fn an_almost_lossless_file_gives_no_energy() {
    let dir = Dir::new();
    for by in [1.005, 1.02] {
        let mut text = String::from("# HZ S RI R 50\n");
        for k in 0..=500 {
            let f = 2e6 * f64::from(k);
            let a = -std::f64::consts::TAU * 1e-8 * f;
            let x = f / 2e9;
            let (si, co) = (fs_libm::sin(a), fs_libm::cos(a));
            let g = by / (1.0 + x * x);
            let (re, im) = (g * (co + x * si), g * (si - x * co));
            text += &format!("{f} 0 0 {re:.12} {im:.12} {re:.12} {im:.12} 0 0\n");
        }
        let file = dir.write(&format!("cable{by}.s2p"), &text);
        let load = 5e3;
        let deck = format!(
            "* cable\nI1 0 a PULSE(0 20m 1n 0.5n 0.5n 3n)\nRa a 0 {load}\nRb b 0 {load}\n\
             .snp F \"{file}\" maxerr=0.03\nX1 a b F\n.tran 0 6u 0 50p\n.end\n"
        );
        let r = run(&deck, &[]);
        let p = &r.plots[0];
        let (t, a, b, i) = (
            real(p, "time"),
            real(p, "v(a)"),
            real(p, "v(b)"),
            real(p, "i(i1)"),
        );
        let (mut given, mut used, mut most) = (0.0, 0.0, 0.0);
        for k in 1..t.len() {
            let h = t[k] - t[k - 1];
            let mean = |x: &[f64]| 0.5 * (x[k] + x[k - 1]);
            given += h * mean(a) * mean(i);
            used += h * (mean(a) * mean(a) + mean(b) * mean(b)) / load;
            most = fs_spec::fmax(most, used / given);
        }
        assert!(given > 1e-12, "{given:e}");
        // nearly all of it arrives, and never more than all
        assert!(most < 1.0 + 1e-5, "{by}: {most}");
        assert!(most > 0.5, "{by}: {most}");
        println!("{by}: {most} of {given:e} J");
    }
}

/// A ladder with a resonance about every 100 MHz, 16 points per decade up to 3 GHz. The model says from where on
/// the points are too far apart, in one line; `.ac` alone keeps its own.
#[test]
fn points_too_far_apart_are_said_once() {
    let dir = Dir::new();
    let node = |k: usize| match k {
        0 => "a".to_string(),
        16 => "b".to_string(),
        k => format!("n{k}"),
    };
    let ladder: String = (1..17)
        .map(|k| {
            let (a, b) = (node(k - 1), node(k));
            format!("L{k} {a} {b} 1n Rser=0.02\nC{k} {b} 0 40p\n")
        })
        .collect();
    let f = dir.file_of(
        "ladder",
        &format!("* t\nV1 a 0 AC 1 Rser=50\n{ladder}V2 b 0 0 Rser=50\n.net V1 V2\n.ac dec 16 1meg 3g\n.end\n"),
    );
    let said = |tran: &str| {
        let r = run(
            &bench(
                &format!(".snp T \"{f}\" dc=thru\nX1 in out T"),
                "1n",
                "50",
                tran,
            ),
            &[],
        );
        let lines = r
            .log
            .lines()
            .filter(|l| l.contains("the points are too far apart"));
        lines.map(str::to_string).collect::<Vec<_>>()
    };
    let l = said(".tran 10n");
    assert!(l.len() == 1 && l[0].contains("apart from about"), "{l:?}");
    let l = said(".ac dec 5 1meg 1g");
    assert!(l.len() == 1 && l[0].contains("apart near"), "{l:?}");
}
