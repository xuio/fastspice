//! switch-crossing location (`.options fs_swloc`): a free hard switch
//! that closes into a node without a capacitive path to ground jumps it at the crossing; the
//! located crossing plus the order-1 jump step make the sampled peak the converged one.
mod common;

/// `fastspice -b --stats` on `tests/decks/swpeak/<name>.net` with `.options plotwinsize=0
/// <opts>` (the peak is a single sample: no output compression): (meas `pk`, stats `swlocs`).
fn pk(name: &str, opts: &str) -> (f64, u64) {
    let src = common::root().join(format!("tests/decks/swpeak/{name}.net"));
    let text = std::fs::read_to_string(&src).unwrap_or_else(|e| panic!("{}: {e}", src.display()));
    let (title, rest) = text.split_once('\n').unwrap();
    let text = format!("{title}\n.options plotwinsize=0 {opts}\n{rest}");
    let r = common::try_run_text(name, &text, &["--stats"]).unwrap_or_else(|e| panic!("{e}"));
    let pk = common::meas_lines(r.log.lines())
        .into_iter()
        .find(|(n, _)| n == "pk")
        .unwrap_or_else(|| panic!("{name}: no pk in\n{}", r.log))
        .1;
    let swlocs = r
        .stats
        .split("\"swlocs\": ")
        .nth(1)
        .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("{name}: no swlocs in stats"));
    (pk, swlocs)
}

/// swr_ramp: S1 closes from a 1 V/us ramp into L1 to ground; analytic peak v(b) = v(a)(tc) =
/// 33.37 V (tc = 33.37 us). Without the location the sample after the jump sits 24.1 V high.
#[test]
fn swloc_converges_the_ramp_peak() {
    // default jump step maxstep/10: the sample sits within the jump step's slope error
    let (on, n) = pk("swr_ramp", "fs_swloc=1");
    assert_eq!(n, 1, "one located crossing");
    assert!((on - 33.37).abs() < 0.2, "pk {on} vs analytic 33.37");
    // the default is fs_swloc=1
    assert_eq!(pk("swr_ramp", ""), (on, n), "default = fs_swloc=1");
    // a shorter jump step converges to the analytic peak
    let (on, n) = pk("swr_ramp", "fs_swloc=1 fs_swlocj=4");
    assert_eq!(n, 1, "one located crossing");
    assert!(
        (on - 33.37).abs() < 0.05,
        "pk {on} vs analytic 33.37 (fs_swlocj=4)"
    );
    let (off, n) = pk("swr_ramp", "fs_swloc=0");
    assert_eq!(n, 0);
    assert!(off < 30.0, "fs_swloc=0 keeps the unlocated sample ({off})");
}

/// swpeak_free: S1 closes into L1 (L/Ron = 1 ns) from v(a) = 9.99 V held by C1: the true peak
/// is v(a) at the crossing (9.99 V); unlocated the sample reads 9.16 V.
#[test]
fn swloc_converges_the_free_node_peak() {
    let (on, n) = pk("swpeak_free", "fs_swloc=1");
    assert_eq!(n, 1, "one located crossing");
    // within 0.1 V: the step floor around the located crossing (`swloc_hj * 1e-4`)
    // bounds how closely the steps home in on it (9.92 V at the floor, 9.96 V without)
    assert!((on - 9.99).abs() < 0.1, "pk {on} vs true 9.99");
    let (off, _) = pk("swpeak_free", "fs_swloc=0");
    assert!(off < 9.5, "fs_swloc=0 keeps the unlocated sample ({off})");
}

// Flips a retry still holds. Every expected value below is the converged one: fastspice at
// maxstep 0.5..1 ns, reltol 1e-5 and LTspice 17.2.4 at 1..2 ns agree to 0.3 % (peak) and 0.2 %
// (average). LTspice's default run is itself far off on the peaks (2.06 A of 9.99 A on `SIN`); the
// located crossing is on purpose closer to the converged answer than LTspice.

/// Converged peak and average of `sc_multi`.
const MULTI: (f64, f64) = (10.037, 0.09912);
const SIN: &str = "Vc c 0 SIN(0 1 100k)";
const TRI: &str = "Vc c 0 PULSE(-1 1 0 5u 5u 0 10u)";
const EXP: &str = "Vp p 0 PULSE(0 1 0 10n 10n 5u 10u)\nRp p c 1k\nCp c 0 1n";

