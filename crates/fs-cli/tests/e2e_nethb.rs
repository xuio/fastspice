//! `.net V1 V2 hb`, large-signal S-parameters (docs/USER-GUIDE.md 4.8): against `.net` with `.ac` at
//! small levels, closed forms of a cubic amplifier, two mixers and a diode, the Touchstone file, and
//! what the run says when it does not support a number.

mod common;
use fs_libm::{exp, hypot, pow, sin, sqrt};
use fs_out::plot::{Column, Plot};
use fs_spec::OutputTimeout as _;
use std::f64::consts::PI;
use std::path::PathBuf;
use std::process::Command;

struct Out {
    dir: PathBuf,
    code: Option<i32>,
    log: String,
    stderr: String,
    plots: Vec<Plot>,
}

impl Drop for Out {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn run(name: &str, text: &str, args: &[&str]) -> Out {
    let dir = std::env::temp_dir().join(format!("fs-e2e-nethb-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("t.net");
    std::fs::write(&deck, text).unwrap();
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(args)
        .args(["--meas-f64", "--option", "measdgt=12", "-b"])
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log")).unwrap_or_default();
    let raw = std::fs::read(deck.with_extension("raw")).unwrap_or_default();
    Out {
        dir,
        code: o.status.code(),
        log: fs_out::log::decode_log(&log),
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        plots: fs_out::raw::read_raw(&raw)
            .map(|r| r.plots)
            .unwrap_or_default(),
    }
}

impl Out {
    /// Column `name` of every plot, all points.
    fn all(&self, name: &str) -> Vec<(f64, f64)> {
        assert_eq!(self.code, Some(0), "{}{}", self.log, self.stderr);
        (self.plots.iter())
            .flat_map(|p| match p.column(&name.to_lowercase()) {
                Some(Column::Complex(v)) => v.iter().map(|z| (z.re, z.im)).collect::<Vec<_>>(),
                _ => panic!("no {name}: {:?}", p.names),
            })
            .collect()
    }
    fn is(&self, name: &str, want: (f64, f64), tol: f64) {
        near(name, self.all(name)[0], want, tol);
    }
    fn quiet(&self) {
        assert!(!self.log.contains("WARNING"), "{}", self.log);
    }
    fn says(&self, text: &str) {
        let all = format!("{}{}", self.log, self.stderr);
        assert!(all.contains(text), "{text}: {all}");
    }
    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_else(|e| {
            let all: Vec<_> = std::fs::read_dir(&self.dir).unwrap().flatten().collect();
            panic!("{name}: {e}: {all:?} {}", self.stderr)
        })
    }
}

fn near(what: &str, a: (f64, f64), b: (f64, f64), tol: f64) {
    assert!(hypot(a.0 - b.0, a.1 - b.1) <= tol, "{what}: {a:?} {b:?}");
}

/// Peak value of the open source for a level in dBm into 50 ohm.
fn open(dbm: f64) -> f64 {
    2.0 * sqrt(2.0 * 50.0 * 1e-3 * pow(10.0, dbm / 10.0))
}

const S2: [&str; 4] = ["S11(v1)", "S21(v1)", "S12(v1)", "S22(v1)"];

/// A linear network with a line, ports of 50 and 75 ohm, any level: the numbers of `.net`.
#[test]
fn a_linear_network_is_that_of_ac() {
    let deck = |v1: &str, v2: &str, card: &str| {
        format!(
            "* t\nV1 a 0 {v1} Rser=50\nV2 b 0 {v2} Rser=75\nL1 a m 100n\nC1 m 0 30p\n\
             T1 m 0 n 0 Z0=60 Td=1.3n\nR1 n b 12\nR2 b 0 300\n{card}\n.end\n"
        )
    };
    let ac = run(
        "lin-ac",
        &deck("AC 1", "0", ".net V1 V2\n.ac list 100Meg"),
        &[],
    );
    let hb = run(
        "lin-hb",
        &deck(
            "TONE(100Meg dbm=13)",
            "TONE(100Meg dbm=-7 ph=40)",
            ".net V1 V2 hb\n.hb 100Meg order=3",
        ),
        &[],
    );
    hb.quiet();
    for n in S2.iter().chain(&["Zin(v1)", "Zout(v1)"]) {
        near(
            n,
            hb.all(n)[0],
            ac.all(n)[0],
            1e-9 * if n.starts_with('Z') { 100.0 } else { 1.0 },
        );
    }
}

const AMP: &str = "Q1 c b e qn\nRe e 0 22\nCe e 0 10p\nR1 vcc b 47k\nR2 b 0 10k\nRc vcc c 330\n\
    Vcc vcc 0 9\nCi a b 1u\nCo c o 1u\n\
    .model qn NPN(IS=1e-15 BF=120 VAF=60 RB=10 CJE=1p CJC=0.5p TF=50p)\n";

/// A transistor amplifier at -75 dBm: `.net` within 1e-6, and no message.
#[test]
fn a_small_level_is_that_of_ac() {
    let deck = |v1: &str, v2: &str, card: &str| {
        format!("* t\nV1 a 0 {v1} Rser=50\nV2 o 0 {v2} Rser=50\n{AMP}{card}\n.end\n")
    };
    let ac = run(
        "small-ac",
        &deck("AC 1", "0", ".net V1 V2\n.ac list 50Meg"),
        &[],
    );
    let hb = run(
        "small-hb",
        &deck(
            "TONE(50Meg dbm=-75)",
            "TONE(50Meg dbm=-75)",
            ".net V1 V2 hb\n.hb 50Meg order=5",
        ),
        &[],
    );
    hb.quiet();
    assert!(hypot(hb.all(S2[1])[0].0, hb.all(S2[1])[0].1) > 3.0);
    for n in S2 {
        near(n, hb.all(n)[0], ac.all(n)[0], 1e-6);
    }
}

/// The order of the ports on the card does not matter, at a level where the amplifier clips.
#[test]
fn ports_in_another_order() {
    let deck = |card: &str| {
        format!(
            "* t\nV1 a 0 TONE(50Meg dbm=0) Rser=50\nV2 o 0 TONE(50Meg dbm=5) Rser=50\n{AMP}\
             .hb 50Meg order=31\n.net {card} hb\n.end\n"
        )
    };
    let (x, y) = (
        run("ab", &deck("V1 V2"), &[]),
        run("ba", &deck("V2 V1"), &[]),
    );
    for (a, b) in [
        ("S11", "S22"),
        ("S21", "S12"),
        ("S12", "S21"),
        ("S22", "S11"),
    ] {
        near(
            a,
            x.all(&format!("{a}(v1)"))[0],
            y.all(&format!("{b}(v2)"))[0],
            1e-7,
        );
    }
}

/// `10 v - 0.4 v^3` between matched ports, and a third port at the third harmonic: closed forms over
/// a level sweep; the same bits with several jobs.
#[test]
fn a_cubic_amplifier() {
    let text = "* t\nV1 in 0 TONE(1Meg dbm={p}) Rser=50\nRi in 0 50\n\
        B1 x 0 V=10*V(in)-0.4*V(in)**3\nRo x out 50\nV2 out 0 TONE(1Meg dbm=0) Rser=50\n\
        R3 x h 50\nV3 h 0 TONE(3Meg dbm=0) Rser=50\n\
        .step param p list -30 -10 0 10 20\n.net V1 V2 V3 hb\n.hb 1Meg order=5\n\
        .meas hb s21 FIND db(S21(v1)) AT=1Meg\n.end\n";
    let o = run("cubic", text, &[]);
    o.quiet();
    let (s21, s31) = (o.all("S21(v1)"), o.all("S31(v1)"));
    for (k, p) in [-30.0, -10.0, 0.0, 10.0, 20.0].into_iter().enumerate() {
        let (e, a) = (open(p), open(p) / 2.0);
        near("S21", s21[k], ((10.0 * a - 0.3 * a * a * a) / e, 0.0), 1e-9);
        near("S31", s31[k], (-0.1 * a * a * a / e, 0.0), 1e-9);
        for n in ["S11(v1)", "S22(v1)", "S33(v1)", "S12(v1)", "S13(v1)"] {
            near(n, o.all(n)[k], (0.0, 0.0), 1e-9);
        }
        near("Zin1", o.all("Zin1(v1)")[k], (50.0, 0.0), 1e-6);
    }
    let j = run("cubic-j", text, &["--jobs", "3"]);
    assert_eq!(o.all("S21(v1)"), j.all("S21(v1)"));
    assert!(o.log.contains("Measurement: s21"), "{}", o.log);
}

/// Mixers: a multiplier with a sine, and with a square wave as a switch (`2/pi` with the finite
/// edge). RF at 110 MHz, IF at 10 MHz; S12 is the way up from the IF to the RF.
#[test]
fn mixers() {
    let deck = |lo: &str| {
        format!(
            "* t\nV1 rf 0 TONE(110Meg dbm=-20 ph=77) Rser=50\nR1 rf 0 50\nVLO lo 0 {lo}\n\
             B1 x 0 V=V(rf)*V(lo)\nR2 x if 50\nV2 if 0 TONE(10Meg dbm=-20) Rser=50\n\
             .net V1 V2 hb\n.hb 100Meg 10Meg order=3,3\n.end\n"
        )
    };
    // cos(110) sin(100) = ... - sin(10) / 2, and a quarter of the source is left at the output
    let o = run("mix-sin", &deck("SINE(0 1 100Meg)"), &[]);
    o.quiet();
    o.is("S21(v1)", (0.0, 0.25), 1e-9);
    o.is("S12(v1)", (0.0, 0.0), 1e-9);
    o.is("S11(v1)", (0.0, 0.0), 1e-9);
    let o = run("mix-sq", &deck("PULSE(-1 1 0 0.1n 0.1n 4.9n 10n)"), &[]);
    let edge = PI * 0.1 / 10.0;
    let s = o.all("S21(v1)")[0];
    let want = 0.25 * 4.0 / PI * sin(edge) / edge;
    assert!((hypot(s.0, s.1) - want).abs() < 1e-9, "{s:?} {want}");
}

/// The phase between two frequencies, with the oscillator `sin(w t + p)` and an input that an RC
/// turned by `-q`: `p - 90 + q` degrees at `f_LO - f_RF` (the input's phase the other way round) and
/// `90 - p - q` at `f_RF - f_LO`. The same with the oscillator written as an expression of the time.
#[test]
fn phase_of_a_mixer() {
    let (phi, w) = (40.0 * PI / 180.0, |f: f64| 2.0 * PI * f);
    for (f, side) in [(90e6, 1.0), (110e6, -1.0)] {
        // behind the buffer 1 / (1 + j w R C) = gain at the angle -q
        let x = w(f) * 50.0 * 20e-12;
        let (gain, q) = (1.0 / hypot(1.0, x), fs_libm::atan2(x, 1.0));
        let a = side * (phi - PI / 2.0 + q);
        for lo in [
            "VLO lo 0 SINE(0 1 100Meg 0 0 40)",
            "BLO lo 0 V=sin(2*pi*100Meg*time+40*pi/180)",
        ] {
            let o = run(
                "mix-phase",
                &format!(
                    "* t\nV1 rf 0 TONE({f} dbm=-20) Rser=50\nR1 rf 0 50\nE1 y 0 rf 0 1\nR3 y z 50\nC1 z 0 20p\n{lo}\n\
                     B1 x 0 V=V(z)*V(lo)\nR2 x if 50\nV2 if 0 TONE(10Meg dbm=-20) Rser=50\n\
                     .net V1 V2 hb\n.hb 100Meg 10Meg order=3,3\n.end\n"
                ),
                &[],
            );
            o.quiet();
            let k = 0.25 * gain;
            o.is("S21(v1)", (k * fs_libm::cos(a), k * sin(a)), 1e-9);
        }
    }
}

/// Modified Bessel function of order 1.
fn i1(x: f64) -> f64 {
    let (mut t, mut s) = (x / 2.0, x / 2.0);
    for k in 1..200 {
        t *= x * x / 4.0 / (f64::from(k) * f64::from(k + 1));
        s += t;
    }
    s
}

/// A diode across a resonant circuit that shorts the mean value and all harmonics: its voltage is
/// `A cos`, its current `2 IS I1(A / Vt)`, and `(E - A) / 50` is that current.
#[test]
fn a_diode_as_the_load() {
    let w = 2.0 * PI * 1e6;
    let (c, vt) = (1e5 / w, 1.380649e-23 * 300.15 / 1.602176634e-19);
    for dbm in [-10.0, 3.0, 13.0] {
        let text = format!(
            "* t\nV1 a 0 TONE(1Meg dbm={dbm}) Rser=50\nC1 a 0 {c:e} Rser=0\nL1 a 0 {:e} Rser=0\n\
             D1 a 0 dx\n.model dx D(IS=1e-9 N=1 CJO=0 TT=0)\n.options gmin=1e-15\n\
             .net V1 hb\n.hb 1Meg order=31\n.end\n",
            1.0 / (w * w * c)
        );
        let o = run("diode", &text, &[]);
        let e = open(dbm);
        let (mut lo, mut hi) = (0.0, e);
        for _ in 0..200 {
            let a = 0.5 * (lo + hi);
            if (e - a) / 50.0 > 2e-9 * i1(a / vt) {
                lo = a
            } else {
                hi = a
            }
        }
        assert!(exp(lo / vt) > 1.0);
        o.is("S11(v1)", (2.0 * lo / e - 1.0, 0.0), 1e-5);
        let z = lo / (2e-9 * i1(lo / vt));
        near("Zin", o.all("Zin(v1)")[0], (z, 0.0), 1e-4 * z);
    }
}

/// Frequency and level swept: one file per level with the frequency as its axis, the levels named;
/// whoever reads it is warned.
#[test]
fn touchstone_files() {
    let text = "* t\n.param f=1Meg p=0\nV1 in 0 TONE({f} dbm={p}) Rser=50\nRi in 0 50\nCi in 0 1n\n\
        B1 x 0 V=10*V(in)-0.4*V(in)**3\nRo x out 50\nV2 out 0 TONE({f} dbm=-3) Rser=50\n\
        .step param f list 2Meg 1Meg 4Meg\n.step param p list -20 10\n\
        .net V1 V2 hb\n.hb {f} order=5\n.end\n";
    let o = run("snp", text, &["--snp"]);
    let s21 = o.all("S21(v1)");
    assert_eq!(s21.len(), 6);
    // the networks are numbered one by one, not by the .step points
    let numbered = [1, 2].map(|k| o.file(&format!("t.step{k}.s2p")));
    assert!(numbered[0].contains("! step: p=-20") && numbered[1].contains("! step: p=10"));
    let text = |more: &[&str]| {
        let a = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["analyze", "sparam"])
            .args(more)
            .arg(o.dir.join("t.raw"))
            .output_timeout()
            .unwrap();
        String::from_utf8_lossy(&a.stdout).into_owned()
    };
    let (all, second) = (text(&[]), text(&["--steps", "2"]));
    assert!(
        all.contains("p=-20") && all.contains("p=10") && !all.contains("f=1"),
        "{all}"
    );
    assert!(second.contains("4") && second.len() < all.len(), "{second}");
    let mut seen = Vec::new();
    for e in std::fs::read_dir(&o.dir).unwrap().flatten() {
        let n = e.file_name().into_string().unwrap();
        if !n.ends_with(".s2p") {
            continue;
        }
        let t = o.file(&n);
        for w in [
            "! large-signal S-parameters",
            "! port 2 v2: driven alone with -3 dBm at 1000000 to 4000000 Hz",
        ] {
            assert!(t.contains(w), "{w}: {t}");
        }
        let r = fs_sparam::touchstone::read(t.as_bytes()).unwrap();
        assert!(
            r.notices
                .iter()
                .any(|n| n.warning && n.msg.contains("large-signal"))
        );
        assert_eq!(r.net.f(), [1e6, 2e6, 4e6]);
        seen.extend((0..3).map(|k| (r.net.s()[4 * k + 2].re, r.net.s()[4 * k + 2].im)));
    }
    assert_eq!(seen.len(), 6);
    assert!(s21.iter().all(|z| seen.contains(z)), "{s21:?} {seen:?}");
    o.says("large-signal S-parameters hold only for their levels");
    let a = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["analyze", "sparam"])
        .arg(o.dir.join("t.raw"))
        .output_timeout()
        .unwrap();
    let err = String::from_utf8_lossy(&a.stderr).into_owned();
    assert!(
        err.contains("WARNING") && err.contains("large-signal"),
        "{err}"
    );
    // the marker with its levels survives our own tools
    let first = std::fs::read_dir(&o.dir)
        .unwrap()
        .flatten()
        .map(|e| e.path());
    let first = first
        .into_iter()
        .find(|p| p.extension().is_some_and(|e| e == "s2p"))
        .unwrap();
    let (a, b) = (o.dir.join("x.s2p"), o.dir.join("y.s2p"));
    for (from, to, ohm) in [(&first, &a, "75"), (&a, &b, "50")] {
        let r = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["analyze", "sparam", "--renorm", ohm, "--export"])
            .args([to, from])
            .output_timeout()
            .unwrap();
        let err = String::from_utf8_lossy(&r.stderr).into_owned();
        assert!(err.contains("large-signal"), "{err}");
        let t = std::fs::read_to_string(to).unwrap_or_else(|e| panic!("{e} {err}"));
        for w in [
            "! large-signal S-parameters",
            "driven alone with -3 dBm",
            "! step: p=",
        ] {
            assert_eq!(t.matches(w).count(), 1, "{w}: {t}");
        }
    }
}

