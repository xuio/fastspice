//! `.noise ... hb` through the program (USER-GUIDE 4.10): columns in the raw file and in
//! `.meas noise`, `.step` with any `--jobs`, `--mode ref` and `--mode check`, the messages.

mod common;
use common::{Run, try_run_text};
use fs_out::plot::Column;

fn run(name: &str, deck: &str, args: &[&str]) -> Run {
    try_run_text(name, deck, args).unwrap_or_else(|e| panic!("{e}"))
}

/// The value of a `.meas` line, per step.
fn meas(r: &Run, name: &str) -> Vec<f64> {
    let t = &r.log[r.log.find(&format!("Measurement: {name}")).expect(name)..];
    (t.lines().skip(2))
        .map_while(|l| l.split_whitespace().nth(1)?.parse().ok())
        .collect()
}

/// A product with a sine: half of the input at each sideband. The clock's level is stepped.
const DECK: &str = "* product\n\
.param A=1\n\
VL lo 0 SINE(0 {A} 100Meg)\n\
V1 a 0 0 AC 1 Rser=50\n\
R1 a 0 1T\n\
B1 o 0 V=V(lo)*V(a)\n\
D1 lo d DX\n\
R2 d o 1Meg\n\
.model DX D(IS=1n KF=1e-14)\n\
.step param A list 1 0.5 0.7 2 1.3\n\
.hb 100Meg order=60\n\
.noise V(o) V1 list 1Meg 3Meg hb 1\n\
.meas noise g FIND V(gain@1) AT=1Meg\n\
.meas noise i FIND V(gain@-1) AT=1Meg\n\
.meas noise nf FIND V(nfssb) AT=3Meg\n\
.meas noise nd FIND V(nfdsb) AT=3Meg\n\
.end\n";

#[test]
fn columns_and_meas_at_every_step() {
    // in ascending order, as LTspice runs a list
    let a = [0.5f64, 0.7, 1.0, 1.3, 2.0];
    let runs: Vec<_> = [
        &["--mode", "run", "--jobs", "1"],
        &["--mode", "run", "--jobs", "4"],
        &["--mode", "ref", "--jobs", "2"],
        &["--mode", "check", "--jobs", "1"],
    ]
    .iter()
    .map(|args| run("nzhb", DECK, &args[..]))
    .collect();
    for r in &runs {
        assert_eq!(r.plots.len(), a.len());
        for ((name, want), tol) in [
            ("g", a.map(|a| a / 2.0)),
            ("i", a.map(|a| a / 2.0)),
            ("nf", a.map(|_| 10.0 * fs_libm::log10(2.0))),
            ("nd", a.map(|_| 0.0)),
        ]
        .into_iter()
        .zip([1e-5, 1e-5, 1e-3, 1e-3])
        {
            let got = meas(r, name);
            assert_eq!(got.len(), a.len(), "{name}\n{}", r.log);
            for (g, w) in got.iter().zip(want) {
                assert!((g - w).abs() < tol, "{name}: {g} is not {w}\n{}", r.log);
            }
        }
        // the same numbers to the last bit
        for (p, q) in r.plots.iter().zip(&runs[0].plots) {
            assert_eq!(p.names, q.names);
            for n in &p.names {
                assert_eq!(p.column(n), q.column(n), "{n}");
            }
        }
        assert!(!r.stderr.contains("WARNING"), "{}", r.stderr);
    }
}

#[test]
fn too_few_harmonics_is_on_stderr() {
    let deck = "* t\nVL a 0 SINE(0.3 1.5 100Meg) AC 1\nR1 a b 1k\nD1 b 0 DX\n\
                .model DX D(IS=1e-14 CJO=1p)\n.hb 100Meg order=3\n.noise V(b) VL list 11Meg hb\n.end\n";
    let r = run("nzhbfew", deck, &[]);
    let line = "NOTICE: .noise hb: too few harmonics for the noise (order=3): with order=7";
    assert!(r.stderr.contains(line), "{}", r.stderr);
    assert!(r.log.contains(line), "{}", r.log);
}

#[test]
fn refusals() {
    let e = |cards: &str| {
        let t = format!("* t\nV1 a 0 SINE(0 1 1Meg) AC 1\nR1 a b 1k\nR2 b 0 1k\n{cards}.end\n");
        try_run_text("nzhbno", &t, &[]).err().unwrap_or_default()
    };
    let x = e(".noise V(b) V1 list 1k hb\n");
    assert!(x.contains("fs:hb:no-card"), "{x}");
    let x = e(".hb 1Meg order=3\n.noise V(b) V1 list 1k hb 4\n");
    assert!(x.contains("raise order="), "{x}");
}

/// `V(nfssb)` and `V(nfdsb)` at the first frequency.
fn figures(name: &str, deck: &str) -> [f64; 2] {
    let r = run(name, &format!("* t\n{deck}.end\n"), &[]);
    ["v(nfssb)", "v(nfdsb)"].map(|c| match r.plots[0].column(c) {
        Some(Column::Real(v)) => v[0],
        Some(Column::Complex(v)) => v[0].re,
        None => f64::NAN,
    })
}

