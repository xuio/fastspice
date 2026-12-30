//! `.tran ... steady` end to end: the run ends at its steady state, never before one.
mod common;

use common::{Run, meas_lines, real, try_run_text};

const BUCK: &str = "Vin vin 0 12
Vg gate 0 PULSE(0 5 0 100n 100n 4.9u 10u)
S1 vin sw gate 0 SWH
S2 sw 0 0 gate SWL
L1 sw out 100u
C1 out 0 10u
R1 out 0 {R}
.param R=5
.model SWH SW(Ron=10m Roff=100meg Vt=2.5 Vh=0)
.model SWL SW(Ron=10m Roff=100meg Vt=-2.5 Vh=0)
.options plotwinsize=0 numdgt=15
";
const T: f64 = 1e-5;

fn run(name: &str, cards: &str, args: &[&str]) -> Run {
    let text = format!("* {name}\n{cards}\n.end\n");
    try_run_text(name, &text, args).unwrap()
}

fn message(r: &Run) -> String {
    let l = (r.log.lines()).find(|l| l.contains("Steady state:") || l.contains("lt:tran:steady"));
    l.unwrap_or_else(|| panic!("no message in {}", r.log))
        .to_string()
}

fn meas(r: &Run, name: &str) -> f64 {
    let v = meas_lines(r.log.lines());
    v.iter()
        .find(|(n, _)| n == name)
        .unwrap_or_else(|| panic!("{name}: {}", r.log))
        .1
}

fn end(r: &Run) -> f64 {
    *real(&r.plots[0], "time").last().unwrap()
}

/// Mean and RMS of a column over the last `span` of the run.
fn tail(r: &Run, col: &str, span: f64) -> [f64; 2] {
    let (t, y) = (real(&r.plots[0], "time"), real(&r.plots[0], col));
    let m = fs_analysis::cycles::metrics(t, y, end(r) - span, end(r));
    [m.mean, m.rms]
}

#[test]
fn the_window_is_the_steady_state_and_starts_at_zero() {
    let card = "\n.meas tran va AVG V(out)\n.meas tran t1 WHEN V(out)=1 RISE=1";
    let w = run("win", &format!("{BUCK}.tran 20m steady{card}"), &[]);
    let m = message(&w);
    assert!(
        m.contains("stopped at") && m.contains("last 10 periods"),
        "{m}"
    );
    // ten whole periods on an axis that starts at 0, as LTspice's
    let t = real(&w.plots[0], "time");
    assert!(
        t[0] == 0.0 && (end(&w) - 10.0 * T).abs() < 1e-12,
        "{:e}",
        end(&w)
    );
    // `.meas` sees this window only: the start-up crossing is not in it
    assert!(!w.log.lines().any(|l| l.starts_with("t1:")), "{}", w.log);
    let full = run("winf", &format!("{BUCK}.tran 20m"), &[]);
    let truth = tail(&full, "v(out)", 10.0 * T);
    assert!((meas(&w, "va") - truth[0]).abs() < 1e-3 * truth[0]);
    for col in ["v(out)", "i(l1)"] {
        let (a, b) = (tail(&w, col, 10.0 * T), tail(&full, col, 10.0 * T));
        for (a, b) in a.iter().zip(&b) {
            assert!((a - b).abs() <= 1e-3 * b.abs(), "{col}: {a} {b}");
        }
    }
}

#[test]
fn nodiscard_is_the_full_run_up_to_the_stop() {
    let n = run("nod", &format!("{BUCK}.tran 20m steady nodiscard"), &[]);
    let f = run("nodf", &format!("{BUCK}.tran 20m"), &[]);
    assert!(end(&n) < 5e-3, "{:e}", end(&n));
    // the breakpoint at the end is the only difference
    for col in ["time", "v(out)", "i(l1)", "v(sw)"] {
        let (a, b) = (real(&n.plots[0], col), real(&f.plots[0], col));
        let k = real(&n.plots[0], "time").partition_point(|&t| t < end(&n) - 0.5 * T);
        assert!(k > 1000 && a[..k] == b[..k], "{col}");
    }
}