/// A reference that moves with the frequency has no Touchstone file; one that moves with
/// another parameter has a file for each value.
#[test]
fn a_reference_that_changes() {
    let deck = |r: &str, more: &str| {
        format!(
            "* t\n.param f=1Meg r=50\nV1 a 0 TONE({{f}} v=1) Rser={{{r}}}\nR1 a 0 50\n\
             .step param f list 1Meg 2Meg\n{more}.net V1 hb\n.hb {{f}} order=1\n.end\n"
        )
    };
    let o = run("ref-f", &deck("50*f/1Meg", ""), &["--snp"]);
    o.says("port v1 has 50 ohm at 1000000 Hz and 100 ohm at 2000000 Hz");
    assert!(o.code != Some(0) && !o.dir.join("t.s1p").exists());
    let o = run(
        "ref-r",
        &deck("r", ".step param r list 50 100\n"),
        &["--snp"],
    );
    let s = o.all("S11(v1)");
    near("50 ohm", s[0], (0.0, 0.0), 1e-9);
    near("100 ohm", s[3], (-1.0 / 3.0, 0.0), 1e-9);
    let files = std::fs::read_dir(&o.dir).unwrap().flatten();
    assert_eq!(
        files
            .filter(|e| e.path().extension().is_some_and(|x| x == "s1p"))
            .count(),
        2
    );
}

