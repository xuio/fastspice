//! `.ac ... hb`: small signals on a `.hb` solution, against closed forms, `.ac` without a
//! large tone, and `.hb` with the small signal as one more tone.

use fs_core::{ExecTier, PlanOptions, RunStats, Sim, SimError, plan};
use fs_ir::output::Waveforms;

type C = (f64, f64);

fn try_text(text: &str, tier: ExecTier) -> Result<(Waveforms, RunStats), String> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = fs_spec::manifest_dir!().join("../../tests/decks/hb");
    // (wasm has neither a temporary folder nor process ids)
    let (tmp, id) = if cfg!(target_family = "wasm") {
        ("/tmp".into(), 0)
    } else {
        (std::env::temp_dir(), std::process::id())
    };
    let f = tmp.join(format!("fs_hbs_{id}_{n}.net"));
    // files the deck names stand beside the decks
    let text = text.replace("DIR/", &format!("{}/", dir.display()));
    std::fs::write(&f, text).unwrap();
    let d = fs_front::load(&f, &fs_front::FrontOptions::default()).expect("deck loads");
    std::fs::remove_file(&f).unwrap();
    if d.has_errors() {
        return Err(d.render_diagnostics());
    }
    let c = d
        .circuits
        .into_iter()
        .next()
        .map(std::sync::Arc::unwrap_or_clone);
    let c = c.unwrap();
    let p = plan(&c, &PlanOptions::default()).map_err(|d| format!("{d:?}"))?;
    let mut w = Waveforms::default();
    let mut s = Sim::new(&p).unwrap();
    let r = match c.analyses[0] {
        fs_ir::Analysis::Ac { .. } => s.run_ac(tier, &mut w),
        fs_ir::Analysis::Hb { .. } => s.run_hb(tier, &mut w),
        _ => s.run_tran(tier, &mut w),
    };
    match r {
        Ok(st) => Ok((w, st)),
        Err(SimError::OpFailed { reason }) => Err(reason),
        Err(SimError::RunDeclined { key, reason }) => Err(format!("{key}: {reason}")),
        Err(e) => Err(e.to_string()),
    }
}

fn deck(name: &str) -> String {
    let p = fs_spec::manifest_dir!().join(format!("../../tests/decks/hb/{name}.net"));
    std::fs::read_to_string(p).unwrap()
}

/// T0 and T1 in lockstep.
fn run(text: &str) -> (Waveforms, RunStats) {
    try_text(text, ExecTier::Check).unwrap_or_else(|e| panic!("{e}\n{text}"))
}

fn warnings(s: &RunStats) -> Vec<&String> {
    // (a NOTICE of .loopgain has the word in its text)
    (s.notes.iter())
        .filter(|n| n.starts_with("WARNING"))
        .collect()
}

fn at(w: &Waveforms, name: &str, f: f64) -> C {
    let k = (w.columns.iter())
        .position(|c| c.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| panic!("{name} in {:?}", w.columns));
    let r = (w.scale.iter())
        .position(|x| (x - f).abs() <= 1e-7 * f)
        .unwrap_or_else(|| panic!("{f} in {:?}", w.scale));
    (w.data[k][2 * r], w.data[k][2 * r + 1])
}

fn size(z: C) -> f64 {
    fs_libm::hypot(z.0, z.1)
}

/// `m exp(j a)`
fn polar(m: f64, a: f64) -> C {
    (m * fs_libm::cos(a), m * fs_libm::sin(a))
}

fn close(a: C, b: C, tol: f64, what: &str) {
    let d = size((a.0 - b.0, a.1 - b.1));
    assert!(d <= tol, "{what}: {a:?} against {b:?}: {d:e} > {tol:e}");
}

fn name(node: &str, k: &[i32]) -> String {
    if k.iter().all(|k| *k == 0) {
        return node.into();
    }
    let k: Vec<String> = k.iter().map(i32::to_string).collect();
    node.replace(')', &format!("@{})", k.join(":")))
}

const PI: f64 = std::f64::consts::PI;
/// Thermal voltage of the diode model at 27 C.
const VT: f64 = 1.3806503e-23 * 300.15 / 1.602176462e-19;

/// Modified Bessel function by its series.
fn bessel_i(n: i32, x: f64) -> f64 {
    let n = n.unsigned_abs();
    let mut t = (1..=n).fold(1.0, |t, k| t * x / 2.0 / f64::from(k));
    let mut s = 0.0;
    for k in 1..200u32 {
        s += t;
        t *= x * x / 4.0 / (f64::from(k) * f64::from(k + n));
    }
    s
}

/// `g(t) = IS/VT exp(V(t)/VT)`: the sideband k of the diode's current is `g_k v`.
#[test]
fn diode_conductance_is_bessel() {
    let (w, st) = run(&deck("ss_diode"));
    assert!(warnings(&st).is_empty(), "{:?}", st.notes);
    let z = 0.2 / VT;
    let g = 1e-12 / VT * fs_libm::exp(0.3 / VT) * 1e-3;
    for f in [10e3, 300e3, 1.4e6] {
        for k in -6..=6 {
            let want = polar(g * bessel_i(k, z), -PI / 2.0 * f64::from(k));
            let got = at(&w, &name("I(D1)", &[k]), f);
            close(got, want, 1e-9 * g * bessel_i(0, z), &format!("{f} @{k}"));
            let v = at(&w, &name("I(V1)", &[k]), f);
            close((-v.0, -v.1), want, 1e-9 * g * bessel_i(0, z), "source");
        }
    }
}

/// `v = q / C(t)` with `C = C0 (1 + m sin)`: the lines of `1 / (1 + m sin)` are powers.
#[test]
fn pumped_capacitor() {
    let (w, st) = run(&deck("ss_varactor"));
    assert!(warnings(&st).is_empty(), "{:?}", st.notes);
    let m: f64 = 0.5;
    let root = (1.0 - m * m).sqrt();
    let rho = (1.0 - root) / m;
    for f in [1e6, 13e6] {
        let q0 = 1e-6 / (2.0 * PI * f) / 1e-12;
        for k in -5i32..=5 {
            // 1/(1 + m cos p) = (1/root) sum (-rho)^|k| exp(j k p), p = theta - 90 deg
            let mag = q0 / root * fs_libm::powi(rho, k.abs()) * if k % 2 == 0 { 1.0 } else { -1.0 };
            let want = polar(mag, -PI / 2.0 * f64::from(k + 1));
            let got = at(&w, &name("V(a)", &[k]), f);
            close(got, want, 1e-8 * q0, &format!("{f} @{k}"));
            // the capacitor takes the source's current at k = 0 and none elsewhere
            let i = at(&w, &name("I(C1)", &[k]), f);
            let want = if k == 0 { (1e-6, 0.0) } else { (0.0, 0.0) };
            close(i, want, 1e-8 * 1e-6, &format!("I(C1) {f} @{k}"));
        }
    }
}

