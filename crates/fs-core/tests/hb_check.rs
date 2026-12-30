//! `.hb`: no number is wrong without a word. Every deck here gave a wrong line once and said nothing;
//! each is held against its closed form, solved sample by sample, or against more harmonics.

use fs_core::{ExecTier, PlanOptions, RunStats, Sim, SimError, plan};
use fs_ir::output::Waveforms;

type C = (f64, f64);

fn try_text(text: &str) -> Result<(Waveforms, RunStats), String> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // (wasm has neither a temporary folder nor process ids)
    let (dir, id) = if cfg!(target_family = "wasm") {
        ("/tmp".into(), 0)
    } else {
        (std::env::temp_dir(), std::process::id())
    };
    let f = dir.join(format!("fs_hbcheck_{id}_{n}.net"));
    std::fs::write(&f, text).unwrap();
    let d = fs_front::load(&f, &fs_front::FrontOptions::default()).expect("deck loads");
    std::fs::remove_file(&f).unwrap();
    assert!(!d.has_errors(), "{}", d.render_diagnostics());
    let c = (d.circuits.into_iter().next())
        .map(std::sync::Arc::unwrap_or_clone)
        .unwrap();
    let p = plan(&c, &PlanOptions::default()).map_err(|d| format!("{d:?}"))?;
    let mut w = Waveforms::default();
    match Sim::new(&p).unwrap().run_hb(ExecTier::Check, &mut w) {
        Ok(st) => Ok((w, st)),
        Err(SimError::OpFailed { reason } | SimError::RunDeclined { reason, .. }) => Err(reason),
        Err(e) => Err(e.to_string()),
    }
}

