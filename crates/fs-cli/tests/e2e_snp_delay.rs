//! End to end: files of long lines in `.tran` (delay form of an S-parameter file). The files
//! are written by our own `--snp` from the exact line of `.ac`; the references are the numerical
//! inverse Laplace transform of the line, and the `W` element with the same data. Every deck also
//! runs in check mode (T0 = T1).

mod common;
mod laplace;

use std::process::Command;

use common::{Run, interp, real, tmp_tag, try_run_text};
use fs_spec::OutputTimeout;
use laplace::{Case, exact, top};

struct Dir(std::path::PathBuf);
impl Dir {
    fn new() -> Dir {
        let d = std::env::temp_dir().join(format!("fs-snpdelay-{}", tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    /// The file `--snp` writes for the network `body` between the nodes of `ports`.
    fn file(&self, name: &str, body: &str, ports: &[&str], sweep: &str) -> String {
        let d = self.0.join(format!("{name}.net"));
        let mut t = String::from("* file\n");
        for (k, p) in ports.iter().enumerate() {
            t += &format!("V{k} {p} 0 {} Rser=50\n", if k == 0 { "AC 1" } else { "0" });
        }
        let list: Vec<String> = (0..ports.len()).map(|k| format!("V{k}")).collect();
        t += &format!("{body}\n.net {}\n.ac lin {sweep}\n.end\n", list.join(" "));
        std::fs::write(&d, t).unwrap();
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["-b", &d.display().to_string(), "--snp"])
            .output_timeout()
            .expect("spawn fastspice");
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let p = self.0.join(format!("{name}.s{}p", ports.len()));
        assert!(p.exists(), "{}", p.display());
        p.display().to_string()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn run(text: &str) -> Run {
    try_run_text("snpdelay", text, &["--mode", "check"]).unwrap_or_else(|e| panic!("{e}\n{text}"));
    try_run_text("snpdelay", text, &["--raw-double"]).unwrap_or_else(|e| panic!("{e}\n{text}"))
}

fn line(q: &Case, name: &str, a: &str, b: &str) -> String {
    format!(
        "{name} {a} 0 {b} 0 N=1 L={} RLGCMODEL=m{name}\n.model m{name} W MODELTYPE=RLGC N=1 Lo={:e} Co={:e} Ro={:e} Rs={:e}",
        q.len, q.l, q.c, q.r, q.rs
    )
}

/// S(0) of a series resistance in 50 ohm.
fn dc(r: f64) -> String {
    let (a, b) = (r / (r + 100.0), 100.0 / (r + 100.0));
    format!("dc=({a:.17e},{b:.17e},{b:.17e},{a:.17e})")
}

fn bench(q: &Case, dut: &str, stop: f64) -> String {
    format!(
        "* bench\nVs s 0 PWL(0 0 0.1n 0 0.2n 1)\nRs s in {}\n{dut}\nRl out 0 {}\nCl out 0 {:e}\n.tran {stop:e}\n.end\n",
        q.source, q.load, q.cap
    )
}

const CABLE: Case = Case {
    r: 0.15,
    rs: 1.2e-4,
    l: 0.25e-6,
    c: 100e-12,
    len: 1.0,
    source: 20.0,
    load: 500.0,
    cap: 1e-12,
    flat: false,
};

/// 0.5 to 30 ns, matched and not, low and high loss: the file against the exact line and against the
/// `W` element.
#[test]
fn files_of_lines_follow_the_exact_solution() {
    let dir = Dir::new();
    let board = Case {
        r: 5.0,
        rs: 6e-4,
        l: 0.5e-6,
        c: 100e-12,
        ..CABLE
    };
    let low = Case {
        r: 0.01,
        rs: 1e-5,
        ..CABLE
    };
    let matched = Case {
        source: 50.0,
        load: 50.0,
        ..CABLE
    };
    // name, line, length, sweep, delay form, limit
    let list = [
        ("matched10", matched, 2.0, "1000 10meg 10g", true, 6e-3),
        ("cable10", CABLE, 2.0, "1000 10meg 10g", true, 1e-2),
        ("cable30", CABLE, 6.0, "1000 5meg 5g", true, 1.5e-2),
        ("board3", board, 0.42, "1000 10meg 10g", true, 1e-2),
        ("low6", low, 1.2, "1000 10meg 10g", true, 1.5e-2),
        // 8 turns of the phase (with the echoes), and 3.5: too few for a delay
        ("board0.5", board, 0.07, "1000 10meg 10g", true, 1e-2),
        ("short", board, 0.03, "1000 10meg 10g", false, 2e-2),
    ];
    let mut bad = Vec::new();
    for (name, q, len, sweep, delay, limit) in list {
        let q = Case { len, ..q };
        let w = line(&q, "W1", "in", "out");
        let file = dir.file(name, &w, &["in", "out"], sweep);
        let t0 = len * (q.l * q.c).sqrt();
        let stop = 5.0 * t0 + 2e-9;
        let el = format!(".snp F \"{file}\" {}\nX1 in out F", dc(q.r * q.len));
        let a = run(&bench(&q, &el, stop));
        let b = run(&bench(&q, &w, stop));
        // every point near an arrival (they come every `t0`), a tenth of the others
        let off = |r: &Run| {
            let t = real(&r.plots[0], "time");
            let near = |t: f64| {
                let after = t - laplace::TD;
                after >= 0.0 && after % t0 < 0.4e-9
            };
            let pick: Vec<usize> = (0..t.len())
                .filter(|k| t[*k] > 0.0 && (k % 10 == 0 || near(t[*k])))
                .collect();
            let times: Vec<f64> = pick.iter().map(|k| t[*k]).collect();
            let (a, b) = (real(&r.plots[0], "v(in)"), real(&r.plots[0], "v(out)"));
            let (mut d, mut at) = (0.0, 0.0);
            for (k, e) in pick.iter().zip(exact(&q, &times, stop)) {
                let one = top((a[*k] - e.0).abs(), (b[*k] - e.1).abs());
                if one > d || one.is_nan() {
                    (d, at) = (top(d, one), t[*k]);
                }
            }
            (d, at, pick.len(), t.len())
        };
        let ((d, at, seen, count), (dw, at_w, _, count_w)) = (off(&a), off(&b));
        let real_delay = a.log.contains("uniform line with a real delay");
        println!(
            "{name}: {d:.1e} V off the exact line at {at:.4e} s ({seen} of {count} points), W {dw:.1e} V at {at_w:.4e} s ({count_w} points)"
        );
        for l in a.log.lines().filter(|l| l.contains("model for .tran")) {
            println!("    {}", l.split(": model for .tran: ").nth(1).unwrap_or(l));
        }
        // a NaN is no good value
        let good = d < limit && dw < limit && real_delay == delay;
        if !good {
            bad.push(name);
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

/// Two equal coupled lines as a four-port file, in the port order 1-2, 3-4: against the `W` element.
#[test]
fn a_pair_with_crosstalk() {
    let dir = Dir::new();
    let w = "W1 a1 a2 0 b1 b2 0 N=2 L=1 RLGCMODEL=m\n.model m W MODELTYPE=RLGC N=2 Lo=0.35u 0.07u 0.35u \
             Co=120p -9p 120p Ro=5 0.5 5 Rs=6e-4 6e-5 6e-4";
    let file = dir.file("pair", w, &["a1", "b1", "a2", "b2"], "1000 10meg 10g");
    // resistance matrix over the length: 5 ohm and 0.5 ohm in common
    let half = |r: f64| (r / (r + 100.0), 100.0 / (r + 100.0));
    let ((ep, tp), (em, tm)) = (half(5.5), half(4.5));
    let (r, t, n, f) = (
        0.5 * (ep + em),
        0.5 * (tp + tm),
        0.5 * (ep - em),
        0.5 * (tp - tm),
    );
    let rows = [[r, t, n, f], [t, r, f, n], [n, f, r, t], [f, n, t, r]];
    let s0: Vec<String> = rows.iter().flatten().map(|v| format!("{v:.17e}")).collect();
    let deck = |dut: &str| {
        format!(
            "* pair\nVs s 0 PWL(0 0.1 0.1n 0.1 0.2n 1)\nRs s a1 30\nR2 a2 0 50\n{dut}\nR3 b1 0 200\n\
             R4 b2 0 50\nC4 b2 0 1p\n.tran 25n\n.end\n"
        )
    };
    let a = run(&deck(&format!(
        ".snp F \"{file}\" dc=({})\nX1 a1 b1 a2 b2 F",
        s0.join(",")
    )));
    let b = run(&deck(w));
    assert!(
        a.log.contains("ports 1 3 at one end, 2 4 at the other"),
        "{}",
        a.log
    );
    let (ta, tb) = (real(&a.plots[0], "time"), real(&b.plots[0], "time"));
    for name in ["v(b1)", "v(a2)", "v(b2)"] {
        let (va, vb) = (real(&a.plots[0], name), real(&b.plots[0], name));
        let mut d = 0.0;
        for (t, v) in ta.iter().zip(va) {
            d = top(d, (v - interp(tb, vb, *t)).abs());
        }
        println!("{name}: {d:.1e} V off W");
        assert!(d < 1e-2, "{name}: {d:e}");
        assert!(
            (va[0] - vb[0]).abs() < 1e-5,
            "{name}: start {} {}",
            va[0],
            vb[0]
        );
    }
    // the current columns keep the numbers of the file: port 2 is b1
    let (i2, v) = (real(&a.plots[0], "i2(x1)"), real(&a.plots[0], "v(b1)"));
    let last = v.len() - 1;
    assert!(
        (i2[last] + v[last] / 200.0).abs() < 1e-6,
        "{} {}",
        i2[last],
        v[last]
    );
}

/// `.op` and the first point of `.tran` agree, and the run stays there.
#[test]
fn starts_from_the_operating_point_and_stays() {
    let dir = Dir::new();
    let q = Case { len: 2.0, ..CABLE };
    let w = line(&q, "W1", "in", "out");
    let file = dir.file("op", &w, &["in", "out"], "1000 10meg 10g");
    let deck = |a: &str| {
        format!(
            "* op\nVs s 0 1\nRs s in 20\n.snp F \"{file}\" {}\nX1 in out F\nRl out 0 75\n{a}\n.end\n",
            dc(0.3)
        )
    };
    let op = run(&deck(".op"));
    let tr = run(&deck(".tran 100n"));
    let want = real(&op.plots[0], "v(out)")[0];
    assert!((want - 75.0 / 95.3).abs() < 1e-6, "{want}");
    for v in real(&tr.plots[0], "v(out)") {
        assert!((v - want).abs() < 2e-5, "{v} {want}");
    }
}

/// `M=2` is two equal files in parallel.
#[test]
fn m_is_parallel() {
    let dir = Dir::new();
    let q = Case { len: 2.0, ..CABLE };
    let w = line(&q, "W1", "in", "out");
    let file = dir.file("m", &w, &["in", "out"], "1000 10meg 10g");
    let deck = |x: &str| bench(&q, &format!(".snp F \"{file}\" {}\n{x}", dc(0.3)), 40e-9);
    let a = run(&deck("X1 in out F M=2"));
    let b = run(&deck("X1 in out F\nX2 in out F"));
    assert!(
        a.log.contains("uniform line with a real delay"),
        "{}",
        a.log
    );
    let (ta, tb) = (real(&a.plots[0], "time"), real(&b.plots[0], "time"));
    for name in ["v(in)", "v(out)"] {
        let (x, y) = (real(&a.plots[0], name), real(&b.plots[0], name));
        for (t, x) in ta.iter().zip(x) {
            let d = (x - interp(tb, y, *t)).abs();
            assert!(d < 2e-3, "{name} at {t:e}: {d:e}");
        }
    }
}

/// A 15 ns cable, and the deck for a file of it.
const LONG: Case = Case { len: 3.0, ..CABLE };
fn deck(file: &str, dc: &str) -> String {
    bench(
        &LONG,
        &format!(".snp F \"{file}\" {dc}\nX1 in out F"),
        20e-9,
    )
}
/// The log of a run, or the reason of a refusal.
fn said(text: &str) -> String {
    match try_run_text("snpdelay", text, &[]) {
        Ok(r) => r.log,
        Err(e) => e,
    }
}

/// What the log says.
#[test]
fn log_of_a_long_line() {
    let dir = Dir::new();
    let w = line(&LONG, "W1", "in", "out");
    let file = dir.file("log", &w, &["in", "out"], "1000 10meg 10g");
    let a = run(&deck(&file, &dc(0.45)));
    for words in [
        "uniform line with a real delay: 15.0",
        "poles alone would need about",
        "error against the file",
        "singular value",
        "DC given",
        "delays above 50.000 ns cannot be told",
    ] {
        assert!(a.log.contains(words), "{words}\n{}", a.log);
    }
    assert!(!a.log.contains("check that value"), "{}", a.log);
    // a value at 0 Hz that no line with this loss has: a warning, or part of the reason
    for wrong in ["dc=(0.5,0.5,0.5,0.5)", &dc(4.0)] {
        let text = said(&deck(&file, wrong));
        assert!(text.contains("check that value"), "{wrong}: {text}");
    }

    // delays that the points cannot show: 25 ns looks like 5 ns, 15 ns like -5 ns; the log says what
    // they can show
    for (len, words) in [(5.0, "real delay: 5.0"), (3.0, "phase runs backwards")] {
        let w = line(&Case { len, ..LONG }, "W1", "in", "out");
        let file = dir.file("coarse", &w, &["in", "out"], "200 50meg 10g");
        let text = said(&deck(&file, &dc(0.15 * len)));
        assert!(text.contains(words), "{text}");
        assert!(
            text.contains("delays above 10.000 ns cannot be told"),
            "{text}"
        );
    }
}

/// Gain has no delay form: refused, or many poles with a warning.
#[test]
fn gain_has_no_delay_form() {
    let dir = Dir::new();
    let w = line(&LONG, "W1", "in", "out");
    let file = dir.file("gain", &w, &["in", "out"], "1000 10meg 10g");
    let text = said(&deck(&file, &format!("{} active=1", dc(0.45))));
    assert!(text.contains("for parts without gain (active=1)"), "{text}");
    assert!(!text.contains("uniform line with a real delay:"), "{text}");
}

/// No uniform line: two lines, a pad at one end, pads at both ends; refused, or run with a warning.
#[test]
fn long_files_that_are_no_line() {
    let dir = Dir::new();
    let q = Case { len: 1.2, ..CABLE };
    let half = Case { len: 0.6, ..q };
    let other = Case { l: 0.4e-6, ..half };
    let two = format!(
        "{}\n{}",
        line(&half, "W1", "in", "x"),
        line(&other, "W2", "x", "out")
    );
    let pad = format!("{}\nC1 in 0 1p", line(&q, "W1", "in", "out"));
    let pads = format!("{pad}\nC2 out 0 1p");
    let mut bad = Vec::new();
    for (name, body, words) in [
        ("two", two, "are not alike"),
        ("pad", pad, "are not alike"),
        ("pads", pads, "the law of a uniform line"),
    ] {
        let file = dir.file(name, &body, &["in", "out"], "500 20meg 10g");
        let text = said(&deck(&file, "dc=thru"));
        let found = text.lines().find(|l| l.contains(words));
        println!("{name}: {found:?}");
        if !found.is_some_and(|l| l.contains("for one uniform line with equal ends")) {
            bad.push(format!("{name}: {text}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