/// Polarity switch: the line k of `tanh(A sin)` by quadrature; `2/pi` for a hard switch.
#[test]
fn switching_mixer() {
    let (w, st) = run(&deck("ss_switch"));
    assert!(warnings(&st).is_empty(), "{:?}", st.notes);
    let n = 4096;
    let line: f64 = (0..n)
        .map(|j| {
            let s = fs_libm::sin(2.0 * PI * f64::from(j) / f64::from(n));
            fs_libm::tanh(40.0 * s) * s / f64::from(n)
        })
        .sum();
    for k in [-1, 1] {
        let got = size(at(&w, &name("V(out)", &[k]), 110e6));
        assert!((got - line).abs() < 1e-9, "@{k}: {got} against {line}");
        // tanh(40 sin) is 0.05 % away from the hard switch
        assert!((got - 2.0 / PI).abs() < 5e-4, "{got}");
    }
    assert!(size(at(&w, "V(out)", 110e6)) < 1e-9);
}

/// Without a large tone: every column as in `.ac`.
#[test]
fn no_tone_is_ac() {
    let parts = "\
VT t 0 SINE(0 0 10Meg)\nRT t a 1k\n\
VCC vcc 0 5\nVS s 0 0.6 AC 1 30\nRS s a 50\nL1 a b 100n Rser=0.1\nC1 b 0 10p\n\
T1 b 0 c 0 Z0=60 Td=2n\nRC c 0 70\nS1 c 0 d 0 cf_snp_on\nRD d 0 50\n\
D1 b e DX\nRE e 0 200\n\
RB vcc h 100k\nCB b h 1n\nQ1 q h 0 QX\nRQ vcc q 1k\n\
M1 md mg ms 0 MX W=20u L=1u\nRM vcc md 2k\nRG vcc mg 100k\nRG2 mg 0 100k\nCG b mg 20p\nRSS ms 0 100\n\
J1 jd b js JX\nRJ vcc jd 1k\nRJS js 0 300\n\
B1 0 bo I=1m*V(b)*V(q)\nRBO bo 0 1k\nE1 eo 0 q e 2\nREO eo 0 1k\n\
I1 0 bo AC 1m\n\
.model DX D(IS=1e-12 N=1.05 CJO=4p TT=1n RS=2)\n\
.model QX NPN(IS=1e-15 BF=100 RB=20 RC=2 RE=0.5 CJE=1p CJC=0.7p TF=30p VAF=60)\n\
.model MX NMOS(VTO=1 KP=100u LAMBDA=0.02 CGSO=1n CGDO=1n CBD=10f CBS=10f PHI=0.7 GAMMA=0.4)\n\
.model JX NJF(VTO=-2 BETA=1m CGS=2p CGD=1p)\n\
{TIGHT}\n";
    let parts = parts.replace(
        "S1 c 0 d 0 cf_snp_on",
        "XS c d SNP2\n.snp SNP2 DIR/cf_snp_on.s2p",
    );
    // both solve the same operating point: its tolerance must be out of the way
    let tight = "reltol=1e-9 vntol=1e-13 abstol=1e-16";
    let worst = |options: &str| {
        let parts = parts.replace("{TIGHT}", &format!(".options {options}"));
        let two = run_or_plain(&parts, ".hb 10Meg order=5\n.ac dec 3 10k 300Meg hb\n");
        let one = run_or_plain(&parts, ".ac dec 3 10k 300Meg\n");
        let largest = |v: &[f64]| {
            v.iter()
                .fold(0.0, |m: f64, v| if v.abs() > m { v.abs() } else { m })
        };
        let mut worst = (0.0, String::new());
        for (k, n) in one.columns.iter().enumerate() {
            let top = largest(&one.data[k]);
            for (r, f) in one.scale.iter().enumerate() {
                let g = |w: &Waveforms| (w.data[k][2 * r], w.data[k][2 * r + 1]);
                let (a, b) = (g(&two), g(&one));
                assert!(a.0.is_finite(), "{n} is not available");
                // a current is a sum of parts of some mS that cancel: rounding is 1e-19 A
                let floor = if n.starts_with('I') { 1e-6 } else { 0.0 };
                let d = size((a.0 - b.0, a.1 - b.1)) / (size(b) + 1e-3 * top + floor);
                if d > worst.0 {
                    worst = (d, format!("{n} at {f}"));
                }
            }
        }
        // nothing at any other sideband
        for (k, n) in two.columns.iter().enumerate().skip(one.columns.len()) {
            assert!(largest(&two.data[k]) < 1e-14, "{n}");
        }
        worst
    };
    // `.ac` leaves out a MOSFET's drain-source gmin as LTspice does, the transient equations
    // `.hb` stands on have it: the only difference there is
    let w = worst(&format!("{tight} gmin=1e-18"));
    // `.hb` ends 1e-3 of reltol from its solution, so the two linearise at states 1e-12 apart
    assert!(w.0 < 5e-12, "{w:?}");
    let w = worst(tight);
    assert!(w.0 < 5e-9, "{w:?}");
}

fn run_or_plain(parts: &str, cards: &str) -> Waveforms {
    run(&format!("* t\n{parts}{cards}.end\n")).0
}