/// 10 V through a 1 ohm switch into 10 nF with a 100 ohm bleed, plus `more`; the switch
/// threshold is 0.5 V with hysteresis `vh`.
fn switched_cap(ctl: &str, vh: &str, more: &str) -> String {
    format!(
        "{ctl}\nV1 a 0 10\nS1 a b c 0 SX\nC1 b 0 10n\nR1 b 0 100\n{more}\
         .model SX SW(Ron=1 Roff=1e9 Vt=0.5 Vh={vh})\n.tran 200u\n\
         .meas pk MAX -I(V1) FROM=20u TO=200u\n.meas av AVG -I(V1) FROM=20u TO=200u\n"
    )
}

struct Run {
    log: String,
    stats: String,
}

impl Run {
    fn new(name: &str, body: &str, opts: &str) -> Run {
        let text = format!("* {name}\n.options plotwinsize=0 {opts}\n{body}.end\n");
        let r = common::try_run_text(name, &text, &["--stats"]).unwrap_or_else(|e| panic!("{e}"));
        Run {
            log: r.log,
            stats: r.stats,
        }
    }
    fn meas(&self, name: &str) -> f64 {
        common::meas_lines(self.log.lines())
            .into_iter()
            .find(|(n, _)| n == name)
            .unwrap_or_else(|| panic!("no {name} in\n{}", self.log))
            .1
    }
    fn stat(&self, name: &str) -> u64 {
        self.stats
            .split(&format!("\"{name}\": "))
            .nth(1)
            .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| panic!("no {name} in stats"))
    }
    /// `name` is within `tol` (relative) of `want`.
    fn near(&self, deck: &str, name: &str, want: f64, tol: f64) {
        let x = self.meas(name);
        assert!((x / want - 1.0).abs() < tol, "{deck}: {name} {x} vs {want}");
    }
}

/// A sine is concave where it rises through the threshold, so it crosses before
/// its chord and the located retry still held the flip. 1.0.4: peak 1.326 A, average 55.5 mA;
/// LTspice 2.064 A, 47.4 mA; converged 9.987 A, 42.80 mA.
#[test]
fn a_flip_the_retry_still_holds_is_located_again() {
    let r = Run::new("sc_sin", &switched_cap(SIN, "0", ""), "");
    r.near("sc_sin", "pk", 9.987, 0.05);
    r.near("sc_sin", "av", 0.04280, 0.03);
}

/// Other controls, hysteresis, several switches in one step; the average also needs the rows on
/// the two sides of the flip unsmoothed (1.0.4 on the linear `sc_tri`: +23 %).
#[test]
fn curved_hysteretic_and_multiple_flips_converge() {
    let same = "S2 b e c 0 SX\nC2 e 0 3n\nR2 e 0 200\n";
    // three switches with three close crossings
    let multi = "Vd d 0 SIN(0.02 1 100k)\nS2 a e d 0 SX\nC2 e 0 3n\nR2 e 0 200\n\
                 Ve g 0 SIN(-0.03 1 100k)\nS3 a f g 0 SY\nC3 f 0 5n\nR3 f 0 100\n\
                 .model SY SW(Ron=2 Roff=1e9 Vt=0.5 Vh=0)\n";
    for (name, body, pk, av) in [
        ("sc_tri", switched_cap(TRI, "0", ""), 9.9945, 0.034556),
        ("sc_exp", switched_cap(EXP, "0", ""), 9.9326, 0.059347),
        ("sc_sin_hp", switched_cap(SIN, "0.2", ""), 9.988, 0.042281),
        ("sc_exp_hp", switched_cap(EXP, "0.2", ""), 9.9326, 0.059348),
        ("sc_same2", switched_cap(SIN, "0", same), 9.9875, 0.061762),
        ("sc_multi", switched_cap(SIN, "0", multi), MULTI.0, MULTI.1),
    ] {
        let r = Run::new(name, &body, "");
        r.near(name, "pk", pk, 0.05);
        r.near(name, "av", av, 0.03);
        // the bound per flip (`swloc_loc_max(1)` = 24, the first location included), and no
        // crawl: hysteresis takes the most (about 5 per flip, 1.4 times the points)
        let (n, more) = (r.stat("swlocs"), r.stat("swloc_relocs"));
        assert!(more <= 23 * n, "{name}: {more} relocations of {n} flips");
        let off = Run::new(name, &body, "fs_swloc=0").stat("points");
        let on = r.stat("points");
        assert!(on < 3 * off, "{name}: {on} points, {off} without");
    }
}

