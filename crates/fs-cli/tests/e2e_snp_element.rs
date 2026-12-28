//! End to end: an S-parameter file as a circuit element (`.snp` card). The reference is
//! always the network itself: its file is written by our own `--snp`, then the network in a test
//! bench is replaced by the file. Every deck with an element also runs in check mode (T0 = T1).

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::{Run, complex, real, tmp_tag, try_run_text};
use fs_spec::OutputTimeout;

/// 4 k (the simulator's constant).
const K4: f64 = 4.0 * 1.3806503e-23;

/// A directory of its own, removed at the end.
struct Dir(PathBuf);
impl Dir {
    fn new() -> Dir {
        let d = std::env::temp_dir().join(format!("fs-snpel-{}", tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn write(&self, name: &str, text: &str) -> String {
        let p = self.0.join(name);
        std::fs::write(&p, text).unwrap();
        p.display().to_string()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// Runs in check mode, then plainly with doubles in the raw file.
fn run(text: &str) -> Run {
    try_run(text).unwrap_or_else(|e| panic!("{e}\n{text}"))
}
fn try_run(text: &str) -> Result<Run, String> {
    try_run_text("snpel", text, &["--mode", "check"])?;
    try_run_text("snpel", text, &["--raw-double"])
}
fn fails(text: &str) -> String {
    match try_run_text("snpel", text, &[]) {
        Err(e) => e,
        Ok(_) => panic!("must not run:\n{text}"),
    }
}

/// The Touchstone file our own `--snp` writes for `deck`; its path.
fn file_of(dir: &Dir, name: &str, deck: &str) -> String {
    let d = dir.write(&format!("{name}.net"), deck);
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["-b", &d, "--snp"])
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        o.status.success(),
        "{}\n{deck}",
        String::from_utf8_lossy(&o.stderr)
    );
    let made: Vec<PathBuf> = std::fs::read_dir(&dir.0)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_stem().is_some_and(|s| s == name) && is_snp(p))
        .collect();
    assert_eq!(made.len(), 1, "{made:?}");
    made[0].display().to_string()
}
fn is_snp(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.starts_with('s') && e.ends_with('p'))
}

/// The largest difference of a complex column, relative to its largest value.
fn differ(a: &Run, ca: &str, b: &Run, cb: &str) -> f64 {
    let (x, y) = (
        complex(&a.plots[0], &ca.to_lowercase()),
        complex(&b.plots[0], &cb.to_lowercase()),
    );
    assert_eq!(x.len(), y.len());
    let (mut d, mut m) = (0.0, 0.0);
    for (x, y) in x.iter().zip(&y) {
        d = fs_spec::fmax(d, fs_libm::hypot(x.0 - y.0, x.1 - y.1));
        m = fs_spec::fmax(m, fs_libm::hypot(y.0, y.1));
    }
    assert!(m > 0.0, "{cb} is 0");
    d / m
}

/// A lossy two-port filter with a DC path to ground, not symmetric.
const FILTER: &str = "\
.subckt filt a b
L1 a m 8n Rser=0.4
C1 m 0 3p Rser=0.2
R1 m 0 700
L2 m b 5n Rser=0.3
C2 b 0 2p Rser=0.1
.ends
";
const SWEEP: &str = ".ac lin 200 20meg 4g";

/// The file of [`FILTER`] for 50 and 75 ohm.
fn filter_file(dir: &Dir) -> String {
    file_of(
        dir,
        "filt",
        &format!(
            "* file\nV1 a 0 AC 1 Rser=50\nXD a b filt\nV2 b 0 0 Rser=75\n{FILTER}.net V1 V2\n{SWEEP}\n.end\n"
        ),
    )
}

/// A test bench with other impedances than those of the file.
fn bench(dut: &str, analysis: &str) -> String {
    format!(
        "* bench\nV1 s 0 DC 1 AC 1\nRs s in 10\nCs in 0 1p\n{dut}\nRl out 0 1k\nLl out 0 100n Rser=30\n\
         {analysis}\n.end\n"
    )
}

#[test]
fn a_file_is_the_network() {
    let dir = Dir::new();
    let file = filter_file(&dir);
    let own = format!("X1 in out filt\n{FILTER}");
    let el = format!(".snp F1 \"{file}\"\nX1 in out F1");
    let (a, b) = (run(&bench(&el, SWEEP)), run(&bench(&own, SWEEP)));
    for (x, y) in [
        ("V(in)", "V(in)"),
        ("V(out)", "V(out)"),
        ("I1(X1)", "Ix(1:A)"),
        ("I2(X1)", "Ix(1:B)"),
    ] {
        let d = differ(&a, x, &b, y);
        assert!(d < 1e-11, "{x}: {d:e}");
    }
    // the file has no row at 0 Hz: the value used is named
    assert!(
        a.log.contains("no value at 0 Hz") && a.log.contains("cannot be seen in this file"),
        "{}",
        a.log
    );
    // between the points, up to the last one
    let fine = ".ac lin 731 25meg 4g";
    let (a, b) = (run(&bench(&el, fine)), run(&bench(&own, fine)));
    for v in ["V(in)", "V(out)"] {
        let d = differ(&a, v, &b, v);
        assert!(d < 2e-4, "{v}: {d:e}");
    }
    assert!(!a.log.contains("the analysis"), "{}", a.log);

    // passive: thermal noise at the temperature of the deck, whatever the temperature of the file
    for t in ["", ".temp 85\n"] {
        let noise = format!("{t}.noise V(out) V1 lin 200 20meg 4g");
        let (a, b) = (run(&bench(&el, &noise)), run(&bench(&own, &noise)));
        let (x, y) = (
            real(&a.plots[0], "v(onoise)").to_vec(),
            real(&b.plots[0], "v(onoise)").to_vec(),
        );
        for (x, y) in x.iter().zip(&y) {
            assert!((x / y - 1.0).abs() < 1e-9, "{x:e} {y:e}");
        }
    }
}

/// The file of an element is the file again, also for other reference impedances on the way.
#[test]
fn there_and_back() {
    let dir = Dir::new();
    let file = filter_file(&dir);
    let again = |name: &str, from: &str, r1: f64, r2: f64| {
        file_of(
            &dir,
            name,
            &format!(
                "* again\nV1 a 0 AC 1 Rser={r1}\n.snp F \"{from}\"\nX1 a b F\nV2 b 0 0 Rser={r2}\n\
                 .net V1 V2\n{SWEEP}\n.end\n"
            ),
        )
    };
    let other = again("other", &file, 5.0, 600.0);
    let back = again("back", &other, 50.0, 75.0);
    let net = |p: &str| {
        let t = fs_sparam::touchstone::read(&std::fs::read(p).unwrap()).unwrap();
        t.net
    };
    let (a, b, o) = (net(&file), net(&back), net(&other));
    assert_eq!(o.z0(), [5.0, 600.0]);
    assert_eq!((a.f(), a.z0()), (b.f(), b.z0()));
    for (x, y) in a.s().iter().zip(b.s()) {
        let d = fs_libm::hypot(x.re - y.re, x.im - y.im);
        assert!(d < 1e-12, "{x:?} {y:?}");
    }
}

/// One port, and four ports in all three forms of the nodes.
#[test]
fn ports_and_node_forms() {
    let dir = Dir::new();
    // one port: a lossy resonator
    let one = "R1 a m 5\nL1 m 0 10n Rser=0.5\nC1 m 0 1p Rser=0.1\n";
    let f1 = file_of(
        &dir,
        "one",
        &format!("* 1\nV1 a 0 AC 1 Rser=50\n{one}.net V1\n{SWEEP}\n.end\n"),
    );
    let head = "* t\nV1 s 0 AC 1\nR0 s a 200\n";
    let a = run(&format!("{head}.snp z {f1}\nX1 a Z\n{SWEEP}\n.end\n"));
    let b = run(&format!("{head}.snp z {f1}\nX1 a 0 Z\n{SWEEP}\n.end\n"));
    let c = run(&format!("{head}{one}{SWEEP}\n.end\n"));
    assert!(differ(&a, "V(a)", &c, "V(a)") < 1e-11);
    assert_eq!(differ(&a, "V(a)", &b, "V(a)"), 0.0);

    // four ports: two coupled, terminated lines of lumped parts
    let four = "\
.subckt four a b c d g
L1 a m 4n Rser=0.2
L2 m c 4n Rser=0.2
L3 b n 4n Rser=0.2
L4 n d 4n Rser=0.2
C1 m g 1p Rser=0.5
C2 n g 1p Rser=0.5
C3 m n 0.4p Rser=0.5
R1 m g 2k
R2 n g 3k
.ends
";
    let f4 = file_of(
        &dir,
        "four",
        &format!(
            "* 4\nV1 a 0 AC 1 Rser=50\nV2 b 0 0 Rser=40\nV3 c 0 0 Rser=75\nV4 d 0 0 Rser=60\n\
             XD a b c d 0 four\n{four}.net V1 V2 V3 V4\n{SWEEP}\n.end\n"
        ),
    );
    let bench = |dut: &str, g: &str| {
        format!(
            "* t\nV1 s 0 AC 1\nR1 s a 30\nR2 b 0 90\nR3 c 0 20\nR4 d {g} 500\nRg g 0 7\nCg g 0 1p\n\
             {dut}\n{SWEEP}\n.end\n"
        )
    };
    let card = format!(".snp F {f4}\n");
    let all = ["V(a)", "V(b)", "V(c)", "V(d)"];
    // reference = ground
    let (x, y) = (
        run(&bench(&format!("{card}X1 a b c d F"), "0")),
        run(&bench(&format!("X1 a b c d 0 four\n{four}"), "0")),
    );
    for v in all {
        assert!(differ(&x, v, &y, v) < 1e-11, "{v}");
    }
    // common reference on a node that moves, inside a subcircuit: every current of the reference
    // node leaves through its port
    let sub = ".subckt w a b c d g\nX1 a b c d g F\n.ends\n";
    let own = format!("XW a b c d g four\n{four}");
    let x = run(&bench(&format!("{card}{sub}XW a b c d g w"), "g"));
    let y = run(&bench(&own, "g"));
    for v in all.iter().chain(&["V(g)", "Ix(W:A)", "Ix(W:G)"]) {
        let d = differ(&x, v, &y, v);
        assert!(d < 1e-10, "{v}: {d:e}");
    }
    // a pair per port, all `-` nodes tied together, and Xyce's form of the same
    let p = run(&bench(&format!("{card}X1 a g b g c g d g F"), "g"));
    let q = run(&bench(
        &format!("YLIN X1 a g b g c g d g M\n.model M LIN TSTONEFILE={f4}"),
        "g",
    ));
    for v in all.iter().chain(&["V(g)"]) {
        let d = differ(&p, v, &y, v);
        assert!(d < 1e-10, "{v}: {d:e}");
        assert_eq!(differ(&p, v, &q, v), 0.0);
    }
    assert_eq!(differ(&p, "I3(X1)", &q, "I3(X1)"), 0.0);
}

/// S(0): the row at 0 Hz, the low end of the data, `dc=`; used by `.op`, `.dc`, `.step`.
#[test]
fn value_at_dc() {
    let dir = Dir::new();
    // 30 ohm in series between 50 ohm ports: S11 = 3/13, S21 = 10/13
    let pad = |first: &str| {
        let mut t = String::from("# MHZ S RI R 50\n");
        for f in first.split(' ') {
            let (a, b) = (3.0 / 13.0, 10.0 / 13.0);
            t += &format!("{f} {a} 0 {b} 0 {b} 0 {a} 0\n");
        }
        t
    };
    let row = dir.write("row.s2p", &pad("0 10 20 30 40"));
    let flat = dir.write("flat.s2p", &pad("10 20 30 40"));
    let high = dir.write("high.s2p", &pad("1000 1010 1020 1030"));
    let op = |card: &str, more: &str| {
        run(&format!(
            "* op\nV1 a 0 5\n.snp F {card}\nX1 a b F\nR1 b 0 70\nR2 b 0 1g\n{more}\n.end\n"
        ))
    };
    let v = |r: &Run| real(&r.plots[0], "v(b)")[0];
    // 30 ohm + 70 ohm
    for (card, want, log) in [
        (row.clone(), 3.5, None),
        (flat.clone(), 3.5, Some("port 1 to 2: 30")),
        (format!("{high} dc=thru"), 5.0, Some("dc= is")),
        (format!("{high} dc=(3/13, 10/13, 10/13, 3/13)"), 3.5, None),
        (format!("{row} dc=open"), 0.0, Some("dc= is")),
    ] {
        let r = op(&card, ".op");
        assert!((v(&r) - want).abs() < 1e-6, "{card}: {}", v(&r));
        match log {
            Some(l) => assert!(r.log.contains(l), "{card}: {}", r.log),
            None if card == row => assert!(!r.log.contains("S-parameter file"), "{}", r.log),
            None => {}
        }
    }
    // every port shorted: 5 V behind 100 ohm
    let r = run(&format!(
        "* short\nV1 s 0 5\nRs s a 100\n.snp F {row} dc=short\nX1 a b F\nR1 b 0 70\n.op\n.end\n"
    ));
    assert!((real(&r.plots[0], "i1(x1)")[0] - 0.05).abs() < 1e-8);
    let r = op(&row, ".op");
    let i = real(&r.plots[0], "i1(x1)")[0];
    assert!((i - 0.05).abs() < 1e-8, "{i}");
    let r = op(&row, ".dc V1 0 10 5");
    assert!((real(&r.plots[0], "v(b)")[2] - 7.0).abs() < 1e-6);
    // a parameter in dc=, stepped: a series resistor {x}
    let r = op(
        &format!("{row} dc=({{x/(x+100)}} {{100/(x+100)}} {{100/(x+100)}} {{x/(x+100)}})"),
        ".step param x list 30 70\n.op",
    );
    let both: Vec<f64> = (r.plots.iter())
        .flat_map(|p| real(p, "v(b)").to_vec())
        .collect();
    assert!(
        both.len() == 2 && (both[0] - 3.5).abs() < 1e-6 && (both[1] - 2.5).abs() < 1e-6,
        "{both:?}"
    );

    let e = |card: &str| {
        fails(&format!(
            "* e\nV1 a 0 5\n.snp F {card}\nX1 a b F\nR1 b 0 70\n.op\n.end\n"
        ))
    };
    // too narrow a band to continue: the resistance of the part, and the log says how sure that is
    let r = op(&high, ".op");
    assert!((v(&r) - 3.5).abs() < 1e-6 && r.log.contains("taken as most likely: port 1 to 2: 30"));
    assert!(e(&format!("{row} dc=(1, 0, 0)")).contains("4 S value(s)"));
    assert!(e(&format!("{row} dc=(2, 0, 0, 0)")).contains("gain"));
    // a series capacitor is an open circuit, also without dc=
    let c = file_of(
        &dir,
        "cap",
        &format!(
            "* c\nV1 a 0 AC 1 Rser=50\nC1 a b 20p\nV2 b 0 0 Rser=50\n.net V1 V2\n{SWEEP}\n.end\n"
        ),
    );
    for card in [c.clone(), format!("{c} dc=open")] {
        let r = op(&card, ".op");
        assert!(real(&r.plots[0], "v(b)")[0].abs() < 1e-6);
        let seen = r.log.contains("continued from the low end");
        assert_eq!(seen, card == c, "{}", r.log);
    }
}

/// Outside the band of the file: the rule, and that the log says it.
#[test]
fn outside_the_band() {
    let dir = Dir::new();
    let file = filter_file(&dir);
    let el = format!(".snp F1 {file}\nX1 in out F1");
    let r = run(&bench(&el, ".ac list 1meg 4g 8g"));
    assert!(
        r.log.contains("starts at 20 MHz, the analysis at 1 MHz")
            && r.log.contains("ends at 4 GHz, the analysis goes to 8 GHz"),
        "{}",
        r.log
    );
    let own = run(&bench(
        &format!("X1 in out filt\n{FILTER}"),
        ".ac list 1meg 4g 8g",
    ));
    let (a, b) = (
        complex(&r.plots[0], "v(out)"),
        complex(&own.plots[0], "v(out)"),
    );
    // the curve to the value at 0 Hz is close to the network
    let d = fs_libm::hypot(a[0].0 - b[0].0, a[0].1 - b[0].1);
    assert!(d < 1e-3, "{d:e}");
}

/// Noise parameters of the file, against their definition for two sources.
#[test]
fn noise_block_of_an_amplifier() {
    let dir = Dir::new();
    let (nfmin, gopt, rn) = (1.2, (0.3, 0.25), 11.0);
    let mut t = String::from("# GHZ S RI R 50\n");
    for f in ["1", "2", "3", "4", "5"] {
        t += &format!("{f} 0.2 -0.1 -3 1 0.05 0.01 0.1 0.3\n");
    }
    let quiet = dir.write("noblock.s2p", &t);
    let (mag, ang) = (
        fs_libm::hypot(gopt.0, gopt.1),
        fs_libm::atan2(gopt.1, gopt.0).to_degrees(),
    );
    for f in ["1", "5"] {
        t += &format!("{f} {nfmin} {mag} {ang} {}\n", rn / 50.0);
    }
    let file = dir.write("amp.s2p", &t);
    let deck = |file: &str, rs: f64, keys: &str, sweep: &str| {
        format!(
            "* amp\nV1 s 0 AC 1\nRs s a {rs}\n.snp A {file} dc=short {keys}\nX1 a b A\nRl b 0 80\n\
             .noise V(b) V1 {sweep}\n.end\n"
        )
    };
    for rs in [50.0, 20.0] {
        let r = run(&deck(&file, rs, "active=1", "lin 9 1g 5g"));
        let p = &r.plots[0];
        let (on, gain, vs, vl) = (
            real(p, "v(onoise)"),
            real(p, "gain"),
            real(p, "v(rs)"),
            real(p, "v(rl)"),
        );
        let gs = (rs - 50.0) / (rs + 50.0);
        let fmin = fs_libm::pow(10.0, nfmin / 10.0);
        let sq = |x: f64, y: f64| x * x + y * y;
        let want = fmin
            + 4.0 * rn / 50.0 * sq(gs - gopt.0, gopt.1)
                / ((1.0 - gs * gs) * sq(1.0 + gopt.0, gopt.1));
        for k in 0..on.len() {
            let own = on[k] * on[k] - vs[k] * vs[k] - vl[k] * vl[k];
            let f = 1.0 + own / (K4 * 290.0 * rs * gain[k] * gain[k]);
            assert!((f / want - 1.0).abs() < 1e-6, "Rs {rs}: F {f}, want {want}");
        }
        assert!(r.log.contains("active=1: gain"), "{}", r.log);
    }
    // outside the noise block
    let r = run(&deck(&file, 50.0, "active=1", "lin 3 0.5g 5g"));
    assert!(
        r.log.contains("its noise data covers 1 GHz to 5 GHz"),
        "{}",
        r.log
    );
    // without active=1 the gain is recognised: the same result, and a warning
    let auto = run(&deck(&file, 50.0, "", "lin 3 1g 5g"));
    let told = run(&deck(&file, 50.0, "active=1", "lin 3 1g 5g"));
    assert_eq!(differ(&auto, "V(onoise)", &told, "V(onoise)"), 0.0);
    let line = ".ac uses the data as they are";
    assert!(auto.log.contains(line) && auto.log.contains("an active part"));
    assert!(!told.log.contains(line), "{}", told.log);
    // gain without noise data: noise of the rest of the circuit only, a lower bound
    let bound = |r: &Run| {
        assert!(r.log.contains("lower bounds"), "{}", r.log);
        let p = &r.plots[0];
        let (on, vs, vl) = (real(p, "v(onoise)"), real(p, "v(rs)"), real(p, "v(rl)"));
        for k in 0..on.len() {
            let rest = vs[k] * vs[k] + vl[k] * vl[k];
            assert!((on[k] * on[k] / rest - 1.0).abs() < 1e-9);
        }
        assert!(on[0] < real(&told.plots[0], "v(onoise)")[0]);
    };
    bound(&run(&deck(&quiet, 50.0, "active=1", "lin 3 1g 5g")));
    bound(&run(&deck(&quiet, 50.0, "", "lin 3 1g 5g")));
    // parameters no two-port can have: left out, with both lines
    let bad = dir.write(
        "bad.s2p",
        &t.replace(&format!("{}\n", rn / 50.0), "0.001\n"),
    );
    let r = run(&deck(&bad, 50.0, "active=1", "lin 3 1g 5g"));
    assert!(r.log.contains("no real two-port"), "{}", r.log);
    bound(&r);
    // .ac needs no noise data
    let r = run(&bench(
        &format!(".snp A {bad} active=1 dc=short\nX1 in out A"),
        ".ac lin 3 1g 5g",
    ));
    assert!(
        r.log.contains("no real two-port") && r.log.contains("not used"),
        "{}",
        r.log
    );
}

/// A passive part whose data shows gain by measurement error is no amplifier: `.ac` takes the data as
/// they are, the noise is thermal, and the log says so once.
#[test]
fn gain_of_a_passive_part_is_an_error() {
    let dir = Dir::new();
    // a through with 2 %, or at single points 40 %, too much; the same with one direction only
    let thru = |name: &str, over: f64, back: f64, points: std::ops::Range<usize>| {
        let mut t = String::from("# MHZ S RI R 50\n0 0 0 1 0 1 0 0 0\n");
        for k in 1..=20 {
            let g = if points.contains(&k) { over } else { 0.98 };
            t += &format!("{} 0 0 {g} 0 {} 0 0 0\n", 10 * k, g * back);
        }
        dir.write(name, &t)
    };
    let deck = |file: &str, keys: &str| {
        format!(
            "* g\nV1 s 0 AC 1\nRs s a 50\n.snp A {file} {keys}\nX1 a b A\nRl b 0 50\n\
             .noise V(b) V1 lin 3 10meg 200meg\n.end\n"
        )
    };
    let count = |r: &Run| r.log.matches(".ac uses the data as they are").count();
    for (file, words) in [
        (
            thru("two.s2p", 1.02, 1.0, 1..21),
            "alike in both directions",
        ),
        (thru("few.s2p", 1.4, 1.0, 9..12), "alike in both directions"),
        (
            thru("slight.s2p", 1.025, 0.2, 1..21),
            "too little for an active part",
        ),
    ] {
        let r = run(&deck(&file, ""));
        assert_eq!(count(&r), 1, "{}", r.log);
        assert!(
            r.log.contains(words) && r.log.contains("active=1"),
            "{}",
            r.log
        );
        assert!(!r.log.contains("lower bounds"), "{}", r.log);
        // active=1 still means what it says
        let r = run(&deck(&file, "active=1"));
        assert!(
            r.log.contains("active=1: gain") && count(&r) == 0,
            "{}",
            r.log
        );
    }
    for (file, words) in [
        (thru("amp.s2p", 1.4, 0.1, 1..21), "in the two directions"),
        (thru("all.s2p", 1.4, 1.0, 1..21), "most of the band"),
    ] {
        let r = run(&deck(&file, ""));
        assert!(
            r.log.contains(words) && r.log.contains("active=0"),
            "{}",
            r.log
        );
        assert!(r.log.contains("lower bounds"), "{}", r.log);
        let r = run(&deck(&file, "active=0"));
        assert!(!r.log.contains("lower bounds"), "{}", r.log);
    }
}

/// Files without a 0 Hz row whose low end does not show the value: they run with the most likely one.
#[test]
fn a_value_at_dc_is_always_found() {
    let dir = Dir::new();
    // series Z or shunt Z between 50 ohm ports, three digits: too coarse for the exact rule
    let part = |name: &str, series: bool, z: &dyn Fn(f64) -> (f64, f64)| {
        let mut t = String::from("# MHZ S RI R 50\n");
        for k in 0..40 {
            let f = fs_libm::pow(10.0, f64::from(k) * 0.05);
            let z = z(f * 1e6);
            // S11 = z/(z + 100), S21 = 100/(z + 100); to ground -25/(z + 25), z/(z + 25)
            let div = |a: (f64, f64), b: (f64, f64)| {
                let d = b.0 * b.0 + b.1 * b.1;
                ((a.0 * b.0 + a.1 * b.1) / d, (a.1 * b.0 - a.0 * b.1) / d)
            };
            let (r, t2) = if series {
                let d = (z.0 + 100.0, z.1);
                (div(z, d), div((100.0, 0.0), d))
            } else {
                let d = (z.0 + 25.0, z.1);
                (div((-25.0, 0.0), d), div(z, d))
            };
            t += &format!(
                "{f} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3}\n",
                r.0, r.1, t2.0, t2.1, t2.0, t2.1, r.0, r.1
            );
        }
        dir.write(name, &t)
    };
    let w = std::f64::consts::TAU;
    let cap = |f: f64| (0.01, -1.0 / (w * f * 1e-6));
    let small = |f: f64| (0.01, w * f * 1e-6);
    let v = |file: &str, keys: &str| {
        let r = run(&format!(
            "* dc\nV1 a 0 5\n.snp F {file} {keys}\nX1 a b F\nR1 b 0 1k\n.op\n.end\n"
        ));
        (real(&r.plots[0], "v(b)")[0], r.log)
    };
    let said = |log: &str| {
        log.contains("no value at 0 Hz") && log.contains("most likely") && log.contains("dc= sets")
    };
    let ser = part("ser.s2p", true, &cap);
    let (b, log) = v(&ser, "");
    assert!(
        b.abs() < 1e-3 && said(&log) && log.contains("open"),
        "{b} {log}"
    );
    assert!(log.contains("acts as a capacitor"), "{log}");
    let (b, log) = v(&part("shu.s2p", false, &cap), "");
    assert!((b - 5.0).abs() < 1e-3 && said(&log), "{b} {log}");
    let (b, log) = v(&part("ind.s2p", true, &small), "");
    assert!(
        (b - 5.0).abs() < 0.02 && log.contains("no value at 0 Hz"),
        "{b} {log}"
    );
    // the user knows better
    let (b, log) = v(&ser, "dc=thru");
    assert!((b - 5.0).abs() < 1e-3 && !said(&log), "{b} {log}");
}

#[test]
fn a_coarse_file_is_named() {
    let dir = Dir::new();
    // a matched line of 1 ns, points every 0.4 GHz
    let f = file_of(
        &dir,
        "line",
        "* l\nV1 a 0 AC 1 Rser=50\nT1 a 0 b 0 Td=1n Z0=50\nV2 b 0 0 Rser=50\n.net V1 V2\n\
         .ac lin 20 0.4g 8g\n.end\n",
    );
    let r = run(&bench(
        &format!(".snp L {f} dc=thru\nX1 in out L"),
        ".ac lin 5 0.4g 8g",
    ));
    assert!(r.log.contains("the points are too far apart"), "{}", r.log);
}

#[test]
fn refusals() {
    let dir = Dir::new();
    let file = filter_file(&dir);
    let e = |dut: &str| fails(&bench(dut, SWEEP));
    let card = format!(".snp F {file}");
    for (dut, words) in [
        (
            ".snp F nofile.s2p\nX1 in out F".to_string(),
            "file not found",
        ),
        (format!("{card}\nX1 in F"), "2 (reference = ground), 3"),
        (format!("{card}\nX1 in out F n=2"), "after the block name"),
        (format!("{card}\nX1 in out F m=0"), "need a number > 0"),
        (
            format!("{card} gain=1\nX1 in out F"),
            "gain= is not supported",
        ),
        (format!("{card} active=2\nX1 in out F"), "0 or 1"),
        (
            format!("{card} open\nX1 in out F"),
            "`open` is not key=value",
        ),
        (
            ".snp F\nX1 in out F".to_string(),
            ".snp needs a name and a file",
        ),
        (
            format!("{card}\n{card}\nX1 in out F"),
            "two S-parameter blocks",
        ),
        (
            format!("{card}\nX1 in out F\n.subckt F a b\nR1 a b 1\n.ends"),
            "of a subcircuit",
        ),
        (
            format!("YLIN X1 in out M\n.model M LIN TSTONEFILE={file}"),
            "4 (a pair per port)",
        ),
        (
            format!("YLIN X1 in 0 out 0 M\n.model M LIN TSTONEFILE={file} ISC_FD=true"),
            "isc_fd= is not supported",
        ),
        (
            "YLIN X1 in 0 out 0 M\n.model M LIN INTERPOLATION=1".to_string(),
            "needs TSTONEFILE=",
        ),
    ] {
        let got = e(&dut);
        assert!(got.contains(words), "{dut}\nwant: {words}\ngot: {got}");
    }
    let broken = dir.write("broken.s2p", "# MHZ S RI R 50\n1 0 0 1 0 1 0\n");
    assert!(e(&format!(".snp F {broken}\nX1 in out F")).contains("broken.s2p"));
    let short = dir.write("short.s1p", "# MHZ S RI R 50\n1 0 0\n2 0 0\n");
    assert!(e(&format!(".snp F {short}\nX1 in F\nR9 in out 1")).contains("2 points"));
}

/// The noise parameters of the file come back from `.net noise=1`, at its rows and for other
/// impedances on the way; a passive file has those of its network.
#[test]
fn noise_parameters_there_and_back() {
    let dir = Dir::new();
    let decks = common::root().join("tests/decks/snp");
    let amp = decks.join("amp.s2p").display().to_string();
    let data = fs_sparam::touchstone::read(&std::fs::read(&amp).unwrap()).unwrap();
    let rows = data.net.noise();
    assert_eq!(rows.len(), 3);
    let deck = |dut: &str, sweep: &str| {
        format!(
            "* np\nV1 a 0 AC 1 Rser=50\n{dut}\nV2 b 0 0 Rser=20\n.net V1 V2 noise=1\n{sweep}\n.end\n"
        )
    };
    let r = run(&deck(
        &format!(".snp A {amp} active=1 dc=short\nX1 a b A"),
        ".ac list 1g 3g 5g",
    ));
    let p = &r.plots[0];
    let near = |a: f64, b: f64, what: &str| {
        assert!(
            (a - b).abs() < 1e-9 * fs_spec::fmax(b.abs(), 1.0),
            "{what}: {a}, want {b}"
        );
    };
    for (k, w) in rows.iter().enumerate() {
        near(complex(p, "nfmin(v1)")[k].0, w.nfmin_db, "NFmin");
        near(complex(p, "rn(v1)")[k].0, w.rn, "Rn");
        let g = complex(p, "gopt(v1)")[k];
        near(g.0, w.gopt.re, "Gopt");
        near(g.1, w.gopt.im, "Gopt");
    }

    let file = filter_file(&dir);
    let el = run(&deck(&format!(".snp F {file}\nX1 a b F"), SWEEP));
    let own = run(&deck(&format!("X1 a b filt\n{FILTER}"), SWEEP));
    for v in ["NF(v1)", "NFmin(v1)", "Rn(v1)", "Gopt(v1)"] {
        let d = differ(&el, v, &own, v);
        assert!(d < 1e-7, "{v}: {d:e}");
    }
}

/// Between 0 Hz and the first point of the file: a capacitor stays a capacitor in `.ac`, `.net` and
/// `.noise`, with and without a row at 0 Hz, and `.tran` of the same file agrees.
#[test]
fn a_capacitor_below_the_first_point() {
    let dir = Dir::new();
    let c = 100e-9;
    let tau = std::f64::consts::TAU;
    // `esr` in series with the capacitor
    let text = |row: bool, ground: bool, c: f64, esr: f64| {
        let mut t = String::from("# HZ S RI R 50\n");
        if row {
            t += if ground {
                "0 0 0 1 0 1 0 0 0\n"
            } else {
                "0 1 0 0 0 0 0 1 0\n"
            };
        }
        for k in 1..=60 {
            let f = 1e6 * f64::from(k);
            // between the ports S21 = 100 / (100 + Z), S11 = 1 - S21; to ground S21 = Z / (Z + 25), S11 = S21 - 1
            let x = -1.0 / (tau * f * c);
            let (r, own, sign) = if ground {
                (25.0, (esr, x), -1.0)
            } else {
                (100.0, (100.0, 0.0), 1.0)
            };
            let d = (esr + r) * (esr + r) + x * x;
            let (p, q) = (
                (own.0 * (esr + r) + own.1 * x) / d,
                (own.1 * (esr + r) - own.0 * x) / d,
            );
            let (a, b) = (sign * (1.0 - p), -sign * q);
            t += &format!("{f} {a:e} {b:e} {p:e} {q:e} {p:e} {q:e} {a:e} {b:e}\n");
        }
        t
    };
    let sweep = "list 1k 10k 100k 500k 999k 1meg 1.5meg 10meg";
    for (row, ground) in [(true, false), (true, true), (false, false), (false, true)] {
        let file = dir.write(&format!("c{row}{ground}.s2p"), &text(row, ground, c, 0.0));
        let el = format!(".snp F {file}\nX1 a {} F", if ground { "b" } else { "0" });
        let own = "C1 a 0 100n";
        let deck = |part: &str, what: &str| {
            format!(
                "* c\nV1 in 0 AC 1 PWL(0 0 1u 1)\nR1 in a 1k\nRb b 0 1g\n{part}\n{what}\n.end\n"
            )
        };
        let ac = format!(".ac {sweep}");
        let (r, w) = (run(&deck(&el, &ac)), run(&deck(own, &ac)));
        for (k, (a, b)) in (complex(&r.plots[0], "v(a)").iter())
            .zip(complex(&w.plots[0], "v(a)"))
            .enumerate()
        {
            let d = fs_libm::hypot(a.0 - b.0, a.1 - b.1) / fs_libm::hypot(b.0, b.1);
            assert!(d < 1e-6, "{row} {ground} point {k}: {d:e}");
        }
        assert!(!r.log.contains("uncertain by about"), "{}", r.log);
        assert_eq!(r.log.contains("starts at 1 MHz"), !row, "{}", r.log);
        // a part without losses has no noise: that of R1 alone
        let n = format!(".noise V(a) V1 {sweep}");
        let (r, w) = (run(&deck(&el, &n)), run(&deck(own, &n)));
        for (a, b) in (real(&r.plots[0], "v(onoise)").iter()).zip(real(&w.plots[0], "v(onoise)")) {
            assert!(
                (a / b - 1.0).abs() < 1e-5,
                "{row} {ground}: {a:e}, want {b:e}"
            );
        }
        // the same in .ac and .tran: 1 nF with 1 ohm, charged to 2/3 at the end
        let file = dir.write(
            &format!("r{row}{ground}.s2p"),
            &text(row, ground, 1e-9, 1.0),
        );
        let el = format!(".snp F {file}\nX1 a {} F", if ground { "b" } else { "0" });
        let own = "C1 a 0 1n Rser=1";
        let (r, w) = (run(&deck(&el, &ac)), run(&deck(own, &ac)));
        for (a, b) in (complex(&r.plots[0], "v(a)").iter()).zip(complex(&w.plots[0], "v(a)")) {
            let d = fs_libm::hypot(a.0 - b.0, a.1 - b.1) / fs_libm::hypot(b.0, b.1);
            assert!(d < 1e-6, "{row} {ground} with losses: {d:e}");
        }
        let t = ".tran 2u";
        let (r, w) = (run(&deck(&el, t)), run(&deck(own, t)));
        let end = |r: &Run| *real(&r.plots[0], "v(a)").last().unwrap();
        assert!((end(&r) - end(&w)).abs() < 2e-3, "{} {}", end(&r), end(&w));
    }
    // .net, the S-parameters of the file itself
    let file = dir.write("n.s2p", &text(true, false, c, 0.0));
    let net = |part: &str| {
        run(&format!(
            "* n\nV1 a 0 AC 1 Rser=50\nV2 b 0 Rser=50\n{part}\n.net V1 V2\n.ac {sweep}\n.end\n"
        ))
    };
    let (r, w) = (net(&format!(".snp F {file}\nX1 a b F")), net("C1 a b 100n"));
    for v in ["s11(v1)", "s21(v1)"] {
        for (a, b) in complex(&r.plots[0], v).iter().zip(complex(&w.plots[0], v)) {
            assert!(
                fs_libm::hypot(a.0 - b.0, a.1 - b.1) < 1e-6,
                "{v}: {a:?} {b:?}"
            );
        }
    }
}

/// Where the low end does not fix S below it, the log says so, but only if the analysis goes there.
#[test]
fn doubt_below_the_first_point() {
    let dir = Dir::new();
    let mut t = String::from("# HZ S RI R 50\n0 1 0 0 0 0 0 1 0\n");
    for k in 1..=60 {
        let f = 1e6 * f64::from(k);
        // 10 uF in series with a scatter of 1e-3
        let u = -1.0 / (std::f64::consts::TAU * f * 1e-3);
        let e = 1e-3 * (f64::from(k * k * 7 % 13) / 6.0 - 1.0);
        t += &format!(
            "{f} {:e} {u:e} {:e} {:e} {:e} {:e} {:e} {u:e}\n",
            e.abs(),
            1.0 - e.abs(),
            e - u,
            1.0 - e.abs(),
            e - u,
            e.abs()
        );
    }
    let file = dir.write("d.s2p", &t);
    let r = |f: &str| {
        run(&format!(
            "* d\nV1 a 0 AC 1\n.snp F {file}\nX1 a b F\nR1 b 0 50\n.ac list {f}\n.end\n"
        ))
    };
    let low = r("100 1k 10meg");
    assert!(
        low.log.contains("no points between 0 Hz and 1 MHz")
            && low.log.contains("uncertain by about"),
        "{}",
        low.log
    );
    assert!(!r("1meg 10meg").log.contains("uncertain by about"));
}
