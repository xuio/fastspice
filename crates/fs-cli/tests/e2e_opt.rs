//! `fastspice opt` end to end: known answers against the full list of combinations, the
//! same journal for any number of jobs, after a kill and in every tier, the traps of `.meas`
//! names and levels in dB, operating conditions, failures, exit codes and input errors.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

use fs_analysis::opt::{Slopes, Stop};
use fs_cli::engine::Mode;
use fs_cli::job::Opts;
use fs_cli::opt::{Error, Outcome, Request, Tolerance, optimize};
use fs_cli::study_file::StudyFile;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;

fn examples() -> PathBuf {
    fs_spec::manifest_dir!().join("../../docs/examples/opt")
}

/// The study `toml` as `a.toml` next to the deck `cir` as `a.cir`.
fn put(d: &TempDir, cir: &str, toml: &str) -> PathBuf {
    std::fs::write(d.path().join("a.cir"), cir).unwrap();
    let p = d.path().join("a.toml");
    std::fs::write(&p, format!("deck = \"a.cir\"\n{toml}")).unwrap();
    p
}

/// A copy of an example.
fn example(d: &TempDir, name: &str) -> PathBuf {
    for e in ["cir", "toml"] {
        let f = format!("{name}.{e}");
        std::fs::copy(examples().join(&f), d.path().join(&f)).unwrap();
    }
    d.path().join(format!("{name}.toml"))
}

fn request(study: &Path) -> Result<Request, Error> {
    let file = StudyFile::read(study).map_err(|e| Error {
        code: e.exit_code(),
        message: e.to_string(),
    })?;
    Ok(Request {
        file,
        path: Some(study.to_path_buf()),
        opts: Opts::default(),
        jobs: 2,
        mem: None,
        max_designs: None,
        restart: false,
        hosts: None,
    })
}

fn go(study: &Path, f: impl FnOnce(&mut Request)) -> Result<Outcome, Error> {
    let mut r = request(study)?;
    f(&mut r);
    optimize(&r, &AtomicBool::new(false), &mut |_| {})
}

fn ok(study: &Path, f: impl FnOnce(&mut Request)) -> Outcome {
    go(study, f).unwrap_or_else(|e| panic!("{e:?}"))
}

fn journal(study: &Path) -> String {
    std::fs::read_to_string(study.with_extension("runs.jsonl")).unwrap()
}

/// Runs only, without the header (its options differ on purpose).
fn runs(study: &Path) -> String {
    journal(study).split_once('\n').unwrap().1.to_string()
}

fn cli(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("opt")
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn divider_finds_one_of_the_four_good_pairs() {
    let d = TempDir::new("fs-e2e-opt-div");
    let s = example(&d, "divider");
    let o = ok(&s, |_| {});
    assert_eq!(o.stop, Some(Stop::LimitsMet), "{}", o.text());
    assert_eq!(o.exit_code(), 0);
    let b = o.best().unwrap();
    let (ra, rb) = (b.values[0], b.values[1]);
    let v = 5.0 * rb / (ra + rb);
    assert!((1.2375..=1.2425).contains(&v), "{ra} {rb}");
    assert!(5.0 / (ra + rb) <= 50e-6 && ra * rb / (ra + rb) <= 30e3);
    // the truth: every pair
    let t = ok(&s, |r| {
        r.max_designs = Some(5329);
        r.restart = true;
    });
    let good = t.designs.iter().filter(|d| d.score.class == 0).count();
    assert!(t.searched < 5329, "limits only: stops early too");
    assert!(good >= 1);
}

/// The journal and the waveforms of the best design are no files that the deck reads;
/// refused before the first run.
#[test]
fn outputs_are_no_inputs_of_the_deck() {
    let d = TempDir::new("fs-e2e-opt-clash");
    let s = example(&d, "divider");
    let deck = d.path().join("divider.cir");
    let text = std::fs::read_to_string(&deck).unwrap();
    for out in ["divider.best.raw", "divider.runs.jsonl"] {
        std::fs::write(
            &deck,
            text.replace(".end", &format!(".include {out}\n.end")),
        )
        .unwrap();
        let inc = d.path().join(out);
        std::fs::write(&inc, "* parts\nRextra vx 0 1k\n").unwrap();
        let (c, _, err) = cli(&[s.to_str().unwrap(), "--restart"]);
        assert_eq!(c, 2, "{err}");
        assert!(err.contains("is a file the deck"), "{err}");
        assert_eq!(std::fs::read(&inc).unwrap(), b"* parts\nRextra vx 0 1k\n");
        std::fs::remove_file(&inc).unwrap();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 2, "{err}");
    }
}

#[test]
fn buck_filter_against_the_full_list() {
    let d = TempDir::new("fs-e2e-opt-buck");
    let s = example(&d, "buck_filter");
    let o = ok(&s, |r| r.jobs = 4);
    let t = ok(&s, |r| {
        r.jobs = 4;
        r.max_designs = Some(3150);
        r.path = None;
    });
    assert_eq!(t.stop, Some(Stop::AllCombinations));
    assert_eq!((t.searched, t.runs), (3150, 6300), "two loads each");
    let (a, b) = (o.best().unwrap(), t.best().unwrap());
    assert_eq!((a.score.class, b.score.class), (0, 0));
    println!("search {} truth {}", o.text(), t.text());
    assert!(
        a.score.key <= 1.05 * b.score.key,
        "{} {}",
        o.text(),
        t.text()
    );
    assert!(a.score.key >= b.score.key);
    // the worst value is that of the condition named
    assert!(a.at.iter().any(|x| x.starts_with("Rl=")), "{:?}", a.at);
}

#[test]
fn same_journal_for_any_jobs_after_a_kill_and_in_every_tier() {
    let d = TempDir::new("fs-e2e-opt-same");
    let s = example(&d, "lowpass");
    let one = ok(&s, |r| r.jobs = 1);
    let all = journal(&s);
    let text = one.text();
    for jobs in [4, 8] {
        let o = ok(&s, |r| {
            r.jobs = jobs;
            r.restart = true;
        });
        assert_eq!(o.from_journal, 0);
        assert!(journal(&s) == all, "{jobs} jobs");
        assert_eq!(o.text(), text);
    }
    // killed in the middle of a line, then the same command again
    std::fs::write(s.with_extension("runs.jsonl"), &all[..all.len() / 2]).unwrap();
    let o = ok(&s, |_| {});
    assert!(o.from_journal > 50 && o.from_journal < o.runs);
    assert!(journal(&s) == all);
    assert_eq!(o.text(), text);
    // finished: nothing runs again
    let o = ok(&s, |_| {});
    assert_eq!(o.from_journal, o.runs);
    assert_eq!(o.text(), text);
}

