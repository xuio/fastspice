//! `.hb` against closed forms and against the engine's own `.ac` and `.tran`.

use fs_core::{ExecTier, PlanOptions, RunStats, Sim, SimError, plan};
use fs_ir::output::Waveforms;

type C = (f64, f64);

fn try_text(text: &str, tier: ExecTier) -> Result<(Waveforms, RunStats), String> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // (wasm has neither a temporary folder nor process ids)
    let (dir, id) = if cfg!(target_family = "wasm") {
        ("/tmp".into(), 0)
    } else {
        (std::env::temp_dir(), std::process::id())
    };
    let f = dir.join(format!("fs_hb_{id}_{n}.net"));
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
        .map(std::sync::Arc::unwrap_or_clone)
        .unwrap();
    let p = plan(&c, &PlanOptions::default()).map_err(|d| format!("{d:?}"))?;
    let mut w = Waveforms::default();
    let mut s = Sim::new(&p).unwrap();
    let hb = c
        .analyses
        .iter()
        .any(|a| matches!(a, fs_ir::Analysis::Hb { .. }));
    let ac = c
        .analyses
        .iter()
        .any(|a| matches!(a, fs_ir::Analysis::Ac { .. }));
    let r = if hb {
        s.run_hb(tier, &mut w)
    } else if ac {
        s.run_ac(tier, &mut w)
    } else {
        s.run_tran(tier, &mut w)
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
    try_text(text, ExecTier::Check).unwrap_or_else(|e| panic!("{e}"))
}

fn col(w: &Waveforms, name: &str) -> usize {
    (w.columns.iter())
        .position(|c| c.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| panic!("{name} in {:?}", w.columns))
}

fn at(w: &Waveforms, name: &str, f: f64) -> C {
    let k = col(w, name);
    let r = (0..w.scale.len())
        .find(|&r| (w.scale[r] - f).abs() <= 1e-6 * f)
        .unwrap_or_else(|| panic!("{f} in {:?}", w.scale));
    (w.data[k][2 * r], w.data[k][2 * r + 1])
}

/// The line at `f` of `y` over a transient whose saved part spans `span` seconds.
fn tran_line(w: &Waveforms, y: &[f64], span: f64, f: f64) -> C {
    let (mut re, mut im) = (0.0, 0.0);
    for j in 1..w.scale.len() {
        let dt = (w.scale[j] - w.scale[j - 1]) / span;
        for q in [j - 1, j] {
            let a = 2.0 * std::f64::consts::PI * f * w.scale[q];
            let g = if f == 0.0 { 0.5 } else { 1.0 };
            re += g * dt * y[q] * fs_libm::cos(a);
            im -= g * dt * y[q] * fs_libm::sin(a);
        }
    }
    (re, im)
}

fn close(a: C, b: C, tol: f64, what: &str) {
    let d = fs_libm::hypot(a.0 - b.0, a.1 - b.1);
    assert!(d <= tol, "{what}: {a:?} against {b:?}: {d:e} > {tol:e}");
}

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

/// Thermal voltage of the diode model at 27 C.
const VT: f64 = 1.3806503e-23 * 300.15 / 1.602176462e-19;

/// `exp(z cos a)` with `a = w t - 90 deg`: harmonics `2 I_n(z) cos(n a)`.
#[test]
fn diode_bessel_one_tone() {
    let (w, _) = run(&deck("diode_v"));
    let z = 0.2 / VT;
    let is = 1e-12 * fs_libm::exp(0.3 / VT);
    let top = 2.0 * is * bessel_i(1, z);
    close(
        at(&w, "I(D1)", 0.0),
        (is * bessel_i(0, z) - 1e-12, 0.0),
        1e-9 * top,
        "dc",
    );
    for n in 1..=12 {
        let a = -std::f64::consts::FRAC_PI_2 * f64::from(n);
        let m = 2.0 * is * bessel_i(n, z);
        let want = (m * fs_libm::cos(a), m * fs_libm::sin(a));
        close(
            at(&w, "I(D1)", f64::from(n) * 1e6),
            want,
            1e-9 * top,
            &format!("line {n}"),
        );
        close(
            at(&w, "I(V1)", f64::from(n) * 1e6),
            (-want.0, -want.1),
            1e-9 * top,
            "source",
        );
    }
}

#[test]
fn diode_bessel_two_tones() {
    let (w, _) = run(&deck("diode_v2"));
    let (za, zb) = (0.05 / VT, 0.03 / VT);
    let is = 1e-12 * fs_libm::exp(0.2 / VT);
    let top = 2.0 * is * bessel_i(1, za) * bessel_i(0, zb);
    for (a, b) in [
        (1, 0),
        (0, 1),
        (1, 1),
        (1, -1),
        (2, -1),
        (-1, 2),
        (2, 1),
        (3, -2),
        (4, 0),
    ] {
        let f = f64::from(a) * 1e6 + f64::from(b) * 1.3e6;
        let ph = -std::f64::consts::FRAC_PI_2 * f64::from(a)
            + (30.0f64 - 90.0).to_radians() * f64::from(b);
        let ph = if f < 0.0 { -ph } else { ph };
        let m = 2.0 * is * bessel_i(a, za) * bessel_i(b, zb);
        close(
            at(&w, "I(D1)", f.abs()),
            (m * fs_libm::cos(ph), m * fs_libm::sin(ph)),
            1e-9 * top,
            "product",
        );
    }
}

/// A linear circuit gives the `.ac` solution at the tone, the DC solution at 0 Hz, nothing else.
#[test]
fn linear_is_ac() {
    let t = deck("rlc");
    let (h, _) = run(&t);
    let (a, _) = run(&t.replace(".hb 3Meg order=3", ".ac list 3Meg"));
    assert_eq!(h.columns, a.columns);
    for c in &h.columns {
        let size = at(&a, c, 3e6);
        close(
            at(&h, c, 3e6),
            size,
            1e-12 * (fs_libm::hypot(size.0, size.1) + 1e-12),
            c,
        );
        close(at(&h, c, 6e6), (0.0, 0.0), 0.0, c);
    }
    close(at(&h, "V(in)", 0.0), (1.0, 0.0), 1e-15, "dc");
}

/// Shifting every source in time turns the phases and nothing else.
#[test]
fn shift_of_the_time_origin() {
    let t = deck("clamp");
    let (a, _) = run(&t);
    let (b, _) = run(&t.replace("SINE(0 10 10Meg)", "SINE(0 10 10Meg 7.3n)"));
    for n in 0..=9 {
        let f = f64::from(n) * 1e7;
        let (x, y) = (at(&a, "V(pin)", f), at(&b, "V(pin)", f));
        let ph = -2.0 * std::f64::consts::PI * f * 7.3e-9;
        let r = (
            x.0 * fs_libm::cos(ph) - x.1 * fs_libm::sin(ph),
            x.0 * fs_libm::sin(ph) + x.1 * fs_libm::cos(ph),
        );
        close(y, r, 1e-5, &format!("line {n}"));
    }
}

/// The clamp's rectified DC and first harmonics against a long, accurate transient.
#[test]
fn clamp_is_tran() {
    let t = deck("clamp");
    let (h, st) = run(&t);
    eprintln!("notes {:?} iterations {}", st.notes, st.iterations);
    let tr = t.replace(
        ".hb 10Meg order=31",
        ".options reltol=1e-6 plotwinsize=0 method=trap\n.tran 0 40.1u 40u 0.05n",
    );
    let (w, _) = try_text(&tr, ExecTier::T1).unwrap();
    for name in ["V(pin)", "V(adc)", "V(vdd)", "I(D1)", "I(V1)"] {
        let y = &w.data[col(&w, name)];
        for n in 0..=3 {
            // trapezoidal Fourier integral over the last period
            let (mut re, mut im) = (0.0, 0.0);
            for j in 1..w.scale.len() {
                let dt = (w.scale[j] - w.scale[j - 1]) / 1e-7;
                for q in [j - 1, j] {
                    let a = 2.0 * std::f64::consts::PI * f64::from(n) * 1e7 * w.scale[q];
                    let g = if n == 0 { 0.5 } else { 1.0 };
                    re += g * dt * y[q] * fs_libm::cos(a);
                    im -= g * dt * y[q] * fs_libm::sin(a);
                }
            }
            let x = at(&h, name, f64::from(n) * 1e7);
            eprintln!("{name} line {n}: hb {x:?} tran ({re}, {im})");
            let size = if name.starts_with('V') { 5.0 } else { 0.05 };
            close(x, (re, im), 1e-3 * size, &format!("{name} line {n}"));
        }
    }
}

/// Refusals name the element, the reason and the way out; too few harmonics are said.
#[test]
fn refusals_and_warnings() {
    let t =
        |x: &str| format!("* t\nV1 a 0 SINE(0 1 1Meg)\nR1 a b 1k\n{x}\n.hb 1Meg order=3\n.end\n");
    for (part, want) in [
        (
            "S1 b 0 a 0 SX\n.model SX SW(Ron=1 Roff=1Meg Vt=0.5 Vh=0.1)",
            "S1: a switch with hysteresis",
        ),
        (
            "W1 b 0 V1 SX\n.model SX CSW(Ron=1 Roff=1Meg It=0.5m Ih=0.1m)",
            "W1: a switch with hysteresis",
        ),
        ("B1 b 0 V=idt(V(a),0,V(a)>0.5)", "B1"),
        ("B1 b 0 V=delay(V(a),1n+1n*V(a))", "B1"),
        (
            "B1 b 0 V=idt(V(a))",
            "B1: its integral has no settled value",
        ),
        ("B1 b 0 V=1Meg*idt(V(a)-0.1)*V(a)", "B1: its integral"),
        ("B1 b 0 V=sin(time*V(a))", "B1"),
        ("B1 b 0 V=sin(6.9Meg*time)", "b1#time1"),
        (
            "E1 b 0 LAPLACE {V(a)}={1/s}",
            "E1: its LAPLACE function has a pole",
        ),
        ("A1 a 0 0 0 0 0 b 0 BUF", "A1: BUF is"),
        ("B1 b 0 V=time", "B1"),
        ("V2 b 0 SINE(0 1 1.1Meg)", "V2"),
        ("V2 b 0 PULSE(0 1 0 1n 1n 0.5u 1.1u)", "V2"),
        ("V2 b 0 SFFM(0 1 1Meg 1 1.1Meg)", "V2"),
        ("V2 b 0 SINE(0 1 1Meg 0 -1e5)", "V2"),
    ] {
        let e = try_text(&t(part), ExecTier::T1).unwrap_err();
        assert!(
            e.starts_with("fs:hb:unsupported:")
                && e.to_lowercase().contains(&want.to_lowercase())
                && e.contains(".tran ... steady"),
            "{part}: {e}"
        );
    }
    // every reason at once, each with its first element
    let many = "S1 b 0 a 0 SX\nS2 b 0 a 0 SX\nV2 c 0 SINE(0 1 1.1Meg)\nR2 c 0 1k\n\
                .model SX SW(Ron=1 Roff=1Meg Vt=0.5 Vh=0.1)";
    let e = try_text(&t(many), ExecTier::T1).unwrap_err().to_lowercase();
    let has = |w: &str| assert!(e.contains(w), "{e}");
    has("s1 and 1 more: a switch with hysteresis keeps its state; v2: its ");
    // edges far faster than the highest harmonic: never without a word
    for (part, want) in [
        (
            "D1 b 0 DX\n.model DX D",
            "WARNING: .hb: the harmonics of v2",
        ),
        ("R2 b 0 1k", "NOTICE: .hb: the harmonics of v2"),
    ] {
        let part = format!("V2 c 0 PULSE(0 1 0 1p 1p 0.5u 1u)\nR3 c b 1k\n{part}");
        let (_, st) = run(&t(&part));
        assert!(
            st.notes.iter().any(|n| n.starts_with(want)),
            "{:?}",
            st.notes
        );
    }
    let few = deck("clamp").replace("order=31", "order=3");
    let (_, st) = run(&few);
    assert!(
        st.notes.iter().any(|n| n.contains("too few harmonics")),
        "{:?}",
        st.notes
    );
}

