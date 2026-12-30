//! S-parameter features against values worked out by hand (to): every case here gave a
//! wrong number without a word in 1.1.0. The closed forms stand next to each test.

#![allow(clippy::disallowed_methods)] // closed forms in std f64 (test only)

mod common;
use fs_spec::OutputTimeout as _;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-e2e-right-{name}-{}", common::tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn file(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }
    fn command(&self, args: &[&str]) -> (i32, String, String) {
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(args)
            .current_dir(&self.0)
            .output_timeout()
            .expect("spawn fastspice");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
    /// The `.log` of a deck.
    fn log(&self, text: &str, more: &[&str]) -> String {
        self.file("deck.cir", text);
        let args: Vec<&str> = ["-b", "deck.cir"].iter().chain(more).copied().collect();
        let (code, _, err) = self.command(&args);
        assert_eq!(code, 0, "{err}\n{text}");
        fs_out::log::decode_log(&std::fs::read(self.0.join("deck.log")).unwrap())
    }
    fn json(&self, args: &str) -> Value {
        let all: Vec<&str> = (["analyze", "sparam"].into_iter())
            .chain(args.split_whitespace())
            .chain(["--json"])
            .collect();
        let (code, out, err) = self.command(&all);
        assert_eq!(code, 0, "{args}: {err}");
        serde_json::from_str(&out).unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The number of `.meas` result `name`: `name: expr=1.5 at 1` or `=(1.5dB,0°)`.
#[track_caller]
fn measured(log: &str, name: &str) -> f64 {
    let line = (log.lines())
        .find(|l| l.starts_with(&format!("{name}: ")))
        .unwrap_or_else(|| panic!("no {name} in\n{log}"));
    let v = line.split_once('=').unwrap().1;
    let v = v.trim_start_matches('(').split([' ', ',']).next().unwrap();
    let number = |t: &str| t.parse::<f64>().unwrap_or_else(|_| panic!("{line}"));
    match v.strip_suffix("dB") {
        Some(db) => 10f64.powf(number(db) / 20.0),
        None => number(v),
    }
}

#[track_caller]
fn close(a: f64, b: f64, rel: f64) {
    assert!((a - b).abs() <= rel * b.abs(), "{a:e}, right is {b:e}");
}

fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or(f64::NAN)
}

/// `points` rows of a two-port from `s(f)`, all `[re, im]` in the order 11 21 12 22.
fn table(points: impl Iterator<Item = f64>, mut s: impl FnMut(f64) -> [[f64; 2]; 4]) -> String {
    points
        .map(|f| {
            let row: Vec<String> = (s(f).iter().flatten()).map(|x| format!("{x:e}")).collect();
            format!("{f:e} {}\n", row.join(" "))
        })
        .collect()
}

/// An ideal line of 64 ohm and 7.5 ns has no connection to ground: between two resistors of
/// 2^26 ohm at 1 V the far end has 0.5 V at all times (0.3333 V in 1.1.0: 67 Mohm to ground).
#[test]
fn an_ideal_line_leaks_nothing() {
    let d = Dir::new("leak");
    let s = |f: f64| {
        let p = -std::f64::consts::TAU * f * 7.5e-9;
        let t = [p.cos(), p.sin()];
        [[0.0; 2], t, t, [0.0; 2]]
    };
    let text = table((0..=200).map(|k| 5e6 * f64::from(k)), s);
    d.file("l.s2p", &format!("# Hz S RI R 64\n{text}"));
    let deck = "* a divider\n.snp TL \"l.s2p\"\nVs s 0 1\nRs s p 67108864\nX1 p q TL\n\
                Rl q 0 67108864\n.tran 0 100n 0 0.5n\n.meas tran v1 FIND V(q) AT=1n\n\
                .meas tran v2 FIND V(q) AT=99n\n.end\n";
    let log = d.log(deck, &[]);
    assert!(log.contains("real delay"), "{log}");
    close(measured(&log, "v1"), 0.5, 1e-6);
    close(measured(&log, "v2"), 0.5, 1e-6);
    assert!(log.contains("nothing to ground"), "{log}");
    assert!(!log.contains("no passive model without loss"), "{log}");
}

const PAD: &str = "0 0 .5 0 .5 0 0 0";

fn pad(noise: &str) -> String {
    let rows: String = (0..=10).map(|k| format!("{k} {PAD}\n")).collect();
    format!("# MHz S RI R 50\n{rows}{noise}")
}

/// The density at the matched output of a two-port behind 50 ohm at 290 K, with a noiseless load.
fn output_noise(file: &str, card: &str) -> String {
    format!(
        "* output noise\n.snp A \"{file}\" {card}\nVs s 0 AC 1\nRs s p 50\nX1 p q A\nGl q 0 q 0 0.02\n\
         .temp 16.85\n.noise V(q) Vs lin 3 1meg 3meg\n.meas noise density FIND V(onoise) AT=2meg\n.end\n"
    )
}

const KT: f64 = 1.3806503e-23 * 290.0;

/// `S21 = 0.5`, `S12 = 1.00005`, `active=1`: nothing is known about its noise, so the output has
/// that of the source alone, `0.5 sqrt(50 k T)`, a lower bound with a warning (1.1.0: twice that, the
/// noise of a passive pad).
#[test]
fn active_means_active() {
    let d = Dir::new("active");
    let rows: String = (0..=4)
        .map(|k| format!("{k} 0 0 .5 0 1.00005 0 0 0\n"))
        .collect();
    d.file("a.s2p", &format!("# MHz S RI R 50\n{rows}"));
    let alone = 0.5 * (50.0 * KT).sqrt();
    let log = d.log(&output_noise("a.s2p", "active=1"), &[]);
    close(measured(&log, "density"), alone, 1e-5);
    assert!(log.contains("lower bounds"), "{log}");
    // the model made with active=1 knows it too
    let (code, _, err) = d.command(&["snp", "a.s2p", "-o", "a.fsmodel", "active=1"]);
    assert_eq!(code, 0, "{err}");
    let log = d.log(&output_noise("a.fsmodel", ""), &[]);
    close(measured(&log, "density"), alone, 1e-5);
    assert!(log.contains("lower bounds"), "{log}");
    // without the key the gain is within the measurement error: kT (1 - 0.25) of the pad as well
    let log = d.log(&output_noise("a.s2p", ""), &[]);
    close(measured(&log, "density"), (50.0 * KT).sqrt(), 1e-4);
}

/// A buffer without reverse transmission, `active=1`: no noise of its own (NF 0 dB; as a passive part 3.09 dB
/// for `S21` = 0.7071 and `Rn` = 12.9 ohm for 1), and its gain of 1.005 stays in `.tran`, also with `dc=` (1.1.0: cut
/// to 1, and `dc=` was refused). At matched ends the output is `S21 V/2`.
#[test]
fn an_active_buffer() {
    let d = Dir::new("buffer");
    for s21 in ["0.707107", "1", "1.005"] {
        let row = format!("0 0 {s21} 0 0 0 0 0");
        let rows: String = (1..=20).map(|k| format!("{k} {row}\n")).collect();
        d.file("b.s2p", &format!("# MHZ S RI R 50\n{rows}"));
        let card = format!("* b\n.snp B \"b.s2p\" active=1 dc=(0,0,{s21},0)\nX1 in out B\n");
        let log = d.log(
            &format!(
                "{card}V1 in 0 AC 1 Rser=50\nV2 out 0 Rser=50\n.net V1 V2 noise=1\n.ac lin 1 10meg 10meg\n\
                 .meas ac nf FIND mag(NF(v1)) AT=10meg\n.meas ac r FIND mag(Rn(v1)) AT=10meg\n.end\n"
            ),
            &[],
        );
        assert!(
            measured(&log, "nf").abs() < 1e-9 && measured(&log, "r").abs() < 1e-9,
            "{log}"
        );
        assert!(log.contains("lower bounds"), "{log}");
        let log = d.log(
            &format!(
                "{card}V1 s 0 PULSE(0 2 0 200n 200n 5u 20u)\nR1 s in 50\nR2 out 0 50\n.tran 0 3u 0 10n\n\
                 .meas tran v FIND V(out) AT=2.5u\n.end\n"
            ),
            &[],
        );
        close(measured(&log, "v"), s21.parse().unwrap(), 1e-6);
    }
}

/// NFmin = -3 dB is impossible. The pad then has the noise of a passive part at 290 K,
/// `k T (1 - 0.25)`, together with the source `sqrt(50 k T)` (1.1.0: half of it, no word).
#[test]
fn impossible_noise_data_are_left_out() {
    let d = Dir::new("impossible");
    for (nf, gopt, rn, good) in [
        ("-3.010299956639812", "0", "4", false),
        // a large Rn made room for anything
        ("-0.5", "0.3", "400", false),
        ("-0.02", "0", "4", false),
        // a pad at 290 K: NFmin = 6.0206 dB, Rn: N = excess = 3, so Rn = 3/4 of 50 ohm
        ("6.0206", "0", "0.75", true),
    ] {
        d.file(
            "p.s2p",
            &pad(&format!("1 {nf} {gopt} 0 {rn}\n4 {nf} {gopt} 0 {rn}\n")),
        );
        let log = d.log(&output_noise("p.s2p", ""), &[]);
        close(measured(&log, "density"), (50.0 * KT).sqrt(), 1e-4);
        assert_eq!(log.contains("no real two-port"), !good, "{nf}: {log}");
        assert_eq!(log.contains("NFmin is below 0 dB"), !good, "{log}");
    }
}

/// the noise figure in `.net` of an amplifier `S21 = 2` with a noise block. `Rn` = 14.6 ohm is 4 % less than
/// `NFmin` = 3 dB and `Gopt` = 0.1 need (`Rn >= 50 (F - 1) |1 + G|^2 / (4 (1 - |G|^2))` = 15.205 ohm). The nearest noise
/// matrix has NFmin = 3.0029 dB, Gopt = 0.0924, Rn = 14.996 ohm (1.1.0: Gopt = 0, Rn = 12.56 ohm, no word). `NFmin` =
/// -0.15 dB and `Gopt` = 2 are impossible: noiseless with a warning (1.1.0: 0 dB; 1.027 dB and `Gopt` = 0.5).
#[test]
fn nearly_possible_noise_data() {
    let d = Dir::new("lange");
    let run = |noise: &str| {
        let s = "0 0 2 0 0 0 0 0";
        d.file(
            "a.s2p",
            &format!(
                "# MHZ S RI R 50\n10 {s}\n30 {s}\n100 {s}\n300 {s}\n10 {noise}\n300 {noise}\n"
            ),
        );
        let log = d.log(
            "* l\n.snp A \"a.s2p\" active=1\nV1 in 0 AC 1 Rser=50\nV2 out 0 Rser=50\nX1 in out A\n\
             .net V1 V2 noise=1\n.ac lin 1 100meg 100meg\n.meas ac nf FIND mag(NFmin(v1)) AT=100meg\n\
             .meas ac g FIND mag(Gopt(v1)) AT=100meg\n.meas ac r FIND mag(Rn(v1)) AT=100meg\n.end\n",
            &[],
        );
        let v = ["nf", "g", "r"].map(|n| measured(&log, n));
        (log, v)
    };
    // e = Fmin - 1, n = 4 (Rn/50)/|1 + G|^2: the matrix [[a, x], [x, b]] without its negative eigenvalue m
    let (e, n) = (10f64.powf(0.3) - 1.0, 4.0 * 0.292 / 1.21);
    let (a, b, x) = (e + n * 0.01, n - e, -n * 0.1);
    let w = ((a - b).powi(2) + 4.0 * x * x).sqrt();
    let (m, h) = (0.5 * (a + b - w), 0.5 * (a + b + w));
    assert!(m < -0.03);
    // the rest is h v v^T with v = (x, h - a)/|v|
    let q = x * x + (h - a).powi(2);
    let (a, b, x) = (h * x * x / q, h * (h - a).powi(2) / q, h * x * (h - a) / q);
    let r = ((a + b).powi(2) - 4.0 * x * x).sqrt();
    let right = [
        10.0 * (1.0 + 0.5 * (a - b + r)).log10(),
        (2.0 * x / (a + b + r)).abs(),
        50.0 * (a + b - 2.0 * x) / 4.0,
    ];
    for (v, near) in right.iter().zip([3.0029, 0.0924, 14.996]) {
        assert!((v / near - 1.0).abs() < 1e-3, "{v}");
    }
    let (log, v) = run("3.0 0.1 0 0.292");
    assert!(log.contains("the nearest ones"), "{log}");
    for (v, right) in v.iter().zip(right) {
        close(*v, right, 1e-4);
    }
    // possible: as in the file
    let (log, v) = run("3.0 0.1 0 0.32");
    assert!(!log.contains("two-port can have"), "{log}");
    for (v, right) in v.iter().zip([3.0, 0.1, 16.0]) {
        close(*v, right, 1e-4);
    }
    for (row, why) in [
        ("-0.15 0 0 0.5", "NFmin is below 0 dB"),
        ("0.0 2.0 0 0.2", "|Gopt| is not below 1"),
    ] {
        let (log, v) = run(row);
        assert!(log.contains(why) && log.contains("lower bounds"), "{log}");
        assert!(v[0].abs() < 1e-6 && v[2].abs() < 1e-6, "{v:?}");
    }
}

/// in `analyze sparam`: no noise figure from impossible data (1.1.0: -1.798 dB, no word).
#[test]
fn no_noise_figure_from_impossible_data() {
    let d = Dir::new("bad");
    d.file(
        "b.s2p",
        "# MHZ S RI R 50\n1000 0 0 2 0 0 0 0 0\n1000 -1.0 0 0 -0.1\n",
    );
    let j = d.json("b.s2p --gs 0.5,0");
    let text = j.to_string();
    assert!(text.contains("no real two-port"), "{text}");
    assert!(!text.contains("-1.79"), "{text}");
}

/// a pad of 6 dB at 77 K: `F = 1 + (77/290) (10^0.6 - 1)` = 2.5322 dB, `Rn = 50 * 0.24758` as in
/// the file, 12.379 ohm, from the model made of the file too (1.1.0: 6.1124 dB and 48.26 ohm, no word).
#[test]
fn a_model_file_keeps_the_noise_of_a_cold_pad() {
    let d = Dir::new("pad77");
    let row = "0 0 0.501187 0 0.501187 0 0 0";
    let rows: String = ["10", "30", "100", "300", "1000"]
        .iter()
        .map(|f| format!("{f} {row}\n"))
        .collect();
    d.file(
        "p.s2p",
        &format!("# MHZ S RI R 50\n{rows}10 2.5322 0 0 0.24758\n1000 2.5322 0 0 0.24758\n"),
    );
    let (code, _, err) = d.command(&["snp", "p.s2p", "-o", "p.fsmodel"]);
    assert_eq!(code, 0, "{err}");
    for file in ["p.s2p", "p.fsmodel"] {
        let log = d.log(
            &format!(
                "* p\n.snp P \"{file}\"\nV1 in 0 AC 1 Rser=50\nV2 out 0 Rser=50\nX1 in out P\n\
                 .net V1 V2 noise=1\n.ac lin 1 100meg 100meg\n.meas ac nf FIND mag(NF(v1)) AT=100meg\n\
                 .meas ac r FIND mag(Rn(v1)) AT=100meg\n.end\n"
            ),
            &[],
        );
        close(measured(&log, "nf"), 2.5322, 1e-4);
        close(measured(&log, "r"), 12.379, 1e-4);
    }
}

/// The same pad at 290/3 K: `F = 1 + 3/3 = 2`, 3.0103 dB, from the file and from the model made of
/// it (1.1.0: 6.0206 dB from the model).
#[test]
fn a_model_file_keeps_the_noise() {
    let d = Dir::new("cold");
    let nf = 10.0 * 2f64.log10();
    d.file("c.s2p", &pad(&format!("1 {nf} 0 0 .25\n4 {nf} 0 0 .25\n")));
    let (code, _, err) = d.command(&["snp", "c.s2p", "-o", "c.fsmodel"]);
    assert_eq!(code, 0, "{err}");
    let log = d.log(
        "* two pads\n.snp F \"c.s2p\"\n.snp M \"c.fsmodel\"\nV1 a 0 AC 1 Rser=50\nV2 b 0 Rser=50\n\
         V3 c 0 Rser=50\nV4 d 0 Rser=50\nX1 a b F\nX2 c d M\n.temp 16.85\n.net V1 V2 noise=1\n\
         .net V3 V4 noise=1\n.ac lin 3 1meg 3meg\n.meas ac f FIND mag(NF(v1)) AT=2meg\n\
         .meas ac m FIND mag(NF(v3)) AT=2meg\n.end\n",
        &[],
    );
    // NF in dB, which the log gives in dB again
    close(measured(&log, "f"), nf, 1e-5);
    close(measured(&log, "m"), nf, 1e-5);
}

/// Resistors only, both ports nearly open: K = 198.999999802, Gmax = -25.9988033 dB (0 and
/// 0 dB in 1.1.0). More cases in fs-sparam.
#[test]
fn stability_next_to_an_open() {
    let d = Dir::new("open");
    let row = ".999999999 0 1e-10 0 1e-10 0 .999999999 0";
    d.file("o.s2p", &format!("# MHz S RI R 50\n1 {row}\n2 {row}\n"));
    let j = d.json("o.s2p");
    let c = &j["runs"][0]["data"];
    for k in 0..2 {
        close(num(&c["K"][k]), 198.999999802, 2e-7);
        close(num(&c["MAG_db"][k]), -25.9988033, 1e-7);
        close(num(&c["Gmax_db"][k]), -25.9988033, 1e-7);
        assert!(num(&c["mu1"][k]) > 1.0);
    }
}

/// Series L, then a shunt R at 290 K. The noise current of R, referred to the input:
/// `F = 1 + |Zs + jX|^2 / (R Re Zs)`. NF of the matched source is right in the run; the four parameters
/// lose it when X is small, and then no other source has a number (1.1.0: 0 dB).
#[test]
fn noise_figure_next_to_a_shunt() {
    let d = Dir::new("shunt");
    let mut seed = 1947u64;
    let mut random = |a: f64, b: f64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        a * (b / a).powf((seed >> 11) as f64 / (1u64 << 53) as f64)
    };
    let mut lost = 0;
    for k in 0..20 {
        let (z, r) = (random(20.0, 200.0), random(5.0, 500.0));
        // X from far below the last digit to the size of the impedances
        let x = if k == 0 { 0.0 } else { z * random(1e-12, 1.0) };
        let (f, tau) = (1e3, std::f64::consts::TAU);
        // without the inductor both ports are at one node
        let (node, l) = if k == 0 {
            ("a", String::new())
        } else {
            ("b", format!("L1 a b {:e} Rser=0", x / (tau * f)))
        };
        d.log(
            &format!(
                "* shunt\nV1 a 0 AC 1 Rser={z}\nV2 {node} 0 Rser={z}\n{l}\nR1 {node} 0 {r}\n\
                 .temp 16.85\n.net V1 V2 noise=1\n.ac list {f}\n.end\n"
            ),
            &["--raw-double"],
        );
        let nf = |zs: [f64; 2]| {
            let (a, b) = (zs[0], zs[1] + x);
            10.0 * (1.0 + (a * a + b * b) / (r * zs[0])).log10()
        };
        let j = d.json("deck.raw");
        close(num(&j["runs"][0]["noise"]["NF_db"][0]), nf([z, 0.0]), 1e-6);
        // Gs = 0.5 at 60 degrees: Zs = z (1 + G) / (1 - G)
        let (a, b) = (0.25, 0.75f64.sqrt() / 2.0);
        let q = (1.0 - a) * (1.0 - a) + b * b;
        let zs = [z * (1.0 - a * a - b * b) / q, z * 2.0 * b / q];
        let j = d.json("deck.raw --gs 0.5,60");
        let v = &j["runs"][0]["noise"]["NF_db"][0];
        let said = j["runs"][0]["notices"]
            .to_string()
            .contains("do not contain the noise");
        println!("{k}: X/Z {:.1e}: {v}, right {:e}", x / z, nf(zs));
        if v.is_null() {
            assert!(said && x < 1e-4 * z, "{k}: {}", x / z);
            lost += 1;
        } else {
            // 1e-3 dB at the matched source is what is accepted
            close(num(v), nf(zs), 2e-3);
            assert!(!said);
        }
    }
    assert!((2..19).contains(&lost), "{lost}");
}