fn db(f: f64) -> f64 {
    10.0 * fs_libm::log10(f)
}

fn near(what: &str, got: f64, want: f64, tol: f64) {
    assert!((got - want).abs() <= tol, "{what}: {got} is not {want}");
}

/// The definition (Proc. IRE 45(7), 1957, p. 983: all noise at the output over the part that the
/// source at 290 K brings in at the input frequency): noise of the source around every harmonic
/// counts above the line, one sideband below it. A product with `1.75 sin(x) - 0.25 sin(3 x)`, 1 kohm
/// behind it; the source counts with 290 K at any temperature.
#[test]
fn noise_figure_of_a_product() {
    for t in [27.0, 125.0] {
        let [one, two] = figures(
            "nfprod",
            &format!(
                ".temp {t}\nVL lo 0 SINE(0 1 100Meg)\nV1 a 0 0 AC 1 Rser=50\nR1 a 0 1T\n\
                 B1 x 0 V=V(a)*(V(lo)+V(lo)**3)\nR3 x o 1k\nR4 o 0 1T\n.hb 100Meg order=7\n\
                 .noise V(o) V1 list 1Meg hb 1\n"
            ),
        );
        let (a, b) = (0.875 * 0.875, 0.125 * 0.125);
        let own = 1000.0 * (t + 273.15);
        let f = (2.0 * (a + b) * 50.0 * 290.0 + own) / (a * 50.0 * 290.0);
        near("one sideband", one, db(f), 1e-6);
        near("both", two, db(f / 2.0), 1e-6);
    }
}

/// 6 dB of matched attenuation at 290 K before a noiseless product: 6 dB with both sidebands, 9 dB
/// with one.
#[test]
fn noise_figure_behind_an_attenuator() {
    let [one, two] = figures(
        "nfpad",
        ".temp 16.85\nVL lo 0 SINE(0 1 100Meg)\nV1 a 0 0 AC 1 Rser=50\nR1 a b {50/3}\nR2 b 0 {200/3}\n\
         R3 b c {50/3}\nB1 o 0 V=V(c)*V(lo)\nR4 o 0 1k\n.hb 100Meg order=5\n.noise V(o) V1 list 1Meg hb 1\n",
    );
    near("one sideband", one, db(8.0), 1e-6);
    near("both", two, db(4.0), 1e-6);
}

/// A filter for 110 MHz before the product: the image at 90 MHz adds what the filter lets through.
/// With the image as the input it is the other way round; the sum of both stays.
#[test]
fn noise_figure_with_an_image_filter() {
    let gain = |f: f64| {
        let w = std::f64::consts::TAU * f;
        let x = w * 0.2e-6 - 1.0 / (w * 10e-12);
        1.0 / (2500.0 + x * x)
    };
    let (up, down) = (gain(110e6), gain(90e6));
    for (k, own) in [(1, up), (-1, down)] {
        let [one, two] = figures(
            "nfimage",
            &format!(
                "VL lo 0 SINE(0 1 100Meg)\nV1 a 0 0 AC 1 Rser=50\nL1 a b 0.2u Rser=0\nC1 b c 10p\nV2 c 0 0\n\
                 B1 o 0 V=1k*I(V2)*V(lo)\nR4 o 0 1k\n.hb 100Meg order=5\n.noise V(o) V1 list 10Meg hb {k}\n"
            ),
        );
        near("one sideband", one, db((up + down) / own), 1e-5);
        near("both", two, 0.0, 1e-5);
    }
}

/// Nothing converts: the noise figure of the amplifier is that of `.net ... noise=1`, whose output
/// port makes no noise.
#[test]
fn noise_figure_without_conversion_is_that_of_net() {
    let amp = "VCC vcc 0 5\nVL lo 0 SINE(0 1 100Meg)\nRL lo 0 1k\nV1 s 0 0 AC 1 Rser=50\nC1 s b 100n\n\
               RB1 vcc b 15k\nRB2 b 0 4.7k\nQ1 c b e NX\nRE e 0 47\nRC vcc c 220\nC2 c out 100n\n\
               .model NX NPN(IS=1e-15 BF=120 VAF=60 RB=20 CJE=1p CJC=0.4p TF=20p KF=1e-14)\n";
    for f in ["10k", "30Meg"] {
        let [one, two] = figures(
            "nfamp",
            &format!(
                "{amp}R2 out 0 50 noiseless\n.hb 100Meg order=3\n.noise V(out) V1 list {f} hb\n"
            ),
        );
        let net = format!("* t\n{amp}V2 out 0 0 Rser=50\n.ac list {f}\n.net V1 V2 noise=1\n.end\n");
        let r = run("nfnet", &net, &[]);
        let want = match r.plots[0].column("nf(v1)") {
            Some(Column::Real(v)) => v[0],
            Some(Column::Complex(v)) => v[0].re,
            None => panic!("{:?}", r.plots[0].names),
        };
        assert!(want > 1.0 && want < 30.0, "{want}");
        near(f, one, want, 1e-6);
        assert!(two.is_nan(), "one band only");
    }
}
