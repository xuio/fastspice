//! `.hb ... save` and `start=<file>` (docs/USER-GUIDE.md 4.8): the result is that of a run without a
//! file, also with other tones, orders, values and parts; a circuit with two settled states says so.

mod common;
use fs_libm::hypot;
use fs_out::plot::{Column, Plot};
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
    plots: Vec<Plot>,
}

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-e2e-hbstart-{name}-{}", common::tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    fn run(&self, name: &str, text: &str, args: &[&str]) -> Out {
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
        Out {
            code: o.status.code(),
            text: format!(
                "{}{}",
                fs_out::log::decode_log(&log),
                String::from_utf8_lossy(&o.stderr)
            ),
            plots: fs_out::raw::read_raw(&raw)
                .map(|r| r.plots)
                .unwrap_or_default(),
        }
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap()
    }
}

impl Out {
    /// `V(name)` at the line next to `f`, per plot.
    fn at(&self, name: &str, f: f64) -> Vec<(f64, f64)> {
        assert_eq!(self.code, Some(0), "{}", self.text);
        (self.plots.iter())
            .map(|p| {
                let x = p.x();
                let k = (0..x.len())
                    .min_by(|&a, &b| (x[a] - f).abs().total_cmp(&(x[b] - f).abs()))
                    .unwrap();
                assert!((x[k] - f).abs() <= 1e-6 * f, "no line at {f}: {x:?}");
                match p.column(&name.to_lowercase()) {
                    Some(Column::Complex(v)) => (v[k].re, v[k].im),
                    _ => panic!("no {name}: {:?}", p.names),
                }
            })
            .collect()
    }
    /// Every line of every column is that of `other`.
    fn same(&self, other: &Out) {
        assert_eq!(self.code, Some(0), "{}", self.text);
        assert_eq!(self.plots.len(), other.plots.len());
        for (a, b) in self.plots.iter().zip(&other.plots) {
            assert_eq!(a.x(), b.x());
            for name in &a.names[1..] {
                let of = |p: &Plot| match p.column(&name.to_lowercase()) {
                    Some(Column::Complex(v)) => v.clone(),
                    _ => panic!("no {name}"),
                };
                let (a, b) = (of(a), of(b));
                let top = b
                    .iter()
                    .fold(1e-9, |m, z| fs_spec::fmax(m, hypot(z.re, z.im)));
                for (a, b) in a.iter().zip(&b) {
                    let d = hypot(a.re - b.re, a.im - b.im);
                    assert!(d <= 2e-5 * top, "{name}: {a:?} {b:?} {}", self.text);
                }
            }
        }
    }
    fn says(&self, text: &str) {
        assert!(self.text.contains(text), "{text}: {}", self.text);
    }
    fn quiet(&self) {
        for t in ["more than one settled", "no solution from", "only start="] {
            assert!(!self.text.contains(t), "{}", self.text);
        }
    }
}

const AMP: &str = "* t\nVCC vcc 0 5\nRB1 vcc b 15k\nRB2 b 0 4.7k\nCI s b 1n\nQ1 c b e NX\nRE e 0 47\n\
    RC vcc c 220\nCO c out 1n\nRL out 0 500\nD1 out 0 DX\n\
    .model NX NPN(IS=1e-15 BF=120 VAF=60 CJE=1p CJC=0.4p TF=20p)\n.model DX D(IS=1e-12 N=1 RS=2 CJO=1p)\n";