/// The sidebands of a small sine against `.hb` with that sine as one more tone. `tones`: the
/// large ones; `fs`: the small one.
fn against_hb(what: &str, tones: &[(f64, u32)], fs: f64, body: &str, nodes: &[&str]) {
    let n = tones.len();
    let list = |v: Vec<String>, s: &str| v.join(s);
    let f = list(tones.iter().map(|t| format!("{}", t.0)).collect(), " ");
    let o = list(tones.iter().map(|t| format!("{}", t.1)).collect(), ",");
    let max = tones.iter().map(|t| t.1).max().unwrap();
    let opt = ".options reltol=1e-8 vntol=1e-10 abstol=1e-14 fs_hbside=3\n";
    let small = 1e-5;
    let (a, st) = run(&format!(
        "* {what}\n{body}VS s 0 0 AC {small} -90\n{opt}.hb {f} order={o} maxorder={max}\n.ac list {fs} hb\n.end\n"
    ));
    assert!(warnings(&st).is_empty(), "{what}: {:?}", st.notes);
    let (b, _) = run(&format!(
        "* {what}\n{body}VS s 0 SINE(0 {small} {fs})\n{opt}.hb {f} {fs} order={o},1 maxorder={}\n.end\n",
        max + 1
    ));
    let mut ks = vec![vec![]];
    for _ in 0..n {
        ks = (ks.iter())
            .flat_map(|k: &Vec<i32>| {
                (-3..=3).map(|v| k.iter().copied().chain([v]).collect::<Vec<i32>>())
            })
            .filter(|k| k.iter().map(|v| v.abs()).sum::<i32>() <= 3)
            .collect();
    }
    for node in nodes {
        let top = (ks.iter())
            .map(|k| size(at(&a, &name(node, k), fs)))
            .fold(0.0, |m, v| if v > m { v } else { m });
        let mut big = 0;
        for k in &ks {
            let x = at(&a, &name(node, k), fs);
            let side: f64 = fs
                + k.iter()
                    .zip(tones)
                    .map(|(&k, t)| f64::from(k) * t.0)
                    .sum::<f64>();
            let y = at(&b, node, side.abs());
            let y = if side < 0.0 { (y.0, -y.1) } else { y };
            close(x, y, 1e-5 * top, &format!("{what}: {node} @{k:?}"));
            big += usize::from(size(x) > 1e-3 * top);
        }
        assert!(big >= 4, "{what}: {node}: only {big} sidebands above 1e-3");
    }
}

const DIODE: &str = "V1 l 0 SINE(0.2 0.8 100Meg)\nR1 l a 50\nR2 s a 50\nD1 a b DX\n\
T1 b 0 out 0 Z0=60 Td=3n\nR3 out 0 200\nC3 out 0 5p\n.model DX D(IS=1e-12 N=1.05 CJO=2p TT=0.1n)\n";

#[test]
fn diode_mixer_is_two_tone_hb() {
    against_hb(
        "diode mixer",
        &[(100e6, 15)],
        111.3e6,
        DIODE,
        &["V(out)", "I(D1)", "I(V1)"],
    );
}

#[test]
fn two_large_tones_are_three_tone_hb() {
    let body = "V1 l 0 SINE(0.1 0.15 100Meg)\nV2 m l SINE(0 0.1 137Meg)\nR1 m a 50\nR2 s a 50\n\
D1 a b DX\nR3 b 0 200\nC3 b 0 5p\n.model DX D(IS=1e-9 N=1.05 CJO=2p TT=0.1n)\n";
    against_hb(
        "two large tones",
        &[(100e6, 5), (137e6, 5)],
        111.3e6,
        body,
        &["V(b)", "I(D1)"],
    );
}

/// A Gilbert cell's core driven hard, 6 junction transistors.
#[test]
fn gilbert_is_two_tone_hb() {
    let body = "VCC vcc 0 5\nVB b0 0 2.8\nVL lp b0 SINE(0 0.1 100Meg)\nEL ln b0 lp b0 -1\n\
VR r0 0 1.6\nES rp r0 s 0 0.5\nEN rn r0 s 0 -0.5\n\
Q1 o1 lp e1 QX\nQ2 o2 ln e1 QX\nQ3 o1 ln e2 QX\nQ4 o2 lp e2 QX\nQ5 e1 rp t1 QX\nQ6 e2 rn t2 QX\n\
RT1 t1 t 50\nRT2 t2 t 50\nRT t 0 500\nRL1 vcc o1 500\nRL2 vcc o2 500\nCL o1 o2 1p\n\
.model QX NPN(IS=1e-16 BF=100 RB=50 RC=10 RE=1 CJE=50f CJC=30f TF=10p)\n";
    against_hb(
        "gilbert",
        &[(100e6, 21)],
        113e6,
        body,
        &["V(o1)", "I(RL1)", "Ib(Q1)", "Ic(Q1)", "Ie(Q1)"],
    );
    // the collector currents by Kirchhoff's law at o1
    let (w, _) = run(&format!(
        "* t\n{body}VS s 0 0 AC 1\n.hb 100Meg order=21\n.ac list 113Meg hb\n.end\n"
    ));
    for k in -1..=1 {
        let i = |n: &str| at(&w, &name(n, &[k]), 113e6);
        let (a, b, c, r) = (i("Ic(Q1)"), i("Ic(Q3)"), i("I(CL)"), i("I(RL1)"));
        let sum = (a.0 + b.0 + c.0, a.1 + b.1 + c.1);
        close(
            sum,
            r,
            1e-10 * (size(a) + size(c)),
            &format!("currents into o1 @{k}"),
        );
    }
}

/// A MOS and a JFET mixer; the drain currents too.
#[test]
fn fets_are_two_tone_hb() {
    let body = "VD vdd 0 5\nVL l 0 SINE(1.6 0.9 50Meg)\nRL l g 50\nRS s g 200\nM1 d g 0 0 MX W=100u L=1u\n\
RD vdd d 1k\nCD d 0 2p\nJ1 jd g2 0 JX\nRJ vdd jd 500\nCJ g g2 100p\nRJ2 g2 n 10k\nVN n 0 -1\n\
.model MX NMOS(VTO=1 KP=100u LAMBDA=0.02 CGSO=1n CGDO=0.5n CBD=1p)\n.model JX NJF(VTO=-2 BETA=2m RD=10 RS=5 CGS=2p CGD=1p)\n";
    against_hb(
        "fets",
        &[(50e6, 31)],
        53e6,
        body,
        &["V(d)", "V(jd)", "Id(M1)", "Id(J1)"],
    );
}

/// Too few harmonics for the small signal are said; enough are not.
#[test]
fn set_size_is_checked() {
    let d = |o: u32| {
        format!("* t\n{DIODE}VS s 0 0 AC 1\n.hb 100Meg order={o}\n.ac list 111Meg hb\n.end\n")
    };
    let (_, st) = run(&d(3));
    let w = warnings(&st);
    assert!(
        w.iter().any(|w| w.contains("for the small signal")),
        "{w:?}"
    );
    let (_, st) = run(&d(31));
    assert!(warnings(&st).is_empty(), "{:?}", st.notes);
}

/// An offset on half a tone: k = 0 and k = -1 are one line of the real spectrum.
#[test]
fn half_a_tone_is_said() {
    let d = |f: &str| format!("* t\n{DIODE}VS s 0 0 AC 1\n.hb 100Meg\n.ac list {f} hb\n.end\n");
    let said = |f: &str| run(&d(f)).1.notes.iter().any(|n| n.contains("same line"));
    assert!(said("50Meg") && said("200Meg") && !said("51Meg"));
}