/// A line in the references 2.5 and 1000 ohm, a little unlike at its ends, so that S22 is 0.0401 at
/// 50 MHz. The model was held against the data with 2.5 ohm at both ports: 0.0004 there, and an error of
/// 0.036 reported as 0.0044. Now a model within 0.01 is one in the references of the file.
#[test]
fn the_error_of_a_line_is_that_of_its_file() {
    let d = Dir::new("skew");
    // 5 ns, 50 ohm, loss 0.0004 Np; r, t in 2.5 ohm; S11 = r + e, S22 = r - e, e = 0.004 t
    let s = |f: f64| {
        type C = [f64; 2];
        let mul = |a: C, b: C| [a[0] * b[0] - a[1] * b[1], a[0] * b[1] + a[1] * b[0]];
        let sub = |a: C, b: C| [a[0] - b[0], a[1] - b[1]];
        let k = |a: C, k: f64| [a[0] * k, a[1] * k];
        let div = |a: C, b: C| k(mul(a, [b[0], -b[1]]), 1.0 / (b[0] * b[0] + b[1] * b[1]));
        let p = -std::f64::consts::TAU * f * 5e-9;
        let h = k([p.cos(), p.sin()], (-0.0004f64).exp());
        let g = (50.0 - 2.5) / 52.5;
        let den = sub([1.0, 0.0], k(mul(h, h), g * g));
        let r = div(k(sub([1.0, 0.0], mul(h, h)), g), den);
        let t = div(k(h, 1.0 - g * g), den);
        let (a, e) = (sub(r, k(t, -0.004)), sub(r, k(t, 0.004)));
        // port 2 from 2.5 to 1000 ohm: gamma = 399/401
        let q = (1000.0 - 2.5) / 1002.5;
        let den = sub([1.0, 0.0], k(e, q));
        let s22 = div(sub(e, [q, 0.0]), den);
        let s21 = div(k(t, (1.0f64 - q * q).sqrt()), den);
        let s11 = sub(a, k(div(mul(t, t), den), -q));
        [s11, s21, s21, s22]
    };
    let f = (0..=1061).map(|k| 1e9 / 2020.0 * f64::from(k));
    let text = table(f, s);
    d.file(
        "k.s2p",
        &format!(
            "[Version] 2.0\n# Hz S RI R 2.5\n[Number of Ports] 2\n[Two-Port Data Order] 21_12\n\
             [Number of Frequencies] 1062\n[Reference] 2.5 1000\n[Network Data]\n{text}[End]\n"
        ),
    );
    let want = {
        let v = s(5e7)[3];
        v[0].hypot(v[1])
    };
    close(want, 0.0401, 2e-2);
    let (code, _, err) = d.command(&["snp", "k.s2p", "-o", "k.fsmodel", "maxerr=0.01"]);
    println!("{code}: {err}");
    if code != 0 {
        // no model is an answer too
        assert!(err.contains("error"), "{err}");
        return;
    }
    let log = d.log(
        "* the model\n.snp TL \"k.fsmodel\"\nV1 p 0 AC 1 Rser=2.5\nV2 q 0 Rser=1000\nX1 p q TL\n\
         .net V1 V2\n.ac list 50meg\n.meas ac refl FIND mag(S22(v1)) AT=50meg\n.end\n",
        &[],
    );
    let got = measured(&log, "refl");
    assert!((got - want).abs() < 0.01, "{got} {want}\n{log}");
}