/// The same card again, other orders, another tone, a second tone, another level, a part more: each
/// time what the run without a file gives.
#[test]
fn the_start_does_not_change_the_result() {
    let d = Dir::new("same");
    let one = "V1 s 0 SINE(0 0.4 100Meg) Rser=50\n";
    let first = d.run(
        "a",
        &format!("{AMP}{one}.hb 100Meg order=20 save\n.end\n"),
        &[],
    );
    first.quiet();
    let file = d.file("a.hbs");
    assert!(
        file.starts_with("* fastspice .hb spectra 1\n.solution\n.tones 1e8\n.line 0e0 0\n"),
        "{file}"
    );
    let two = "V1 s x SINE(0 0.4 100Meg) Rser=50\nV2 x 0 SINE(0 0.05 130Meg)\n";
    for (k, (source, card)) in [
        (one, ".hb 100Meg order=20"),
        (one, ".hb 100Meg order=31"),
        (one, ".hb 50Meg order=40"),
        ("V1 s 0 SINE(0 0.4 120Meg) Rser=50\n", ".hb 120Meg order=20"),
        (two, ".hb 100Meg 130Meg order=12,3 maxorder=12"),
        (two, ".hb 130Meg 100Meg order=3,12 maxorder=12"),
        ("V1 s 0 SINE(0 0.8 100Meg) Rser=50\n", ".hb 100Meg order=20"),
        (
            "V1 s 0 SINE(0 0.4 100Meg) Rser=50\nD2 0 c1 DX\nR9 c c1 1k\n",
            ".hb 100Meg order=20",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let cold = d.run(
            &format!("cold{k}"),
            &format!("{AMP}{source}{card}\n.end\n"),
            &[],
        );
        let warm = d.run(
            &format!("warm{k}"),
            &format!("{AMP}{source}{card} start=a.hbs\n.end\n"),
            &[],
        );
        warm.same(&cold);
        warm.quiet();
    }
}

/// `C dv/dt = v - v^3 + i`: the settled states near +1 V and -1 V hold, the one near 0 V does not.
/// The file decides; the run without one ends at 0 V. Values: the linear answer to a small current.
#[test]
fn two_settled_states() {
    let deck = |bias: f64, card: &str| {
        format!(
            "* t\nC1 a 0 1u\nB1 a 0 I=V(a)**3-V(a)\nI1 0 a SINE({bias} 1m 100k)\n.hb 100k order=5 {card}\n.end\n"
        )
    };
    let d = Dir::new("two");
    let cold = d.run("cold", &deck(0.0, ""), &[]);
    assert!(cold.at("V(a)", 0.0)[0].0.abs() < 1e-6, "{}", cold.text);
    for (name, bias, side) in [("up", 3.0, 1.0), ("down", -3.0, -1.0)] {
        // with this bias there is one state only
        d.run(name, &deck(bias, "save"), &[]).quiet();
        let o = d.run(
            &format!("{name}2"),
            &deck(0.0, &format!("start={name}.hbs")),
            &[],
        );
        o.says(&format!(
            "WARNING: .hb: the circuit has more than one settled state, and start={name}.hbs"
        ));
        // 1 mA at (2 + j w C); the mean moves by -3/4 |v|^2 side
        let w = std::f64::consts::TAU * 1e5 * 1e-6;
        let v = 1e-3 / hypot(2.0, w);
        let (re, im) = o.at("V(a)", 1e5)[0];
        assert!((hypot(re, im) - v).abs() < 1e-5 * v, "{re} {im} {v}");
        let mean = side * (1.0 - 0.75 * v * v);
        assert!((o.at("V(a)", 0.0)[0].0 - mean).abs() < 1e-8, "{}", o.text);
    }
}

/// A state that only the whole set has: the small set of the comparison has one, the same from both
/// starts.
#[test]
fn a_state_of_the_highest_harmonic() {
    let d = Dir::new("top");
    let (a, b) = ("Va a 0 SINE(0 1 1k)", "Vb b 0 SINE(0 1 1k 0 0 90)");
    d.run(
        "up",
        &format!(
            "* t\n{a}\n{b}\nVy y 0 SINE(0 1 48k)\nVz z 0 SINE(0 1 48k 0 0 90)\nVx x 0 1\nR1 x 0 1k\nC1 x 0 1n\n\
             .hb 1k order=64 save\n.end\n"
        ),
        &[],
    )
    .quiet();
    let o = d.run(
        "both",
        &format!(
            "* t\n{a}\n{b}\nBy y 0 V=sin(48*atan2(V(a),V(b)))\nBz z 0 V=cos(48*atan2(V(a),V(b)))\n\
             R1 x 0 1k\nC1 x 0 1n\n\
             B1 0 x I=1m*V(x)*(0.5*(V(y)*V(y)+V(z)*V(z))+V(x)*(1.5-V(x)))\n\
             .hb 1k order=64 start=up.hbs\n.end\n"
        ),
        &[],
    );
    assert!((o.at("V(x)", 0.0)[0].0 - 1.0).abs() < 1e-6, "{}", o.text);
    o.says("WARNING: .hb: the circuit has more than one settled state, and start=up.hbs");
}

/// Two `.step` values nearer than the last digits of a range: each starts from its own, and
/// one between them is said.
#[test]
fn step_values_side_by_side() {
    let d = Dir::new("near");
    let deck = |list: &str, set: &str, card: &str| {
        format!(
            "* t\nV1 a 0 SINE(0 1 1k)\nR0 a 0 1k\nR1 x 0 1k\nC1 x 0 1n\nB1 0 x I=1m*V(x)*(2-V(x)*V(x))\n\
             .step param p list {list}\n.nodeset V(x)={set}\n.hb 1k order=3 {card}\n.end\n"
        )
    };
    let two = "1e9 1000000000.5";
    d.run("a", &deck(two, "{if(p>1e9,1,-1)}", "save"), &[]);
    let o = d.run("b", &deck(two, "-1", "start=a.hbs"), &[]);
    let x = o.at("V(x)", 0.0);
    assert!(
        (x[0].0 + 1.0).abs() < 1e-6 && (x[1].0 - 1.0).abs() < 1e-6,
        "{x:?}"
    );
    assert!(!o.text.contains("the nearest one is taken"), "{}", o.text);
    let o = d.run("c", &deck("1000000000.4", "-1", "start=a.hbs"), &[]);
    assert!((o.at("V(x)", 0.0)[0].0 - 1.0).abs() < 1e-6);
    o.says("WARNING: .hb: start=a.hbs has more than one solution within 1e-9");
}

/// `.step`: every point from its own solution in the file, a new one from another; the same file
/// from one process and from several.
#[test]
fn stepped_runs() {
    let d = Dir::new("step");
    let deck = |list: &str, more: &str| {
        format!(
            "{AMP}V1 s 0 SINE(0 {{a}} 100Meg) Rser=50\n.step param a list {list}\n.hb 100Meg order=20{more}\n.end\n"
        )
    };
    let many = "0.05 0.1 0.15 0.2 0.25 0.3 0.35 0.4 0.45 0.5";
    d.run("a", &deck(many, " save"), &[]).quiet();
    let file = d.file("a.hbs");
    assert_eq!(file.matches("\n.end\n").count(), 10);
    assert!(file.contains("\n.solution a=4.5e-1\n"));
    d.run("b", &deck(many, " save"), &["--jobs", "3"]).quiet();
    assert!(file == d.file("b.hbs"));
    let more = "0.3 0.32 0.05";
    let warm = d.run("w", &deck(more, " start=a.hbs save"), &[]);
    warm.same(&d.run("c", &deck(more, ""), &[]));
    warm.quiet();
    // a file may be the start of the run that writes it again
    let again = d.run("w", &deck(more, " start=w.hbs save"), &[]);
    again.same(&warm);
    assert_eq!(d.file("w.hbs").matches("\n.end\n").count(), 3);
}

/// One solution per driven port of `.net ... hb`.
#[test]
fn ports() {
    let d = Dir::new("ports");
    let deck = |card: &str| {
        format!(
            "{AMP}V1 s 0 TONE(100Meg dbm=-10) Rser=50\nR9 out p 10\nV2 p 0 TONE(100Meg dbm=-10) Rser=50\n\
             .net V1 V2 hb\n.hb 100Meg order=20 {card}\n.end\n"
        )
    };
    let cold = d.run("a", &deck("save"), &[]);
    let file = d.file("a.hbs");
    assert!(
        file.contains("\n.port v1\n") && file.contains("\n.port v2\n"),
        "{file}"
    );
    let warm = d.run("b", &deck("start=a.hbs"), &[]);
    warm.same(&cold);
    warm.quiet();
}

/// What cannot be read is an error that names the file.
#[test]
fn files_that_are_no_start() {
    let d = Dir::new("bad");
    let deck =
        |card: &str| format!("{AMP}V1 s 0 SINE(0 0.4 100Meg)\n.hb 100Meg order=5 {card}\n.end\n");
    let o = d.run("a", &deck("start=none.hbs"), &[]);
    assert_ne!(o.code, Some(0));
    o.says(".hb start=none.hbs: file not found");
    // no tones, no data; not UTF-8
    std::fs::write(
        d.0.join("e.hbs"),
        "* fastspice .hb spectra 1\n.solution\n.line 0\n.end\n",
    )
    .unwrap();
    let o = d.run("e", &deck("start=e.hbs"), &[]);
    assert_ne!(o.code, Some(0));
    o.says(".hb start=e.hbs: line 3 is damaged");
    std::fs::write(
        d.0.join("u.hbs"),
        b"* fastspice .hb spectra 1\n.solution\n\xb5\t1 0\n",
    )
    .unwrap();
    d.run("u", &deck("start=u.hbs"), &[])
        .says(".hb start=u.hbs: line 3 is damaged");
    std::fs::write(d.0.join("b.hbs"), "V(a) 1 2\n").unwrap();
    let o = d.run("b", &deck("start = \"b.hbs\""), &[]);
    assert_ne!(o.code, Some(0));
    o.says(".hb start=b.hbs: it was not written by .hb ... save");
    let o = d.run("c", &deck("start"), &[]);
    assert_ne!(o.code, Some(0));
    // a good file, cut off or with one number damaged: the error names the line
    d.run("good", &deck("save"), &[]).quiet();
    let good = d.file("good.hbs");
    let at = good.lines().position(|l| l.starts_with("b\t")).unwrap();
    let hurt = |new: &str| -> String {
        let l = good.lines().enumerate();
        l.map(|(k, l)| {
            if k == at {
                new.into()
            } else {
                format!("{l}\n")
            }
        })
        .collect()
    };
    for (k, text) in [
        "b\t1 2 3\n",
        "b\t1e999 0 0 0 0 0 0 0 0 0 0 0\n",
        "b 1\n",
        "\u{0}\n",
    ]
    .into_iter()
    .enumerate()
    {
        std::fs::write(d.0.join("hurt.hbs"), hurt(text)).unwrap();
        let o = d.run(&format!("h{k}"), &deck("start=hurt.hbs"), &[]);
        assert_ne!(o.code, Some(0));
        o.says("start=hurt.hbs");
        o.says(&format!("line {}", at + 1));
    }
    std::fs::write(d.0.join("cut.hbs"), &good[..good.len() / 2]).unwrap();
    let o = d.run("cut", &deck("start=cut.hbs"), &[]);
    assert_ne!(o.code, Some(0));
    o.says("start=cut.hbs");
}

/// A start at which the mean conductance of `B1` cancels `R1` exactly: the run goes on without the
/// file.
#[test]
fn a_start_with_a_singular_matrix() {
    let d = Dir::new("singular");
    std::fs::write(
        d.0.join("s.hbs"),
        "* fastspice .hb spectra 1\n.solution\n.tones 1e3\n.line 0e0 0\n.line 1e3 1\n\
         a\t1e0 0e0 0e0 0e0\n.end\n",
    )
    .unwrap();
    let deck = |card: &str| {
        format!(
            "* t\nI1 0 a SINE(1 0.1 1k)\nR1 a 0 1\nB1 a 0 I=-V(a)+(V(a)-1)**3\n.hb 1k order=3 {card}\n.end\n"
        )
    };
    let cold = d.run("cold", &deck(""), &[]);
    let o = d.run("warm", &deck("start=s.hbs"), &[]);
    assert_eq!(o.code, Some(0), "{}", o.text);
    o.says("NOTICE: .hb: no solution from start=s.hbs; found from the operating point");
    o.same(&cold);
}

/// A file of another circuit is not used, one that fits in part says how far, one without this
/// `.step` point says which solution it is.
#[test]
fn a_file_of_another_circuit() {
    let d = Dir::new("other");
    let deck = |node: &str, card: &str| {
        format!(
            "* t\nV1 in 0 SINE(0 1 1k)\nR1 in {node} 1k\nD1 {node} 0 DX\nR2 {node} b 1k\nD2 b 0 DX\n\
             .model DX D(IS=1e-12 N=1)\n{card}\n.end\n"
        )
    };
    let cold = d.run("cold", &deck("a", ".hb 1k order=7"), &[]);
    let file = |rows: &str| {
        format!(
            "* fastspice .hb spectra 1\n.solution\n.tones 1e6\n.line 0e0 0\n.line 1e6 1\n{rows}.end\n"
        )
    };
    std::fs::write(d.0.join("no.hbs"), file("unrelated\t5e0 0e0 1e0 0e0\n")).unwrap();
    let o = d.run("no", &deck("a", ".hb 1k order=7 start=no.hbs"), &[]);
    o.says("WARNING: .hb: start=no.hbs is not used: it has no node or current of this circuit");
    o.same(&cold);
    std::fs::write(d.0.join("part.hbs"), file("a\t-0.2 0e0 0.4 0e0\n")).unwrap();
    let o = d.run("part", &deck("a", ".hb 1k order=7 start=part.hbs"), &[]);
    o.says(
        "NOTICE: .hb: start=part.hbs has 1 of the 2 voltages and currents that .hb solves for and 2 \
         of the 8 frequencies",
    );
    o.same(&cold);
    // all of it: no word
    d.run("a", &deck("a", ".hb 1k order=7 save"), &[]);
    let o = d.run("all", &deck("a", ".hb 1k order=7 start=a.hbs"), &[]);
    assert!(!o.text.contains("start=a.hbs"), "{}", o.text);
    let step = ".step param p list 1 2\n";
    d.run("s", &deck("a", &format!("{step}.hb 1k order=7 save")), &[]);
    let o = d.run("one", &deck("a", ".hb 1k order=7 start=s.hbs"), &[]);
    o.says("NOTICE: .hb: no solution in start=s.hbs has this run's .step values and port; its first one (p=1) is taken");
    o.same(&cold);
}

/// The example of the guide: the same numbers without its file.
#[test]
fn the_example() {
    let d = Dir::new("example");
    let of =
        |n: &str| std::fs::read_to_string(common::root().join("docs/examples/hb").join(n)).unwrap();
    d.run("amp_big", &of("amp_big.cir"), &[]).quiet();
    let small = of("amp_small.cir");
    let warm = d.run("warm", &small, &[]);
    warm.quiet();
    warm.same(&d.run("cold", &small.replace("start=amp_big.hbs", ""), &[]));
}