/// What the messages say about a result, against the true error of its lines (faults found by
/// comparison with independent references): never silent above 0.1 %.
#[test]
fn size_of_the_set_is_checked() {
    let warned = |st: &RunStats, what: &str| st.notes.iter().any(|n| n.contains(what));
    // aliasing: a steep stage on a grid that misses its edges; exact mean 0.19401 V
    let steep = |over: u32| {
        format!(
            "* t\nV1 a 0 SINE(0.3 1 1Meg)\nB1 0 out I=tanh(V(a)/0.02)\nR1 out 0 1\n\
             .hb 1Meg order=3 oversample={over}\n.end\n"
        )
    };
    for over in [1, 2, 4, 8, 16, 32, 64] {
        let (w, st) = run(&steep(over));
        let err = (at(&w, "V(out)", 0.0).0 - 0.19401).abs() / 0.19401;
        assert!(
            err < 1e-3 || warned(&st, "too few"),
            "oversample {over}: error {err:.2e}, {:?}",
            st.notes
        );
    }
    // a hard clipper: the error of the lines falls slowly with the order
    let clip = |order: u32| {
        format!(
            "* t\nV1 s 0 SINE(0 10 1Meg)\nR1 s a 100\nD1 a 0 DX\n.model DX D(IS=1e-14)\n\
             .hb 1Meg order={order}\n.end\n"
        )
    };
    let (best, _) = try_text(&clip(255), ExecTier::T1).unwrap();
    for order in [3u32, 5, 7, 11, 15, 31] {
        let (w, st) = run(&clip(order));
        let mut err = 0.0f64;
        let mut top = 0.0f64;
        for k in 0..=order {
            let f = f64::from(k) * 1e6;
            let (a, b) = (at(&w, "V(a)", f), at(&best, "V(a)", f));
            err = fs_spec::fmax(err, fs_libm::hypot(a.0 - b.0, a.1 - b.1));
            if k > 0 {
                top = fs_spec::fmax(top, fs_libm::hypot(b.0, b.1));
            }
        }
        println!("order {order}: error {:.2e} {:?}", err / top, st.notes);
        assert!(
            err / top < 1e-3 || warned(&st, "too few harmonics"),
            "order {order}: error {:.2e}, {:?}",
            err / top,
            st.notes
        );
    }
    // lines that feed back into nothing: exact in the set, the missing ones are named
    let cube = |order: u32| {
        format!(
            "* t\nV1 a 0 SINE(0 1 1Meg)\nB1 0 out I=V(a)**3\nR1 out 0 1\n\
             .hb 1Meg order={order}\n.end\n"
        )
    };
    for order in [1, 2] {
        let (w, st) = run(&cube(order));
        close(at(&w, "V(out)", 1e6), (0.0, -0.75), 1e-12, "cube");
        assert!(
            warned(&st, "NOTICE: .hb: lines above the order") && !warned(&st, "WARNING"),
            "{order}: {:?}",
            st.notes
        );
    }
    let (_, st) = run(&cube(3));
    assert!(st.notes.is_empty(), "{:?}", st.notes);
}

/// Lines and S-parameter files enter exactly, per frequency: a linear deck gives `.ac` at the
/// tone and the operating point at 0 Hz.
#[test]
fn network_elements_are_ac() {
    let snp = fs_spec::manifest_dir!().join("../../tests/decks/snp/filt.s2p");
    let parts = [
        ("T", "T1 a 0 b 0 Z0=75 Td=0.7n".to_string()),
        (
            "O",
            "O1 a 0 b 0 m1\n.model m1 LTRA(R=10 L=250n C=100p len=.5)".to_string(),
        ),
        (
            "W N=2",
            "W1 a c 0 b d 0 N=2 L=0.12 RLGCMODEL=pair\nR3 c 0 50\nR4 d 0 50\n\
             .model pair W MODELTYPE=RLGC N=2 Lo=0.31u 0.06u 0.31u Co=130p -12p 130p\n\
             + Ro=6 0.4 6 Go=0 0 0 Rs=1.1m 0.15m 1.1m Gd=9p -0.8p 9p"
                .to_string(),
        ),
        (
            "W N=3",
            "W1 a c e 0 b d f 0 N=3 L=0.12 RLGCMODEL=tri\nR3 c 0 50\nR4 d 0 50\nR5 e c 200\n\
             R6 f 0 90\n.model tri W MODELTYPE=RLGC N=3 Lo=0.31u 0.06u 0.31u 0.02u 0.06u 0.31u\n\
             + Co=130p -12p 135p -2p -12p 130p Ro=6 0.4 6 0.2 0.4 6 Go=0 0 0 0 0 0\n\
             + Rs=1.1m 0.15m 1.1m 0.05m 0.15m 1.1m Gd=9p -0.8p 9p -0.1p -0.8p 9p"
                .to_string(),
        ),
        (
            "W N=4",
            "W1 a c e g 0 b d f h 0 N=4 L=0.07 RLGCMODEL=quad\nR3 c 0 50\nR4 d 0 50\nR5 e c 200\n\
             R6 f 0 90\nR7 g 0 1k\nR8 h f 70\n.model quad W MODELTYPE=RLGC N=4\n\
             + Lo=0.31u 0.06u 0.31u 0.02u 0.06u 0.31u 0.01u 0.02u 0.06u 0.31u\n\
             + Co=130p -12p 135p -2p -12p 135p -0.5p -2p -12p 130p\n\
             + Ro=6 0.4 6 0.2 0.4 6 0.1 0.2 0.4 6 Go=0 0 0 0 0 0 0 0 0 0\n\
             + Rs=1.1m 0.15m 1.1m 0.05m 0.15m 1.1m 0 0.05m 0.15m 1.1m\n\
             + Gd=9p -0.8p 9p -0.1p -0.8p 9p 0 -0.1p -0.8p 9p"
                .to_string(),
        ),
        (
            "snp",
            format!(".snp FILT \"{}\"\nX1 a b FILT", snp.display()),
        ),
    ];
    for (what, part) in parts {
        let deck = |card: &str| {
            format!(
                "* t\nV1 s 0 SINE(1 1 300Meg 0 0 90) AC 1\nR1 s a 50\n{part}\nR2 b 0 80\n{card}\n.end\n"
            )
        };
        let (h, _) = run(&deck(".hb 300Meg order=2"));
        let (a, _) = run(&deck(".ac list 300Meg"));
        for c in ["V(a)", "V(b)", "I(R2)", "I(V1)"] {
            close(
                at(&h, c, 3e8),
                at(&a, c, 3e8),
                1e-12,
                &format!("{what} {c}"),
            );
        }
        let (o, _) = run(&deck(".ac list 1u"));
        let dc = at(&h, "V(b)", 0.0);
        let low = at(&o, "V(b)", 1e-6);
        // the file's lowest row is above 0 Hz: its 0 Hz rule is the operating point's
        if what != "snp" {
            close(dc, low, 1e-9, &format!("{what} dc"));
        }
        assert!(dc.0 > 0.1 && dc.0 < 1.0, "{what}: {dc:?}");
    }
}

/// Two tones, a hard switch on one of them (a sampling mixer with memory): the lines of `.tran` over
/// the common period, and a word about the harmonics that a jump always leaves out.
#[test]
fn two_tones_with_a_hard_switch_are_tran() {
    let deck = |card: &str| {
        format!(
            "* t\nVLO g 0 SINE(0.1 1 10Meg)\nVRF r 0 SINE(0.3 0.5 11Meg)\nR1 r a 50\nC1 a 0 30p\n\
             S1 a b g 0 SX\nR2 b 0 1k\nC2 b 0 40p\nDI b d DZ\nR3 d 0 2k\nC3 d 0 20p\n\
             .model SX SW(Ron=100 Roff=10Meg Vt=0.3)\n.model DZ D(Ron=200 Roff=10Meg Vfwd=0.2)\n\
             {card}\n.end\n"
        )
    };
    let (h, st) = run(&deck(".hb 10Meg 11Meg order=31,5"));
    assert!(
        st.notes.iter().any(|n| n.contains("too few")),
        "{:?}",
        st.notes
    );
    let t = ".options reltol=1e-6 plotwinsize=0\n.tran 0 3u 2u 0.1n";
    let (w, _) = try_text(&deck(t), ExecTier::T1).unwrap();
    for name in ["V(a)", "V(b)", "V(d)"] {
        let y = &w.data[col(&w, name)];
        for f in [0.0, 1e6, 2e6, 9e6, 1e7, 1.1e7, 1.2e7, 2e7, 2.1e7, 3.1e7] {
            let (a, b) = (at(&h, name, f), tran_line(&w, y, 1e-6, f));
            eprintln!("{name} {f:e}: hb {a:?} tran {b:?}");
            close(a, b, 2e-3, &format!("{name} at {f:e}"));
        }
    }
}