/// `m = f11 + f12 f21 d / (1 - f22 d)`, so an error of `m` grows by `|1 - f22 d|^2 / |f12 f21|`: 196
/// for a short behind this fixture (1.1.0: 64, and no notice).
#[test]
fn amplification_of_a_reflecting_fixture() {
    let d = Dir::new("amplify");
    d.file(
        "m.s1p",
        "# MHz S RI R 50\n1 -.7589285714285714 0\n2 -.7589275714285714 0\n",
    );
    let row = "-.75 0 .125 0 .125 0 .75 0";
    d.file("f.s2p", &format!("# MHz S RI R 50\n1 {row}\n2 {row}\n"));
    let j = d.json("m.s1p --deembed 1=f.s2p");
    let r = &j["runs"][0];
    close(num(&r["deembed"]["max_amplification"]), 196.0, 1e-6);
    assert!(r["notices"].to_string().contains("enlarges errors"), "{r}");
    // the change itself
    let back = |k: usize| {
        let z = num(&r["data"]["Zin1_re_ohm"][k]);
        (z - 50.0) / (z + 50.0)
    };
    close((back(1) - back(0)) / 1e-6, 196.0, 1e-3);
}

/// S11 turns by 90 degrees from step to step, the others are constant: nothing is known about the
/// only one that moves (1.1.0: 100 %, PASS).
#[test]
fn a_coarse_reflection_is_not_causal() {
    let d = Dir::new("coarse");
    let rest = ".125 0 .125 0 .125 0";
    d.file(
        "c.s2p",
        &format!("# MHz S RI R 50\n1 .25 0 {rest}\n2 0 .25 {rest}\n3 -.25 0 {rest}\n"),
    );
    let j = d.json("c.s2p");
    let list = j["runs"][0]["checks"]["list"].as_array().unwrap();
    let c = list.iter().find(|c| c["name"] == "causality").unwrap();
    assert_eq!(c["verdict"], "undecided");
    assert!(c["text"].to_string().contains("1 of 4"), "{c}");
    let (_, out, _) = d.command(&["analyze", "sparam", "c.s2p", "--require", "causality"]);
    let line = out.lines().find(|l| l.contains("causality=")).unwrap();
    assert!(
        line.contains("not decided") && !line.contains("PASS"),
        "{line}"
    );
}

