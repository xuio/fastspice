//! Small signals and noise on `.hb` with elements that switch in a jump, at their inputs and
//! at their controls: against closed forms and `.tran`.

use fs_core::{ExecTier, PlanOptions, RunStats, Sim, SimError, plan};
use fs_ir::Analysis;
use fs_ir::output::Waveforms;

type C = (f64, f64);

/// `m exp(j a)`
fn polar(m: f64, a: f64) -> C {
    (m * fs_libm::cos(a), m * fs_libm::sin(a))
}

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
    let f = tmp.join(format!("fs_hbj_{id}_{n}.net"));
    let text = text.replace("DIR/", &format!("{}/", dir.display()));
    std::fs::write(&f, text).unwrap();
    let d = fs_front::load(&f, &fs_front::FrontOptions::default()).expect("deck loads");
    std::fs::remove_file(&f).unwrap();
    if d.has_errors() {
        return Err(d.render_diagnostics());
    }
    let c = (d.circuits.into_iter().next()).map(std::sync::Arc::unwrap_or_clone);
    let c = c.unwrap();
    let p = plan(&c, &PlanOptions::default()).map_err(|d| format!("{d:?}"))?;
    let mut w = Waveforms::default();
    let mut s = Sim::new(&p).unwrap();
    let r = match c.analyses[0] {
        Analysis::Ac { .. } => s.run_ac(tier, &mut w),
        Analysis::Noise { .. } => s.run_noise(tier, &mut w),
        Analysis::Hb { .. } => s.run_hb(tier, &mut w),
        _ => s.run_tran(tier, &mut w),
    };
    match r {
        Ok(st) => Ok((w, st)),
        Err(SimError::OpFailed { reason }) => Err(reason),
        Err(SimError::RunDeclined { key, reason }) => Err(format!("{key}: {reason}")),
        Err(e) => Err(e.to_string()),
    }
}

