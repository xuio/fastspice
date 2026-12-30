//! `.hb` of circuits without a short way from the operating point: clamps, ideal diodes and
//! sharp limits, started from a transient with the tones at full level, against a settled `.tran`.

use fs_core::{ExecTier, PlanOptions, RunStats, Sim, SimError, plan};
use fs_ir::output::Waveforms;

const PI: f64 = std::f64::consts::PI;

fn try_text(text: &str) -> Result<(Waveforms, RunStats), String> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // (wasm has neither a temporary folder nor process ids)
    let (dir, id) = if cfg!(target_family = "wasm") {
        ("/tmp".into(), 0)
    } else {
        (std::env::temp_dir(), std::process::id())
    };
    let f = dir.join(format!("fs_hbstart_{id}_{n}.net"));
    std::fs::write(&f, text).unwrap();
    let d = fs_front::load(&f, &fs_front::FrontOptions::default()).expect("deck loads");
    std::fs::remove_file(&f).unwrap();
    assert!(!d.has_errors(), "{}", d.render_diagnostics());
    let c = (d.circuits.into_iter().next())
        .map(std::sync::Arc::unwrap_or_clone)
        .unwrap();
    let p = plan(&c, &PlanOptions::default()).map_err(|d| format!("{d:?}"))?;
    let mut w = Waveforms::default();
    let mut sim = Sim::new(&p).unwrap();
    let r = if text.contains("\n.hb") {
        sim.run_hb(ExecTier::T1, &mut w)
    } else {
        sim.run_tran(ExecTier::T1, &mut w)
    };
    match r {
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

fn column<'a>(w: &'a Waveforms, name: &str) -> &'a [f64] {
    let k = (w.columns.iter())
        .position(|c| c.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| panic!("{name} in {:?}", w.columns));
    &w.data[k]
}

/// Line `n` of `1 / long` of a transient's last period, the rows joined by straight lines.
fn line_of(w: &Waveforms, name: &str, long: f64, n: usize) -> (f64, f64) {
    let (t, v) = (&w.scale, column(w, name));
    let end = *t.last().unwrap();
    let many = 1 << 15;
    let mut at = t.partition_point(|x| *x < end - long).max(1) - 1;
    let (mut re, mut im) = (0.0, 0.0);
    for j in 0..many {
        let x = end - long + long * (f64::from(j) + 0.5) / f64::from(many);
        while t[at + 1] < x {
            at += 1;
        }
        let y = v[at] + (v[at + 1] - v[at]) * (x - t[at]) / (t[at + 1] - t[at]);
        let a = 2.0 * PI * n as f64 * x / long;
        re += y * fs_libm::cos(a);
        im -= y * fs_libm::sin(a);
    }
    let by = if n == 0 { 1.0 } else { 2.0 } / f64::from(many);
    (re * by, im * by)
}

fn deck(name: &str) -> String {
    let path = fs_spec::manifest_dir!()
        .join("../../tests/decks")
        .join(name);
    (std::fs::read_to_string(path).unwrap().lines().skip(1))
        .filter(|l| {
            ![".hb", ".tran", ".meas", ".end"]
                .iter()
                .any(|c| l.starts_with(c))
        })
        .map(|l| format!("{l}\n"))
        .collect()
}

/// The lines up to `most` of `name` against `.tran`, to `tol` of the largest.
fn same(
    body: &str,
    (f0, order): (f64, u32),
    tran: &str,
    names: &[&str],
    most: usize,
    tol: f64,
) -> RunStats {
    let (h, st) = run(&format!("* t\n{body}.hb {f0} order={order}\n.end\n"));
    let (t, _) = run(&format!(
        "* t\n{body}.options reltol=1e-6 vntol=1e-10 abstol=1e-15 plotwinsize=0 fs_lrpar=0\n{tran}\n.end\n"
    ));
    let mut worst = (0.0, String::new());
    for name in names {
        let want: Vec<_> = (0..=most).map(|n| line_of(&t, name, 1.0 / f0, n)).collect();
        let top = (want.iter())
            .map(|z| fs_libm::hypot(z.0, z.1))
            .fold(0.0, fs_spec::fmax);
        let own = column(&h, name);
        for (n, z) in want.iter().enumerate() {
            let r = (h.scale.iter())
                .position(|f| (f - n as f64 * f0).abs() < 1e-6 * f0)
                .unwrap();
            let d = fs_libm::hypot(own[2 * r] - z.0, own[2 * r + 1] - z.1) / top;
            if d > worst.0 {
                worst = (d, format!("{name}, line {n}, the largest {top:e}"));
            }
        }
    }
    println!("order {order}: {worst:?}");
    assert!(worst.0 <= tol, "order {order}: {worst:?}");
    st
}