/// The word: at the end only, with a `.hb` card, in any order of the cards.
#[test]
fn the_word_hb() {
    let e = |t: &str| {
        try_text(
            &format!("* t\n{DIODE}VS s 0 0 AC 1\n{t}.end\n"),
            ExecTier::Check,
        )
    };
    let ac = ".ac list 111Meg hb\n";
    let a = e(&format!(".hb 100Meg\n{ac}")).unwrap().0;
    let b = e(&format!("{ac}.op\n.hb 100Meg\n")).unwrap().0;
    assert!(a.columns == b.columns && a.data == b.data);
    assert!(
        a.columns.iter().any(|c| c == "V(out@-1)"),
        "{:?}",
        a.columns
    );
    let no = e(ac).unwrap_err();
    assert!(
        no.contains("fs:hb:no-card") && no.contains(".hb card"),
        "{no}"
    );
    let two = e(".hb 100Meg\n.ac list 111Meg\n").unwrap_err();
    assert!(two.contains("lt:analysis:multiple"), "{two}");
    let two = e(&format!("{ac}.hb 100Meg\n.hb 50Meg\n")).unwrap_err();
    assert!(two.contains("lt:analysis:multiple"), "{two}");
    // a parameter and a node named hb: the plain .ac, as without the feature
    let p = |t: &str| {
        run(&format!(
            "* t\n.param hb=2k\nV1 hb 0 AC 1\nR1 hb out {{hb}}\nC1 out 0 1n\n{t}.end\n"
        ))
        .0
    };
    for t in [
        ".ac list 1k hb\n",
        ".ac list 1k {hb}\n",
        ".ac dec 1 1k hb\n",
    ] {
        let w = p(t);
        assert_eq!(w.scale, vec![1e3, 2e3], "{t}");
        assert!(w.columns.iter().all(|c| !c.contains('@')));
    }
    // the output option and the sidebands a .meas names
    let w = e(&format!(
        "{ac}.hb 100Meg\n.meas ac x FIND mag(V(out@-4)) AT=111Meg\n.options fs_hbside=0\n"
    ));
    let c = w.unwrap().0.columns;
    let sides: Vec<&String> = c.iter().filter(|c| c.starts_with("V(out")).collect();
    assert_eq!(sides, ["V(out)", "V(out@-4)"]);
    let bad = e(&format!("{ac}.hb 100Meg\n.options fs_hbside=1.5\n")).unwrap_err();
    assert!(bad.contains("fs_hbside"), "{bad}");
}

/// The other reference decks run without a warning.
#[test]
fn decks_run_clean() {
    for d in ["ss_mixer", "ss_ldo"] {
        let (w, st) = run(&deck(d));
        assert!(warnings(&st).is_empty(), "{d}: {:?}", st.notes);
        assert!(w.data.iter().flatten().all(|v| v.is_finite()), "{d}");
    }
}

/// The line at `f` over the last `win` seconds of a waveform that is straight between its points.
fn line(w: &Waveforms, name: &str, f: f64, win: f64) -> C {
    let y = &w.data[(w.columns.iter())
        .position(|c| c.eq_ignore_ascii_case(name))
        .unwrap()];
    let t = &w.scale;
    let end = t[t.len() - 1];
    let om = std::f64::consts::TAU * f;
    let mut z = (0.0, 0.0);
    for k in 1..t.len() {
        // time from the end of the run, which is a whole number of periods
        let (mut a, b) = (t[k - 1] - end, t[k] - end);
        if b <= -win || b <= a {
            continue;
        }
        let slope = (y[k] - y[k - 1]) / (b - a);
        let mut ya = y[k - 1];
        if a < -win {
            ya += slope * (-win - a);
            a = -win;
        }
        // integral of y exp(-j om t): parts
        let (ea, eb) = (polar(1.0, -om * a), polar(1.0, -om * b));
        z.0 += (ya * ea.1 - y[k] * eb.1) / om + slope * (eb.0 - ea.0) / (om * om);
        z.1 += (ya * -ea.0 + y[k] * eb.0) / om + slope * (eb.1 - ea.1) / (om * om);
    }
    (2.0 * z.0 / win, 2.0 * z.1 / win)
}

/// The sidebands in a settled `.tran` with a small sine: half the difference of two runs with
/// the sine and its negative, so that the large signal and its errors cancel.
/// `fs_lrpar=0`: `.tran` alone has a damping resistor at each inductor.
#[test]
fn transient_has_the_same_sidebands() {
    let mixer = deck("ss_mixer").replace("VRF rf 0 0 AC 1\n", "");
    let mixer = mixer.split(".hb").next().unwrap();
    let fet = "* fet\nVCC vdd 0 5\nVL l 0 SINE(1.6 0.9 50Meg)\nRL l g 50\nRS rf g 200\n\
               M1 d g 0 0 MX W=100u L=1u\nLD vdd d 200n Rser=20\nCD d 0 40p\nRD d 0 2k\n\
               .model MX NMOS(VTO=1 KP=100u LAMBDA=0.02 CGSO=1n CGDO=0.5n CBD=1p)\n";
    let small = 1e-3;
    for (body, node, f1, fs, stop, win, step, tol) in [
        (mixer, "out", 100e6, 110e6, 1e-6, 1e-7, 5e-12, 1e-5),
        (fet, "d", 50e6, 60e6, 2e-6, 1e-7, 1e-11, 1e-4),
    ] {
        let (a, st) = run(&format!(
            "{body}VRF rf 0 0 AC {small} -90\n.hb {f1} order=31\n.ac list {fs} hb\n.end\n"
        ));
        assert!(warnings(&st).is_empty(), "{:?}", st.notes);
        let tran = |amp: f64| {
            let t = format!(
                "{body}VRF rf 0 SINE(0 {amp} {fs})\n.tran 0 {stop} {} {step}\n\
                 .options fs_lrpar=0 plotwinsize=0 reltol=1e-5 vntol=1e-8 abstol=1e-13\n.end\n",
                stop - 1.5 * win
            );
            try_text(&t, ExecTier::T1).unwrap().0
        };
        let (p, m) = (tran(small), tran(-small));
        let largest = size(at(&a, &format!("V({node})"), fs));
        for k in [-1i32, 0, 1] {
            let f = fs + f64::from(k) * f1;
            let name = if k == 0 {
                format!("V({node})")
            } else {
                format!("V({node}@{k})")
            };
            let v = format!("V({node})");
            let (x, y) = (line(&p, &v, f, win), line(&m, &v, f, win));
            let y = (0.5 * (x.0 - y.0), 0.5 * (x.1 - y.1));
            close(at(&a, &name, fs), y, tol * largest, &name);
        }
    }
}