/// Limits only: steps along slopes, at two operating conditions and two `.step` points. The same
/// journal for any number of jobs and after a kill; `method = "simplex"` needs many more runs.
#[test]
fn limits_only_goes_along_slopes() {
    let cir = "* RC low-pass behind a loaded divider\n.param Rx=1k Ry=1k Cx=1n Rl=100k\n\
        V1 in 0 AC 1\nR1 in a {Rx}\nR2 a 0 {Ry}\nC1 a 0 {Cx}\nR3 a 0 {Rl}\n\
        .step param g list 1 1.02\n.ac list 100 {10k*g} 100k\n\
        .meas ac low find db(v(a)) at 100\n.meas ac mid find db(v(a)) at 10k*g\n\
        .meas ac high find db(v(a)) at 100k\n.end\n";
    let toml = "[param]\nRx = { min = 100, max = \"100k\" }\nRy = { min = 100, max = \"100k\" }\n\
        Cx = { min = \"10p\", max = \"100n\" }\n[condition]\nRl = [\"100k\", \"200k\"]\n\
        [goal]\nlow = { min = -6.3, max = -6.1 }\nmid = { min = -9.5, max = -9.1 }\n\
        high = { min = -26.3, max = -25.9 }\n";
    let d = TempDir::new("fs-e2e-opt-slopes");
    let s = put(&d, cir, toml);
    let one = ok(&s, |r| r.jobs = 1);
    let (all, text) = (journal(&s), one.text());
    assert_eq!(
        (one.stop, one.slopes),
        (Some(Stop::LimitsMet), Slopes::All),
        "{text}"
    );
    assert_eq!(
        text.lines().nth(1),
        Some("searched along slopes; method = \"simplex\" never uses slopes")
    );
    assert!(one.searched <= 25, "{text}");
    ok(&s, |r| (r.jobs, r.restart) = (4, true));
    assert!(journal(&s) == all, "4 jobs");
    std::fs::write(s.with_extension("runs.jsonl"), &all[..all.len() / 2]).unwrap();
    let o = ok(&s, |_| {});
    assert!(o.from_journal > 5 && o.from_journal < o.runs && journal(&s) == all);
    assert_eq!(o.text(), text);
    let j: serde_json::Value = serde_json::from_str(&o.json()).unwrap();
    assert_eq!(j["designs_along_slopes"], j["designs"]);

    let s = put(
        &d,
        cir,
        &format!("[optimize]\nmethod = \"simplex\"\n{toml}"),
    );
    let old = ok(&s, |r| r.restart = true);
    assert_eq!((old.stop, old.slopes), (Some(Stop::LimitsMet), Slopes::No));
    assert!(
        old.searched > 2 * one.searched,
        "{} {}",
        old.searched,
        one.searched
    );
    assert!(!old.text().contains("searched along"));
    let j: serde_json::Value = serde_json::from_str(&old.json()).unwrap();
    assert_eq!(j["designs_along_slopes"], 0);
}

/// Colpitts oscillator, many designs do not start: no frequency.
const COLPITTS: &str = "* colpitts
.model QN NPN(Is=6.7f Bf=200 Vaf=74 Ikf=67m Cje=4.5p Cjc=3.6p Tf=300p Rb=10 Re=0.2)
.param Lx=2.2u Ca=220p Cb=560p Rx=1.5k
Vcc vcc 0 PWL(0 0 50n 9)
R1 vcc b 47k
R2 b 0 22k
C3 b 0 10n IC=0
Q1 c b e QN
Re e 0 {Rx}
L1 vcc c {Lx} Rser={6.28*Lx*10meg/60}
C1 c e {Ca}
C2 e 0 {Cb}
Rl c vcc 20k
.ic V(b)=2.8
.tran 0 5u 0 10n
.meas tran t1 when V(c)=9 rise=1 td=3u
.meas tran t2 when V(c)=9 rise=11 td=3u
.meas tran f param {10/(t2-t1)}
.meas tran pp pp V(c) from 4u to 5u
.meas tran icc avg -I(Vcc) from 4u to 5u
.end
";

#[test]
fn every_tier_gives_the_same_runs() {
    let toml = "[optimize]\nmax_designs = 40\n[param]\n\
        Lx = { min = \"0.1u\", max = \"100u\", start = \"2.2u\", series = \"E12\" }\n\
        Ca = { min = \"10p\", max = \"10n\", start = \"220p\", series = \"E12\" }\n\
        Cb = { min = \"10p\", max = \"10n\", start = \"560p\", series = \"E12\" }\n\
        Rx = { min = 100, max = \"10k\", start = \"1.5k\", series = \"E24\" }\n\
        [goal]\nf = { min = 9.7e6, max = 10.3e6 }\npp = { min = 2 }\nicc = \"minimize\"\n";
    let d = TempDir::new("fs-e2e-opt-tier");
    let s = put(&d, COLPITTS, toml);
    let mut seen: Option<String> = None;
    for mode in [Mode::Run, Mode::Ref, Mode::Check] {
        let o = ok(&s, |r| {
            r.opts.mode = mode;
            r.jobs = 4;
            r.restart = true;
        });
        assert!(o.designs.iter().any(|d| d.score.class == 2), "some fail");
        assert!(o.best().unwrap().score.class < 2, "{}", o.text());
        let now = runs(&s);
        assert!(*seen.get_or_insert_with(|| now.clone()) == now, "{mode:?}");
    }
}

