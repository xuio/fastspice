//! `[parts]` of `fastspice opt`: real parts from a list on every place. The answers are
//! counted with numpy over all combinations (nodal equations, the whole matrix solved); the choice
//! stays the same for any number of jobs, after a stop, in the tolerance check and for `--run`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

use fs_analysis::opt::Stop;
use fs_cli::job::Opts;
use fs_cli::opt::{Error, Outcome, Request, Tolerance, optimize};
use fs_cli::study_file::StudyFile;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;

/// A supply, 3 mOhm + 1 mOhm + 12 nH to the first place, 0.15 nH and 0.2 nH on to the next ones.
const DECK: &str = "* three places
I1 0 vdd AC 1
Rv 0 a 3m
Lv a vdd 12n Rser=1m
La vdd n1 0.15n Rser=0.5m
Lb n1 n2 0.2n Rser=0.5m
X1 vdd 0 BIG
X2 n1 0 cap  C=1u
X3 n2 0 OWN
.lib caps.lib
.subckt OWN a b
C1 a b 1n
.ends
.ac dec 10 100k 100Meg
.meas ac z max mag(V(vdd))
.end
";
const CAPS: &str = ".subckt CAP a b params: C=1u ESL=0.5n ESR=5m
C1 a 1 {C}
L1 1 b {ESL} Rser={ESR}
.ends
.subckt BIG a b
C1 a 1 22u
L1 1 b 1.1n Rser=3m
.ends
.subckt THREE a b c
R1 a b 1
R2 b c 1
.ends
";
const LISTS: &str = "[parts]
c0402 = [
  { part = \"CAP C=1u\", file = \"caps.lib\", area = 0.5, cost = 0.02 },
  { part = \"CAP C=100n ESL=0.35n ESR=12m\", area = 0.5, cost = 0.01 },
  { part = \"BIG\", area = 1.3, cost = 0.12 },
  { part = \"p.s2p dc=open\", area = 0.6, cost = 0.03 },
  \"open\",
]
";
const PLACES: &str = "[param]
X1 = { parts = \"c0402\" }
X2 = { parts = \"c0402\" }
X3 = { parts = \"c0402\" }
";

/// 4.7 uF, 0.4 nH and 4 mOhm between the two ports of a file with 50 Ohm.
fn s2p() -> String {
    let mut t = String::from("# HZ S RI R 50\n");
    for k in -5..=35 {
        let f = 1e5 * fs_libm::pow(10.0, f64::from(k) / 10.0);
        let w = 2.0 * std::f64::consts::PI * f;
        let (r, x) = (4e-3, w * 0.4e-9 - 1.0 / (w * 4.7e-6));
        // s21 = 100 / (z + 100), s11 = z / (z + 100)
        let n = (r + 100.0) * (r + 100.0) + x * x;
        let s21 = (100.0 * (r + 100.0) / n, -100.0 * x / n);
        let s11 = (1.0 - s21.0, -s21.1);
        let (a, b, c, d) = (s11.0, s11.1, s21.0, s21.1);
        t += &format!("{f:e} {a:e} {b:e} {c:e} {d:e} {c:e} {d:e} {a:e} {b:e}\n");
    }
    t
}

fn put(tag: &str, toml: &str) -> (TempDir, PathBuf) {
    let d = TempDir::new(&format!("fs-e2e-optparts-{tag}"));
    let write = |n: &str, t: &str| std::fs::write(d.path().join(n), t).unwrap();
    write("a.cir", DECK);
    write("caps.lib", CAPS);
    write("p.s2p", &s2p());
    write("a.toml", &format!("deck = \"a.cir\"\n{toml}"));
    let p = d.path().join("a.toml");
    (d, p)
}

fn go(study: &Path, f: impl FnOnce(&mut Request)) -> Result<Outcome, Error> {
    let file = StudyFile::read(study).map_err(|e| Error {
        code: e.exit_code(),
        message: e.to_string(),
    })?;
    let mut r = Request {
        file,
        path: Some(study.to_path_buf()),
        opts: Opts::default(),
        jobs: 2,
        mem: None,
        max_designs: None,
        restart: false,
        hosts: None,
    };
    f(&mut r);
    optimize(&r, &AtomicBool::new(false), &mut |_| {})
}

fn ok(study: &Path, f: impl FnOnce(&mut Request)) -> Outcome {
    go(study, f).unwrap_or_else(|e| panic!("{e:?}"))
}

fn journal(study: &Path) -> String {
    std::fs::read_to_string(study.with_extension("runs.jsonl")).unwrap()
}

fn close(a: Option<f64>, b: f64) {
    let a = a.unwrap();
    assert!((a / b - 1.0).abs() < 1e-6, "{a} {b}");
}

/// All 125 combinations fit: the answer is the counted best, and the report says that it is proven.
#[test]
fn a_small_study_is_proven() {
    let goal = "[goal]\nz = \"minimize\"\ntotal.area = { max = 1.7 }\ntotal.count = { max = 3 }\n";
    let (_d, s) = put("area", &format!("{LISTS}{PLACES}{goal}"));
    let o = ok(&s, |_| {});
    let (b, text) = (o.best().unwrap(), o.text());
    assert_eq!((o.stop, o.exit_code()), (Some(Stop::AllCombinations), 0));
    // numpy: 0.12413671 Ohm with area 0.6 + 0.6 + 0.5, the next one 0.12676235
    assert_eq!(b.values, [3.0, 3.0, 0.0], "{text}");
    close(b.reached[0].value, 0.124_136_71);
    assert_eq!(b.reached[1].value, Some(1.7));
    assert_eq!(b.reached[2].value, Some(3.0));
    // 66 of the 125 keep the area; the start design does not and is run all the same
    assert_eq!((o.searched, o.not_run[1]), (67, 0), "{text}");
    assert!(o.not_run[0] >= 58, "{text}");
    // the start: the deck's own parts, and the first of the list where that has it not
    assert_eq!(o.designs[0].values, [2.0, 0.0, 0.0]);
    close(o.designs[0].reached[0].value, 0.192_547_700_722);
    for want in [
        "X1  p.s2p dc=open  start BIG (deck)",
        "X2  p.s2p dc=open  start CAP C=1u (deck)",
        "X3  CAP C=1u       start CAP C=1u (first of the list)",
        "over the limit of a total",
        "PROVEN: of all combinations",
        "Every other part at every place, one at a time",
    ] {
        assert!(text.contains(want), "{want}\n{text}");
    }
    assert!(!text.contains("not proven"), "{text}");
    let doc = o.json();
    for want in [
        "\"name\":\"X1\",\"value\":\"p.s2p dc=open\",\"start\":\"BIG\"",
        "\"proven\":true",
        "\"name\":\"total.area\"",
    ] {
        assert!(doc.contains(want), "{want}\n{doc}");
    }

    // least cost: numpy counted 0.06 twice (0.1603 and 0.1622 Ohm), then 0.07
    let goal = "[goal]\nz = { max = 0.2 }\n\"total.cost\" = \"minimize\"\n";
    let (_d, s) = put("cost", &format!("{LISTS}{PLACES}{goal}"));
    let o = ok(&s, |_| {});
    let b = o.best().unwrap();
    assert_eq!(o.stop, Some(Stop::AllCombinations));
    assert_eq!(b.reached[1].value, Some(0.06), "{}", o.text());
    assert!(o.not_run[1] > 50 && o.searched < 75, "{}", o.text());
    assert!(o.text().contains("PROVEN"), "{}", o.text());
}

/// Fewer designs than combinations: the genetic search. Its runs are the same for any number of
/// jobs and after a stop, and a design of the journal can be run again.
#[test]
fn the_choice_does_not_depend_on_how_it_is_run() {
    let more = "seed = 4\nruns = 20\n";
    let goal = "[goal]\nz = \"minimize\"\ntotal.area = { max = 2.4 }\n[condition]\nLv = [\"12n\", \
                \"15n\"]\n[tolerance]\nLv = \"5%\"\nRv = \"5%\"\n[optimize]\nmax_designs = 60\n";
    let (d, s) = put("same", &format!("{more}{LISTS}{PLACES}{goal}"));
    let o = ok(&s, |r| r.jobs = 1);
    let (doc, text, all) = (o.json(), o.text(), journal(&s));
    assert!(text.contains("not proven to be the best"), "{text}");
    assert!(all.contains("[\"x1\",2.0]"), "{all}");
    let tol = std::fs::read_to_string(s.with_extension("tol.runs.jsonl")).unwrap();
    // the tolerance check has the parts that were found
    let t = match &o.tolerance {
        Some(Tolerance::Done(t)) => t,
        x => panic!("{x:?}\n{text}"),
    };
    let best = o.best().unwrap();
    let z = t.targets.iter().find(|t| t.target.name == "z").unwrap();
    // the optimizer's value is the worst of the two conditions
    let of = |c: usize| z.cases[c].nominal.unwrap();
    let worst = if of(0) > of(1) { of(0) } else { of(1) };
    assert_eq!((z.cases.len(), Some(worst)), (2, best.reached[0].value));
    for (i, x) in ["x1", "x2", "x3"].iter().enumerate() {
        let set = &t.runs[0].set;
        let v = set.iter().find(|s| s.0 == *x).unwrap().1;
        assert_eq!(v, best.values[i], "{x}");
    }
    let o = ok(&s, |r| {
        r.jobs = 4;
        r.restart = true;
    });
    assert!(o.json() == doc && journal(&s) == all);
    // stopped in the middle of a line
    std::fs::write(s.with_extension("runs.jsonl"), &all[..all.len() / 2]).unwrap();
    let o = ok(&s, |_| {});
    assert!(o.from_journal > 20 && o.json() == doc && journal(&s) == all);
    let now = std::fs::read_to_string(s.with_extension("tol.runs.jsonl")).unwrap();
    assert!(now == tol);
    let run = |args: &[&str]| {
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["opt", "a.toml", "--no-ltspice-lib"])
            .args(args)
            .current_dir(d.path())
            .output_timeout()
            .unwrap();
        let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (out.status.code(), s(&out.stdout), s(&out.stderr))
    };
    // the values are compared with the journal bit for bit
    let k = o.best.unwrap().to_string();
    for args in [["--run", &k], ["--run", "1"], ["--tol-run", "5"]] {
        let (code, out, err) = run(&args);
        assert_eq!(code, Some(0), "{args:?} {out}{err}");
    }
    // another file behind the same name is another study
    std::fs::write(d.path().join("p.s2p"), s2p().replace(" 50\n", " 51\n")).unwrap();
    let e = go(&s, |_| {}).err().expect("another study");
    assert!(e.code == 2 && e.message.contains("p.s2p"), "{e:?}");
}

/// No design meets the limits: the report has no parts, only how close each goal came.
#[test]
fn no_valid_design_is_no_answer() {
    // numpy: the smallest value is 0.11741 Ohm
    let goal = "[goal]\nz = { max = 0.11 }\ntotal.cost = \"minimize\"\n";
    let (_d, s) = put("none", &format!("{LISTS}{PLACES}{goal}"));
    let o = ok(&s, |_| {});
    let text = o.text();
    assert_eq!((o.exit_code(), o.files.len()), (7, 0));
    assert!(text.contains("NO DESIGN MEETS ALL LIMITS"), "{text}");
    assert!(text.contains("PROVEN: no combination"), "{text}");
    assert!(text.contains("0.1174"), "{text}");
    assert!(
        !text.contains("X1 ") && !text.contains("best design"),
        "{text}"
    );
    let doc = o.json();
    assert!(doc.contains("\"best\":null"), "{doc}");
    assert!(doc.contains("\"name\":\"X1\",\"value\":null"), "{doc}");
    let o = ok(&s, |r| {
        r.max_designs = Some(40);
        r.restart = true;
    });
    assert!(o.text().contains("does not prove"), "{}", o.text());
}

/// Everything that is wrong with the lists is said before the first run, with its line.
#[test]
fn wrong_lists_are_refused() {
    let goal = "[goal]\nz = { max = 0.2 }\n";
    let base = format!("{LISTS}{PLACES}{goal}");
    let c4 = DECK.replace("X3 n2 0 OWN", "C3 n2 0 1n");
    let cases: Vec<(&str, String, &str, &[&str])> = vec![
        (
            "pins",
            base.replace("\"open\",", "\"THREE\","),
            "",
            &["X1 = THREE", "nodes"],
        ),
        (
            "sub",
            base.replace("\"open\",", "\"NONE\","),
            "",
            &["no subcircuit NONE"],
        ),
        (
            "file",
            base.replace("p.s2p", "q.s2p"),
            "",
            &["X1 = q.s2p dc=open", "file not found"],
        ),
        (
            "word",
            base.replace("p.s2p dc=open", "p.s2p rser=1"),
            "",
            &["X1 = p.s2p rser=1", "rser=1"],
        ),
        (
            "list",
            base.replace("X2 = { parts = \"c0402\"", "X2 = { parts = \"c0403\""),
            "",
            &["a.toml:12:", "no list \"c0403\""],
        ),
        (
            "one",
            base.replace("[parts]", "[parts]\none = [\"BIG\"]"),
            "",
            &["at least two"],
        ),
        (
            "twice",
            base.replace("\"open\",", "\"big\","),
            "",
            &["big is in the list twice"],
        ),
        (
            "start",
            base.replace(
                "X1 = { parts = \"c0402\"",
                "X1 = { parts = \"c0402\", start = \"BIGG\"",
            ),
            "",
            &["X1 start: not in the list"],
        ),
        (
            "cost",
            format!(
                "{}total.cost = \"minimize\"\n",
                base.replace(", cost = 0.12", "")
            ),
            "",
            &["a.toml:16: [goal] total.cost: BIG in [parts] has no such value"],
        ),
        (
            "reach",
            format!("{base}total.count = {{ min = 4 }}\n"),
            "",
            &["no choice can meet it, the total is 0 to 3"],
        ),
        (
            "two",
            format!("{base}total.area = \"minimize\"\ntotal.cost = \"minimize\"\n"),
            "",
            &["only one goal can be minimized"],
        ),
        (
            "free",
            base.replace("[goal]", "Rv = { min = 1m, max = 5m }\n[goal]")
                .replace("1m, max = 5m", "\"1m\", max = \"5m\""),
            "",
            &["Rv", "give a series"],
        ),
        (
            "method",
            format!("{base}[optimize]\nmethod = \"cma\"\n"),
            "",
            &["leave method out"],
        ),
        (
            "inside",
            format!("{base}[tolerance]\n\"X1.C1\" = \"10%\"\n"),
            "",
            &["[tolerance] X1.C1: the search chooses the part on X1"],
        ),
        (
            "wild",
            format!("{base}[tolerance]\n\"X*.C1\" = \"10%\"\n"),
            "",
            &["the part on X1"],
        ),
        (
            "other",
            format!(
                "{base}[tolerance]\nRv = \"1%\"\n[alternative.X2]\nb = {{ model = \"BIG\" }}\n"
            ),
            "",
            &["[alternative] X2"],
        ),
        (
            "cond",
            format!("{base}[condition]\n\"X1.C1\" = [\"1u\", \"2u\"]\n"),
            "",
            &["the part on X1"],
        ),
        (
            "line",
            base.replace("X3 =", "C3 ="),
            &c4,
            &["XC3 n2 0 PART"],
        ),
        (
            "total",
            format!(
                "{LISTS}[param]\nRv = {{ values = [\"3m\", \"4m\"] }}\n{goal}total.count = {{ max = 1 }}\n"
            ),
            "",
            &["no [param] has parts"],
        ),
    ];
    for (tag, toml, deck, want) in cases {
        let (d, s) = put(tag, &toml);
        if !deck.is_empty() {
            std::fs::write(d.path().join("a.cir"), deck).unwrap();
        }
        let e = go(&s, |_| {}).err().unwrap_or_else(|| panic!("{tag}"));
        assert_eq!(e.code, 2, "{tag}: {e:?}");
        for w in want {
            assert!(e.message.contains(w), "{tag}: {w}\n{}", e.message);
        }
        assert!(
            !s.with_extension("runs.jsonl").exists(),
            "{tag}: nothing ran"
        );
    }
    // two files with another subcircuit of the same name
    let toml = base.replace("{ part = \"BIG\",", "{ part = \"BIG\", file = \"b.lib\",");
    let toml = toml.replace(
        "\"open\",",
        "{ part = \"SMALL\", file = \"c.lib\", area = 1 },",
    );
    let (d, s) = put("files", &toml);
    let lib = |c: &str| format!(".subckt SMALL a b\nC1 a b {c}\n.ends\n");
    std::fs::write(d.path().join("b.lib"), lib("1n")).unwrap();
    std::fs::write(d.path().join("c.lib"), lib("2n")).unwrap();
    let e = go(&s, |_| {}).err().expect("two of one name");
    assert!(e.message.contains("small is in the deck already"), "{e:?}");
}

/// A `.meas` with the name `total` stays a goal like any other, and [parts] do not disturb `tol`.
#[test]
fn a_meas_called_total() {
    let (_d, s) = put(
        "meas",
        "[param]\nRv = { values = [\"3m\", \"4m\"] }\n[goal]\ntotal = \"minimize\"\n",
    );
    let deck = DECK.replace(".meas ac z ", ".meas ac total ");
    std::fs::write(s.with_file_name("a.cir"), deck).unwrap();
    let o = ok(&s, |_| {});
    assert_eq!((o.exit_code(), o.designs.len()), (0, 2));
    assert!(o.text().contains("not proven"), "{}", o.text());
}

/// The report in the guide is what the shipped example prints. Its cost is the least one: numpy
/// counted all combinations.
#[test]
fn the_example_of_the_guide() {
    let docs = fs_spec::manifest_dir!().join("../../docs");
    let d = TempDir::new("optparts_guide");
    for f in ["parts.cir", "parts.lib", "parts.toml"] {
        std::fs::copy(docs.join("examples/opt").join(f), d.path().join(f)).unwrap();
    }
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["opt", "parts.toml", "--no-ltspice-lib", "--jobs", "2"])
        .current_dir(d.path())
        .output_timeout()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    // from the design on: the line above it counts the runs
    let design = |l: &&str| !l.starts_with("best design");
    let got: Vec<&str> = (text.lines().skip_while(design))
        .filter(|l| !l.starts_with("waveforms"))
        .collect();
    let guide = std::fs::read_to_string(docs.join("USER-GUIDE.md")).unwrap();
    let from = guide.find("```\nparts.toml: ").unwrap() + 4;
    let block = guide[from..].lines().take_while(|l| *l != "```");
    let want: Vec<&str> = block.skip_while(design).collect();
    assert!(want.len() > 20, "{want:?}");
    assert_eq!(got, want, "{text}");
    assert!(text.contains("total.cost   0.449 "), "{text}");
}
