//! End to end: lossy coupled lines (`W` with `N=`) in `.tran`, against the exact line. The
//! reference is a numerical inverse Laplace transform of the telegrapher's equations with the
//! resistive and capacitive ends (damped Fourier sum); it shares nothing with the fit or the
//! stepper. Each deck also runs in check mode (T0 = T1).

mod common;
mod laplace;

use common::{Run, try_run_text};
use laplace::{Case, EDGE, ONE, PI, TD, Z, exact, top};

fn run(name: &str, text: &str) -> Run {
    try_run_text(name, text, &["--mode", "check"]).unwrap_or_else(|e| panic!("check: {e}"));
    try_run_text(name, text, &["--raw-double"]).unwrap_or_else(|e| panic!("{e}"))
}

fn col<'a>(r: &'a Run, name: &str) -> &'a [f64] {
    common::real(&r.plots[0], name)
}

/// About `n` of the run's own points.
fn pick(t: &[f64], n: usize) -> Vec<usize> {
    let step = t.len().div_ceil(n);
    (0..t.len()).step_by(step).filter(|&k| t[k] > 0.0).collect()
}

fn model(q: &Case) -> String {
    format!(
        ".model m W MODELTYPE=RLGC N=1 Lo={:e} Co={:e} Ro={:e} Rs={:e}\n",
        q.l, q.c, q.r, q.rs
    )
}