/// `{...}` around the expression, a parameter named like a constant, and levels in dB.
#[test]
fn traps_of_meas() {
    // With braces a .step deck takes the value of its last point; every run here is a
    // circuit of its own and must see its own value
    let deck = "* t\n.param Rx=1k\nV1 a 0 1\nR1 a b {Rx}\nR2 b 0 1k\n.op\n.tran 1u\n\
        .meas tran x param {Rx*2}\n.meas tran y param Rx*2\n.meas tran v find V(b) at 1u\n.end\n";
    let toml = "[param]\nRx = { values = [500, 1000, 2000, 4000], start = 1000 }\n\
        [goal]\nv = { max = 0.6 }\nx = \"minimize\"\n";
    let d = TempDir::new("fs-e2e-opt-traps");
    let s = put(&d, deck, toml);
    let o = ok(&s, |_| {});
    assert_eq!(o.designs.len(), 4);
    for x in &o.designs {
        assert_eq!(x.reached[1].value, Some(2.0 * x.values[0]));
    }
    assert_eq!(o.best().unwrap().values, [1000.0]);
    for l in runs(&s).lines() {
        let e = fs_cli::study_journal::Entry::from_line(l).unwrap();
        let v = &e.points[0].values;
        assert_eq!(v[0].1, v[1].1, "with and without braces");
    }

    // the constant q wins inside .meas: loud
    let deck = "* t\n.param q=1k\nV1 a 0 1\nR1 a b {q}\nR2 b 0 1k\n.tran 1u\n\
        .meas tran x param q*2\n.meas tran v find V(b) at 1u\n.end\n";
    let toml = "[param]\nq = { values = [500, 1000, 2000] }\n[goal]\nv = \"minimize\"\n";
    let d = TempDir::new("fs-e2e-opt-const");
    let o = ok(&put(&d, deck, toml), |_| {});
    let t = o.text();
    assert!(
        t.contains("WARNING: inside .meas x the name q is a built-in"),
        "{t}"
    );
    let d = TempDir::new("fs-e2e-opt-noconst");
    let o = ok(
        &put(&d, &deck.replace("param q*2", "param 2"), toml),
        |_| {},
    );
    assert!(!o.text().contains("built-in"));

    // the same level written in many ways (also inside if()) is the same number
    let deck = "* t\n.param Cx=1n\nV1 a 0 AC 1\nR1 a b 1k\nC1 b 0 {Cx}\n.ac lin 3 100k 300k\n\
        .meas ac plain find V(b) at 200k\n.meas ac level find db(V(b)) at 200k\n\
        .meas ac half find db(V(b))/1 at 200k\n.meas ac m find mag(V(b)) at 200k\n\
        .meas ac choice find if(1,db(V(b)),db(V(a))) at 200k\n\
        .meas ac calc param 20*log10(m)\n.meas ac again param level\n.end\n";
    let toml = "[param]\nCx = { values = [\"0.5n\", \"1n\", \"2n\"], start = \"1n\" }\n[goal]\n\
        plain = { max = -3 }\nlevel = { max = -3 }\nhalf = { max = -3 }\ncalc = { max = -3 }\n\
        again = { max = -3 }\nchoice = { max = -3 }\n";
    let d = TempDir::new("fs-e2e-opt-db");
    let o = ok(&put(&d, deck, toml), |_| {});
    let w = 2.0 * std::f64::consts::PI * 200e3 * 1e3;
    for x in &o.designs {
        let wc = w * x.values[0];
        let db = -10.0 * fs_libm::log10(1.0 + wc * wc);
        for (g, r) in o.input.goals.goals().iter().zip(&x.reached) {
            let v = r.value.unwrap();
            assert!((v - db).abs() < 1e-5, "{}: {v}, should be {db}", g.name);
        }
    }
}

/// A goal on the dB of a negative voltage: V(b) = -1 V * 1k / (Rx + 1k).
#[test]
fn a_level_of_a_negative_voltage() {
    let deck = "* t\n.param Rx=1k\nV1 a 0 -1\nR1 a b {Rx}\nR2 b 0 1k\n.tran 1u\n\
        .meas tran hi find max(db(V(b)),-30) at 0.5u\n.end\n";
    let toml = "[param]\nRx = { values = [\"1k\", \"9k\", \"99k\"], start = \"1k\" }\n[goal]\n\
        hi = { max = -25 }\n";
    let d = TempDir::new("fs-e2e-opt-negdb");
    let o = ok(&put(&d, deck, toml), |_| {});
    assert!(!o.designs.is_empty());
    for x in &o.designs {
        let db = 20.0 * fs_libm::log10(1e3 / (x.values[0] + 1e3));
        let want = if db < -30.0 { -30.0 } else { db };
        let v = x.reached[0].value.unwrap();
        assert!((v - want).abs() < 1e-5, "{v}, should be {want}");
    }
}

#[test]
fn failures_are_told_apart() {
    let deck = |meas: &str| {
        format!(
            "* t\n.param Rx=1k\nV1 a 0 1\nR1 a b {{Rx}}\nR2 b 0 1k\n.tran 1u\n{meas}\n\
             .meas tran v find V(b) at 1u\n.end\n"
        )
    };
    let toml = |goal: &str| {
        format!("[param]\nRx = {{ min = 100, max = \"10k\", start = \"1k\" }}\n[goal]\n{goal}\n")
    };
    // one goal never has a value
    let d = TempDir::new("fs-e2e-opt-never");
    let s = put(
        &d,
        &deck(".meas tran never when V(b)=7"),
        &toml("v = \"minimize\"\nnever = { max = 1 }"),
    );
    let o = ok(&s, |_| {});
    assert_eq!((o.stop, o.exit_code()), (Some(Stop::NoResult), 1));
    let t = o.text();
    assert!(
        t.contains("NO RESULT") && t.contains(".meas never: the condition is never met"),
        "{t}"
    );
    assert!(o.files.is_empty());
    // limits that contradict each other
    let d = TempDir::new("fs-e2e-opt-contra");
    let s = put(
        &d,
        &deck(".meas tran w find V(b) at 0.5u"),
        &toml("v = { min = 0.6 }\nw = { max = 0.5 }"),
    );
    let o = ok(&s, |r| r.max_designs = Some(60));
    assert_eq!((o.stop, o.exit_code()), (Some(Stop::MaxDesigns), 7));
    assert!(
        o.text().contains("LIMITS NOT MET: closest design"),
        "{}",
        o.text()
    );
    // the search splits the violation between both
    let v = o.best().unwrap().reached[0].value.unwrap();
    assert!((0.54..0.57).contains(&v), "{v}");
    // every run ends at max_steps
    let d = TempDir::new("fs-e2e-opt-steps");
    let s = put(
        &d,
        &deck(""),
        &format!("max_steps = 3\n{}", toml("v = \"minimize\"")),
    );
    let o = ok(&s, |_| {});
    assert_eq!(o.exit_code(), 1);
    assert!(o.failures[0].0.contains('3'), "{:?}", o.failures);
    // a parameter that nothing uses
    let d = TempDir::new("fs-e2e-opt-unused");
    let s = put(
        &d,
        &deck(".param Ry=5"),
        &format!("{}[condition]\ntemp = [0, 50]\n", toml("v = { max = 0.4 }"))
            .replace("[goal]", "Ry = { min = 1, max = 9, start = 5 }\n[goal]"),
    );
    let o = ok(&s, |_| {});
    assert_eq!(o.exit_code(), 0);
    let t = o.text();
    assert!(t.contains("Ry: one step up or down changes no goal"), "{t}");
    assert_eq!(o.runs, 2 * o.designs.len());
}