/// The transformer's DC current decays over 25 mains periods and more; two periods look
/// the same long before it is gone.
#[test]
fn a_slow_part_holds_the_stop_back() {
    let card = "V1 a 0 SIN(0 325 50)\nR1 a b 20\nL1 b 0 10\nR2 b c 1k\nD1 c d D\nC1 d 0 10u\n\
                R3 d 0 10k\n.model D D(Is=1n N=1.8 Rs=0.1)\n.options plotwinsize=0 numdgt=15\n";
    let s = run("slow", &format!("{card}.tran 0 14 0 200u steady"), &[]);
    let f = run("slowf", &format!("{card}.tran 0 14 0 200u"), &[]);
    let m = message(&s);
    assert!(m.contains("stopped at"), "{m}");
    let peak = 0.15;
    for (a, b) in tail(&s, "i(l1)", 0.2).iter().zip(tail(&f, "i(l1)", 0.2)) {
        assert!((a - b).abs() <= 1e-3 * peak, "{a} {b}: {m}");
    }
}

#[test]
fn no_early_stop_without_proof() {
    for (name, cards, why) in [
        // a load step comes later; a slow part of 10 s in a run of 20 ms
        ("time", "B1 out 0 I=if(time>15m,1,0)\n", "reads `time`"),
        (
            "hid",
            "R9 out z 10meg\nC9 z 0 1u\n.ic V(z)=5.5\n",
            "V(z) drifts",
        ),
        (
            "beat",
            "I2 out 0 SIN(0 0.5 1234.5)\n",
            "no usable common multiple",
        ),
        ("pwl", "I2 out 0 PWL(0 0 1 1)\n", "I2 changes up to the end"),
    ] {
        let r = run(name, &format!("{BUCK}{cards}.tran 20m steady wait"), &[]);
        let m = message(&r);
        assert!(
            m.contains("NOTICE") && m.to_lowercase().contains(&why.to_lowercase()),
            "{m}"
        );
        assert_eq!(end(&r), 20e-3, "{name}");
        assert_eq!(real(&r.plots[0], "time")[0], 0.0);
    }
    // a jump on the way: the rows begin after it, and the log says so
    let hid = "R9 out z 10meg\nC9 z 0 1u\n.ic V(z)=5.5\n";
    let r = run("hidj", &format!("{BUCK}{hid}.tran 20m steady"), &[]);
    let m = message(&r);
    for w in [
        "no early stop",
        "rows kept from",
        "did not stay",
        "steady wait turns this off",
    ] {
        assert!(m.contains(w), "{w}: {m}");
    }
    assert!((15e-3..20e-3).contains(&end(&r)), "{}", end(&r));
    // a rectifier with about 50 points per period: the time step is what differs
    let rect = "V1 a 0 SIN(0 20 50)\nD1 a b D\nL1 b c 50m Rser=0.5\nD2 0 b D\nC1 c 0 4700u\n\
                R1 c 0 50\n.model D D(Is=1n N=1.5 Rs=20m)\n.options plotwinsize=0 numdgt=15\n";
    let r = run("rect", &format!("{rect}.tran 0 6 0 steady"), &[]);
    assert!(
        message(&r).contains("a smaller maximum time step"),
        "{}",
        message(&r)
    );
    let r = run("rectf", &format!("{rect}.tran 0 6 0 50u steady"), &[]);
    assert!(message(&r).contains("stopped at"), "{}", message(&r));
    // no period at all
    let r = run(
        "rc",
        "V1 a 0 1\nR1 a b 1k\nC1 b 0 1n ic=0\n.tran 1m steady",
        &[],
    );
    assert!(
        message(&r).contains("no period to compare"),
        "{}",
        message(&r)
    );
    assert_eq!(end(&r), 1e-3);
}

#[test]
fn a_run_goes_past_its_last_event() {
    let step = "I2 out 0 PWL(0 0 5m 0 5.001m 1)\n";
    let r = run(
        "ev",
        &format!("{BUCK}{step}.tran 20m steady nodiscard"),
        &[],
    );
    assert!(end(&r) > 5.2e-3 && end(&r) < 19e-3, "{}", message(&r));
    let i = tail(&r, "i(l1)", 10.0 * T)[0];
    assert!((i - 2.2).abs() < 0.02, "{i}");
}

