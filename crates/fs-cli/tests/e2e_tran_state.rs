//! Saved states of `.tran` (docs/USER-GUIDE.md 4.11): `save`, `at=`, `start=<file>`, `then=`,
//! `phases=` and sources with `inject`. A run that goes on from a file has the bits of the run that
//! wrote it; the points of `then=` have those of single runs from the same state.

mod common;
use fs_out::plot::Plot;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

struct Out {
    code: Option<i32>,
    text: String,
    raw: Vec<u8>,
    plots: Vec<Plot>,
    offset: f64,
}

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-e2e-state-{name}-{}", common::tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    fn try_run(&self, name: &str, text: &str, args: &[&str]) -> Out {
        let deck = self.0.join(name).with_extension("net");
        std::fs::write(&deck, text).unwrap();
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(args)
            .arg("-b")
            .arg(&deck)
            .output_timeout()
            .expect("spawn fastspice");
        let log = std::fs::read(deck.with_extension("log")).unwrap_or_default();
        let raw = std::fs::read(deck.with_extension("raw")).unwrap_or_default();
        let file = fs_out::raw::read_raw(&raw);
        Out {
            code: o.status.code(),
            text: format!(
                "{}{}",
                fs_out::log::decode_log(&log),
                String::from_utf8_lossy(&o.stderr)
            ),
            offset: file.as_ref().map_or(f64::NAN, |r| r.header.offset),
            plots: file.map(|r| r.plots).unwrap_or_default(),
            raw: common::mask_date(raw),
        }
    }

    fn run(&self, name: &str, text: &str, args: &[&str]) -> Out {
        let o = self.try_run(name, text, args);
        assert_eq!(o.code, Some(0), "{}", o.text);
        o
    }
}

/// A synchronous buck converter, 100 kHz, 12 V to about 6 V.
fn buck(load: &str, cards: &str) -> String {
    format!(
        "* buck\n.options numdgt=15\n.param R=5\nVin vin 0 12\n\
         Vg gate 0 PULSE(0 5 0 100n 100n 4.9u 10u)\nS1 vin sw gate 0 SWH\nS2 sw 0 0 gate SWL\n\
         L1 sw out 100u Rser=50m\nC1 out 0 10u\nR1 out 0 {load}\n\
         .model SWH SW(Ron=10m Roff=100meg Vt=2.5 Vh=0)\n\
         .model SWL SW(Ron=10m Roff=100meg Vt=-2.5 Vh=0)\n{cards}\n.end\n"
    )
}

/// The rows of `b` are the last ones of `a`, bit by bit; the times of `b` count from `t0`.
fn same_tail(a: &Plot, b: &Plot, t0: f64) {
    let n = b.x().len();
    let from = a.x().len() - n;
    assert!(n > 100, "{n}");
    for (x, y) in a.x()[from..].iter().zip(b.x()) {
        assert!((x - t0 - y).abs() < 1e-15, "{x} {y}");
    }
    for name in ["v(out)", "v(sw)", "i(l1)"] {
        let (x, y) = (&common::real(a, name)[from..], common::real(b, name));
        for (k, (x, y)) in x.iter().zip(y).enumerate() {
            assert_eq!(x.to_bits(), y.to_bits(), "{name} row {k}: {x} {y}");
        }
    }
}

#[test]
fn a_file_goes_on_with_the_same_bits() {
    let d = Dir::new("file");
    // (the first run goes on over its save point)
    let a = d.run("a", &buck("{R}", ".tran 0 300u 0 100n save at=203.7u"), &[]);
    let meas = ".meas tran v FIND V(out) AT=50u";
    let b = d.run(
        "b",
        &buck("{R}", &format!(".tran 0 96.3u 0 100n start=a.fst\n{meas}")),
        &[],
    );
    assert!((b.offset - 203.7e-6).abs() < 1e-15, "{}", b.offset);
    assert_eq!(b.plots[0].x()[0], 0.0);
    same_tail(&a.plots[0], &b.plots[0], 203.7e-6);
    // measured on the axis of the file
    let v = common::meas_lines(b.text.lines());
    let y = common::interp(b.plots[0].x(), common::real(&b.plots[0], "v(out)"), 50e-6);
    assert!((v[0].1 - y).abs() < 1e-4, "{v:?} {y}");
    assert!(b.text.contains("goes on from a saved state"), "{}", b.text);

    // damaged, of another program, missing
    let t = std::fs::read_to_string(d.0.join("a.fst")).unwrap();
    // (the version of the program, not of a crate below it)
    let by = format!(".version {}", env!("CARGO_PKG_VERSION"));
    assert_eq!(t.lines().nth(1), Some(&by[..]));
    std::fs::write(d.0.join("bad.fst"), t.replacen("V\tout\t", "V\tout\t1", 1)).unwrap();
    for (file, why) in [("bad", "wrong checksum"), ("none", "none.fst")] {
        let o = d.try_run(
            "c",
            &buck("{R}", &format!(".tran 0 96.3u 0 100n start={file}.fst")),
            &[],
        );
        assert_ne!(o.code, Some(0));
        assert!(o.text.contains(why), "{}", o.text);
    }
}

