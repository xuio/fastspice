//! Stepped `.hb` runs (docs/USER-GUIDE.md 4.8): each point starts from the solution of the one
//! before, a point without a solution is marked and the sweep goes on. The same outputs for
//! every `--jobs`: e2e_jobs.rs.

mod common;
use fs_out::plot::Plot;
use fs_spec::OutputTimeout as _;
use std::process::Command;

struct Out {
    code: Option<i32>,
    plots: Vec<Plot>,
    /// Of `<deck>.wave.raw`.
    waves: Vec<Plot>,
    log: String,
    stderr: String,
}

fn run(name: &str, text: &str) -> Out {
    run_twice(name, text, None)
}

/// [`run`]; `then`: the deck of a second run in the same folder, whose outputs are returned.
fn run_twice(name: &str, text: &str, then: Option<&str>) -> Out {
    let dir = std::env::temp_dir().join(format!("fs-e2e-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    let run = |text: &str| {
        std::fs::write(&deck, text).unwrap();
        Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .arg(&deck)
            .output_timeout()
            .expect("spawn fastspice")
    };
    let mut o = run(text);
    if let Some(text) = then {
        assert!(deck.with_extension("wave.raw").exists());
        o = run(text);
    }
    let read = |ext: &str| std::fs::read(deck.with_extension(ext)).unwrap_or_default();
    let plots = |ext: &str| fs_out::raw::read_raw(&read(ext)).map_or(Vec::new(), |f| f.plots);
    let r = Out {
        code: o.status.code(),
        plots: plots("raw"),
        waves: plots("wave.raw"),
        log: fs_out::log::decode_log(&read("log")),
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
    };
    std::fs::remove_dir_all(&dir).ok();
    r
}

/// `x^2 - x + a sin = 0`: a solution exists only up to a = 1/4.
fn square(amplitudes: &str) -> String {
    format!(
        "* t\nV1 in 0 SINE(0 {{a}} 1Meg)\nB1 out 0 I=V(out)*V(out)-V(out)+V(in)\n\
         .step param a list {amplitudes}\n.hb 1Meg order=31\n\
         .meas hb mean FIND V(out) AT=0\n.end\n"
    )
}

/// Mean of `(1 - sqrt(1 - 4 a sin)) / 2`.
fn square_mean(a: f64) -> f64 {
    let n = 4096;
    let x = |k: usize| {
        let s = a * fs_libm::sin(std::f64::consts::TAU * k as f64 / n as f64);
        (1.0 - (1.0 - 4.0 * s).sqrt()) / 2.0
    };
    (0..n).map(x).sum::<f64>() / n as f64
}

#[test]
fn hb_a_failed_point_is_marked_and_the_sweep_goes_on() {
    let r = run("hbfail", &square("0.1 0.2 0.22 0.3 0.4"));
    assert_eq!(r.code, Some(1), "{}", r.stderr);
    assert_eq!(r.plots.len(), 5, "{}", r.stderr);
    for (p, a) in r.plots.iter().zip([0.1, 0.2, 0.22, 0.3, 0.4]) {
        let out = common::complex(p, "v(out)");
        assert_eq!(out.len(), 32);
        if a > 0.25 {
            assert!(out.iter().all(|z| z.0.is_nan() && z.1.is_nan()));
            assert_eq!(common::complex(p, "frequency")[1].0, 1e6);
        } else {
            let (got, want) = (out[0].0, square_mean(a));
            assert!((got - want).abs() < 1e-6 * want, "{a}: {got} {want}");
        }
    }
    let line = "WARNING: .hb: no solution at .step a=0.3, all its values are NaN: ";
    for text in [&r.stderr, &r.log] {
        assert_eq!(text.matches("no solution at .step").count(), 2, "{text}");
        assert!(text.contains(line), "{text}");
    }
    assert!(r.stderr.contains("failed at 2 of 5 steps"), "{}", r.stderr);
    println!("{}", r.log);
}

/// Largest difference of V(b) between the points of a sweep and runs of each alone.
fn sweep_against_single(name: &str, values: &[f64], deck: impl Fn(&str, &str) -> String) -> f64 {
    let list: Vec<String> = values.iter().map(f64::to_string).collect();
    let step = format!(".step param a list {}", list.join(" "));
    let all = run(name, &deck("{a}", &step));
    assert_eq!(all.code, Some(0), "{}", all.stderr);
    assert_eq!(all.plots.len(), values.len());
    let mut worst = 0.0f64;
    for (p, a) in all.plots.iter().zip(&list) {
        let one = run(&format!("{name}1"), &deck(a, ""));
        let (x, y) = (
            common::complex(p, "v(b)"),
            common::complex(&one.plots[0], "v(b)"),
        );
        assert_eq!(x.len(), y.len());
        let top = y
            .iter()
            .fold(0.0f64, |m, z| fs_spec::fmax(m, z.0.abs() + z.1.abs()));
        for (x, y) in x.iter().zip(&y) {
            let d = (x.0 - y.0).abs() + (x.1 - y.1).abs();
            worst = fs_spec::fmax(worst, d / top);
        }
    }
    assert!(!all.stderr.contains("more than one solution"), "{name}");
    println!("{name}: largest difference to a cold start: {worst:.1e}");
    worst
}

/// The start changes the work, not the result beyond Newton's tolerance: over the level, over
/// the frequency, and with another number of harmonics at each point (other matrix sizes).
#[test]
fn hb_a_neighbours_solution_as_the_start_gives_the_same_result() {
    let deck = |level: &str, f: &str, order: &str, step: &str| {
        format!(
            "* t\nV1 in 0 SINE(0 {level} {f})\nR1 in a 50\nD1 a 0 DX\nD2 0 b DX\nR2 a b 10\n\
             C1 b 0 100p\nR3 b 0 1k\n.model DX D(IS=1e-12 N=1.05 CJO=4p TT=2n RS=1)\n\
             {step}\n.hb {f} order={order}\n.end\n"
        )
    };
    let levels = [0.2, 0.3, 0.5, 1.0, 1.5, 2.0, 3.0, 5.0, 7.0, 10.0];
    let level = sweep_against_single("hbl", &levels, |a, s| deck(a, "10Meg", "31", s));
    let f = [1e6, 3e6, 1e7, 3e7, 1e8];
    let freq = sweep_against_single("hbf", &f, |a, s| deck("5", a, "31", s));
    let orders = [15.0, 63.0, 64.0, 127.0];
    let order = sweep_against_single("hbo", &orders, |a, s| deck("5", "10Meg", a, s));
    assert!(level < 1e-6 && freq < 1e-6 && order < 1e-6);
}

/// A tone that passes through a multiple of the other one: other lines and other axes at that
/// point alone (2 kHz has one period with 1 kHz), and no jump in the numbers.
#[test]
fn hb_a_sweep_through_a_common_period_is_each_point_alone() {
    let deck = |f: &str, step: &str| {
        format!(
            "* t\nV1 l 0 SINE(0.4 0.5 1k)\nV2 k l SINE(0 0.3 {f})\nR1 k a 1k\nD1 a b DX\n\
             R3 b 0 2k\nC3 b 0 50n\n.model DX D(IS=1e-12)\n{step}\n\
             .hb 1k {f} order=7 maxorder=9\n.end\n"
        )
    };
    // (3:2, then 0.6 mHz beside twice the frequency, exactly on it, and 5:2)
    let f = [1500.0, 1950.0, 1999.9994, 2000.0, 2000.0006, 2050.0, 2500.0];
    let worst = sweep_against_single("hbrel", &f, |a, s| deck(a, s));
    assert!(worst < 1e-6);
}

/// The same with elements that switch in a jump: over the threshold (the pulse width) and the
/// temperature, where the neighbour's solution has other samples on.
#[test]
fn hb_a_sweep_over_hard_switches_is_each_point_alone() {
    let deck = |vt: &str, cards: &str| {
        format!(
            "* t\nVC g 0 SINE(0 1 1Meg)\nV1 in 0 5\nS1 in s g 0 SX\nDI 0 s DZ\nL1 s b 10u Rser=1\n\
             C1 b 0 100n\nR1 b x 10 tc=4m\nD1 x 0 DX\nW1 b y VS SY\nR2 y 0 100\nR3 g h 1k\nVS h 0 0.1\n\
             .model SX SW(Ron=0.2 Roff=1Meg Vt={vt})\n.model SY CSW(Ron=1 Roff=1Meg It=0.3m)\n\
             .model DZ D(Ron=0.2 Roff=1Meg Vfwd=0.4)\n.model DX D(IS=1e-12 N=1.05 RS=1)\n\
             {cards}\n.hb 1Meg order=63\n.end\n"
        )
    };
    let vt = [-0.9, -0.5, 0.0, 0.01, 0.2, 0.4];
    let level = sweep_against_single("hbsw", &vt, |a, s| deck(a, s));
    let temp = [-40.0, 0.0, 27.0, 85.0, 125.0];
    let temp = sweep_against_single("hbst", &temp, |a, s| {
        let a = if s.is_empty() { a } else { "-40 0 27 85 125" };
        deck("0.2", &format!(".temp {a}"))
    });
    assert!(level < 1e-6 && temp < 1e-6);
}

/// Every kind of element whose power is known, also in a subcircuit.
const POWER: &str = "* t\nV1 in 0 SINE(0.7 {a} 1Meg)\nVCC cc 0 3\nR1 in b 100\n\
    Q1 c b e NX\nR2 cc c 1k\nR3 e 0 50\nM1 d c 0 0 MX W=20u L=2u\nR4 cc d 2k\n\
    J1 cc d s JX\nR5 s 0 5k\nX1 c x sub\nC1 x 0 20p\nL1 x y 1u\nG1 y 0 d 0 1u\nR6 y 0 1k\n\
    E1 z 0 s 0 0.5\nR7 z cc 1k\nB1 z 0 I=1m*tanh(V(s))\n\
    .subckt sub a b\nD1 a b DX\nR1 b 0 10k\n.ends\n\
    .model NX NPN(IS=1e-15 BF=80 CJE=2p CJC=1p TF=0.3n RB=20)\n.model MX NMOS(VTO=1 KP=50u)\n\
    .model JX NJF(VTO=-2 BETA=1m CGS=1p)\n.model DX D(IS=1e-14 CJO=3p RS=2)\n";

fn meas(log: &str, name: &str) -> f64 {
    let at = |l: &&str| l.starts_with(&format!("{name}:"));
    let l = log
        .lines()
        .find(at)
        .unwrap_or_else(|| panic!("no {name} in {log}"));
    let v = l.split('=').next_back().unwrap();
    let v = v.split([' ', '(']).find(|t| !t.is_empty()).unwrap();
    v.parse().unwrap_or_else(|_| panic!("{l}"))
}

/// `P(..)`: per line the powers into all elements of a circuit add up to nothing (Tellegen), and
/// the mean power of the waveform is the sum over the lines.
#[test]
fn hb_powers_add_up_and_the_table_shows_them() {
    let all = "P(V1)+P(VCC)+P(R1)+P(Q1)+P(R2)+P(R3)+P(M1)+P(R4)+P(J1)+P(R5)\
               +P(X1)+P(C1)+P(L1)+P(G1)+P(R6)+P(E1)+P(R7)+P(B1)";
    let r = run(
        "hbpower",
        &format!(
            "{POWER}.param a=0.4\n.options numdgt=15\n.hb 1Meg order=40 wave\n\
             .print hb V(c) P(V1) P(R2) {{10*log10(P(Q1)/1m)}}\n\
             .meas hb s0 FIND {all} AT=0\n.meas hb s1 FIND {all} AT=1Meg\n\
             .meas hb s2 FIND {all} AT=2Meg\n.meas hb q0 FIND P(Q1) AT=0\n\
             .meas tran p1 AVG -V(in)*I(V1)\n.meas tran p2 AVG V(cc,c)*I(R2)\n\
             .meas tran top MAX V(in)\n.end\n"
        ),
    );
    println!("{}", r.log);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let q0 = meas(&r.log, "q0");
    assert!(q0 > 1e-4, "{q0}");
    for s in ["s0", "s1", "s2"] {
        let v = meas(&r.log, s);
        assert!(v.abs() < 1e-6 * q0, "{s}: {v} of {q0}");
    }
    let sum = |name: &str| -> f64 {
        let head = format!("sum of {name} over all lines: ");
        let l = r.log.lines().find_map(|l| l.strip_prefix(&head));
        l.unwrap_or_else(|| panic!("{name}"))
            .trim()
            .parse()
            .unwrap()
    };
    for (name, tran, sign) in [("P(V1)", "p1", -1.0), ("P(R2)", "p2", 1.0)] {
        let (got, want) = (sum(name), sign * meas(&r.log, tran));
        assert!(
            (got - want).abs() < 1e-3 * want.abs(),
            "{name}: {got} {want}"
        );
    }
    assert!((meas(&r.log, "top") - 1.1).abs() < 1e-6);
    // the waveforms: one period, the source exactly as written
    let w = &r.waves[0];
    let (t, v) = (common::real(w, "time"), common::real(w, "v(in)"));
    assert!(r.waves.len() == 1 && t.len() >= 257 && t[t.len() - 1] == 1e-6);
    for (t, v) in t.iter().zip(v) {
        let want = 0.7 + 0.4 * fs_libm::sin(std::f64::consts::TAU * 1e6 * t);
        assert!((v - want).abs() < 1e-6, "{t}: {v} {want}");
    }
}

/// One waveform per point of a sweep, `.four` on it, and nothing of it left by the next run.
#[test]
fn hb_waveforms_of_a_sweep_and_what_is_refused() {
    let deck = |hb: &str| format!("{POWER}.step param a list 0.1 0.4\n{hb}\n.end\n");
    let r = run(
        "hbwave",
        &deck(".hb 1Meg 1.5Meg order=5 wave\n.four 0.5Meg V(in)"),
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!((r.plots.len(), r.waves.len()), (2, 2));
    for w in &r.waves {
        let t = common::real(w, "time");
        assert!((t[t.len() - 1] - 2e-6).abs() < 1e-18);
    }
    assert!(r.log.contains("Fourier components of V(in)"), "{}", r.log);
    let (with, without) = (deck(".hb 1Meg wave=3u"), deck(".hb 1Meg"));
    let r = run_twice("hbwave2", &with, Some(&without));
    assert!(r.waves.is_empty() && r.plots.len() == 2, "{}", r.stderr);
    for (hb, want) in [
        (".hb 1Meg 1.234567Meg wave", "no common period"),
        (".hb 1Meg wave=1", "more than 200000"),
        (".hb 1Meg wave=-1", "not a time above 0"),
        (".hb 1Meg\n.print hb", ".print hb without an item"),
    ] {
        let r = run("hbwave3", &deck(hb));
        assert!(
            r.code != Some(0) && r.stderr.contains(want),
            "{hb}: {}",
            r.stderr
        );
    }
    let r = run(
        "hbwave4",
        &deck(".hb 1Meg\n.print hb V(nowhere) P(X9.R1) V(in)"),
    );
    assert!(
        r.stderr
            .contains("V(nowhere) is left out: there is no v(nowhere)"),
        "{}",
        r.stderr
    );
    assert!(r.stderr.contains("P(X9.R1) is left out"), "{}", r.stderr);
    // inside a subcircuit a current is a column only when it is saved
    let r = run("hbwave6", &deck(".hb 1Meg\n.print hb P(X1.R1)"));
    assert!(
        r.stderr
            .contains("P(X1.R1) is left out: there is no i(1:r1)"),
        "{}",
        r.stderr
    );
    let items = ".hb 1Meg\n.save V(x) I(1:R1)\n.print hb P(X1.R1) P(1:R1) V(x)**2/10k";
    let r = run("hbwave7", &deck(items));
    let sum = |n: &str| {
        r.log
            .matches(&format!("sum of {n} over all lines: "))
            .count()
    };
    assert_eq!(
        (sum("P(X1.R1)"), sum("P(1:R1)")),
        (2, 2),
        "{} {}",
        r.stderr,
        r.log
    );
    // a current through a `.global` node is no port's
    let global = "\n.global cc\nX2 c sub2\n.subckt sub2 a\nR1 a cc 1k\n.ends";
    let r = run(
        "hbwave8",
        &deck(&format!(".hb 1Meg\n.print hb P(X1) P(X2){global}")),
    );
    assert!(
        r.stderr.contains("P(X2) is left out: P(X2): there is"),
        "{}",
        r.stderr
    );
    assert!(!r.stderr.contains("P(X1)"), "{}", r.stderr);
    let r = run("hbwave5", &deck(".op\n.print hb V(in)"));
    assert!(
        r.stderr.contains("the deck has no .hb card"),
        "{}",
        r.stderr
    );
}

/// What `.hb` takes for a source that ends, and ignored initial conditions: once per deck.
#[test]
fn hb_a_source_that_ends_is_told_once_per_deck() {
    let deck = "* t\nV1 in 0 SINE(0 0.5 1Meg)\nR1 in a 1k\nD1 a s DX\nV2 s 0 PWL(0 0 1u {v})\n\
                C1 a 0 10p\n.model DX D(IS=1e-14)\n.ic V(a)=1\n.step param v list 1 2 3\n\
                .hb 1Meg order=31\n.end\n";
    let r = run("hbends", deck);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let count = |w: &str| r.log.lines().filter(|l| l.contains(w)).count();
    let end = "is a PWL without REPEAT FOREVER: it counts as its final value 1 V (as in .tran \
               after its end) (.step v=1)";
    assert_eq!(count(end), 1, "{}", r.log);
    assert_eq!(count("counts as its final value"), 1, "{}", r.log);
    assert_eq!(count(".ic V(a) ignored"), 1, "{}", r.log);
}

/// A line that only a later point has is in the log with its point, once, also a NOTICE; one that
/// differs from an earlier one only in its numbers is not said again.
#[test]
fn hb_a_notice_of_a_later_point_is_kept() {
    let deck = "* t\nV1 in 0 SINE(0 0.5 1Meg)\nR1 in a 1k\nD1 a s DX\nV2 s 0 PWL(0 0 1u {v})\n\
                C1 a 0 10p\nB1 b 0 V=if(V(a)>0,ddt(1u*V(in)),0)\nR2 b 0 1k\n.model DX D(IS=1e-14)\n\
                .step param v list 0 5 6\n.hb 1Meg order=31\n.end\n";
    let r = run("hblater", deck);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let lines = |t: &str, w: &str| -> Vec<String> {
        t.lines()
            .filter(|l| l.contains(w))
            .map(String::from)
            .collect()
    };
    let l = lines(&r.log, "counts as its final value");
    assert_eq!(l.len(), 1, "{}", r.log);
    assert!(
        l[0].contains("final value 5 V") && l[0].ends_with("(.step v=5; 1 of 3 points)"),
        "{l:?}"
    );
    assert!(
        lines(&r.stderr, "counts as its final value").is_empty(),
        "{}",
        r.stderr
    );
    assert_eq!(
        lines(&r.log, "b1: ddt() in an arm of if() runs on").len(),
        1,
        "{}",
        r.log
    );
}

/// A condition on `temp` is one arm per run, that of the temperature of the step.
#[test]
fn hb_the_temperature_of_the_step_picks_the_arm() {
    let r = run(
        "hbarm",
        "* t\nV1 a 0 SINE(0 1 1Meg)\nB1 o 0 V=if(temp>0&temp<100,delay(V(a),250n),V(a))\nR1 o 0 1k\n\
         .step temp list -40 27 150\n.hb 1Meg order=3\n.end\n",
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.plots.len(), 3);
    // sin, and a quarter of a period later -cos
    for (p, want) in (r.plots.iter()).zip([(0.0, -1.0), (-1.0, 0.0), (0.0, -1.0)]) {
        let v = common::complex(p, "v(o)")[1];
        assert!((v.0 - want.0).abs() + (v.1 - want.1).abs() < 1e-9, "{v:?}");
    }
}

/// A swept tone is the fixed one where the sweep comes to it, whatever the sweep's rounding: one
/// line with both sources on it, no refusal and no beat.
#[test]
fn hb_a_swept_tone_meets_a_fixed_one() {
    for (step, tone, at) in [
        ("dec param f 1k 1Meg 5", "10k", 5),
        ("dec param f 1k 1Meg 50", "100k", 100),
        ("dec param f 1Meg 1k 20", "10k", 20),
        ("oct param f 1.25k 40k 20", "10k", 60),
        ("param f 0.7 1.3 0.1", "1", 3),
    ] {
        let r = run(
            "hbmeet",
            &format!(
                "* t\nV1 a 0 SINE(0 1 {{f}})\nV2 o a SINE(0 1 {tone})\nR1 o 0 1k\n\
                 .step {step}\n.hb {{f}} {tone} order=1\n.end\n"
            ),
        );
        assert_eq!(r.code, Some(0), "{step}: {}", r.stderr);
        let v = common::complex(&r.plots[at], "v(o)");
        assert_eq!(v.len(), 2, "{step}");
        assert!((v[1].1 + 2.0).abs() < 1e-9, "{step}: {v:?}");
    }
}

/// A current that comes in through a `.global` net is no port's, also when an inner
/// subcircuit has the net as a pin; where it is a pin of the outer one the power is right.
#[test]
fn hb_power_through_a_global_net_is_not_guessed() {
    let deck = |outer: &str| {
        format!(
            "* t\n.global rail\nV1 rail 0 SINE(0 1 1k)\n{outer}\nX2 rail g leaf\n.ends\n\
             .subckt leaf p n\nR1 p n 1k\n.ends\n.hb 1k\n.print hb P(X1)\n\
             .meas hb p FIND P(X1) AT=1k\n.end\n"
        )
    };
    let r = run("hbglobal", &deck("X1 0 wrap\n.subckt wrap g"));
    assert!(
        r.stderr.contains("P(X1) is left out: P(X1): there is"),
        "{}",
        r.stderr
    );
    // 1 V peak at 1 kOhm
    let r = run("hbpin", &deck("X1 0 rail wrap\n.subckt wrap g rail"));
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let p = meas(&r.log, "p");
    assert!((p - 0.5e-3).abs() < 1e-9, "{p}");
}

/// `x = x (2 - x^2)` holds at -1, 0 and 1; `.nodeset` selects, at every step anew.
#[test]
fn hb_a_nodeset_of_the_step_selects_the_solution() {
    let r = run(
        "hbnodeset",
        "* t\nV1 a 0 SINE(0 1 1k)\nR1 x 0 1k\nC1 x 0 1n\nB1 0 x I=1m*V(x)*(2-V(x)*V(x))\n\
         .step param n 0 3 1\n.nodeset V(x)={if(n==1|n==2,1,-1)}\n.hb 1k\n.end\n",
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.plots.len(), 4);
    for (p, want) in r.plots.iter().zip([-1.0, 1.0, 1.0, -1.0]) {
        let x = common::complex(p, "v(x)")[0].0;
        assert!((x - want).abs() < 1e-6, "{x} {want}");
    }
}

/// A resonance that bends over has two settled states below it; the sweep stays on the
/// upper one across the end of a group of eight, whatever `--jobs` is. The same steps in another
/// group are the reference.
#[test]
fn hb_a_sweep_stays_on_its_solution() {
    let deck = |from: u32, to: u32| {
        format!(
            "* t\nV1 in 0 SINE(0 0.4 {{f}})\nR1 in a 15.9\nL1 a out 25.33u Rser=0\n\
             C1 out 0 Q=1n*(x+0.2*x**3)\n\
             .param f=table(n,0,1.05Meg,3,0.9Meg,8,0.75Meg,17,0.7275Meg)\n\
             .step param n {from} {to} 1\n.hb {{f}} order=7\n.end\n"
        )
    };
    let top = |p: &Plot| {
        let v = common::complex(p, "v(out)")[1];
        fs_libm::hypot(v.0, v.1)
    };
    let all = run("hbbend", &deck(0, 17));
    assert_eq!(all.code, Some(0), "{}", all.stderr);
    let v: Vec<f64> = all.plots.iter().map(top).collect();
    println!("{v:?}");
    // (from step 4 on, 0.87 MHz: 1.9 V and rising; the lower state at step 8 has 1.2 V)
    assert!(v.len() == 18 && v[4..].iter().all(|v| *v > 1.8), "{v:?}");
    let part = run("hbbend2", &deck(4, 11));
    for (a, b) in part.plots.iter().map(top).zip(&v[4..12]) {
        assert!((a - b).abs() < 1e-5 * b, "{a} {b}");
    }
    let told = |r: &str| {
        r.matches("the circuit has more than one solution at")
            .count()
    };
    assert_eq!((told(&all.stderr), told(&all.log)), (1, 1), "{}", all.log);
    assert!(all.log.contains("more than one solution at .step n=8:"));
    let alone = run("hbbend3", &deck(8, 9));
    assert!(top(&alone.plots[0]) < 1.5 && told(&alone.stderr) == 0);
}

/// The ninth step has another operating point, 1 V away behind the amplifier.
const AMP: &str = "* t\n.step param n 0 9 1\n.options reltol=1e-3\nVa a 0 SINE(0 1 1k)\n\
     Vref ref 0 10\nR1 x 0 1k\nC1 x 0 1n\nB1 0 x I=if(V(x)>if(n<8,-1,10.0005),10.001m,10m)\n\
     E1 out 0 x ref 1000\nR2 out 0 1k\n.hb 1k order=3\n.meas hb dc FIND V(out) AT=0\n.end\n";

/// At the ninth step the operating point is another solution, half a millivolt away where the
/// device reads it (within its tolerance) and 1 V behind an amplifier: that is another one.
#[test]
fn hb_solutions_are_compared_at_every_node() {
    let r = run("hbamp", AMP);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let v: Vec<f64> = (r.plots.iter())
        .map(|p| common::complex(p, "v(out)")[0].0)
        .collect();
    assert!(
        v.len() == 10 && v.iter().all(|v| (v - 1.0).abs() < 1e-6),
        "{v:?}"
    );
    assert!(
        r.log.contains("more than one solution at .step n=8:"),
        "{}",
        r.log
    );
}

/// Three states of a conductance; the ninth step is beyond the fold of the one that the sweep is on.
const STATES: &str = "* t\nC1 a 0 1u\nB1 a 0 I=V(a)*(V(a)-1)*(V(a)-2)\nI1 0 a {idc}\n\
     I2 0 a SINE(0 1m 1k)\n.step param idc list 3.5 2.0 1.0 0.35 0.30 0.25 0.20 0.15 0.10 0.05\n\
     .hb 1k order=3\n.meas hb dc FIND V(a) AT=0\n.end\n";

/// A job in memory (Python `run`, `tol`, `opt`, `level`) follows the same rule as the command
/// line, with the same notices.
#[test]
fn hb_a_job_in_memory_stays_on_its_solution_too() {
    use fs_cli::job::{Control, JobRequest, Opts, run_job};
    let dir = std::env::temp_dir().join(format!("fs-e2e-hbmem-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("deck.net");
    let many = "more than one solution at";
    for (name, text, node, notices) in [("amp", AMP, "v(out)", 1), ("states", STATES, "v(a)", 0)] {
        let cli = run(&format!("hbmem{name}"), text);
        let want: Vec<f64> = (cli.plots.iter())
            .map(|p| common::complex(p, node)[0].0)
            .collect();
        std::fs::write(&deck, text).unwrap();
        let none = (JobRequest::default(), Control::default());
        let j = run_job(&deck, &Opts::default(), &none.0, none.1)
            .unwrap_or_else(|e| panic!("{}", e.message()));
        let v: Vec<f64> = (j.steps.iter())
            .map(|s| match s.meas[0].value.as_ref().unwrap() {
                fs_out::meas::Num::R(x) => *x,
                fs_out::meas::Num::C(z) => z.re,
            })
            .collect();
        assert!(
            v.len() == 10 && v.iter().zip(&want).all(|(v, w)| (v - w).abs() < 1e-6),
            "{name}: {v:?} {want:?}"
        );
        let told = (j.steps.iter().flat_map(|s| &s.messages))
            .filter(|m| m.contains(many))
            .count();
        assert_eq!(
            (told, cli.stderr.matches(many).count()),
            (notices, notices),
            "{name}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// `sin^2 cos(2 w t)` has the mean -1/4, made of three products at 0 Hz; behind a delay as
/// LAPLACE the current out of the subcircuit is the one into the load, at every line.
#[test]
fn hb_port_currents_at_0_hz_are_those_of_0_hz() {
    let r = run(
        "hbport0",
        "* t\nV1 a 0 SINE(0 1 1Meg)\nV2 b 0 SINE(0 1 2Meg 0 0 90)\nB1 in 0 V=V(a)*V(a)*V(b)\n\
         X1 in out stage\nRload out 0 1k\n.subckt stage in out\n\
         G1 out 0 in 0 LAPLACE={exp(-s*166.6667n)}\n.ends\n.options numdgt=15\n\
         .hb 1Meg 2Meg order=2,2 maxorder=3\n.meas hb i FIND Ix(1:OUT) AT=0\n\
         .meas hb r FIND I(Rload) AT=0\n.meas hb s2 FIND mag(Ix(1:OUT)+I(Rload)) AT=2Meg\n\
         .meas hb p FIND P(X1) AT=0\n.end\n",
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let (i, load) = (meas(&r.log, "i"), meas(&r.log, "r"));
    assert!(
        (i + 0.25).abs() < 1e-9 && (load - 0.25).abs() < 1e-9,
        "{i} {load}"
    );
    assert!(meas(&r.log, "s2").abs() < 1e-9, "{}", r.log);
    // 250 V, -0.25 A
    let p = meas(&r.log, "p");
    assert!((p + 62.5).abs() < 1e-6, "{p}");
}

/// The sidebands of an FM source without a carrier fall on each other, so the lines left
/// out are twice as large as one sideband: J3(0.6) alone is 1.5 % of the waveform.
#[test]
fn what_an_fm_source_leaves_out() {
    let deck = |order: u32| {
        format!(
            "* fm\nV1 a 0 SFFM(0 1 0 0.6 1Meg)\nR1 a 0 1k\n.hb 1Meg order={order}\n.print hb V(a)\n.end\n"
        )
    };
    let note = "NOTICE: .hb: the harmonics of v1 leave out 1.5 % (rms) of its waveform";
    let o = run("fmrest", &deck(2));
    assert!(o.code == Some(0) && o.log.contains(note), "{}", o.log);
    let o = run("fmrest3", &deck(3));
    assert!(
        o.code == Some(0) && !o.log.contains("leave out"),
        "{}",
        o.log
    );
}
