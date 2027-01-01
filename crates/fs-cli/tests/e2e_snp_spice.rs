//! End to end: `fastspice snp FILE.sNp -o OUT.lib`. The subcircuit against the model it was written
//! from (`.ac`) and against the X part of a `.snp` card (`.op`, `.tran`), which uses the same model.
//! All files are made here, from networks of ordinary parts.

mod common;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{Run, drop_zero_hz, interp, real, tmp_tag, try_run_text};
use fs_cli::snp_model::{Poles, model_of};
use fs_sparam::touchstone::{ReadOptions, read_with};
use fs_spec::{OutputTimeout, fmax};

struct Dir(PathBuf);
impl Dir {
    fn new() -> Dir {
        let d = std::env::temp_dir().join(format!("fs-snpspice-{}", tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn fastspice(args: &[&str]) -> (i32, String, String) {
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (o.status.code().unwrap(), text(&o.stdout), text(&o.stderr))
}

/// The file of `body` (a subcircuit `dut` with `z0.len()` nodes), written by our own `--snp`.
fn touchstone(dir: &Dir, name: &str, body: &str, z0: &[f64], ac: &str) -> PathBuf {
    let mut d = format!("* file\n{body}Xd");
    for k in 1..=z0.len() {
        let _ = write!(d, " p{k}");
    }
    d += " dut\n";
    let mut list = String::new();
    for (k, z) in (1..).zip(z0) {
        let ac = if k == 1 { "AC 1" } else { "0" };
        let _ = writeln!(d, "V{k} p{k} 0 {ac} Rser={z}");
        let _ = write!(list, " V{k}");
    }
    let _ = writeln!(d, ".net{list}\n{ac}\n.end");
    let deck = dir.at(&format!("{name}.net"));
    std::fs::write(&deck, d).unwrap();
    let (code, _, err) = fastspice(&["-b", deck.to_str().unwrap(), "--snp"]);
    assert_eq!(code, 0, "{name}: {err}");
    let p = dir.at(&format!("{name}.s{}p", z0.len()));
    drop_zero_hz(&p);
    p
}

/// `n / 2` lossy lines of `sections`, neighbours coupled by capacitors.
fn bus(n: usize, sections: usize) -> String {
    let mut s = String::from(".subckt dut");
    for k in 1..=n {
        let _ = write!(s, " p{k}");
    }
    s.push('\n');
    let node = |line: usize, k: usize| match k {
        0 => format!("p{}", 2 * line + 1),
        k if k == sections => format!("p{}", 2 * line + 2),
        k => format!("m{line}_{k}"),
    };
    for l in 0..n / 2 {
        for k in 0..sections {
            let (a, b) = (node(l, k), node(l, k + 1));
            let _ = writeln!(s, "L{l}_{k} {a} {b} {}n Rser=0.3", 1.5 + 0.1 * l as f64);
            let _ = writeln!(s, "C{l}_{k} {b} 0 {}p Rser=0.5", 0.6 + 0.05 * k as f64);
            if l > 0 {
                let _ = writeln!(s, "K{l}_{k} L{l}_{k} L{}_{k} 0.2", l - 1);
                let _ = writeln!(s, "Cc{l}_{k} {b} {} 0.08p", node(l - 1, k + 1));
            }
        }
    }
    s + ".ends\n"
}

const FILTER: &str = "\
.subckt dut p1 p2
L1 p1 m 8n Rser=0.4
C1 m 0 3p Rser=0.2
R1 m 0 700
L2 m p2 5n Rser=0.3
C2 p2 0 2p Rser=0.1
.ends
";

struct Case {
    name: &'static str,
    body: String,
    z0: Vec<f64>,
    ac: &'static str,
    args: &'static str,
}

fn case(name: &'static str, body: &str, z0: &[f64], ac: &'static str, args: &'static str) -> Case {
    Case {
        name,
        body: body.into(),
        z0: z0.into(),
        ac,
        args,
    }
}

const BAND: &str = ".ac lin 300 20meg 6g";

fn small_cases() -> Vec<Case> {
    // a gyrator between lossy resonators passes power one way better than the other
    let gyrator = ".subckt dut p1 p2\nG1 p1 0 p2 0 0.02\nG2 0 p2 p1 0 0.02\nR1 p1 0 200\n\
                   C1 p1 0 2p\nL2 p2 0 4n Rser=1\nC2 p2 0 1p Rser=2\nR2 p1 p2 90\n.ends\n";
    let amplifier = ".subckt dut p1 p2\nR1 p1 0 60\nC1 p1 0 0.5p\nG1 p2 0 p1 0 0.1\nR2 p2 0 70\n\
                     C2 p2 0 0.7p\nC3 p1 p2 0.05p\n.ends\n";
    let one = ".subckt dut p1\nR1 p1 a 5\nL1 a b 2n\nC1 b 0 4p\nR2 p1 0 400\n.ends\n";
    let series = ".subckt dut p1 p2\nC1 p1 a 100n Rser=8m\nL1 a p2 0.6n Rser=1u\n.ends\n";
    let shunt =
        ".subckt dut p1 p2\nR0 p1 p2 0.1m\nC1 p2 a 100n Rser=8m\nL1 a 0 0.6n Rser=1u\n.ends\n";
    let wide = ".ac dec 40 10k 3g";
    vec![
        case("one", one, &[50.0], BAND, ""),
        case("row at 0", one, &[50.0], BAND, ""),
        case("filter", FILTER, &[50.0, 50.0], BAND, ""),
        case("unequal", FILTER, &[50.0, 5.0], BAND, ""),
        case("given", FILTER, &[50.0, 50.0], BAND, "dc=(0,0.99,0.99,0)"),
        case("gyrator", gyrator, &[50.0, 75.0], BAND, ""),
        case("amplifier", amplifier, &[50.0, 50.0], BAND, "active=1"),
        case("series", series, &[50.0, 50.0], wide, "dc=open"),
        case("shunt", shunt, &[50.0, 50.0], wide, "dc=thru"),
        case("bus4", &bus(4, 3), &[50.0; 4], BAND, ""),
    ]
}

/// Largest difference of a column to the lines through the points of `b`.
fn differ(a: &Run, b: &Run, col: &str) -> f64 {
    let (p, q) = (&a.plots[0], &b.plots[0]);
    let (tq, y) = (real(q, "time"), real(q, col));
    (real(p, "time").iter().zip(real(p, col)))
        .fold(0.0, |d, (t, v)| fmax(d, (v - interp(tq, y, *t)).abs()))
}

/// A source at port 1, loads at the others; `kind` "series" and "shunt": the part on a supply rail.
fn bench(c: &Case, card: &str, tran: &str) -> String {
    let n = c.z0.len();
    let rail = matches!(c.name, "series" | "shunt");
    let mut s = format!("* bench\n{card}\n");
    if rail {
        s +=
            "V1 s 0 1\nRs s p1 0.05\nI1 p1 0 PULSE(0 1 20n 5n 5n 100n 300n)\nCb p1 0 1u Rser=20m\n";
        s += if c.name == "series" {
            "X1 p1 0 DUT\n"
        } else {
            "X1 p1 p2 DUT\nR2 p2 0 1meg\n"
        };
    } else {
        s += "V1 s 0 PULSE(0.2 1 0.5n 0.3n 0.3n 4n 9n)\nRs s p1 20\nX1";
        for k in 1..=n {
            let _ = write!(s, " p{k}");
        }
        s += " DUT\n";
        for k in 2..=n {
            let _ = writeln!(s, "R{k} p{k} 0 {}\nC{k} p{k} 0 0.5p", 30 + 20 * (k % 5));
        }
    }
    s + tran + "\n.end\n"
}

/// Largest differences: .ac, DC, .tran with small steps, with a quarter of them, with default steps.
fn compare(c: &Case) -> [f64; 5] {
    let dir = Dir::new();
    let file = touchstone(&dir, "file", &c.body, &c.z0, c.ac);
    if c.name == "row at 0" {
        // 400 ohm at 0 Hz
        let t = std::fs::read_to_string(&file).unwrap();
        let (head, data) = t.split_once("\n# ").unwrap();
        let (option, data) = data.split_once('\n').unwrap();
        assert!(option.to_lowercase().contains("ri"), "{option}");
        let row = 350.0 / 450.0;
        std::fs::write(&file, format!("{head}\n# {option}\n0 {row} 0\n{data}")).unwrap();
    }
    let lib = dir.at("dut.lib");
    let args: Vec<String> = c.args.split_whitespace().map(String::from).collect();
    let mut cmd = vec!["snp", file.to_str().unwrap(), "-o", lib.to_str().unwrap()];
    cmd.extend(args.iter().map(String::as_str));
    let (code, _, err) = fastspice(&cmd);
    assert_eq!(code, 0, "{}: {err}", c.name);

    // .ac: S of the subcircuit is S of the model
    let bytes = std::fs::read(&file).unwrap();
    let ext = file.extension().unwrap().to_str().unwrap();
    let m = model_of(&bytes, ext, &args).and_then(|m| Poles::of(&m));
    let m = m.unwrap_or_else(|e| panic!("{}", e.message()));
    let text = std::fs::read_to_string(&lib).unwrap();
    let again = touchstone(&dir, "again", &text, &c.z0, c.ac);
    let net = read_with(&std::fs::read(&again).unwrap(), &ReadOptions::default());
    let net = net.unwrap().net;
    let mut ac = 0.0;
    for (k, f) in net.f().iter().enumerate() {
        for (a, b) in net.at(k).iter().zip(m.model().eval(*f)) {
            ac = fmax(ac, fmax((a.re - b.re).abs(), (a.im - b.im).abs()));
        }
    }

    let card = format!(".snp DUT \"{}\" {}", file.display(), c.args);
    let include = format!(".include \"{}\"", lib.display());
    let go = |card: &str, tran: &str| {
        let text = bench(c, card, tran);
        try_run_text("snpspice", &text, &["--raw-double"]).unwrap_or_else(|e| panic!("{e}"))
    };
    let cols: Vec<String> = match c.name {
        "series" | "shunt" => vec!["v(p1)".into()],
        _ => (1..=c.z0.len()).map(|k| format!("v(p{k})")).collect(),
    };
    let (end, h) = match c.name {
        "series" | "shunt" => (400e-9, 50e-12),
        _ => (12e-9, 2e-12),
    };
    let all = |a: &Run, b: &Run| cols.iter().fold(0.0, |d, n| fmax(d, differ(a, b, n)));
    let tran = |card: &str, h: f64| go(card, &format!(".tran 0 {end:e} 0 {h:e}"));
    let (a, b) = (tran(&card, h), tran(&include, h));
    // the operating point of the model: the first point (.op of a .snp card has S(0) of the file)
    let op = cols.iter().fold(0.0, |d, n| {
        fmax(d, (real(&a.plots[0], n)[0] - real(&b.plots[0], n)[0]).abs())
    });
    // LTspice's rule, also ours: a capacitor conducts C * 1e-12 S at DC
    let largest = (text.lines().filter(|l| l.starts_with('C')))
        .filter_map(|l| l.rsplit(' ').next()?.parse::<f64>().ok())
        .fold(0.0, fmax);
    assert!(op < 1e-14 + 1e-12 * largest, "{}: DC {op:e} V", c.name);
    let coarse = all(&b, &a);
    let a = tran(&card, h / 4.0);
    let fine = all(&tran(&include, h / 4.0), &a);
    let free = all(&go(&include, &format!(".tran {end:e}")), &a);
    let own = all(&go(&card, &format!(".tran {end:e}")), &a);
    let parts = text.lines().filter(|l| l.starts_with(['R', 'C', 'E', 'G']));
    eprintln!(
        "{:10} parts {:6}  .ac {ac:.1e}  DC {op:.1e} V  .tran {coarse:.1e} V, steps / 4 {fine:.1e} V  \
         default steps {free:.1e} V (.snp part {own:.1e} V)",
        c.name,
        parts.count()
    );
    [ac, op, coarse, fine, free]
}

fn check(cases: &[Case]) {
    for (c, r) in cases.iter().map(|c| (c, compare(c))) {
        let limit = [1e-10, 1e-7, 1e-4, 1e-5, 2e-2];
        let what = [".ac", "DC", ".tran", ".tran fine", "default steps"];
        for (what, (x, l)) in what.iter().zip(r.iter().zip(limit)) {
            assert!(*x < l, "{} {what}: {x:e}", c.name);
        }
    }
}

#[test]
fn the_subcircuit_is_the_part() {
    check(&small_cases());
}

#[test]
#[cfg_attr(debug_assertions, ignore = "slow in a debug build")]
fn many_ports() {
    check(&[
        case("bus8", &bus(8, 3), &[50.0; 8], BAND, ""),
        case(
            "bus16",
            &bus(16, 2),
            &[50.0; 16],
            ".ac lin 300 20meg 10g",
            "",
        ),
    ]);
}

/// The three ways to connect it are those of the X part.
#[test]
fn node_forms() {
    let dir = Dir::new();
    let file = touchstone(&dir, "f", FILTER, &[50.0, 50.0], BAND);
    let (file, lib) = (file.to_str().unwrap(), dir.at("4 dut.lib"));
    let (code, out, _) = fastspice(&["snp", file, "-o", lib.to_str().unwrap()]);
    assert_eq!(code, 0);
    assert!(out.contains("subcircuit SNP_4_dut, 2 port(s)"), "{out}");
    let run = |card: &str, x: &str| {
        let t = format!(
            "* forms\n{card}\nVg g 0 100\nV1 a g PULSE(0 1 1n 1n 1n 5n)\nX1 {x}\nR2 b g 40\n\
             .tran 0 8n 0 1p\n.end\n"
        );
        try_run_text("snpspice", &t, &["--raw-double"]).unwrap_or_else(|e| panic!("{e}"))
    };
    let card = format!(".snp D \"{file}\"");
    let inc = format!(".include \"{}\"", lib.display());
    for (x, sub) in [("a b", ""), ("a b g", "_REF"), ("a g b g", "_PAIRS")] {
        let a = run(&card, &format!("{x} D"));
        let b = run(&inc, &format!("{x} SNP_4_dut{sub}"));
        let d = differ(&b, &a, "v(b)");
        assert!(d < 1e-5, "{x}: {d:e}");
    }
}

fn names(d: &Path) -> Vec<String> {
    let f = std::fs::read_dir(d)
        .unwrap()
        .map(|e| e.unwrap().file_name());
    f.map(|n| n.to_string_lossy().into_owned()).collect()
}

/// What is refused, with which code, and that nothing is written then.
#[test]
fn refusals_and_outputs() {
    let dir = Dir::new();
    let file = touchstone(&dir, "private_name", FILTER, &[50.0, 50.0], BAND);
    let f = file.to_str().unwrap();
    let out = |n: &str| dir.at(n).to_str().unwrap().to_string();
    let gain = small_cases()
        .into_iter()
        .find(|c| c.name == "amplifier")
        .unwrap();
    let gain = touchstone(&dir, "gain", &gain.body, &gain.z0, gain.ac);
    std::fs::write(dir.at("other.lib"), "* mine\n").unwrap();
    std::fs::write(dir.at("bad.s2p"), "no numbers\n").unwrap();
    let before = names(&dir.0).len();
    let cases: [(&[&str], i32, &str); 10] = [
        (&[f], 2, "-o OUT.lib or -o OUT.fsmodel is needed"),
        (&["-o", &out("a.lib")], 2, "file is needed"),
        (&[f, "-o", &out("a.txt")], 2, ".lib, .sub or .cir"),
        (&[f, "-o", &out("a.lib"), "--x"], 2, "unknown option"),
        (&[f, "-o", &out("a.lib"), "dc=\"x"], 2, "not allowed"),
        (
            &[f, "-o", &out("a.lib"), "foo=1"],
            3,
            "foo= is not supported",
        ),
        (&[f, "-o", &out("a.lib"), "dc=(1,2)"], 3, "4 S value(s)"),
        (&[&out("none.s2p"), "-o", &out("a.lib")], 4, "none.s2p"),
        (
            &[f, "-o", &out("other.lib")],
            4,
            "not written by fastspice snp",
        ),
        (
            &[gain.to_str().unwrap(), "-o", &out("a.lib"), "active=0"],
            3,
            "active=1",
        ),
    ];
    for (args, code, text) in cases {
        let mut a = vec!["snp"];
        a.extend(args);
        let (c, _, err) = fastspice(&a);
        assert!(c == code && err.contains(text), "{args:?}: {c} {err}");
    }
    let (c, _, err) = fastspice(&["snp", &out("bad.s2p"), "-o", &out("a.lib")]);
    assert_eq!(c, 3, "{err}");
    assert_eq!(names(&dir.0).len(), before);
    assert_eq!(std::fs::read(dir.at("other.lib")).unwrap(), b"* mine\n");
    // an amplifier is recognised, and the file says what that means
    let (c, _, err) = fastspice(&["snp", gain.to_str().unwrap(), "-o", &out("amp.lib")]);
    let text = std::fs::read_to_string(dir.at("amp.lib")).unwrap();
    assert!(c == 0 && err.contains("an active part"), "{c} {err}");
    assert!(text.contains("active part: not made passive"), "{text}");

    // `maxerr=` is that of the card
    let (c, _, err) = fastspice(&["snp", f, "-o", &out("m.lib"), "maxerr=0.05"]);
    assert_eq!(c, 0, "{err}");
    let m = std::fs::read_to_string(dir.at("m.lib")).unwrap();
    assert!(m.contains("* options: maxerr=0.05"));

    // the input itself, also under another name
    std::fs::copy(&file, dir.at("in.lib")).unwrap();
    let (c, _, err) = fastspice(&["snp", &out("in.lib"), "-o", &out("in.lib")]);
    assert!(c == 2 && err.contains("overwritten"), "{c} {err}");

    // our own file is replaced, with the same bytes; nothing of the source's name is in it
    let go = || {
        let (c, _, err) = fastspice(&["snp", f, "-o", &out("a.lib")]);
        assert_eq!(c, 0, "{err}");
        std::fs::read_to_string(dir.at("a.lib")).unwrap()
    };
    let (a, b) = (go(), go());
    assert_eq!(a, b);
    assert!(!a.contains("private_name") && !a.contains(dir.0.to_str().unwrap()));
    assert!(!a.contains("input-file"), "{a}");
    for words in [
        "SHA-256",
        "reference impedance 50 ohm",
        "WARNING: no value at 0 Hz",
        "order",
    ] {
        assert!(a.contains(words), "{words}: {}", &a[..a.len().min(3000)]);
    }
}

/// Files for which a run takes a real delay: poles alone when they follow the file, else refused. A line of 100 ns
/// up to 1.25 GHz needs 254 poles: 301 points are enough for them, 251 points are not.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow in a debug build")]
fn long_files() {
    let dir = Dir::new();
    for (name, td, points, end, code, text) in [
        (
            "short",
            "12n",
            1001,
            "5g",
            0,
            "this subcircuit has poles instead",
        ),
        (
            "long",
            "100n",
            301,
            "1.25g",
            0,
            "this subcircuit has poles instead",
        ),
        (
            "coarse",
            "100n",
            251,
            "1.25g",
            3,
            "poles alone do not follow the file",
        ),
    ] {
        let line = format!(".subckt dut p1 p2\nT1 p1 0 p2 0 Z0=50 Td={td}\n.ends\n");
        let ac = format!(".ac lin {points} 5meg {end}");
        let file = touchstone(&dir, name, &line, &[50.0, 50.0], &ac);
        let lib = dir.at(&format!("{name}.lib"));
        let (c, out, err) = fastspice(&[
            "snp",
            file.to_str().unwrap(),
            "-o",
            lib.to_str().unwrap(),
            "dc=thru",
        ]);
        eprintln!("{name}: {c} {out}{err}");
        assert!(c == code && err.contains(text), "{name}: {c} {err}");
        assert_eq!(lib.exists(), code == 0);
        assert_eq!(
            std::fs::read_to_string(&lib)
                .unwrap_or_default()
                .contains("real delay"),
            code == 0
        );
    }
}
