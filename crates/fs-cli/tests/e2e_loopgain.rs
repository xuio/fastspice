//! `.loopgain` end to end: the loop gain column of linear circuits against
//! closed forms, against the two-injection decks an LTspice user writes (`Vp`/`Ip` with `.step`),
//! and against LTspice 17.2.4's own injection runs (fixtures `loopgain_*`); pairs (dm, cm),
//! nested loops, tiers, `.step` with `--jobs`, `.meas`, the log line, `analyze stability`
//! without a signal, and every message.
#![allow(clippy::disallowed_methods)] // closed forms in std f64 (test only)

mod common;
use common::{Run, complex, fixture_complex, real, try_run_text};
use fs_out::plot::Plot;
use fs_spec::OutputTimeout as _;
use std::process::Command;

/// A complex number for the closed forms.
#[derive(Clone, Copy, Debug)]
struct Z(f64, f64);
impl std::ops::Add for Z {
    type Output = Z;
    fn add(self, b: Z) -> Z {
        Z(self.0 + b.0, self.1 + b.1)
    }
}
impl std::ops::Sub for Z {
    type Output = Z;
    fn sub(self, b: Z) -> Z {
        Z(self.0 - b.0, self.1 - b.1)
    }
}
impl std::ops::Mul for Z {
    type Output = Z;
    fn mul(self, b: Z) -> Z {
        Z(self.0 * b.0 - self.1 * b.1, self.0 * b.1 + self.1 * b.0)
    }
}
impl std::ops::Div for Z {
    type Output = Z;
    fn div(self, b: Z) -> Z {
        let d = b.0 * b.0 + b.1 * b.1;
        let t = self * Z(b.0, -b.1);
        Z(t.0 / d, t.1 / d)
    }
}
impl Z {
    fn abs(self) -> f64 {
        self.0.hypot(self.1)
    }
}
fn r(x: f64) -> Z {
    Z(x, 0.0)
}
fn par(v: &[Z]) -> Z {
    r(1.0) / v.iter().fold(r(0.0), |a, &z| a + r(1.0) / z)
}
fn s_of(f: f64) -> Z {
    Z(0.0, 2.0 * std::f64::consts::PI * f)
}
/// `a + b s`.
fn lin(a: f64, b: f64, s: Z) -> Z {
    r(a) + r(b) * s
}

const AC: &str = ".ac dec 100 1 1g\n";
/// The injections of an LTspice user (LTspice's LoopGain2 example): step 1 1 V, step 2 1 A.
const STEP: &str = ".step param prb list -1 1\n";

fn deck(name: &str, body: &str) -> String {
    format!("* loopgain {name}\n{body}.end\n")
}
/// Probe source between `a` and `b` with a `.loopgain` card.
fn card(a: &str, b: &str) -> String {
    format!("Vp {a} {b} 0\n.loopgain Vp\n")
}
fn inject(a: &str, b: &str) -> String {
    format!("Vp {a} {b} 0 AC {{u(-prb)}}\nIp 0 {a} 0 AC {{u(prb)}}\n{STEP}")
}
fn run(name: &str, body: &str, args: &[&str]) -> Run {
    try_run_text(name, &deck(name, body), args).unwrap_or_else(|e| panic!("{e}"))
}
fn fails(name: &str, body: &str) -> String {
    match try_run_text(name, &deck(name, body), &[]) {
        Ok(_) => panic!("{name}: the run did not fail"),
        Err(e) => e,
    }
}
fn col(p: &Plot, c: &str) -> Vec<Z> {
    let c = c.to_lowercase();
    complex(p, &c).into_iter().map(|(a, b)| Z(a, b)).collect()
}
/// `T` from the voltage of side A and the probe current of the two injection runs.
fn tian(p: Z, i1: Z, v2: Z, q: Z) -> Z {
    let d = i1 * v2 - p * q;
    let n = p + q + r(2.0) * d;
    n / (r(1.0) - n)
}
/// Relative where `|T| > 1e-3`, else absolute (times 1e3: `tol` stays the one limit).
fn compare(name: &str, got: &[Z], want: &[Z], tol: f64) {
    assert_eq!(got.len(), want.len(), "{name}");
    assert!(!got.is_empty(), "{name}");
    for (k, (&g, &w)) in got.iter().zip(want).enumerate() {
        let floor = w.abs().max(1e-3);
        let e = (g - w).abs() / floor;
        assert!(e <= tol, "{name} point {k}: {g:?}, want {w:?} ({e:e})");
    }
}
/// Phase margin and crossover of the log line `Loop gain <probe>: ...`.
fn log_margin<'a>(run: &'a Run, probe: &str) -> &'a str {
    let head = format!("Loop gain {probe}: ");
    let mut l = run.log.lines().filter_map(|l| l.strip_prefix(&head));
    l.next()
        .unwrap_or_else(|| panic!("no {head:?} in {}", run.log))
}