/// Long, short, nearly lossless and very lossy lines, matched and not.
#[test]
fn single_lines_follow_the_exact_solution() {
    let board = Case {
        r: 5.0,
        rs: 6e-4,
        l: 0.333e-6,
        c: 133e-12,
        len: 0.5,
        source: 50.0,
        load: 50.0,
        cap: 1e-18,
        flat: false,
    };
    let bad = Case {
        source: 20.0,
        load: 500.0,
        cap: 1e-12,
        ..board
    };
    let low = Case {
        r: 0.01,
        rs: 1e-5,
        ..bad
    };
    let chip = Case {
        r: 5000.0,
        rs: 1e-3,
        l: 0.4e-6,
        c: 120e-12,
        len: 0.05,
        ..bad
    };
    let list = [
        ("matched", board, 12e-9),
        ("mismatched", bad, 24e-9),
        ("short", Case { len: 0.005, ..bad }, 4e-9),
        ("low loss", low, 24e-9),
        ("chip", chip, 6e-9),
    ];
    let list = list.map(|(name, q, stop)| (name, q, stop, stop));
    // the step limit of a long run is far above the delay: only the look-ahead sees the edges
    let long = [
        ("long run", bad, 5e-6, 24e-9),
        ("long run, low loss", low, 5e-6, 24e-9),
    ];
    let mut wrong = Vec::new();
    for (name, q, stop, window) in list.into_iter().chain(long) {
        let deck = format!(
            "* {name}\nV1 s 0 PWL(0 0 {TD:e} 0 {:e} 1)\nR1 s a {}\n\
             W1 a 0 b 0 N=1 L={} RLGCMODEL=m\nR2 b 0 {}\nC2 b 0 {:e}\n{}\
             .options plotwinsize=0\n.tran 0 {stop:e}\n.end\n",
            TD + EDGE,
            q.source,
            q.len,
            q.load,
            q.cap,
            model(&q)
        );
        let r = run("line_tran", &deck);
        let (t, a, b) = (col(&r, "time"), col(&r, "v(a)"), col(&r, "v(b)"));
        let at = pick(&t[..t.partition_point(|t| *t <= window)], 150);
        let times: Vec<f64> = at.iter().map(|&k| t[k]).collect();
        let want = exact(&q, &times, window);
        let (mut near, mut far) = (0.0f64, 0.0f64);
        for (&k, w) in at.iter().zip(&want) {
            near = top(near, (a[k] - w.0).abs());
            far = top(far, (b[k] - w.1).abs());
        }
        eprintln!(
            "{name}: near {near:.2e} far {far:.2e} V, {} points",
            t.len()
        );
        if !(near < 1e-2 && far < 1e-2) {
            wrong.push(name);
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// An edge that is short against the delay. Every accepted point around the first arrivals at
/// both ends, not a sample of them: one point at the arrival of the edge's end was 47 mV off.
#[test]
fn both_ends_of_a_short_edge_arrive() {
    let cable = Case {
        r: 0.15,
        rs: 1.2e-4,
        l: 0.25e-6,
        c: 100e-12,
        len: 2.0,
        source: 50.0,
        load: 50.0,
        cap: 1e-18,
        flat: false,
    };
    let open = Case {
        source: 20.0,
        load: 500.0,
        ..cable
    };
    let mut wrong = Vec::new();
    for (name, q) in [("cable", cable), ("cable, mismatched", open)] {
        let deck = format!(
            "* {name}\nV1 s 0 PWL(0 0 {TD:e} 0 {:e} 1)\nR1 s a {}\n\
             W1 a 0 b 0 N=1 L={} RLGCMODEL=m\nR2 b 0 {}\n{}\
             .options plotwinsize=0\n.tran 0 52n\n.end\n",
            TD + EDGE,
            q.source,
            q.len,
            q.load,
            model(&q)
        );
        let r = run("line_short_edge", &deck);
        let (t, a, b) = (col(&r, "time"), col(&r, "v(a)"), col(&r, "v(b)"));
        let at: Vec<usize> = (0..t.len())
            .filter(|&k| (1..4).any(|n| (t[k] - TD - EDGE - f64::from(n) * 10e-9).abs() < 0.4e-9))
            .collect();
        let times: Vec<f64> = at.iter().map(|&k| t[k]).collect();
        let want = exact(&q, &times, 32e-9);
        let off = at.iter().zip(&want).fold((0.0, 0.0), |m, (&k, w)| {
            let e = top((a[k] - w.0).abs(), (b[k] - w.1).abs());
            if e > m.0 || e.is_nan() { (e, t[k]) } else { m }
        });
        eprintln!(
            "{name}: {:.2e} V at {:e}, {} of {} points",
            off.0,
            off.1,
            at.len(),
            t.len()
        );
        let good = at.len() >= 30 && off.0 < 5e-3;
        if !good {
            wrong.push(name);
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// A hard switch on a line that hardly loses anything. Its jumps have no width and come back
/// with every echo; 929 of 8348 steps were below 1 fs for them.
#[test]
fn echoes_of_a_hard_switch_need_no_tiny_steps() {
    let r = run(
        "line_hard_switch",
        "* hard switch\nI1 0 a PULSE(0 20m 0.1n 50p 50p 0.5n 1)\nR1 a 0 100k\n\
         W1 a 0 b 0 N=1 L=0.2 RLGCMODEL=m\nR2 b 0 100k\nL1 b 0 3n\nS1 b x c 0 sw\n\
         C1 x 0 1p\nR3 x 0 100k\nV2 c 0 PULSE(0 1 1n 10p 10p 0.37n 0.81n)\n\
         .model sw SW(Ron=1m Roff=1meg Vt=0.5)\n\
         .model m W MODELTYPE=RLGC N=1 Lo=375n Co=66.667p\n\
         .options plotwinsize=0\n.tran 0 20n 0 50p\n.end\n",
    );
    let t = col(&r, "time");
    let tiny = t.windows(2).filter(|w| w[1] - w[0] < 1e-15).count();
    eprintln!("{} points, {tiny} steps below 1 fs", t.len());
    assert!(t.len() < 7000 && tiny < 100, "{} {tiny}", t.len());
}

/// A symmetric pair, one conductor driven: the exact answer is half the sum (difference) of the
/// even and the odd mode, also for the crosstalk.
#[test]
fn coupled_pair_follows_the_exact_solution() {
    let q = |s: f64| Case {
        r: 5.0 + s * 0.5,
        rs: 6e-4 + s * 6e-5,
        l: (0.35 + s * 0.07) * 1e-6,
        c: (120.0 - s * 9.0) * 1e-12,
        len: 0.5,
        source: 50.0,
        load: 50.0,
        cap: 1e-18,
        flat: false,
    };
    let stop = 12e-9;
    let deck = format!(
        "* pair\nV1 s 0 PWL(0 0 {TD:e} 0 {:e} 1)\nR1 s a1 50\nR2 a2 0 50\n\
         W1 a1 a2 0 b1 b2 0 N=2 L=0.5 RLGCMODEL=m\nR3 b1 0 50\nR4 b2 0 50\n\
         .model m W MODELTYPE=RLGC N=2 Lo=0.35u 0.07u 0.35u Co=120p -9p 120p Ro=5 0.5 5 \
         Rs=6e-4 6e-5 6e-4\n.options plotwinsize=0\n.tran 0 {stop:e}\n.end\n",
        TD + EDGE
    );
    let r = run("line_pair", &deck);
    let t = col(&r, "time");
    let at = pick(t, 150);
    let times: Vec<f64> = at.iter().map(|&k| t[k]).collect();
    let (even, odd) = (exact(&q(1.0), &times, stop), exact(&q(-1.0), &times, stop));
    let mut e = [0.0f64; 4];
    for (n, (x, y)) in even.iter().zip(&odd).enumerate() {
        let want = [
            0.5 * (x.0 + y.0),
            0.5 * (x.0 - y.0),
            0.5 * (x.1 + y.1),
            0.5 * (x.1 - y.1),
        ];
        for (e, (c, w)) in e
            .iter_mut()
            .zip(["v(a1)", "v(a2)", "v(b1)", "v(b2)"].iter().zip(want))
        {
            *e = top(*e, (col(&r, c)[at[n]] - w).abs());
        }
    }
    eprintln!("pair: {e:?} V, {} points", t.len());
    assert!(e.iter().all(|e| *e < 1e-2), "{e:?}");
}

/// A table file, a start with `uic`, and the line in two pieces give the same exact answer.
#[test]
fn table_uic_and_split() {
    let q = Case {
        r: 5.0,
        rs: 6e-4,
        l: 0.333e-6,
        c: 133e-12,
        len: 0.5,
        source: 20.0,
        load: 500.0,
        cap: 1e-12,
        flat: false,
    };
    let mut table =
        String::from("# rlgc 1\nconductors 1\nunit f Hz  R ohm/m  L H/m  G S/m  C F/m\n");
    for k in 0..=70 {
        // 0, then 10 points per decade from 1 kHz to 10 GHz
        let f = if k == 0 {
            0.0
        } else {
            1e3 * fs_libm::exp(fs_libm::log(1e7) * f64::from(k - 1) / 69.0)
        };
        let tau = q.rs * q.rs / (PI * q.r * q.r);
        let (w, z) = (
            2.0 * PI * f,
            (ONE + Z(0.0, 2.0 * PI * f * tau)).sqrt().k(q.r),
        );
        let l = q.l + if k == 0 { 0.5 * q.r * tau } else { z.1 / w };
        table += &format!("{f:e} {:e} {l:e} 0 {:e}\n", z.0, q.c);
    }
    let file = std::env::temp_dir().join(format!("fs-line-tran-{}.rlgc", common::tmp_tag()));
    std::fs::write(&file, table).unwrap();
    let whole = "W1 a 0 b 0 N=1 L=0.5 RLGCMODEL=m\n";
    let from_file = format!("W1 a 0 b 0 N=1 L=0.5 FILE=\"{}\"\n", file.display());
    let halves = "W1 a 0 m 0 N=1 L=0.25 RLGCMODEL=m\nW2 m 0 b 0 N=1 L=0.25 RLGCMODEL=m\n";
    for (name, line, uic) in [
        ("table", &from_file[..], ""),
        ("uic", whole, " uic"),
        ("split", halves, ""),
    ] {
        let deck = format!(
            "* {name}\nV1 s 0 PWL(0 0 {TD:e} 0 {:e} 1)\nR1 s a 20\n{line}R2 b 0 500\nC2 b 0 1p\n{}\
             .options plotwinsize=0\n.tran 0 24n{uic}\n.end\n",
            TD + EDGE,
            model(&q)
        );
        let r = run("line_more", &deck);
        let t = col(&r, "time");
        let at = pick(t, 100);
        let times: Vec<f64> = at.iter().map(|&k| t[k]).collect();
        let of = Case {
            flat: name == "table",
            ..q
        };
        let want = exact(&of, &times, 24e-9);
        let mut e = 0.0f64;
        for (&k, w) in at.iter().zip(&want) {
            e = top(e, (col(&r, "v(a)")[k] - w.0).abs());
            e = top(e, (col(&r, "v(b)")[k] - w.1).abs());
        }
        eprintln!("{name}: {e:.2e} V, {} points", t.len());
        assert!(e < 1e-2, "{name}: {e}");
    }
    std::fs::remove_file(&file).unwrap();
}

/// Without loss the line is the T line.
#[test]
fn lossless_line_is_the_t_line() {
    let r = run(
        "line_t_tran",
        "* W and T\nV1 s 0 PULSE(0 1 0.1n 200p 200p 2n)\nR1 s a 20\nT1 a 0 b 0 Z0=50 Td=1.5n\n\
         R2 b 0 200\nR3 s c 20\nW1 c 0 d 0 N=1 L=0.3 RLGCMODEL=m\nR4 d 0 200\n\
         .model m W MODELTYPE=RLGC N=1 Lo=250n Co=100p\n\
         .options plotwinsize=0\n.tran 0 20n 0 5p\n.end\n",
    );
    for (x, y) in [("v(a)", "v(c)"), ("v(b)", "v(d)")] {
        let e = col(&r, x).iter().zip(col(&r, y));
        let e = e.fold(0.0f64, |m, (a, b)| top(m, (a - b).abs()));
        eprintln!("{y}: {e:.2e} V");
        assert!(e < 1e-2, "{y}: {e}");
    }
}

/// A charged lossless line with total reflection at both ends, for hundreds of round trips and with
/// steps that an unrelated source makes uneven: nothing grows. The same for a short lossy line whose
/// ends are switched all the time.
#[test]
fn nothing_grows() {
    let r = run(
        "line_ring",
        "* ring\nI1 0 a PULSE(0 1m 0.1n 200p 200p 1n)\nR1 a 0 1g\n\
         W1 a 0 b 0 N=1 L=0.2 RLGCMODEL=m\nR2 b 0 1g\n\
         V2 x 0 PULSE(0 1 0 70p 130p 310p 1.13n)\nR3 x 0 1k\n\
         .model m W MODELTYPE=RLGC N=1 Lo=250n Co=100p\n\
         .options plotwinsize=0\n.tran 0 400n\n.end\n",
    );
    let (t, v) = (col(&r, "time"), col(&r, "v(a)"));
    let largest = |from: f64, to: f64| {
        let v = t.iter().zip(v).filter(|(t, _)| **t >= from && **t < to);
        v.fold(0.0f64, |m, (_, v)| top(m, v.abs()))
    };
    let (first, last) = (largest(5e-9, 50e-9), largest(350e-9, 400e-9));
    eprintln!("ring: {first:.5} then {last:.5} V, {} points", t.len());
    assert!(first > 0.05 && last <= first * 1.0001, "{first} {last}");

    // the pattern of the switches repeats after 11.89 ns; the ladder is the same line in 60 pieces
    let deck = |line: &str, method: &str| {
        format!(
            "* switched\nV1 s 0 1\nR1 s a 50\n{line}S1 b 0 g 0 sw\nS2 a 0 h 0 sw\nD1 b c dd\n\
             R3 c 0 100\nV2 g 0 PULSE(0 1 1n 30p 30p 170p 410p)\n\
             V3 h 0 PULSE(0 1 1n 30p 30p 90p 290p)\n\
             .model sw SW(Ron=1 Roff=1meg Vt=0.5)\n.model dd D(Is=1e-14 Cjo=0.1p)\n\
             .options plotwinsize=0 method={method}\n.tran 0 61n\n.end\n"
        )
    };
    let line = "W1 a 0 b 0 N=1 L=2m RLGCMODEL=m\n\
                .model m W MODELTYPE=RLGC N=1 Lo=0.4u Co=120p Ro=5000\n";
    let mut ladder = String::new();
    for k in 0..60 {
        let node = |k: usize| match k {
            0 => "a".to_string(),
            60 => "b".to_string(),
            k => format!("n{k}"),
        };
        let (l, c, r) = (0.4e-6 * 2e-3 / 60.0, 120e-12 * 2e-3 / 60.0, 10.0 / 60.0);
        ladder += &format!(
            "LL{k} {} m{k} {l:e} Rser=0\nRL{k} m{k} {} {r:e}\nCL{k} {} 0 {c:e}\n",
            node(k),
            node(k + 1),
            node(k + 1)
        );
    }
    let peaks = |r: &Run, c: &str| {
        let t = col(r, "time");
        let v = col(r, c);
        [1e-9, 24.78e-9, 48.56e-9].map(|from| {
            let v = t
                .iter()
                .zip(v)
                .filter(|(t, _)| **t >= from && **t < from + 11.89e-9);
            v.fold(0.0f64, |m, (_, v)| top(m, v.abs()))
        })
    };
    let reference = run("line_ladder", &deck(&ladder, "trap"));
    for (method, fmax) in [("trap", ""), ("gear", ""), ("trap", " fmax=100g")] {
        let line = line.replacen("=m\n", &format!("=m{fmax}\n"), 1);
        let r = run("line_switched", &deck(&line, method));
        for c in ["v(a)", "v(b)"] {
            let (p, l) = (peaks(&r, c), peaks(&reference, c));
            eprintln!("switched {method}{fmax} {c}: {p:.4?} V, ladder {l:.4?} V");
            let close = p.iter().zip(l).all(|(p, l)| (p - l).abs() <= 0.02 * l);
            assert!(close, "{method}{fmax} {c}: {p:?}, ladder {l:?}");
        }
        let notice = r.log.contains("(switches, logic, IBIS drivers: s1)");
        assert_eq!(notice, fmax.is_empty(), "{}", r.log);
    }
}

/// The start is the operating point (series resistance and shunt conductance of the line), and
/// nothing moves without a source that moves.
#[test]
fn starts_from_the_operating_point_and_stays() {
    let r = run(
        "line_dc",
        "* dc\nV1 s 0 2\nR1 s a 50\nW1 a 0 b 0 N=1 L=0.5 RLGCMODEL=m\nR2 b 0 100\n\
         .model m W MODELTYPE=RLGC N=1 Lo=0.333u Co=133p Ro=20 Rs=6e-4\n\
         .options plotwinsize=0\n.tran 0 30n\n.end\n",
    );
    // 50 + 10 + 100 ohm
    for (c, want) in [("v(a)", 2.0 * 110.0 / 160.0), ("v(b)", 2.0 * 100.0 / 160.0)] {
        let e = col(&r, c)
            .iter()
            .fold(0.0f64, |m, v| top(m, (v - want).abs()));
        eprintln!("{c}: {e:.2e} V");
        assert!(e < 1e-5, "{c}: {e}");
    }
}

#[test]
fn log_and_refusals() {
    let deck = |keys: &str| {
        format!(
            "* log\nV1 s 0 PULSE(0 1 0 100p 100p 1n)\nR1 s a1 50\nR2 a2 0 50\nR3 b1 b2 100\n\
             W1 a1 a2 0 b1 b2 0 N=2 L=0.1 RLGCMODEL=m {keys}\nR4 b1 0 1k\n\
             .model m W MODELTYPE=RLGC N=2 Lo=0.35u 0.07u 0.35u Co=120p -9p 120p Ro=5 0.5 5\n\
             .tran 0 200n\n.end\n"
        )
    };
    let log = |keys: &str| run("line_log", &deck(keys)).log;
    let text = log("");
    for want in [
        "Zdiff = ",
        "Zcomm = ",
        ".tran model up to 1.000e10 Hz",
        "of v1",
    ] {
        assert!(text.contains(want), "{want}\n{text}");
    }
    assert!(!text.contains("is faster than"), "{text}");
    assert!(log("fmax=3g").contains("WARNING: lossy line w1: the edge of v1"));
    let e = try_run_text("line_fmax", &deck("fmax=-1"), &[])
        .err()
        .unwrap_or_default();
    assert!(e.contains("line:fmax"), "{e}");
    // More than eight delays run like any other line (nine conductors without coupling, each with its own delay)
    let lower = |own: &dyn Fn(usize) -> String| -> String {
        let row = |i: usize| "0 ".repeat(i) + &own(i) + " ";
        (0..9).map(row).collect()
    };
    let ends = |x: &str| (1..10).map(|i| format!("{x}{i} ")).collect::<String>();
    let wide = format!(
        "* nine\nV1 a1 0 PULSE(0 1 0 100p 100p 1n)\nW1 {}0 {}0 N=9 L=0.3 RLGCMODEL=m fmax=16g\n\
         .model m W MODELTYPE=RLGC N=9 Lo={} Co={} Ro={}\n.tran 0 5n\n.end\n",
        ends("a"),
        ends("b"),
        lower(&|i| format!("{}n", 250 + 25 * i)),
        lower(&|_| "100p".into()),
        lower(&|_| "5".into()),
    );
    let text = run("line_size", &wide).log;
    assert!(text.contains(".tran model up to 1.600e10 Hz"), "{text}");
    assert!(!text.contains("rror:"), "{text}");
}

/// A wide bus says how long its fit takes before it starts, with what makes it shorter, and
/// Ctrl-C ends it. (Sixteen conductors: minutes; the test ends the run at the notice.)
#[cfg(unix)]
#[test]
fn a_long_fit_is_announced_and_can_be_interrupted() {
    use fs_spec::OutputTimeout as _;
    use std::io::BufRead;
    use std::os::unix::process::ExitStatusExt;
    let n = 16;
    let lower = |f: &dyn Fn(usize, usize) -> f64| -> String {
        let v = (0..n).flat_map(|i| (0..=i).map(move |j| (i, i - j)));
        v.map(|(i, d)| format!(" {:e}", f(i, d))).collect()
    };
    let falls = |a: f64, b: f64, d: usize| a * (1..d).map(|_| b).product::<f64>();
    let l = lower(&|i, d| match d {
        0 => 3.5e-7 * (1.0 + 0.01 * i as f64),
        _ => falls(7e-8, 0.35, d),
    });
    let c = lower(&|_, d| match d {
        0 => 1.25e-10,
        _ => -falls(1e-11, 0.1, d),
    });
    let r = lower(&|_, d| if d == 0 { 5.5 } else { 0.5 });
    let nodes = |c: char| (0..n).map(|i| format!("{c}{i} ")).collect::<String>();
    let loads: String = (0..n)
        .map(|i| format!("Ra{i} a{i} 0 50\nRb{i} b{i} 0 50\n"))
        .collect();
    let dir = std::env::temp_dir().join(format!("fs-long-fit-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).expect("directory");
    let deck = dir.join("bus.net");
    let text = format!(
        "* bus\nV1 s 0 PULSE(0 1 0.1n 100p 100p 3n)\nRs s a0 50\n{loads}\
         Wbus {}0 {}0 N={n} L=0.2 RLGCMODEL=m fmax=2g\n\
         .model m W MODELTYPE=RLGC N={n} Lo={l} Co={c} Ro={r}\n.tran 0 5n\n.end\n",
        nodes('a'),
        nodes('b')
    );
    std::fs::write(&deck, text).expect("deck");
    let mut run = std::process::Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("fastspice");
    // the notice, or None: the run ended or passed the limit without it
    let lines = std::io::BufReader::new(run.stderr.take().expect("stderr")).lines();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for l in lines.map_while(Result::ok) {
            if l.contains("lossy line") {
                let _ = tx.send(l);
            }
        }
    });
    let limit = fs_spec::testproc::timeout_limit();
    let said = rx.recv_timeout(limit).ok();
    let sent = std::process::Command::new("kill")
        .args(["-INT", &run.id().to_string()])
        .output_timeout();
    let t0 = std::time::Instant::now();
    let status = loop {
        if let Some(s) = run.try_wait().expect("try_wait") {
            break s;
        }
        if t0.elapsed() > limit {
            let _ = run.kill();
            let _ = run.wait();
            panic!("Ctrl-C did not end the run within {limit:?}; notice: {said:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(sent.is_ok_and(|s| s.status.success()));
    std::fs::remove_dir_all(&dir).ok();
    let said = said.unwrap_or_default();
    for want in [
        "NOTICE: lossy line wbus: the fit of the .tran model of 16 conductors",
        " takes about ",
        " on one core",
        "nearest neighbours",
        "fmax=",
    ] {
        assert!(said.contains(want), "{want}\n{said}");
    }
    assert_eq!(status.signal(), Some(2), "{status}");
}

// ---------------------------------------------------------------- LTspice's O and P cards

/// `O` as an RC line (no inductance: no delay, no wave), from a matched to a stiff source, against
/// the exact diffusion.
#[test]
fn rc_line_follows_the_exact_solution() {
    let base = Case {
        r: 1000.0,
        rs: 0.0,
        l: 0.0,
        c: 100e-12,
        len: 0.1,
        source: 50.0,
        load: 75.0,
        cap: 1e-18,
        flat: false,
    };
    let list = [
        ("probe ends", base, 6e-9),
        (
            "stiff source",
            Case {
                source: 0.1,
                load: 1e4,
                cap: 2e-12,
                ..base
            },
            12e-9,
        ),
        (
            "weak source",
            Case {
                source: 5e3,
                load: 1e6,
                cap: 1e-13,
                ..base
            },
            60e-9,
        ),
        (
            "100 kOhm",
            Case {
                r: 1e6,
                load: 1e6,
                c: 50e-12,
                ..base
            },
            1e-6,
        ),
        (
            "5 Ohm",
            Case {
                r: 50.0,
                load: 1e3,
                c: 200e-12,
                ..base
            },
            3e-9,
        ),
    ];
    let mut wrong = Vec::new();
    for (name, q, stop) in list {
        let deck = format!(
            "* {name}\nV1 s 0 PWL(0 0 {TD:e} 0 {:e} 1)\nR1 s a {}\nO1 a 0 b 0 m\nR2 b 0 {}\n\
             C2 b 0 {:e}\n.model m LTRA(R={:e} C={:e} len={})\n.options plotwinsize=0\n\
             .tran 0 {stop:e}\n.end\n",
            TD + EDGE,
            q.source,
            q.load,
            q.cap,
            q.r,
            q.c,
            q.len
        );
        let r = run("line_rc", &deck);
        let (t, a, b) = (col(&r, "time"), col(&r, "v(a)"), col(&r, "v(b)"));
        let at = pick(t, 100);
        let times: Vec<f64> = at.iter().map(|&k| t[k]).collect();
        let want = exact(&q, &times, stop);
        let (mut near, mut far) = (0.0f64, 0.0f64);
        for (&k, w) in at.iter().zip(&want) {
            near = top(near, (a[k] - w.0).abs());
            far = top(far, (b[k] - w.1).abs());
        }
        eprintln!(
            "RC {name}: near {near:.2e} far {far:.2e} V, {} points",
            t.len()
        );
        if !(near < 5e-3 && far < 5e-3) {
            wrong.push(name);
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// LTspice 17.2.4 on the probe decks. In `.tran` its delayed edges come up to 15 ps early: on the
/// lossless line (`ol_lc`) it has 75 mV at 3.51 ns, where the closed form gives 60 mV (2.5 % of the
/// span). In `.ac` its O line is exact.
///
/// No fixture for an RC line in `.tran`: LTspice's result there is not usable. The line of
/// `ol_rc_ac` settles at -5e-6 V instead of 1/3 V (100 ohm between 50 and 75 ohm; its own `.ac`
/// has 0.3333 V at 1 kHz), and with edges of 0.2 ns and less it runs to 1e23 V and more.
/// `rc_line_follows_the_exact_solution` checks ours.
#[test]
fn o_and_p_cards_follow_ltspice() {
    let tran: [(&str, &[&str], f64); 7] = [
        (
            "ol_rlc",
            &["v(in)", "v(out)", "ia(o1)", "ib(o1)", "ic(o1)", "id(o1)"],
            2.5e-2,
        ),
        ("ol_lc", &["v(in)", "v(out)"], 3e-2),
        ("ol_rg", &["v(in)", "v(out)", "ib(o1)"], 1e-3),
        ("ol_ref", &["v(in)", "v(out)", "v(x)", "v(y)"], 3e-2),
        ("ol_par", &["v(in)", "v(out)"], 3e-2),
        ("pl_pair", &["v(in)", "v(in2)", "v(out)", "v(out2)"], 5e-2),
        (
            "pl_three",
            &["v(a)", "v(b)", "v(c)", "v(d)", "v(e)", "v(f)"],
            5e-2,
        ),
    ];
    let mut wrong = Vec::new();
    for (name, cols, limit) in tran {
        let lt = common::fixture(name).expect(name);
        common::run_deck(name, &["--mode", "check"]).expect("check mode");
        let r = common::run_deck(name, &["--raw-double"]).expect(name);
        for c in cols {
            let (e, t) = common::tran_err(&r.plots[0], &lt, c, 1e-9);
            eprintln!("LT {name} {c}: {e:.2e} at {t:.4e}");
            if e.is_nan() || e > limit {
                wrong.push(format!("{name} {c}: {e:.2e}"));
            }
        }
    }
    for name in ["ol_rlc_ac", "ol_rc_ac"] {
        let (names, rows) = common::fixture_complex(name).expect(name);
        let r = common::run_deck(name, &["--raw-double"]).expect(name);
        for c in ["v(in)", "v(out)", "ia(o1)", "id(o1)"] {
            let k = names.iter().position(|n| n == c).expect(c);
            let ours = common::complex(&r.plots[0], c);
            assert_eq!(ours.len(), rows.len());
            let mut worst = 0.0;
            for (o, l) in ours.iter().zip(&rows) {
                worst = top(worst, fs_libm::hypot(o.0 - l[k].0, o.1 - l[k].1));
            }
            eprintln!("LT {name} {c}: {worst:.2e}");
            if worst.is_nan() || worst > 1e-9 {
                wrong.push(format!("{name} {c}: {worst:.2e}"));
            }
        }
    }
    // the order of the entries of P
    let (names, rows) = common::fixture("pl_three_op").expect("pl_three_op");
    let r = common::run_deck("pl_three_op", &["--raw-double"]).expect("pl_three_op");
    for c in ["v(a)", "v(b)", "v(c)"] {
        let k = names.iter().position(|n| n == c).expect(c);
        let ours = col(&r, c)[0];
        assert!(
            (ours - rows[0][k]).abs() < 1e-5 * ours.abs(),
            "{c}: {ours} {}",
            rows[0][k]
        );
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The cards are other names of the same element: the same bits as `W`.
#[test]
fn o_and_p_are_the_w_line() {
    let ends = "V1 s 0 PULSE(0 1 1n .1n .1n 5n 100n)\nRs s a 50\nR2 b 0 50\nR3 c 0 40\nR4 d 0 75\n\
                R5 e 0 60\nR6 f 0 50\n.tran 0 12n\n.end\n";
    let volts = |card: &str| {
        let r = run("line_same", &format!("* same\n{card}\n{ends}"));
        let p = ["time", "v(a)", "v(d)", "v(e)"];
        p.map(|c| col(&r, c).iter().map(|v| v.to_bits()).collect::<Vec<u64>>())
    };
    assert_eq!(
        volts("O1 a 0 d 0 m\n.model m LTRA(R=10 L=250n C=100p len=.3 rel=1.2 lininterp)"),
        volts(
            "W1 a 0 d 0 N=1 L=.3 RLGCMODEL=m\n.model m W MODELTYPE=RLGC N=1 Ro=10 Lo=250n Co=100p"
        )
    );
    assert_eq!(
        volts(
            "P1 a b c 0 d e f 0 m length=.3\n.model m CPL R=5 0 0 6 0 7 L=350n 70n 10n 320n 60n 300n \
             C=120p -9p -1p 130p -8p 140p length=.5"
        ),
        volts(
            "W1 a b c 0 d e f 0 N=3 L=.3 RLGCMODEL=m\n.model m W MODELTYPE=RLGC N=3 Ro=5 0 6 0 0 7 \
             Lo=350n 70n 320n 10n 60n 300n Co=120p -9p 130p -1p -8p 140p"
        )
    );
}

#[test]
fn o_and_p_refusals() {
    let deck = |card: &str| format!("* no\n{card}\nV1 a 0 1\nR1 b 0 50\n.tran 0 1n\n.end\n");
    let o = "O1 a 0 b 0 m";
    let p = "P1 a 0 b 0 m";
    for (card, key) in [
        (
            format!("{o}\n.model m LTRA(R=1 L=1n len=1)"),
            "line:elements",
        ),
        (format!("{o}\n.model m LTRA(L=1n len=1)"), "line:elements"),
        (
            format!("{o}\n.model m LTRA(R=1 L=1n C=1p length=1)"),
            "line:model:length",
        ),
        (
            format!("{o} m=2\n.model m LTRA(R=1 L=1n C=1p)"),
            "line:param:m",
        ),
        (o.to_string(), "line:model"),
        (
            format!("{p}\n.model m CPL R=1 L=300n C=100p"),
            "line:length",
        ),
        (
            format!("{p}\n.model m CPL R=1 1 L=300n C=100p length=1"),
            "line:entries",
        ),
        (
            format!("{p}\n.model m CPL R=1k L=0 C=100p length=1"),
            "line:definite",
        ),
        (
            format!("{p}\n.model m CPL R=1 0 1 L=300n 0 300n C=100p 0 100p length=1"),
            "line:nodes",
        ),
        (p.to_string(), "elem:P"),
    ] {
        match try_run_text("line_lt_bad", &deck(&card), &[]) {
            Ok(_) => panic!("{key}: ran\n{card}"),
            Err(e) => assert!(e.contains(key), "{key}:\n{e}\n{card}"),
        }
    }
}

/// A vertical step of a PWL source counts in the choice of the highest frequency, as do the default
/// time constants of EXP. The right arrival is the delay `l sqrt(L C)`; the front of a line with a constant
/// `R` is `exp(-R l / (2 Z))` high and stays a step.
#[test]
fn a_vertical_step_sets_the_band() {
    let deck = |wave: &str, len: f64, keys: &str| {
        format!(
            "* step\nV1 in 0 {wave}\nRs in a 50\nW1 a 0 b 0 RLGCMODEL=m N=1 L={len} {keys}\nRl b 0 50\n\
             .model m W MODELTYPE=RLGC N=1 Lo=250n Co=100p Ro=1\n.options plotwinsize=0\n.tran 0 10u\n.end\n"
        )
    };
    // first time at which V(b) reaches `v`
    let reaches = |r: &Run, v: f64| {
        let (t, b) = (col(r, "time"), col(r, "v(b)"));
        let k = (1..t.len()).find(|k| b[*k] >= v).expect("no edge");
        t[k - 1] + (v - b[k - 1]) / (b[k] - b[k - 1]) * (t[k] - t[k - 1])
    };
    for len in [0.02, 0.1, 2.0] {
        let r = run("line_vertical", &deck("PWL(0 0 1n 0 1n 1)", len, ""));
        let front = 0.5 * fs_libm::exp(-len / 100.0);
        let delay = len * (250e-9_f64 * 100e-12).sqrt();
        // twice 1/fmax, which is 1/1000 of the delay or 1 ps
        let tolerance = top(2e-12, 2.5e-3 * delay);
        let (low, middle, high) = (
            reaches(&r, 0.1 * front),
            reaches(&r, 0.5 * front),
            reaches(&r, 0.9 * front),
        );
        eprintln!("{len} m: {middle:e} s, rise {:e} s", high - low);
        assert!((middle - 1e-9 - delay).abs() < tolerance, "{len}: {middle}");
        assert!(high - low < tolerance, "{len}: rise {}", high - low);
        assert!(
            r.log.contains("the vertical step of v1 counts as an edge"),
            "{}",
            r.log
        );
        assert!(!r.log.contains("is faster than"), "{}", r.log);
    }
    let r = run("line_vertical", &deck("PWL(0 0 1n 0 1n 1)", 0.1, "fmax=3g"));
    let want = "WARNING: lossy line w1: the edge of v1 (vertical, counts as 1.000e-12 s)";
    assert!(r.log.contains(want), "{}", r.log);
    // two points at one time and one value are no step
    let r = run("line_vertical", &deck("PWL(0 0 1u 0 1u 0 3u 1)", 0.1, ""));
    assert!(r.log.contains("1.000e8 Hz (1000 / stop time)"), "{}", r.log);
    // the default time constant of EXP: 1e-3 of the largest step, stop time / 1024
    let r = run("line_vertical", &deck("EXP(0 1 1n)", 0.1, ""));
    assert!(r.log.contains("9.766e-12 s of v1"), "{}", r.log);
}
