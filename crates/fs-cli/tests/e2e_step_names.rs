//! The `.raw` of a stepped run has one header, but a step can have its devices and nodes in
//! another order than the first one (a switch with `Lser={P*1n}` gets a node of its own as soon as
//! P > 0). Every value has to stand under its own name: each step is, name by name, a run of its own
//! with that value, for every analysis and however the steps are run.

mod common;
use fs_out::plot::{Column, Plot};
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

impl Dir {
    fn new(tag: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-e2e-names-{tag}-{}", common::tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}

/// `fastspice` on `<dir>/<name>.net`; it must succeed.
fn run(dir: &Dir, name: &str, args: &[&str]) {
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["-b", dir.0.join(format!("{name}.net")).to_str().unwrap()])
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{name} {args:?}: {:?} {e}", o.status);
}

/// The plots of a raw, one per step, `None`: no such file.
fn plots(p: &Path) -> Option<Vec<Plot>> {
    let b = std::fs::read(p).ok()?;
    Some(fs_out::raw::read_raw(&b).unwrap().plots)
}

fn at(c: &Column, j: usize) -> (f64, f64) {
    match c {
        Column::Real(v) => (v[j], 0.0),
        Column::Complex(v) => (v[j].re, v[j].im),
    }
}

/// The same names with the same values, in whatever order.
fn same(got: &Plot, want: &Plot, what: &str) {
    let sorted = |p: &Plot| {
        let mut n = p.names.clone();
        n.sort();
        n
    };
    assert_eq!(sorted(got), sorted(want), "{what}");
    for (n, w) in want.names.iter().zip(&want.cols) {
        let g = &got.cols[got.names.iter().position(|m| m == n).unwrap()];
        assert_eq!(g.len(), w.len(), "{what}: {n}");
        for j in 0..w.len() {
            let (g, w) = (at(g, j), at(w, j));
            let d = (g.0 - w.0).abs() + (g.1 - w.1).abs();
            assert!(
                d <= 1e-6 * (w.0.abs() + w.1.abs()) + 1e-15,
                "{what}: {n}[{j}] is {g:?}, a run of its own has {w:?}"
            );
        }
    }
}

/// Row `k` of `got` has the values of `want`, name by name.
fn row(got: &Plot, k: usize, want: &Plot, what: &str) {
    assert!(want.names.len() > 1, "{what}: {:?}", want.names);
    for (n, w) in want.names.iter().zip(&want.cols) {
        let g = (got.names.iter().position(|m| m == n))
            .unwrap_or_else(|| panic!("{what}: no {n} in {:?}", got.names));
        let (g, w) = (at(&got.cols[g], k).0, at(w, 0).0);
        assert!(
            (g - w).abs() <= 1e-6 * w.abs() + 1e-15,
            "{what}: {n} is {g:e}, a run of its own has {w:e}"
        );
    }
}

/// The circuit with `lser` of the switch, `source` of V1 and `cards`.
fn deck(source: &str, lser: &str, cards: &str) -> String {
    format!(
        "* names\nV1 a 0 {source}\nS1 a c b 0 sm\n\
         .model sm SW(Ron=1 Roff=1Meg Vt=0.3 Lser={lser})\nR1 a b 1k\nR2 b 0 2k\nR3 c 0 3k\n\
         R4 a d 4k\nC4 d 0 1n\n{cards}\n.end\n"
    )
}

/// Ohm's law at the resistors: the names are right, not only the same as elsewhere.
fn ohm(p: &Plot, what: &str) {
    let col = |n: &str| {
        let k = (p.names.iter()).position(|m| m.eq_ignore_ascii_case(n));
        &p.cols[k.unwrap_or_else(|| panic!("{n} in {:?}", p.names))]
    };
    for (r, a, b, ohms) in [
        ("I(R1)", "V(a)", Some("V(b)"), 1e3),
        ("I(R2)", "V(b)", None, 2e3),
        ("I(R3)", "V(c)", None, 3e3),
    ] {
        for j in 0..col(r).len() {
            let v = at(col(a), j).0 - b.map_or(0.0, |b| at(col(b), j).0);
            let i = at(col(r), j).0;
            assert!(
                (v / ohms - i).abs() < 1e-9 + 1e-4 * i.abs(),
                "{what}: {v} V, {i} A at {r}[{j}]"
            );
        }
    }
}

#[test]
fn every_step_keeps_its_names() {
    let pulse = "PULSE(0 1 0 1u 1u 50u 100u) AC 1";
    for (tag, source, card, law) in [
        ("tran", pulse, ".tran 20u", true),
        ("ac", "1 AC 1", ".ac list 1k 2k", true),
        ("net", "1 AC 1", ".ac list 1k 2k\n.net I(R3) V1", true),
        ("dc", "1", ".dc V1 1 2 1", true),
        ("op", "1", ".op", true),
        ("tf", "1", ".tf V(b) V1", false),
        ("noise", "1 AC 1", ".noise V(b) V1 list 1k 2k", false),
        ("hb", "SINE(1 .5 1k)", ".hb 1k order=3 wave", true),
    ] {
        let d = Dir::new(tag);
        let write = |name: &str, text: String| {
            std::fs::write(d.0.join(format!("{name}.net")), text).unwrap();
        };
        for k in 0..3 {
            write(&format!("one{k}"), deck(source, &format!("{k}n"), card));
            run(&d, &format!("one{k}"), &[]);
        }
        let step = format!(".param P=0\n.step param P list 0 1 2\n{card}");
        write("x", deck(source, "{P*1n}", &step));
        let check = |how: &str| {
            for ext in ["raw", "wave.raw"] {
                let Some(got) = plots(&d.0.join(format!("x.{ext}"))) else {
                    assert!(ext != "raw", "{tag} {how}: no raw");
                    continue;
                };
                // (a stepped .op or .tf is one plot, a row per step)
                let rows = matches!(tag, "op" | "tf");
                assert_eq!(got.len(), if rows { 1 } else { 3 }, "{tag} {how}");
                for k in 0..3 {
                    let what = format!("{tag}, {how}, step {k}, {ext}");
                    let want = &plots(&d.0.join(format!("one{k}.{ext}"))).unwrap()[0];
                    let got = if rows { &got[0] } else { &got[k] };
                    if law {
                        ohm(got, &what);
                        ohm(want, &what);
                    }
                    if rows {
                        row(got, k, want, &what);
                    } else {
                        same(got, want, &what);
                    }
                }
                std::fs::remove_file(d.0.join(format!("x.{ext}"))).unwrap();
            }
        };
        for jobs in ["1", "4"] {
            run(&d, "x", &["--jobs", jobs]);
            check(&format!("--jobs {jobs}"));
        }
        // (a `.hb` run is not split)
        if tag != "hb" {
            for k in ["2", "0", "1"] {
                run(&d, "x", &["--step-only", k]);
            }
            run(&d, "x", &["--step-merge"]);
            check("a split run");
        }
    }
}

/// An element that makes no noise in some steps (a coil without a resistance) has no column in a
/// run of its own there; in the stepped run it has one, with 0 at these steps.
#[test]
fn a_silent_element_has_a_column_of_zeros() {
    for (tag, tone, card) in [
        ("quiet", "", ".noise V(a) V1 list 1k 1meg"),
        (
            "quiet-hb",
            "Vg g 0 SINE(0 1 1Meg)\nB1 a 0 I=1m*V(a)*V(g)\n",
            ".hb 1Meg order=3\n.noise V(a) V1 list 1k 1meg hb",
        ),
    ] {
        let d = Dir::new(tag);
        let write = |name: &str, r1: &str, r2: &str, cards: &str| {
            let text = format!(
                "* t\nV1 in 0 1 AC 1\nL1 in a 1u Rser={r1}\nL2 a b 1u Rser={r2}\nR1 b 0 1k\n{tone}{cards}\n.end\n"
            );
            std::fs::write(d.0.join(format!("{name}.net")), text).unwrap();
        };
        let steps = [("0", "0"), ("1", "0"), ("0", "2"), ("1", "1")];
        for (k, (a, b)) in steps.iter().enumerate() {
            write(&format!("one{k}"), a, b, card);
            run(&d, &format!("one{k}"), &[]);
        }
        let table = |i: usize| -> String {
            let v = |s: &(&str, &str)| [s.0, s.1][i].to_string();
            let list: Vec<String> = (steps.iter().enumerate())
                .map(|(k, s)| format!("{k},{}", v(s)))
                .collect();
            format!("{{table(p,{})}}", list.join(","))
        };
        let step = format!(".param p=0\n.step param p list 0 1 2 3\n{card}");
        write("x", &table(0), &table(1), &step);
        let check = |how: &str| {
            let got = plots(&d.0.join("x.raw")).expect("a raw");
            assert_eq!(got.len(), 4, "{tag} {how}");
            for (k, got) in got.iter().enumerate() {
                let what = format!("{tag}, {how}, step {k}");
                let want = &plots(&d.0.join(format!("one{k}.raw"))).unwrap()[0];
                let mut got = got.clone();
                for coil in ["V(l1)", "V(l2)"] {
                    let i = (got.names.iter().position(|n| n == coil))
                        .unwrap_or_else(|| panic!("{what}: no {coil} in {:?}", got.names));
                    if !want.names.iter().any(|n| n == coil) {
                        let c = got.cols.remove(i);
                        got.names.remove(i);
                        assert!(
                            (0..c.len()).all(|j| at(&c, j) == (0.0, 0.0)),
                            "{what}: {coil}"
                        );
                    }
                }
                same(&got, want, &what);
            }
            std::fs::remove_file(d.0.join("x.raw")).unwrap();
        };
        for jobs in ["1", "4"] {
            run(&d, "x", &["--jobs", jobs]);
            check(&format!("--jobs {jobs}"));
        }
        for k in ["2", "0", "3", "1"] {
            run(&d, "x", &["--step-only", k]);
        }
        run(&d, "x", &["--step-merge"]);
        check("a split run");
    }
}

/// The points of a temperature sweep are the rows of one plot; the switch gets its node above 27 C.
#[test]
fn a_temperature_sweep_keeps_its_names() {
    let d = Dir::new("temp");
    let meas = ".meas dc hot find V(c) at 80";
    for (name, card) in [
        ("x", ".dc temp list 27 50 80".to_string()),
        ("y", ".dc V1 list 1 2 temp list 27 50 80".to_string()),
    ] {
        let text = deck("1", "{max(0,temp-27)*1n}", &format!("{card}\n{meas}"));
        std::fs::write(d.0.join(format!("{name}.net")), text).unwrap();
        for jobs in ["1", "4"] {
            run(&d, name, &["--jobs", jobs]);
            for p in plots(&d.0.join(format!("{name}.raw"))).unwrap() {
                ohm(&p, &format!("{name} --jobs {jobs}"));
            }
        }
    }
    let log = std::fs::read(d.0.join("x.log")).unwrap();
    let log: Vec<u16> = (log.chunks_exact(2))
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let log = String::from_utf16_lossy(&log);
    let line = (log.lines()).find(|l| l.starts_with("hot")).expect(&log);
    // the switch is on: V(c) is 1 V through 1 ohm into 3k
    assert!(line.contains("0.9996"), "{line}");
}