/// Op-amp with one pole (gain 1e5, 10 Hz), 100 ohm output resistance, load 10n || 1k, divider;
/// `x`/`x2`: ideal output and what it drives, `y2`: what the loaded output drives, `f2`: input.
fn opamp(x2: &str, y2: &str, f2: &str) -> String {
    format!(
        "Ga p 0 {f2} 0 1m\nRp p 0 100meg\nCp p 0 159.15494309189535p\nE1 x 0 p 0 1\nRo {x2} y 100\n\
         CL {y2} 0 10n\nRL {y2} 0 1k\nR2 {y2} fb 10k\nR1 fb 0 1k\nRi {f2} 0 100k\n"
    )
}
fn opamp_t(f: f64) -> Z {
    let s = s_of(f);
    let a = r(1e5) / lin(1.0, 1.0 / (2.0 * std::f64::consts::PI * 10.0), s);
    let r1 = 1.0 / (1.0 / 1e3 + 1.0 / 1e5);
    let zl = par(&[r(1e3), r(1.0) / (r(1e-8) * s), r(1e4 + r1)]);
    a * r(r1 / (r1 + 1e4)) * zl / (r(100.0) + zl)
}
/// Shunt feedback stage: signal flows both ways at the base wire.
const STAGE: &str = "Rx a 0 1k\nRf a o 10k\nCf a o 0.2p\nRpi b 0 2.5k\nCpi b 0 20p\nCmu b o 5p\n\
                     Gm o 0 b 0 40m\nRo o 0 5k\nCo o 0 5p\n";
/// The stage's two-port at the base wire: yaa, yab, yba, ybb.
fn stage_y(f: f64) -> [Z; 4] {
    let s = s_of(f);
    let yf = lin(1e-4, 0.2e-12, s);
    let cm = r(5e-12) * s;
    let gm = r(0.04);
    let yo = lin(1.0 / 5e3, 5e-12, s) + cm + yf;
    [
        r(1e-3) + yf - yf * yf / yo,
        r(0.0) - yf * (cm - gm) / yo,
        r(0.0) - cm * yf / yo,
        lin(1.0 / 2500.0, 20e-12, s) + cm - cm * (cm - gm) / yo,
    ]
}
fn stage_t(f: f64) -> Z {
    let [aa, ab, ba, bb] = stage_y(f);
    (ab + ba) / (aa + bb)
}
fn follower(a: &str, b: &str) -> String {
    // probe in the sense wire: s / s2; in the source lead: s / so
    let (sense, load) = if b == "s2" { ("s2", "s") } else { ("s", "so") };
    format!(
        "V1 g0 0 0\nRg g0 g 1k\nCgs g {sense} 10p\nGm 0 {a} g {sense} 10m\nRs {load} 0 1k\n\
         CL {load} 0 100p\n"
    )
}
/// Two loops around one pair of outputs: gain and pole of their own for difference and mean.
fn pair() -> String {
    let mut d = String::from(
        "Gd pd 0 b1 b2 1m\nRd pd 0 1k\nCd pd 0 1n\nGc pc 0 b1 0 0.5m\nGc2 pc 0 b2 0 0.5m\n\
         Rc pc 0 1k\nCc pc 0 20p\n",
    );
    for (k, sg) in [(1, ""), (2, "-")] {
        d += &format!(
            "G{k}d 0 a{k} pd 0 {sg}5m\nG{k}c 0 a{k} pc 0 3m\nRa{k} a{k} 0 10k\nCa{k} a{k} 0 10p\n\
             Rb{k} b{k} 0 5k\nCb{k} b{k} 0 5p\nV{k} a{k} b{k} 0\n"
        );
    }
    d
}
/// An inner loop unstable on its own (three poles, gain 10) inside a slow outer one; `i`, `o`:
/// the nodes the inner / outer loop sense.
fn nested(i: &str, o: &str) -> String {
    let mut d = format!("E0 e 0 VALUE={{V(x)-V({i})}}\n");
    let mut p = "e".to_string();
    for (k, g) in [(1, 10), (2, 1), (3, 1)] {
        let out = if k == 3 { "z".into() } else { format!("m{k}") };
        d += &format!(
            "G{k} 0 n{k} {p} 0 1m\nR{k} n{k} 0 1k\nC{k} n{k} 0 1n\nE{k} {out} 0 n{k} 0 {g}\n"
        );
        p = out;
    }
    d + &format!(
        "Gx x1 0 {o} 0 1m\nRx x1 0 1meg\nCx x1 0 1u\nEx x 0 x1 0 1\nRz z 0 1k\nRzi zi 0 1k\n"
    )
}
const LAPLACE: &str = "E1 x 0 fb 0 Laplace=-1e7/(s+100)/(1+s*1e-7)\nRo x y 50\nRl yb 0 1k\n\
                       Cl yb 0 100p\nR0 yb fb 1\nRi fb 0 1meg\n";
