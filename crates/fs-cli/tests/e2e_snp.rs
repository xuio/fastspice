//! `--snp`: Touchstone files of a run.

use fs_out::plot::Column;
use fs_sparam::touchstone::{ReadOptions, Version, ports_from_name, read_with};
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-snp-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn deck(&self, name: &str, text: &str) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, text).unwrap();
        p
    }
    /// Names of the Touchstone files.
    fn files(&self) -> Vec<String> {
        let mut v: Vec<String> = (std::fs::read_dir(&self.0).unwrap())
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| ports_from_name(n).is_some())
            .collect();
        v.sort();
        v
    }
    fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.0.join(name)).unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn cli(args: &[&str], decks: &[&Path]) -> Output {
    Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args(decks)
        .args(args)
        .output_timeout()
        .expect("spawn fastspice")
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

const TWO: &str = "* t\nV1 a 0 AC 1 Rser=50\nR1 a b 30\nC1 b 0 1n\nR2 b 0 50\n\
                   .net I(R2) V1\n.ac dec 3 1k 100meg\n.end\n";

/// The file holds exactly the S of the `.raw`, same doubles, S21 before S12, behind one row at 0 Hz.
#[test]
fn file_is_the_raw() {
    let d = Dir::new("raw");
    let deck = d.deck("pad.net", &TWO.replace("R2 b", "G1 b 0 a 0 1m\nR2 b"));
    let o = cli(&["--snp"], &[&deck]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stderr(&o).contains("pad.s2p"), "{}", stderr(&o));
    assert_eq!(d.files(), ["pad.s2p"]);
    let bytes = d.read("pad.s2p");
    let text = String::from_utf8(bytes.clone()).unwrap();
    assert!(text.starts_with("! fastspice --snp (") && text.contains("\n# HZ S RI R 50\n"));
    assert!(text.contains("! port 1: v1\n! port 2: r2\n"), "{text}");
    let t = read_with(&bytes, &ReadOptions::default()).unwrap();
    assert_eq!(t.version, Version::V1);
    let raw = fs_out::raw::read_raw(&d.read("pad.raw")).unwrap();
    let p = &raw.plots[0];
    for (at, name) in ["s11(v1)", "s12(v1)", "s21(v1)", "s22(v1)"]
        .iter()
        .enumerate()
    {
        let Some(Column::Complex(v)) = p.column(name) else {
            panic!("{name}")
        };
        assert_eq!(v.len() + 1, t.net.f().len());
        for (k, z) in v.iter().enumerate() {
            let s = t.net.at(k + 1)[at];
            assert_eq!(
                (s.re.to_bits(), s.im.to_bits()),
                (z.re.to_bits(), z.im.to_bits())
            );
        }
    }
    // other number formats: the same network to rounding
    for f in ["ma", "db"] {
        let o = cli(&[&format!("--snp={f}")], &[&deck]);
        assert!(o.status.success(), "{}", stderr(&o));
        let q = read_with(&d.read("pad.s2p"), &ReadOptions::default()).unwrap();
        for (a, b) in q.net.s().iter().zip(t.net.s()) {
            assert!(fs_libm::hypot(a.re - b.re, a.im - b.im) < 1e-14);
        }
    }
}

/// Several networks and `.step`: file names; serial, parallel steps and several decks give the
/// same bytes; unequal reference impedances use version 2 and say so.
#[test]
fn names_steps_and_jobs() {
    let d = Dir::new("jobs");
    let text = "* t\n.param z=50\n.step param z list 50 60 70\nV1 a 0 AC 1 Rser=50\nV2 b 0 Rser={z}\n\
                R1 a b 30\nC1 b 0 1n\nV3 c 0 Rser=50\nR3 c 0 10\n.net V1 V2\n.net V3\n\
                .ac dec 3 1k 100meg\n.end\n";
    let deck = d.deck("st.net", text);
    let o = cli(&["--snp"], &[&deck]);
    assert!(o.status.success(), "{}", stderr(&o));
    let want: Vec<String> = [("v1", 2), ("v3", 1)]
        .iter()
        .flat_map(|(s, n)| (1..=3).map(move |k| format!("st.{s}.step{k}.s{n}p")))
        .collect();
    assert_eq!(d.files(), want);
    assert_eq!(stderr(&o).matches("version 2").count(), 1, "{}", stderr(&o));
    let z0 = |n: &str| {
        let o = ReadOptions {
            ports: ports_from_name(n),
            ..Default::default()
        };
        read_with(&d.read(n), &o).unwrap().net.z0().to_vec()
    };
    assert_eq!(z0("st.v1.step1.s2p"), [50.0, 50.0]);
    assert_eq!(z0("st.v1.step3.s2p"), [50.0, 70.0]);
    let serial: Vec<Vec<u8>> = want.iter().map(|n| d.read(n)).collect();
    let other = d.deck("other.net", TWO);
    for (args, decks) in [
        (&["--snp", "--jobs", "2"][..], vec![deck.as_path()]),
        (
            &["--snp", "--jobs", "2"][..],
            vec![deck.as_path(), other.as_path()],
        ),
    ] {
        for n in &want {
            std::fs::remove_file(d.0.join(n)).unwrap();
        }
        let o = cli(args, &decks);
        assert!(o.status.success(), "{}", stderr(&o));
        let got: Vec<Vec<u8>> = want.iter().map(|n| d.read(n)).collect();
        assert!(got == serial, "{args:?} {}", decks.len());
    }
    assert!(d.files().contains(&"other.s2p".to_string()));
}

/// A file of the user is never replaced; a failed run leaves no file of an earlier one.
#[test]
fn files_of_others_stay() {
    let d = Dir::new("keep");
    let deck = d.deck("a.net", TWO);
    d.deck(
        "a.fixture.s2p",
        "! measured\n# HZ S RI R 50\n1 0 0 0 0 0 0 0 0\n",
    );
    assert!(cli(&["--snp"], &[&deck]).status.success());
    assert_eq!(d.files(), ["a.fixture.s2p", "a.s2p"]);
    d.deck("a.net", &TWO.replace("R1 a b 30", "R1 a b {nope}"));
    assert!(!cli(&["--snp"], &[&deck]).status.success());
    assert_eq!(d.files(), ["a.fixture.s2p"], "the old a.s2p is gone");
    let mine = "! measured\n# HZ S RI R 50\n1 0 0 0 0 0 0 0 0\n";
    d.deck("a.net", TWO);
    d.deck("a.s2p", mine);
    let o = cli(&["--snp"], &[&deck]);
    assert_eq!(o.status.code(), Some(4), "{}", stderr(&o));
    assert!(
        stderr(&o).contains("was not written by --snp"),
        "{}",
        stderr(&o)
    );
    assert_eq!(d.read("a.s2p"), mine.as_bytes());
}

#[test]
fn refusals() {
    let d = Dir::new("no");
    let deck = d.deck("a.net", TWO);
    for args in [
        &["--snp=xy"][..],
        &["--snp", "--no-raw"],
        &["--snp", "--raw-stream", "x"],
        &["--snp", "--step-count"],
    ] {
        let o = cli(args, &[&deck]);
        assert_eq!(o.status.code(), Some(2), "{args:?} {}", stderr(&o));
    }
    // S not in the .raw: said, not half written
    d.deck("a.net", &TWO.replace(".ac", ".save V(b) S21(v1)\n.ac"));
    let o = cli(&["--snp"], &[&deck]);
    assert_eq!(o.status.code(), Some(4));
    assert!(
        stderr(&o).contains("S11(v1) is not in the .raw"),
        "{}",
        stderr(&o)
    );
    // nothing to write: a notice, the run is good
    d.deck("a.net", &TWO.replace(".net I(R2) V1\n", ""));
    let o = cli(&["--snp"], &[&deck]);
    assert!(o.status.success());
    assert!(
        stderr(&o).contains("no network parameters"),
        "{}",
        stderr(&o)
    );
    assert!(d.files().is_empty());
}

/// `noise=1`: the noise block holds the columns of the `.raw`, Rn over R in version 1 and in ohm in
/// version 2; frequencies without noise parameters are left out.
#[test]
fn noise_block() {
    let d = Dir::new("noise");
    for (name, z2, v) in [("one", 50, Version::V1), ("two", 75, Version::V2)] {
        let deck = d.deck(
            &format!("{name}.net"),
            &format!(
                "* t\nV1 a 0 AC 1 Rser=50\nV2 b 0 Rser={z2}\nR1 a b 30\nC1 b 0 1n\n\
                 .net V1 V2 noise=1\n.ac dec 5 1k 100meg\n.end\n"
            ),
        );
        let o = cli(&["--snp"], &[&deck]);
        assert!(o.status.success(), "{}", stderr(&o));
        let t = read_with(&d.read(&format!("{name}.s2p")), &ReadOptions::default()).unwrap();
        assert_eq!(t.version, v);
        let raw = fs_out::raw::read_raw(&d.read(&format!("{name}.raw"))).unwrap();
        let col = |n: &str| match raw.plots[0].column(n) {
            Some(Column::Complex(v)) => v.clone(),
            _ => panic!("{n}"),
        };
        let (f, m, rn, g) = (
            col("frequency"),
            col("nfmin(v1)"),
            col("rn(v1)"),
            col("gopt(v1)"),
        );
        assert_eq!((t.net.noise().len(), f.len()), (26, 26));
        for (k, q) in t.net.noise().iter().enumerate() {
            assert_eq!((q.f, q.nfmin_db), (f[k].re, m[k].re));
            let near = |a: f64, b: f64| (a - b).abs() <= 1e-14 * fs_spec::fmax(b.abs(), 1.0);
            assert!(near(q.rn, rn[k].re) && near(q.gopt.re, g[k].re) && near(q.gopt.im, g[k].im));
        }
    }
    let deck = d.deck(
        "iso.net",
        "* t\nV1 a 0 AC 1 Rser=50\nV2 b 0 Rser=50\nR1 a 0 30\nR2 b 0 70\n.net V1 V2 noise=1\n\
         .ac lin 2 1k 2k\n.end\n",
    );
    let o = cli(&["--snp"], &[&deck]);
    assert!(o.status.success(), "{}", stderr(&o));
    let t = read_with(&d.read("iso.s2p"), &ReadOptions::default()).unwrap();
    assert!(t.net.noise().is_empty() && t.net.f().len() == 3);
}

/// The row at 0 Hz: S from the resistances alone, imaginary part 0, for every `.step` point and
/// for `analyze sparam --export` too; the `.raw` and the noise block have none.
#[test]
fn row_at_zero_hz() {
    let d = Dir::new("zero");
    let text = "* t\n.step param r list 25 150\nV1 a 0 AC 1 Rser=50\nV2 b 0 Rser=50\n\
                R1 a b {r}\nC1 a b 1n\nL1 b c 1u Rser=0\nC2 c 0 1n\n.net V1 V2\n.ac dec 3 1k 100meg\n.end\n";
    let deck = d.deck("z.net", text);
    let first = |name: &str| {
        let t = read_with(&d.read(name), &ReadOptions::default()).unwrap();
        (t.net.f()[0], t.net.at(0).to_vec(), t.net.f().len())
    };
    let is = |got: (f64, Vec<fs_sparam::C64>, usize), r: f64| {
        assert_eq!((got.0, got.2), (0.0, 17));
        // a series resistor between two ports of 50 ohm
        for (z, want) in (got.1.iter()).zip([r, 100.0, 100.0, r].map(|x| x / (100.0 + r))) {
            assert!(
                (z.re - want).abs() < 1e-14 && z.im.to_bits() == 0,
                "{z:?} {want}"
            );
        }
    };
    let o = cli(&["--snp"], &[&deck]);
    assert!(
        o.status.success() && !stderr(&o).contains("0 Hz"),
        "{}",
        stderr(&o)
    );
    is(first("z.step1.s2p"), 25.0);
    is(first("z.step2.s2p"), 150.0);
    let raw = fs_out::raw::read_raw(&d.read("z.raw")).unwrap();
    assert!(raw.plots.iter().all(|p| p.cols[0].len() == 16));
    let analyze = |more: &[&str]| {
        let o = (Command::new(fs_spec::bin_exe!("fastspice")).args(["analyze", "sparam"]))
            .arg(&deck)
            .args(["--steps", "2", "--export"])
            .arg(d.0.join("out.s2p"))
            .args(more)
            .output_timeout()
            .unwrap();
        assert!(o.status.success(), "{}", stderr(&o));
        first("out.s2p")
    };
    is(analyze(&[]), 150.0);
    assert_eq!(analyze(&["--from", "1k"]).0, 1000.0);
}

/// A node that only capacitors hold: its voltage at 0 Hz is open. The row is there if no port sees that
/// voltage; else there is none and one notice names the node.
#[test]
fn nodes_held_by_capacitors_at_zero_hz() {
    let d = Dir::new("open");
    let run = |name: &str, body: &str| {
        let ports = match name {
            "winding" => "V1 a 0 AC 1 Rser=50\nV2 b c Rser=50",
            _ => "V1 a 0 AC 1 Rser=50\nV2 b 0 Rser=50",
        };
        let text = format!("* t\n{ports}\n.net V1 V2\n{body}\n.ac dec 3 1k 100meg\n.end\n");
        let o = cli(&["--snp"], &[&d.deck(&format!("{name}.net"), &text)]);
        assert!(o.status.success(), "{name}: {}", stderr(&o));
        let t = read_with(&d.read(&format!("{name}.s2p")), &ReadOptions::default()).unwrap();
        let row = (t.net.f()[0] == 0.0).then(|| t.net.at(0).iter().map(|z| z.re).collect());
        (row, stderr(&o))
    };
    // a resistance r between the ports, resistances r1 and r2 across them
    let through = |r: f64| [r, 100.0, 100.0, r].map(|x| x / (100.0 + r));
    let across = |r1: f64, r2: f64| {
        [
            (r1 - 50.0) / (r1 + 50.0),
            0.0,
            0.0,
            (r2 - 50.0) / (r2 + 50.0),
        ]
    };
    for (name, body, want) in [
        ("series", "C1 a m 1n\nC2 m b 1n\nR1 a b 100", through(100.0)),
        (
            "winding",
            "L1 a 0 10u Rser=0.1\nL2 b c 40u Rser=0.3\nK1 L1 L2 0.98\nC1 b 0 10p\nC2 c 0 12p",
            across(0.1, 0.3),
        ),
    ] {
        let (row, err): (Option<Vec<f64>>, _) = run(name, body);
        let row = row.unwrap_or_else(|| panic!("{name}: {err}"));
        assert!(!err.contains("0 Hz"), "{name}: {err}");
        for (x, w) in row.iter().zip(want) {
            assert!((x - w).abs() < 1e-12, "{name}: {row:?} {want:?}");
        }
    }
    let gate = "VD d 0 5\nRD d b 1k\nC1 a g 1u\nM1 b g 0 0 MD\n.model MD NMOS(VTO=-1 KP=1m)";
    for (name, body) in [
        // rounding hides from the solver that the voltage is open
        (
            "sensed",
            "C1 a m 1n\nR2 m n 13.7\nR3 n o 0.33\nR4 m o 7.7\nC2 o 0 2n\nE1 e 0 n 0 2\nR1 e b 100",
        ),
        // port 1 is a short at 0 Hz
        (
            "short",
            "L1 a 0 10u Rser=1m\nR2 a n 10\nC1 n m 1u\nC2 m 0 2u\nE1 e 0 m 0 2\nR1 e b 100",
        ),
        // the difference of two open voltages
        (
            "pair",
            "C1 a m 1u\nC2 m 0 2u\nC3 a k 3u\nC4 k 0 1u\nE1 e 0 m k 1\nR1 e b 100",
        ),
        ("gate", gate),
    ] {
        let (row, err) = run(name, body);
        assert!(row.is_none(), "{name}: {row:?}");
        let n = err.matches("no row at 0 Hz: nothing but capacitors holds node");
        assert_eq!(n.count(), 1, "{name}: {err}");
    }
}