#[test]
fn an_oscillator_has_its_own_clock() {
    let vdp = "C1 v 0 1u\nL1 v 0 1m\nB1 v 0 I=V(v)*V(v)*V(v)*10m-V(v)*10m\n.ic V(v)=10m\n\
               .options plotwinsize=0 numdgt=15\n";
    let r = run("vdp", &format!("{vdp}.tran 0 200m 0 2u steady"), &[]);
    let m = message(&r);
    assert!(m.contains("stopped at"), "{m}");
    // 10 periods of 2 pi sqrt(LC)
    assert!(
        (end(&r) / (20.0 * std::f64::consts::PI * 31.623e-6) - 1.0).abs() < 0.2,
        "{m}"
    );
}

#[test]
fn step_points_stop_on_their_own_and_jobs_change_nothing() {
    let cards =
        format!("{BUCK}.step param R list 5 20\n.tran 20m steady\n.meas tran va AVG V(out)");
    let a = run("step", &cards, &["--jobs", "1"]);
    let b = run("step", &cards, &["--jobs", "2"]);
    let c = run("step", &cards, &["--mode", "check"]);
    assert_eq!(
        a.log
            .lines()
            .filter(|l| l.contains("Steady state:"))
            .count(),
        2
    );
    for o in [&b, &c] {
        assert_eq!(a.plots.len(), o.plots.len());
        for (p, q) in a.plots.iter().zip(&o.plots) {
            for col in ["time", "v(out)", "i(l1)"] {
                assert_eq!(real(p, col), real(q, col), "{col}");
            }
        }
    }
}

#[test]
fn sstol_sets_the_tolerance() {
    let stop = |tol: &str| {
        end(&run(
            "tol",
            &format!("{BUCK}.options sstol={tol}\n.tran 20m steady nodiscard"),
            &[],
        ))
    };
    assert!(stop("0.01") < stop("1e-4"));
    for bad in ["0", "0.5", "-1"] {
        let text = format!("* bad\n{BUCK}.options sstol={bad}\n.tran 1m steady\n.end\n");
        let e = try_run_text("bad", &text, &[]);
        assert!(e.err().unwrap().contains("sstol"));
    }
}

/// A resonator with Q = 1000 (318 periods) and a detector, driven at its resonance.
const HIGHQ: &str = "V1 s 0 SINE(0 1 10Meg)\nRS s s1 50\nCK s1 t 1p\nL1 t l1 1u Rser=0\n\
                     R1 l1 0 62.8m\nC1 t 0 251.8p\nD1 t det DDET\nCD det 0 10p\nRD det 0 10Meg\n\
                     .model DDET D(IS=1e-9 N=1.05 CJO=0.3p VJ=0.5 M=0.4)\n.save V(t) V(det)\n\
                     .options plotwinsize=0 numdgt=15\n";
/// V(det) of [`HIGHQ`] from tests/decks/hb/expect/hd_highq.json (own harmonic solver).
const HIGHQ_DET: f64 = 2.07776762903;

fn checks(r: &Run) -> Vec<String> {
    let l = r.log.lines();
    l.filter(|l| l.contains("lt:tran:steady") && !l.contains("no early stop"))
        .map(str::to_string)
        .collect()
}

/// The number that follows `after`.
fn number(m: &str, after: &str) -> f64 {
    let s = &m[m.find(after).unwrap_or_else(|| panic!("{after}: {m}")) + after.len()..];
    let s = s.split_whitespace().next().unwrap();
    s.parse().unwrap_or_else(|_| panic!("{after}: {s}: {m}"))
}

#[test]
fn a_result_that_depends_on_the_step_says_so() {
    let go = |name: &str, h: f64, opt: &str| {
        let tran = format!("{HIGHQ}{opt}.tran 0 1.2m 0 {h:e} steady\n.meas tran d AVG V(det)");
        run(name, &tran, &[])
    };
    let free = ".options fs_lrpar=0\n";
    let r = go("hq100", 1e-9, free);
    let c = checks(&r);
    let err = 100.0 * (meas(&r, "d") / HIGHQ_DET - 1.0);
    assert!(err > 30.0, "{err}");
    assert!(c.len() == 1 && c[0].starts_with("WARNING"), "{c:?}");
    // time constants of 300 and 1000 periods: no size is made up
    assert!(
        c[0].contains("the size of the error cannot be told"),
        "{c:?}"
    );
    // the advice is a step with which the result is right, and no message then
    let h = number(&c[0], "maximum time step of ");
    let r = go("hqadv", h, free);
    let err = 100.0 * (meas(&r, "d") / HIGHQ_DET - 1.0);
    assert!(
        err.abs() < 1.0 && checks(&r).is_empty(),
        "{err} {h}: {}",
        r.log
    );
    assert!(
        message(&r).contains("showed no error above"),
        "{}",
        message(&r)
    );
}