fn laplace_t(f: f64) -> Z {
    let s = s_of(f);
    let zi = 1e6;
    let y = lin(1e-3 + 1.0 / (1.0 + zi), 1e-10, s);
    let zl = r(1.0) / y;
    r(1e7) / lin(100.0, 1.0, s) / lin(1.0, 1e-7, s) * r(zi / (1.0 + zi)) * zl / (r(50.0) + zl)
}
const BJT: &str = ".model QN NPN(Is=1e-15 Bf=150 Vaf=80 Rb=50 Cje=1p Cjc=0.8p Tf=200p)\n\
                   Vcc vcc 0 10\nRc1 vcc c1 4.7k\nQ1 c1 b1 0 QN\nQ2 vcc c1 y QN\nRe yb 0 1k\n\
                   Cl yb 0 5p\nRf yb b1 22k\nRs b1 0 2.7k\n";

type Form = Box<dyn Fn(f64) -> Z>;

/// Every single-probe circuit: name, circuit, nodes of the probe, closed form (if any).
fn circuits() -> Vec<(&'static str, String, [&'static str; 2], Option<Form>)> {
    fn f(g: impl Fn(f64) -> Z + 'static) -> Option<Form> {
        Some(Box::new(g))
    }
    let ti = |s: Z| {
        let d = lin(1.0, 1e-6, s);
        r(10.0) / (d * d * d)
    };
    let a = |s: Z| r(1e3) / lin(1.0, 1.0, s);
    vec![
        ("ideal", opamp("xb", "y", "fb"), ["x", "xb"], f(opamp_t)),
        ("out", opamp("x", "yb", "fb"), ["y", "yb"], f(opamp_t)),
        ("outrev", opamp("x", "yb", "fb"), ["yb", "y"], f(opamp_t)),
        ("input", opamp("x", "y", "fbb"), ["fb", "fbb"], f(opamp_t)),
        ("base", STAGE.into(), ["a", "b"], f(stage_t)),
        ("baserev", STAGE.into(), ["b", "a"], f(stage_t)),
        (
            "sense",
            follower("s", "s2"),
            ["s", "s2"],
            f(|w| {
                let s = s_of(w);
                let c = lin(1.0, 1e-8, s);
                r(0.01) / c / (lin(1e-3, 1e-10, s) + r(1e-11) * s / c)
            }),
        ),
        (
            "outer",
            nested("z", "zi"),
            ["z", "zi"],
            f(move |w| {
                let t = ti(s_of(w));
                a(s_of(w)) * t / (r(1.0) + t)
            }),
        ),
        (
            "inner",
            nested("zi", "z"),
            ["z", "zi"],
            f(move |w| {
                let t = ti(s_of(w));
                t / (r(1.0) + a(s_of(w)) * t)
            }),
        ),
        (
            "common",
            nested("zi", "zi"),
            ["z", "zi"],
            f(move |w| ti(s_of(w)) * (r(1.0) + a(s_of(w)))),
        ),
        ("laplace", LAPLACE.into(), ["y", "yb"], f(laplace_t)),
        ("bjt", BJT.into(), ["y", "yb"], None),
    ]
}

/// The column against the closed form and against the deck with the two injections written out
/// (other right-hand sides on the same matrix).
#[test]
fn closed_forms_and_injection_decks() {
    for (name, body, [a, b], form) in circuits() {
        let one = run(name, &format!("{body}{}{AC}", card(a, b)), &[]);
        assert_eq!(one.plots.len(), 1, "{name}");
        let p = &one.plots[0];
        assert_eq!(
            p.names.last().unwrap(),
            "loopgain(vp)",
            "{name}: last column"
        );
        let t = col(p, "loopgain(vp)");
        if let Some(f) = form {
            let want: Vec<Z> = p.x().iter().map(|&w| f(w)).collect();
            compare(name, &t, &want, 1e-6);
        }
        let two = run(name, &format!("{body}{}{AC}", inject(a, b)), &[]);
        assert_eq!(two.plots.len(), 2, "{name}");
        let (va, i) = (format!("V({a})"), "I(Vp)");
        let g = |k: usize, c: &str| col(&two.plots[k], c);
        let (e, i1, v2, q) = (g(0, &va), g(0, i), g(1, &va), g(1, i));
        let want: Vec<Z> = (0..t.len())
            .map(|k| tian(e[k], i1[k], v2[k], q[k]))
            .collect();
        compare(&format!("{name} (injections)"), &t, &want, 1e-7);
    }
}