/// The second point is a full notch: |S21| = 0, |S11| = 1 (1.1.0 left it out: -6 dB and VSWR 1).
#[test]
fn a_notch_is_the_minimum() {
    let d = Dir::new("notch");
    d.file(
        "n.s2p",
        "# MHz S RI R 50\n1 0 0 .5 0 .5 0 0 0\n2 1 0 0 0 0 0 1 0\n",
    );
    let (_, out, _) = d.command(&["analyze", "sparam", "n.s2p"]);
    for want in [
        "min S21_db=-inf AT 2e6",
        "min S11_db=-inf AT 1e6",
        "max VSWR1=inf AT 2e6",
        "max S21_db=-6.02",
    ] {
        assert!(out.contains(want), "{want}: {out}");
    }
    let r = &d.json("n.s2p")["runs"][0]["range"];
    assert!(
        r["S21_db"]["min"].is_null() && r["S21_db"]["f_min"] == 2e6,
        "{r}"
    );
    assert!(
        r["VSWR1"]["max"].is_null() && r["VSWR1"]["f_max"] == 2e6,
        "{r}"
    );
}

/// S of a part to ground between two ports: `Z = r - j/(2 pi f c)`, reference resistances `r1`, `r2`.
/// `S = 2 Z/(Z + P) u u^T - I`, `P = r1 r2/(r1 + r2)`, `u = (sqrt(P/r1), sqrt(P/r2))`.
fn to_ground(f: f64, r: f64, c: f64, r1: f64, r2: f64) -> [[f64; 2]; 4] {
    let x = -1.0 / (std::f64::consts::TAU * f * c);
    let p = r1 * r2 / (r1 + r2);
    let d = (r + p) * (r + p) + x * x;
    let k = [(r * (r + p) + x * x) / d, x * p / d];
    let e = |u: f64, one: f64| [2.0 * u * k[0] - one, 2.0 * u * k[1]];
    let t = e(p / (r1 * r2).sqrt(), 0.0);
    [e(p / r1, 1.0), t, t, e(p / r2, 1.0)]
}