/// A snap-back clamp driven far past its trigger level: the way over the level of the tone has a
/// fold where the clamp turns on.
#[test]
fn a_clamp_that_snaps_back() {
    let body = deck("hb/clamp_snap.net");
    let tran = ".tran 0 4u 3.6u 0.1n";
    let st = same(&body, (5e6, 63), tran, &["V(p)", "I(V1)"], 5, 2e-2);
    let said = |n: &String| n.contains("started from the last period");
    assert!(st.notes.iter().any(said), "{:?}", st.notes);
}

/// 1 kS over 0.1 uV holds a node: no step of Newton's method lands on that slope by itself.
#[test]
fn a_clamp_of_a_microvolt() {
    let body = "V1 in 0 PULSE(0.5 0.1 2u 1u 1u 20u 40u)\nR1 in vc 10k\nC1 vc 0 1n\n\
                B1 0 vc I=limit(300-1000*V(vc),0,100u)\n";
    let tran = ".tran 0 400u 360u 10n";
    for order in [7, 31, 127] {
        same(body, (25e3, order), tran, &["V(vc)"], 5, 2e-2);
    }
}

/// Ideal diodes: the steps do not grow with the order (up to 2100 before).
#[test]
fn ideal_diodes_need_few_steps() {
    let body = deck("devprobe/id_tran.net");
    let tran = ".tran 0 30m 29m 1u";
    for order in [31, 63, 127] {
        let names = ["V(o1)", "V(o2)", "V(o3)"];
        let st = same(&body, (1e3, order), tran, &names, 5, 1e-2);
        assert!(st.iterations < 500, "order {order}: {}", st.iterations);
    }
}

/// An amplifier with output limits without any width: no way has an end there, the point where the
/// equations hold is given with a WARNING.
#[test]
fn a_limit_without_width() {
    let body = "VIN in 0 PULSE(0 1 1u 50n 50n 5u 10u)\n\
                A1 in 0 0 0 0 0 o 0 OTA g=1m iout=20u Rout=10k Cout=10p Vlow=-0.15\n";
    let st = same(body, (1e5, 31), ".tran 0 30u 20u 2n", &["V(o)"], 5, 2e-2);
    let said = |n: &String| n.starts_with("WARNING") && n.contains("without any width");
    assert!(st.notes.iter().any(said), "{:?}", st.notes);
}

/// A two-phase sample-and-hold with feedback runs at half the frequency of its clock (1.528 V there,
/// 1.303 V mean); Newton's method finds the constant 1.5 V in the dead band, which says so.
#[test]
fn a_solution_of_one_period_beside_a_motion_of_two() {
    let body = "VG g 0 SINE(0 1 1Meg 0 0 13)\n\
                BINV inv 0 V=limit(1.5-5*(uramp(V(q)-1.6)-uramp(1.4-V(q))),0.1,2.5)\n\
                S1 inv m g 0 gate\nS2 m q 0 g gate\n.model gate SW(Ron=100 Roff=100Meg Vt=0.15)\n\
                RM m 0 1Meg\nCM m 0 500p\nRQ q 0 1Meg\nCQ q 0 50p\n.save V(inv)\n";
    let said = |st: &RunStats| {
        (st.notes.iter())
            .any(|n| n.starts_with("WARNING: .hb") && n.contains("tone 5.0000000000e5"))
    };
    let (_, st) = run(&format!(
        "* t\n{body}.hb 1Meg order=63 oversample=8\n.end\n"
    ));
    assert!(said(&st), "{:?}", st.notes);
    let (w, st) = run(&format!(
        "* t\n{body}.hb 500k order=255 oversample=8\n.end\n"
    ));
    let v = column(&w, "V(inv)");
    assert!((v[0] - 1.303).abs() < 0.01 && (fs_libm::hypot(v[2], v[3]) - 1.528).abs() < 0.01);
    let quiet = |st: &RunStats| !st.notes.iter().any(|n| n.contains("every two periods"));
    assert!(quiet(&st), "{:?}", st.notes);
    // the time steps of the transient alternate a little, the circuit does not
    let chain = deck("devprobe/bsim4_tran_bc.net");
    let (_, st) = run(&format!("* t\n{chain}.hb 500Meg order=31\n.end\n"));
    let started = |n: &String| n.contains("started from the last period");
    assert!(st.notes.iter().any(started) && quiet(&st), "{:?}", st.notes);
}

/// The transient for a start runs with the sources as `.hb` counts them, not with a supply that is
/// still at 0 V: the result is that of the constant supply (0.864 V beside 0.877 V before). The 2 %
/// by which its time steps alternate are no motion of two periods.
#[test]
fn a_starting_supply_has_its_final_value() {
    let clamp = deck("hb/clamp_snap.net");
    let with = |supply: &str, order: u32| {
        try_text(&format!(
            "* t\nVdd vdd 0 {supply}\n{clamp}Rbias vdd p 10k\n.hb 5Meg order={order}\n.end\n"
        ))
    };
    let q = |supply: &str| {
        let (w, st) = with(supply, 31).unwrap();
        let said = |n: &String| n.contains("started from the last period");
        assert!(st.notes.iter().any(said), "{:?}", st.notes);
        column(&w, "V(q)")[0]
    };
    let want = q("5");
    for supply in [
        "PWL(0 0 1m 5)",
        "PULSE(5 0 1u 1u 1u 1m)",
        "EXP(5 0 0 1m 1m 1m)",
    ] {
        let got = q(supply);
        assert!((got - want).abs() < 1e-6, "{supply}: {got} {want}");
    }
    // (too few harmonics for this clamp: a solution or none, but nothing about two periods)
    if let Err(e) = with("PWL(0 0 1m 5)", 15) {
        assert!(!e.contains("two periods"), "{e}");
    }
}