/// LTspice 17.2.4's node voltage and probe current of the injection runs (same decks, every
/// 20th point): the loop gain formed from them.
#[test]
fn ltspice_injection_runs() {
    for (name, fix, tol) in [
        ("out", "c1_out", 1e-6),
        ("base", "c2_base", 1e-9),
        ("laplace", "c6_lap", 1e-6),
        ("bjt", "c7_bjt", 1e-9),
    ] {
        let Some((_, rows)) = fixture_complex(&format!("loopgain_{fix}")) else {
            return;
        };
        let (_, body, [a, b], _) = circuits().into_iter().find(|c| c.0 == name).unwrap();
        let one = run(name, &format!("{body}{}{AC}", card(a, b)), &[]);
        let t = col(&one.plots[0], "loopgain(vp)");
        assert!(rows.len() > 40);
        for (k, w) in rows.iter().enumerate() {
            let at = 20 * k;
            assert!(
                (one.plots[0].x()[at] / w[0].0 - 1.0).abs() < 1e-12,
                "{name}: axis"
            );
            let z = |i: usize| Z(w[i].0, w[i].1);
            compare(name, &[t[at]], &[tian(z(1), z(2), z(3), z(4))], tol);
        }
    }
}

/// Margins of the log line, and that a bad placement shows: big L / big C agrees at an ideal
/// place and not at a loaded one; a probe outside the loop says so.
#[test]
fn margins_and_placement() {
    let at = |name: &str| {
        let (_, body, [a, b], _) = circuits().into_iter().find(|c| c.0 == name).unwrap();
        (body, a, b)
    };
    for (name, want) in [
        (
            "out",
            "F(0dB) = 74.791 kHz, Phase Margin = 67.0 degrees, Gain Margin not found",
        ),
        ("base", "Phase Margin = 97.0 degrees"),
        ("sense", "Phase Margin = 63.1 degrees"),
        ("outer", "Phase Margin = 90.0 degrees"),
        ("inner", "Phase Margin = -95.8 degrees"),
        ("common", "Phase Margin = -7.1 degrees"),
        (
            "laplace",
            "Phase Margin = 50.8 degrees, Gain Margin = 27.3 dB",
        ),
    ] {
        let (body, a, b) = at(name);
        let got = run(name, &format!("{body}{}{AC}", card(a, b)), &[]);
        let l = log_margin(&got, "vp");
        assert!(l.contains(want), "{name}: {l}");
    }
    // the follower's source lead is not in the loop
    let r0 = run(
        "lead",
        &format!("{}{}{AC}", follower("s", "so"), card("s", "so")),
        &[],
    );
    assert!(
        col(&r0.plots[0], "loopgain(vp)")
            .iter()
            .all(|t| t.abs() < 1e-12)
    );
    let l = log_margin(&r0, "vp");
    assert!(l.contains("may not be in the loop"), "{l}");
    // big L / big C: -V(a)/V(b) of the opened loop
    let lc = |name: &str, body: &str, a: &str, b: &str| {
        let d = format!("{body}Lb {a} {b} 1g\nCb {b} inj 1g\nVi inj 0 0 AC 1\n{AC}");
        let g = run(name, &d, &[]);
        let (va, vb) = (format!("V({a})"), format!("V({b})"));
        let (x, y) = (col(&g.plots[0], &va), col(&g.plots[0], &vb));
        let t: Vec<Z> = x.iter().zip(&y).map(|(&x, &y)| r(0.0) - x / y).collect();
        (g.plots[0].x().to_vec(), t)
    };
    let (body, a, b) = at("ideal");
    let (f, t) = lc("lcideal", &body, a, b);
    let want: Vec<Z> = f.iter().map(|&w| opamp_t(w)).collect();
    compare("big L/C, ideal output", &t, &want, 1e-6);
    let (body, a, b) = at("base");
    let (f, t) = lc("lcbase", &body, a, b);
    let open = |w: f64| {
        let [aa, ab, ..] = stage_y(w);
        ab / aa
    };
    let want: Vec<Z> = f.iter().map(|&w| open(w)).collect();
    compare("big L/C, loaded", &t, &want, 1e-5);
    let far = f
        .iter()
        .filter(|&&w| (open(w) - stage_t(w)).abs() > 0.1 * stage_t(w).abs());
    assert!(
        far.count() > f.len() / 2,
        "big L/C must differ at the loaded wire"
    );
}