#[test]
fn a_result_that_depends_on_the_default_damping_names_the_inductor() {
    let go = |name: &str, l: &str, opt: &str| {
        let deck = HIGHQ.replace("1u Rser=0", l);
        let tran = format!("{deck}{opt}.tran 0 1.2m 0 0.15n steady");
        checks(&run(name, &tran, &[]))
    };
    // the circuit does not settle again within the check, so the step is not checked
    let c = go("dmp", "1u Rser=0", "");
    assert!(c[0].starts_with("WARNING"), "{c:?}");
    assert!(c.len() == 2 && c[1].contains("was not checked"), "{c:?}");
    assert!(
        c[0].to_lowercase().contains("inductor l1,") && c[0].contains("fs_lrpar=0"),
        "{c:?}"
    );
    // turned off, or the user's own value: nothing to say
    assert!(go("dmpoff", "1u Rser=0", ".options fs_lrpar=0\n").is_empty());
    assert!(go("dmpown", "1u Rser=0 Rpar=1Meg", "").is_empty());
}

/// The checks run after the result is complete: they change nothing in it.
#[test]
fn the_checks_leave_the_result_alone() {
    // a tenth of the Q and 50 points per period
    let deck = HIGHQ
        .replace("62.8m", "628m")
        .replace("RD det 0 10Meg", "RD det 0 1Meg");
    let full = run("alnf", &format!("{deck}.tran 0 200u 0 2n"), &[]);
    let r = run(
        "aln",
        &format!("{deck}.tran 0 200u 0 2n steady nodiscard"),
        &[],
    );
    assert!(!checks(&r).is_empty(), "{}", r.log);
    assert!(end(&r) < 150e-6);
    let t = real(&r.plots[0], "time");
    let k = t.partition_point(|&t| t < end(&r) - 0.5e-7);
    for col in ["time", "v(t)", "v(det)"] {
        let (a, b) = (real(&r.plots[0], col), real(&full.plots[0], col));
        assert!(k > 1000 && a[..k] == b[..k], "{col}");
    }
    // the same in both tiers, and with tstop right after the kept window
    let c = run(
        "alnc",
        &format!("{deck}.tran 0 200u 0 2n steady nodiscard"),
        &["--mode", "check"],
    );
    assert_eq!(checks(&r), checks(&c));
    let near = format!("{deck}.tran 0 {:e} 0 2n steady nodiscard", end(&r) + 2e-7);
    let n = run("alnn", &near, &[]);
    assert_eq!(real(&n.plots[0], "v(t)"), real(&r.plots[0], "v(t)"));
    assert_eq!(checks(&n).len(), checks(&r).len(), "{}", n.log);
}

/// Supplies, filters and converters: a long time constant alone is no reason for a message, nor is
/// the rest of a drift after a jump, 4 uV per period in a ripple of 38 uV on 5.7 V (`ofilt`).
#[test]
fn no_message_on_ordinary_circuits() {
    let rect = "V1 a 0 SIN(0 20 50)\nD1 a b D\nL1 b c 50m Rser=0.5\nD2 0 b D\nC1 c 0 4700u\n\
                R1 c 0 50\n.model D D(Is=1n N=1.5 Rs=20m)\n.options plotwinsize=0 numdgt=15\n\
                .tran 0 6 0 50u steady";
    let filter = "V1 a 0 PULSE(0 12 0 10n 10n 0.99u 2u)\nR1 a b 0.1\nL1 b c 10u\nC1 c d 22u\n\
                  R2 d 0 5m\nL2 c e 1u\nC2 e 0 10u\nR3 e 0 3\n.options plotwinsize=0 numdgt=15\n\
                  .tran 0 4m 0 20n steady";
    for (name, cards) in [
        ("obuck", format!("{BUCK}.tran 20m steady")),
        ("obuckf", format!("{BUCK}.tran 0 20m 0 50n steady")),
        ("orect", rect.to_string()),
        ("ofilt", filter.to_string()),
    ] {
        let r = run(name, &cards, &[]);
        assert!(message(&r).contains("stopped at"), "{}", message(&r));
        assert!(checks(&r).is_empty(), "{name}: {:?}", checks(&r));
    }
}