/// 10 uF with 5 mohm to ground, measured from 10 MHz on: open at 0 Hz, so the rail has its 5 V, and a
/// step charges it with 1 ohm * 10 uF (1.1.0: 24.9 mV, a resistor of 5 mohm, and "0.000 ohm" as the only word).
#[test]
fn a_large_capacitor_is_open() {
    let d = Dir::new("cap10u");
    let rows = table([1e7, 2e7, 4e7, 8e7].into_iter(), |f| {
        to_ground(f, 5e-3, 10e-6, 50.0, 50.0).map(|x| x.map(|x| (x * 1e7).round() * 1e-7))
    });
    d.file("c.s2p", &format!("# Hz S RI R 50\n{rows}"));
    let deck = |v: &str, run: &str| {
        format!("* rail\n.snp C \"c.s2p\"\nVs s 0 {v}\nRs s rail 1\nX1 rail nc C\n{run}\n.end\n")
    };
    let log = d.log(&deck("5", ".op\n.meas op v max V(rail)"), &[]);
    close(measured(&log, "v"), 5.0, 1e-9);
    assert!(log.contains("nothing to ground"), "{log}");
    let step = deck(
        "PULSE(0 1 0 10n 10n 1 2)",
        ".tran 0 20u 0 20n\n.meas tran v FIND V(rail) AT=10u",
    );
    // the edge counts from its middle; the capacitor starts at 0
    let t: f64 = (10e-6 - 5e-9) / (1.005 * 10e-6);
    let log = d.log(&step, &[]);
    close(measured(&log, "v"), 1.0 - (-t).exp() / 1.005, 2e-3);
    // 7 uF with a digit less: the rise could be an error of the measurement: 5 mohm, and the log says what it may be
    let rows = table([1e7, 2e7, 4e7, 8e7].into_iter(), |f| {
        to_ground(f, 5e-3, 7e-6, 50.0, 50.0).map(|x| x.map(|x| (x * 1e6).round() * 1e-6))
    });
    d.file("c.s2p", &format!("# Hz S RI R 50\n{rows}"));
    let log = d.log(&deck("5", ".op"), &[]);
    assert!(log.contains("as with a capacitor of about 7.0"), "{log}");
    assert!(log.contains("ports 1, 2 to ground"), "{log}");
    // a resistor of 5 mohm stays one, and the log says that it goes to ground
    let rows = table([1e7, 2e7, 4e7, 8e7].into_iter(), |f| {
        to_ground(f, 5e-3, 1e9, 50.0, 50.0)
    });
    d.file("c.s2p", &format!("# Hz S RI R 50\n{rows}"));
    let log = d.log(&deck("5", ".op\n.meas op v max V(rail)"), &[]);
    close(measured(&log, "v"), 5.0 * 5e-3 / 1.005, 1e-4);
    assert!(log.contains("ports 1, 2 to ground: 5.000 mohm"), "{log}");
}