/// `dm` and `cm` pairs next to a single probe on one side (another number: the other half of
/// the pair stays closed), several cards in deck order.
#[test]
fn differential_and_common_mode() {
    let body = format!(
        "{}.loopgain V1 V2 dm\n.LOOPGAIN v1 v2 CM\n.loopgain V1\n{AC}",
        pair()
    );
    let got = run("pair", &body, &[]);
    let p = &got.plots[0];
    let names: Vec<&str> = p.names[p.names.len() - 3..]
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(
        names,
        ["loopgain(v1,v2,dm)", "loopgain(v1,v2,cm)", "loopgain(v1)"]
    );
    let form = |g: f64, tau: f64| {
        move |w: f64| {
            let s = s_of(w);
            r(g) / lin(1.0, tau, s) / lin(1e-4 + 2e-4, 15e-12, s)
        }
    };
    let (dm, cm) = (form(0.01, 1e-6), form(0.003, 2e-8));
    let want = |f: &dyn Fn(f64) -> Z| -> Vec<Z> { p.x().iter().map(|&w| f(w)).collect() };
    compare("dm", &col(p, names[0]), &want(&dm), 1e-6);
    compare("cm", &col(p, names[1]), &want(&cm), 1e-6);
    assert!(log_margin(&got, "v1,v2,dm").contains("Phase Margin = 44.5 degrees"));
    assert!(log_margin(&got, "v1,v2,cm").contains("Phase Margin = 40.5 degrees"));
    assert!(log_margin(&got, "v1").contains("Phase Margin = 71.2 degrees"));
}

/// An UNSYMMETRICAL pair, where the differential and the common-mode loop act on each other. The
/// value comes from the admittances alone, without an injection: loads `ya1 ya2` at the driving
/// ends, `yb1 yb2` at the receiving ends, `Gij` = current out of `ai` per volt at `bj`. In modes
/// (`vd = v1 - v2`, `id = (i1 - i2) / 2`, `vc = (v1 + v2) / 2`, `ic = i1 + i2`) a pair of loads has
/// dd = (y1 + y2) / 4, dc = cd = (y1 - y2) / 2, cc = y1 + y2. The other mode stays closed: its
/// voltage is the same on both sides and its currents add to zero, so it is eliminated with
/// `S`. Then `T = (yab + yba) / (yaa + ybb)` as for one wire.
#[test]
fn unsymmetrical_pair() {
    let body = format!(
        "V1 a1 b1 0\nV2 a2 b2 0\nRa1 a1 0 1k\nCa1 a1 0 100p\nRa2 a2 0 3k\nCa2 a2 0 20p\n\
         Rb1 b1 0 10k\nCb1 b1 0 5p\nRb2 b2 0 2k\nCb2 b2 0 40p\nG11 a1 0 b1 0 10m\n\
         G12 a1 0 b2 0 -3m\nG21 a2 0 b1 0 1m\nG22 a2 0 b2 0 4m\n\
         .loopgain V1 V2 dm\n.loopgain V1 V2 cm\n{AC}"
    );
    let got = run("unsym", &body, &[]);
    let p = &got.plots[0];
    let (g11, g12, g21, g22) = (10e-3, -3e-3, 1e-3, 4e-3);
    let gdd = r((g11 - g12 - g21 + g22) / 4.0);
    let gdc = r((g11 + g12 - g21 - g22) / 2.0);
    let gcd = r((g11 - g12 + g21 - g22) / 2.0);
    let gcc = r(g11 + g12 + g21 + g22);
    let modes = |y1: Z, y2: Z| (r(0.25) * (y1 + y2), r(0.5) * (y1 - y2), y1 + y2);
    // `gm`: this mode, `gx`: other mode at b to this mode at a, `gy`: the reverse
    let t = |a: Z, b: Z, ax: Z, bx: Z, s: Z, gm: Z, gx: Z, gy: Z| {
        let yaa = a - (ax + gx) * ax / s;
        let yab = gm - (ax + gx) * (bx + gy) / s;
        let yba = r(0.0) - bx * ax / s;
        let ybb = b - bx * (bx + gy) / s;
        (yab + yba) / (yaa + ybb)
    };
    let want = |dm: bool| -> Vec<Z> {
        let at = |&f: &f64| {
            let s = s_of(f);
            let (add, adc, acc) = modes(lin(1e-3, 100e-12, s), lin(1.0 / 3e3, 20e-12, s));
            let (bdd, bdc, bcc) = modes(lin(1e-4, 5e-12, s), lin(5e-4, 40e-12, s));
            if dm {
                t(add, bdd, adc, bdc, acc + bcc + gcc, gdd, gdc, gcd)
            } else {
                t(acc, bcc, adc, bdc, add + bdd + gdd, gcc, gcd, gdc)
            }
        };
        p.x().iter().map(at).collect()
    };
    compare("dm", &col(p, "loopgain(v1,v2,dm)"), &want(true), 1e-9);
    compare("cm", &col(p, "loopgain(v1,v2,cm)"), &want(false), 1e-9);
}

fn bits(p: &Plot, c: &str) -> Vec<(u64, u64)> {
    complex(p, &c.to_lowercase())
        .iter()
        .map(|z| (z.0.to_bits(), z.1.to_bits()))
        .collect()
}