/// `.hb` says that initial conditions are ignored: they do not set a latch by way of the transient
/// either; `.nodeset` does.
#[test]
fn initial_conditions_do_not_steer_the_start() {
    for (more, want) in [
        ("", 0.0),
        ("\n.ic V(l)=5", 0.0),
        (" IC=5", 0.0),
        ("\n.nodeset V(l)=5", 5.0),
    ] {
        let (w, st) = run(&format!(
            "* t\nV1 in 0 PULSE(0.5 0.1 2u 1u 1u 20u 40u)\nR1 in vc 10k\nC1 vc 0 1n\n\
             B1 0 vc I=limit(300-1000*V(vc),0,100u)\n\
             Bl 0 l I=1m*(2.5+2.5*tanh(5*(V(l)-2.5))-V(l))\nCl l 0 10p{more}\n\
             .hb 25k order=31\n.end\n"
        ));
        let said = |n: &String| n.contains("started from the last period");
        assert!(st.notes.iter().any(said), "{:?}", st.notes);
        let got = column(&w, "V(l)")[0];
        assert!((got - want).abs() < 1e-3, "{more}: {got}");
    }
}

/// The level of port 2 sets a latch that lets port 1 through: with port 1 driven alone it stays off,
/// in the transient for a start too (S21 was 0.038).
#[test]
fn only_the_driven_port_has_its_tone() {
    let (w, st) = run("* t\nV1 vc 0 TONE(5Meg v=1) Rser=10k\nC1 vc 0 1p\n\
         B1 0 vc I=limit(-1000*V(vc)-100,0,100u)\nV2 b 0 TONE(5Meg v=10) Rser=50\n\
         Bl 0 l I=1m*(2.5+2.5*tanh(5*(V(l)+uramp(V(b)-1)-2.5))-V(l))\nCl l 0 10p\n\
         Bg 0 b I=10u*V(l)*V(vc)\n.net V1 V2 hb\n.hb 5Meg order=15\n.end\n");
    let said = |n: &String| n.contains("started from the last period");
    assert!(st.notes.iter().any(said), "{:?}", st.notes);
    let s21 = column(&w, "S21(v1)");
    assert!(fs_libm::hypot(s21[0], s21[1]) < 1e-6, "{s21:?}");
}

/// No solution at the full level of the source (`v = v^2 + sin`): the run ends and says what was tried.
#[test]
fn no_solution_is_said() {
    let e = try_text(
        "* t\nI1 0 a SIN(0 1m 1k)\nR1 a 0 1k\nC1 a 0 1n\nB1 0 a I=1m*V(a)*V(a)\n\
         .hb 1k order=15\n.end\n",
    )
    .expect_err("no solution");
    println!("{e}");
    assert!(
        e.contains("no solution found") && e.contains("also tried from the last period of a .tran"),
        "{e}"
    );
}

/// A diode with a stored charge lets go within a small part of a period, and 1100 further nodes make every way long: the run
/// ends after a second try with more samples and names the voltage whose edge the card cannot follow
/// (minutes for "the work limit is reached").
#[test]
fn a_large_circuit_names_the_edge_that_stops_it() {
    let mut line = String::new();
    let mut at = "out".to_string();
    for i in 0..1100 {
        line += &format!("RL{i} {at} l{i} 10\nCL{i} l{i} 0 1p\n");
        at = format!("l{i}");
    }
    let e = try_text(&format!(
        "* t\nV1 src 0 SIN(0 47 3meg)\nD1 src out D1\nD2 m out D2\nD3 0 src D3\nD4 0 m D4\n\
         Rm m 0 1meg\nC1 out 0 1.64u\nR1 out 0 7.55\n\
         .model D1 D(Is=7.67e-15 N=1.18 Rs=1.62 Cjo=5.01p Tt=83.1n)\n\
         .model D2 D(Is=1.19e-15 N=1.04 Rs=0.131 Cjo=35.1p)\n\
         .model D3 D(Is=1.42e-11 N=1.47 Rs=0.148 Cjo=15.4p)\n\
         .model D4 D(Is=6.14e-13 N=1.33 Rs=0.0592 Cjo=114p)\n{line}RLE {at} 0 1k\n\
         .hb 3meg order=15\n.end\n"
    ))
    .expect_err("no solution");
    println!("{e}");
    assert!(
        e.contains("no solution found: V(") && e.contains("follow no edge below"),
        "{e}"
    );
}