/// A port voltage below the resolution of its node voltages is not known.
#[test]
fn a_wave_lost_in_the_common_voltage() {
    let deck = |v: &str| {
        format!(
            "* t\nVcm c 0 SINE(0 1 1Meg 0 0 90)\nV1 a c TONE(1Meg v={v}) Rser=64\nR1 a c 64\n\
             .net V1 hb\n.hb 1Meg order=1\n.end\n"
        )
    };
    let lost = "lost in the rounding of the voltages of its nodes";
    run("lost", &deck("1e-18"), &[]).says(lost);
    // the same under a bias: the gain would be 0 instead of 8.75
    let bias = |dbm: &str| {
        format!(
            "* t\nV1 in 0 10 TONE(1Meg dbm={dbm}) Rser=50\nRi in 0 50\nB1 x 0 V=10*V(in)+0.1*V(in)**3\n\
             Ro x out 50\nV2 out 0 TONE(1Meg dbm=0) Rser=50\n.net V1 V2 hb\n.hb 1Meg order=5\n.end\n"
        )
    };
    run("bias", &bias("-310"), &[]).says(lost);
    let o = run("biased", &bias("-60"), &[]);
    o.quiet();
    near("S21", o.all("S21(v1)")[0], (8.75, 0.0), 1e-6);
    // the bias at an inner node, behind a capacitor: the gain would be 0 instead of -2
    let inner = |v: &str| {
        format!(
            "* t\nV1 in 0 TONE(100Meg v={v}) Rser=50\nC1 in a 1u\nVB b 0 5\nRB b a 50\n\
             B1 out 0 I=0.04*(V(a)-5)+1e-3*(V(a)-5)**2\nV2 out 0 TONE(100Meg v={v}) Rser=50\n\
             .hb 100Meg order=3\n.net V1 V2 hb\n.end\n"
        )
    };
    run("inner", &inner("6e-16"), &[])
        .says("the level of port v1 is lost in the rounding of the voltage of node a");
    let o = run("inner2", &inner("1e-6"), &[]);
    o.quiet();
    near("S21", o.all("S21(v1)")[0], (-2.0, 0.0), 1e-3);
    // attenuated by 1e8 beside a bias, with the gain behind it: 0 instead of -1
    let hidden = |v: &str| {
        format!(
            "* t\nV1 in 0 TONE(1Meg v={v}) Rser=50\nRi in 0 50\nVbias b 0 1\nE1 a b in 0 1e-8\n\
             B1 out 0 I=2e6*((V(a)-1)+0.01*(V(a)-1)**2)\nV2 out 0 TONE(1Meg v=1) Rser=50\n\
             .net V1 V2 hb\n.hb 1Meg order=5\n.end\n"
        )
    };
    run("hidden", &hidden("1e-9"), &[])
        .says("the level of port v1 is lost in the rounding of the voltage of node a");
    // 2e6 S after 1e-8 of 5 V: the last digit of 1 V is 4e-9 of it
    let o = run("hidden2", &hidden("10"), &[]);
    near("S21", o.all("S21(v1)")[0], (-1.0, 0.0), 1e-6);
    let o = run("kept", &deck("1e-6"), &[]);
    o.quiet();
    near("S11", o.all("S11(v1)")[0], (0.0, 0.0), 1e-9);
}