/// The deck's own columns keep their bits with the card, in every tier, also when `.save`
/// leaves the probe out; the column has the same bits in every tier.
#[test]
fn own_columns_and_tiers_keep_their_bits() {
    for (name, body, [a, b], _) in circuits() {
        // a frequency list of two full lane batches and a rest, and a short sweep
        for ac in [".ac dec 20 1 1g\n", ".ac dec 2 10 10k\n"] {
            let src = format!("{body}Vp {a} {b} 0 AC 1\n");
            let plain = run(name, &format!("{src}{ac}"), &["--mode", "run"]);
            let mut first: Option<Vec<(u64, u64)>> = None;
            for mode in ["ref", "run", "check"] {
                let d = format!("{src}.loopgain Vp\n{ac}");
                let got = run(name, &d, &["--mode", mode]);
                let (p, q) = (&got.plots[0], &plain.plots[0]);
                assert_eq!(p.names[..p.names.len() - 1], q.names[..], "{name} {mode}");
                for c in &q.names[1..] {
                    assert_eq!(bits(p, c), bits(q, c), "{name} {mode} {c}");
                }
                let t = bits(p, "loopgain(vp)");
                assert_eq!(first.get_or_insert_with(|| t.clone()), &t, "{name} {mode}");
            }
            let d = format!("{src}.loopgain Vp\n.save V({a})\n{ac}");
            let got = run(name, &d, &[]);
            assert_eq!(got.plots[0].names.len(), 3, "{:?}", got.plots[0].names);
            assert_eq!(
                bits(&got.plots[0], "loopgain(vp)"),
                first.unwrap(),
                "{name} .save"
            );
        }
    }
}

/// `.step` (serial and parallel the same), `.meas` on the column, one log line per step, and
/// the probe source's own `AC` value and `Rser` (side B).
#[test]
fn step_meas_and_source_parameters() {
    let body = opamp("x", "yb", "fb").replace("CL yb 0 10n", "CL yb 0 {cl}");
    let d = format!(
        "{body}{}.step param cl list 1n 10n 100n\n{AC}\
         .meas ac fc WHEN mag(loopgain(vp))=1\n\
         .meas ac pm FIND 180+ph(LoopGain(Vp)) WHEN mag(loopgain(vp))=1\n",
        card("y", "yb")
    );
    let one = run("step", &d, &["--jobs", "1"]);
    let four = run("step", &d, &["--jobs", "4"]);
    assert_eq!((one.plots.len(), four.plots.len()), (3, 3));
    for (p, q) in one.plots.iter().zip(&four.plots) {
        assert_eq!(bits(p, "loopgain(vp)"), bits(q, "loopgain(vp)"));
    }
    let lines: Vec<&str> = one
        .log
        .lines()
        .filter(|l| l.contains("Loop gain vp:"))
        .collect();
    assert_eq!(lines.len(), 3, "{}", one.log);
    assert!(
        lines[1].contains("F(0dB) = 74.791 kHz, Phase Margin = 67.0"),
        "{lines:?}"
    );
    // the .meas tables hold the same crossover and margin, interpolated linearly between two
    // points of the sweep as every .meas: 74800.7 Hz, and 67.04 degrees printed as 36.5271 dB
    assert!(one.log.contains("(36.5271dB"), "{}", one.log);
    assert!(one.log.contains("74800.7"), "{}", one.log);

    let plain = run(
        "rser0",
        &format!("{}{}{AC}", opamp("x", "yb", "fb"), card("y", "yb")),
        &[],
    );
    let t = col(&plain.plots[0], "loopgain(vp)");
    let src = "Vp y yb 0 AC 3 40\n.loopgain Vp\n";
    let ac = run(
        "ownac",
        &format!("{}{src}{AC}", opamp("x", "yb", "fb")),
        &[],
    );
    assert_eq!(
        bits(&ac.plots[0], "loopgain(vp)"),
        bits(&plain.plots[0], "loopgain(vp)")
    );
    // Rser in series with the load side: the same as a resistor drawn there
    let with = |v: &str| run("rser", &format!("{}{v}{AC}", opamp("x", "yb", "fb")), &[]);
    let a = with("Vp y yb 0 Rser=30\n.loopgain Vp\n");
    let b = with("Vp y m 0\nRm m yb 30\n.loopgain Vp\n");
    let (a, b) = (
        col(&a.plots[0], "loopgain(vp)"),
        col(&b.plots[0], "loopgain(vp)"),
    );
    compare("Rser", &a, &b, 1e-9);
    assert!((a[600] - t[600]).abs() > 1e-3 * t[600].abs());
}