/// 1 mohm and 1 nH in series, measured with noise of 7e-5: the row at 0 Hz tells the resistance to 7 mohm.
/// The log says so in .op and .tran (1.1.0: the value alone); without noise there is nothing to say.
#[test]
fn noise_hides_a_milliohm() {
    let d = Dir::new("milliohm");
    let file = |noise: f64| {
        let mut seed = 5u64;
        let mut rnd = || {
            let mut sum = -6.0;
            for _ in 0..12 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                sum += (seed >> 11) as f64 / (1u64 << 53) as f64;
            }
            sum * noise
        };
        let f = (0..=400).map(|k| 1e6 * f64::from(k));
        let rows = table(f, |f| {
            // S11 = z/(100 + z), S21 = 1 - S11
            let (r, x) = (1e-3, std::f64::consts::TAU * f * 1e-9);
            let d = (100.0 + r) * (100.0 + r) + x * x;
            let (re, im) = ((r * (100.0 + r) + x * x) / d, 100.0 * x / d);
            [[re, im], [1.0 - re, -im], [1.0 - re, -im], [re, im]].map(|v| v.map(|v| v + rnd()))
        });
        format!("# Hz S RI R 50\n{rows}")
    };
    let deck = |run: &str| {
        format!(
            "* sense\n.snp R \"r.s2p\"\nI1 0 a PULSE(1 2 1u 100n 100n 1 2)\nX1 a b R\nR1 b 0 1\n{run}\n.end\n"
        )
    };
    let says = "the noise of the data hides how large a small resistance is at 0 Hz: port 1 to 2: ";
    for run in [".op", ".tran 0 2u"] {
        d.file("r.s2p", &file(7e-5));
        let log = d.log(&deck(run), &[]);
        let one = run == ".tran 0 2u" && log.contains("averaged with the low end");
        assert!(log.contains(says) || one, "{run}: {log}");
        assert!(run == ".op" || log.contains(" mohm +- "), "{run}: {log}");
        d.file("r.s2p", &file(0.0));
        let log = d.log(&deck(run), &[]);
        assert!(!log.contains("the noise"), "{run}: {log}");
    }
    // The report of a study at the terminal has the WARNINGs of the models of its runs
    d.file("r.s2p", &file(7e-5));
    d.file("a.cir", &deck(".tran 0 2u\n.meas tran vm max V(b)"));
    let goal = "[goal]\nvm = { min = 0.5, max = 3 }\n";
    d.file(
        "a.toml",
        &format!("deck = \"a.cir\"\n[tolerance]\nR1 = \"1%\"\n{goal}"),
    );
    d.file(
        "o.toml",
        &format!("deck = \"a.cir\"\n[param]\nR1 = {{ min = 0.9, max = 1.1 }}\n{goal}"),
    );
    for args in [["tol", "a.toml"], ["opt", "o.toml"]] {
        let (_, out, err) = d.command(&args);
        assert!(
            out.contains(" runs have a WARNING, first run 0: "),
            "{args:?}: {out}\n{err}"
        );
        assert!(
            out.contains("small resistance is at 0 Hz") || out.contains("low end"),
            "{args:?}: {out}"
        );
    }
}

