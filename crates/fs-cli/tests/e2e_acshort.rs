//! The short way through the runs of an `.ac` study with S-parameter files: the same
//! numbers as whole runs within 1e-9, the same journal for any number of jobs and after a stop, and
//! whole runs where it does not hold.
#![allow(clippy::disallowed_methods)] // the sum by hand from std, not from the code under test

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use fs_cli::job::Opts;
use fs_cli::opt::{self, Outcome};
use fs_cli::study::{SHORT_OFF, SHORT_WARNING};
use fs_cli::study_file::StudyFile;
use fs_cli::study_journal::{Entry, read};
use fs_out::meas::eval::Num;
use fs_spec::tempdir::TempDir;

/// Resistance and inductance from every port of the board to its middle.
const ARM: (f64, f64) = (5e-3, 1e-9);
const PI2: f64 = 2.0 * std::f64::consts::PI;

type Z = (f64, f64);

fn inv((a, b): Z) -> Z {
    let d = a * a + b * b;
    (a / d, -b / d)
}

fn mul((a, b): Z, (c, d): Z) -> Z {
    (a * c - b * d, a * d + b * c)
}

fn freqs() -> Vec<f64> {
    (0..60)
        .map(|k| 10f64.powf(6.0 + f64::from(k) * 0.05))
        .collect()
}

/// `n` ports, each joined to one point by [`ARM`]: with `y` the admittance of an arm and
/// `s = (1 - 50 y) / (1 + 50 y)` this is `S = s + (1 - s) / n`, off the diagonal `(1 - s) / n`.
fn board(d: &TempDir, n: usize) {
    let mut t = String::from("# HZ S RI R 50\n");
    for f in freqs() {
        let y = inv((ARM.0, PI2 * f * ARM.1));
        let s = mul(
            (1.0 - 50.0 * y.0, -50.0 * y.1),
            inv((1.0 + 50.0 * y.0, 50.0 * y.1)),
        );
        let off = ((1.0 - s.0) / n as f64, -s.1 / n as f64);
        write!(t, "{f:e}").unwrap();
        for r in 0..n {
            for q in 0..n {
                let z = if r == q {
                    (off.0 + s.0, off.1 + s.1)
                } else {
                    off
                };
                write!(t, " {:.17e} {:.17e}", z.0, z.1).unwrap();
            }
            t.push('\n');
        }
    }
    std::fs::write(d.path().join(format!("b.s{n}p")), t).unwrap();
}

/// A board of `n` ports: 1 A into port 1, `places` capacitors from port 2 on, the rest fixed.
fn deck(d: &TempDir, n: usize, places: usize, more: &str) {
    board(d, n);
    let ports: Vec<String> = (1..=n).map(|i| format!("p{i}")).collect();
    let mut t = format!(
        "* b\n.snp B \"b.s{n}p\"\nI1 0 p1 AC 1\nXB {} B\n",
        ports.join(" ")
    );
    for i in 2..=n {
        let c = if i <= places + 1 { 100 } else { 10 * i };
        // (another Rser each: no two designs are equally good)
        writeln!(t, "C{i} p{i} 0 {c}n Rser={}m Lser=0.4n", 4 + i).unwrap();
    }
    let list: Vec<String> = freqs().iter().map(|f| format!("{f:e}")).collect();
    write!(
        t,
        "{more}\n.ac list {}\n.save V(p1) V(p2) I(C3)\n.meas ac zmax max mag(V(p1))\n\
         .meas ac z2 max mag(V(p2))\n.meas ac i3 max mag(I(C3))\n.end\n",
        list.join(" ")
    )
    .unwrap();
    std::fs::write(d.path().join("a.cir"), t).unwrap();
}