/// A probe inside a subcircuit, named by its path as the input of `.noise`.
#[test]
fn probe_in_a_subcircuit() {
    let d = format!(
        "X1 y fb amp\nCL y 0 10n\nRL y 0 1k\nR2 y fb 10k\nR1 fb 0 1k\nRi fb 0 100k\n\
         .subckt amp o in\nGa p 0 in 0 1m\nRp p 0 100meg\nCp p 0 159.155p\nE1 x 0 p 0 1\n\
         Vp x x2 0\nRo x2 o 100\n.ends\n{AC}.loopgain X1.Vp\n\
         .meas ac fc WHEN mag(loopgain(x1.vp))=1\n"
    );
    let got = run("sub", &d, &[]);
    assert_eq!(got.plots[0].names.last().unwrap(), "loopgain(x1.vp)");
    let want = "Loop gain x1.vp: F(0dB) = 74.791 kHz, Phase Margin = 67.0";
    assert!(got.log.contains(want), "{}", got.log);
    assert!(got.log.contains("=1 AT 74800.7"), "{}", got.log);
}

/// A deck's own `.func loopgain` keeps working in `.meas`.
#[test]
fn user_function_named_loopgain() {
    let d = "V1 a 0 AC 1\nR1 a b 1k\nR2 b 0 1k\n.func loopgain(x) {x*4}\n.param kk=3\n\
             .ac dec 2 1 10\n.meas ac m1 FIND loopgain(V(b)) AT 2\n.meas ac m2 PARAM loopgain(kk)\n";
    let got = run("userfn", d, &[]);
    assert!(
        got.log.contains("m1: loopgain(v(b))=(6.0206dB"),
        "{}",
        got.log
    );
    let m2 = got.log.lines().find(|l| l.starts_with("m2")).unwrap_or("");
    assert!(m2.contains("(21.5836dB"), "{m2:?} in {}", got.log);
}

/// Every error and notice.
#[test]
fn messages() {
    let amp = opamp("x", "yb", "fb");
    let e = |v: &str| fails("msg", &format!("{amp}{v}{AC}"));
    for (v, want) in [
        ("Vp y yb 0\n.loopgain Vq\n", "Vq does not exist"),
        ("Vp y yb 0\n.loopgain Vq\n", "use one of vp"),
        ("Vp y yb 0\n.loopgain RL\n", "RL is not a voltage source"),
        (
            "Vp y yb 0\nVg g 0 1\nRg g 0 1\n.loopgain Vg\n",
            "one end of the source is ground",
        ),
        (
            "Vp y yb 0 Rser=1\nVg g 0 1 Rser=2\n.loopgain Vg\n",
            "one end of the source is ground",
        ),
        (
            "Vp y yb 0 Cpar=1p\n.loopgain Vp\n",
            "Cpar= of the source bridges the probe",
        ),
        ("Vp y yb 0\n.loopgain\n", "write .loopgain Vname"),
        ("Vp y yb 0\n.loopgain Vp Vp\n", "write .loopgain Vname"),
        ("Vp y yb 0\n.loopgain Vp Vp dm\n", "two different sources"),
        (
            "Vp y yb 0\n.loopgain Vp\n.loopgain vp\n",
            "the same probe twice",
        ),
        (
            "Vp y m 0\nVn y yb 0\nRm m yb 1\n.loopgain Vp Vn dm\n",
            "share a node",
        ),
    ] {
        let got = e(v);
        assert!(got.contains(want), "{v}: {got}");
    }
    let probe = "Vp y yb 0\n.loopgain Vp\n";
    // without .ac the card is dropped and the run goes on
    for (an, col) in [(".tran 1u 10u\n", "v(yb)"), (".op\n", "v(yb)")] {
        let got = run("noac", &format!("{amp}{probe}{an}"), &[]);
        assert!(
            got.stderr.contains("the loop gain needs an .ac analysis"),
            "{}",
            got.stderr
        );
        assert!(
            got.log.contains("the loop gain needs an .ac analysis"),
            "{}",
            got.log
        );
        assert!(got.plots[0].names.iter().all(|n| !n.contains("loopgain")));
        assert!(!real(&got.plots[0], col).is_empty());
    }
    let nz = format!("{amp}{probe}V9 q 0 AC 1\nR9 q yb 1meg\n.noise V(yb) V9 dec 2 1 1k\n");
    let got = run("noise", &nz, &[]);
    assert!(
        got.stderr.contains("the loop gain needs an .ac analysis"),
        "{}",
        got.stderr
    );
    // switching parts: a notice, once also with .step, and the run goes on
    let sw = "S1 q 0 c 0 SWM\n.model SWM SW(Ron=1 Roff=1meg Vt=0.5)\nVc c 0 PULSE(0 1 0 1n 1n 1u 2u)\n\
              Rq q 0 1k\n.param u=1\nRu q 0 {u}\n.step param u list 1 2\n";
    let got = run("sw", &format!("{amp}{probe}{sw}{AC}"), &[]);
    let n = "this circuit contains switching parts (s1, vc)";
    assert_eq!(got.stderr.matches(n).count(), 1, "{}", got.stderr);
    assert!(got.log.contains(n), "{}", got.log);
    assert!(
        got.stderr.contains(".fra with an @ device"),
        "{}",
        got.stderr
    );
    // none without them
    let got = run("quiet", &format!("{amp}{probe}{AC}"), &[]);
    assert!(!got.stderr.contains("NOTICE"), "{}", got.stderr);
}