/// 0.2 uF with 5 mohm to ground between references of 25 and 75 ohm: at 0 Hz the ports are joined, 1 V
/// stays 1 V, and between 25 and 75 ohm it is 0.75 V (1.1.0: a transformer 1 : sqrt 3, 1.732 V and 0.866 V).
#[test]
fn a_capacitor_between_unequal_references() {
    let d = Dir::new("unequal");
    let rows = table([1e7, 2e7, 4e7, 8e7].into_iter(), |f| {
        to_ground(f, 5e-3, 0.2e-6, 25.0, 75.0)
    });
    d.file(
        "c.s2p",
        &format!(
            "[Version] 2.0\n# Hz S RI R 50\n[Number of Ports] 2\n[Two-Port Data Order] 21_12\n\
             [Number of Frequencies] 4\n[Reference] 25 75\n[Network Data]\n{rows}[End]\n"
        ),
    );
    for (rs, rl, right) in [(0.0, 100.0, 1.0), (25.0, 75.0, 0.75)] {
        let deck = format!(
            "* u\n.snp C \"c.s2p\"\nVs s 0 1 Rser={rs}\nX1 s q C\nRl q 0 {rl}\n.op\n\
             .meas op v max V(q)\n.end\n"
        );
        close(measured(&d.log(&deck, &[]), "v"), right, 1e-9);
    }
}