/// A source without a positive frequency has its event too. V = sin(90 deg) up to 150 ms,
/// then exp(-1000 (t - 150 ms)); and a sine of -1 kHz that starts at 150 ms.
#[test]
fn a_late_source_without_a_frequency_is_an_event() {
    let deck = |late: &str| {
        format!(
            "Vclk clk 0 SINE(0 1 1k)\nVlate out 0 {late}\nR1 out 0 1k\nR2 clk 0 1k\n\
             .options plotwinsize=0 numdgt=15\n.tran 0 250m 0 5u steady\n\
             .meas tran low MIN V(out)\n.meas tran pp PP V(out)"
        )
    };
    let r = run("late0", &deck("SINE(0 1 0 150m 1000 90)"), &[]);
    let m = message(&r);
    assert!(
        m.contains("stopped at") && meas(&r, "low").abs() < 1e-3,
        "{m}"
    );
    let r = run("lateneg", &deck("SINE(0 1 -1k 150m)"), &[]);
    let m = message(&r);
    assert!(
        m.contains("stopped at") && (meas(&r, "pp") - 2.0).abs() < 1e-3,
        "{m}"
    );
    // it grows for ever: never steady
    let r = run("grows", &deck("SINE(0 1m 0 10m -1 90)"), &[]);
    let m = message(&r);
    assert!(
        m.contains("no early stop") && m.contains("changes up to the end"),
        "{m}"
    );
}

/// A wave that is still on its way in a delay shows nowhere, so with a delay longer than the
/// periods looked at the run ended before it arrived: 0 V at the end of the cable. The settled values
/// follow from the echoes; the delays are whole periods, 10 MHz.
#[test]
fn a_wave_on_its_way_is_not_steady() {
    let rms = |amplitude: f64| amplitude / 2f64.sqrt();
    let line = |card: &str| format!("Vs s 0 SINE(0 1 10Meg)\nRs s a 50\n{card}\nRl b 0 1T\n");
    let coax = "\n.model c W MODELTYPE=RLGC N=1 Lo=250n Co=100p";
    for (name, cards, delay, want) in [
        ("t", line("T1 a 0 b 0 Z0=50 Td=6u"), 6e-6, rms(1.0)),
        // (45 periods: just above the 41 after which it stopped)
        ("t45", line("T1 a 0 b 0 Z0=50 Td=4.5u"), 4.5e-6, rms(1.0)),
        (
            "w",
            line(&format!("W1 a 0 b 0 N=1 L=1200 RLGCMODEL=c{coax}")),
            6e-6,
            rms(1.0),
        ),
        // y = u + y(t - 6u) / 2
        (
            "b",
            "Vs a 0 SINE(0 1 10Meg)\nB1 b 0 V=V(a)+0.5*delay(V(b),6u)\nR1 b 0 1k\n".into(),
            6e-6,
            rms(2.0),
        ),
    ] {
        let stop = 40.0 * delay;
        let card = format!(
            "{cards}.options plotwinsize=0 reltol=1e-4\n.tran 0 {stop:e} 0 1n steady\n.meas tran v RMS V(b)"
        );
        let r = run(&format!("way{name}"), &card, &[]);
        let m = message(&r);
        assert!(m.contains("stopped at"), "{name}: {m}");
        let v = meas(&r, "v");
        assert!(
            (v / want - 1.0).abs() < 5e-3,
            "{name}: {v} instead of {want}: {m}"
        );
        // a run too short for it says why it is not steady
        let card = card.replace(
            &format!(".tran 0 {stop:e}"),
            &format!(".tran 0 {:e}", 5.0 * delay),
        );
        let m = message(&run(&format!("short{name}"), &card, &[]));
        assert!(
            m.contains("no early stop")
                && m.contains("too few periods")
                && m.contains("the longest delay of the circuit is"),
            "{name}: {m}"
        );
    }
}