/// A sine that just passes the threshold is located, one that ends just below it never flips and
/// costs nothing; a smooth switch (`Vh` < 0) has no flip.
#[test]
fn a_touching_control_does_not_crawl() {
    let top = "Vc c 0 SIN(0 0.505 100k)";
    let r = Run::new("sc_top", &switched_cap(top, "0", ""), "");
    r.near("sc_top", "pk", 9.9993, 0.05);
    r.near("sc_top", "av", 0.014247, 0.06);
    for (name, ctl, vh) in [
        ("sc_touch", "Vc c 0 SIN(0 0.4999 100k)", "0"),
        ("sc_sin_hn", SIN, "-0.2"),
    ] {
        let body = switched_cap(ctl, vh, "");
        let (on, off) = (
            Run::new(name, &body, ""),
            Run::new(name, &body, "fs_swloc=0"),
        );
        assert_eq!(on.stat("swlocs"), 0, "{name}");
        assert_eq!(on.stat("points"), off.stat("points"), "{name}");
        assert_eq!(on.meas("av"), off.meas("av"), "{name}");
    }
    // a threshold equal to a constant control: the switch flips on rounding noise at every
    // step, the rate limit holds the location back
    let chat = "Vd d 0 SIN(0.02 1 100k)\nS3 a f d c SY\nC3 f 0 5n\nR3 f 0 100\n\
                .model SY SW(Ron=2 Roff=1e9 Vt=0.02 Vh=0)\n";
    let body = switched_cap(SIN, "0", chat);
    let (on, off) = (
        Run::new("sc_chat", &body, ""),
        Run::new("sc_chat", &body, "fs_swloc=0"),
    );
    let (n, m) = (on.stat("points"), off.stat("points"));
    assert!(n < 8 * m, "sc_chat: {n} points, {m} without the location");
}

/// A switch that moves its own control (relaxation oscillator, 7 V to 1 V): the candidate control
/// does not show the crossing. 1.0.4: `rm` 18.7 % low, LTspice 27.7 % low.
#[test]
fn a_self_controlled_flip_is_located() {
    let body = "V1 a 0 10\nR1 a b 10k\nC1 b 0 1n IC=0\nS1 b 0 b 0 SX\n\
                .model SX SW(Ron=100 Roff=1e9 Vt=4 Vh=3)\n.tran 0 200u 0 uic\n\
                .meas pk MAX V(b) FROM=20u TO=200u\n.meas rm RMS I(C1) FROM=20u TO=200u\n";
    let r = Run::new("relax", body, "");
    r.near("relax", "pk", 6.9999, 1e-3);
    r.near("relax", "rm", 0.0046127, 0.02);
}

/// A buck whose switch the sine drives: 1.0.4 peak inductor current 1.3 % high, LTspice 2.7 % low.
#[test]
fn a_sine_driven_buck_converges() {
    let body = format!(
        "{SIN}\nV1 a 0 12\nS1 a sw c 0 SX\nD1 0 sw DX\nL1 sw o 22u\nC1 o 0 10u IC=0\nR1 o 0 2\n\
         .model DX D(Is=1e-12 N=1 Rs=10m Cjo=100p)\n\
         .model SX SW(Ron=50m Roff=1e6 Vt=0.3 Vh=0)\n.tran 500u\n\
         .meas pk MAX I(L1) FROM=300u TO=500u\n.meas av AVG V(o) FROM=300u TO=500u\n"
    );
    let r = Run::new("bk_sin", &body, "");
    r.near("bk_sin", "pk", 2.8682, 2e-3);
    r.near("bk_sin", "av", 4.3390, 1e-3);
}