/// The line about the stability of the solution, if there is one.
fn verdict(s: &RunStats) -> Option<&String> {
    s.notes.iter().find(|n| n.contains("stab"))
}

/// Growth rate and frequency from the warning.
fn growth(s: &RunStats) -> Option<(f64, f64)> {
    let l = verdict(s)?;
    assert!(l.starts_with("WARNING: .hb: "), "{l}");
    assert!(l.contains(".tran"), "{l}");
    let before = |unit: &str| -> f64 {
        let l = &l[..l.find(unit).unwrap()];
        let n = l.trim_end().rsplit([' ', '(']).next().unwrap();
        n.parse().unwrap_or_else(|_| panic!("{l}"))
    };
    Some((before("1/s"), before("Hz")))
}

/// Van der Pol's oscillator under a tone of its own: with the mean conductance `g` along the
/// solution both exponents have the real part `-g / 2C` (Liouville's formula) while they are a
/// complex pair. A strong tone holds the oscillator down, a weak one does not.
#[test]
fn van_der_pol_is_held_by_a_strong_tone() {
    let (mut held, mut free) = (0, 0);
    for ma in [1.0, 20.0, 34.0, 38.0, 41.0, 45.0, 60.0] {
        let (w, st) = run(&format!(
            "* vdp\nIS 0 a SINE(0 {ma}m 3Meg)\nL1 a 0 1u Rser=0\nC1 a 0 1n\n\
             B1 a 0 I=-2m*V(a)+1m*V(a)**3\n.hb 3Meg order=15\n.end\n"
        ));
        let k = w.columns.iter().position(|c| c == "V(a)").unwrap();
        let v2 = (0..w.scale.len()).fold(0.0, |s, r| {
            let z = size((w.data[k][2 * r], w.data[k][2 * r + 1]));
            s + if r == 0 { z * z } else { 0.5 * z * z }
        });
        let want = -(-2e-3 + 3e-3 * v2) / 2e-9;
        match growth(&st) {
            Some((rate, f)) => {
                free += 1;
                assert!(
                    (rate - want).abs() < 0.01 * want.abs() + 1e3,
                    "{ma} mA: {rate} {want}"
                );
                assert!((f - 5.033e6).abs() < 0.02e6, "{ma} mA: {f} Hz");
            }
            None => {
                held += 1;
                assert!(want < 0.0, "{ma} mA: grows at {want}");
            }
        }
    }
    assert!(held >= 2 && free >= 3, "{held} {free}");
}

/// Growth rate of `x'' + 2 z x' + (1 - 2 q cos 2t - 2 q2 cos 3t) x = 0`: the period 2 pi integrated
/// by the classical Runge-Kutta rule.
fn mathieu(q: f64, q2: f64, z: f64) -> f64 {
    let n = 4000;
    let h = 2.0 * std::f64::consts::PI / f64::from(n);
    let rhs = |t: f64, x: [f64; 2]| {
        let pump = 2.0 * q * fs_libm::cos(2.0 * t) + 2.0 * q2 * fs_libm::cos(3.0 * t);
        [x[1], -2.0 * z * x[1] - (1.0 - pump) * x[0]]
    };
    let end = |mut x: [f64; 2]| {
        for i in 0..n {
            let t = f64::from(i) * h;
            let at = |x: [f64; 2], k: [f64; 2], h: f64| [x[0] + h * k[0], x[1] + h * k[1]];
            let a = rhs(t, x);
            let b = rhs(t + 0.5 * h, at(x, a, 0.5 * h));
            let c = rhs(t + 0.5 * h, at(x, b, 0.5 * h));
            let d = rhs(t + h, at(x, c, h));
            for i in 0..2 {
                x[i] += h / 6.0 * (a[i] + 2.0 * b[i] + 2.0 * c[i] + d[i]);
            }
        }
        x
    };
    let (a, b) = (end([1.0, 0.0]), end([0.0, 1.0]));
    let (half, det) = (0.5 * (a[0] + b[1]), a[0] * b[1] - a[1] * b[0]);
    // the larger one of two real multipliers
    let d = half * half - det;
    let mu = if d > 0.0 {
        half.abs() + d.sqrt()
    } else {
        det.sqrt()
    };
    fs_libm::log(mu) / (2.0 * std::f64::consts::PI)
}

/// Two tones with a common period: Mathieu's equation with a second pump at 3/2 of the first, and
/// van der Pol's oscillator between two tones (Liouville's formula as above).
#[test]
fn two_tones_with_a_common_period() {
    let w = 2e6 * std::f64::consts::PI;
    let (mut held, mut free) = (0, 0);
    for (q, q2) in [(0.1, 0.3), (0.3, 0.6), (0.2, 0.5)] {
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..60 {
            let z = 0.5 * (lo + hi);
            if mathieu(q, q2, z) > 0.0 {
                lo = z
            } else {
                hi = z
            }
        }
        for part in [0.5, 0.97, 0.99, 1.01, 1.03, 1.5] {
            let z = part * lo;
            let want = mathieu(q, q2, z) * w;
            assert_eq!(want > 0.0, part < 1.0);
            let (_, st) = run(&format!(
                "* mathieu\n.param g={{2*pi*1Meg*1n}} q={q} r={q2} z={z}\n.param f={{2*1Meg}}\n\
                 VP p 0 SINE(0 1 {{f}} 0 0 90)\nVR r 0 SINE(0 1 {{f*1.5}} 0 0 90)\n\
                 C1 a 0 1n\nB1 0 a I=g*V(b)\nC2 b 0 1n\n\
                 B2 0 b I=-g*(1-2*q*V(p)-2*r*V(r))*V(a)-2*g*z*V(b)\n\
                 .hb {{f}} {{f*1.5}} order=7\n.end\n"
            ));
            let got = growth(&st);
            assert_eq!(got.is_some(), part < 1.0, "{q} {q2} {part}: {got:?} {want}");
            if let Some((rate, _)) = got {
                let off = (rate - want).abs();
                assert!(off < 0.05 * want, "{q} {q2} {part}: {rate} {want}");
            }
        }
    }
    for ma in [1.0, 15.0, 25.0, 35.0, 50.0] {
        let (o, st) = run(&format!(
            "* vdp\nIS 0 a SINE(0 {ma}m 3Meg)\nIT 0 a SINE(0 {ma}m 2.7Meg)\nL1 a 0 1u Rser=0\n\
             C1 a 0 1n\nB1 a 0 I=-2m*V(a)+1m*V(a)**3\n.hb 3Meg 2.7Meg order=9 maxorder=11\n.end\n"
        ));
        let k = o.columns.iter().position(|c| c == "V(a)").unwrap();
        let v2 = (0..o.scale.len()).fold(0.0, |s, r| {
            let z = size((o.data[k][2 * r], o.data[k][2 * r + 1]));
            s + if r == 0 { z * z } else { 0.5 * z * z }
        });
        let want = -(-2e-3 + 3e-3 * v2) / 2e-9;
        match growth(&st) {
            Some((rate, f)) => {
                free += 1;
                let off = (rate - want).abs();
                assert!(off < 0.02 * want.abs() + 1e3, "{ma} mA: {rate} {want}");
                assert!((f - 5.033e6).abs() < 0.05e6, "{ma} mA: {f} Hz");
            }
            None => {
                held += 1;
                assert!(want < 0.0, "{ma} mA: grows at {want}");
            }
        }
    }
    assert!(held >= 1 && free >= 2, "{held} {free}");
}