fn run(text: &str) -> (Waveforms, RunStats) {
    let (w, st) = try_text(text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    println!("{} iterations, {:#?}", st.iterations, st.notes);
    (w, st)
}

fn line(w: &Waveforms, name: &str, f: f64) -> C {
    let k = (w.columns.iter())
        .position(|c| c.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| panic!("{name} in {:?}", w.columns));
    let r = (w.scale.iter()).position(|s| (s - f).abs() <= 1e-6 * f);
    r.map_or((0.0, 0.0), |r| (w.data[k][2 * r], w.data[k][2 * r + 1]))
}

fn away(a: C, b: C) -> f64 {
    fs_libm::hypot(a.0 - b.0, a.1 - b.1)
}

fn warned(st: &RunStats) -> bool {
    st.notes.iter().any(|n| n.starts_with("WARNING: .hb"))
}

/// The mean and the line `n` (peak phasor, cosine) of `y(theta)`.
fn line_of(y: &dyn Fn(f64) -> f64, n: u32) -> C {
    const M: u32 = 1 << 14;
    let (mut re, mut im) = (0.0, 0.0);
    for j in 0..M {
        let a = 2.0 * std::f64::consts::PI * f64::from(j) / f64::from(M);
        let v = y(a) * if n == 0 { 1.0 } else { 2.0 } / f64::from(M);
        re += v * fs_libm::cos(f64::from(n) * a);
        im -= v * fs_libm::sin(f64::from(n) * a);
    }
    (re, im)
}

/// `y` with `y + k y^3 = s`.
fn cubic(k: f64, s: f64) -> f64 {
    let (mut lo, mut hi) = (-s.abs(), s.abs());
    for _ in 0..200 {
        let y = 0.5 * (lo + hi);
        if y + k * y * y * y > s {
            hi = y;
        } else {
            lo = y;
        }
    }
    0.5 * (lo + hi)
}

/// Every line of every column of the deck with its card `few` against the card `many`: 1e-3 of the
/// column's largest line (the mean also of itself), or a WARNING. How far the worst one is off.
fn right_or_warned(deck: &str, few: &str, many: &str) -> (f64, RunStats) {
    let (w, st) = run(&deck.replace("CARD", few));
    let (best, _) = run(&deck.replace("CARD", many));
    let mut worst = (0.0f64, String::new());
    for (k, name) in best.columns.iter().enumerate() {
        let size = |r: usize| fs_libm::hypot(best.data[k][2 * r], best.data[k][2 * r + 1]);
        let top = (1..best.scale.len()).map(size).fold(0.0, fs_spec::fmax);
        for (r, &f) in w.scale.iter().enumerate() {
            let own = (w.data[k][2 * r], w.data[k][2 * r + 1]);
            let of = if f == 0.0 {
                fs_spec::fmax(top, size(0))
            } else {
                top
            };
            let d = away(own, line(&best, name, f));
            if d > 1e-9 * of && d > worst.0 * of && d > 1e-15 {
                worst = (d / of, format!("{name} at {f}"));
            }
        }
    }
    println!("{few}: {worst:?}");
    assert!(
        worst.0 <= 1e-3 || warned(&st),
        "{few}: {worst:?} {:?}",
        st.notes
    );
    (worst.0, st)
}

/// Newton's method ends where every line stands still, not where the sum over a large mean value
/// does: half a microvolt on 1 V and on 100 V.
#[test]
fn a_small_signal_on_a_bias_is_solved() {
    for (bias, r, b, f) in [(1.0, 1.0, 8e14, 1e3), (100.0, 1e3, 1e12, 1e6)] {
        let (w, st) = run(&format!(
            "* t\nV1 in 0 SINE({bias} 0.5u {f:e})\nR1 in out {r}\n\
             B1 out 0 I={b:e}*(V(out)-{bias})**3\n.nodeset V(out)={bias}\n.hb {f:e} order=127\n.end\n"
        ));
        let y = |a: f64| 1e-6 * cubic(b * r * 1e-12, 0.5 * fs_libm::sin(a));
        for n in [1, 3, 5] {
            let (a, want) = (line(&w, "V(out)", f64::from(n) * f), line_of(&y, n));
            assert!(
                away(a, want) < 1e-3 * 0.1e-6,
                "{bias} V, {n}: {a:?} {want:?}"
            );
            let (a, b) = (
                line(&w, "I(R1)", f64::from(n) * f),
                line(&w, "I(B1)", f64::from(n) * f),
            );
            assert!(away(a, b) < 1e-3 * 0.4e-6 / r, "{bias} V, {n}: {a:?} {b:?}");
        }
        assert!(!warned(&st), "{:?}", st.notes);
        // with one harmonic it cannot be right, and says so
        let (_, st) = run(&format!(
            "* t\nV1 in 0 SINE({bias} 0.5u {f:e})\nR1 in out {r}\n\
             B1 out 0 I={b:e}*(V(out)-{bias})**3\n.nodeset V(out)={bias}\n\
             .hb {f:e} order=1 oversample=2\n.end\n"
        ));
        assert!(warned(&st), "{:?}", st.notes);
    }
}

/// Currents are results: a load across an ideal source changes no voltage.
#[test]
fn currents_are_checked() {
    let bessel = "* t\nV1 a 0 SINE(0 1 1k)\nB1 a 0 I=exp(100*(V(a)-1))\nCARD\n.end\n";
    let (off, st) = right_or_warned(bessel, ".hb 1k order=1", ".hb 1k order=63");
    assert!(
        off > 0.1 && st.notes.iter().any(|n| n.contains("I(")),
        "{:?}",
        st.notes
    );
    let y = |a: f64| fs_libm::exp(100.0 * (fs_libm::sin(a) - 1.0));
    let (w, st) = run(&bessel.replace("CARD", ".hb 1k order=63"));
    assert!(away(line(&w, "I(B1)", 0.0), line_of(&y, 0)) < 1e-6 && !warned(&st));

    let coil = "* t\nV1 in 0 SINE(0 5.655 1Meg)\nR1 in a 1m\nL1 a 0 Flux=1u*tanh(x)\nCARD\n.end\n";
    right_or_warned(coil, ".hb 1Meg order=1", ".hb 1Meg order=63");
    let diode =
        "* t\nV1 in 0 SINE(0 0.9 1Meg)\nD1 in 0 DMOD\n.model DMOD D(Is=1e-14)\nCARD\n.end\n";
    right_or_warned(diode, ".hb 1Meg order=1", ".hb 1Meg order=63");
    let rectifier = "* t\nV1 in 0 SINE(0 1 1Meg)\nD1 in out D\nR1 out 0 1k\nC1 out 0 1n\n\
                     .model D D\nCARD\n.end\n";
    right_or_warned(rectifier, ".hb 1Meg order=31", ".hb 1Meg order=255");
    let inverter = "* t\nVdd vdd 0 5\nVin in 0 PULSE(0 5 1u 20n 20n 3u 8u)\nM1 out in 0 0 NM L=2u W=20u\n\
                    M2 out in vdd vdd PM L=2u W=40u\nC1 out 0 0.3p\n\
                    .model NM nmos(level=1 vto=0.8 kp=60u lambda=0.03)\n\
                    .model PM pmos(level=1 vto=-0.9 kp=25u lambda=0.05)\nCARD\n.end\n";
    let (off, st) = right_or_warned(inverter, ".hb 125k order=31", ".hb 125k order=1023");
    assert!(off > 0.1 && st.notes.iter().any(|n| n.contains("too few harmonics")));
}

/// A source with a constant value carries its current.
#[test]
fn a_constant_current_is_written() {
    for law in [
        "I=1m",
        "I=if(1>0,1m,0)",
        "I=table(1,0,0,2,2m)",
        "I=1m Rpar=1k",
    ] {
        let (w, _) = run(&format!(
            "* t\nV1 a 0 SINE(2 1 1k)\nB1 a 0 {law}\n.hb 1k\n.end\n"
        ));
        let (i, v) = (line(&w, "I(B1)", 0.0).0, line(&w, "I(V1)", 0.0).0);
        assert!((i + v).abs() < 1e-12, "{law}: {i} {v}");
        assert!(i >= 1e-3 - 1e-12, "{law}: {i}");
    }
}

/// The devices are loaded again with the new lines, as often as they still change: an effect of the
/// second order of a line that is left out.
#[test]
fn an_effect_through_a_missing_line_is_seen() {
    let detector = "* t\nV1 a 0 SINE(0 1 8k)\nB1 x 0 V=V(a)+0.005*(1-2*V(a)*V(a))\n\
                    B2 out 0 V=40000*(V(x)-V(a))*(V(x)-V(a))\nCARD\n.end\n";
    let (w, _) = run(&detector.replace("CARD", ".hb 8k order=7"));
    assert!((line(&w, "V(out)", 0.0).0 - 0.5).abs() < 1e-6);
    right_or_warned(detector, ".hb 1k", ".hb 8k order=7");
    right_or_warned(detector, ".hb 8k order=1", ".hb 8k order=7");
    let port = |order: u32| {
        run(&format!(
            "* t\nV1 a 0 TONE(1Meg v=2) Rser=50\nRa a 0 50\nB1 h 0 V=V(a)*V(a)-0.5\n\
             B2 x 0 V=V(h)*V(h)*V(a)\nRo x b 50\nV2 b 0 TONE(1Meg v=1) Rser=50\n.net V1 V2 hb\n\
             .hb 1Meg order={order}\n.end\n"
        ))
    };
    let (w, _) = port(7);
    assert!(away(line(&w, "S21(v1)", 1e6), (0.0625, 0.0)) < 1e-6);
    let (_, st) = port(1);
    let says = |n: &String| n.starts_with("WARNING: .net hb: too few") && n.contains("S21");
    assert!(st.notes.iter().any(says), "{:?}", st.notes);
}

/// Pulses between the samples of the result.
#[test]
fn other_samples_see_other_pulses() {
    let pulses =
        "* t\nV1 a 0 SINE(0 1 8k 0 0 5.625)\nB1 out 0 V=exp(-2000*V(a)*V(a))\nCARD\n.end\n";
    right_or_warned(pulses, ".hb 1k", ".hb 8k order=127");
    for (volts, phase, card) in [
        (100, 84.375, ".hb 1Meg order=1"),
        (1000, 88.59375, ".hb 1Meg order=15"),
    ] {
        let peak = format!(
            "* t\nV1 in 0 SINE(0 {volts} 1Meg 0 0 {phase})\nD1 in out DMOD\nC1 out 0 1m\n\
             R1 out 0 1Meg\n.model DMOD D(Is=1e-14)\n.save V(out)\nCARD\n.end\n"
        );
        right_or_warned(&peak, card, ".hb 1Meg order=511");
    }
}

/// The set of the check has more lines whatever the card says, and its samples turn an
/// alias on every axis by another angle.
#[test]
fn the_wider_set_is_wider() {
    let mixer = "* t\nV1 lo 0 SINE(0 1 100Meg)\nV2 rf 0 SINE(0 1 110Meg)\nR1 out 0 1\n\
                 B1 out 0 I=-V(lo)*V(rf)+0.5*V(out)*V(lo)\nCARD\n.end\n";
    let (_, st) = right_or_warned(
        mixer,
        ".hb 100Meg 110Meg order=1",
        ".hb 100Meg 110Meg order=9 maxorder=9",
    );
    assert!(warned(&st));
    let square = "* t\nV1 in 0 SINE(0 1 1Meg)\nR1 in out 1\nB1 out 0 I=0.2*V(out)**2\nCARD\n.end\n";
    for order in [1, 3] {
        let few = format!(".hb 1Meg order={order} oversample=1");
        right_or_warned(square, &few, ".hb 1Meg order=31");
    }
    let alias = "* t\nV1 a 0 SINE(0 1 10Meg 0 0 90)\nV2 b 0 SINE(0 1 11Meg 0 0 90)\nR1 out 0 1\n\
                 B1 out 0 I=-(4*V(a)**3-3*V(a))*(4*V(b)**3-3*V(b))\nCARD\n.end\n";
    let (off, st) = right_or_warned(
        alias,
        ".hb 10Meg 11Meg order=1,1 maxorder=2 oversample=1",
        ".hb 10Meg 11Meg order=3,3 maxorder=6",
    );
    assert!(off > 0.1 && warned(&st));
}

/// A mean value that only the helpers of the operating point hold is refused by name; one
/// that a real path holds is not.
#[test]
fn a_mean_without_a_way_out_is_refused() {
    let tank = |more: &str| {
        try_text(&format!(
            "* t\nI1 0 x SINE(1p 1p 1k)\nC1 x 0 1n\n{more}\n.hb 1k\n.end\n"
        ))
    };
    let e = tank("").unwrap_err();
    assert!(e.contains("x has no settled mean value"), "{e}");
    let (w, st) = tank("R1 x 0 1T").unwrap();
    // (the helpers stand beside it: 1n x 1e-12 S and nothing else)
    assert!((line(&w, "V(x)", 0.0).0 - 1.0).abs() < 1e-3 && !warned(&st));
    // a divider of capacitors and a coupling capacitor have no direct current
    let (_, st) = run(
        "* t\nV1 a 0 SINE(5 1 1Meg)\nC1 a b 1n\nC2 b 0 1n\nC3 a c 1u\nR3 c 0 1Meg\nV2 d 0 5\n\
         C4 d e 1u\nR4 e 0 1Meg\n.hb 1Meg order=3\n.end\n",
    );
    assert!(st.notes.is_empty(), "{:?}", st.notes);
}

/// A supply that carries only the few pA of the helpers has a mean value: 0 A. Nothing is said.
#[test]
fn a_supply_without_a_current_is_settled() {
    // a tone behind a capacitor beside a bias, down to a current far below that of the helpers
    for v in ["6e-16", "1e-12", "1e-6", "1e-3", "1"] {
        let (w, st) = run(&format!(
            "* t\nV1 in 0 SINE(0 {v} 100Meg) Rser=50\nC1 in a 1u\nVB b 0 5\nRB b a 50\n\
             B1 out 0 I=0.04*(V(a)-5)+1e-3*(V(a)-5)**2\nR2 out 0 50\n.hb 100Meg order=3\n.end\n"
        ));
        assert!((line(&w, "V(a)", 0.0).0 - 5.0).abs() < 1e-6);
        assert!(line(&w, "I(VB)", 0.0).0.abs() < 1e-10, "{v}");
        let held = |n: &String| n.contains("mean value");
        assert!(!st.notes.iter().any(held), "{v}: {:?}", st.notes);
        assert!(!warned(&st) || v.len() > 4, "{v}: {:?}", st.notes);
    }
    // a supply that feeds a capacitor and a gate alone
    let (_, st) = run(
        "* t\nVg g 0 SINE(0 10m 1Meg)\nVdd s 0 3\nRs s d 1k\nC1 d 0 1n\nCc d x 1p\nRx x 0 1k\n\
         M1 y d 0 0 N\nRy y 0 1k\nRg g x 1Meg\n.model N NMOS(Vto=1 Kp=1m)\n.hb 1Meg order=3\n.end\n",
    );
    assert!(!warned(&st), "{:?}", st.notes);
    // a board with a filter, 1 V coupled onto its common line
    let (w, st) = run(
        "* t\nVn g 0 SINE(0 1 1k)\nVs s g 1.2\nRs s a 1k\nCa a 0 10n\nR1 a o 10k\nC1 o g 100p\n\
         B1 q 0 V=V(o,g)+0.1*V(o,g)**2\nRq q 0 1k\n.hb 1k order=3\n.end\n",
    );
    assert!((line(&w, "V(o)", 0.0).0 - 1.2).abs() < 1e-6 && !warned(&st));
}

/// 0 is 0 in a comparison, and one that the last digits decide is said.
#[test]
fn equal_values_are_equal_or_named() {
    let (w, _) = run(
        "* t\nV1 s1 0 SIN(0.02 1 68000 0.0000094 0 90)\nB1 b2 0 V=log(abs(cos(V(s1)))+0.6)\n\
         B2 b3 0 V=pwr(6.3,sin(2*pi*time/0.0015))\nB3 b4 0 V=6.7<V(b2)\n\
         B4 0 b5 I=asinh(2.5<=V(b4))/1800\nR6 b5 f13 1200\nB5 0 b6 I=(0==V(b7))/1000\n\
         B6 b7 0 V=limit(V(f13),-70,70)\nB7 0 b8 I=V(b3)/2700\nRx b6 0 1\nRy b8 0 1\nRz f13 0 1g\n\
         .hb 666.666666666667 68000 order=7,7\n.end\n",
    );
    assert!((line(&w, "I(B5)", 0.0).0 - 1e-3).abs() < 1e-9);
    let (_, st) = run(
        "* t\nV1 a 0 SINE(0 1 1Meg)\nR1 a 0 1k\nV2 b 0 0.3\nR2 b c 1k\nR3 c 0 2k\n\
         B1 0 o I=1m*(V(c)==0.2)+1u*V(a)\nR4 o 0 1k\n.hb 1Meg order=3\n.end\n",
    );
    assert!(
        st.notes.iter().any(|n| n.contains("last digits")),
        "{:?}",
        st.notes
    );
}

/// The size in a WARNING is true, also where only a current is wrong: against four times the order.
#[test]
fn the_size_that_is_said_is_true() {
    let file = |name: &str| {
        let path = fs_spec::manifest_dir!().join(format!("../../tests/decks/hb/{name}.net"));
        let text = std::fs::read_to_string(path).unwrap();
        let card = (text.lines().find(|l| l.starts_with(".hb")).unwrap()).to_string();
        (text.replace(&card, "CARD"), card)
    };
    let ((ota, card), (memory, short)) = (file("opamp_ota"), file("memory"));
    let edges = "* t\nV1 g 0 PULSE(-1 2 0.1u 30n 50n 0.3u 1u)\nR1 g a 50\nD1 a d DX\nC1 d 0 300p\n\
                 R2 d 0 1k\nC2 a 0 100p\n.model DX D(IS=1e-12 N=1.05 CJO=10p TT=2n RS=2)\nCARD\n.end\n";
    for (deck, few, many) in [
        (edges, ".hb 1Meg order=127", ".hb 1Meg order=511"),
        (&*ota, &*card, &*card.replace("order=63", "order=255")),
        (&*memory, &*short, &*short.replace("order=31", "order=127")),
    ] {
        assert_ne!(few, many);
        let (off, st) = right_or_warned(deck, few, many);
        let said = (st.notes.iter())
            .find_map(|n| n.split_once("would change by ")?.1.split_once(" %"))
            .map(|n| n.0.parse::<f64>().unwrap() / 100.0)
            .unwrap_or_else(|| panic!("{:?}", st.notes));
        println!("said {said}, true {off}");
        assert!(
            said > 0.5 * off && said < 2.0 * off,
            "said {said}, true {off}"
        );
    }
}

/// A sample that lies exactly on the edge of a switch belongs to either side, which is rounding; the
/// lines that alias are none of it (0.14 % of the largest line were hidden by it).
#[test]
fn rounding_hides_no_aliasing() {
    let deck = "* two tones and a switch\nV1 a 0 SIN(0 1 1Meg)\nV2 b 0 SIN(0.5 1 230k)\n\
        B1 x 0 V=if(V(b)>0.5,1,0)\nR1 x a 1k\n.hb 230k 1Meg order=15 maxorder=15\n.end\n";
    let (w, st) = run(deck);
    // x has the lines of 230 kHz only: 2 / (pi k) at the odd ones, one half as its mean
    let mut worst = 0.0;
    for &f in &w.scale {
        let k = f / 230e3;
        let n = k.round();
        let own = (k - n).abs() < 1e-9;
        let want = match (own, n as u32) {
            (true, 0) => 0.5,
            (true, n) if n % 2 == 1 => 2.0 / (std::f64::consts::PI * f64::from(n)),
            _ => 0.0,
        };
        let (re, im) = line(&w, "V(x)", f);
        let got = fs_libm::hypot(re, im);
        worst = fs_spec::fmax(worst, (got - want).abs() * std::f64::consts::PI / 2.0);
    }
    println!("off by {worst}");
    assert!(worst <= 1e-3 || warned(&st), "{worst} {:?}", st.notes);

    // the decks it was found with
    for f in ["free", "inject", "ustep"] {
        let path = fs_spec::manifest_dir!().join(format!("../../tests/decks/g4b/g4b_{f}.net"));
        let text: String = (std::fs::read_to_string(path).unwrap().lines())
            .filter(|l| ![".tran", ".meas", ".end"].iter().any(|c| l.starts_with(c)))
            .map(|l| format!("{l}\n"))
            .collect();
        let (_, st) = run(&format!("{text}.hb 230k 1Meg order=15 maxorder=15\n.end\n"));
        assert!(warned(&st), "g4b_{f}: {:?}", st.notes);
    }
}

/// A division by zero is no solution, and a huge number does not make everything else small.
#[test]
fn a_division_by_zero_is_named() {
    for b in ["1/V(c)", "1/(V(d)-4)", "V(c)/V(z)"] {
        let deck = format!(
            "* division by zero\nV1 c 0 SIN(0 1 1k)\nV2 d 0 4\nV3 z 0 0\nB1 o 0 V={b}\n\
             R1 o 0 1k\n.hb 1k order=7\n.end\n"
        );
        match try_text(&deck) {
            Ok((_, st)) => assert!(warned(&st), "{b}: {:?}", st.notes),
            Err(e) => println!("{b}: {e}"),
        }
    }
    // the logarithm of a negative number is -2.4e24 V: 4 V beside it are still 4 V
    let (w, _) = run(
        "* huge\nV1 c 0 SIN(0 1 1k)\nV2 d 0 -4\nB1 o 0 V=log(V(d))\nR1 o 0 1k\n\
         B2 r 0 V=V(d)*V(d)+V(c)\nR2 r 0 1k\n.hb 1k order=7\n.end\n",
    );
    let mean = line(&w, "V(r)", 0.0);
    assert!((mean.0 - 16.0).abs() < 1e-9, "{mean:?}");
}

/// A pulse of 1.7 us in 111 us through `|V|`: with few harmonics neither the result nor the wider set
/// of the check sees it cross 0 V, and the 9 kHz line is 94 % off (closed form 0.02886 V). The WARNING
/// says that the result is not to be trusted and gives no size.
#[test]
fn a_pulse_that_is_not_seen_is_not_trusted() {
    let deck = |order: u32| {
        format!(
            "* pulse through abs\nV1 s1 0 PULSE(-1.8 1 2.744e-05 5.55556e-07 5.55556e-07 5.55556e-07 \
             0.000111111111111111)\nB8 n7 0 V=abs(V(s1))\nR9 n7 0 1k\n.hb 9000 order={order}\n.end\n"
        )
    };
    for order in [3, 7, 15, 31] {
        let (w, st) = run(&deck(order));
        let v = line(&w, "V(n7)", 9000.0);
        assert!(away(v, (0.0, 0.0)) > 0.05, "{v:?}");
        let said = |t: &str| {
            st.notes
                .iter()
                .any(|n| n.starts_with("WARNING: .hb") && n.contains(t))
        };
        assert!(said("the result cannot be trusted"), "{:#?}", st.notes);
        assert!(!said("would change by"), "{:#?}", st.notes);
    }
}

/// A current that changes by less than `abstol` with more harmonics is right, and an unknown that is
/// not written counts through the columns that are; the same circuit above that is warned of.
#[test]
fn what_nobody_reads_is_not_warned_of() {
    let deck = |amps: f64, more: &str| {
        format!(
            "* clipped voltage read by a small current\nV1 1 0 SINE(0 1 1Meg)\nR1 1 c 1k\n\
             B0 c 0 I=0.5m*tanh(100*V(c))\nB1 a 0 I={amps:e}*tanh(5*V(c))\nR2 a 0 10m\n{more}\n\
             .hb 1Meg order=3\n.end\n"
        )
    };
    let quiet = |t: &str| !warned(&run(t).1);
    assert!(quiet(&deck(1e-12, ".save I(B1)")));
    assert!(!quiet(&deck(1e-9, ".save I(B1)")));
    assert!(!quiet(&deck(1e-12, ".save I(B1)\n.options abstol=1e-15")));
    assert!(quiet(&deck(1e-9, ".save V(1)")));
    assert!(!quiet(&deck(1e-9, ".save V(c)")));
}