/// `z=` other than `Rser=`: the wave comes from the source itself, and the log names the level that
/// is available from the port.
#[test]
fn a_level_into_another_resistance() {
    let text = "* t\nV1 in 0 TONE(1Meg dbm=0 z=100) Rser=50\nRi in 0 50\n\
        B1 x 0 V=10*V(in)-0.4*V(in)**3\nRo x out 50\nV2 out 0 TONE(1Meg v=0.2) Rser=50\n\
        .net V1 V2 hb\n.hb 1Meg order=5\n.end\n";
    let o = run("z", text, &[]);
    o.quiet();
    // 1 mW into 100 ohm behind 50 ohm
    let e = sqrt(2.0 * 1e-3 * 100.0) * 1.5;
    let a = e / 2.0;
    o.is("S21(v1)", ((10.0 * a - 0.3 * a * a * a) / e, 0.0), 1e-9);
    let dbm = |e: f64| 10.0 * fs_libm::log10(e * e / 400.0 / 1e-3);
    let line = (o.log.lines())
        .find(|l| l.starts_with(".net hb v1: 2 ports: "))
        .unwrap();
    let level: Vec<f64> = (line.split(" ohm ").skip(1))
        .map(|p| p.split(' ').next().unwrap().parse().unwrap())
        .collect();
    assert!(
        (level[0] - dbm(e)).abs() < 1e-8 && (level[1] - dbm(0.2)).abs() < 1e-8,
        "{line}"
    );
    assert!(line.contains(" dBm available at 1000000 Hz"), "{line}");
}