/// Mathieu's equation `x'' + 2 z x' + (1 - 2 q cos 2t) x = 0` as a circuit, t in units of
/// 1 / (2 pi 1 MHz): close to the border on both sides. Truth: the period integrated by the
/// classical Runge-Kutta rule.
#[test]
fn parametric_pump_has_mathieus_border() {
    let exponent = |q: f64, z: f64| mathieu(q, 0.0, z);
    let w = 2e6 * std::f64::consts::PI;
    for q in [0.1, 0.4] {
        // the damping also moves the resonance: search the border
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..60 {
            let z = 0.5 * (lo + hi);
            if exponent(q, z) > 0.0 { lo = z } else { hi = z }
        }
        let border = lo;
        for part in [0.5, 0.97, 0.995, 1.005, 1.03, 1.5] {
            let z = part * border;
            let (_, st) = run(&format!(
                "* mathieu\n.param g={{2*pi*1Meg*1n}} q={q} z={z}\nVP p 0 SINE(0 1 2Meg 0 0 90)\n\
                 C1 a 0 1n\nB1 0 a I=g*V(b)\nC2 b 0 1n\n\
                 B2 0 b I=-g*(1-2*q*V(p))*V(a)-2*g*z*V(b)\n.hb 2Meg order=15\n.end\n"
            ));
            let want = exponent(q, z) * w;
            assert_eq!(want > 0.0, part < 1.0);
            let got = growth(&st);
            assert_eq!(
                got.is_some(),
                part < 1.0,
                "q {q}, damping {part} of the border: {got:?}"
            );
            if let Some((rate, f)) = got {
                assert!(
                    (rate - want).abs() < 0.05 * want,
                    "q {q}, {part}: {rate} {want}"
                );
                // half the pump frequency
                assert!((f - 1e6).abs() < 1e3, "{f}");
            }
        }
    }
}

/// A regulator whose compensation feeds back with the wrong sign, and the deck with the right
/// one: `.tran` decides who is right.
#[test]
fn regulator_that_oscillates_is_said() {
    let good = deck("ss_ldo");
    let good = good.split(".hb").next().unwrap();
    let mut bad = good.to_string();
    for (a, b) in [
        ("Q1 c1 fb e", "Q1 c1 ref e"),
        ("Q2 g ref e", "Q2 g fb e"),
        ("Q6 0 g3 g2", "Q6 g2 g3 vin"),
        ("RB g2 vin", "RB g2 0"),
        ("CC g out 470p", "CC g out 20p"),
    ] {
        assert!(bad.contains(a), "{a}");
        bad = bad.replace(a, b);
    }
    for (body, volts, moves) in [
        (good, 0, false),
        (good, 1, false),
        (&bad, 0, true),
        (&bad, 1, true),
    ] {
        let body = body.replace("A=1", &format!("A={volts}"));
        let (_, st) = run(&format!("{body}.hb 80Meg order=31\n.end\n"));
        assert_eq!(growth(&st).is_some(), moves, "{volts} V: {:?}", st.notes);
        // without the ripple of the tone: samples one period apart
        let t = format!("{body}.tran 0 30u 25u 1n\n.options plotwinsize=0\n.end\n");
        let w = try_text(&t, ExecTier::T1).unwrap().0;
        let v = &w.data[w.columns.iter().position(|c| c == "V(out)").unwrap()];
        let at = |t: f64| {
            v[w.scale
                .partition_point(|&s| s - w.scale[0] < t)
                .min(v.len() - 1)]
        };
        let s: Vec<f64> = (0..390).map(|k| at(f64::from(k) * 12.5e-9)).collect();
        let (lo, hi) = s.iter().fold((9.0f64, -9.0f64), |m, v| {
            (fs_spec::fmin(m.0, *v), fs_spec::fmax(m.1, *v))
        });
        assert_eq!(
            hi - lo > 0.1,
            moves,
            "{volts} V: .tran moves by {}",
            hi - lo
        );
        assert!(
            moves || hi - lo < 0.02,
            "{volts} V: .tran moves by {}",
            hi - lo
        );
    }
}

/// What cannot be decided is said once; the option takes the check out; no number changes.
#[test]
fn stability_not_checked_is_said() {
    let line =
        "* t\nV1 a 0 SINE(0 1 1Meg)\nT1 a 0 b 0 Z0=50 Td=10n\nD1 b 0 DX\nR1 b 0 50\n.model DX D\n";
    let delay = "* t\nV1 g 0 SINE(0 1 1Meg)\nB1 o 0 V=delay(V(g),250n)\nR1 o 0 1k\n";
    let two =
        "* t\nV1 a 0 SINE(0 1 1Meg)\nV2 b a SINE(0 1 {f})\nD1 b c DX\nR1 c 0 50\n.model DX D\n";
    for (t, card, why) in [
        (line, ".hb 1Meg order=15\n", "checked: t1 has a memory"),
        (delay, ".hb 1Meg order=7\n", "checked: b1 has a memory"),
        (two, ".param f=1.001Meg\n.hb 1Meg {f} order=7\n", "tones"),
        // a near miss of 13 / 10
        (
            two,
            ".param f=1.3000001Meg\n.hb 1Meg {f} order=7\n",
            "tones",
        ),
    ] {
        let (a, st) = run(&format!("{t}{card}.end\n"));
        let l = verdict(&st).unwrap();
        assert!(
            l.starts_with("NOTICE: .hb: stability not checked: ") && l.to_lowercase().contains(why),
            "{l}"
        );
        let (b, st) = run(&format!("{t}{card}.options fs_hbstable=0\n.end\n"));
        assert_eq!(verdict(&st), None);
        assert!(a.data == b.data);
    }
    let e = run_err(&format!("{line}.hb 1Meg\n.options fs_hbstable=2\n.end\n"));
    assert!(e.contains("fs_hbstable"), "{e}");
}