/// `analyze stability` without a signal: one entry per probe and step, the numbers of the
/// column named as SIGNAL; a usage error without a probe.
#[test]
fn analyze_without_signal() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-loopan-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let d = dir.join("pair.net");
    let body = pair().replace("Rd pd 0 1k", "Rd pd 0 {rd}");
    let text =
        format!("{body}.loopgain V1 V2 dm\n.loopgain V1 V2 cm\n.step param rd list 1k 2k\n{AC}");
    std::fs::write(&d, deck("pair", &text)).unwrap();
    let an = |args: &[&str]| {
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["analyze", "stability"])
            .args(args)
            .output_timeout()
            .expect("spawn fastspice");
        let t = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (
            out.status.code().unwrap_or(-1),
            t(&out.stdout),
            t(&out.stderr),
        )
    };
    let (code, out, err) = an(&[d.to_str().unwrap(), "--json", "--no-ltspice-lib"]);
    assert_eq!(code, 0, "{err}");
    let j: serde_json::Value = serde_json::from_str(&out).unwrap();
    let runs = j["runs"].as_array().unwrap();
    let id: Vec<(u64, &str)> = (runs.iter())
        .map(|r| (r["step"].as_u64().unwrap(), r["signal"].as_str().unwrap()))
        .collect();
    let (dm, cm) = ("loopgain(v1,v2,dm)", "loopgain(v1,v2,cm)");
    assert_eq!(id, [(1, dm), (1, cm), (2, dm), (2, cm)]);
    assert_eq!(j["options"]["signal"], format!("{dm} {cm}"));
    let raw = dir.join("pair.raw");
    let raw = raw.to_str().unwrap();
    for (sig, at) in [(dm, 0), (cm, 1)] {
        let (code, out, err) = an(&[raw, sig, "--json"]);
        assert_eq!(code, 0, "{err}");
        let one: serde_json::Value = serde_json::from_str(&out).unwrap();
        for (k, r) in one["runs"].as_array().unwrap().iter().enumerate() {
            assert_eq!(r["loop"], runs[2 * k + at]["loop"], "{sig} step {k}");
        }
    }
    let (code, out, _) = an(&[raw, "--steps", "2"]);
    assert_eq!(code, 0);
    assert_eq!(out.matches(".step").count(), 0, "{out}");
    assert!(out.contains(&format!("phase_margin({cm})=4.04")), "{out}");
    let (code, out, _) = an(&[raw]);
    assert_eq!((code, out.matches(".step rd=").count()), (0, 2), "{out}");
    // no probe in the deck
    std::fs::write(&d, deck("pair", &format!("{}{AC}", pair()))).unwrap();
    let (code, _, err) = an(&[d.to_str().unwrap(), "--no-ltspice-lib"]);
    assert_eq!(code, 2);
    assert!(err.contains("no loopgain(...) column"), "{err}");
    std::fs::remove_dir_all(&dir).ok();
}

/// The log of an ordinary `.ac` says when the sweep is too coarse for the margins.
/// T = 20 / (1 + jf/1k)^3: -25.1 deg at 2523.5 Hz; two points would give +166.5 deg.
#[test]
fn a_coarse_sweep_is_not_silent() {
    let body = |sweep: &str| {
        let mut s = String::from("Vp x in 0\nRin in 0 1meg\n");
        for (i, (from, gain)) in [("in", 20), ("p1", 1), ("p2", 1)].iter().enumerate() {
            let i = i + 1;
            s += &format!(
                "E{i} d{i} 0 {from} 0 {gain}\nR{i} d{i} p{i} 1k\nC{i} p{i} 0 159.154943091895n\n"
            );
        }
        s + &format!("E4 x 0 p3 0 -1\n.loopgain Vp\n{sweep}\n")
    };
    let r = run("coarse", &body(".ac lin 2 400 20k"), &[]);
    let line = log_margin(&r, "vp");
    assert!(
        line.contains("Phase Margin not decided") && !line.contains("166"),
        "{line}"
    );
    assert!(
        r.log
            .contains("WARNING: loop gain vp: |T| crosses 0 dB between 400 and 20000 Hz")
    );
    let r = run("fine", &body(".ac dec 100 100 100k"), &[]);
    let line = log_margin(&r, "vp");
    assert!(line.contains("Phase Margin = -25.1 degrees"), "{line}");
    assert!(line.contains("Gain Margin = -8.0 dB"), "{line}");
    assert!(!r.log.contains("WARNING: loop gain"), "{}", r.log);
}