/// The largest |V(p1)| of [`deck`] by hand: the arms and capacitors of ports 2 to n in parallel at
/// the middle, then the arm of port 1.
fn by_hand(n: usize, places: usize, set: &[(String, f64)]) -> f64 {
    let z = |f: f64| {
        let w = PI2 * f;
        let sum = (2..=n).fold((0.0, 0.0), |s, i| {
            let own = set
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&format!("c{i}")));
            let fixed = if i <= places + 1 { 100 } else { 10 * i } as f64 * 1e-9;
            let c = own.map_or(fixed, |x| x.1);
            // (a capacitor with Lser= has a millionth of its own in parallel to all of it)
            let y = inv((1e-3 * (4 + i) as f64, w * 0.4e-9 - 1.0 / (w * c)));
            let part = inv((y.0, y.1 + w * c * 1e-6));
            let y = inv((ARM.0 + part.0, w * ARM.1 + part.1));
            (s.0 + y.0, s.1 + y.1)
        });
        let m = inv(sum);
        (m.0 + ARM.0).hypot(m.1 + w * ARM.1)
    };
    freqs().into_iter().map(z).fold(0.0, f64::max)
}

fn study(d: &TempDir, places: usize) -> PathBuf {
    let parts: String = (2..places + 2)
        .map(|i| format!("C{i} = {{ min = \"10n\", max = \"1u\" }}\n"))
        .collect();
    let p = d.path().join("a.toml");
    std::fs::write(
        &p,
        format!(
            "deck = \"a.cir\"\nseed = 1\n[goal]\nzmax = \"minimize\"\n[optimize]\nmax_designs = 60\n[param]\n{parts}"
        ),
    )
    .unwrap();
    p
}

fn options(whole: bool) -> Opts {
    Opts {
        options: if whole {
            vec![("fs_acshort".into(), 0.0)]
        } else {
            vec![]
        },
        ..Opts::default()
    }
}

fn optimize(p: &Path, whole: bool, jobs: usize, restart: bool) -> Outcome {
    let r = opt::Request {
        file: StudyFile::read(p).unwrap(),
        path: Some(p.to_path_buf()),
        opts: options(whole),
        jobs,
        mem: None,
        max_designs: None,
        restart,
        hosts: None,
    };
    opt::optimize(&r, &AtomicBool::new(false), &mut |_| {}).unwrap_or_else(|e| panic!("{e:?}"))
}

fn values(e: &Entry) -> Vec<f64> {
    let one = |v: &Result<Num, String>| match v {
        Ok(Num::R(x)) => *x,
        Ok(Num::C(z)) => z.re.hypot(z.im),
        Err(m) => panic!("{m}"),
    };
    e.points
        .iter()
        .flat_map(|p| p.values.iter().map(|v| one(&v.1)))
        .collect()
}

/// The runs in both journals agree within 1e-9; the number that are not the same bits.
fn compare(a: &[Entry], b: &[Entry]) -> usize {
    assert_eq!(a.len(), b.len());
    let mut other = 0;
    for (a, b) in a.iter().zip(b) {
        assert_eq!((a.run, &a.set, &a.status), (b.run, &b.set, &b.status));
        // ("limit": it ran, and misses a limit)
        let ran = ["ok", "limit"].contains(&a.status.as_str());
        assert!(ran, "run {}: {} {}", a.run, a.status, a.reason);
        let (x, y) = (values(a), values(b));
        for (x, y) in x.iter().zip(&y) {
            assert!((x - y).abs() <= 1e-9 * y.abs(), "run {}: {x} {y}", a.run);
        }
        other += usize::from(x != y);
    }
    other
}

fn runs(p: &Path) -> Vec<Entry> {
    read(&p.with_extension("runs.jsonl")).unwrap()
}

fn text(p: &Path) -> String {
    std::fs::read_to_string(p.with_extension("runs.jsonl")).unwrap()
}

/// Boards of 8, 20 and 50 ports, against whole runs and against the sum by hand.
#[test]
fn boards_of_every_size() {
    for (n, places) in [(8, 3), (20, 8), (50, 20)] {
        let d = TempDir::new("fs-e2e-acshort");
        deck(&d, n, places, "");
        let p = study(&d, places);
        let whole = optimize(&p, true, 4, false);
        let all = runs(&p);
        let short = optimize(&p, false, 4, true);
        let got = runs(&p);
        // (some last digits differ, so the short way was gone)
        assert!(compare(&got, &all) > 5, "{n}");
        // the start design and the first other one are checked: their values are those of whole runs
        assert_eq!(compare(&got[..2], &all[..2]), 0, "{n}");
        assert_eq!(short.best, whole.best);
        // what is reported comes from a whole run
        assert_eq!(short.best().unwrap().reached, whole.best().unwrap().reached);
        assert_eq!(short.text(), whole.text());
        for e in &got {
            let (x, y) = (values(e)[0], by_hand(n, places, &e.set));
            assert!((x / y - 1.0).abs() < 1e-9, "{n} run {}: {x} {y}", e.run);
        }
    }
}