/// A switch cuts a charged cable's discharge current in L1. Nothing but the inductor's
/// default damping (`Rpar = L * 1e12` = 20 kohm, as in LTspice) can take the current over, so
/// the exact answer of the circuit as written is a spike of `I0 * 20k` (about 650 kV) that decays
/// with 1 ps and whose area is `L * I0`. The spike is kept. The row before the flip must not take
/// a part of it: the output smoothing did that when the flip was located only after that row was
/// accepted, and drew the spike over the whole step before it (area 12 and 18 times `L * I0`).
#[test]
fn a_cut_inductor_draws_the_exact_impulse() {
    for (td, tf) in [("103.44n", "3.1n"), ("106.14n", "1n"), ("102.12n", "1.7n")] {
        let body = format!(
            "C1 q 0 10n IC=10k\nS1 q a g 0 SX\nR1 a n 100.5\nL1 n 0 20n\n\
             Vg g 0 PULSE(0 5 {td} 1n {tf} 1u 10u)\n\
             .model SX SW(Ron=0.2 Roff=1G Vt=2 Vh=0.1)\n.tran 0 2.5u 0 2n uic\n\
             .meas i0 FIND I(L1) AT=1.1u\n.meas i1 FIND I(L1) AT=2u\n.meas pk MIN V(n)\n\
             .meas area INTEG V(n) FROM=1.1u TO=2u\n"
        );
        let r = Run::new("cut_l", &body, "");
        let di = r.meas("i1") - r.meas("i0");
        r.near(td, "area", 20e-9 * di, 0.05);
        let peak = r.meas("pk") / (di * 20e3);
        assert!(
            (0.5..1.01).contains(&peak),
            "{td}: peak {peak} of I0 * Rpar"
        );
    }
}

/// Switches driven through 100 ns gate edges at the default maxstep (400 us). The step
/// lengths of a located flip follow the step it lies in; scaled by maxstep alone they were longer
/// than the edge, each flip was taken from the start of its step, and the boost lost 8 ns of its
/// 4 us on-time (mean inductor current 0.36 % low). Converged (maxstep 100 ns and below): 0.69312 A
/// and 8.3188 V.
#[test]
fn a_flip_inside_a_gate_edge_is_timed_within_the_edge() {
    let f = common::root().join("tests/decks/analytic/boost_sync.net");
    let r = common::try_run_text("boost_sync", &std::fs::read_to_string(f).unwrap(), &[])
        .unwrap_or_else(|e| panic!("{e}"));
    let m = common::meas_lines(r.log.lines());
    let get = |n: &str| m.iter().find(|(k, _)| k == n).unwrap().1;
    assert!((get("iavg") / 0.69312 - 1.0).abs() < 3e-4, "{m:?}");
    assert!((get("vavg") / 8.3188 - 1.0).abs() < 1e-4, "{m:?}");
}

/// The first step of a run is accepted without the step rules: a switch that flips in it switched
/// at its end, up to 10 ns late here, whatever `fs_swlocj` was (the gap for `fs_bloc`).
/// The crossing times are exact: the control is a straight line.
#[test]
fn a_flip_in_the_first_step_is_located() {
    let mut bad = Vec::new();
    for k in 0..24 {
        let u = fs_analysis::draw::uniform("swfirst", &[&k]);
        // the control reaches it at 0.2 .. 30 ns; the first step is about 10 ns
        let th = 0.2e-6 * fs_libm::pow(150.0, u);
        let (ctl, vt, vh) = match k % 4 {
            // closes; all sources 0 at t = 0 but the supply
            0 => ("PWL(0 0 1m 1)", th, 0.0),
            1 => ("PWL(0 0 1m 1)", th / 2.0, th / 2.0),
            // opens, from a solved operating point
            2 => ("PWL(0 1 1m 0)", 1.0 - th, 0.0),
            // the supply is the same ramp: the operating point is found by inspection
            _ => ("PWL(0 0 1m 1)", th, 0.0),
        };
        let (supply, half) = match k % 4 {
            3 => ("PWL(0 0 1m 1)", th / 2.0),
            _ => ("1", 0.5),
        };
        for (opt, tol) in [("", 0.55), ("fs_swlocj=6", 0.02)] {
            let deck = format!(
                "* first\nVr r 0 {ctl}\nV1 a 0 {supply}\nS1 a out r 0 SX\nR1 out 0 1k\n\
                 .model SX SW(Ron=1m Roff=1e9 Vt={vt:.15e} Vh={vh:.15e})\n\
                 .options plotwinsize=0 fs_meassmooth=0 numdgt=15 measdgt=12 {opt}\n\
                 .tran 0 1m\n.meas tran edge WHEN V(out)={half:e}\n.end\n"
            );
            let r = common::try_run_text("swfirst", &deck, &[]).unwrap_or_else(|e| panic!("{e}"));
            let line = r.log.lines().find(|l| l.starts_with("edge:")).unwrap();
            let t: f64 = line.rsplit_once("AT ").unwrap().1.trim().parse().unwrap();
            let want = th * 1e-3;
            // a jump step is no longer than the time since the start; WHEN reads its middle
            if (t - want).abs() > tol * want + 2e-12 {
                bad.push(format!("{k} {opt}: {t:e}, not {want:e}"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