/// T0 and T1 in lockstep.
fn run(text: &str) -> (Waveforms, RunStats) {
    try_text(text, ExecTier::Check).unwrap_or_else(|e| panic!("{e}\n{text}"))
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

fn close(a: C, b: C, tol: f64, what: &str) {
    let d = size((a.0 - b.0, a.1 - b.1));
    assert!(d <= tol, "{what}: {a:?} against {b:?}: {d:e} > {tol:e}");
}

/// Steps of the areas `a` at `theta` (in turns) per period, sideband `k`.
fn comb(steps: &[(f64, f64)], k: i32) -> C {
    steps.iter().fold((0.0, 0.0), |s, &(theta, a)| {
        let z = polar(a, -std::f64::consts::TAU * f64::from(k) * theta);
        (s.0 + z.0, s.1 + z.1)
    })
}

/// The waveform through `points` (turn, value), straight between them, that repeats every turn, cut
/// off behind `order` harmonics as `.hb` has it: every step `(level, height)` that it passes gives
/// `height / |slope|` to the mean, the slope that of the cut-off waveform.
fn cut_off_gain(points: &[(f64, f64)], order: i32, levels: &[(f64, f64)]) -> f64 {
    let n = points.len();
    let next = |i: usize| match points.get(i + 1) {
        Some(p) => *p,
        None => (points[0].0 + 1.0, points[0].1),
    };
    let slope: Vec<f64> = (0..n)
        .map(|i| (next(i).1 - points[i].1) / (next(i).0 - points[i].0))
        .collect();
    let mean: f64 = (0..n)
        .map(|i| 0.5 * (next(i).1 + points[i].1) * (next(i).0 - points[i].0))
        .sum();
    let tau = std::f64::consts::TAU;
    let lines: Vec<(f64, C)> = (1..=order)
        .map(|k| {
            let w = tau * f64::from(k);
            let z = (0..n).fold((0.0, 0.0), |s, i| {
                let bend = slope[i] - slope[(i + n - 1) % n];
                let z = polar(-2.0 * bend / (w * w), -w * points[i].0);
                (s.0 + z.0, s.1 + z.1)
            });
            (w, z)
        })
        .collect();
    let at = |t: f64| {
        lines.iter().fold((mean, 0.0), |s, &(w, z)| {
            let e = polar(1.0, w * t);
            let (re, im) = (z.0 * e.0 - z.1 * e.1, z.0 * e.1 + z.1 * e.0);
            (s.0 + re, s.1 - w * im)
        })
    };
    let steps = 16 * order;
    let mut gain = 0.0;
    for q in 0..steps {
        let (a, b) = (
            f64::from(q) / f64::from(steps),
            f64::from(q + 1) / f64::from(steps),
        );
        for &(u, height) in levels {
            let (mut lo, mut hi) = (a, b);
            let up = at(a).0 < u;
            if up == (at(b).0 < u) {
                continue;
            }
            for _ in 0..50 {
                let m = 0.5 * (lo + hi);
                if (at(m).0 < u) == up {
                    lo = m;
                } else {
                    hi = m;
                }
            }
            gain += height / at(lo).1.abs();
        }
    }
    gain
}

/// `V(o)` of sideband `k`.
fn side(node: &str, k: i32) -> String {
    match k {
        0 => format!("V({node})"),
        k => format!("V({node}@{k})"),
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

/// `PULSE(0 1 0 0.9u 0.05u 0.01u 1u)`
const RAMP: [(f64, f64); 4] = [(0.0, 0.0), (0.9, 1.0), (0.91, 1.0), (0.96, 0.0)];

const SX: &str = ".model SX SW(Ron=1m Roff=1G Vt=0.4)\n";

/// Hard switch and load: the output is the input times 0 or 1, so the sideband k is the Fourier
/// coefficient of a pulse that is on while `0.3 + 0.6 sin > 0.4`; the edges are known to a part of a
/// sample. The same with a comparison and with a current-controlled switch.
#[test]
fn hard_switch_is_a_pulse() {
    let a = fs_libm::asin(1.0 / 6.0);
    let pi = std::f64::consts::PI;
    let on = (pi - 2.0 * a) / (2.0 * pi);
    for part in [
        format!("S1 in o g 0 SX\n{SX}"),
        "RS g s 1k\nVS s 0 0\nW1 in o VS SX\n.model SX CSW(Ron=1m Roff=1G It=0.4m)\n".into(),
        "B1 o 0 V=V(g)>0.4?V(in):0\n".into(),
    ] {
        let (w, st) = run(&format!(
            "* t\nVC g 0 SINE(0.3 0.6 10Meg)\nV1 in 0 1 AC 1\n{part}R1 o 0 1k\n\
             .options fs_hbside=3\n.hb 10Meg order=255\n.ac list 1Meg hb\n.end\n"
        ));
        // (of the large signal or of the small one)
        let few = |n: &String| n.contains("too few harmonics");
        assert!(st.notes.iter().any(few), "{:?}", st.notes);
        for k in 0..=3i32 {
            let c = if k == 0 {
                on
            } else {
                fs_libm::sin(pi * f64::from(k) * on) / (pi * f64::from(k))
            };
            for k in [k, -k] {
                let name = if k == 0 {
                    "V(o)".into()
                } else {
                    format!("V(o@{k})")
                };
                let x = size(at(&w, &name, 1e6));
                eprintln!("{name}: {x} {}", c.abs());
                assert!((x - c.abs()).abs() < 8e-3, "{part}{name}: {x} against {c}");
            }
        }
    }
}

/// Hard switch, ideal diode, `ddt` and `delay` in one circuit, the small tone through all of them:
/// half the difference of two settled `.tran` with the tone and its negative.
#[test]
fn ideal_parts_have_the_sidebands_of_tran() {
    let body = "* t\nVC g 0 SINE(0.3 0.6 1Meg)\nVB b 0 1.2\nR1 b a 200\nCA a 0 200p\nS1 a c g 0 SX\n\
                RC c 0 1k\nCC c 0 100p\nDI a d DZ\nRD d 0 2k\nCD d 0 50p\n\
                B3 0 e I=1m*V(c)+20p*ddt(V(d))+0.5m*delay(V(a),70n)\nRE e 0 1k\nCE e 0 100p\n\
                .model SX SW(Ron=50 Roff=10Meg Vt=0.4)\n.model DZ D(Ron=100 Roff=10Meg Vfwd=0.6)\n";
    let (small, fs) = (1e-3, 1.1e6);
    let (a, st) = run(&format!(
        "{body}IRF 0 a AC {small} -90\n.hb 1Meg order=255\n.ac list {fs} hb\n.end\n"
    ));
    eprintln!("{:?}", st.notes);
    let tran = |amp: f64| {
        let t = format!(
            "{body}IRF 0 a SINE(0 {amp} {fs})\n.tran 0 30u 19u 0.2n\n\
             .options fs_lrpar=0 plotwinsize=0 reltol=1e-6 vntol=1e-9 abstol=1e-13\n.end\n"
        );
        try_text(&t, ExecTier::T1).unwrap().0
    };
    let (p, m) = (tran(small), tran(-small));
    for node in ["a", "c", "d", "e"] {
        let v = format!("V({node})");
        let largest = size(at(&a, &v, fs));
        for k in [-1i32, 0, 1] {
            let f = fs + f64::from(k) * 1e6;
            let name = if k == 0 {
                v.clone()
            } else {
                format!("V({node}@{k})")
            };
            let (x, y) = (line(&p, &v, f, 1e-5), line(&m, &v, f, 1e-5));
            let y = (0.5 * (x.0 - y.0), 0.5 * (x.1 - y.1));
            eprintln!("{name}: {:?} {y:?} of {largest}", at(&a, &name, fs));
            close(at(&a, &name, fs), y, 5e-3 * largest, &name);
        }
    }
}

/// A small signal at the control of a hard switch into a resistor, a comparison, a gated amplifier:
/// `step * dt`, at every sideband, in the voltages and in the current of the element. The control is
/// `h (R+50) + 1k r` over the sum of the resistors, `h = 0.3 + 0.6 sin`.
#[test]
fn a_small_signal_at_the_control() {
    let sum = 11050.0;
    let (scale, share) = (10050.0 / sum, 1000.0 / sum);
    let phase = fs_libm::asin((0.4 / scale - 0.3) / 0.6);
    let slope = 0.6 * scale * fs_libm::cos(phase) * std::f64::consts::TAU;
    let (up, down) = (
        phase / std::f64::consts::TAU,
        0.5 - phase / std::f64::consts::TAU,
    );
    for (part, step, current) in [
        (
            "S1 a o g 0 SX\n.model SX SW(Ron=1m Roff=1G Vt=0.4)",
            3.0,
            "I(S1)",
        ),
        (
            "S1 a o g 0 SX\n.model SX VSWITCH(Ron=1 Roff=1Meg Von=0.4 Voff=0.4)",
            2.994,
            "I(S1)",
        ),
        ("B1 o 0 V=if(V(g)>0.4,2,-1)", 3.0, ""),
        ("B1 0 o I=1m*u(V(g)-0.4)*V(a)", 3.0, "I(B1)"),
        ("B1 0 o I=(V(a)-V(o))*if(V(g)>0.4,1,1u)", 2.994, "I(B1)"),
        (
            "A1 a 0 0 0 0 0 o 0 OTA g=1m iout=0.5m Rout=1G Vlow=-2 Vhigh=2 Powerup=V(g)>0.4",
            -0.5,
            "",
        ),
    ] {
        let (w, st) = run(&format!(
            "* t\nVC h 0 SINE(0.3 0.6 1Meg)\nVRF r 0 0 AC 1 Rser=50\nV1 a 0 3\nR1 o 0 1k\n\
             RG h g 1k\nRR r g 10k\n{part}\n.hb 1Meg order=31\n.options fs_hbside=3\n\
             .ac list 1.1Meg hb\n.end\n"
        ));
        eprintln!("{part}: {:?}", st.notes);
        let one = step * share / slope;
        for k in -3..=3 {
            let want = comb(&[(up, one), (down, one)], k);
            let got = at(&w, &side("o", k), 1.1e6);
            eprintln!("  {k}: {got:?} {want:?}");
            close(got, want, 3e-3 * one.abs(), part);
            if !current.is_empty() {
                // (into the element at its first node; a source of current from ground)
                let name = side("o", k).replace("V(o", current.trim_end_matches(')'));
                let i = at(&w, &name, 1.1e6);
                // (that of a switch counts the other way)
                let y = if current == "I(S1)" { -1e-3 } else { 1e-3 };
                close(i, (y * got.0, y * got.1), 1e-6 * one.abs(), &name);
            }
        }
    }
}

/// The impulse of a switching instant beside other devices: a diode that takes over a coil's
/// current, a second switch by the same control, capacitors, a delay. Half the difference of two
/// `.tran` with the small tone and its negative at the control, for two sizes of it.
#[test]
fn a_small_signal_at_the_control_is_that_of_tran() {
    let body = "* t\nVC h 0 SINE(0.3 0.6 1Meg)\nRC h g 1k\nCG g 0 20p\nVB b 0 5\nRB b a 1\n\
                S1 a x g 0 SX\nD1 0 x DZ\nL1 x o 10u Rser=0.1\nCO o 0 100n\nRL o 0 5\n\
                S2 b y 0 g SY\nRY y 0 200\nS3 z y g 0 SZ\nRZ z 0 100\nCY y 0 200p\n\
                .model SZ SW(Ron=30 Roff=100k Vt=0.3)\n.model SX SW(Ron=0.1 Roff=100k Vt=0.3)\n.model SY SW(Ron=50 Roff=100k Vt=-0.3)\n\
                .model DZ D(Ron=0.1 Roff=100k Vfwd=0.4)\n";
    let fs = 1.1e6;
    let (a, st) = run(&format!(
        "{body}IRF 0 g AC 1 -90\n.options fs_hbside=9\n.hb 1Meg order=255\n.ac list {fs} hb\n.end\n"
    ));
    eprintln!("{:?}", st.notes);
    let tran = |amp: f64| {
        let t = format!(
            "{body}IRF 0 g SINE(0 {amp} {fs})\n.tran 0 30u 19u 0.2n\n\
             .options fs_lrpar=0 plotwinsize=0 reltol=1e-6 vntol=1e-9 abstol=1e-13\n.end\n"
        );
        try_text(&t, ExecTier::T1).unwrap().0
    };
    let mut off = Vec::new();
    // (below 1e-5 the instants of .tran are not fine enough for V(x))
    for small in [3e-5, 1e-4] {
        let (p, m) = (tran(small), tran(-small));
        for node in ["g", "x", "o", "y", "z"] {
            let v = side(node, 0);
            // (`a_switched_capacitor_is_a_closed_form` with 255 lines)
            let near = if matches!(node, "y" | "z") {
                6e-2
            } else {
                1e-2
            };
            let largest: Vec<f64> = (-9..=9).map(|k| size(at(&a, &side(node, k), fs))).collect();
            let largest = largest.into_iter().fold(0.0, fs_spec::fmax);
            for k in [-1i32, 0, 1] {
                let f = fs + f64::from(k) * 1e6;
                let (x, y) = (line(&p, &v, f, 1e-5), line(&m, &v, f, 1e-5));
                let y = (0.5 * (x.0 - y.0) / small, 0.5 * (x.1 - y.1) / small);
                let name = side(node, k);
                eprintln!("{name}: {:?} {y:?} of {largest}", at(&a, &name, fs));
                let x = at(&a, &name, fs);
                if size((x.0 - y.0, x.1 - y.1)) > near * largest {
                    off.push(name);
                }
            }
        }
    }
    assert!(off.is_empty(), "{off:?}");
    // 1.3 ns at y are not in lines up to 255 MHz: said
    let (_, st) = run(&format!(
        "{}IRF 0 g AC 1 -90\n.hb 1Meg order=255\n.ac list {fs} hb\n.end\n",
        body.replace("CY y 0 200p", "CY y 0 20p")
            .replace("Ron=30 ", "Ron=0.1 ")
    ));
    let few = |n: &String| n.contains("WARNING") && n.contains("too few harmonics");
    assert!(st.notes.iter().any(few), "{:?}", st.notes);
}

/// Natural sampling: a comparator with a ramp of both slopes. The baseband gain is the supply over
/// the ramp at every frequency (no hold), the sidebands are those of its two edges.
#[test]
fn natural_sampling_is_a_closed_form() {
    let ramp = "VR r 0 PULSE(-1 1 0 0.75u 0.25u 0 1u)\nVC c 0 DC 0.2 AC 1\n";
    for part in [
        "B1 x 0 V=if(V(c)>V(r),12,0)\nR1 x o 1\n",
        "VP p 0 12\nS1 p o c r SX\n.model SX SW(Ron=1 Roff=1G Vt=0)\n",
    ] {
        let (w, st) = run(&format!(
            "* t\n{ramp}{part}R2 o 0 1k\n.hb 1Meg order=255\n.options fs_hbside=2\n\
             .ac list 1k 100k 0.7Meg hb\n.end\n"
        ));
        eprintln!("{:?}", st.notes);
        let v = 12.0 * 1000.0 / 1001.0;
        let edges = [(0.75 * 0.6, v * 0.375), (1.0 - 0.25 * 0.6, v * 0.125)];
        for f in [1e3, 1e5, 0.7e6] {
            for k in -2..=2 {
                let got = at(&w, &side("o", k), f);
                close(got, comb(&edges, k), 6e-3 * v, &format!("{part}{k} at {f}"));
            }
        }
    }
}

/// A smooth law may be as steep as it likes where nothing else hangs on its edge; charges and
/// fluxes; a pulse between two samples.
#[test]
fn an_edge_between_two_samples_counts() {
    let ramp =
        "VR r 0 PULSE(0 1 0 0.9u 0.05u 0.01u 1u)\nVC c 0 DC 0.5 AC 1\nVP p 0 10\nRL o 0 1k\n";
    let hb = |order: u32| format!(".hb 1Meg order={order}\n.ac list 100k hb\n");
    for (name, law) in [
        ("tanh", "B1 o 0 V=5+5*tanh(10k*V(c,r))\n"),
        ("table", "B1 o 0 V=table(V(c,r),-10u,0,10u,10)\n"),
        (
            "smooth switch",
            "S1 p o c r SX\n.model SX SW(Ron=1m Roff=1G Vt=0 Vh=-0.1m)\n",
        ),
        ("average", "B1 o 0 V=5+5*tanh(50*V(c,r))\n"),
    ] {
        let (w, _) = run(&format!("* t\n{ramp}{law}{}.end\n", hb(127)));
        // (a law that is wider than the ripple of the cut-off ramp, as many small steps)
        let small = |i: i32| {
            let y = f64::from(2 * i + 1) / 400.0 - 1.0;
            (
                0.5 + 0.01 * fs_libm::log((1.0 + y) / (1.0 - y)),
                10.0 / 400.0,
            )
        };
        let levels: Vec<(f64, f64)> = if name == "average" {
            (0..400).map(small).collect()
        } else {
            vec![(0.5, 10.0)]
        };
        let want = cut_off_gain(&RAMP, 127, &levels);
        close(at(&w, "V(o)", 1e5), (want, 0.0), 5e-3 * want, name);
    }
    // the current of a charge or the voltage of a flux that jumps: j w times its mean
    let dens = |u: f64, amp: f64| {
        2.0 / (std::f64::consts::TAU * amp * fs_libm::sqrt(1.0 - (u / amp) * (u / amp)))
    };
    let sine = "VC g 0 SINE(0.3 0.6 1Meg) AC 1\nVP a 0 3\nR1 o 0 1m\n";
    let w = std::f64::consts::TAU * 1e5;
    let (x, _) = run(&format!(
        "* t\n{sine}C1 a o Q=x*if(V(g)>0.4,100p,10p)\n{}.end\n",
        hb(63)
    ));
    let i = w * 3.0 * 90e-12 * dens(0.1, 0.6);
    close(
        at(&x, "V(o)", 1e5),
        (0.0, 1e-3 * i),
        5e-3 * 1e-3 * i,
        "charge",
    );
    let sine = "VC g 0 SINE(0.3 0.6 1Meg) AC 1\nIP 0 a 2m\nR1 a 0 1k\n";
    let (x, _) = run(&format!(
        "* t\n{sine}L1 a 0 Flux=x*if(V(g)>0.4,20n,10n)\n{}.end\n",
        hb(63)
    ));
    let v = w * 2e-3 * 10e-9 * dens(0.1, 0.6);
    close(at(&x, "V(a)", 1e5), (0.0, v), 5e-3 * v, "flux");
    // the pulse has two edges, one signal moves both the same way: 0
    let (x, _) = run(&format!(
        "* t\nVC g 0 SINE(0 1 1Meg 0 0 0.703125) AC 1\nR1 o 0 1k\n\
         B1 o 0 V=if(abs(V(g))<1m,10,0)\n{}.end\n",
        hb(31)
    ));
    let e = fs_libm::asin(1e-3) / std::f64::consts::TAU;
    let at0 = 0.703125 / 360.0;
    let one = 10.0 / (std::f64::consts::TAU * fs_libm::sqrt(1.0 - 1e-6));
    // (up at -e while g rises: more g, earlier, a positive pulse; and so on)
    let edges = [(-e, one), (e, -one), (0.5 - e, -one), (0.5 + e, one)];
    for k in [-1, 0, 1] {
        let z = comb(&edges.map(|(t, a)| (t - at0, a)), k);
        close(at(&x, &side("o", k), 1e5), z, 1e-4 * one, "pulse");
    }
}

/// Noise at a control: every sideband of it, at both edges, beside the noise of the load; at a
/// switch into a resistor as at a comparison.
#[test]
fn noise_at_a_control_counts_from_every_sideband() {
    let kt4 = 4.0 * 1.380649e-23 * 300.15;
    // (what is on one side of a switch only needs many sidebands: 1 part in `order`)
    let order = 127;
    // [f] / slope per edge, over the period; both noise powers of the divider's middle
    let sum = |step: f64, amp: f64, over: f64| -> f64 {
        let theta = fs_libm::asin(over / amp);
        let one = step / (std::f64::consts::TAU * amp * fs_libm::cos(theta));
        let t = theta / std::f64::consts::TAU;
        (-order..=order)
            .map(|k| comb(&[(t, one), (0.5 - t, one)], k))
            .map(|z| z.0 * z.0 + z.1 * z.1)
            .sum()
    };
    for v in [3.0, 100.0] {
        for part in [
            format!("B1 x 0 V=if(V(g)>0.4,{v},0)\nV1 y x 0 AC 1\n"),
            format!(
                "VP p 0 {v}\nV1 p q 0 AC 1\nS1 q y g 0 SX\n.model SX SW(Ron=1m Roff=1T Vt=0.4)\n"
            ),
        ] {
            let switch = part.contains("S1");
            let (w, st) = run(&format!(
                "* t\nVC h 0 SINE(0.3 10 1Meg)\nRG h g 50\n{part}R1 y o 1k\nR2 o 0 1k\n\
                 .hb 1Meg order={order}\n.noise V(o) V1 list 1k hb\n.end\n"
            ));
            eprintln!("{:?}", st.notes);
            let jitter = kt4 * 50.0 * 0.25 * sum(v, 10.0, 0.1);
            // the resistors: 500 Ohm while the switch is on, R2 alone while it is off
            let on = 0.5 - fs_libm::asin(0.01) / std::f64::consts::PI;
            let load = if switch {
                500.0 * on + 1000.0 * (1.0 - on)
            } else {
                500.0
            };
            let want = fs_libm::sqrt(jitter + kt4 * load);
            let k = w
                .columns
                .iter()
                .position(|c| c.eq_ignore_ascii_case("V(onoise)"));
            let got = w.data[k.unwrap()][0];
            eprintln!(
                "{part}: {got:e} {want:e}, jitter {:e}",
                fs_libm::sqrt(jitter)
            );
            assert!(
                (got / want - 1.0).abs() < if switch { 6e-3 } else { 2e-3 },
                "{part}: {got:e} against {want:e}"
            );
        }
    }
}

/// A control that turns exactly on its step has no small signal.
#[test]
fn a_control_that_touches_its_step_is_declined() {
    for c in [
        "VC c 0 SINE(0 1 1Meg) AC 1\n",
        "VC c 0 SINE(0 1 1Meg 0 0 20) AC 1\n",
    ] {
        let e = verdict(&format!(
            "{c}B1 o 0 V=if(V(c)>1,1,0)\nR1 o 0 1k\n.hb 1Meg order=15\n.ac list 1k hb\n"
        ))
        .unwrap_err();
        assert!(
            e.contains("cannot take b1: its control turns exactly"),
            "{e}"
        );
    }
}

/// An ideal diode at its current limit bends and does not jump; a place between two samples where a
/// law has no value does not end a solution that is found.
#[test]
fn a_bend_is_no_edge() {
    let (_, st) = run("* t\nV1 a 0 SINE(0 5 1Meg) AC 1\nR1 a b 1\nD1 b 0 DZ\n\
         .model DZ D(Ron=10m Ilimit=1 Vfwd=0.5)\n.hb 1Meg order=31\n.ac list 100k hb\n.end\n");
    let open = |n: &String| n.contains("not checked") || n.contains("lie between two");
    assert!(!st.notes.iter().any(open), "{:?}", st.notes);
    let (_, st) = run("* t\nV1 x 0 SINE(0 1 1Meg 0 0 0.46875)\nR1 o 0 1k\n\
         B1 o 0 V=if(V(x)>1m,2,if(V(x)>-1m,1/u(V(x)-5),1))\nC1 o 0 1n\n.hb 1Meg order=31\n.end\n");
    eprintln!("{:?}", st.notes);
}

/// A transistor that switches between two samples: a WARNING, no refusal. Mostly its nodes tell it
/// first (too few harmonics); no order is silent.
#[test]
fn a_steep_transistor_is_told() {
    let part = "V1 g 0 SINE(2 5 1Meg) AC 1\nVD d 0 12\nRD d o 100\nCD o 0 100n\nM1 o g 0 0 MX\n\
                .model MX NMOS(VTO=2 KP=50)\n";
    for order in [7, 15, 31, 63] {
        let (_, st) = run(&format!(
            "* t\n{part}.hb 1Meg order={order}\n.ac list 100k hb\n.end\n"
        ));
        let has = |a: &str, b: &str| (st.notes.iter()).any(|n| n.starts_with(a) && n.contains(b));
        assert!(
            has("WARNING: .ac hb: ", "too few harmonics"),
            "{:?}",
            st.notes
        );
        if order <= 15 {
            let more = format!("compare with order={}", 2 * order);
            assert!(
                has("WARNING: .ac hb: the edges of m1 ", &more),
                "{:?}",
                st.notes
            );
        }
    }
}

/// The stability check does not judge a loop through a switching instant, and judges the rest.
#[test]
fn stability_of_a_loop_through_an_instant_is_open() {
    // a pulse width that follows the filtered output, as in a converter with a fixed clock
    let deck = |fb: &str| {
        format!(
            "* t\nVT t 0 SINE(1 1 1Meg)\nVI i 0 5\nS1 i s x t SX\nR0 s 0 1k\nL1 s o 100u Rser=1\n\
             C1 o 0 1u\nRL o 0 10\n{fb}\n.model SX SW(Ron=0.1 Roff=1Meg)\n.hb 1Meg order=63\n.end\n"
        )
    };
    let (_, st) = run(&deck("VX x 0 1"));
    let open = |st: &RunStats| {
        st.notes.iter().any(|n| {
            n.contains("stability not checked: s1") || n.contains("stability not checked: S1")
        })
    };
    assert!(
        !open(&st) && !st.notes.iter().any(|n| n.contains("not stable")),
        "{:?}",
        st.notes
    );
    let (_, st) = run(&deck("B2 r 0 V=0.5+0.1*V(o)\nR2 r x 1k\nC3 x 0 1n"));
    assert!(open(&st), "{:?}", st.notes);
    // a smooth pulse of a source, narrower than a sample, is no instant: the mean
    // conductance is 1 mS - 0.1 S exp(-100) I0(100), and that on 1 nF grows
    let (_, st) = run(
        "* t\nVp p 0 SINE(0 1 1Meg 0 0 11.25)\nBx x 0 I=-0.1*exp(100*(V(p)-1))*V(x)\nCx x 0 1n\n\
         Rx x 0 1k\n.hb 1Meg order=1 oversample=16\n.end\n",
    );
    let grows = |n: &String| n.contains("not stable") && n.contains("grows at 2.99e6");
    assert!(st.notes.iter().any(grows), "{:?}", st.notes);
}

/// The refusal of the deck, or its notes.
fn verdict(text: &str) -> Result<Vec<String>, String> {
    try_text(&format!("* t\n{text}.end\n"), ExecTier::Check).map(|r| r.1.notes)
}

/// A three-level pulse width modulator without a signal: two edges of one element cancel at the
/// same instant, and a small signal moves them apart (gain 5, noise, a loop of gain 50).
#[test]
fn edges_that_cancel_count() {
    let ramp = "VR r 0 PULSE(-1 1 0 0.5u 0.5u 0 1u)\n";
    let law = "V=5*u(V(c)-V(r))-5*u(-V(c)-V(r))\n";
    let (w, _) = run(&format!(
        "* t\n{ramp}VC c 0 DC 0 AC 1\nB1 o 0 {law}RL o 0 1k\n.hb 1Meg order=63\n.ac list 1k hb\n.end\n"
    ));
    let gain = cut_off_gain(&[(0.0, -1.0), (0.5, 1.0)], 63, &[(0.0, 10.0)]);
    close(at(&w, "V(o)", 1e3), (gain, 0.0), 1e-6, "gain");
    let (w, _) = run(&format!(
        "* t\n{ramp}VC h 0 DC 0 AC 1\nRC h c 100k\nB1 x 0 {law}R1 x o 1k\nR2 o 0 1k\n\
         .hb 1Meg order=63\n.noise V(o) VC list 1k hb\n.end\n"
    ));
    // the edges half a period apart: every even sideband of the noise of RC, half of it at V(o)
    let k = w
        .columns
        .iter()
        .position(|c| c.eq_ignore_ascii_case("V(onoise)"))
        .unwrap();
    let kt4 = 4.0 * 1.380649e-23 * 300.15;
    let want = fs_libm::sqrt(kt4 * 1e5 * 63.0) * 0.5 * gain;
    assert!(
        (w.data[k][0] / want - 1.0).abs() < 1e-2,
        "{:e} {want:e}",
        w.data[k][0]
    );
    let filter = "R1 o a 1k\nC1 a 0 16n\nE2 b 0 a 0 1\nR2 b d 1k\nC2 d 0 16n\nE3 e 0 d 0 1\n\
                  R3 e f 1k\nC3 f 0 16n\nE4 c 0 f 0 -10\n.hb 1Meg order=31\n";
    for law in [
        format!("B1 o 0 {law}"),
        "B1 o m V=5*u(V(c)-V(r))\nB2 m 0 V=-5*u(-V(c)-V(r))\n".into(),
    ] {
        let n = verdict(&format!("{ramp}{law}{filter}")).unwrap();
        assert!(
            n.iter().any(|n| n.contains("stability not checked: b1")),
            "{n:?}"
        );
    }
}

/// Several steps between two samples, equal ones, a small one beside a large one, on a slope or on
/// a bias, narrow smooth edges, conditions that only change a slope: closed forms.
#[test]
fn what_an_expression_hides_counts() {
    let ramp = "VR r 0 PULSE(0 1 0 0.9u 0.05u 0.01u 1u)\n";
    let two = "B1 o 0 V=if(V(c)>V(r),5,0)+if(V(c)+0.4m>V(r),5,0)\nRL o 0 1k\n";
    let clocked = |at: &str, wide: &str| {
        format!(
            "VK k 0 PULSE(0 1 {at} 1n 1n {wide} 1u)\n{ramp}VC c 0 DC 0.5 AC 1\n\
             B1 o 0 V=if(V(k)>0.5,10,0)+if(V(c)>V(r),4,0)\nRL o 0 1k\n"
        )
    };
    let floor = "B1 o 0 V=floor(V(x)*128)/128\nRL o 0 1k\n";
    let hb = |o: &str, f: &str| format!(".hb 1Meg order={o}\n.ac list {f} hb\n");
    let sine = "VLO lo 0 SINE(0 1 1Meg)\nVIN in 0 0 AC 1\n";
    let masked = |law: &str| {
        format!(
            "{sine}B1 out 0 V=V(lo)+{law}\nR1 out 0 1k\n{}",
            hb("31", "100k")
        )
    };
    // both crossings of `u` by a sine of the amplitude `a`, as a part of the period per volt
    let pi = std::f64::consts::PI;
    let dens = |u: f64, a: f64| 1.0 / (pi * a * fs_libm::sqrt(1.0 - u * u / (a * a)));
    let one = 1.0 / pi;
    // R and C in parallel at f
    let load = |r: f64, c: f64, f: f64| r / fs_libm::hypot(1.0, 2.0 * pi * f * r * c);
    let steps: f64 = (-127..=127)
        .map(|n| dens(f64::from(n) / 128.0, 0.9999))
        .sum::<f64>()
        / 128.0;
    let triangle: Vec<(f64, f64)> = (-128..128)
        .map(|n| (f64::from(n) / 128.0, 1.0 / 128.0))
        .collect();
    let cut = |levels: &[(f64, f64)]| cut_off_gain(&RAMP, 127, levels);
    // name, deck, column, frequency, its size, part that it may be off
    let all: Vec<(&str, String, &str, f64, f64, f64)> = vec![
        ("b", format!("{ramp}VC c 0 DC 0.5 AC 1\n{two}{}", hb("127", "1k")), "V(o)", 1e3, cut(&[(0.5, 5.0), (0.5004, 5.0)]), 1e-6),
        ("b2", format!("{ramp}VC c 0 DC 0.4995 AC 1\n{two}{}", hb("127", "1k")), "V(o)", 1e3, cut(&[(0.4995, 5.0), (0.4999, 5.0)]), 1e-6),
        (
            "c",
            format!("VT t 0 PULSE(-1 1 0 0.5u 0.5u 0 1u)\nVC x t 0 AC 1\n{floor}{}", hb("31", "1k")),
            "V(o)", 1e3, cut_off_gain(&[(0.0, -1.0), (0.5, 1.0)], 31, &triangle), 1e-6,
        ),
        (
            "c2",
            format!("VT x 0 SINE(0 0.9999 1Meg) AC 1\n{floor}{}", hb("31", "1k")),
            "V(o)", 1e3, steps, 1e-3,
        ),
        ("d", clocked("0.445u", "0.3u") + &hb("127", "1k"), "V(o)", 1e3, cut(&[(0.5, 4.0)]), 1e-6),
        ("d2", clocked("0.4485u", "0.3u") + &hb("127", "1k"), "V(o)", 1e3, cut(&[(0.5, 4.0)]), 1e-6),
        ("d3", clocked("0.4485u", "0.4755u") + &hb("127", "1k"), "V(o)", 1e3, cut(&[(0.5, 4.0)]), 1e-6),
        ("d4", clocked("0.4485u", "0.4765u") + &hb("127", "1k"), "V(o)", 1e3, cut(&[(0.5, 4.0)]), 1e-6),
        (
            "e",
            format!(
                "{ramp}VC c 0 DC 0.5 AC 1\nB1 o 0 V=5+if(V(c)>V(r),200u,0)\nRL o 0 1k\n{}",
                hb("127", "1k")
            ),
            "V(o)", 1e3, cut(&[(0.5, 2e-4)]), 1e-6,
        ),
        ("a_masked", masked("if(V(lo)+100*V(in)>0,10m,0)"), "V(out)", 1e5, one, 1e-6),
        ("a_masked limit", masked("limit(10k*(V(lo)+100*V(in)-6m),0,10m)"), "V(out)", 1e5, one, 1e-4),
        ("a_masked table", masked("table(V(lo)+100*V(in),6m,0,6.001m,10m)"), "V(out)", 1e5, one, 1e-4),
        ("a_masked tanh", masked("5m+5m*tanh(1Meg*(V(lo)+100*V(in)-6m))"), "V(out)", 1e5, one, 1e-4),
        (
            "a_small",
            format!(
                "VG g 0 SINE(0 10u 1Meg 0 0 2) AC 1\nB1 out 0 V=1+if(V(g)>0,30u,0)\nR1 out 0 1k\n{}",
                hb("31", "100k")
            ),
            "V(out)", 1e5, 3.0 * one, 1e-6,
        ),
        (
            "a_small, charge",
            format!(
                "VG g 0 SINE(0 10u 1Meg 0 0 2) AC 1\nVB b 0 1\nC1 b 0 Q=x*(1n+if(V(g)>0,10f,0))\n\
                 R1 b 0 1k\n{}",
                hb("31", "100k")
            ),
            "I(VB)", 1e5, 2.0 * pi * 1e5 * 1e-9 * one, 1e-6,
        ),
        (
            "a_twostep",
            "VG g 0 SINE(0 1 1Meg 0 0 0.3515625) AC 1\n\
                 B1 0 out I=if(V(g)>3m,1m,if(V(g)<-3m,-1m,0))\nR1 out 0 1k\nC1 out 0 1n\n\
                 .hb 1Meg order=31 oversample=8\n.ac list 100k hb\n"
                .to_string(),
            "V(out)", 1e5, 2e-3 * dens(3e-3, 1.0) * load(1e3, 1e-9, 1e5), 1e-6,
        ),
        (
            "a_slope",
            format!(
                "VLO lo 0 SINE(0 1 1Meg 0 0 0.703125)\nVIN in 0 0 AC 1\n\
                 B1 out 0 V=if(abs(V(lo))<10m,100*V(in),0)\nR1 out 0 1k\n{}",
                hb("31", "100k")
            ),
            "V(out)", 1e5, 200.0 * fs_libm::asin(0.01) * one, 1e-6,
        ),
        (
            "a_between",
            format!(
                "VG g 0 SINE(0 1 1Meg 0 0 0.3515625)\nVREF ref 0 3m AC 1\n\
                 B1 out 0 V=if(abs(V(g))<V(ref),1,0)\nR1 out 0 1k\n{}",
                hb("31", "100k")
            ),
            "V(out)", 1e5, 2.0 * dens(3e-3, 1.0), 1e-6,
        ),
        (
            "a_product",
            "VX x 0 SINE(0 1 1Meg 0 0 2) AC 1\nVY y 0 SINE(0 1 1.41421356Meg 0 0 3)\n\
             B1 out 0 V=if(V(x)>0,1,-1)*if(V(y)>0,1,-1)\nR1 out 0 1k\n\
             .hb 1Meg 1.41421356Meg order=3,3 maxorder=1\n.ac list 100k hb\n"
                .into(),
            "V(out@0:1)", 1e5, 4.0 * one * one, 3e-2,
        ),
        (
            "a_push",
            "VG g 0 SINE(5 10u 1Meg 0 0 2)\nVIN in 0 0 AC 1\nB1 out 0 V=if(V(g)+10u*V(in)>5,1,0)\n\
             R1 out 0 1k\n.hb 1Meg order=127 oversample=16\n.ac list 100k hb\n"
                .into(),
            "V(out)", 1e5, one, 1e-5,
        ),
        (
            "a_row",
            "VG g 0 SINE(0 1 1Meg 0 0 2) AC 1\nVIN in 0 0 AC 1\nB1 0 out I=if(V(g)>0,1u,0)\n\
             B2 0 out I=V(in)\nG1 out 0 in 0 1\nR1 out 0 1Meg\n.hb 1Meg order=127 oversample=16\n\
             .ac list 100k hb\n"
                .into(),
            "V(out)", 1e5, one, 1e-6,
        ),
        (
            "a_short",
            format!(
                "VG g 0 SINE(0 1 1Meg 0 0 0.1)\nVREF ref 0 0 AC 1\n\
                 B1 0 out I=V(ref)+if(abs(V(g))<10m+V(ref),4u,0)\nG1 out 0 ref 0 1\nR1 out 0 10\n{}",
                hb("31", "100k")
            ),
            "V(out)", 1e5, 8e-5 * dens(0.01, 1.0), 1e-6,
        ),
        // the edge stands on a sample: 1.0 instead of 0.0101
        (
            "n_edge_on_sample_ac",
            "VG ref 0 SINE(0 1 1Meg)\nVIN in 0 0 AC 1\nB1 0 o I=1u*tanh(1e8*(V(ref)+V(in)-V(o)))\n\
             R1 o 0 1Meg\nC1 o 0 100u\n.hb 1Meg order=15\n.ac list 0.1 hb\n"
                .into(),
            "V(o)", 0.1, 0.010_13, 1e-2,
        ),
        (
            "n_near_hides_step_ac",
            "V1 a 0 SINE(0 10 1Meg)\nVG g 0 SINE(0.3 0.6 1Meg) AC 1\n\
             B1 o 0 V=V(a)+0.1*if(V(g)>0.4,1,0)\nR1 o 0 1k\n.hb 1Meg order=15\n.ac list 100k hb\n"
                .into(),
            "V(o)", 1e5, 0.1 * dens(0.1, 0.6), 1e-6,
        ),
        (
            "n_short_pulse_height",
            "VG g 0 SINE(0 1 1Meg) AC 0.1m\nVIN in 0 0 AC 1\n\
             B1 0 o I=1m*V(in)+1m*(if(V(g)>0.9994,1,0)-if(V(g)<-0.9994,1,0))\nR1 o 0 1k\n\
             C1 o 0 100u\n.hb 1Meg order=15\n.ac list 1 hb\n"
                .into(),
            "V(o)", 1.0, (1e-3 + 2e-7 * dens(0.9994, 1.0)) * load(1e3, 1e-4, 1.0), 1e-6,
        ),
        (
            "n_sideband_hides_baseband",
            "VLO lo 0 SINE(0 1 1Meg 0 0 0.5)\nVIN in 0 0 AC 1\n\
             B1 0 o I=2000*V(in)*V(lo)+1m*if(V(lo)+V(in)>0,1,-1)\nR1 o 0 1k\nC1 o 0 100u\n\
             .hb 1Meg order=15\n.ac list 1 hb\n"
                .into(),
            "V(o)", 1.0, 2e-3 * one * load(1e3, 1e-4, 1.0), 1e-6,
        ),
        (
            "n_slope_pulse_ac",
            "VG g 0 SINE(0 1 1Meg 0 0 0.703125)\nVIN in 0 0 AC 1\n\
             B1 o 0 V=if(abs(V(g))<1m,1000*V(in),0)\nR1 o 0 1k\n.hb 1Meg order=31\n\
             .ac list 100k hb\n"
                .into(),
            "V(o)", 1e5, 2000.0 * fs_libm::asin(1e-3) * one, 1e-6,
        ),
        (
            "n_two_edges_in_interval",
            "VCLK clk 0 SINE(0 1 1Meg)\nVC c 0 0.018 AC 1\n\
             B1 0 o I=0.5m*(if(V(clk)>0.005,1,0)-if(V(clk)<-0.005,1,0))\
             +0.1m*(if(V(clk)>V(c),1,0)-if(V(clk)<-0.018,1,0))\nR1 o 0 100\nC1 o 0 10u\n\
             .hb 1Meg order=31\n.ac list 10 hb\n"
                .into(),
            "V(o)", 10.0, 1e-4 * dens(0.018, 1.0) * load(100.0, 1e-5, 10.0), 1e-6,
        ),
        (
            "n_twotone_height_zero",
            "VLO lo 0 SINE(0 1 10Meg 0 0 1) AC 1\nVRF rf 0 SINE(0 1 11Meg 0 0 1)\n\
             B1 o 0 V=if(V(lo)>0,1,-1)*if(V(rf)>0,1,-1)\nR1 o 0 1k\n\
             .hb 10Meg 11Meg order=7,7 maxorder=1\n.ac list 100k hb\n"
                .into(),
            "V(o@0:1)", 1e5, 4.0 * one * one, 1e-2,
        ),
        (
            "n_zero_top_units",
            "V1 in 0 0 AC 100\nD1 in 0 DX\n.model DX D(IS=1e-14)\nI1 0 s SINE(0 1n 1Meg 0 0 1) AC 100p\n\
             VS s 0 0\nB1 0 o I=0.5m*if(I(VS)>0,1,-1)\nR1 o 0 100\nC1 o 0 10u\n\
             .hb 1Meg order=15\n.ac list 10 hb\n"
                .into(),
            "V(o)", 10.0, 1e-4 * one * load(100.0, 1e-5, 10.0), 1e-6,
        ),
        (
            "i",
            "V1 a 0 SINE(0 1 1Meg)\nV2 r 0 SINE(0 1 1.37Meg)\nVC c 0 DC 0.1 AC 1\n\
             B1 o 0 V=if(V(c)>V(r),5,0)*(1+0.2*V(a))\nRL o 0 1k\n.hb 1Meg 1.37Meg order=7\n\
             .ac list 1k hb\n"
                .into(),
            "V(o)", 1e3, 5.0 * dens(0.1, 1.0), 1e-3,
        ),
        (
            "a_budget",
            "VG g 0 SINE(0 1 1Meg 0 0 22.5)\nVIN in 0 1 AC 1\nB1 p 0 V=if(V(g)>0,V(in),0)\n\
             B2 q 0 V=if(V(g)>0,V(in),0)\nB3 r 0 V=if(V(g)>0,V(in),0)\nR1 p 0 1k\nR2 q 0 1k\n\
             R3 r 0 1k\n.hb 1Meg order=1 oversample=1\n.ac list 100k hb\n"
                .into(),
            "V(p)", 1e5, 0.5, 1e-9,
        ),
    ];
    let mut bad = Vec::new();
    for (name, text, column, f, want, tol) in &all {
        match try_text(&format!("* t\n{text}.end\n"), ExecTier::Check) {
            Ok((w, st)) => {
                let got = size(at(&w, column, *f));
                eprintln!(
                    "{name}: {got:e} {want:e} {:.1e} {:?}",
                    got / want - 1.0,
                    st.notes
                );
                if (got / want - 1.0).abs() > *tol {
                    bad.push(format!("{name}: {got:e} against {want:e}"));
                }
            }
            Err(e) => bad.push(format!("{name}: {e}")),
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Both edges of a comparator between two samples, whose control shows nothing there; two
/// currents that cancel in every voltage; a switch that is on between two samples only.
#[test]
fn nothing_hides_between_two_samples() {
    let pi = std::f64::consts::PI;
    let (w, _) = run("* t\nVlo lo 0 SINE(0 1 1Meg)\nVin in 0 0 AC 1\n\
         B1 out 0 V=if(1/(1+1e6*(V(lo)-0.02)*(V(lo)-0.02))+100*V(in)>0.5,1,0)\n\
         R1 out 0 1k\n.hb 1Meg order=7\n.ac list 100k hb\n.end\n");
    close(at(&w, "V(out)", 1e5), (0.127_349_49, 0.0), 1e-7, "window");
    let (w, _) = run(
        "* t\nVlo lo 0 SINE(0 1 1Meg) AC 1\nB1 out 0 I=if(V(lo)>0.2,1m,0)\n\
         B2 out 0 I=if(V(lo)>0.2,-1m,0)\nR1 out 0 1k\n.save V(out) I(B1) I(B2)\n\
         .hb 1Meg order=15\n.ac list 100k hb\n.end\n",
    );
    let i = 1e-3 / (pi * fs_libm::sqrt(0.96));
    close(at(&w, "I(B1)", 1e5), (i, 0.0), 1e-9 * i, "circulating");
    close(at(&w, "I(B2)", 1e5), (-i, 0.0), 1e-9 * i, "circulating");
    close(at(&w, "V(out)", 1e5), (0.0, 0.0), 1e-9 * i, "sum");
    // (1.18978e-4, and 9.999e-5 where it stays off)
    let e = verdict(
        "Vg g 0 SINE(0 1 1Meg 0 0 5.625)\nVin sig 0 0 AC 1\nBdrv in 0 V=V(sig)*(1-V(g))\n\
         S1 in out g 0 SX\n.model SX SW(Ron=1k Roff=10Meg Vt=0.996)\nR1 out 0 1k\n\
         .hb 1Meg order=3\n.ac list 100k hb\n",
    )
    .unwrap_err();
    assert!(
        e.contains("cannot take s1: it switches more than once"),
        "{e}"
    );
    // a difference of 1e-9 of two inputs decides
    let j = 1.0 / (pi * fs_libm::sqrt(0.96));
    let (w, _) = run(
        "* t\nVg g 0 SINE(0 1 1Meg)\nVa a 0 0 AC 1.000000001\nVb b 0 0 AC 1\n\
         B1 o 0 V=if(V(g)+1e9*(V(a)-V(b))>0.2,1,0)-if(V(g)>0.2,1,0)\nR1 o 0 1k\n\
         .hb 1Meg order=7\n.ac list 100k hb\n.end\n",
    );
    close(at(&w, "V(o)", 1e5), (j, 0.0), 1e-6, "difference");
    // a weak conversion beside a strong path
    let (w, _) = run("* t\nVg g 0 SINE(0 1 1Meg)\nVin in 0 0 AC 1\n\
         B1 drv 0 V=V(in)*(1+1m*V(g))+if(V(g)+2.5m*V(in)>0.2,1,0)-if(V(g)>0.2,1,0)\n\
         R1 drv out 1k\n.hb 1Meg order=7\n.noise V(out) Vin list 100k hb\n.end\n");
    let k = (w.columns.iter()).position(|c| c.eq_ignore_ascii_case("V(gain@1)"));
    let got = w.data[k.unwrap()][0];
    assert!((got / 6.624_37e-4 - 1.0).abs() < 1e-5, "gain@1: {got:e}");
    // two conditions that change 1e-9 apart, in this order on both edges
    let (w, _) = run("* t\nVLO lo 0 SINE(0 1 1Meg 0 0 1)\nVIN in 0 0 AC 1\n\
         B1 o 0 V=V(in)+10*if(V(lo)>0,1,-1)*if(V(lo)+V(in)>1e-9,-1,1)\nR1 o 0 1k\n\
         .hb 1Meg order=15\n.ac list 100k hb\n.end\n");
    close(
        at(&w, "V(o)", 1e5),
        (1.0 - 20.0 / pi, 0.0),
        1e-6,
        "in a row",
    );
    // a step in a branch that is never taken
    let (w, _) = run("* t\nVg g 0 SINE(0 1 1Meg)\nVin in 0 0 AC 1\n\
         B1 o 0 V=if(V(g)>2,floor(1e5*V(g)),V(in))\nR1 o 0 1k\n.hb 1Meg order=7\n\
         .ac list 100k hb\n.end\n");
    close(at(&w, "V(o)", 1e5), (1.0, 0.0), 1e-9, "never taken");
    // a product that turns while its factors do not
    let (w, _) = run(
        "* t\nVa a 0 SINE(0 1 1Meg 0 0 10)\nVb b 0 SINE(0 1 1Meg 0 0 100)\nVin in 0 0 AC 1\n\
         B1 o 0 V=if(V(a)*V(b)+V(in)>0.499,1,0)\nR1 o 0 1k\n.hb 1Meg order=3\n\
         .ac list 100k hb\n.end\n",
    );
    let want = 2.0 / (pi * fs_libm::sqrt(1.0 - 0.998 * 0.998));
    close(at(&w, "V(o)", 1e5), (want, 0.0), 1e-6 * want, "product");
    // two tones: the windows overlap only inside the cells of the grid
    let (_, st) = run(
        "* t\nVx x 0 SINE(0 1 1Meg)\nVy y 0 SINE(0 1 1414213.562373095)\nVin in 0 0 AC 1\n\
         B1 o 0 V=if(V(x)>0.02,if(V(x)<0.08,if(V(y)>0.02,if(V(y)<0.08,1000*V(in),0),0),0),0)\n\
         R1 o 0 1k\n.hb 1Meg 1414213.562373095 order=3,3\n.ac list 100k hb\n.end\n",
    );
    assert!(
        (st.notes.iter()).any(|n| n.contains("on different tones overlap")),
        "{:?}",
        st.notes
    );
}

/// A switch that changes where only 2 mV of 400 V are across it.
#[test]
fn a_switch_at_a_small_voltage_counts() {
    let (w, _) = run(
        "* t\nV1 a 0 SINE(200.002 200 2Meg 0 0 -89.4)\nVG g 0 SINE(0 1 1Meg 0 0 0.3) AC 1\n\
         S1 a o g 0 SX\n.model SX SW(Ron=1k Roff=1Meg Vt=0)\nR1 o 0 1k\n.hb 1Meg order=63\n\
         .ac list 100k hb\n.end\n",
    );
    // (2 uV, 1e-8 of the largest voltage, are what the solution leaves open)
    let want = (1e-3 - 2e-3 / 1001.0) / std::f64::consts::PI;
    close(at(&w, "V(o)", 1e5), (want, 0.0), 3e-3 * want, "2 mV");
}

/// The elements that a B source carries itself.
#[test]
fn a_source_with_its_own_resistor() {
    let j = 1.0 / (std::f64::consts::PI * fs_libm::sqrt(0.96));
    for own in ["Rpar=1k", "Rpar=1k Cpar=1f", "Rpar=1k m=1"] {
        let (w, _) = run(&format!(
            "* t\nVlo lo 0 SINE(0 1 1Meg)\nVin in 0 0 AC 1\n\
             B1 0 o I=if(V(lo)+V(in)>0.2,1m,0) {own}\n.hb 1Meg order=7\n\
             .ac list 100k hb\n.end\n"
        ));
        close(at(&w, "V(o)", 1e5), (j, 0.0), 1e-6, own);
    }
}

/// The same for noise: what reaches the control, at every sideband of the set.
#[test]
fn noise_that_an_expression_hides_counts() {
    let kt4 = 4.0 * 1.380649e-23 * 300.15;
    let noise = |text: &str| -> f64 {
        let (w, st) = run(&format!("* t\n{text}.end\n"));
        eprintln!("{:?}", st.notes);
        let k = w
            .columns
            .iter()
            .position(|c| c.eq_ignore_ascii_case("V(onoise)"));
        w.data[k.unwrap()][0]
    };
    // a step on the slope of a sine that is 100 times larger; RG with CG at the control
    let got = noise(
        "V1 a 0 SINE(0 10 1Meg)\nVG h 0 SINE(0.3 0.6 1Meg) AC 1\nRG h g 1k\nCG g 0 10p\n\
         B1 x 0 V=V(a)+100*if(V(g)>0.4,1,0)\nR1 x o 1\nR2 o 0 1\n.hb 1Meg order=15\n\
         .noise V(o) VG list 100k hb\n",
    );
    let tau = std::f64::consts::TAU;
    let low = |f: f64| 1.0 / (1.0 + fs_libm::powi(tau * f * 1e-8, 2));
    let amp = 0.6 * fs_libm::sqrt(low(1e6));
    let theta = fs_libm::asin(0.1 / amp) / tau;
    let one = 0.5 * 100.0 / (tau * amp * fs_libm::cos(tau * theta));
    let sum: f64 = (-15..=15)
        .map(|k| {
            let z = comb(&[(theta, one), (0.5 - theta, one)], k);
            (z.0 * z.0 + z.1 * z.1) * low(1e5 + f64::from(k) * 1e6)
        })
        .sum();
    let want = fs_libm::sqrt(kt4 * (1e3 * sum + 0.5));
    assert!((got / want - 1.0).abs() < 1e-3, "{got:e} against {want:e}");
    // one switch behind another: both move by the same time
    let got = noise(
        "VS s 0 SINE(0 1 1Meg 0 0 1) AC 1\nRG s g 1k\nB1 c 0 V=if(V(g)>0,1,-1)\n\
         B2 0 out I=if(V(c)>0,1m,-1m)\nG1 0 out g 0 100u\nR1 out 0 1k\n\
         .hb 1Meg order=127 oversample=32\n.noise V(out) VS list 100k hb\n",
    );
    let one = 2.0 / tau;
    let sum: f64 = (-127..=127)
        .map(|k| comb(&[(0.0, one), (0.5, one)], k))
        .enumerate()
        .map(|(i, z)| {
            let z = (z.0 + if i == 127 { 0.1 } else { 0.0 }, z.1);
            z.0 * z.0 + z.1 * z.1
        })
        .sum();
    let want = fs_libm::sqrt(kt4 * 1e3 * (sum + 1.0));
    assert!((got / want - 1.0).abs() < 1e-2, "{got:e} against {want:e}");
}

/// Decks that `.hb` can take: a modulated amplitude about a fixed threshold, a smooth switch with a
/// coil, many quiet switches, a diode without connection to the small signal.
#[test]
fn good_decks_are_not_refused() {
    let (w, _) = run(
        "* t\nVLO lo 0 SINE(0 1 1Meg)\nVIN in 0 0 AC 1\nB2 p 0 V=(V(lo)-0.5)*(1+V(in))\n\
                      B1 out 0 V=if(V(p)>0,1,0)\nR1 out 0 1k\n.hb 1Meg order=127 oversample=32\n\
                      .ac list 100k hb\n.end\n",
    );
    close(at(&w, "V(out)", 1e5), (0.0, 0.0), 1e-6, "fixed threshold");
    let (_, st) = run(
        "* t\nVI vin 0 10 AC 1\nVC clk 0 SINE(0.5 0.5 1Meg)\nS1 vin sw clk 0 SX\n\
                       L1 sw out 10m Rser=0\nC1 out 0 10u\nRL out 0 50\n\
                       .model SX SW(Ron=10m Roff=100 Vt=0.5 Vh=-0.5)\n.hb 1Meg order=15\n\
                       .ac list 100 hb\n.end\n",
    );
    let open = |n: &String| n.contains("not checked") || n.contains("switches");
    assert!(!st.notes.iter().any(open), "{:?}", st.notes);
    // 16 switches at a low order: few samples are no reason to give up
    let mut text = String::from("* t\n.model SX SW(Ron=5 Roff=1Meg Vt=0)\nVI s 0 DC 1 AC 1\n");
    for k in 0..16 {
        let phase = 3.0 + 22.5 * f64::from(k);
        text += &format!(
            "VC{k} c{k} 0 SINE(0 1 1Meg 0 0 {phase})\nR{k} s p{k} 100\nS{k} p{k} q{k} c{k} 0 SX\n\
             RL{k} q{k} 0 1k\n"
        );
    }
    let (w, _) = run(&(text + ".hb 1Meg order=3\n.ac list 1k hb\n.end\n"));
    let (a, b) = (at(&w, "V(q0)", 1e3), at(&w, "V(q1)", 1e3));
    close(a, b, 0.2, "every switch alike");
    let (_, st) = run(
        "* t\nV1 g 0 SINE(2 5 1Meg)\nVD d 0 12\nRD d m 100\nCD m 0 100n\nM1 m g 0 0 MX\n\
                       .model MX NMOS(VTO=2 KP=50)\nVIN in 0 0 AC 1\nR1 in out 1k\nC1 out 0 1u\n\
                       .hb 1Meg order=15\n.ac list 100 hb\n.end\n",
    );
    assert!(
        !st.notes.iter().any(|n| n.contains("the edges of")),
        "{:?}",
        st.notes
    );
}

/// A capacitor that one switch charges and another one discharges, both by the same control: every
/// part of the period is an exponential, so its answer to a move of the instants is known. A move
/// `dt` leaves the pulse `-[z] dt` and, from there on, the difference of the two slopes of `y` times
/// `dt`. What the lines cut off at an edge (the steps of `z`, the bend of `y`) reaches `z` with a part
/// that falls with the order: a fourth of it with four times the order.
#[test]
fn a_switched_capacitor_is_a_closed_form() {
    let (fs, f0, c) = (1.1e6, 1e6, 200e-12);
    let w0 = std::f64::consts::TAU * f0;
    let rc = 1e3 * 20e-12;
    // (conductance to 5 V, to ground, z / y) with g below and above 0.3
    let off = (1.0 / 50.0, 1.0 / 200.0 + 1.0 / 100_100.0, 100.0 / 100_100.0);
    let on = (1e-5, 1.0 / 200.0 + 1.0 / 130.0, 100.0 / 130.0);
    let tau = |p: (f64, f64, f64)| c / (p.0 + p.1);
    // (it settles in every part: exp(-38) is left)
    let end = |p: (f64, f64, f64)| 5.0 * p.0 / (p.0 + p.1);
    let slope = |p: (f64, f64, f64), y: f64| (end(p) - y) / tau(p);
    let phase = fs_libm::atan(w0 * rc);
    let speed = 0.6 * fs_libm::cos(phase) * w0;
    let edges = [
        (phase / w0, speed, off, on),
        (phase / w0 + 0.5e-6, -speed, on, off),
    ];
    let over = |z: C, w: f64| {
        let m = 1.0 + w * w;
        ((z.0 + w * z.1) / m, (z.1 - w * z.0) / m)
    };
    let moved = over((0.0, -1e3), std::f64::consts::TAU * fs * rc);
    let deck = |ron: &str, order: u32| {
        run(&format!(
            "* t\nVC h 0 SINE(0.3 0.6 1Meg)\nRC h g 1k\nCG g 0 20p\nVB b 0 5\nS2 b y 0 g SY\n\
             RY y 0 200\nS3 z y g 0 SZ\nRZ z 0 100\nCY y 0 200p\n\
             .model SZ SW(Ron={ron} Roff=100k Vt=0.3)\n.model SY SW(Ron=50 Roff=100k Vt=-0.3)\n\
             IRF 0 g AC 1 -90\n.options fs_hbside=9\n.hb 1Meg order={order}\n.ac list {fs} hb\n.end\n"
        ))
    };
    let few = |st: &RunStats| {
        let of = |n: &String| n.starts_with("WARNING") && n.contains("too few harmonics");
        st.notes.iter().any(of)
    };
    // the smaller the resistance, the more: said, never silent
    for (ron, order) in [("0.1", 255), ("0.1", 1023), ("1", 255), ("5", 511)] {
        let (_, st) = deck(ron, order);
        assert!(few(&st), "{ron} {order}: {:?}", st.notes);
    }
    for (order, near) in [(255, 6e-2), (1023, 1.5e-2)] {
        let (w, st) = deck("30", order);
        assert!(few(&st) || near < 2e-2, "{order}: {:?}", st.notes);
        let mut misses = [0.0f64; 2];
        let mut largest = [0.0f64; 2];
        for k in -9..=9 {
            let wk = std::f64::consts::TAU * (fs + f64::from(k) * f0);
            let mut want = [(0.0, 0.0); 2];
            for &(t, speed, a, b) in &edges {
                let e = polar(-f0 / speed, -f64::from(k) * w0 * t);
                let dt = (moved.0 * e.0 - moved.1 * e.1, moved.0 * e.1 + moved.1 * e.0);
                let y = end(a);
                let more = over((slope(a, y) - slope(b, y), 0.0), wk * tau(b));
                let y1 = (tau(b) * more.0, tau(b) * more.1);
                let z = (b.2 * y1.0 - (b.2 - a.2) * y, b.2 * y1.1);
                for (o, x) in want.iter_mut().zip([y1, z]) {
                    o.0 += dt.0 * x.0 - dt.1 * x.1;
                    o.1 += dt.0 * x.1 + dt.1 * x.0;
                }
            }
            for (q, node) in ["y", "z"].into_iter().enumerate() {
                let x = at(&w, &side(node, k), fs);
                eprintln!("{order} {node}@{k}: {x:?} {:?}", want[q]);
                misses[q] = fs_spec::fmax(misses[q], size((x.0 - want[q].0, x.1 - want[q].1)));
                largest[q] = fs_spec::fmax(largest[q], size(want[q]));
            }
        }
        for (miss, top) in misses.iter().zip(&largest) {
            assert!(*miss <= near * top, "{order}: {misses:?} of {largest:?}");
        }
    }
}

/// Conditions through functions that have poles, a cut, a knee or a rule of their own beyond their
/// range: the same as the plain threshold they stand for, and nothing is left open.
#[test]
fn a_condition_through_a_function_counts() {
    let gain = |wave: &str, law: &str| -> Vec<C> {
        let (w, st) = run(&format!(
            "* t\n{wave}B1 o 0 V={law}\nR1 o 0 1k\n.hb 1Meg order=15\n.ac list 100k hb\n.end\n"
        ));
        let open = |n: &String| n.contains("could not be shown");
        assert!(!st.notes.iter().any(open), "{law}: {:?}", st.notes);
        (-1..=1).map(|k| at(&w, &side("o", k), 1e5)).collect()
    };
    let sine = "VG g 0 SINE(0.2 0.9 1Meg 0 0 7) AC 1\n";
    for (law, plain) in [
        ("tan(V(g))>0.5", fs_libm::atan(0.5)),
        ("uplim(V(g),0.5,0.1)>0.3", 0.3),
        ("dnlim(V(g),-0.5,0.1)>-0.3", -0.3),
        ("ln(V(g))>-1", fs_libm::exp(-1.0)),
        ("log10(V(g))>-0.5", fs_libm::pow(10.0, -0.5)),
        ("asin(V(g))>0.4", fs_libm::sin(0.4)),
        ("acos(V(g))>0.4", fs_libm::cos(0.4)),
        ("acosh(V(g))>0.2", fs_libm::cosh(0.2)),
        ("atanh(V(g))>0.5", fs_libm::tanh(0.5)),
        ("(V(g)+2)**(0.5+0.1*V(g))>1.5+0.02*V(g)*0", f64::NAN),
    ] {
        let got = gain(sine, &format!("if({law},1,0)"));
        if plain.is_nan() {
            continue;
        }
        let less = if law.starts_with("acos(") { '<' } else { '>' };
        let want = gain(sine, &format!("if(V(g){less}{plain:.17e},1,0)"));
        for (a, b) in got.iter().zip(&want) {
            close(*a, *b, 1e-9, law);
        }
    }
    // an angle: up at 0.5 rad, down where it jumps from pi to -pi
    let round = "VA a 0 SINE(0 1 1Meg 0 0 7) AC 1\nVB b 0 SINE(0 1 1Meg 0 0 97)\n";
    let got = gain(round, "if(atan2(V(a),V(b))>0.5,1,0)");
    let want = (fs_libm::cos(0.5) + 1.0) / std::f64::consts::TAU;
    close(got[1], (want, 0.0), 1e-9, "atan2");
    // its own value: a turn less at the cut, and the slope of the angle in between, which is 0 in the
    // mean
    let got = gain(round, "atan2(V(a),V(b))");
    close(got[1], (1.0, 0.0), 1e-6, "atan2 itself");
}

/// Where an event has no answer, a small signal that does not reach what decides it still has one.
#[test]
fn a_signal_that_does_not_reach_the_event_is_answered() {
    for (what, wave, law) in [
        // the control turns exactly at its step
        ("turns exactly", "SINE(0 1 1Meg)", "if(V(g)>=1,1,0)"),
        // a steep edge that moves the voltage of a resistor behind it
        (
            "so steep",
            "SINE(0 1 1Meg 0 0 7)",
            "0.5+0.5*tanh(3k*(V(g)-0.3))",
        ),
    ] {
        let deck = |g: &str, x: &str| {
            format!(
                "* t\nVG g 0 {wave}{g}\nVX x 0 0{x}\nRX x y 1k\nCX y 0 100p\n\
                 B2 y 0 I=V(y)*V(g)*1u\nB1 a o I=V(a,o)*({law})\nVA a 0 1\nR1 o 0 1\nR2 y o 1Meg\n\
                 .hb 1Meg order=15\n.ac list 100k hb\n.end\n"
            )
        };
        let (w, st) = run(&deck("", " AC 1"));
        let x = at(&w, "V(y)", 1e5);
        // (the current of VA and R1, 1e-6 of the input, does depend on the edge)
        let told = st.notes.iter().any(|n| n.contains("known roughly only"));
        assert_eq!(told, what == "so steep", "{:?}", st.notes);
        let c = std::f64::consts::TAU * 1e5 * 1e3 * 100e-12;
        let m = 1.0 + c * c;
        close(x, (1.0 / m, -c / m), 2e-3, what);
        match try_text(&deck(" AC 1", ""), ExecTier::T1) {
            Ok(_) => assert!(what != "turns exactly"),
            Err(e) => assert!(e.contains("cannot take b1"), "{e}"),
        }
    }
}

/// A step that switches another element: the gate of a switch is flat on both sides of it, and the
/// slopes at the samples show nothing. Every chain behind the comparator is the pulse
/// itself, `h` high, with the edges of `sin > 0.31`.
#[test]
fn a_comparator_that_drives_another_element_counts() {
    let pi = std::f64::consts::PI;
    let on = fs_libm::asin(0.31) / (2.0 * pi);
    let one = 1.0 / (2.0 * pi * fs_libm::sqrt(1.0 - 0.31 * 0.31));
    let edges = |h: f64| [(on, h * one), (0.5 - on, h * one)];
    let sx = "S1 a o c 0 SX\n.model SX SW(Ron=1 Roff=100Meg Vt=1.5)\n";
    let b1 = "B1 c 0 V=if(V(g)>0.31,3,0)\n";
    let loaded = 3.0 * (1000.0 / 1001.0 - 1000.0 / 100_001_000.0);
    let bridge = 3.0 * (1.0 - 1e-8) / (1.0 + 1e-8 + 1e-3);
    for (name, chain, h) in [
        ("one switch", format!("{b1}{sx}"), loaded),
        ("the switch first", format!("{sx}{b1}"), loaded),
        (
            "half bridge",
            format!("{b1}{sx}S2 0 o 0 c SY\n.model SY SW(Ron=1 Roff=100Meg Vt=-1.5)\n"),
            bridge,
        ),
        (
            "threshold beside the middle",
            format!("{b1}{}", sx.replace("1.5", "0.7")),
            loaded,
        ),
        (
            "smooth switch",
            format!("{b1}{}", sx.replace("1.5", "1.5 Vh=-0.3")),
            loaded,
        ),
        (
            "gate resistor",
            format!("{b1}RG c q 100\nRP q 0 1Meg\n{}", sx.replace("o c", "o q")),
            loaded,
        ),
        (
            "second source",
            format!("{b1}B2 o 0 V=if(V(c)>1.5,3,0)\n"),
            3.0,
        ),
        (
            "three in a row",
            format!(
                "{b1}B2 d 0 V=if(V(c)>1.5,0,3)\nS1 a o 0 d SX\n\
                 .model SX SW(Ron=1 Roff=100Meg Vt=-1.5)\n"
            ),
            loaded,
        ),
        (
            "a switch as the comparator",
            format!("S0 a c g 0 SG\nRC c 0 1k\n.model SG SW(Ron=1 Roff=100Meg Vt=0.31)\n{sx}"),
            loaded,
        ),
    ] {
        // (the higher order takes seconds: where the control of the switch rises over more samples)
        let orders: &[u32] = match name {
            "one switch" | "gate resistor" => &[15, 63],
            _ => &[15],
        };
        for order in orders {
            let (w, _) = run(&format!(
                "* t\nVG g 0 SINE(0 1 1Meg) AC 1\nVCC a 0 3\n{chain}R1 o 0 1k\n\
                 .hb 1Meg order={order} oversample=4\n.options fs_hbside=2\n\
                 .ac list 107k hb\n.end\n"
            ));
            for k in -2..=2 {
                let what = format!("{name} {order} {k}");
                close(
                    at(&w, &side("o", k), 107e3),
                    comb(&edges(h), k),
                    1e-6,
                    &what,
                );
            }
        }
    }
}

/// The same with a resistor and a capacitor at the gate, slower and much faster than a time sample:
/// the output has the pulses of the comparator `RC ln 2` later.
#[test]
fn a_comparator_behind_a_gate_resistor_and_capacitor_counts() {
    let pi = std::f64::consts::PI;
    let on = fs_libm::asin(0.31) / (2.0 * pi);
    let area = 3.0 * (1000.0 / 1001.0 - 1000.0 / 100_001_000.0)
        / (2.0 * pi * fs_libm::sqrt(1.0 - 0.31 * 0.31));
    // (what the lines above the last one do at the gate is missing: 0.7 % here, 0.02 % with order=255)
    for farad in [200e-12, 1e-12] {
        let (w, _) = run(&format!(
            "* t\nVG g 0 SINE(0 1 1Meg) AC 1\nVCC a 0 3\nB1 c 0 V=if(V(g)>0.31,3,0)\n\
             RG c q 100\nCG q 0 {farad}\nS1 a o q 0 SX\n\
             .model SX SW(Ron=1 Roff=100Meg Vt=1.5)\nR1 o 0 1k\n\
             .hb 1Meg order=63 oversample=8\n.options fs_hbside=2\n.ac list 107k hb\n.end\n"
        ));
        let late = 100.0 * farad * std::f64::consts::LN_2;
        for k in -2..=2 {
            let (x, y) = comb(&[(on, area), (0.5 - on, area)], k);
            let (c, s) = polar(1.0, -2.0 * pi * (107e3 + f64::from(k) * 1e6) * late);
            let want = (x * c - y * s, x * s + y * c);
            let what = format!("{farad} {k}");
            close(at(&w, &side("o", k), 107e3), want, 2e-2, &what);
        }
    }
}

/// A node that one switch holds, with a resistor or a diode as the other half and a small capacitance
/// what charges it is over at once when the switch closes, and holds the voltage when it
/// opens.
#[test]
fn a_node_with_one_switch_and_a_small_capacitance_counts() {
    let pi = std::f64::consts::PI;
    let deck = |rest: &str, order: u32| {
        format!(
            "* t\nVvin vin 0 12\nVvc vc 0 0.2 AC 1\nVramp ramp 0 SINE(0 1 100k)\n\
             S1 vin sw vc ramp SX\n{rest}.hb 100k order={order}\n.ac list 1k hb\n.end\n"
        )
    };
    // the area of a pulse, by how long the switch is open
    let one = 1.0 / (2.0 * pi * fs_libm::sqrt(1.0 - 0.04));
    let open = 1e-5 * (0.5 - fs_libm::asin(0.2) / pi);
    let high = 12.0 * (1000.0 / 1010.0 - 1000.0 / 1_001_000.0);
    let half = |farad: f64, order: u32| {
        deck(
            &format!("RL sw 0 1k\nCS sw 0 {farad}\n.model SX SW(Ron=10 Roff=1Meg Vt=0 Vh=0)\n"),
            order,
        )
    };
    for (farad, order) in [(1e-12, 63), (1e-12, 127), (10e-12, 63)] {
        let left = fs_libm::exp(-open / (1e3 * farad));
        let want = 2.0 * one * high * (1.0 - left);
        let (w, _) = run(&half(farad, order));
        let got = size(at(&w, "V(sw)", 1e3));
        assert!(
            (got / want - 1.0).abs() < 1e-2,
            "{farad} {order}: {got} {want}"
        );
    }
    // where the resistor discharges the node as slowly as the lines show, that is said
    for (farad, order) in [(10e-12, 127), (1e-9, 63)] {
        let e = try_text(&half(farad, order), ExecTier::Check).unwrap_err();
        assert!(e.contains("cannot take s1: the charge of a small"), "{e}");
    }
    // a buck converter with a diode: .tran with 10 mV at 1 kHz gives 4.177
    let (w, _) = run(&deck(
        "D1 0 sw DI\nL1 sw out 47u\nC1 out 0 10u\nRL out 0 5\nCS sw 0 100p\n\
         .model SX SW(Ron=50m Roff=1Meg Vt=0 Vh=0)\n\
         .model DI D(IS=1e-9 N=1.5 RS=50m CJO=200p)\n",
        63,
    ));
    let got = size(at(&w, "V(out)", 1e3));
    assert!((got / 4.177 - 1.0).abs() < 1e-2, "{got}");
}

/// Two legs of a full bridge switch at one instant, each by a control of its own, and do not touch
/// each other.
#[test]
fn the_legs_of_a_full_bridge_count_by_themselves() {
    let (w, _) = run("* t\nVvin vin 0 12\nVin in 0 0.1 AC 1\n\
         Vtri tri 0 PULSE(-1 1 0 5u 5u 0 10u)\nEpos sp 0 in tri 1\nEneg sn 0 tri in 1\n\
         S1 vin swp sp 0 SX\nS2 swp 0 sp 0 SY\nS3 vin swn sn 0 SX\nS4 swn 0 sn 0 SY\n\
         L1 swp outp 22u\nL2 swn outn 22u\nC1 outp outn 1u\nRL outp outn 8\n\
         .model SX SW(Ron=50m Roff=1Meg Vt=0 Vh=0)\n.model SY SW(Ron=1Meg Roff=50m Vt=0 Vh=0)\n\
         .hb 100k order=63\n.ac list 1k hb\n.end\n");
    let ((a, b), (c, d)) = (at(&w, "V(outp)", 1e3), at(&w, "V(outn)", 1e3));
    let got = size((a - c, b - d));
    assert!((got / (12.0 * 8.0 / 8.1) - 1.0).abs() < 1e-2, "{got}");
}

/// Noise at the control of the first of two elements in a row reaches the output of the second.
#[test]
fn noise_passes_a_comparator_that_drives_a_switch() {
    let pi = std::f64::consts::PI;
    let one = 1.0 / (2.0 * pi * fs_libm::sqrt(1.0 - 0.31 * 0.31));
    let loaded = 3.0 * (1000.0 / 1001.0 - 1000.0 / 100_001_000.0);
    let (w, _) = run(
        "* t\nVLO lo 0 SINE(0 1 1Meg)\nVC in 0 0 AC 1\nRF in x 10k\nCF x 0 1n\nVCC a 0 3\n\
         B1 c 0 V=if(V(lo)+V(x)>0.31,3,0)\nS1 a o c 0 SX\n\
         .model SX SW(Ron=1 Roff=100Meg Vt=1.5)\nR1 o 0 1k noiseless\n\
         .hb 1Meg order=31 oversample=4\n.noise V(o) VC list 5k hb\n.end\n",
    );
    let rc = 2.0 * pi * 5e3 * 1e-5;
    let gain = 2.0 * loaded * one / fs_libm::sqrt(1.0 + rc * rc);
    let gain_of = w.data[w.columns.iter().position(|c| c == "gain").unwrap()][0];
    assert!((gain_of / gain - 1.0).abs() < 1e-5, "{gain_of} {gain}");
}

/// A condition on a function that rests exactly on its step for a part of the period, and leaves it
/// the plain condition gives the same.
#[test]
fn a_condition_that_rests_on_its_step_counts() {
    let deck = |law: &str| {
        format!(
            "* t\nVG g 0 SINE(0 1 1Meg) AC 1\nB1 o 0 V=if({law},3,0)\nR1 o 0 1k\n\
             .hb 1Meg order=15 oversample=4\n.options fs_hbside=1\n.ac list 107k hb\n.end\n"
        )
    };
    let (want, _) = run(&deck("V(g)>0.31"));
    for law in [
        "max(V(g)-0.31,0)>0",
        "max(V(g),0.31)>0.31",
        "uramp(V(g)-0.31)>0",
        "uramp(V(g)-0.31)**2>0",
        "2*uramp(V(g)-0.31)-min(V(g)-0.31,0)*0>0",
        "min(0.31-V(g),0)<0",
        "limit(V(g),0.31,0.9)>0.31",
        "1-(uramp(V(g)-0.31)<=0)",
        "uramp(uramp(V(g)-0.31))>0",
        "(V(g)-0.31)*u(V(g)-0.31)>0",
    ] {
        match try_text(&deck(law), ExecTier::Check) {
            Ok((w, _)) => {
                for k in -1..=1 {
                    let (n, what) = (side("o", k), format!("{law} {k}"));
                    close(at(&w, &n, 107e3), at(&want, &n, 107e3), 1e-6, &what);
                }
            }
            // (not followed is said)
            Err(e) => assert!(e.contains("cannot take b1"), "{law}: {e}"),
        }
    }
}