/// The journal of a study: the same for 1 and 8 jobs, and when it was stopped anywhere.
#[test]
fn same_journal() {
    let d = TempDir::new("fs-e2e-acshort-jobs");
    deck(&d, 20, 8, "");
    let p = study(&d, 8);
    let go = |jobs, restart| {
        optimize(&p, false, jobs, restart);
        text(&p)
    };
    let one = go(1, true);
    assert_eq!(go(8, true), one);
    let lines: Vec<&str> = one.split_inclusive('\n').collect();
    for keep in [2, lines.len() / 2, lines.len() - 1] {
        std::fs::write(p.with_extension("runs.jsonl"), lines[..keep].concat()).unwrap();
        assert_eq!(go(3, false), one, "{keep}");
    }
}

/// Real parts on X lines: another file, R L C subcircuits, or none. The same choice, report and
/// numbers as with whole runs; the same journal for 1, 4 and 8 jobs and after a stop.
#[test]
fn chosen_parts() {
    let d = TempDir::new("fs-e2e-acshort-parts");
    // (X9 is on a net of its own: no part of it moves a goal)
    let mut more = String::from(
        ".snp Q \"q.s2p\" dc=open\n.subckt rlc a b params: c=1n\nR1 a 1 5m\nL1 1 2 0.4n\nC1 2 b {c}\n\
         .ends\n.subckt two a b\nC1 a b 47n Rser=20m\nC2 a b 1n\n.ends\nR9 x 0 1\nX9 x 0 two\n",
    );
    for i in 2..8 {
        writeln!(more, "X{i} p{i} 0 rlc c=100n").unwrap();
    }
    deck(&d, 20, 0, &more);
    // 10 Ohm in series from port to port
    let part: String = freqs()
        .iter()
        .map(|f| format!("{f:e} 0.0909090909090909 0 0.909090909090909 0 0.909090909090909 0 0.0909090909090909 0\n"))
        .collect();
    std::fs::write(d.path().join("q.s2p"), format!("# HZ S RI R 50\n{part}")).unwrap();
    let p = d.path().join("a.toml");
    for (goal, code) in [
        ("zmax = \"minimize\"", 0),
        ("zmax = { max = 7 }\nz2 = \"minimize\"", 0),
        ("zmax = { max = 0.01 }\nz2 = { max = 0.02 }", 7),
    ] {
        let places: String = (2..10)
            .filter(|i| *i != 8)
            .map(|i| format!("X{i} = {{ parts = \"c\" }}\n"))
            .collect();
        std::fs::write(
            &p,
            format!(
                "deck = \"a.cir\"\nseed = 1\n[parts]\nc = [\"rlc c=100n\", \"rlc c=1u\", \"two\", \"Q\", \
                 \"open\"]\n[param]\n{places}[goal]\n{goal}\n[optimize]\nmax_designs = 120\n"
            ),
        )
        .unwrap();
        let whole = optimize(&p, true, 4, true);
        let all = runs(&p);
        let short = optimize(&p, false, 1, true);
        let one = text(&p);
        assert!(compare(&runs(&p), &all) > 5, "{goal}");
        assert_eq!((short.exit_code(), whole.exit_code()), (code, code));
        assert_eq!(short.text(), whole.text());
        assert_eq!(short.best, whole.best);
        for jobs in [4, 8] {
            let o = optimize(&p, false, jobs, true);
            assert_eq!(
                (text(&p), o.text(), o.json()),
                (one.clone(), short.text(), short.json())
            );
        }
        let half: Vec<&str> = one.split_inclusive('\n').take(70).collect();
        std::fs::write(p.with_extension("runs.jsonl"), half.concat()).unwrap();
        optimize(&p, false, 4, false);
        assert_eq!(text(&p), one);
    }
}