/// Transistors with charges (one or two tones) against a tight transient over a common period.
#[test]
fn transistors_are_tran() {
    let parts = [
        (
            "BJT",
            "V1 g 0 SINE(0.72 0.05 1Meg)\nQ1 d g 0 QN\nRl vdd d 1k\nCl d 0 20p\nVdd vdd 0 5\n\
             .model QN NPN(IS=1e-15 BF=120 VAF=60 CJE=8p CJC=4p TF=0.4n RB=50 RE=0.5 CJS=2p)",
            ".hb 1Meg order=63",
        ),
        (
            "MOS1",
            "V1 g 0 SINE(1.5 0.8 1Meg)\nM1 d g 0 0 MN W=50u L=1u\nRl vdd d 2k\nCl d 0 5p\nVdd vdd 0 5\n\
             .model MN NMOS(LEVEL=1 VTO=0.8 KP=60u LAMBDA=0.02 TOX=20n CGSO=0.3n CGDO=0.3n CBD=0.1p CBS=0.1p)",
            ".hb 1Meg order=31",
        ),
        (
            "JFET",
            "V1 g 0 SINE(-1 0.6 1Meg)\nJ1 d g 0 JN\nRl vdd d 1k\nVdd vdd 0 9\n\
             .model JN NJF(VTO=-2 BETA=1m LAMBDA=0.01 CGS=3p CGD=2p)",
            ".hb 1Meg order=15",
        ),
        (
            "two tones",
            "V1 g x SINE(0.72 0.02 1Meg)\nV2 x 0 SINE(0 0.02 1.5Meg)\nQ1 d g 0 QN\nRl vdd d 1k\nCl d 0 20p\n\
             Vdd vdd 0 5\n.model QN NPN(IS=1e-15 BF=120 VAF=60 CJE=8p CJC=4p TF=0.4n RB=50 RE=0.5)",
            ".hb 1Meg 1.5Meg order=7 maxorder=7",
        ),
    ];
    let mut bad = Vec::new();
    for (what, part, card) in parts {
        let (h, st) = run(&format!("* t\n{part}\n{card}\n.end\n"));
        // 1 and 1.5 MHz repeat after 2 us
        let (w, _) = try_text(
            &format!("* t\n{part}\n.options reltol=1e-6 plotwinsize=0 method=trap\n.tran 0 22u 20u 0.5n\n.end\n"),
            ExecTier::T1,
        )
        .unwrap();
        let y = &w.data[col(&w, "V(d)")];
        for f in [0.0, 0.5e6, 1e6, 1.5e6, 2e6, 3e6] {
            if h.scale.iter().all(|v| (v - f).abs() > 1.0) {
                continue;
            }
            let (re, im) = tran_line(&w, y, 2e-6, f);
            let x = at(&h, "V(d)", f);
            eprintln!(
                "{what} {f:e}: hb {x:?} tran ({re}, {im}) its {} {:?}",
                st.iterations, st.notes
            );
            if fs_libm::hypot(x.0 - re, x.1 - im) > 1e-3 {
                bad.push(format!("{what} at {f:e}: {x:?} against ({re}, {im})"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// PULSE, PWL, EXP and SFFM into a rectifier, against `.tran`: mean and lines, and no message.
#[test]
fn sources_are_tran() {
    let pwl = "0 0 0.2u 1.5 0.35u 1.5 0.4u -1 0.8u -0.5 1u 0";
    let far: String = (0..22)
        .map(|k| {
            ["0.2u 1.5", "0.35u 1.5", "0.4u -1", "0.8u -0.5", "1u 0"]
                .map(|p| format!(" {k}u+{p}"))
                .concat()
        })
        .collect();
    // `3u+0.2u 1.5` -> `{3u+0.2u} 1.5`
    let far = far
        .split_whitespace()
        .map(|t| {
            if t.contains('+') {
                format!("{{{t}}} ")
            } else {
                format!("{t} ")
            }
        })
        .collect::<String>();
    let mut bad = Vec::new();
    for (what, hb, tran) in [
        ("PULSE", "PULSE(-1 2 0.1u 30n 50n 0.3u 1u)", None),
        (
            "PULSE, every half",
            "PULSE(-1 2 0.1u 30n 50n 0.1u 0.5u)",
            None,
        ),
        (
            "PWL",
            &*format!("PWL REPEAT FOREVER ({pwl}) ENDREPEAT"),
            Some(format!("PWL(0 0 {far})")),
        ),
        ("EXP", "EXP(-1 6 0.1u 0.3u 0.5u 0.2u 1u)", None),
        ("SFFM", "SFFM(0.5 1.5 4Meg 2 1Meg)", None),
    ] {
        let part = "R1 g a 50\nD1 a d DX\nC1 d 0 300p\nR2 d 0 1k\nC2 a 0 100p\n\
                    .model DX D(IS=1e-12 N=1.05 CJO=10p TT=2n RS=2)";
        let (h, st) = run(&format!(
            "* t\nV1 g 0 {hb}\n{part}\n.hb 1Meg order=127\n.end\n"
        ));
        // (the currents of C1 and C2 fall slowly with the frequency: their last lines are 1 to 2 % of
        // the largest one off and said, hb_check.rs; every voltage is right)
        let other = |n: &&String| !n.contains("I(C1)") && !n.contains("I(C2)");
        assert!(
            !st.notes.iter().any(|n| other(&n)),
            "{what}: {:?}",
            st.notes
        );
        let v = tran.as_deref().unwrap_or(hb);
        let (w, _) = try_text(
            &format!(
                "* t\nV1 g 0 {v}\n{part}\n.options reltol=1e-6 plotwinsize=0\n\
                 .tran 0 21u 20u 0.2n\n.end\n"
            ),
            ExecTier::T1,
        )
        .unwrap();
        let y = &w.data[col(&w, "V(d)")];
        for f in [0.0, 1e6, 2e6, 3e6, 7e6] {
            let (re, im) = tran_line(&w, y, 1e-6, f);
            let x = at(&h, "V(d)", f);
            eprintln!(
                "{what} {f:e}: hb {x:?} tran ({re}, {im}) its {}",
                st.iterations
            );
            if fs_libm::hypot(x.0 - re, x.1 - im) > 3e-4 {
                bad.push(format!("{what} at {f:e}: {x:?} against ({re}, {im})"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Sources that end count as the value they keep, initial conditions as nothing: the lines of a
/// `.tran` long after both. Each is told, many in one line; no tone left = refused by name.
#[test]
fn sources_that_end_are_tran() {
    let text = deck("ends");
    let (h, st) = run(&text);
    let peak = 100e-6 + 200e-6;
    for (name, what, v) in [
        ("vcc", "a PWL without REPEAT FOREVER", "12 V"),
        ("ven", "a PULSE without Tperiod", "3 V"),
        ("ib", "an EXP without a period (7th value)", "2e-5 A"),
        ("vr", "a damped SINE (Theta)", "0.2 V"),
        ("ix", "a SINE that ends after Ncycles", ""),
    ] {
        // (the SINE needs 2.3 periods of the tone to die out)
        let key = if name == "vr" { "WARNING" } else { "NOTICE" };
        let own = |n: &&String| {
            let n = n.to_lowercase();
            n.starts_with(&format!("{key}: .hb: {name} is {what}").to_lowercase())
                && n.contains(&format!("it counts as its final value {v}").to_lowercase())
        };
        assert_eq!(
            st.notes.iter().filter(own).count(),
            1,
            "{name} {:?}",
            st.notes
        );
    }
    let ic = |n: &String| n.starts_with("NOTICE: .hb: .ic ") && n.contains(" and 2 more ignored");
    assert_eq!(
        st.notes.iter().filter(|n| ic(n)).count(),
        1,
        "{:?}",
        st.notes
    );
    assert_eq!(st.notes.len(), 6, "{:?}", st.notes);
    close(at(&h, "I(IX)", 0.0), (peak, 0.0), 1e-12, "held at its peak");
    let tran = text.replace(
        ".hb 1Meg order=31",
        ".options reltol=1e-6 plotwinsize=0\n.tran 0 121u 120u 0.2n",
    );
    let (w, _) = try_text(&tran, ExecTier::T1).unwrap();
    for name in ["V(c)", "V(e)", "V(x)", "I(L1)", "I(VCC)"] {
        let y = &w.data[col(&w, name)];
        let size = 1e-3 * y.iter().fold(0.0f64, |a, v| fs_spec::fmax(a, v.abs()));
        for f in [0.0, 1e6, 2e6, 3e6] {
            let (a, b) = (at(&h, name, f), tran_line(&w, y, 1e-6, f));
            eprintln!("{name} {f:e}: hb {a:?} tran {b:?}");
            close(a, b, size, &format!("{name} at {f:e}"));
        }
    }
    // the same circuit with the values written as numbers: the same lines
    let mut dc = text.clone();
    for (a, b) in [
        ("PWL(0 0 1u 9 1.5u 12)", "12"),
        ("PULSE(3 0 0.5u 10n 10n 0.9u)", "3"),
        ("EXP(20u 60u 0.1u 50n 0.6u 80n)", "20u"),
        ("SINE(0.2 1 7Meg 0 3Meg)", "0.2"),
        ("SINE(100u 200u 5Meg 0.2u 0 0 3.25)", "300u"),
        (".ic V(c)=3 V(o)=1 I(L1)=1m\n", ""),
    ] {
        assert!(dc.contains(a));
        dc = dc.replace(a, b);
    }
    let (d, st) = run(&dc);
    assert!(st.notes.is_empty(), "{:?}", st.notes);
    for f in [0.0, 1e6, 2e6] {
        close(at(&h, "V(c)", f), at(&d, "V(c)", f), 1e-8, "as DC sources");
    }

    // a state before the end that is longer than a period: which one is meant is not clear
    for (src, what, v) in [
        (
            "V2 b 0 PULSE(0 5 2u 1n 1n 1)",
            "a PULSE without Tperiod that is not at 0 for 1 s",
            "0 V",
        ),
        (
            "V2 b 0 PULSE(0 5 2u 1n 1n 1.1u)",
            "is not at 0 for 1.102e-6 s",
            "0 V",
        ),
        (
            "V2 b 0 PULSE(1 5 0 1n 1n 50n 0.1u 200)",
            "after Ncycles that repeats for",
            "1 V",
        ),
        (
            "I2 0 b SINE(1m 1m 3Meg 0 0 90 1000.25)",
            "after Ncycles that swings for",
            "",
        ),
        (
            "V2 b 0 PWL(0 0 1u 12 1 12 1.000001 0)",
            "a PWL without REPEAT FOREVER that is not at 0 for 1 s",
            "0 V",
        ),
        (
            "V2 b 0 PWL(0 0 1u 5 0.5 5 0.6 3)",
            "that stays at 5 for 0.5 s",
            "3 V",
        ),
        (
            "V2 b 0 SINE(0 1 1Meg 0 10)",
            "a damped SINE (Theta) that swings for 0.6908 s",
            "0 V",
        ),
        (
            "V2 b 0 EXP(1 3 0 1u 1m 1u)",
            "that goes to 3 for 0.001 s",
            "1 V",
        ),
    ] {
        let t = format!(
            "* t\nV1 a 0 SINE(0 1 1Meg)\nR1 a b 1k\nR2 b 0 1k\n{src}\n.hb 1Meg order=3\n.end\n"
        );
        let (_, st) = run(&t);
        let [n] = &st.notes[..] else {
            panic!("{:?}", st.notes)
        };
        assert!(
            n.starts_with("WARNING: .hb: ")
                && n.to_lowercase().contains(&src[..2].to_lowercase())
                && n.contains(what),
            "{n}"
        );
        assert!(n.contains(&format!("final value {v}")), "{n}");
    }
    let (_, st) = run(
        "* t\nV1 a 0 SINE(0 1 1Meg)\nR1 a b 1k\nR2 b 0 1k\nV2 b 0 PULSE(0 5 2u 1n 1n 0.9u)\n.hb 1Meg order=3\n.end\n",
    );
    assert!(
        st.notes.len() == 1 && st.notes[0].starts_with("NOTICE"),
        "{:?}",
        st.notes
    );

    // more than five: one line
    let ramps: String = (1..=7)
        .map(|k| format!("VP{k} p{k} 0 PWL(0 0 1u {k})\nRP{k} p{k} 0 1k\n"))
        .collect();
    let t = |x: &str| format!("* t\n{x}\nR1 a 0 1k\n{ramps}.hb 1Meg order=3\n.end\n");
    let (_, st) = run(&t("V1 a 0 SINE(0 1 1Meg)"));
    assert_eq!(st.notes.len(), 1, "{:?}", st.notes);
    let n = st.notes[0].to_lowercase();
    assert!(
        n.starts_with("notice: .hb: 7 sources do not repeat") && n.contains("vp5 5 v and 2 more"),
        "{n}"
    );
    // nothing left that repeats
    let e = try_text(&t("V1 a 0 SINE(0 1 1Meg 0 1e5)"), ExecTier::T1).unwrap_err();
    let l = e.to_lowercase();
    assert!(
        e.starts_with("fs:hb:unsupported:")
            && l.contains("v1: a damped sine (theta) does not repeat, and no other source")
            && l.contains("vp1 and 6 more: a pwl without repeat forever does not repeat"),
        "{e}"
    );
}

/// Op amps of OTAs; LAPLACE, `ddt`, `idt`, `delay` and a carrier written with `time`: the lines of a
/// settled `.tran`, to `tol` of the largest value of each output.
#[test]
fn ota_and_memory_are_tran() {
    let mut bad = Vec::new();
    for (name, f0, tran, tol, outs) in [
        (
            "opamp_ota",
            1e5,
            ".tran 0 100u 90u 4n",
            1e-3,
            &[
                "V(out)", "V(fb)", "V(x1)", "V(g2)", "V(aux)", "I7(A2)", "I(VP)",
            ][..],
        ),
        (
            "buck",
            5e5,
            ".tran 0 502u 500u 0.5n",
            3e-3,
            &["V(out)", "V(vin)", "V(sw)", "V(s1)", "I(L1)", "I(DF)"][..],
        ),
        (
            "chopper",
            1e6,
            ".tran 0 4u 3u 0.2n",
            1e-2,
            &["V(a)", "V(b)", "V(c)", "V(d)", "I(S1)", "I(W1)", "I(B1)"][..],
        ),
        (
            "memory",
            1e6,
            ".tran 0 41u 40u 0.2n",
            1e-3,
            &[
                "V(a)", "V(lf)", "V(f)", "V(det)", "V(g)", "V(dl)", "V(mix)", "I(B1)",
            ][..],
        ),
    ] {
        let text = deck(name);
        let (h, st) = run(&text);
        eprintln!("{name}: {:?} its {}", st.notes, st.iterations);
        // hard edges are never without a word; the others are complete
        // (I(Cl) of opamp_ota: 0.7 % at its last line, I(C1) of memory: 0.07 %, hb_check.rs)
        let known = match name {
            "opamp_ota" => "I(Cl)",
            "memory" => "I(C1)",
            _ => "none",
        };
        let few = |n: &&String| n.contains("too few") && !n.contains(known);
        let warned = st.notes.iter().any(|n| few(&n));
        assert_eq!(
            warned,
            ["buck", "chopper"].contains(&name),
            "{name}: {:?}",
            st.notes
        );
        let card = text.lines().find(|l| l.starts_with(".hb")).unwrap();
        let tran = text.replace(card, &format!(".options reltol=1e-6 plotwinsize=0\n{tran}"));
        let (w, _) = try_text(&tran, ExecTier::T1).unwrap();
        for out in outs {
            let y = &w.data[col(&w, out)];
            let size = y.iter().fold(0.0f64, |a, v| fs_spec::fmax(a, v.abs()));
            for k in 0..=5 {
                let f = f64::from(k) * f0;
                let (a, b) = (at(&h, out, f), tran_line(&w, y, 1.0 / f0, f));
                let d = fs_libm::hypot(a.0 - b.0, a.1 - b.1) / size;
                eprintln!("{name} {out} {f:e}: {a:?} {b:?} {d:.1e}");
                if d.is_nan() || d > tol {
                    bad.push(format!(
                        "{name} {out} at {f:e}: {a:?} against {b:?}, {d:.1e}"
                    ));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Every kind that `.hb` takes, with the tone only at its control or input: a line at the tone
/// can reach the output only through the element. An input that stayed at the operating point
/// (as the control of a hard switch once did) gives none. Against a settled `.tran`; `hard`: the
/// element switches between two samples, which only more of them resolve.
#[test]
fn every_kind_follows_its_input() {
    const SMOOTH: f64 = 1e-3;
    const HARD: f64 = 2e-2;
    // (what, source of the input, element from `g` / `a` (3 V) to `o` (1k to ground), tolerance)
    let sensed = "RS g s 1k\nVS s 0 0\n";
    let half = "SINE(0.3 0.6 1Meg)";
    let mos = "SINE(1.5 1 1Meg)";
    let kinds: Vec<(&str, &str, String, f64)> = [
        // linear elements
        ("R C", half, "R2 g o 1k\nC2 o 0 100p", SMOOTH),
        ("L", half, "L1 g o 100u", SMOOTH),
        ("K", "SINE(0 1 1Meg)", "R2 g s 50\nL1 s 0 10u\nL2 o 0 10u\nK1 L1 L2 0.9", SMOOTH),
        ("C with Rser", half, "C1 g o 1n Rser=10", SMOOTH),
        ("E", half, "E1 o 0 g 0 2", SMOOTH),
        ("G", half, "G1 0 o g 0 1m", SMOOTH),
        ("F", half, "SENSED F1 0 o VS 1", SMOOTH),
        ("H", half, "SENSED H1 o 0 VS 1k", SMOOTH),
        ("T", half, "T1 g 0 o 0 Z0=1k Td=100n", SMOOTH),
        ("LTRA", half, "O1 g 0 o 0 m1\n.model m1 LTRA(R=10 L=250n C=100p len=2)", SMOOTH),
        // expressions: a voltage, a current, a comparison alone
        ("B V", half, "B1 o 0 V=tanh(2*V(g))", SMOOTH),
        ("B V comparison", half, "B1 o 0 V=V(g)>0.3", HARD),
        ("B V if", half, "B1 o 0 V=if(V(g)>0.3,2,-1)", HARD),
        ("B V of a current", half, "SENSED B1 o 0 V=u(I(VS)-0.3m)", HARD),
        ("B I", half, "B1 0 o I=1m*V(g)**2", SMOOTH),
        ("B I comparison", half, "B1 0 o I=1m*u(V(g)-0.3)", HARD),
        ("B I with time", half, "B1 0 o I=1m*V(g)*sin(12566370.614359172*time)", SMOOTH),
        ("B R", half, "B1 a o R=1k*(1+V(g)**2)", SMOOTH),
        ("B R comparison", half, "B1 a o R=if(V(g)>0.3,1k,10k)", HARD),
        ("E TABLE", half, "E1 o 0 TABLE {V(g)} = (-1,0) (0.5,1) (2,1)", SMOOTH),
        ("G POLY", half, "G1 0 o POLY(1) g 0 0 1m 1m", SMOOTH),
        ("C Q=", half, "C1 g o Q=100p*x+50p*x**2", SMOOTH),
        ("L Flux=", half, "L1 g o Flux=0.1u*tanh(1k*x)", SMOOTH),
        ("ddt", half, "B1 o 0 V=1e-7*ddt(tanh(V(g)))", SMOOTH),
        ("idt", half, "B1 o 0 V=1e7*idt(tanh(V(g))-V(o))", SMOOTH),
        ("delay", half, "B1 o 0 V=delay(tanh(V(g)),100n)", SMOOTH),
        ("LAPLACE", half, "E1 o 0 LAPLACE {V(g)}={1/(1+1e-7*s)}", SMOOTH),
        ("LAPLACE G", half, "G1 0 o LAPLACE {V(g)}={1m/(1+1e-7*s)}", SMOOTH),
        ("LAPLACE of a square", half, "E1 o 0 LAPLACE {V(g)*V(g)}={1/(1+1e-7*s)}", SMOOTH),
        ("LAPLACE of a comparison", half, "E1 o 0 LAPLACE {V(g)>0.3}={1/(1+1e-7*s)}", HARD),
        // diodes and switches
        ("D", half, "D1 g o DM\n.model DM D(Is=1e-12 Cjo=10p Tt=1n Rs=10)", SMOOTH),
        ("ideal D", half, "D1 g o DM\n.model DM D(Ron=10 Roff=1G Vfwd=0.2)", HARD),
        ("ideal D epsilon", half, "D1 g o DM\n.model DM D(Ron=10 Roff=1G Vfwd=0.2 epsilon=0.2)", HARD),
        ("S hard", half, "S1 a o g 0 SX\n.model SX SW(Ron=1k Roff=1Meg Vt=0.4)", HARD),
        ("S hard, differential", half, "S1 a o 0 g SX\n.model SX SW(Ron=1k Roff=1Meg Vt=-0.4)", HARD),
        ("S smooth", half, "S1 a o g 0 SX\n.model SX SW(Ron=1k Roff=1Meg Vt=0.4 Vh=-0.2)", SMOOTH),
        ("S level 2", half, "S1 a o g 0 SX\n.model SX SW(level=2 Ron=1k Roff=1Meg Vt=0.4 Vh=-0.2)", SMOOTH),
        ("S hard, limited", half, "S1 a o g 0 SX\n.model SX SW(Ron=100 Roff=1Meg Vt=0.4 Ilimit=1m)", HARD),
        ("W hard", half, "SENSED W1 a o VS SX\n.model SX CSW(Ron=1k Roff=1Meg It=0.4m)", HARD),
        ("W smooth", half, "SENSED W1 a o VS SX\n.model SX CSW(Ron=1k Roff=1Meg It=0.4m Ih=-0.2m)", SMOOTH),
        ("VSWITCH hard", half, "S1 a o g 0 SX\n.model SX VSWITCH(Ron=1k Roff=1Meg Von=0.4 Voff=0.4)", HARD),
        ("VSWITCH", half, "S1 a o g 0 SX\n.model SX VSWITCH(Ron=1k Roff=1Meg Von=0.6 Voff=0.2)", SMOOTH),
        ("ISWITCH hard", half, "SENSED W1 a o VS SX\n.model SX ISWITCH(Ron=1k Roff=1Meg Ion=0.4m Ioff=0.4m)", HARD),
        ("ISWITCH", half, "SENSED W1 a o VS SX\n.model SX ISWITCH(Ron=1k Roff=1Meg Ion=0.6m Ioff=0.2m)", SMOOTH),
        // transistors, the output at the source, emitter or drain
        ("VDMOS", mos, "M1 a g o MX\n.model MX VDMOS(Vto=0.7 Kp=20m Cgs=10p Cgdmax=5p Cgdmin=2p Cjo=5p Is=1e-14)", SMOOTH),
        ("MOS1", mos, "M1 a g o 0 MX L=1u W=100u\n.model MX NMOS(level=1 Vto=0.7 Kp=100u Gamma=0.4)", SMOOTH),
        ("MOS2", mos, "M1 a g o 0 MX L=1u W=100u\n.model MX NMOS(level=2 Vto=0.7 Kp=100u Gamma=0.4)", SMOOTH),
        ("BSIM3", mos, "M1 a g o 0 MX L=1u W=100u\n.model MX NMOS(level=8)", SMOOTH),
        ("BSIM4", mos, "M1 a g o 0 MX L=1u W=100u\n.model MX NMOS(level=14)", SMOOTH),
        ("BJT", mos, "Q1 a g o QX\n.model QX NPN(Is=1e-15 Bf=100 Vaf=50 Cje=5p Cjc=3p Tf=0.3n Rb=50)", SMOOTH),
        ("JFET", mos, "J1 a g o JX\n.model JX NJF(Vto=-1.5 Beta=2m Lambda=0.01 Is=1e-14)", SMOOTH),
        ("OTA", half, "A1 g 0 0 0 0 0 o 0 OTA g=1m iout=0.5m Rout=1Meg Cout=10p", SMOOTH),
        ("OTA, second input", half, "A1 0 g 0 0 0 0 o 0 OTA g=1m iout=0.5m Rout=1Meg", SMOOTH),
        ("OTA with hard clamps", half, "A1 g 0 0 0 0 0 o 0 OTA g=3m iout=2m Rout=1Meg Vhigh=0.7 Vlow=-0.2 epsilon=0", HARD),
        ("OTA switched on by an expression", half, "A1 a 0 0 0 0 0 o 0 OTA g=1m iout=0.5m Rout=1Meg Cout=10p Vlow=-2 Vhigh=2 Powerup=V(g)>0.3", HARD),
    ]
    .into_iter()
    .map(|(n, v, e, t)| (n, v, e.replace("SENSED ", sensed), t))
    .collect();
    let mut bad = Vec::new();
    for (what, drive, element, tol) in &kinds {
        let deck = |card: &str| {
            format!("* t\nVC g 0 {drive}\nV1 a 0 3\nR1 o 0 1k\n{element}\n{card}\n.end\n")
        };
        let tran = deck(".options reltol=1e-6 plotwinsize=0\n.tran 0 6u 4u 0.5n");
        let w = match try_text(&tran, ExecTier::T1) {
            Ok((w, _)) => w,
            Err(e) => {
                bad.push(format!("{what}: .tran: {e}"));
                continue;
            }
        };
        let (h, st) = match try_text(&deck(".hb 1Meg order=127"), ExecTier::Check) {
            Ok(r) => r,
            Err(e) => {
                bad.push(format!("{what}: {e}"));
                continue;
            }
        };
        let y = &w.data[col(&w, "V(o)")];
        let mut off = 0.0f64;
        for f in [0.0, 1e6, 2e6] {
            let (a, b) = (at(&h, "V(o)", f), tran_line(&w, y, 2e-6, f));
            off = fs_spec::fmax(off, fs_libm::hypot(a.0 - b.0, a.1 - b.1));
        }
        let line = at(&h, "V(o)", 1e6);
        let line = fs_libm::hypot(line.0, line.1);
        let warned = st.notes.iter().any(|n| n.contains("WARNING"));
        eprintln!("{what}: line {line:.4} V, off by {off:.1e} V, warning {warned}");
        if line < 0.05 {
            bad.push(format!(
                "{what}: the tone does not reach the output: {line:.2e} V"
            ));
        }
        if off > *tol {
            bad.push(format!("{what}: off by {off:.2e} V"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// An output that rests on a hard clamp: Newton's full steps go round in circles between the
/// two sides of the kink, the second attempt with searched steps leads out. The kinks lie
/// between the samples: the result is near `.tran`, and says that it is rough.
#[test]
fn kinks_converge() {
    for low in ["", "Vlow=-0.15"] {
        let deck = |card: &str| {
            format!(
                "* t\nVIN in 0 PULSE(0 1 1u 50n 50n 5u 10u)\n\
                 A1 in 0 0 0 0 0 o 0 OTA g=1m iout=20u Rout=10k Cout=10p {low}\n{card}\n.end\n"
            )
        };
        let tran = deck(".options reltol=1e-6 plotwinsize=0\n.tran 0 30u 20u 2n");
        let (w, _) = try_text(&tran, ExecTier::T1).unwrap();
        let b = tran_line(&w, &w.data[col(&w, "V(o)")], 1e-5, 1e5);
        for order in [7, 15, 31] {
            let r = try_text(&deck(&format!(".hb 100k order={order}")), ExecTier::Check);
            // (the second attempt has a limit; this one needs more)
            if let Err(e) = &r {
                assert!(order == 31 && e.contains("no solution found"), "{e}");
                continue;
            }
            let (h, st) = r.unwrap();
            let a = at(&h, "V(o)", 1e5);
            eprintln!(
                "{low} order {order}: {a:?} {b:?}, {} iterations",
                st.iterations
            );
            close(a, b, 0.01, &format!("{low} order {order}"));
            // (without `Vlow=` it never leaves the clamp at 0 V)
            let rough = |w: &String| w.contains("too few") || w.contains("could not be checked");
            assert!(
                st.notes.iter().any(rough) || low.is_empty(),
                "{:?}",
                st.notes
            );
        }
    }
}

/// Clamp currents of 1e-6 A as differences of terms of 30 A: the last digits never stand still.
#[test]
fn rounding_is_no_reason_to_fail() {
    let text = deck("clamp_floor");
    let (h, st) = run(&text);
    assert!(st.notes.is_empty(), "{:?}", st.notes);
    let tran = text.replace(
        ".hb 1Meg order=15",
        ".options reltol=1e-6 plotwinsize=0\n.tran 0 21u 20u 1n",
    );
    let (w, _) = try_text(&tran, ExecTier::T1).unwrap();
    for name in ["V(p)", "V(n)", "V(g)"] {
        let y = &w.data[col(&w, name)];
        for f in [0.0, 1e6, 3e6] {
            close(at(&h, name, f), tran_line(&w, y, 1e-6, f), 1e-5, name);
        }
    }
}

/// A step within the tolerances that no longer shrinks is an end only if it is rounding: with
/// tolerances wider than the signal every step is within them, and the state is still found.
#[test]
fn a_small_step_alone_is_no_solution() {
    let deck = |o: &str| {
        format!(
            "* t\nV1 s 0 SINE(1 5 1Meg)\nR1 s a 100\nB1 a 0 I=2m*V(a)**3\nB2 b 0 I=1m*sinh(3*V(b))-2m*V(a)\n\
             R2 b 0 1k\n{o}\n.hb 1Meg order=31\n.end\n"
        )
    };
    let (good, _) = run(&deck(""));
    let (wide, st) = run(&deck(".options reltol=0.5 vntol=10 abstol=1"));
    eprintln!("{} iterations", st.iterations);
    assert!(st.iterations > 3);
    for name in ["V(a)", "V(b)"] {
        assert!(at(&good, name, 1e6).1.abs() > 0.1);
        for f in [0.0, 1e6, 2e6, 3e6, 5e6] {
            close(at(&wide, name, f), at(&good, name, f), 1e-2, name);
        }
    }
}

/// `.tran` stops a memory function while its arm of `if` is not selected: `idt` and `delay` are
/// refused by name there, `ddt` runs on. A call that runs all the time works.
#[test]
fn memory_functions_below_if() {
    let deck = |part: &str| {
        format!(
            "* t\nV1 g 0 SINE(0 1 1Meg)\nV2 a 0 SINE(0 1 2Meg)\nR1 g 0 1k\nR2 a 0 1k\nR3 o 0 1k\n\
             .param pick=1\n.subckt sub a g o\nB1 o 0 V=if(V(g)>0, delay(V(a),250n), 0)\n.ends\n\
             {part}\n.hb 1Meg order=31\n.end\n"
        )
    };
    for (part, inst, f) in [
        (
            "B1 o 0 V=if(V(g)>0, idt(5Meg*(1+V(g)-V(o))), 0)",
            "b1",
            "idt",
        ),
        (
            "B1 o 0 V=if(V(g)>0, 0, sdt(5Meg*(1+V(g)-V(o))))",
            "b1",
            "idt",
        ),
        ("B1 o 0 V=if(V(g)>0, delay(V(a),250n), 0)", "b1", "delay"),
        ("B1 0 o I=1m*(1+V(g)>0.5?delay(V(a),250n):0)", "b1", "delay"),
        (
            "B1 o 0 V=if(V(g)>0, if(V(a)>0, 1+delay(V(a),250n), 1), 0)",
            "b1",
            "delay",
        ),
        (
            "B1 o 0 V=if(V(g)>0, ddt(1u*delay(V(a),250n)), 0)",
            "b1",
            "delay",
        ),
        (
            "B1 o 0 V=if(pick, if(V(a)>0, delay(V(a),250n), 1), 0)",
            "b1",
            "delay",
        ),
        ("X1 a g o sub", "x1", "delay"),
        (
            "B1 o x V=delay(V(a),250n)\nB2 x 0 V=if(V(g)>0, delay(V(a),250n), 0)",
            "b2",
            "delay",
        ),
        // the third operand of delay is not evaluated: it keeps nothing running
        (
            "B1 o 0 V=if(V(g)>0, V(g)*V(g)*delay(V(g),250n), 0)\
             +delay(0,250n,1u+1n*delay(V(g),250n))",
            "b1",
            "delay",
        ),
        // Nor does a call in an arm that is never taken
        (
            "B1 o 0 V=if(V(g)>0, V(g)*V(g)*delay(V(g),250n), 0)+if(temp>0, 0, delay(V(g),250n))",
            "b1",
            "delay",
        ),
        (
            "B1 o 0 V=if(V(g)>0, delay(V(g),250n), 0)+if(table(temp,0,1,20,0)>0, delay(V(g),250n), 0)",
            "b1",
            "delay",
        ),
    ] {
        let e = try_text(&deck(part), ExecTier::T1)
            .unwrap_err()
            .to_lowercase();
        let want = format!("{f}() in an arm of if() stands still in .tran");
        assert!(
            e.starts_with("fs:hb:unsupported") && e.contains(inst) && e.contains(&want),
            "{part}: {e}"
        );
    }
    let told = |st: &RunStats| st.notes.iter().any(|n| n.contains("arm of if"));
    for part in [
        "B1 o 0 V=if(pick, delay(V(a),250n), 0)",
        "B1 o 0 V=if(delay(V(a),250n)>0, V(g), 0)",
        "B1 o 0 V=delay(V(a),250n)+if(V(g)>0, delay(V(a),250n), 0)",
        // (an arm that is always taken keeps the call running)
        "B1 o 0 V=if(V(g)>0, delay(V(a),250n), 0)+if(temp>0, delay(V(a),250n), 0)",
    ] {
        let (h, st) = run(&deck(part));
        assert!(!told(&st), "{:?}", st.notes);
        let t = deck(part).replace(
            ".hb 1Meg order=31",
            ".options reltol=1e-6 plotwinsize=0\n.tran 0 4u 3u 0.5n",
        );
        let (w, _) = try_text(&t, ExecTier::T1).unwrap();
        for f in [0.0, 1e6, 2e6, 3e6] {
            let y = tran_line(&w, &w.data[col(&w, "V(o)")], 1e-6, f);
            close(at(&h, "V(o)", f), y, 1e-2, part);
        }
    }
    // the same call in both arms runs all the time, and so does one whose condition never changes
    let w = 2.0 * std::f64::consts::PI;
    let low = 1.0 / (1.0 + w * w);
    for (part, want) in [
        (
            "B1 o 0 V=if(V(g)>0, idt(1Meg*(V(g)-V(o))), idt(1Meg*(V(g)-V(o))))",
            (-w * low, -low),
        ),
        ("B1 o 0 V=if(temp>0, delay(V(g),250n), 0)", (-1.0, 0.0)),
        // What no state evaluates is no reason to refuse
        ("B1 o 0 V=if(temp>100, idt(V(a),0,1), V(g))", (0.0, -1.0)),
        (
            "B1 o 0 V=if(temp**2-700>100, if(V(a)>0, idt(V(a),0,1), 0), V(g))",
            (0.0, -1.0),
        ),
        ("B1 o 0 V=delay(V(g),250n,idt(V(a),0,1))", (-1.0, 0.0)),
        ("B1 o 0 V=if(V(g)>5*temp, V(a), V(g))", (0.0, -1.0)),
    ] {
        let (h, st) = run(&deck(part));
        assert!(!told(&st), "{:?}", st.notes);
        close(at(&h, "V(o)", 1e6), want, 1e-6, part);
    }
    let part = "B1 o 0 V=if(V(g)>0, 0.1u*ddt(V(a)), 0)";
    let (h, _) = run(&deck(part));
    // 0.4 pi cos(2 w t) while sin(w t) > 0
    let peak = 0.4 * std::f64::consts::PI;
    close(at(&h, "V(o)", 2e6), (0.5 * peak, 0.0), 2e-2, "ddt");
}

/// An argument that contains the time in many shared places takes one look at each.
#[test]
fn a_nested_sum_with_time_is_quick() {
    let g = "f(".repeat(10) + "x" + &")".repeat(10);
    let k = 2.0 * std::f64::consts::PI * 1e6 / (1u64 << 40) as f64;
    let (h, _) = run(&format!(
        "* t\n.func f(x) {{x+x}}\n.func g(x) {{{g}}}\nB1 o 0 V=sin({k:e}*g(g(g(g(time)))))\n\
         R1 o 0 1k\n.hb 1Meg order=3\n.end\n"
    ));
    close(at(&h, "V(o)", 1e6), (0.0, -1.0), 1e-9, "sine");
}

/// The memory functions of a sine, in closed form: derivative, integral in a loop, delay, and a
/// phase that moves with the signal.
#[test]
fn memory_functions_are_exact() {
    let w0 = 2.0 * std::f64::consts::PI * 1e6;
    let (h, st) = run("* t\nV1 a 0 SINE(0.5 2 1Meg)\nR1 a 0 1k\n\
         B1 d 0 V=1u*ddt(V(a))\nB2 p 0 V=1u*V(a)*ddt(V(a))\nB3 t 0 V=delay(V(a),130n)\n\
         B4 i 0 V=idt(3Meg*(V(a)-V(i)),7)\nB5 f 0 V=cos(time*2*pi*2Meg-0.3)\n\
         B6 m 0 V=sin(-2*pi*1Meg*time+0.7*V(a))\n.hb 1Meg order=31\n.end\n");
    // (a delay in the circuit: the stability check says that it does not judge it)
    let ic = "NOTICE: .hb: the initial value of idt() in b4 ignored";
    let bad = |n: &&String| !n.contains("stability not checked") && !n.starts_with(ic);
    assert_eq!(st.notes.iter().find(bad), None);
    assert!(st.notes.iter().any(|n| n.starts_with(ic)));
    // sin = -j; d/dt multiplies by j w
    let k = 1e-6 * w0;
    close(at(&h, "V(d)", 1e6), (2.0 * k, 0.0), 1e-9 * k, "ddt");
    close(at(&h, "V(d)", 0.0), (0.0, 0.0), 1e-9 * k, "ddt, mean");
    // a da/dt = d/dt a^2/2: no mean, 0.5 * 2 w cos + 2 w sin(2 w t)
    close(at(&h, "V(p)", 0.0), (0.0, 0.0), 1e-9 * k, "a da/dt, mean");
    close(at(&h, "V(p)", 1e6), (k, 0.0), 1e-9 * k, "a da/dt");
    close(
        at(&h, "V(p)", 2e6),
        (0.0, -2.0 * k),
        1e-9 * k,
        "a da/dt, 2 f",
    );
    let a = w0 * 130e-9;
    let want = (-2.0 * fs_libm::sin(a), -2.0 * fs_libm::cos(a));
    close(at(&h, "V(t)", 1e6), want, 1e-9, "delay");
    close(at(&h, "V(t)", 0.0), (0.5, 0.0), 1e-9, "delay, mean");
    // low pass w1 / (w1 + j w)
    let (w1, d) = (3e6, 9e12 + w0 * w0);
    let want = (-2.0 * w1 * w0 / d, -2.0 * w1 * w1 / d);
    close(at(&h, "V(i)", 1e6), want, 1e-9, "idt in a loop");
    close(at(&h, "V(i)", 0.0), (0.5, 0.0), 1e-9, "idt in a loop, mean");
    close(
        at(&h, "V(f)", 2e6),
        (fs_libm::cos(0.3), -fs_libm::sin(0.3)),
        1e-9,
        "cos of time",
    );
    // mean of sin(0.35 + 1.4 sin x - x) = J1(1.4) sin(0.35)
    let n = 4096;
    let j1 = (0..n)
        .map(|k| {
            let x = std::f64::consts::TAU * f64::from(k) / f64::from(n);
            fs_libm::cos(x - 1.4 * fs_libm::sin(x))
        })
        .sum::<f64>()
        / f64::from(n);
    close(
        at(&h, "V(m)", 0.0),
        (j1 * fs_libm::sin(0.35), 0.0),
        1e-9,
        "moving phase",
    );
}

/// Capacitors and inductors with every parasitic parameter `.ac` takes: the same lines as with
/// the parasitics as elements of their own, currents too, and those of `.tran`. `IC=` has no
/// say in a settled state.
#[test]
fn parasitics_are_separate_elements() {
    let board = "V1 in 0 SINE(0.5 {amp} 1Meg)\nR1 in a 10\nD1 a o DX\nR2 x 0 100\nR3 y 0 200\n\
                 .param amp=3 cx=10n rx=0.2\n.model DX D(IS=1e-12 N=1.05 CJO=10p TT=2n RS=0.5)\n";
    let inside = "C1 o 0 {cx} Rser={rx}\nC2 o 0 4.7n Rser=30m Lser=1n\nC3 o 0 1n Rpar=1k Cpar=100p\n\
                  C4 a 0 1n Rser=5 Lser=2n Rpar=10k Cpar=10p\nC5 y 0 1n Rser=1 IC=3 m=2\n\
                  C6 x 0 100p Rser=10 Rpar=5k Cpar=20p IC=-1\nL1 o x 1u Rser=0.1\n\
                  L2 o y 470n Rser=50m Rpar=1k Cpar=5p IC=1\n";
    // (a capacitor with Lser and without Cpar gets 1e-6 C, the default of an inductor is 1 mOhm)
    let apart = "C1 o1 0 {cx}\nRs1 o o1 {rx}\nC2 o3 0 4.7n\nRs2 o o2 30m\nLs2 o2 o3 1n Rser=0\n\
                 Cp2 o 0 4.7f\nC3 o 0 1n\nRp3 o 0 1k\nCp3 o 0 100p\nC4 a2 0 1n\nRs4 a a1 5\n\
                 Ls4 a1 a2 2n Rser=0\nRp4 a 0 10k\nCp4 a 0 10p\nC5 y1 0 2n\nRs5 y y1 0.5\n\
                 C6 x1 0 100p\nRs6 x x1 10\nRp6 x 0 5k\nCp6 x 0 20p\nL1 o x2 1u Rser=0\nRs7 x2 x 0.1\n\
                 L2 o y2 470n Rser=0\nRs8 y2 y 50m\nRp8 o y 1k\nCp8 o y 5p\n";
    let same: [(&str, &[&str]); 14] = [
        ("V(in)", &["V(in)"]),
        ("V(a)", &["V(a)"]),
        ("V(o)", &["V(o)"]),
        ("V(x)", &["V(x)"]),
        ("V(y)", &["V(y)"]),
        ("I(D1)", &["I(D1)"]),
        ("I(C1)", &["I(Rs1)"]),
        ("I(C2)", &["I(Rs2)", "I(Cp2)"]),
        ("I(C3)", &["I(C3)", "I(Rp3)", "I(Cp3)"]),
        ("I(C4)", &["I(Rs4)", "I(Rp4)", "I(Cp4)"]),
        ("I(C5)", &["I(Rs5)"]),
        ("I(C6)", &["I(Rs6)", "I(Rp6)", "I(Cp6)"]),
        ("I(L1)", &["I(L1)"]),
        ("I(L2)", &["I(L2)", "I(Rp8)", "I(Cp8)"]),
    ];
    for card in [
        ".hb 1Meg order=127",
        ".hb 1Meg order=127\n.options fs_crser=0",
        ".hb 1Meg 1.1Meg order=9,2",
    ] {
        let text = |parts: &str| format!("* t\n{board}{parts}{card}\n.end\n");
        let ((a, st), (b, _)) = (run(&text(inside)), run(&text(apart)));
        let n = &st.notes;
        assert!(
            n[0].starts_with("NOTICE: .hb: IC= of c5 and 2 more ignored"),
            "{n:?}"
        );
        assert!(card.contains("1.1Meg") || n.len() == 1, "{n:?}");
        assert_eq!(a.scale, b.scale);
        for (one, sum) in same {
            let x = &a.data[col(&a, one)];
            let mut y = vec![0.0; x.len()];
            for c in sum {
                y.iter_mut()
                    .zip(&b.data[col(&b, c)])
                    .for_each(|(y, v)| *y += v);
            }
            let top = y.iter().fold(0.0f64, |m, v| fs_spec::fmax(m, v.abs()));
            for (r, (x, y)) in x.iter().zip(&y).enumerate() {
                let d = (x - y).abs();
                assert!(d <= 1e-9 * top, "{card}: {one} value {r}: {x} {y} of {top}");
            }
        }
    }
    let (h, _) = run(&format!("* t\n{board}{inside}.hb 1Meg order=127\n.end\n"));
    let (w, _) = try_text(
        &format!(
            "* t\n{board}{inside}.options reltol=1e-6 plotwinsize=0 fs_lrpar=0\n\
             .tran 0 41u 40u 0.2n\n.end\n"
        ),
        ExecTier::T1,
    )
    .unwrap();
    for (name, tol) in [
        ("V(o)", 3e-4),
        ("V(x)", 3e-4),
        ("V(y)", 3e-4),
        ("I(C1)", 3e-5),
    ] {
        let y = &w.data[col(&w, name)];
        for f in [0.0, 1e6, 2e6, 3e6, 7e6] {
            let (x, t) = (at(&h, name, f), tran_line(&w, y, 1e-6, f));
            eprintln!("{name} {f:e}: hb {x:?} tran {t:?}");
            close(x, t, tol, &format!("{name} at {f:e}"));
        }
    }
}

/// Kirchhoff's current law from the current columns alone, at every node and every line: each
/// device kind with its series resistances and charges (a transistor's current column
/// read the operating point behind RC).
#[test]
fn device_currents_add_up_at_every_node() {
    let bias = "VP p 0 12\nVN n 0 -12\n";
    let stage = |dev: &str, model: &str, v: &str| {
        format!(
            "V1 in 0 SINE({v} 1Meg)\nR1 in g 100\nC9 g 0 3p\n{dev}\nR3 s 0 47\nC3 s 0 100p\n{model}"
        )
    };
    let bjt = "IS=1e-15 BF=80 VAF=50 IKF=0.1 RB=30 RC=10 RE=2 CJE=8p CJC=4p CJS=2p TF=0.4n TR=5n XCJC=0.6";
    let mos = "VTO=1 KP=60u RD=20 RS=10 TOX=20n CGSO=0.3n CGDO=0.3n CBD=0.5p CBS=0.5p IS=1e-14";
    let high = "R2 p d 1k";
    let low = "R2 n d 1k";
    let decks = [
        (
            "ideal diodes and switches",
            stage(
                "D1 g d DX\nD2 s d DY\nS1 d s g 0 SX\nS2 d 0 s 0 SY\nV18 s h 0\nR18 h 0 1k\nW1 g s V18 WX\nR2 p d 2k",
                ".model DX D(Ron=2 Roff=1Meg Vfwd=0.5 Epsilon=0.1 Ilimit=20m)\n\
                 .model DY D(Ron=5 Vfwd=0.3 Vrev=3 Rrev=2)\n\
                 .model SX SW(Ron=50 Roff=100k Vt=1 Vh=-0.5)\n\
                 .model SY SW(Ron=300 Roff=100k Vt=0.8)\n\
                 .model WX CSW(Ron=500 Roff=100k It=1m Ih=-0.5m)",
                "0.3 2",
            ),
        ),
        (
            "OTA",
            stage(
                "A1 0 g 0 0 0 0 d 0 OTA G=2m Iout=3m Cout=100p Rout=2k Vhigh=4 Vlow=-4\n\
                 A2 g 0 d d d d s d OTA G=1m Linear Rout=5k Cout=20p Vhigh=1e308 Vlow=-1e308\nR2 p d 2k",
                "",
                "0.3 2",
            ),
        ),
        (
            "LAPLACE and memory",
            stage(
                "E1 d 0 LAPLACE {V(g)}={1/(1+s*100n)}\nR2 d s 1k\nG1 g s LAPLACE {V(g,s)}={1m/(1+s*50n)}\n\
                 B1 g s I=1n*ddt(V(g))*(1+0.2*V(s))\nB3 p s I=1m*delay(V(g),70n)\n\
                 B4 g d I=1m*V(s)*sin(2*pi*1Meg*time+0.3)\nB5 h 0 V=idt(1Meg*(V(g)-V(h)))\nR5 h s 2k",
                "",
                "0.3 2",
            ),
        ),
        (
            "sources that end",
            stage(
                "D1 g s DX\nV8 d 0 PWL(0 0 1u 5)\nR2 d s 1k\nI8 p s PULSE(1m 0 0 1n 1n 1u)\n\
                 I9 0 g SINE(1m 1m 3Meg 0 0 0 1.25)\nL8 d g 1u Rser=100 IC=1\nC8 s 0 1n IC=3",
                ".model DX D(IS=1e-14 N=1.05 RS=5 CJO=10p TT=2n)",
                "0.3 2",
            ),
        ),
        (
            "parasitics",
            stage(
                "D1 g d DX\nC1 d s 1n Rser=2\nC2 d 0 200p Rser=1 Lser=5n\nL1 d e 1u Rser=1 Rpar=2k Cpar=3p\n\
                 C4 e s 300p Rser=3 Lser=2n Rpar=5k Cpar=20p\nC5 e 0 100p Rpar=1k Cpar=10p\n\
                 C6 g e 50p Rser=20 Rpar=30k IC=2",
                ".model DX D(IS=1e-14 N=1.05 RS=5 CJO=10p TT=2n)",
                "0.3 2",
            ),
        ),
        (
            "D",
            stage(
                "D1 g s DX\nR2 g d 1k\nD2 0 d DX",
                ".model DX D(IS=1e-14 N=1.05 RS=5 CJO=10p TT=2n BV=20)",
                "0.3 2",
            ),
        ),
        (
            "NPN",
            stage(
                &format!("Q1 d g s sub QX\nR4 sub n 10k\n{high}"),
                &format!(".model QX NPN({bjt})"),
                "1.2 0.4",
            ),
        ),
        (
            "NPN, 3 nodes",
            stage(
                &format!("Q1 d g s QX\n{high}"),
                &format!(".model QX NPN({bjt})"),
                "1.2 0.9",
            ),
        ),
        (
            "PNP",
            stage(
                &format!("Q1 d g s QX\n{low}"),
                &format!(".model QX PNP({bjt})"),
                "-1.2 0.4",
            ),
        ),
        (
            "NJF",
            stage(
                &format!("J1 d g s JX\n{high}"),
                ".model JX NJF(VTO=-2 BETA=2m LAMBDA=0.01 RD=20 RS=10 CGS=3p CGD=2p IS=1e-14)",
                "0 1.5",
            ),
        ),
        (
            "PJF",
            stage(
                &format!("J1 d g s JX\n{low}"),
                ".model JX PJF(VTO=-2 BETA=2m LAMBDA=0.01 RD=20 RS=10 CGS=3p CGD=2p IS=1e-14)",
                "0 1.5",
            ),
        ),
        (
            "NMOS 1",
            stage(
                &format!("M1 d g s b MX W=100u L=1u\nR4 b 0 1k\n{high}"),
                &format!(".model MX NMOS(LEVEL=1 {mos})"),
                "2 1.5",
            ),
        ),
        (
            "PMOS 1",
            stage(
                &format!("M1 d g s b MX W=100u L=1u\nR4 b 0 1k\n{low}"),
                &format!(".model MX PMOS(LEVEL=1 {})", mos.replace("VTO=1", "VTO=-1")),
                "-2 1.5",
            ),
        ),
        (
            "NMOS 2",
            stage(
                &format!("M1 d g s b MX W=100u L=1u\nR4 b 0 1k\n{high}"),
                &format!(".model MX NMOS(LEVEL=2 {mos})"),
                "2 1.5",
            ),
        ),
        (
            "BSIM3",
            stage(
                &format!(
                    "M1 d g s b MX W=20u L=1u AD=20p AS=20p PD=20u PS=20u NRD=1 NRS=1\nR4 b 0 1k\n{high}"
                ),
                ".model MX NMOS(LEVEL=8 VERSION=3.3.0 RSH=20 VTH0=0.7 TOX=15n)",
                "2 1.5",
            ),
        ),
        (
            "BSIM4",
            stage(
                &format!(
                    "M1 d g s b MX W=20u L=1u AD=20p AS=20p PD=20u PS=20u NRD=1 NRS=1\nR4 b 0 1k\n{high}"
                ),
                ".model MX NMOS(LEVEL=14 RSH=20 VTH0=0.5)",
                "1 0.8",
            ),
        ),
        (
            "VDMOS",
            stage(
                &format!("M1 d g s MX\n{high}"),
                ".model MX VDMOS(VTO=2 KP=5 RD=20m RS=10m RG=3 RB=20m CGDMAX=0.3n CGDMIN=0.05n CGS=0.4n CJO=0.2n IS=1e-12 LAMBDA=0.01 RDS=1Meg)",
                "2.5 1.5",
            ),
        ),
        (
            "VDMOS P",
            stage(
                &format!("M1 d g s MX\n{low}"),
                ".model MX VDMOS(PCHAN VTO=-2 KP=5 RD=20m RS=10m RG=3 RB=20m CGDMAX=0.3n CGDMIN=0.05n CGS=0.4n CJO=0.2n IS=1e-12)",
                "-2.5 1.5",
            ),
        ),
    ];
    let mut bad = Vec::new();
    for (what, body) in &decks {
        for card in [".hb 1Meg order=15", ".hb 1Meg 1.1Meg order=4,2"] {
            // the second tone in series with R2's supply, so it is in every current
            let two = card.contains("1.1Meg");
            let bias = if two {
                "VP p p2 12\nVN n p2 -12\nV5 p2 0 SINE(0 0.5 1.1Meg)\n"
            } else {
                bias
            };
            let text = format!("* t\n{bias}{body}\n{card}\n.end\n");
            let w = match try_text(&text, ExecTier::Check) {
                Ok((w, _)) => w,
                Err(e) => {
                    bad.push(format!("{what}: {e}"));
                    continue;
                }
            };
            // what flows into the elements at each node
            let mut nodes: std::collections::BTreeMap<&str, Vec<(String, f64)>> =
                Default::default();
            for l in bias.lines().chain(body.lines()) {
                let t: Vec<&str> = l.split_whitespace().collect();
                let n = t[0];
                let mut to = |node, c: String, s| nodes.entry(node).or_default().push((c, s));
                let pins: &[&str] = match n.as_bytes()[0] {
                    b'.' => continue,
                    b'Q' if t.len() == 6 => &["Ic", "Ib", "Ie", "Is"],
                    b'Q' => &["Ic", "Ib", "Ie"],
                    b'M' if t.len() == 5 => &["Id", "Ig", "Is"],
                    b'M' => &["Id", "Ig", "Is", "Ib"],
                    b'J' => &["Id", "Ig", "Is"],
                    // (LTspice's sign: from the second node to the first)
                    b'S' => {
                        to(t[1], format!("I({n})"), -1.0);
                        to(t[2], format!("I({n})"), 1.0);
                        continue;
                    }
                    b'A' => {
                        to(t[7], format!("I7({n})"), 1.0);
                        to(t[8], format!("I8({n})"), 1.0);
                        continue;
                    }
                    _ => {
                        to(t[1], format!("I({n})"), 1.0);
                        to(t[2], format!("I({n})"), -1.0);
                        continue;
                    }
                };
                for (p, node) in pins.iter().zip(&t[1..]) {
                    to(node, format!("{p}({n})"), 1.0);
                }
            }
            for (node, cols) in nodes.iter().filter(|n| *n.0 != "0") {
                let line = |c: &str, r: usize| {
                    let k = col(&w, c);
                    (w.data[k][2 * r], w.data[k][2 * r + 1])
                };
                let (mut most, mut top) = ((0.0, 0.0), 0.0);
                for r in 0..w.scale.len() {
                    let mut sum = (0.0, 0.0);
                    for (c, s) in cols {
                        let z = line(c, r);
                        sum = (sum.0 + s * z.0, sum.1 + s * z.1);
                        top = fs_spec::fmax(top, fs_libm::hypot(z.0, z.1));
                    }
                    let d = fs_libm::hypot(sum.0, sum.1);
                    // (a NaN column does not pass)
                    if d.is_nan() || d > most.0 {
                        most = (d, w.scale[r]);
                    }
                }
                let good = most.0 <= 2e-6 * top;
                if !good {
                    bad.push(format!(
                        "{what}, {card}: node {node} at {:e} Hz: {:.2e} of {top:.2e} A",
                        most.1, most.0
                    ));
                }
            }
            // the same devices and a few linear parts and sources in a subcircuit: the current
            // of each port is that of the resistor before it
            let outer = |l: &&str| {
                ["V1 ", "R1 ", "C9 ", "R3 ", "C3 ", ".model"]
                    .iter()
                    .any(|w| l.starts_with(w))
            };
            let some = |keep: bool| {
                (body.lines().filter(|l| outer(l) == keep))
                    .map(|l| format!("{l}\n"))
                    .collect::<String>()
            };
            let text = format!(
                "* t\n{bias}{}RA g g1 10\nRB s s1 1\nRC p p1 1\nRD n n1 1\nX1 g1 s1 p1 n1 su\n\
                 .subckt su g s p n\n{}C7 g s 5p\nL7 g y 1u\nR7 y n 5k\nI7 s p SINE(1m 1m 1Meg)\n\
                 V7 p z PULSE(0 1 0 0.2u 0.2u 0.3u 1u)\nR8 z 0 1k\nT7 g 0 t 0 Z0=50 Td=20n\n\
                 R9 t 0 1k\nE7 u 0 g s 2\nR6 u p 2k\n.ends\n{card}\n.end\n",
                some(true),
                some(false)
            );
            let w = match try_text(&text, ExecTier::Check) {
                Ok((w, _)) => w,
                Err(e) => {
                    bad.push(format!("{what} in a subcircuit: {e}"));
                    continue;
                }
            };
            for (port, r) in [("G", "RA"), ("S", "RB"), ("P", "RC"), ("N", "RD")] {
                let (a, b) = (
                    &w.data[col(&w, &format!("Ix(1:{port})"))],
                    &w.data[col(&w, &format!("I({r})"))],
                );
                let top = b.iter().fold(0.0f64, |m, v| fs_spec::fmax(m, v.abs()));
                let most = (a.iter().zip(b)).fold(0.0f64, |m, (a, b)| {
                    let d = (a - b).abs();
                    if d.is_nan() || d > m { d } else { m }
                });
                let good = most <= 2e-6 * top;
                if !good {
                    bad.push(format!(
                        "{what}, {card}: port {port}: {most:.2e} of {top:.2e} A"
                    ));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The line nearest to `f`, whatever else is near.
fn exactly(w: &Waveforms, name: &str, f: f64) -> C {
    let away = |r: &usize| (w.scale[*r] - f).abs();
    let r = (0..w.scale.len()).min_by(|a, b| away(a).total_cmp(&away(b)));
    let r = r.filter(|r| away(r) <= 1e-15 * w.scale[w.scale.len() - 1] + 1e-13 * f);
    let r = r.unwrap_or_else(|| panic!("{f} in {:?}", w.scale));
    let k = col(w, name);
    (w.data[k][2 * r], w.data[k][2 * r + 1])
}

/// Two frequencies are one line exactly if they are the same, however near they are.
#[test]
fn close_tones_are_two_lines() {
    // half a hertz apart: each source has its own line, the power of the sum beats
    let (w, _) = run(
        "* t\nV1 out mid SINE(0 1 1G)\nV2 0 mid SINE(0 1 1000000000.5)\n\
         R1 out 0 1\n.hb 1G 1000000000.5 order=2\n.end\n",
    );
    close(exactly(&w, "V(out)", 1e9), (0.0, -1.0), 1e-9, "first");
    close(exactly(&w, "V(out)", 1e9 + 0.5), (0.0, 1.0), 1e-9, "second");
    // sines (0, 1, f) and a product per deck, a line of it by hand
    let product = |tones: &str, a: &str, b: &str, law: &str| {
        let (w, _) = run(&format!(
            "* t\nV1 a 0 SINE(0 1 {a})\nV2 b 0 SINE(0 1 {b})\nB1 o 0 V={law}\nR1 o 0 1k\n\
             .hb {tones}\n.end\n"
        ));
        w
    };
    // 5 Hz between them at 10 GHz: sin sin = (cos of the difference - cos of the sum) / 2
    let two = "10G 10000000005 order=2 maxorder=2";
    let w = product(two, "10G", "10000000005", "V(a)*V(b)");
    close(exactly(&w, "V(o)", 5.0), (0.5, 0.0), 1e-9, "beat");
    close(exactly(&w, "V(o)", 0.0), (0.0, 0.0), 1e-9, "no mean");
    close(exactly(&w, "V(o)", 2e10 + 5.0), (-0.5, 0.0), 1e-9, "sum");
    // cos a sin^2 b with a - 2 b = -6 Hz
    let two = "10G 5000000003 order=2 maxorder=3";
    let w = product(two, "10G 0 0 90", "5000000003", "V(a)*V(b)*V(b)");
    close(exactly(&w, "V(o)", 6.0), (-0.25, 0.0), 1e-9, "slow beat");
    close(exactly(&w, "V(o)", 0.0), (0.0, 0.0), 1e-9, "no mean");
    // twice the frequency but for 1e-9 of it: 2 mHz
    let two = "1Meg 2000000.002 order=2 maxorder=3";
    let w = product(two, "1Meg", "2000000.002 0 0 90", "V(a)*V(a)*V(b)");
    close(exactly(&w, "V(o)", 0.0), (0.0, 0.0), 1e-9, "no mean");
    let beat = w.scale[1];
    assert!((beat - 2e-3).abs() < 1e-8, "{beat}");
    close(exactly(&w, "V(o)", beat), (-0.25, 0.0), 1e-9, "beat");
    // and exactly twice, also with tones that have no exact binary number
    for (a, b) in [("1Meg", "2Meg"), ("0.1", "0.2")] {
        let two = format!("{a} {b} order=2 maxorder=3");
        let w = product(&two, a, &format!("{b} 0 0 90"), "V(a)*V(a)*V(b)");
        close(exactly(&w, "V(o)", 0.0), (-0.25, 0.0), 1e-9, "mean");
    }
    let w = product("0.1 0.3 order=3", "0.1", "0.3", "V(a)**3*V(b)");
    close(
        exactly(&w, "V(o)", 0.0),
        (-0.125, 0.0),
        1e-9,
        "mean of 0.1 and 0.3",
    );
}

/// Products of any order that fall on a line of the set are in it.
#[test]
fn every_product_on_a_line_counts() {
    // sin^2 a cos 2a = cos 2a / 2 - 1/4 - cos 4a / 4, products of third order all of them
    let (w, _) = run("* t\nV1 a 0 SINE(0 1 1k)\nV2 b 0 SINE(0 1 2k 0 0 90)\n\
         B1 o 0 V=V(a)*V(a)*V(b)\nR1 o 0 1k\n.hb 1k 2k order=2\n.end\n");
    for (f, v) in [(0.0, -0.25), (2e3, 0.5), (4e3, -0.25)] {
        close(exactly(&w, "V(o)", f), (v, 0.0), 1e-9, "third order");
    }
    // a pair and a third tone: sin^2 a cos 2a sin c on the line of c, fourth order
    let (w, _) = run("* t\nV1 a 0 SINE(0 1 1Meg)\nV2 b 0 SINE(0 1 2Meg 0 0 90)\n\
         V3 c 0 SINE(0 1 1234567)\nB1 o 0 V=V(a)*V(a)*V(b)*V(c)\nR1 o 0 1k\n\
         .hb 1Meg 2Meg 1234567 order=3 maxorder=3\n.end\n");
    close(
        exactly(&w, "V(o)", 1234567.0),
        (0.0, 0.25),
        1e-9,
        "three tones",
    );
    // the seventeenth harmonic of a triangle is the other tone: -4 / (pi 17)^2
    let (w, _) = run("* t\nV1 o 0 PULSE(0 1 0 500u 500u 0 1m)\nR1 o 0 1k\n\
         .hb 1k 17k order=15,1\n.end\n");
    let h = |n: f64| -4.0 / (std::f64::consts::PI * n * std::f64::consts::PI * n);
    close(exactly(&w, "V(o)", 17e3), (h(17.0), 0.0), 1e-9, "17th");
    close(exactly(&w, "V(o)", 15e3), (h(15.0), 0.0), 1e-9, "15th");
    // FM: 10k - 18 x 1k = -8 kHz is a line of the set under another index
    let fm = |hb: &str| {
        run(&format!(
            "* t\nV1 o 0 SFFM(0 1 10k 20 1k)\nR1 o 0 1k\n.hb {hb}\n.end\n"
        ))
        .0
    };
    let (one, two) = (fm("1k order=40"), fm("1k 10k order=7,7"));
    let v = exactly(&two, "V(o)", 8e3);
    close(v, exactly(&one, "V(o)", 8e3), 1e-9, "FM");
    assert!((v.1.abs() - 0.411).abs() < 1e-3, "{v:?}");
}

/// Tones with a common period are the one waveform of that period.
#[test]
fn tones_with_a_common_period_are_one_waveform() {
    // a clamp with memory; the same lines and samples either way
    let clamp = |hb: &str| {
        run(&format!(
            "* t\nV1 l 0 SINE(0.4 0.5 1k)\nV2 k l SINE(0 0.3 2k 0 0 40)\nR1 k a 1k\n\
             D1 a b DX\nR3 b 0 2k\nC3 b 0 50n\n.model DX D(IS=1e-12)\n.hb {hb}\n.end\n"
        ))
        .0
    };
    let (one, two) = (clamp("1k order=7"), clamp("1k 2k order=3 maxorder=4"));
    assert_eq!(one.scale, two.scale);
    for &f in &one.scale {
        for n in ["V(a)", "V(b)", "I(D1)"] {
            let (a, b) = (exactly(&one, n, f), exactly(&two, n, f));
            close(a, b, 1e-6 * if n == "I(D1)" { 1e-3 } else { 1.0 }, n);
        }
    }
    // 10 and 11 MHz: harmonics of 1 MHz up to the 63rd, on the same 512 samples; not every one of
    // them is a line, those that are have the values of all
    let driven = |hb: &str| {
        run(&format!(
            "* t\nV1 a m SINE(0.3 0.05 10Meg)\nV2 m 0 SINE(0 0.04 11Meg)\nD1 a 0 DX\n\
             .model DX D(IS=1e-12)\n.hb {hb}\n.end\n"
        ))
        .0
    };
    let (one, two) = (
        driven("1Meg order=63"),
        driven("10Meg 11Meg order=3 maxorder=6"),
    );
    assert!(two.scale.len() < one.scale.len());
    let top = at(&one, "I(D1)", 10e6);
    for &f in &two.scale {
        let (a, b) = (exactly(&one, "I(D1)", f), exactly(&two, "I(D1)", f));
        close(a, b, 1e-9 * fs_libm::hypot(top.0, top.1), "10 and 11 MHz");
    }
    // the largest of three sines: 7 x 700 - 3 x 1k is 1900 Hz as well as 2 x 1.3k - 700
    let (w, _) = run("* t\nV1 a 0 SINE(0.3 1.2 1k)\nV2 b 0 SINE(1.5 0.7 700)\n\
         V3 c 0 SINE(0 0.8 1.3k)\nR3 c 0 1k\nR1 a 0 1k\nB1 o 0 V=max(V(a),V(b))\nR2 o 0 1k\n\
         .hb 700 1k 1.3k order=5,5,5\n.end\n");
    let (one, _) = run("* t\nV1 a 0 SINE(0.3 1.2 1k)\nV2 b 0 SINE(1.5 0.7 700)\n\
         R1 a 0 1k\nB1 o 0 V=max(V(a),V(b))\nR2 o 0 1k\n.hb 100 order=208\n.end\n");
    let (a, b) = (exactly(&w, "V(o)", 1900.0), exactly(&one, "V(o)", 1900.0));
    close(a, b, 1e-4, "largest");
    assert!((fs_libm::hypot(b.0, b.1) - 5.9e-3).abs() < 1e-4, "{b:?}");
}

/// The harmonics of a source are on every line with their frequency, whatever the orders are:
/// a triangle of 1 kHz has `-4 / (13 pi)^2` at 13 kHz, and 1 MHz is its 1000th harmonic.
#[test]
fn harmonics_reach_the_lines_of_other_tones() {
    let pi = std::f64::consts::PI;
    for order in ["1,1 maxorder=1", "2,1 maxorder=1", "1,1", "5,2"] {
        for (tone, m) in [("13k", 13.0), ("65k", 65.0), ("999k", 999.0)] {
            let (w, _) = run(&format!(
                "* t\nV1 o 0 PULSE(0 1 0 500u 500u 0 1m)\nRo o 0 1k\n.hb 1k {tone} order={order}\n\
                 .end\n"
            ));
            let want = -4.0 / (m * pi * m * pi);
            close(
                at(&w, "V(o)", 1e3 * m),
                (want, 0.0),
                1e-9 * want.abs(),
                order,
            );
        }
    }
}

/// Half a hertz beside 4 THz is another tone (1e-13 of it), some rounding steps are none.
#[test]
fn tones_some_rounding_steps_apart_are_one() {
    let (w, _) = run(
        "* t\nV1 out m SINE(0 1 4000000000000)\nV2 0 m SINE(0 1 4000000000000.5)\nR1 out 0 1\n\
         .hb 4000000000000 4000000000000.5 order=1,1 maxorder=2\n.end\n",
    );
    close(exactly(&w, "V(out)", 4e12), (0.0, -1.0), 1e-9, "first");
    close(
        exactly(&w, "V(out)", 4e12 + 0.5),
        (0.0, 1.0),
        1e-9,
        "second",
    );
    let (w, _) = run("* t\nV1 a 0 SINE(0 1 1Meg)\nR1 a 0 1k\n.param third=1/3u\n\
         .hb 1Meg {third} order=3\n.end\n");
    assert_eq!(
        w.scale.iter().filter(|f| (**f - 1e6).abs() < 1.0).count(),
        1
    );
}

/// One row per frequency also with a tone 80,000 times another one; a common period that needs too
/// many samples is refused, never forgotten.
#[test]
fn tones_far_apart_keep_their_common_period() {
    let deck = |card: &str| {
        format!("* t\nV1 a 0 SINE(0 1 2k)\nR1 a 0 1k\n.options fs_hbstable=0\n.hb {card}\n.end\n")
    };
    let (w, _) = run(&deck(
        "1k 2k 400k 80Meg order=2,25,25,1 maxorder=1 oversample=1",
    ));
    let mut f = w.scale.clone();
    f.sort_by(f64::total_cmp);
    assert!(f.windows(2).all(|f| f[1] - f[0] > 1.0), "{f:?}");
    close(exactly(&w, "V(a)", 2e3), (0.0, -1.0), 1e-9, "2 kHz");
    let e = try_text(
        &deck("1k 60k 3.6Meg 216Meg order=8,8,8,3 maxorder=1 oversample=1"),
        ExecTier::Check,
    )
    .unwrap_err();
    assert!(
        e.contains("fs:hb:size") && e.contains("common period"),
        "{e}"
    );
}

/// A card whose samples have no room for one more line is checked on more samples: 28 MHz of the
/// power of four falls on 4 MHz here, which is said; the product of the second deck is right.
#[test]
fn a_check_without_room_makes_room() {
    let (_, st) = run(
        "* t\nV1 a 0 SINE(0 1 4Meg)\nR0 a 0 1k\nV2 b 0 SINE(0 1 7Meg)\nB1 out 0 I=(V(b)+2)**4\n\
         R1 out 0 1\n.hb 4Meg 7Meg order=1,1 oversample=1\n.end\n",
    );
    let few = |n: &String| n.starts_with("WARNING: .hb: too few");
    assert!(st.notes.iter().any(few), "{:?}", st.notes);
    let (w, st) = run(
        "* t\nV1 a 0 SINE(0 1 2Meg)\nV2 b 0 SINE(0 1 3Meg)\nB1 o 0 V=V(a)*V(b)\nRo o 0 1k\n\
         .hb 2Meg 3Meg order=2,2 maxorder=2 oversample=1\n.end\n",
    );
    close(at(&w, "V(o)", 1e6), (0.5, 0.0), 1e-9, "1 MHz");
    close(at(&w, "V(o)", 5e6), (-0.5, 0.0), 1e-9, "5 MHz");
    assert!(
        !st.notes.iter().any(|n| n.starts_with("WARNING")),
        "{:?}",
        st.notes
    );
}

/// Half a hertz beside 4 THz stays half a hertz with a redundant tone at twice the first; the
/// product of the two sines is `cos` of the difference less `cos` of the sum, 0 V at DC.
#[test]
fn a_redundant_tone_joins_nothing_else() {
    let (w, _) = run(
        "* t\nV1 a 0 SINE(0 1 4000000000000)\nV2 b 0 SINE(0 1 4000000000000.5)\n\
         B1 out 0 V=V(a)*V(b)\nR1 out 0 1k\n\
         .hb 4000000000000 8000000000000 4000000000000.5 order=2\n.end\n",
    );
    close(exactly(&w, "V(out)", 0.0), (0.0, 0.0), 1e-12, "mean");
    close(exactly(&w, "V(out)", 0.5), (0.5, 0.0), 1e-9, "beat");
    close(exactly(&w, "V(out)", 8e12 + 0.5), (-0.5, 0.0), 1e-9, "sum");
}

/// `J_n(x)`.
fn bessel_j(n: i32, x: f64) -> f64 {
    let m = 400;
    (0..m)
        .map(|k| {
            let a = 2.0 * std::f64::consts::PI * f64::from(k) / f64::from(m);
            fs_libm::cos(f64::from(n) * a - x * fs_libm::sin(a))
        })
        .sum::<f64>()
        / f64::from(m)
}

/// Sideband 70 of an FM source is 40 mHz beside another tone and not on it. Tones
/// some rounding steps beside twice and four times the first: the sidebands at 4 MHz are there,
/// whether the tones are one with them or not. What cannot be told is refused by name.
#[test]
fn sidebands_are_on_the_lines_they_belong_to() {
    let (w, _) = run("* t\nV1 a 0 SFFM(0 1 100G 70 1)\nR1 a 0 1k\n\
         .hb 100G 100000000001 100000000070.04 order=1,1,1 maxorder=2\n.end\n");
    close(
        exactly(&w, "V(a)", 100_000_000_070.04),
        (0.0, 0.0),
        1e-12,
        "a tone of its own",
    );
    close(
        exactly(&w, "V(a)", 1e11),
        (0.0, -bessel_j(0, 70.0)),
        1e-9,
        "carrier",
    );
    let deck = |b: &str, c: &str| {
        format!(
            "* t\nV1 a 0 SFFM(0 1 1000000 0.75 1000000)\nR1 a 0 1k\n\
             .hb 1000000 {b} {c} order=15,1,1 maxorder=1\n.end\n"
        )
    };
    // carrier + 3, and carrier - 5 = -4 MHz
    let want = -(bessel_j(3, 0.75) + bessel_j(5, 0.75));
    for (b, c) in [
        ("2000000.00000001", "4000000.00000002"),
        ("2000000.0000000002", "4000000.0000000005"),
        ("2Meg", "4Meg"),
    ] {
        let (w, _) = run(&deck(b, c));
        close(exactly(&w, "V(a)", 4e6), (0.0, want), 1e-12, b);
    }
    let e = try_text(&deck("2000000.00000003", "4Meg"), ExecTier::Check).unwrap_err();
    assert!(
        e.contains("fs:hb:tones")
            && e.contains(": 2 * 2000000.00000003")
            && e.contains(" - 1 * 4000000 Hz"),
        "{e}"
    );
}

/// Two tones that are one within their rounding, beside a tone far below that rounding: the
/// sources cancel, wherever the small tone stands on the card.
#[test]
fn the_place_of_a_tone_on_the_card_does_not_matter() {
    for card in [
        "3e9 3000000000.0000005 1e-9",
        "1e-9 3e9 3000000000.0000005",
        "3000000000.0000005 1e-9 3e9",
    ] {
        let (w, _) = run(&format!(
            "* t\nV1 a 0 SINE(0 1 3e9)\nV2 a out SINE(0 1 3000000000.0000005)\nR1 out 0 1\n\
             .hb {card} order=1 maxorder=1\n.end\n"
        ));
        let v = &w.data[col(&w, "V(out)")];
        assert!(v.iter().all(|v| v.abs() < 1e-9), "{card}: {v:?}");
    }
}

/// A product of four tones at 0 Hz, 3 * 4 THz + 1.001 Hz - 12000000000001 Hz - 1 mHz: the last
/// two parts are below the rounding step of the plain sum.
#[test]
fn small_tones_beside_large_ones_make_their_product_at_0_hz() {
    let t = [
        ("a", "4e12"),
        ("b", "1.001"),
        ("c", "12000000000001"),
        ("d", "1e-3"),
    ];
    let orders = [[0, 1, 2, 3], [3, 1, 2, 0], [2, 3, 0, 1], [1, 0, 3, 2]];
    let cards = orders.map(|o| (o, "order=3 maxorder=6"));
    for (order, more) in
        (cards.into_iter()).chain([(orders[0], "order=3,1,1,4 maxorder=6 oversample=2")])
    {
        let card: Vec<&str> = order.iter().map(|&i: &usize| t[i].1).collect();
        let sources: String = (t.iter())
            .map(|(n, f)| format!("V{n} {n} 0 TONE({f} v=1)\nR{n} {n} 0 1k\n"))
            .collect();
        let (h, _) = run(&format!(
            "* t\n{sources}B1 out 0 V=V(a)**3*V(b)*V(c)*V(d)\nR5 out 0 1k\n\
             .hb {} {more}\n.end\n",
            card.join(" ")
        ));
        let v = at(&h, "V(out)", 0.0);
        assert!((v.0.abs() - 0.03125).abs() < 1e-9, "{card:?} {more}: {v:?}");
    }
}

/// `x**y` keeps the sign of a negative `x` only with a number as `y`; with `temp` it is 0 for
/// `x < 0`, whatever the temperature is, also where an arm chosen by `temp` is a number.
#[test]
fn an_exponent_that_is_no_number_is_decided_as_it_runs() {
    let (h, _) = run(
        "* t\n.temp 2\nV1 a 0 SINE(0 1 1k)\nB1 out 0 V=if((-2)**temp>1,3+V(a),7+V(a))\n\
         B2 check 0 V=(-2)**temp\nB3 two 0 V=if((-2)**2>1,3+V(a),7+V(a))\n\
         B4 half 0 V=V(a)**if(temp>0,2,3)\nR1 out 0 1k\nR2 check 0 1k\nR3 two 0 1k\n\
         R4 half 0 1k\n.hb 1k order=31\n.end\n",
    );
    for (name, want, tol) in [
        ("V(check)", 0.0, 1e-9),
        ("V(out)", 7.0, 1e-9),
        ("V(two)", 3.0, 1e-9),
        ("V(half)", 0.25, 1e-3),
    ] {
        close(at(&h, name, 0.0), (want, 0.0), tol, name);
    }
}

/// The arm that `temp` picks as the exponent does not make another power of it: 0 below 0.
#[test]
fn an_arm_as_the_exponent_keeps_the_power_of_the_run() {
    let (h, _) = run(
        "* t\nV1 in 0 SINE(0 1 1Meg)\nB1 p 0 V=if((-2)**(temp-25)>0,1,2)\n\
         B2 q 0 V=(V(in)-0.5)**if(temp>0,2,3)\nR1 in 0 1k\nR2 p 0 1k\nR3 q 0 1k\n\
         .hb 1Meg order=31\n.end\n",
    );
    close(at(&h, "V(p)", 0.0), (2.0, 0.0), 1e-9, "p");
    // the mean of (sin - 1/2)^2 where that is above 0
    let want = 0.25 - 0.375 * 3f64.sqrt() / std::f64::consts::PI;
    close(at(&h, "V(q)", 0.0), (want, 0.0), 1e-4, "q");
}

/// A source and the card see the same number of a computed frequency, all its digits. (The
/// source had 15 of them, 1000000000.00012, and was on no line.)
#[test]
fn a_computed_tone_is_the_same_on_the_card_and_in_the_source() {
    let deck = |f: &str| {
        format!(
            "* t\n.param f={f}\nV1 a 0 SINE(0 1 1e9)\nV2 a out SINE(0 1 {{f}})\nR1 out 0 1\n\
             .hb 1e9 {{f}} order=1 maxorder=1\n.end\n"
        )
    };
    let (w, _) = run(&deck("{1e9+123.456789u}"));
    let v = &w.data[col(&w, "V(out)")];
    let power: f64 = v.iter().map(|v| 0.5 * v * v).sum();
    assert!((power - 1.0).abs() < 1e-9, "{:?} {v:?}", w.scale);
    // within the rounding of a printed number: one tone
    let (w, _) = run(&deck("{1e9+4u}"));
    let v = &w.data[col(&w, "V(out)")];
    assert!(v.iter().all(|v| v.abs() < 1e-9), "{:?} {v:?}", w.scale);
}

/// AM sidebands closer to the carrier than a rounding step of it are lines of their own; with
/// `fam=` not on the card they are refused, not put on the carrier.
#[test]
fn sidebands_below_a_rounding_step_of_the_carrier() {
    let deck = |card: &str| {
        format!("* t\nV1 n 0 TONE(4e12 v=1 am=1 fam=1e-4)\nR1 n 0 1\n.hb {card}\n.end\n")
    };
    let (w, _) = run(&deck("4e12 1e-4 order=2 maxorder=2"));
    let v = &w.data[col(&w, "V(n)")];
    let power: f64 = v.iter().map(|v| 0.5 * v * v).sum();
    assert!((power - 0.75).abs() < 1e-9, "{:?} {v:?}", w.scale);
    let e = try_text(&deck("4e12 order=2"), ExecTier::Check).unwrap_err();
    assert!(
        e.contains("sidebands fam= 1e-4 Hz beside 4e12 Hz are none of the .hb frequencies"),
        "{e}"
    );
}