#[test]
fn cancelled_study_keeps_its_journal() {
    let d = TempDir::new("fs-e2e-opt-cancel");
    let s = example(&d, "lowpass");
    let r = request(&s).unwrap();
    let cancel = AtomicBool::new(false);
    let mut n = 0;
    let o = optimize(&r, &cancel, &mut |_| {
        n += 1;
        cancel.store(n == 5, std::sync::atomic::Ordering::Relaxed);
    })
    .unwrap();
    assert_eq!((o.stop, o.exit_code()), (None, 130));
    assert!(o.best().is_some() && o.files.is_empty());
    assert!(o.text().contains("stopped by Ctrl-C"), "{}", o.text());
    let before = runs(&s).lines().count();
    let o = ok(&s, |_| {});
    assert_eq!(o.from_journal, before);
    assert_eq!(o.exit_code(), 0);
}

#[test]
fn command_line_report_replay_and_codes() {
    let d = TempDir::new("fs-e2e-opt-cli");
    let s = example(&d, "divider");
    let p = s.to_str().unwrap();
    let (code, out, err) = cli(&[p, "--jobs", "2", "--no-ltspice-lib"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(
        out.starts_with("divider.toml: ALL LIMITS MET after "),
        "{out}"
    );
    assert!(
        out.ends_with("Best design found, not proven to be the best possible.\n"),
        "{out}"
    );
    assert!(out.contains("seed 1") && !out.contains("optim"), "{out}");
    assert!(d.path().join("divider.best.raw").is_file());
    assert!(d.path().join("divider.best.log").is_file());
    let (code, js, _) = cli(&[p, "--json", "--no-ltspice-lib"]);
    assert_eq!(code, 0);
    let j: serde_json::Value = serde_json::from_str(&js).unwrap();
    assert_eq!(j["format"], "fastspice-opt-1");
    assert_eq!(j["result"], "met");
    assert_eq!(j["goals"][0]["name"], "vout");
    assert_eq!(j["params"][0]["name"], "Ra");
    let best = j["best"].as_u64().unwrap().to_string();
    let (code, out, err) = cli(&[p, "--run", &best, "--no-ltspice-lib"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(d.path().join(format!("divider.run{best}.raw")).is_file());
    let (code, _, err) = cli(&[p, "--run", "99999", "--no-ltspice-lib"]);
    assert_eq!(code, 2, "{err}");
    // another seed is another study
    let (code, _, err) = cli(&[p, "--seed", "2", "--no-ltspice-lib"]);
    assert!(
        code == 2 && err.contains("seed was 1 and is 2 now"),
        "{err}"
    );
    let (code, out, _) = cli(&[p, "--seed", "2", "--restart", "--no-ltspice-lib"]);
    assert!(code == 0 && out.contains("seed 2"), "{out}");
    // usage
    assert_eq!(cli(&[]).0, 2);
    assert_eq!(cli(&["a.cir"]).0, 2);
    assert_eq!(cli(&["nowhere.toml"]).0, 4);
    assert_eq!(cli(&["--jbs", "2"]).0, 2);
    assert_eq!(cli(&["--help"]).0, 0);
}

#[test]
fn input_errors_come_before_the_first_run() {
    let deck = "* t\n.param Rx=1k\nV1 a 0 1\nR1 a b {Rx}\nR2 b 0 1k\nR3 b 0 {Rx*2}\n.tran 1u\n\
        .meas tran vout find V(b) at 1u\n.end\n";
    let goal = "[goal]\nvout = \"minimize\"\n";
    let par = "[param]\nRx = { min = 100, max = \"10k\" }\n";
    let p = |s: &str| format!("[param]\n{s}\n{goal}");
    for (toml, part) in [
        (goal.to_string(), "[param] is missing"),
        (par.to_string(), "no goal"),
        (p("Ry = { min = 1, max = 2 }"), "a.toml:3: [param] Ry"),
        (p("\"R*\" = { min = 1, max = 2 }"), "name one value"),
        (p("Rx = { min = 1 }"), "need { min = ..., max = ... }"),
        (p("Rx = 5"), "need { min = ..., max = ... }"),
        (p("Rx = { min = 2, max = 1 }"), "larger than max"),
        (
            p("Rx = { min = 1, max = 2, start = 5 }"),
            "outside the range",
        ),
        (
            p("Rx = { min = 1, max = 2, serie = \"E24\" }"),
            "did you mean series",
        ),
        (
            p("Rx = { min = 1, max = 2, series = \"E25\" }"),
            "need one of E3",
        ),
        (
            p("Rx = { min = 1.21, max = 1.29, series = \"E24\" }"),
            "no allowed value",
        ),
        (
            p("Rx = { min = 1, max = 9, integer = true, log = true }"),
            "only one of",
        ),
        (p("Rx = { min = 1, max = 9, integer = 1 }"), "true or false"),
        (
            p("Rx = { values = [1, 2], min = 1 }"),
            "values stands alone",
        ),
        (p("Rx = { values = 3 }"), "list of numbers"),
        (
            p("Rx = { min = 1, max = 2 }\nRX = { min = 1, max = 2 }"),
            "given twice",
        ),
        (
            format!("{par}[goal]\nvuot = \"minimize\"\n"),
            "did you mean vout?",
        ),
        (format!("{par}[goal]\nvout = {{ max = 0 }}\n"), "add scale"),
        (
            format!("{par}{goal}[condition]\nRx = [1, 2]\n"),
            "the same value",
        ),
        (
            format!("{par}{goal}[condition]\nR2 = {{ min = 1, max = 2 }}\n"),
            "needs a list",
        ),
        (
            format!("[optimize]\nmethod = \"best\"\n{par}{goal}"),
            "need \"auto\"",
        ),
        (
            format!("[optimize]\nmax_runs = 5\n{par}{goal}"),
            "unknown key max_runs",
        ),
        (
            format!("[optimize]\nmax_designs = 0\n{par}{goal}"),
            "from 1 on",
        ),
    ] {
        let d = TempDir::new("fs-e2e-opt-input");
        let s = put(&d, deck, &toml);
        let e = go(&s, |_| {}).err().unwrap_or_else(|| panic!("{toml}"));
        assert_eq!(e.code, 2, "{toml}: {}", e.message);
        assert!(e.message.contains(part), "{toml}: {}", e.message);
        assert!(!s.with_extension("runs.jsonl").exists(), "nothing ran");
    }
    let d = TempDir::new("fs-e2e-opt-nodeck");
    let s = put(&d, deck, &format!("{par}{goal}"));
    std::fs::remove_file(d.path().join("a.cir")).unwrap();
    assert_eq!(go(&s, |_| {}).err().unwrap().code, 4);
}

/// Without `start` the search begins at the deck's own value where that is one number inside
/// the range; the report says for every parameter where its start came from.
#[test]
fn the_deck_gives_the_start() {
    use fs_cli::opt::input::Start;
    let d = TempDir::new("fs-e2e-opt-start");
    let cir = "* start\n.param pa=4.95k pb=3.3k pc={pa/pb*1k} pd=1 pe={ps*1k} pf={2*1k} pg={pv*10}\n\
               .param ph=2.4 pi1={pf+0*pc} pv=5 pl=3 ps=1\n.step param ps list 1 2 3\n\
               V1 in 0 5\nR1 in out 2.2k\nR2 out 0 {pa+pb+pc+pd+pe+pf+pg+ph+pi1+pl}\n\
               .op\n.meas op vo find v(out)\n.end\n";
    let r = "min = 100, max = \"100k\"";
    let toml = format!(
        "[param]\npa = {{ {r}, series = \"E24\" }}\npb = {{ {r}, start = \"1k\" }}\n\
         pc = {{ {r} }}\npd = {{ {r} }}\npe = {{ {r} }}\npf = {{ {r} }}\npg = {{ min = 1, max = 99 }}\n\
         ph = {{ min = 1, max = 9, integer = true }}\npi1 = {{ {r} }}\npl = {{ values = [1, 2, 4] }}\n\
         R1 = {{ {r} }}\n[condition]\npv = [4, 6]\n[goal]\nvo = {{ max = 100 }}\n"
    );
    let s = put(&d, cir, &toml);
    let o = ok(&s, |_| {});
    let middle = |w: &str| Start::Middle(w.to_string());
    let want = [
        (5.1e3, Start::Deck, "pa: on the grid"),
        (1e3, Start::Study, "pb: an explicit start wins"),
        (
            3162.2777,
            middle("its value in the deck depends on pa"),
            "pc",
        ),
        (
            3162.2777,
            middle("the deck's value 1 is outside the range"),
            "pd",
        ),
        (
            3162.2777,
            middle("its value in the deck changes with .step"),
            "pe",
        ),
        (2e3, Start::Deck, "pf: a constant expression is a number"),
        (
            9.9498744,
            middle("its value in the deck depends on pv"),
            "pg: a condition",
        ),
        (2.0, Start::Deck, "ph: integer"),
        (
            3162.2777,
            middle("its value in the deck depends on pf"),
            "pi1",
        ),
        (2.0, Start::Deck, "pl: list, 3 is as far from 2 as from 4"),
        (2.2e3, Start::Deck, "R1: the value of a part"),
    ];
    for (i, (v, from, what)) in want.iter().enumerate() {
        assert_eq!(
            (o.designs[0].values[i], &o.input.starts[i]),
            (*v, from),
            "{what}"
        );
    }
    let (t, j) = (o.text(), o.json());
    for part in [
        "start 5.1k (deck)",
        "start 1k (study file)",
        "start 3.1622777k (middle of the range)",
        "pa: the deck's value is not one of the allowed values, the search starts at 5.1k",
        "pd (the deck's value 1 is outside the range), pe (its value in the deck changes with",
    ] {
        assert!(t.contains(part), "{part}\n{t}");
    }
    assert_eq!(
        t.matches("the middle of the range for").count(),
        1,
        "one notice\n{t}"
    );
    for part in [
        "\"start\":5100.0,\"start_from\":\"deck\"",
        "\"start_from\":\"study\"",
        "\"start_from\":\"middle\"",
    ] {
        assert!(j.contains(part), "{part}\n{j}");
    }

    // replay: the same deck goes on, another value in the deck is another study
    let again = ok(&s, |_| {});
    assert_eq!((again.from_journal, again.text()), (o.runs, o.text()));
    let before = journal(&s);
    let changed = cir.replace("pa=4.95k", "pa=9.1k");
    std::fs::write(d.path().join("a.cir"), &changed).unwrap();
    let e = go(&s, |_| {}).err().expect("another deck");
    assert!(e.code == 2 && e.message.contains("--restart"), "{e:?}");
    assert_eq!(journal(&s), before, "the journal is left alone");
    let o = ok(&s, |r| r.restart = true);
    assert_eq!(o.designs[0].values[0], 9.1e3);
}

/// Random values of a deck: `mc()`, `gauss()` and `flat()` draw while the deck is read, so every
/// design would get the same draws: refused before anything runs (exit 2, or 3 where the front end
/// declines the place already). `rand()`, `random()` and `white()` are functions of their
/// argument, so a run and its repetition are the same.
#[test]
fn random_values_in_the_deck() {
    let deck = |v: &str, more: &str| {
        format!(
            "* random\n.param Rx=1k\nV1 in 0 1\nR1 in out {{Rx}}\nR2 out 0 {v}\nC1 out 0 1n\n{more}\n\
             .tran 0 100u 0 0.2u\n.meas tran vo avg v(out)\n.meas tran vp max v(out)\n.end\n"
        )
    };
    let toml = "[param]\nRx = { min = 100, max = \"10k\", series = \"E12\" }\n[goal]\n\
                vo = { min = 0.2, max = 0.8 }\nvp = \"minimize\"\n";
    let sub = "X1 out 0 s\n.subckt s a b\nR1 a b {flat(1k)+5k}\n.ends";
    for (v, more) in [
        ("{mc(1k,0.1)}", ""),
        ("{ry}", ".param ry={1k+gauss(50)}"),
        ("{ry}", ".param ry={1k+flat(50)}"),
        ("{f(1k)}", ".func f(x) {mc(x,0.05)}"),
        ("1k", sub),
        ("1k", ".step param q 1 3 1\n.param q=1 z={mc(q,0.1)}"),
    ] {
        for jobs in [1, 4] {
            let d = TempDir::new("fs-e2e-opt-mc");
            let s = put(&d, &deck(v, more), toml);
            let e = go(&s, |r| r.jobs = jobs).err().expect(more);
            assert!(matches!(e.code, 2 | 3), "{e:?}");
            assert!(e.message.contains("mc()"), "{e:?}");
            assert_eq!(
                std::fs::read_dir(d.path()).unwrap().count(),
                2,
                "nothing written"
            );
        }
    }
    for f in ["rand", "random", "white"] {
        let more = format!("B1 out 0 I=1m*{f}(time*1e5)");
        let d = TempDir::new("fs-e2e-opt-rand");
        let s = put(&d, &deck("1k", &more), toml);
        let one = ok(&s, |r| r.jobs = 1);
        let first = journal(&s);
        let four = ok(&s, |r| {
            r.jobs = 4;
            r.restart = true;
        });
        assert_eq!(first, journal(&s), "{f}");
        assert_eq!(one.text(), four.text(), "{f}");
        assert!(
            one.runs > 10 && !one.files.is_empty(),
            "{f}: {}",
            one.text()
        );
        // the goal really sees the random source: no two designs alike
        let v = |i: usize| one.designs[i].reached[1].value;
        assert!(v(0).is_some() && v(0) != v(1), "{f}");
    }
}

/// Files a deck reads besides its includes: another S-parameter file is another study; a deck
/// with Verilog-A sources, whose changes cannot be noticed, is never replayed.
#[test]
fn a_changed_data_file_is_not_replayed() {
    let d = TempDir::new("fs-e2e-opt-files");
    let pad = |g: f64| {
        let row = |f| format!("{f} 0 0 {g} 0 {g} 0 0 0\n");
        format!("# MHZ S MA R 50\n{}", (1..=5).map(row).collect::<String>())
    };
    let toml = "[param]\nRx = { values = [25, 50, 100], start = 50 }\n[goal]\n\
                vo = { min = 0.01, part = \"mag\" }\n";
    let deck = "* pad\n.param Rx=50\nV1 s 0 AC 1\nRs s a {Rx}\n.snp A pad.s2p dc=thru\nX1 a b A\n\
                Rl b 0 50\n.ac lin 1 2Meg 2Meg\n.meas ac vo find v(b) at 2Meg\n.end\n";
    std::fs::write(d.path().join("pad.s2p"), pad(0.5)).unwrap();
    let s = put(&d, deck, toml);
    let o = ok(&s, |_| {});
    let v = o.best().unwrap().reached[0].value.unwrap();
    assert!((v - 0.25).abs() < 1e-6, "{v}");
    assert_eq!(ok(&s, |_| {}).from_journal, o.runs);
    std::fs::write(d.path().join("pad.s2p"), pad(0.25)).unwrap();
    let e = go(&s, |_| {}).err().expect("another file");
    assert!(e.code == 2 && e.message.contains("pad.s2p"), "{e:?}");

    let d = TempDir::new("fs-e2e-opt-hdl");
    let va = "`include \"disciplines.vams\"\nmodule rva(a, b);\n inout a, b;\n electrical a, b;\n \
              parameter real r = 1k from (0:inf);\n analog I(a, b) <+ V(a, b) / r;\nendmodule\n";
    std::fs::write(d.path().join("rva.va"), va).unwrap();
    let deck = "va\n.hdl \"rva.va\"\n.param Rx=50\n.model r2k rva r=2k\nV1 1 0 3\nR1 1 2 {Rx}\n\
                N1 2 0 r2k\n.op\n.meas op vo max v(2)\n.end\n";
    let s = put(&d, deck, toml);
    let o = ok(&s, |_| {});
    assert!(o.best().unwrap().score.class == 0, "{}", o.text());
    let e = go(&s, |_| {}).err().expect("no replay");
    assert!(e.code == 2 && e.message.contains("--restart"), "{e:?}");
    assert_eq!(ok(&s, |r| r.restart = true).text(), o.text());
    // the same for its tolerance check: never replayed, starts over with the search
    let s = put(
        &d,
        deck,
        &format!("runs = 10\n{toml}[tolerance]\nR1 = \"1%\"\n"),
    );
    let o = ok(&s, |r| r.restart = true);
    let again = ok(&s, |r| r.restart = true);
    assert_eq!((checked(&again).taken, again.text()), (0, o.text()));
}

fn checked(o: &Outcome) -> &fs_cli::tol::run::Report {
    match &o.tolerance {
        Some(Tolerance::Done(r)) => r,
        x => panic!("{x:?}\n{}", o.text()),
    }
}

fn check_journal(study: &Path) -> String {
    std::fs::read_to_string(study.with_extension("tol.runs.jsonl")).unwrap()
}

/// The search meets its limits and the tolerance check misses them: which of the two, and the
/// part that contributes most. The check changes nothing in the search.
#[test]
fn tolerance_check_of_the_best_design() {
    let d = TempDir::new("fs-e2e-opt-tol");
    let s = example(&d, "adjust");
    let o = ok(&s, |_| {});
    let (b, t, text) = (o.best().unwrap(), checked(&o), o.text());
    assert_eq!((b.score.class, t.met, o.exit_code()), (0, Some(false), 7));
    let first = text.lines().next().unwrap();
    assert!(
        first.starts_with("adjust.toml: ALL LIMITS MET, TOLERANCE CHECK MISSED after "),
        "{text}"
    );
    let c = t.culprit().unwrap();
    assert_eq!((c.goal.as_str(), c.part.as_str()), ("vout", "ib"));
    // by hand: vout = Vref (1 + Ra/Rb) + Ib Ra; uniform parts, so the squares of the slopes count
    let (ra, rb) = (b.values[0], b.values[1]);
    let ib = 0.5e-6 * ra;
    let vref = 0.0125 * (1.0 + ra / rb);
    let r = 0.0125 * ra / rb;
    let share = ib * ib / (ib * ib + vref * vref + 2.0 * r * r + 2.0 * 1e-8 * r * ra);
    assert!((c.share.unwrap() - share).abs() < 0.03, "{c:?} {share}");
    assert!(
        text.contains("; ib contributes most to its spread ("),
        "{text}"
    );
    // the nominal circuit of the check is the best design, bit for bit
    let e = &t.runs[0];
    assert_eq!(e.kind, "nominal");
    let vout = t.targets.iter().find(|t| t.target.name == "vout").unwrap();
    assert_eq!(vout.cases[0].nominal, b.reached[0].value);
    let of = |n: &str| {
        e.set
            .iter()
            .find(|x| x.0.eq_ignore_ascii_case(n))
            .unwrap()
            .1
    };
    assert_eq!((of("ra"), of("rb")), (ra, rb));

    // without the tables: the same search
    let all = runs(&s);
    let (toml, _) = std::fs::read_to_string(&s)
        .unwrap()
        .split_once("[tolerance]")
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .unwrap();
    let alone = d.path().join("alone.toml");
    std::fs::write(&alone, toml).unwrap();
    let a = ok(&alone, |_| {});
    assert!(a.tolerance.is_none() && !alone.with_extension("tol.runs.jsonl").exists());
    assert_eq!((a.best, a.exit_code()), (o.best, 0));
    assert!(runs(&alone) == all);
    assert!(a.json().contains("\"tolerance\":null"));

    // a smaller Ra: both met
    let toml = std::fs::read_to_string(&s).unwrap();
    let toml = toml.replacen("max = \"470k\"", "max = \"47k\"", 1);
    std::fs::write(&s, toml).unwrap();
    let e = go(&s, |_| {}).err().expect("another study");
    assert!(e.code == 2 && e.message.contains("--restart"), "{e:?}");
    let o = ok(&s, |r| r.restart = true);
    assert_eq!((checked(&o).met, o.exit_code()), (Some(true), 0));
    let t = o.text();
    assert!(!t.contains("MISSED") && t.contains(": passed\n"), "{t}");
}

/// The journal of the check: any number of jobs, a kill, a replay, another design, a foreign file.
#[test]
fn tolerance_check_goes_on_and_starts_over() {
    let d = TempDir::new("fs-e2e-opt-tolj");
    let s = example(&d, "adjust");
    let toml = std::fs::read_to_string(&s).unwrap();
    let toml = toml.replacen("deck =", "runs = 100\ndeck =", 1);
    std::fs::write(&s, &toml).unwrap();
    let o = ok(&s, |r| r.jobs = 1);
    let (doc, all) = (o.json(), check_journal(&s));
    let o = ok(&s, |r| {
        r.jobs = 4;
        r.restart = true;
    });
    assert_eq!(checked(&o).taken, 0);
    assert!(o.json() == doc && check_journal(&s) == all);
    let p = s.with_extension("tol.runs.jsonl");
    std::fs::write(&p, &all[..all.len() / 2]).unwrap();
    let o = ok(&s, |_| {});
    let n = checked(&o).runs.len();
    assert!((20..n).contains(&checked(&o).taken));
    assert!(o.json() == doc && check_journal(&s) == all);
    assert_eq!(checked(&ok(&s, |_| {})).taken, n, "all from the journal");

    // runs of another design are of no use: they start over without a question
    let (head, rest) = all.split_once('\n').unwrap();
    let value = o.best().unwrap().values[0];
    let other = head.replacen(&format!("Ra={value}"), "Ra=1234", 1);
    assert_ne!(head, other, "{head}");
    std::fs::write(&p, format!("{other}\n{rest}")).unwrap();
    let o = ok(&s, |_| {});
    assert_eq!(checked(&o).taken, 0);
    assert!(o.json() == doc && check_journal(&s) == all);

    // Ctrl-C during the check, then the same command
    std::fs::remove_file(&p).unwrap();
    let cancel = AtomicBool::new(false);
    let o = optimize(&request(&s).unwrap(), &cancel, &mut |m| {
        if m.contains("tolerance check") {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    })
    .unwrap();
    assert_eq!((o.stop, o.exit_code()), (None, 130));
    assert!(o.best().is_some(), "the design is reported");
    assert!(
        o.text()
            .contains("Tolerance check not run: stopped by Ctrl-C"),
        "{}",
        o.text()
    );
    assert_eq!(ok(&s, |_| {}).json(), doc);

    // a file of somebody else is an error before the search, and stays
    let own = journal(&s);
    for foreign in ["my notes\n", &own] {
        std::fs::remove_file(s.with_extension("runs.jsonl")).ok();
        std::fs::write(&p, foreign).unwrap();
        for restart in [false, true] {
            let e = go(&s, |r| r.restart = restart).err().expect("foreign");
            assert_eq!(e.code, 2, "{e:?}");
            assert!(e.message.contains("adjust.tol.runs.jsonl"), "{e:?}");
            assert_eq!(check_journal(&s), foreign);
            assert!(!s.with_extension("runs.jsonl").exists(), "nothing ran");
        }
    }
}

/// Values from a series, a whole number and a free one as nominal values of the check; `series=`
/// of a tolerance goes from the value found, not from that of the deck.
#[test]
fn tolerance_check_takes_every_kind_of_value() {
    let d = TempDir::new("fs-e2e-opt-tolv");
    let cir = "* t\n.param Rx=1k N=1 Ry=10k\nV1 a 0 1\nR1 a b {Rx}\nR2 b 0 {Ry}\nR3 b 0 {30k/N}\n\
               .op\n.meas op v max V(b)\n.end\n";
    let toml = "runs = 20\n[param]\nRx = { min = \"1k\", max = \"100k\", series = \"E12\" }\n\
                N = { min = 1, max = 5, integer = true }\nRy = { min = \"5k\", max = \"20k\" }\n\
                [goal]\nv = { min = 0.30, max = 0.31 }\n[tolerance]\n\
                R1 = { tol = \"1%\", series = \"E3\" }\nR2 = { tol = \"1%\", series = \"E96\" }\n\
                R3 = \"1%\"\n";
    let s = put(&d, cir, toml);
    let o = ok(&s, |_| {});
    let (v, t) = (&o.best().unwrap().values, checked(&o));
    assert!(v[0] > 1e3 && v[1] == v[1].trunc(), "{v:?}");
    // every value the runs of the budget give a part, from small to large
    let given = |n: &str| {
        let of = |e: &fs_cli::study_journal::Entry| {
            (e.set.iter().find(|x| x.0.eq_ignore_ascii_case(n))).map(|x| x.1)
        };
        let mut v: Vec<f64> = t
            .runs
            .iter()
            .filter(|e| e.kind == "budget")
            .filter_map(of)
            .collect();
        v.sort_by(f64::total_cmp);
        (v[0], v[v.len() - 1])
    };
    let near = |s: &str, x: f64| {
        let s = fs_analysis::opt::space::Series::parse(s).unwrap();
        fs_analysis::tol::dist::nearest(&s.decade(), x)
    };
    for (n, want) in [
        ("r1", near("E3", v[0])),
        ("r2", near("E96", v[2])),
        ("r3", 30e3 / v[1]),
    ] {
        let (lo, hi) = given(n);
        assert!((lo / want - 0.99).abs() < 1e-9, "{n}: {lo} {want} {v:?}");
        assert!((hi / want - 1.01).abs() < 1e-9, "{n}: {hi} {want} {v:?}");
    }
}

/// Wrong tables stop before the search; without a design that meets the limits there is no check.
#[test]
fn tolerance_tables_are_read_first() {
    let base = std::fs::read_to_string(examples().join("adjust.toml")).unwrap();
    for (from, to, part) in [
        ("Vref = \"1%\"", "Vfer = \"1%\"", "Vfer"),
        ("Vref = \"1%\"", "Vref = \"1 %%\"", "Vref"),
        ("min = 0.99", "min = 1", "[yield] min"),
        ("[yield]", "[worst]", "worst"),
        (
            "[tolerance]",
            "[group.g]\nparts = [\"Ra\", \"Rz\"]\ntol = \"1%\"\nratio = \"0.1%\"\n[tolerance]",
            "Rz",
        ),
    ] {
        let d = TempDir::new("fs-e2e-opt-toli");
        let s = example(&d, "adjust");
        assert!(base.contains(from));
        std::fs::write(&s, base.replacen(from, to, 1)).unwrap();
        let e = go(&s, |_| {}).err().expect(to);
        assert!(e.code == 2 && e.message.contains(part), "{to}: {e:?}");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 2, "{to}");
    }
    // neither journal replaces a file the deck reads
    for name in ["adjust.runs.jsonl", "adjust.tol.runs.jsonl"] {
        let d = TempDir::new("fs-e2e-opt-tolf");
        let s = example(&d, "adjust");
        let (cir, part) = (d.path().join("adjust.cir"), "Rl out 0 330\n");
        let deck = std::fs::read_to_string(&cir).unwrap();
        std::fs::write(&cir, deck.replace(part, &format!(".inc {name}\n"))).unwrap();
        std::fs::write(d.path().join(name), part).unwrap();
        for restart in [false, true] {
            let e = go(&s, |r| r.restart = restart).err().expect(name);
            assert!(e.code == 2 && e.message.contains(name), "{e:?}");
            assert_eq!(std::fs::read_to_string(d.path().join(name)).unwrap(), part);
            assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 3, "{name}");
        }
    }
    // the search misses: exit 7 for that, and no check
    let d = TempDir::new("fs-e2e-opt-tolm");
    let s = example(&d, "adjust");
    std::fs::write(&s, base.replace("min = 3.135, max = 3.465", "max = 1")).unwrap();
    let o = ok(&s, |r| r.max_designs = Some(60));
    assert_eq!(o.exit_code(), 7);
    let t = o.text();
    assert!(
        t.contains("LIMITS NOT MET") && !t.contains("CHECK MISSED"),
        "{t}"
    );
    assert!(
        t.contains("Tolerance check not run: the best design already misses a limit"),
        "{t}"
    );
    assert!(!s.with_extension("tol.runs.jsonl").exists());
    // [yield] alone does nothing: said
    let d = TempDir::new("fs-e2e-opt-toly");
    let s = example(&d, "divider");
    let toml = std::fs::read_to_string(&s).unwrap();
    std::fs::write(&s, format!("{toml}\n[yield]\nmin = 0.9\n")).unwrap();
    let o = ok(&s, |_| {});
    assert!(
        o.tolerance.is_none() && o.text().contains("[yield]"),
        "{}",
        o.text()
    );
}

/// The waveforms of `--run` and `--tol-run` are no files that the deck reads.
#[test]
fn repeated_runs_overwrite_no_input() {
    let d = TempDir::new("fs-e2e-opt-again");
    let s = example(&d, "adjust");
    let deck = d.path().join("adjust.cir");
    let text = std::fs::read_to_string(&deck).unwrap();
    let parts = ["adjust.run1.raw", "adjust.tol.run9.raw"];
    let mut cards = String::new();
    for (k, f) in parts.iter().enumerate() {
        std::fs::write(d.path().join(f), format!("* parts\nRx{k} vx 0 1k\n")).unwrap();
        cards += &format!(".include {f}\n");
    }
    std::fs::write(&deck, text.replace(".end", &format!("{cards}.end"))).unwrap();
    let p = s.to_str().unwrap();
    let (code, js, err) = cli(&[p, "--no-ltspice-lib"]);
    assert_eq!(code, 7, "{js}{err}");
    for (k, a) in [["--run", "1"], ["--tol-run", "9"]].iter().enumerate() {
        let (code, _, err) = cli(&[p, "--no-ltspice-lib", a[0], a[1]]);
        assert_eq!(code, 2, "{a:?}: {err}");
        assert!(err.contains("is a file the deck"), "{a:?}: {err}");
        let now = std::fs::read_to_string(d.path().join(parts[k])).unwrap();
        assert_eq!(now, format!("* parts\nRx{k} vx 0 1k\n"));
    }
}

#[test]
fn tolerance_check_on_the_command_line() {
    let d = TempDir::new("fs-e2e-opt-tolc");
    let s = example(&d, "adjust");
    let p = s.to_str().unwrap();
    let (code, js, err) = cli(&[p, "--json", "--no-ltspice-lib"]);
    assert_eq!(code, 7, "{js}{err}");
    let j: serde_json::Value = serde_json::from_str(&js).unwrap();
    assert_eq!(j["result"], "met");
    let t = &j["tolerance"];
    assert_eq!(
        (&t["status"], &t["goal"], &t["part"]),
        (&"missed".into(), &"vout".into(), &"ib".into())
    );
    assert!(t["share"].as_f64().unwrap() > 0.5);
    assert_eq!(t["report"]["format"], "fastspice-tol-1");
    let (code, out, err) = cli(&[p, "--tol-run", "9", "--no-ltspice-lib"]);
    assert_eq!(code, 0, "{out}{err}");
    for e in ["raw", "log"] {
        assert!(d.path().join(format!("adjust.tol.run9.{e}")).is_file());
    }
    for bad in [
        &["--tol-run", "999999"][..],
        &["--tol-run", "x"],
        &["--tol-run", "1", "--run", "1"],
    ] {
        let a = [&[p, "--no-ltspice-lib"], bad].concat();
        assert_eq!(cli(&a).0, 2, "{bad:?}");
    }
}