/// A level that moves the instant of a comparator by less than a time sample has no answer in
/// the samples. The duty cycle is `1/2 + asin(v) / pi`, half of the 5 V reaches port 2.
#[test]
fn a_level_between_two_samples() {
    let deck = |dbm: f64| {
        format!(
            "* t\nVR r 0 SINE(0 1 100k)\nV1 a 0 0.2 TONE(10k dbm={dbm}) Rser=50\n\
             V2 o 0 TONE(10k dbm={dbm}) Rser=50\nB1 g 0 V=if(V(a)>V(r), 5, 0)\nR1 g o 50\n\
             .net V1 V2 hb\n.hb 100k 10k order=31,3\n.end\n"
        )
    };
    let o = run("edge", &deck(-80.0), &[]);
    let s = o.all("S21(v1)")[0];
    let want = 5.0 / (PI * sqrt(1.0 - 0.04));
    assert!(hypot(s.0, s.1) < 0.1 * want, "{s:?}");
    o.says("WARNING: .net hb: S21 would change by about 1.6e0 with the instants of switching");
}

/// What the run does not support is refused by name or warned about.
#[test]
fn refusals_and_warnings() {
    let deck = |v1: &str, v2: &str, more: &str| {
        format!(
            "* t\nV1 a 0 {v1}\nV2 b 0 {v2}\nR1 a b 20\nD1 b 0 dx\n.model dx D(IS=1e-12)\n{more}\n.end\n"
        )
    };
    let (p1, p2) = ("TONE(1Meg dbm=0) Rser=50", "TONE(1Meg dbm=0) Rser=50");
    let hb = ".hb 1Meg order=63";
    for (v1, v2, card, want) in [
        (
            "SINE(0 1 1Meg) Rser=50",
            p2,
            ".net V1 V2 hb",
            "port v1 has no TONE",
        ),
        (
            "TONE(1Meg v=1)",
            p2,
            ".net V1 V2 hb",
            "port v1 has no Rser=",
        ),
        (
            p1,
            "TONE(1Meg v=1) TONE(2Meg v=1) Rser=50",
            ".net V1 V2 hb",
            "port v2 has more than one TONE",
        ),
        (
            p1,
            "TONE(1Meg v=0) Rser=50",
            ".net V1 V2 hb",
            "port v2 has the level 0",
        ),
        (p1, p2, ".net V1 V2 hb z0=50", "does not take z0="),
        (p1, p2, ".net V1 V2 hb stab=1", "does not take stab=1"),
        (p1, p2, ".net V1 V9 hb", "v9 is no independent"),
        (
            p1,
            "TONE(1.5Meg v=1) Rser=50",
            ".net V1 V2 hb",
            "none of the .hb frequencies",
        ),
    ] {
        let o = run("no", &deck(v1, v2, &format!("{card}\n{hb}")), &[]);
        assert!(!matches!(o.code, Some(0)), "{card}: {}", o.log);
        o.says(want);
    }
    let o = run("no-hb", &deck(p1, p2, ".net V1 V2 hb\n.ac list 1Meg"), &[]);
    o.says(".net ... hb needs a .hb card");
    let o = run("plain", &deck(p1, p2, &format!(".net V1 V2\n{hb}")), &[]);
    o.says(".net V1 V2 hb");
    // hard clipping with three harmonics
    let o = run(
        "few",
        &deck(
            "TONE(1Meg dbm=25) Rser=50",
            p2,
            ".net V1 V2 hb\n.hb 1Meg order=3",
        ),
        &[],
    );
    o.says("WARNING: .net hb: too few harmonics");
    // on stderr too, as those of the other .hb cards
    assert!(
        o.stderr.contains("WARNING: .net hb: too few harmonics"),
        "{}",
        o.stderr
    );
    // the oscillator's second harmonic on the frequency of port 2
    // (also an oscillator that is an expression of the time)
    for lo in ["VLO lo 0 SINE(0 1 1Meg)", "BLO lo 0 V=sin(2*pi*1Meg*time)"] {
        let o = run(
            "leak",
            &format!(
                "* t\nV1 rf 0 TONE(3Meg dbm=0) Rser=50\n{lo}\n\
                 B1 x 0 V=V(rf)*V(lo)+0.1*V(lo)**2\nR1 x o 50\nV2 o 0 TONE(2Meg dbm=0) Rser=50\n\
                 .net V1 V2 hb\n.hb 1Meg order=7\n.end\n"
            ),
            &[],
        );
        o.says("the sources that are no ports put a line on 2e6 Hz at port v2");
    }
}