/// Where the rest of the circuit does not stay the same, every run is a whole one: the same bits.
#[test]
fn whole_runs() {
    let ntc = "RT p8 0 1 tc=0.004";
    for (more, extra) in [
        // a part whose small signal depends on the bias
        (
            "V9 s 0 1\nRS s p8 100\nD1 p8 0 DX\n.model DX D(IS=1e-14 CJO=100p)",
            "",
        ),
        // a parameter that also reaches the fixed part
        (".param g=1\nRG p8 0 {g*1k}", "g = { min = 1, max = 2 }"),
        // another temperature
        (ntc, "[condition]\ntemp = [50, 80]"),
        // a coupling: its number stands with the two coils
        (
            "L1 p8 k 10n\nRa k 0 1\nL2 m 0 10n\nRb m 0 0.1\nK1 L1 L2 0.5",
            "K1 = { min = 0.1, max = 0.9 }",
        ),
    ] {
        let d = TempDir::new("fs-e2e-acshort-whole");
        deck(&d, 8, 3, more);
        let p = study(&d, 3);
        let toml = std::fs::read_to_string(&p).unwrap();
        std::fs::write(&p, format!("{toml}{extra}\n")).unwrap();
        optimize(&p, true, 4, false);
        let all = runs(&p);
        let o = optimize(&p, false, 4, true);
        // (not because a check failed)
        assert!(!o.warnings.iter().any(|w| w == SHORT_WARNING), "{more}");
        let got = runs(&p);
        for (a, b) in got.iter().zip(&all) {
            let as_written = a.set.iter().any(|(n, v)| n == "g" && *v == 1.0);
            let other = compare(std::slice::from_ref(a), std::slice::from_ref(b));
            assert!(as_written || other == 0, "{more}: run {}", a.run);
        }
    }
}

/// The kept numbers have a limit; the lists of the deck do not matter for it.
#[test]
fn size_limit() {
    let d = TempDir::new("fs-e2e-acshort-size");
    deck(&d, 50, 20, "");
    let p = d.path().join("a.cir");
    let text = std::fs::read_to_string(&p).unwrap();
    let names: Vec<String> = (2..22).map(|i| format!("c{i}")).collect();
    let mut found = Vec::new();
    for points in [100, 60_000] {
        let line = |l: &str| match l.starts_with(".ac ") {
            true => format!(".ac lin {points} 1meg 1g\n"),
            false => format!("{l}\n"),
        };
        std::fs::write(&p, text.lines().map(line).collect::<String>()).unwrap();
        let c = fs_front::load(&p, &Default::default()).unwrap().circuits[0].clone();
        let short = fs_cli::engine::short(&c, &names, Opts::default().spec, &Default::default());
        found.push(short.is_some());
    }
    assert_eq!(found, [true, false]);
}

/// A check that fails: one warning, every run whole, and a study that goes on stays there.
#[test]
fn gives_up() {
    let d = TempDir::new("fs-e2e-acshort-off");
    deck(&d, 8, 3, "");
    let p = study(&d, 3);
    optimize(&p, true, 4, false);
    let all = runs(&p);
    optimize(&p, false, 4, true);
    let good = text(&p);
    // the first run as if its check had failed
    let mut lines: Vec<&str> = good.lines().collect();
    let bad = lines[1].strip_suffix('}').unwrap();
    let bad = format!("{bad},\"notices\":[\"{SHORT_OFF}\"]}}");
    lines[1] = &bad;
    std::fs::write(p.with_extension("runs.jsonl"), lines[..3].join("\n") + "\n").unwrap();
    let o = optimize(&p, false, 4, false);
    let warned = |o: &Outcome| o.warnings.iter().filter(|w| *w == SHORT_WARNING).count();
    assert_eq!(warned(&o), 1);
    assert_eq!(compare(&runs(&p), &all), 0);
    let done = text(&p);
    let half: Vec<&str> = done.split_inclusive('\n').take(20).collect();
    std::fs::write(p.with_extension("runs.jsonl"), half.concat()).unwrap();
    let o = optimize(&p, false, 4, false);
    assert_eq!((warned(&o), text(&p)), (1, done));
}