/// `--renorm 75` of a mixed-mode file means lines of 75 ohm, so 150 and 37.5 ohm for the modes. Two
/// resistors of 100 ohm to ground: `Sdd = Scc = (100 - 75)/(100 + 75) = 1/7` (1.1.0: 75 ohm for both, 5/11 and
/// -1/5). The differential input impedance is that of the two in series, whatever the reference.
#[test]
fn new_references_of_a_pair() {
    let d = Dir::new("pair");
    d.file(
        "p.s2p",
        "[Version] 2.0\n# GHZ S RI R 50\n[Number of Ports] 2\n[Two-Port Data Order] 21_12\n\
         [Number of Frequencies] 1\n[Reference] 50 50\n[Mixed-Mode Order] D1,2 C1,2\n[Network Data]\n\
         1.0  0.3333333333333333 0  0 0  0 0  0.3333333333333333 0\n[End]\n",
    );
    let (code, _, err) = d.command(&[
        "analyze", "sparam", "p.s2p", "--renorm", "75", "--export", "q.s2p",
    ]);
    assert_eq!(code, 0, "{err}");
    let q = std::fs::read(d.0.join("q.s2p")).unwrap();
    let q = fs_sparam::touchstone::read(&q).unwrap().net;
    let q = if q.modes().is_empty() {
        q.mixed(&[fs_sparam::mixed::Pairing::Pair(0, 1)]).unwrap()
    } else {
        q
    };
    assert_eq!(q.z0(), [150.0, 37.5]);
    for (x, right) in q.s().iter().zip([1.0 / 7.0, 0.0, 0.0, 1.0 / 7.0]) {
        assert!((x.re - right).abs() < 1e-12 && x.im.abs() < 1e-12, "{x:?}");
    }
}