fn run_err(t: &str) -> String {
    try_text(t, ExecTier::T1).unwrap_err()
}

/// `.loopgain ... hb`: without a large tone that of `.ac`; with it the value of two runs with the
/// injections as AC sources.
#[test]
fn loop_gain_under_rf() {
    let body = deck("ss_ldo");
    let body = body.split(".hb").next().unwrap();
    let body = body.replace("R1 out fb 30k", "VP out lp 0\nR1 lp fb 30k");
    let body = body.replace("VIN vin 0 6 AC 1", "VIN vin 0 6");
    let hb = ".hb 80Meg order=31\n.ac list 1k 100k 2Meg hb\n";
    let col = "loopgain(vp)";
    let quiet = body.replace("A=1", "A=0");
    let (a, st) = run(&format!("{quiet}{hb}.loopgain VP\n.end\n"));
    assert!(
        st.notes.iter().any(|n| n.contains("not the verdict")),
        "{:?}",
        st.notes
    );
    let (b, _) = run(&format!(
        "{quiet}.ac list 1k 100k 2Meg\n.loopgain VP\n.end\n"
    ));
    let (rf, _) = run(&format!("{body}{hb}.loopgain VP\n.end\n"));
    let (e, _) = run(&format!(
        "{}{hb}.end\n",
        body.replace("VP out lp 0", "VP out lp 0 AC 1")
    ));
    let (j, _) = run(&format!("{body}IP 0 out 0 AC 1\n{hb}.end\n"));
    let mul = |a: C, b: C| (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0);
    for f in [1e3, 1e5, 2e6] {
        let t = at(&a, col, f);
        close(t, at(&b, col, f), 1e-6 * size(t), "without the tone");
        // T (1 - D) = D, D = p + q + 2 (i v - p q)
        let (p, i) = (at(&e, "V(out)", f), at(&e, "I(VP)", f));
        let (v, q) = (at(&j, "V(out)", f), at(&j, "I(VP)", f));
        let (iv, pq) = (mul(i, v), mul(p, q));
        let d = (
            p.0 + q.0 + 2.0 * (iv.0 - pq.0),
            p.1 + q.1 + 2.0 * (iv.1 - pq.1),
        );
        let t = at(&rf, col, f);
        let l = mul(t, (1.0 - d.0, -d.1));
        close(l, d, 1e-6 * (1.0 + size(d)), "two injections");
        // the regulator loses gain under the disturbance
        assert!(
            f > 1e4 || size(t) < 0.7 * size(at(&a, col, f)),
            "{f}: {t:?}"
        );
    }
}

/// Tones that are multiples: products like `2 f1 - f2` stand at 0 Hz, so several sidebands stand at the
/// swept frequency and each holds a share of the answer. The loop gain, like the columns, is that of
/// the same circuit with one tone, and the check looks at the sums.
#[test]
fn loop_gain_with_tones_that_are_multiples() {
    let deck = |hb: &str| {
        let (w, st) = run(&format!(
            "* t\nV1 l 0 SINE(0 0.3 10Meg)\nV2 k l SINE(0 0.2 20Meg)\nR4 k b 200\nVB y 0 2\n\
             E1 x y o 0 -5\nR1 x a 100\nD1 a b DX\nR3 b 0 200\nC3 b 0 50p\nVP b o 0\nR5 o 0 10k\n\
             VS s 0 0 AC 1\nR6 s b 1k\n.model DX D(IS=1e-12 CJO=10p TT=0.5n)\n.hb {hb}\n\
             .ac list 1k 3.3Meg 47Meg hb\n.loopgain VP\n.end\n"
        ));
        assert!(warnings(&st).is_empty(), "{hb}: {:?}", st.notes);
        w
    };
    let one = deck("10Meg order=40");
    let two = deck("10Meg 20Meg order=20,20 maxorder=20");
    for f in [1e3, 3.3e6, 47e6] {
        for (c, d) in [
            ("loopgain(vp)", "loopgain(vp)"),
            ("V(b)", "V(b)"),
            ("V(a@-1)", "V(a@-1:0)"),
        ] {
            let x = at(&one, c, f);
            close(at(&two, d, f), x, 1e-4 * size(x), &format!("{c} at {f:e}"));
        }
    }
    assert!(size(at(&one, "loopgain(vp)", 1e3)) > 0.5);
}

/// The check of the harmonics looks at the injections of `.loopgain` too: this deck has no AC source.
#[test]
fn too_few_harmonics_for_the_loop_gain() {
    let deck = |order: u32| {
        run(&format!(
            "* t\nVK k 0 SINE(0 1 10Meg)\nR4 k b 200\nVB y 0 2\nE1 x y o 0 -5\nR1 x a 100\nD1 a b DX\n\
             R3 b 0 200\nVP b o 0\nR5 o 0 10k\n.model DX D(IS=1e-12)\n.hb 10Meg order={order}\n\
             .ac list 1k hb\n.loopgain VP\n.end\n"
        ))
        .1
    };
    let st = deck(4);
    let w: Vec<_> = (warnings(&st).into_iter())
        .filter(|n| n.contains("loopgain(vp) at 1.0000e3 Hz would be"))
        .collect();
    assert_eq!(w.len(), 1, "{:?}", st.notes);
    let st = deck(200);
    assert!(warnings(&st).is_empty(), "{:?}", st.notes);
}

/// A repeating PWL is one period for `.hb`, and so it is for `.ac ... hb` on its solution.
#[test]
fn repeating_pwl() {
    let deck = |v: &str| {
        run(&format!(
            "* t\nV1 g 0 {v} AC 1\nR1 g a 50\nD1 a d DX\nC1 d 0 300p\nR2 d 0 1k\n\
             .model DX D(IS=1e-12 CJO=10p TT=2n RS=2)\n.hb 1Meg order=60\n.ac list 0.3Meg hb\n.end\n"
        ))
        .0
    };
    let a = deck("PWL REPEAT FOREVER (0 -1 0.1u 1 0.5u 1 0.6u -1 1u -1) ENDREPEAT");
    let b = deck("PULSE(-1 1 0 0.1u 0.1u 0.4u 1u)");
    for c in ["V(d)", "V(d@1)", "V(d@-1)"] {
        let x = at(&b, c, 0.3e6);
        close(at(&a, c, 0.3e6), x, 1e-9 * size(x), c);
    }
}