/// A synchronous boost whose output voltage swings in slowly.
const BOOST: &str = "Vin in 0 5
Vg g 0 PULSE(0 1 0 10n 10n 4.99u 10u)
L1 in sw 47u Rser=20m
S1 sw 0 g 0 SA
S2 sw out 0 g SB
C1 out 0 100u Rser=5m
R1 out 0 50
.model SA SW(Ron=10m Roff=1Meg Vt=0.5 Vh=-0.1)
.model SB SW(Ron=10m Roff=1Meg Vt=-0.5 Vh=-0.1)
.options plotwinsize=0 numdgt=15
";

/// The computed settled state is the one waiting finds, after a small part of the periods, and
/// the log says that it was computed and how to turn that off.
#[test]
fn a_computed_state_is_the_one_waiting_finds() {
    let w = run("jw", &format!("{BOOST}.tran 0 50m 0 100n steady wait"), &[]);
    let j = run("jj", &format!("{BOOST}.tran 0 50m 0 100n steady jump"), &[]);
    let (mw, mj) = (message(&w), message(&j));
    assert!(!mw.contains("computed"), "{mw}");
    assert!(
        mj.contains("was computed, not waited for") && mj.contains("steady wait turns this off"),
        "{mj}"
    );
    let (a, b) = (number(&mw, "after "), number(&mj, "periods on, "));
    assert!(b < 0.4 * a, "{a} {b}");
    for col in ["v(out)", "i(l1)"] {
        for (x, y) in tail(&w, col, 10.0 * T).iter().zip(tail(&j, col, 10.0 * T)) {
            assert!((x - y).abs() < 1e-3 * x.abs(), "{col} {x} {y}");
        }
    }
    // it is what `steady` does by itself; `nodiscard` keeps its promise of every row
    let p = run("jp", &format!("{BOOST}.tran 0 50m 0 100n steady"), &[]);
    let n = run(
        "jn",
        &format!("{BOOST}.tran 0 50m 0 100n steady nodiscard"),
        &[],
    );
    assert_eq!(real(&p.plots[0], "v(out)"), real(&j.plots[0], "v(out)"));
    assert!(!message(&n).contains("computed"), "{}", message(&n));
    // the kept window starts at 0 and holds ten periods
    let t = real(&j.plots[0], "time");
    assert!(t[0] == 0.0 && (end(&j) / T - 10.0).abs() < 1e-6);
}

/// Jumps are a function of the circuit alone: the same bits from every tier and number of jobs.
#[test]
fn computed_states_have_the_same_bits_everywhere() {
    let cards = BOOST.replace("out 0 50", "out 0 {R}")
        + ".param R=50\n.step param R list 30 50\n.tran 0 50m 0 100n steady jump";
    let a = run("jb", &cards, &["--jobs", "1"]);
    assert_eq!(a.log.matches("was computed").count(), 2, "{}", a.log);
    for args in [["--jobs", "2"], ["--mode", "check"], ["--mode", "ref"]] {
        let b = run("jb", &cards, &args);
        for (p, q) in a.plots.iter().zip(&b.plots) {
            for col in ["time", "v(out)", "i(l1)"] {
                assert_eq!(real(p, col), real(q, col), "{col} {args:?}");
            }
        }
    }
}