#[test]
fn every_step_starts_from_the_settled_state() {
    let d = Dir::new("then");
    let step = ".step param R list 5 2.5 10";
    let card = ".tran 0 20m 0 100n steady then=100u save";
    let a = d.run("a", &buck("{R}", &format!("{step}\n{card}")), &[]);
    assert_eq!(a.plots.len(), 3, "{}", a.text);
    let line = (a.text.lines()).find(|l| l.contains("all points start from the state at"));
    let line = line.unwrap_or_else(|| panic!("{}", a.text)).to_lowercase();
    assert!(line.contains("settled with r=5"), "{line}");
    assert!(a.text.contains("Steady state: stopped"), "{}", a.text);
    assert!(a.offset > 1e-4, "{}", a.offset);
    let v = |k: usize| common::real(&a.plots[k], "v(out)").to_vec();
    // (the points run in the order 2.5, 5, 10)
    // the voltage goes on, and the load pulls it down or lets it rise
    assert!((v(0)[0] - v(1)[0]).abs() < 1e-9 && (v(0)[0] - v(2)[0]).abs() < 1e-9);
    let mid = |k: usize| common::interp(a.plots[k].x(), &v(k), 20e-6);
    let m = [mid(0), mid(1), mid(2)];
    let x = a.plots.iter().map(|p| (p.x()[0], p.x()[p.x().len() - 1]));
    let x: Vec<_> = x.collect();
    assert!(
        m[0] < m[1] - 0.3 && m[2] > m[1] + 0.1,
        "{m:?} {x:?} {}",
        a.text
    );
    // threads and their number change nothing
    for jobs in ["2", "4"] {
        let b = d.run(
            "a",
            &buck("{R}", &format!("{step}\n{card}")),
            &["--jobs", jobs],
        );
        assert!(a.raw == b.raw, "--jobs {jobs}");
    }
    // each point alone from the file has the same bits
    for (k, r) in ["2.5", "5", "10"].iter().enumerate() {
        let b = d.run("b", &buck(r, ".tran 0 100u 0 100n start=a.fst"), &[]);
        for name in ["time", "v(out)", "i(l1)"] {
            let col = |p: &Plot| match name {
                "time" => p.x().to_vec(),
                _ => common::real(p, name).to_vec(),
            };
            assert!(col(&a.plots[k]) == col(&b.plots[0]), "R={r}: {name}");
        }
    }
}

#[test]
fn phases_of_the_period_and_injected_sources() {
    let d = Dir::new("phases");
    let src = "I1 out 0 PULSE(0 2 5u 1u 1u 10u 1) inject";
    let a = d.run(
        "a",
        &buck(
            "{R}",
            &format!("{src}\n.tran 0 20m 0 100n steady then=40u phases=4"),
        ),
        &["--jobs", "2"],
    );
    assert_eq!(a.plots.len(), 4, "{}", a.text);
    assert!(a.text.contains("3 later phases"), "{}", a.text);
    let mut i0 = vec![];
    for p in &a.plots {
        let at = |c: &str, t: f64| common::interp(p.x(), common::real(p, c), t);
        // the pulse starts 5 us after the start of every point
        assert!(at("i(i1)", 4.9e-6).abs() < 1e-9 && (at("i(i1)", 7e-6) - 2.0).abs() < 1e-6);
        i0.push(common::real(p, "i(l1)")[0]);
    }
    // four different places of the ripple of the coil current (0.3 A)
    for k in 1..4 {
        assert!((0..k).all(|j| (i0[k] - i0[j]).abs() > 1e-3), "{i0:?}");
    }
    // still before the save point, in one run that goes on
    let b = d.run(
        "b",
        &buck("{R}", &format!("{src}\n.tran 0 260u 0 100n save at=200u")),
        &[],
    );
    let p = &b.plots[0];
    let at = |t: f64| common::interp(p.x(), common::real(p, "i(i1)"), t);
    assert!(at(100e-6).abs() < 1e-9 && at(204.9e-6).abs() < 1e-9);
    assert!((at(210e-6) - 2.0).abs() < 1e-6);
}

#[test]
fn what_does_not_fit_is_said() {
    let d = Dir::new("words");
    let inj = "I1 out 0 PULSE(0 1 5u 1u 1u 10u 1) inject\n";
    for (cards, why) in [
        (format!("{inj}.tran 0 100u"), "this .tran has none"),
        (".tran 0 100u at=10u".into(), "write save too"),
        (".tran 0 100u save at=10u steady".into(), "at= does not go"),
        (".tran 0 100u save at=1m".into(), "outside the run"),
        (".tran 0 100u then=1m phases=4".into(), "needs steady"),
        (".tran 0 100u save=x.fst".into(), "write save alone"),
        (".tran 0 100u\n.savestate x.st".into(), "start=<file>"),
        (".tran 0 100u uic start=x.fst".into(), "start="),
    ] {
        let o = d.try_run("a", &buck("5", &cards), &[]);
        assert_ne!(o.code, Some(0), "{cards}");
        assert!(o.text.contains(why), "{cards}: {}", o.text);
    }
}