/// A flip-flop on its unstable balance: its rate is gm / C less 1 / RC, whether it is slow or fast
/// against the samples or grows by exp(1000) within a period.
#[test]
fn flip_flop_on_its_balance() {
    for (c, cap, tone, order) in [
        ("100n", 1e-7, 1e6, 5),
        ("1n", 1e-9, 1e6, 5),
        ("1p", 1e-12, 10e3, 5),
        ("1n", 1e-9, 156e3, 63),
    ] {
        let (_, st) = run(&format!(
            "* t\nVCC vcc 0 5\nR1 vcc a 1k\nR2 vcc b 1k\nQ1 a b 0 QX\nQ2 b a 0 QX\nC1 a 0 {c}\n\
             C2 b 0 {c}\nVS s 0 SINE(0 1m {tone})\nRS s a 1Meg\n.model QX NPN(IS=1e-15 BF=100)\n\
             .hb {tone} order={order}\n.end\n"
        ));
        let l = verdict(&st).unwrap();
        assert!(l.starts_with("WARNING: .hb: "), "{l}");
        assert!(l.contains("without oscillation"), "{l}");
        let rate = l.split("grows at ").nth(1).unwrap();
        let rate: f64 = rate.split(' ').next().unwrap().parse().unwrap();
        // collector current of one transistor: 5 V - vbe over 1k, less two base currents
        let want = 4.25e-3 * 0.98 / 0.02585 / cap;
        assert!((rate / want - 1.0).abs() < 0.03, "{c}: {rate:e} {want:e}");
    }
}

/// A capacitor with `Rser=` is one branch with a state of its own: the same as R and C in series,
/// in `.ac ... hb`, for the stability and its growth rate, with a multiplier too.
#[test]
fn capacitor_with_series_resistance() {
    let mixer = |c: &str| {
        run(&format!(
            "* t\nV1 s 0 SINE(0.4 0.6 1Meg) AC 1\nR1 s a 100\nD1 a b DX\n{c}R2 b 0 1k\n\
             .model DX D(IS=1e-12 CJO=100p TT=5n)\n.hb 1Meg order=31\n.ac list 130k 1.2Meg hb\n.end\n"
        ))
        .0
    };
    let a = mixer("C1 b 0 200p Rser=30 m=3\n");
    let b = mixer("R9 b c 10\nC1 c 0 600p\n");
    for f in [130e3, 1.2e6] {
        for k in ["", "@-1", "@1"] {
            for n in ["V(b", "I(C1", "I(D1"] {
                let n = format!("{n}{k})");
                close(at(&a, &n, f), at(&b, &n, f), 1e-9, &n);
            }
        }
    }
    let osc = |c: &str| {
        let (_, st) = run(&format!(
            "* vdp\nIS 0 a SINE(0 15m 3Meg)\nL1 a 0 1u Rser=0\n{c}\
             B1 a 0 I=-2m*V(a)+1m*V(a)**3\n.hb 3Meg order=15\n.end\n"
        ));
        growth(&st)
    };
    let (x, y) = (
        osc("C1 a 0 250p Rser=2 m=4\n").unwrap(),
        osc("R9 a c 0.5\nC1 c 0 1n\n").unwrap(),
    );
    assert!((x.0 - y.0).abs() < 1e-6 * y.0 && (x.1 - y.1).abs() < 1e-6 * y.1);
    // more resistance than the oscillator can feed
    assert_eq!(osc("C1 a 0 250p Rser=12 m=4\n"), None);
    assert_eq!(osc("R9 a c 3\nC1 c 0 1n\n"), None);
}

/// A mixing product above the order of the check too: 0 in the result and in the check.
#[test]
fn products_above_both_sets() {
    let t9 = |v: &str| format!("(256*{v}**9-576*{v}**7+432*{v}**5-120*{v}**3+9*{v})");
    let (s9, c9) = (t9("V(c)"), t9("V(q)"));
    let deck = |body: &str, card: &str| {
        format!(
            "* t\nV1 a 0 0 AC 1\nVC c 0 SINE(0 1 10Meg)\nVQ q 0 SINE(0 1 10Meg 0 0 90)\n\
             {body}\n.hb 10Meg {card}\n.ac list 1k 1Meg hb\n.end\n"
        )
    };
    let said = |st: &RunStats, with: &str| {
        let v = warnings(st);
        assert!(
            v.len() == 1
                && v[0].contains("too few harmonics for the small signal")
                && v[0].contains(with),
            "{:?}",
            st.notes
        );
    };
    // up to 9 and back: 1 + 1/2 instead of 1
    let two = format!("B1 m 0 V=V(a)*(1+{s9})\nB2 o 0 V=V(m)*(1+{s9})\n");
    // up to 9, to 18 and back: a first further set sees nothing at 0 yet
    let three =
        format!("B1 m 0 V=V(a)*(1+{s9})\nB2 k 0 V=V(m)*(1+{c9})\nB3 o 0 V=V(a)+V(k)*2*{s9}*{c9}\n");
    // the same through a charge
    let charge = format!("R1 a o 1k\nC1 o 0 Q=x*(1+0.3*{s9})*159p\n");
    for (body, few, hint, enough, v) in [
        (&two, "order=3", "order=14", "order=9", Some(1.5)),
        (&three, "order=3", "order=28", "order=18", Some(1.25)),
        (&charge, "order=3", "order=14", "order=45", None),
    ] {
        let (_, st) = run(&deck(body, few));
        said(&st, hint);
        let (w, st) = run(&deck(body, enough));
        assert!(warnings(&st).is_empty(), "{:?}", st.notes);
        if let Some(v) = v {
            close(at(&w, "V(o)", 1e3), (v, 0.0), 1e-9, body);
        }
    }
    // two tones: 5 of the one and 4 of the other
    let s5 = "(16*V(c)**5-20*V(c)**3+5*V(c))";
    let c4 = "(8*V(d)**4-8*V(d)**2+1)";
    let mix = format!(
        "VD d 0 SINE(0 1 13Meg)\nB1 m 0 V=V(a)*(1+{s5}*{c4})\nB2 o 0 V=V(m)*(1+{s5}*{c4})\n"
    );
    let (_, st) = run(&deck(&mix, "13Meg order=2,2"));
    said(&st, "maxorder=");
    let (w, st) = run(&deck(&mix, "13Meg order=5,4 maxorder=9"));
    assert!(warnings(&st).is_empty(), "{:?}", st.notes);
    close(at(&w, "V(o)", 1e3), (1.25, 0.0), 1e-9, &mix);
}