/// Two circuits with two settled states each. A path left out by a jump could hide the overshoot
/// that decides between them: a jump before it ends in the wrong one.
#[test]
fn a_jump_does_not_leave_out_the_overshoot_that_decides() {
    let sw = "D1 0 sw DX\nL1 sw out 10u Rser=20m\n.model DX D(Is=1e-8 N=1.1 Rs=20m Cjo=100p)\n\
              .model SX SW(Ron=20m Roff=1Meg Vt=0.5 Vh=-0.1)\n.options plotwinsize=0 numdgt=15\n";
    // the start-up overshoot switches a second load on, which then stays
    let latch = format!(
        "Vin in 0 12\nVg g 0 PULSE(0 1 0 10n 10n 810n 2u)\nS1 in sw g 0 SX\n{sw}\
         C1 out 0 220u Rser=5m\nS2 out l2 out 0 SH\nRl2 l2 0 1\nRl out 0 10\n\
         .model SH SW(Ron=10m Roff=1Meg Vt=4.15 Vh=1.15)\n"
    );
    // a load of constant power behind a source resistance: up, or stuck low
    let power = format!(
        "Vin in 0 12\nVg g 0 PULSE(0 1 0 10n 10n 990n 2u)\nRin in ii 1.5\nCi ii 0 47u Rser=10m\n\
         S1 ii sw g 0 SX\n{sw}C1 out 0 100u Rser=30m\n\
         B1 out 0 I=if(V(out)>1,min(16/max(V(out),1),16),16*max(V(out),0))\n"
    );
    for (name, cards, right) in [("jlatch", latch, 4.388), ("jpower", power, 4.077)] {
        let j = run(name, &format!("{cards}.tran 0 12m 0 10n steady jump"), &[]);
        let f = run(name, &format!("{cards}.tran 0 5m 4.98m 10n"), &[]);
        let (a, b) = (tail(&j, "v(out)", 2e-5)[0], tail(&f, "v(out)", 2e-5)[0]);
        let m = message(&j);
        assert!(m.contains("was computed"), "{name}: {m}");
        assert!(
            (b / right - 1.0).abs() < 5e-3 && (a / b - 1.0).abs() < 2e-3,
            "{name}: {a} {b} {m}"
        );
    }
}

/// A clamp the first periods do not show: the computed state lies above it, where the circuit has
/// no solution. The run goes back and waits.
#[test]
fn a_computed_state_without_a_solution_is_given_up() {
    let cards = "V1 a 0 PULSE(0 1 0 1u 1u 4u 10u)\nR1 a b 1k\nC1 b 0 1u\n\
                 B1 b 0 I=if(V(b)>0.3,0.05*(V(b)-0.3),0)\n\
                 B2 x 0 V=if(V(b)>0.4,if(V(x)>0.5,0,1),0)\nR2 x 0 1k\n\
                 .options plotwinsize=0 numdgt=15\n.tran 0 20m 0 200n";
    let j = run("jnosol", &format!("{cards} steady jump"), &[]);
    let w = run("jnosol", &format!("{cards} steady wait"), &[]);
    let (a, b, m) = (
        tail(&j, "v(b)", 1e-5)[0],
        tail(&w, "v(b)", 1e-5)[0],
        message(&j),
    );
    assert!(m.contains("a computed state did not hold"), "{m}");
    assert!((a / b - 1.0).abs() < 1e-3 && b < 0.31, "{a} {b}");
}

/// Where nothing can be computed the run waits as before, with the reason.
#[test]
fn without_a_law_it_only_waits() {
    let bits = |r: &Run| real(&r.plots[0], "v(b)").to_vec();
    for (name, cards, why) in [
        (
            "jline",
            "V1 a 0 PULSE(0 1 0 1u 1u 4u 10u)\nT1 a 0 b 0 Z0=50 Td=1u\nR1 b 0 60\nC1 b 0 1n\n\
             .options plotwinsize=0 numdgt=15\n.tran 0 10m 0 200n",
            "a wave on its way",
        ),
        (
            "jres",
            "V1 a 0 PULSE(0 1 0 1u 1u 4u 10u)\nR1 a b 1k\nR2 b 0 1k\n\
             .options plotwinsize=0 numdgt=15\n.tran 0 10m 0 200n",
            "no capacitor and no coil",
        ),
        (
            "jfast",
            "V1 a 0 PULSE(0 1 0 1u 1u 4u 10u)\nR1 a b 1k\nC1 b 0 10n\n\
             .options plotwinsize=0 numdgt=15\n.tran 0 10m 0 200n",
            "nothing computed",
        ),
        // the count goes on beside a slow part that alone could be computed
        (
            "jcount",
            "V1 a 0 PULSE(0 1 0 1u 1u 4u 10u)\nR1 a b 1k\nC1 b 0 1u\n\
             A1 a 0 0 0 0 0 q 0 COUNTER cycles=700\nR2 q 0 1k\n\
             .options plotwinsize=0 numdgt=15\n.tran 0 6m 0 200n",
            "counts on from period to period",
        ),
    ] {
        let j = run(name, &format!("{cards} steady jump"), &[]);
        let w = run(name, &format!("{cards} steady wait"), &[]);
        let m = message(&j);
        assert!(m.contains("only waited") && m.contains(why), "{name}: {m}");
        assert_eq!(bits(&j), bits(&w), "{name}");
    }
}
