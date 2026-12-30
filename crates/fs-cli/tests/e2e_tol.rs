//! The tolerance study `fastspice tol` end to end (fs-cli `tol`): circuits with known
//! budget, yield and worst case; the journal is the same for every number of jobs, engine mode
//! and restart; every run is a deck with the values typed in.
#![allow(clippy::disallowed_methods)] // f64::min / max of numbers known to be finite

use std::path::{Path, PathBuf};
use std::process::Command;

use fs_spec::OutputTimeout as _;
use serde_json::Value as Json;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-tol-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn put(&self, name: &str, text: &str) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, text).unwrap();
        p
    }
    fn get(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap()
    }
    /// `fastspice tol a.toml ARGS`: exit code, stdout, stderr.
    fn tol(&self, args: &str) -> (i32, String, String) {
        self.run(&format!("tol a.toml --no-ltspice-lib {args}"))
    }
    fn run(&self, args: &str) -> (i32, String, String) {
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(args.split_whitespace())
            .current_dir(&self.0)
            .output_timeout()
            .unwrap();
        let s = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (o.status.code().unwrap_or(-1), s(o.stdout), s(o.stderr))
    }
    fn json(&self, args: &str) -> (i32, Json) {
        let (code, out, err) = self.tol(&format!("--json --restart {args}"));
        let j = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
        (code, j)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn close(v: &Json, want: f64, tol: f64) {
    let x = v.as_f64().unwrap_or(f64::NAN);
    assert!((x - want).abs() <= tol, "{x}, expected {want}");
}

const DIVIDER: &str = "* divider
V1 in 0 5
R1 in out 10k
R2 out 0 10k
.tran 1u
.meas tran vout find V(out) at 0.5u
.end
";

const DIVIDER_STUDY: &str = "deck = \"a.cir\"
[tolerance]
V1 = \"2%\"
\"R*\" = \"1%\"
[goal]
vout = { min = 2.4, max = 2.6 }
";

const LINE: &str = "* lossy line
V1 s 0 PULSE(0 1 0.1n 50p 50p 1n)
R1 s a 50
W1 a c 0 b d 0 N=2 L=0.1 RLGCMODEL=m
.model m W MODELTYPE=RLGC N=2 Lo=0.35u 0.07u 0.35u Co=120p -9p 120p Ro=5 0.5 5 Go=0 0 0
+ Rs=1.1m 0.1m 1.1m Gd=9p -1p 9p
R2 b 0 50
R3 c 0 50
R4 d 0 50
.tran 3n
.meas tran vout max V(b)
.end
";

/// The first run gives its fit of the line to all worker processes, without a cache too; the result is the one of a
/// single worker.
#[test]
fn run_workers_fit_nothing_again() {
    let d = Dir::new("line");
    d.put("a.cir", LINE);
    let study =
        "deck = \"a.cir\"\n[tolerance]\n\"R*\" = \"5%\"\n[goal]\nvout = { min = 0.3, max = 0.6 }\n";
    d.put("a.toml", study);
    let run = |jobs: &str| {
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args([
                "tol",
                "a.toml",
                "--no-ltspice-lib",
                "--restart",
                "--json",
                "--jobs",
                jobs,
            ])
            .env("FASTSPICE_MODEL_CACHE", "off")
            .env("FASTSPICE_PHASES", "1")
            .current_dir(&d.0)
            .output_timeout()
            .unwrap();
        let s = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (s(o.stdout), s(o.stderr))
    };
    let (many, told) = run("3");
    let mut fits = std::collections::BTreeMap::new();
    for l in told.lines() {
        if let Some((_, l)) = l.split_once("phases run worker ") {
            let (id, n) = l.split_once(": fits ").unwrap();
            fits.insert(id.to_string(), n.parse::<u32>().unwrap());
        }
    }
    assert!(fits.len() > 1, "{told}");
    assert_eq!(fits.values().sum::<u32>(), 1, "{fits:?}");
    let goals = |s: &str| serde_json::from_str::<Json>(s).unwrap()["goals"].clone();
    assert!(!goals(&many).is_null(), "{many}");
    assert_eq!(goals(&many), goals(&run("1").0));
}

#[test]
fn divider_budget_yield_and_worst_case() {
    let d = Dir::new("divider");
    d.put("a.cir", DIVIDER);
    d.put("a.toml", DIVIDER_STUDY);
    let (code, j) = d.json("--jobs 2");
    assert_eq!(code, 0, "{j}");
    assert_eq!(j["met"], true);
    let c = &j["goals"][0]["cases"][0];
    close(&c["nominal"], 2.5, 1e-9);
    let q = &c["budget"]["quantities"];
    for (i, (name, share, up)) in [
        ("v1", 0.889, 0.05),
        ("r1", 0.0556, 2.5 * (2.0 / 2.01 - 1.0)),
        ("r2", 0.0556, 2.5 * (2.02 / 2.01 - 1.0)),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(q[i]["name"], name);
        close(&q[i]["share"], share, 0.015);
        close(&q[i]["at_upper"], up, 1e-6);
    }
    close(&c["budget"]["explained"], 1.0, 1e-3);
    assert_eq!(j["yield"]["good"], 1000);
    close(&j["yield"]["lower"], 0.996318, 1e-6);
    // the corners: 5.1 V with R2/(R1+R2) at its largest, 4.9 V at its smallest
    let w = &j["goals"][0]["worst"];
    assert_eq!(
        (&w[0]["side"], &w[1]["side"]),
        (&"smallest".into(), &"largest".into())
    );
    close(&w[0]["value"], 4.9 * 0.99 / 2.0, 1e-6);
    close(&w[1]["value"], 5.1 * 1.01 / 2.0, 1e-6);
    // nominal 1 + budget 6 + noise 4 + boards 1000 + all 27 levels but the 7 known ones
    assert_eq!(j["runs"], 1031);

    // tighter limits: the text names the boards, the exit code says it
    d.put(
        "a.toml",
        &DIVIDER_STUDY.replace("2.4, max = 2.6", "2.46, max = 2.54"),
    );
    let (code, out, _) = d.tol("--restart --jobs 2 --runs 200");
    assert_eq!(code, 7, "{out}");
    for want in [
        "a.toml: YIELD ",
        "LIMITS MISSED",
        "v1 +-2 %",
        "outside a limit",
        "worst found, largest: 2.5755",
        "limit 2.54: MISSED",
    ] {
        assert!(out.contains(want), "{want}\n{out}");
    }
}

/// Band-pass, Q = 10: the parts act together, and the corner of the budget is not the worst case.
#[test]
fn band_pass_says_what_it_cannot_explain() {
    let d = Dir::new("bandpass");
    let c = 1e-8;
    let r3 = 20.0 / (2.0 * std::f64::consts::PI * 1000.0 * c);
    let (r1, r2) = (r3 / 2.0, r3 / 2.0 / 199.0);
    d.put(
        "a.cir",
        &format!(
            "* band-pass\nV1 in 0 AC 1\nR1 in a {r1:.12e}\nR2 a 0 {r2:.12e}\nR3 out m {r3:.12e}\n\
             C1 a out 10n\nC2 a m 10n\nE1 out 0 0 m 1e9\n.ac lin 1 1k 1k\n\
             .meas ac gain max mag(V(out))\n.meas ac g find V(out) at 1k\n\
             .meas ac gdb find db(V(out)) at 1k\n.end\n"
        ),
    );
    d.put(
        "a.toml",
        "deck = \"a.cir\"\n[tolerance]\n\"R*\" = \"1%\"\n\"C*\" = \"5%\"\n\
         [goal]\ng = { min = -3 }\ngdb = { min = -3 }\n",
    );
    let (code, j) = d.json("--jobs 2 --freeze 2");
    assert_eq!(code, 7);
    let g = &j["goals"][0];
    close(&g["cases"][0]["nominal"], 0.0, 1e-3);
    close(&g["cases"][0]["budget"]["explained"], 0.29, 0.12);
    close(&g["worst"][0]["corner"], -0.83, 0.01);
    close(&g["worst"][0]["value"], -4.16, 0.01);
    // the dB may be taken in the deck (another formula: not the same last bit)
    let gdb = &j["goals"][1]["worst"][0];
    close(
        &gdb["value"],
        g["worst"][0]["value"].as_f64().unwrap(),
        1e-12,
    );
    assert_eq!(gdb["run"], g["worst"][0]["run"]);
    let n = j["notices"].to_string();
    assert!(n.contains("the parts act together"), "{n}");
    // freezing finds the two capacitors
    let f = &j["freeze"]["quantities"];
    let mut names = [&f[0]["name"], &f[1]["name"]].map(|n| n.as_str().unwrap());
    names.sort_unstable();
    assert_eq!(names, ["c1", "c2"]);
    close(&g["cases"][0]["frozen"][0], 0.73, 0.12);
    let (_, out, _) = d.tol("--jobs 2 --freeze 2");
    assert!(out.contains("both to one side"), "{out}");
}

/// A deck where much is going on: subcircuit, model, temperature, a failing measurement.
const MIXED: &str = "* mixed
.param Vs=5
V1 in 0 PULSE(0 {Vs} 0 1u 1u 1 2)
R1 in b 10k
R2 b 0 10k
C1 b 0 100p Rser=10
D1 b k dm
R3 k 0 1k tc=1m
X1 b y rc
.model dm D(IS=1e-14 N=1.05)
.subckt rc a b
R1 a b 1k
C1 b 0 1n
.ends
.inc \"load.inc\"
.tran 0 5u
.meas tran vmax max V(y)
.meas tran t1 when V(y)=0.7
.end
";

const MIXED_STUDY: &str = "deck = \"a.cir\"
runs = 40
seed = 5
[tolerance]
\"R*\" = \"5%\"
\"dm(IS)\" = \"50%\"
\"x1.C1\" = { plus = \"80%\", minus = \"20%\", dist = \"normal\" }
Vs = \"100m\"
[group.pair]
parts = [\"R1\", \"R2\"]
tol = \"2%\"
ratio = \"0.2%\"
[condition]
temp = [0, 70]
[goal]
vmax = { min = 0.72 }
t1 = { max = \"12u\" }
";

fn mixed(d: &Dir) {
    d.put("a.cir", MIXED);
    d.put("a.toml", MIXED_STUDY);
    d.put("load.inc", "Rload y 0 1Meg\n");
}

#[test]
fn the_journal_does_not_depend_on_jobs_modes_and_restarts() {
    let d = Dir::new("same");
    mixed(&d);
    let (code, text, err) = d.tol("--starts 1");
    assert_eq!(code, 7, "{text}{err}");
    let want = d.get("a.runs.jsonl");
    for args in ["--jobs 4", "--mode ref", "--mode check --jobs 3"] {
        let (code, t, err) = d.tol(&format!("--starts 1 --restart {args}"));
        assert_eq!((code, &t), (7, &text), "{args}: {err}");
        assert!(d.get("a.runs.jsonl") == want, "{args}: another journal");
    }
    // killed in the middle of a line, in the boards and in the search
    let lines = want.lines().count();
    for part in [0.03, 0.3, 0.97] {
        let cut = (want.len() as f64 * part) as usize;
        d.put("a.runs.jsonl", &want[..cut]);
        let (code, t, err) = d.tol("--starts 1 --jobs 2");
        assert_eq!(code, 7, "{err}");
        assert!(t.contains("of them from the journal"), "{t}");
        assert!(d.get("a.runs.jsonl") == want, "cut {part}: another journal");
    }
    // finished: nothing runs again
    let (_, t, _) = d.tol("--starts 1");
    assert!(
        t.contains(&format!("{} runs, {} of them", lines - 1, lines - 1)),
        "{t}"
    );

    let (_, j) = d.json("--starts 1 --jobs 2");
    assert!(
        j["notices"].to_string().contains("t1: "),
        "{}",
        j["notices"]
    );
    // the yield counts boards that are good at both temperatures
    let y = &j["yield"];
    let (good, per) = (y["good"].as_u64().unwrap(), &y["per_condition"]);
    let (a, b) = (per[0].as_u64().unwrap(), per[1].as_u64().unwrap());
    assert!(good <= a.min(b) && a != b && good > 0, "{y}");
    assert!(y["bad"]["limit"].as_u64().unwrap() > 0, "{y}");
    assert!(y["bad"]["missing"].as_u64().unwrap() > 0, "{y}");

    // an include has changed
    d.put("load.inc", "Rload y 0 2Meg\n");
    let (code, _, err) = d.tol("--starts 1");
    assert_eq!(code, 2);
    assert!(err.contains("load.inc has changed"), "{err}");
}

/// The data of a `.raw` behind its header.
fn data(p: &Path) -> Vec<u8> {
    let b = std::fs::read(p).unwrap();
    let key: Vec<u8> = "Binary:\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let at = (b.windows(key.len()).position(|w| w == key)).expect("Binary:");
    b[at + key.len()..].to_vec()
}

/// Runs of the journal against decks with their values typed in.
#[test]
fn a_run_is_the_deck_with_its_values_typed_in() {
    let d = Dir::new("typed");
    mixed(&d);
    d.tol("--starts 1");
    let runs: Vec<Json> = (d.get("a.runs.jsonl").lines().skip(1))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    for kind in ["budget", "mc", "worst"] {
        let r = runs.iter().rfind(|r| r["kind"] == kind).unwrap();
        let mut deck = MIXED.to_string();
        let mut temp = String::new();
        for s in r["set"].as_array().unwrap() {
            let (n, v) = (s[0].as_str().unwrap(), s[1].as_f64().unwrap());
            let (from, to) = match n {
                "rload" => continue,
                "vs" => ("Vs=5".into(), format!("Vs={v:e}")),
                "r1" => ("R1 in b 10k".into(), format!("R1 in b {v:e}")),
                "r2" => ("R2 b 0 10k".into(), format!("R2 b 0 {v:e}")),
                "r3" => ("R3 k 0 1k".into(), format!("R3 k 0 {v:e}")),
                "x1.c1" => ("C1 b 0 1n".into(), format!("C1 b 0 {v:e}")),
                "dm(is)" => ("IS=1e-14".into(), format!("IS={v:e}")),
                "temp" => {
                    temp = format!(".temp {v:e}\n");
                    continue;
                }
                n => (format!("no {n}"), String::new()),
            };
            assert!(deck.contains(&from), "{from}");
            deck = deck.replace(&from, &to);
        }
        // the load is in an include
        let load = r["set"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s[0] == "rload");
        if let Some(v) = load {
            let line = format!("Rload y 0 {:e}\n", v[1].as_f64().unwrap());
            deck = deck.replace(".inc \"load.inc\"\n", &line);
        }
        assert!(!temp.is_empty());
        d.put("b.cir", &deck.replace(".tran", &format!("{temp}.tran")));
        let (code, _, err) = d.run("b.cir --no-ltspice-lib");
        assert_eq!(code, 0, "{err}");
        let k = r["run"].as_u64().unwrap();
        let (code, out, err) = d.tol(&format!("--run {k}"));
        assert_eq!(code, 0, "{out}{err}");
        let raw = d.0.join(format!("a.run{k}.raw"));
        assert!(data(&raw) == data(&d.0.join("b.raw")), "{kind} run {k}");
        assert!(d.get(&format!("a.run{k}.log")).contains("vmax"));
    }
    let (code, out, _) = d.tol("--print 0");
    assert!(
        code == 0 && out.starts_with("run 0 (nominal, condition 0)"),
        "{out}"
    );
    assert_eq!(d.tol("--print 100000").0, 2);
}

/// The yield against an area. Two resistors with even spreads of 5 % fill a square, and
/// `out = V1 r2/(r1 + r2) >= 2.475 V` cuts a triangle off it: the bad boards are those with
/// `r1 > m r2`, `m = V1/2.475 - 1`. In parts of the nominal value the legs of that triangle are
/// `1.05/m - 0.95` and `1.05 - 0.95 m`, and the square has the area 0.1 x 0.1. With a second supply
/// voltage as condition the triangles lie inside each other: the lower voltage alone decides.
#[test]
fn the_yield_is_an_area() {
    let d = Dir::new("area");
    d.put("a.cir", DIVIDER);
    d.put(
        "a.toml",
        "deck = \"a.cir\"\nruns = 4000\n[tolerance]\n\"R*\" = \"5%\"\n[condition]\nV1 = [5, 5.05]\n\
         [goal]\nvout = { min = 2.475 }\n",
    );
    let (_, j) = d.json("--only mc --jobs 2");
    let good = |v1: f64| {
        let m = v1 / 2.475 - 1.0;
        1.0 - (1.05 / m - 0.95) * (1.05 - 0.95 * m) / (2.0 * 0.1 * 0.1)
    };
    let (low, high) = (good(5.0), good(5.05)); // 0.680 and 0.818
    assert!(
        (low - 0.68).abs() < 1e-3 && (high - 0.818).abs() < 1e-3,
        "{low} {high}"
    );
    // three standard deviations of 4000 boards
    let near = |v: &Json, want: f64| {
        close(
            v,
            4000.0 * want,
            3.0 * (4000.0 * want * (1.0 - want)).sqrt(),
        )
    };
    let y = &j["yield"];
    near(&y["good"], low);
    near(&y["per_condition"][0], low);
    near(&y["per_condition"][1], high);
    assert_eq!(y["good"], y["per_condition"][0]);
    let end = |k: &str| y[k].as_f64().unwrap();
    assert!(end("lower") < low && low < end("upper"), "{y}");
}

#[test]
fn required_yield() {
    let d = Dir::new("yield");
    d.put("a.cir", DIVIDER);
    for (need, runs, code, text) in [
        ("\"90%\"", 36, 0, "required 90 %: MET"),
        ("0.9", 35, 7, "NOT DECIDED"),
        ("0.9", 35, 7, "it takes 36"),
    ] {
        d.put("a.toml", &format!("{DIVIDER_STUDY}[yield]\nmin = {need}\n"));
        let (got, out, err) = d.tol(&format!("--restart --only mc --runs {runs} --jobs 2"));
        assert_eq!(got, code, "{out}{err}");
        assert!(out.contains(text), "{out}");
    }
    // not simulated, so not judged
    let (code, out, _) = d.tol("--restart --only budget");
    assert_eq!(code, 0);
    assert!(out.contains("explained: unknown"), "{out}");
}

/// A supply range: where does the circuit stop working?
#[test]
fn a_range_is_searched_but_not_drawn() {
    let d = Dir::new("range");
    d.put("a.cir", DIVIDER);
    d.put(
        "a.toml",
        "deck = \"a.cir\"\nruns = 20\n[tolerance]\n\"R*\" = { tol = \"1%\", series = \"E96\" }\n\
         [condition]\nV1 = { min = 4.5, max = 6 }\n[goal]\nvout = { max = 2.9 }\n",
    );
    let (code, j) = d.json("");
    assert_eq!(code, 7);
    assert_eq!(j["yield"]["good"], 20);
    close(&j["goals"][0]["worst"][0]["value"], 6.0 * 1.01 / 2.0, 1e-6);
    // more than 5.8 V alone is enough: 2.9 V behind two equal resistors
    let k = j["nearest_fail"].as_u64().unwrap();
    let (_, out, _) = d.tol(&format!("--print {k}"));
    assert!(!out.contains("r1"), "{out}");
    let v1: f64 = out
        .split_once("v1 = ")
        .unwrap()
        .1
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(v1 > 5.8 && v1 < 5.8 + 2.0 / 1024.0, "{out}");
}

#[test]
fn problems_and_exit_codes() {
    let d = Dir::new("errors");
    d.put(
        "a.cir",
        &DIVIDER.replace(".end\n", ".param Vos=0\nV9 x 0 {Vos}\nR9 x 0 1k\n.end\n"),
    );
    let study = |body: &str| format!("deck = \"a.cir\"\n{body}\n");
    for (body, code, want) in [
        ("[tolerance]", 2, &["nothing varies"][..]),
        (
            "[tolerance]\nR7 = \"1%\"",
            2,
            &["R7: no part and no .param"],
        ),
        (
            "[tolerance]\nR1 = \"1%\"\n[goal]\nvo = { max = 1 }",
            2,
            &["vo: no .meas"],
        ),
        (
            "[tolerance]\nR1 = \"x\"\nR2 = { tol = \"1%\", plus = 1 }\nV1 = { plus = \"1%\", minus = 1 }",
            2,
            &["a.toml:3: ", "a.toml:4: ", "a.toml:5: "],
        ),
        (
            "[tolerance]\nR1 = \"100%\"",
            2,
            &["reaches 0 or turns the sign"],
        ),
        ("[tolerance]\nVos = \"1%\"", 2, &["the value is 0"]),
        ("[tolerance]\nR1 = \"0\"", 2, &["every tolerance is 0"]),
        (
            "[group.a]\nparts = [\"R1\"]\ntol = \"1%\"\nratio = \"0.1%\"",
            2,
            &["a group needs two parts"],
        ),
        (
            "[tolerance]\nR1 = \"1%\"\n[group.a]\nparts = [\"R1\", \"R2\"]\ntol = \"1%\"\nratio = \"0.1%\"",
            2,
            &["equally well"],
        ),
        (
            "[tolerance]\nR1 = \"1%\"\n[condition]\nV1 = { min = 6, max = 7 }",
            2,
            &["outside the range"],
        ),
        (
            "[tolerance]\nR1 = \"1%\"\n[yield]\nmin = 0.9",
            2,
            &["needs a [goal]"],
        ),
        (
            "max_steps = 2\n[tolerance]\nR1 = \"1%\"",
            1,
            &["gives no result", "max_steps"],
        ),
    ] {
        d.put("a.toml", &study(body));
        let (got, out, err) = d.tol("--runs 5");
        assert_eq!(got, code, "{body}\n{out}{err}");
        for w in want {
            assert!(err.contains(w), "{body}\n{w}\n{err}");
        }
        if code == 2 {
            assert!(!d.0.join("a.runs.jsonl").exists(), "{body}");
        }
    }
    std::fs::remove_file(d.0.join("a.runs.jsonl")).ok();
    // somebody else's file of that name
    d.put("a.toml", &study("[tolerance]\nR1 = \"1%\""));
    d.put("a.runs.jsonl", "my notes\n");
    let (code, _, err) = d.tol("--restart");
    assert!(code == 2 && err.contains("no run journal"), "{err}");
    assert_eq!(d.get("a.runs.jsonl"), "my notes\n");
    assert_eq!(d.run("tol b.toml").0, 4);
    assert_eq!(d.tol("--hosts x").0, 2);
}

/// Other parts on the same boards: a diode from a model file, a resistor of another value.
/// Neither the journal nor the waveforms of a repeated run replace a file the deck or
/// another part reads.
#[test]
fn no_output_is_a_file_the_deck_reads() {
    let d = Dir::new("clash");
    let part = "R2 out 0 10k\n";
    let deck = |inc: &str| DIVIDER.replace(part, &format!(".inc \"{inc}\"\n"));
    let refused = |args: &str, file: &str, text: &str| {
        let (code, out, err) = d.tol(args);
        assert_eq!(code, 2, "{args}: {out}{err}");
        assert!(err.contains("is a file the deck"), "{args}: {err}");
        assert_eq!(d.get(file), text, "{args}");
    };
    d.put("a.toml", DIVIDER_STUDY);
    d.put("a.cir", &deck("a.runs.jsonl"));
    d.put("a.runs.jsonl", part);
    refused("--only budget", "a.runs.jsonl", part);
    refused("--only budget --restart", "a.runs.jsonl", part);
    std::fs::remove_file(d.0.join("a.runs.jsonl")).unwrap();

    d.put("a.cir", &deck("a.run1.raw"));
    d.put("a.run1.raw", part);
    d.tol("--only budget");
    refused("--run 1", "a.run1.raw", part);
    assert_eq!(d.tol("--run 0").0, 0);

    // the library of another part
    let lib = ".model low D(IS=1e-9)\n";
    d.put("a.run1.log", lib);
    d.put(
        "a.cir",
        &DIVIDER.replace(".tran", "D1 out 0 dm\n.model dm D(IS=1e-14)\n.tran"),
    );
    d.put(
        "a.toml",
        &format!(
            "{DIVIDER_STUDY}[alternative.D1]\nlow = {{ model = \"low\", file = \"a.run1.log\" }}\n"
        ),
    );
    d.tol("--restart --starts 1 --runs 20");
    let runs = d.get("a.runs.jsonl");
    let k = (runs.lines().skip(1))
        .map(|l| serde_json::from_str::<Json>(l).unwrap())
        .find(|r| r["alternative"] == "D1=low")
        .unwrap()["run"]
        .as_u64()
        .unwrap();
    let log = format!("a.run{k}.log");
    std::fs::rename(d.0.join("a.run1.log"), d.0.join(&log)).unwrap();
    let toml = d.get("a.toml").replace("a.run1.log", &log);
    d.put("a.toml", &toml);
    d.tol("--restart --starts 1 --runs 20");
    refused(&format!("--starts 1 --runs 20 --run {k}"), &log, lib);
}

#[test]
fn alternatives_run_on_the_same_boards() {
    let d = Dir::new("alt");
    let deck = "* clamp\nV1 in 0 5\nR1 in out 10k\nR2 out 0 10k\nD1 out k dm\nR3 k 0 100k\n\
                .model dm D(IS=1e-14)\n.tran 1u\n.meas tran vout find V(out) at 0.5u\n.end\n";
    let lib = ".model low D(IS=1e-9)\n.subckt box a b\nR1 a b 1k\n.ends\n";
    let study = "deck = \"a.cir\"\nruns = 60\n[tolerance]\n\"R*\" = \"1%\"\n\"D1(IS)\" = \"50%\"\n\
                 [goal]\nvout = { min = 2.4 }\n[alternative.D1]\n\
                 low = { model = \"low\", file = \"d.lib\", tolerance = { \"D1(IS)\" = \"20%\" } }\n\
                 [alternative.R2]\n\"1 % better\" = { value = \"10k\", tol = \"0.1%\" }\n\
                 bigger = { value = \"11k\" }\n";
    d.put("a.cir", deck);
    d.put("d.lib", lib);
    d.put("a.toml", study);
    let (_, j) = d.json("--starts 1 --jobs 4");
    let journal = d.get("a.runs.jsonl");
    let runs: Vec<Json> = (journal.lines().skip(1))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let a = &j["alternatives"];
    let names: Vec<&str> = (a.as_array().unwrap().iter())
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["D1=low", "R2=1 % better", "R2=bigger"]);
    // board 7: the same draw of R1 everywhere, a tenth of the deviation for the better R2
    let set = |alt: Option<&str>, part: &str| -> f64 {
        let r = (runs.iter())
            .find(|r| r["kind"] == "mc" && r["board"] == 7 && r["alternative"].as_str() == alt);
        let s = r.unwrap()["set"].as_array().unwrap();
        s.iter().rfind(|s| s[0] == part).unwrap()[1]
            .as_f64()
            .unwrap()
    };
    for n in &names {
        assert_eq!(set(Some(n), "r1"), set(None, "r1"));
    }
    let dev = set(None, "r2") - 1e4;
    assert!((set(Some("R2=1 % better"), "r2") - 1e4 - dev / 10.0).abs() < 1e-6);
    assert!((set(Some("R2=bigger"), "r2") - 1.1e4 - 1.1 * dev).abs() < 1e-6);
    let is = |alt, v: f64| set(alt, "d1(is)") / v - 1.0;
    assert!((is(Some("D1=low"), 1e-9) - 0.4 * is(None, 1e-14)).abs() < 1e-9);
    // the differences are the means over the boards
    let y = |k: usize| &a[k]["goals"][0];
    let mean = |r: &Json| r["goals"][0]["cases"][0]["stats"]["mean"].as_f64().unwrap();
    for k in 0..3 {
        close(&y(k)["difference"], mean(&a[k]["report"]) - mean(&j), 1e-9);
        assert_eq!(y(k)["boards"], 60);
    }
    assert!(y(0)["upper"].as_f64().unwrap() < 0.0 && y(2)["lower"].as_f64().unwrap() > 0.0);
    let good = |r: &Json| r["yield"]["good"].as_i64().unwrap();
    for k in 0..3 {
        let n = |s: &str| a[k][s].as_i64().unwrap();
        assert_eq!(
            good(&a[k]["report"]) - good(&j),
            n("good_only_here") - n("good_only_in_deck")
        );
    }
    assert_eq!(
        (&a[0]["yield"], &a[2]["yield"]),
        (&"worse".into(), &"better".into())
    );

    // the text; the same journal on threads and after a cut in an alternative
    let (_, text, _) = d.tol("--starts 1");
    for want in [
        "other parts on the same boards",
        "D1=low",
        ": worse",
        ": better",
    ] {
        assert!(text.contains(want), "{want}\n{text}");
    }
    let (_, _, err) = d.tol("--starts 1 --restart");
    assert!(d.get("a.runs.jsonl") == journal, "{err}");
    d.put("a.runs.jsonl", &journal[..journal.len() * 2 / 5]);
    let (_, t, _) = d.tol("--starts 1 --jobs 4");
    assert!(d.get("a.runs.jsonl") == journal && t.contains("from the journal"));

    // a run with the other diode is the deck with that diode typed in
    let r = (runs.iter())
        .rfind(|r| r["alternative"] == "D1=low" && r["kind"] == "mc")
        .unwrap();
    let k = r["run"].as_u64().unwrap();
    let (code, out, err) = d.tol(&format!("--starts 1 --run {k}"));
    assert_eq!(code, 0, "{out}{err}");
    let mut typed = deck
        .replace("k dm", "k low")
        .replace(".tran", ".lib d.lib\n.tran");
    for s in r["set"].as_array().unwrap() {
        let (n, v) = (s[0].as_str().unwrap(), s[1].as_f64().unwrap());
        typed = match n {
            "r1" => typed.replace("out 10k", &format!("out {v:e}")),
            "r2" => typed.replace("0 10k", &format!("0 {v:e}")),
            "r3" => typed.replace("0 100k", &format!("0 {v:e}")),
            _ => {
                d.put("d.lib", &lib.replace("1e-9", &format!("{v:e}")));
                typed
            }
        };
    }
    d.put("b.cir", &typed);
    assert_eq!(d.run("b.cir --no-ltspice-lib").0, 0);
    assert!(data(&d.0.join(format!("a.run{k}.raw"))) == data(&d.0.join("b.raw")));
    d.put("d.lib", lib);

    // all combinations: 2 diodes x 3 resistors
    d.put(
        "a.toml",
        &study.replace(
            "[alternative.D1]",
            "[alternative]\ncombine = true\n[alternative.D1]",
        ),
    );
    let (_, j) = d.json("--only mc --runs 5");
    let a = j["alternatives"].as_array().unwrap();
    assert_eq!(a.len(), 5);
    assert_eq!(a[4]["name"], "D1=low R2=bigger");

    // mistakes, all before the first run
    std::fs::remove_file(d.0.join("a.runs.jsonl")).unwrap();
    for (from, to, want) in [
        ("model = \"low\"", "model = \"lo\"", "D1=low: "),
        ("model = \"low\"", "model = \"box\"", "is a subcircuit"),
        ("alternative.D1", "alternative.D7", "no such part"),
        ("alternative.D1", "alternative.R1", "give `value` instead"),
        ("d.lib", "e.lib", "not found"),
        ("{ value = \"11k\" }", "{ }", "give model or value"),
        ("{ value = \"11k\" }", "{ valu = 1 }", "did you mean value"),
        ("alternative.R2", "alternative.R9", "[alternative.R9]"),
    ] {
        d.put("a.toml", &study.replace(from, to));
        let (code, out, err) = d.tol("");
        assert!(
            (2..=4).contains(&code) && err.contains(want),
            "{to}: {code} {out}{err}"
        );
        assert!(!d.0.join("a.runs.jsonl").exists(), "{to}");
    }
}

/// `--deck K`: the deck with the values of run K typed in. Everything that does not change stays,
/// and the new deck gives the waveforms of the run, bit for bit.
#[test]
fn a_run_as_a_deck_of_its_own() {
    let d = Dir::new("deck");
    mixed(&d);
    // a part inside a subcircuit cannot be typed in: its card stands for every instance
    d.tol("--starts 1 --only mc");
    let (code, _, err) = d.tol("--deck 30");
    assert!(
        code == 2 && err.contains("x1.c1: this part is inside a subcircuit"),
        "{err}"
    );
    assert!(!d.0.join("a.run30.cir").exists());

    // .param, .temp, a model for all its parts, matched parts, a part in an included file
    let c1 = MIXED_STUDY.lines().find(|l| l.contains("x1.C1")).unwrap();
    d.put("a.toml", &MIXED_STUDY.replace(&format!("{c1}\n"), ""));
    d.tol("--starts 1 --restart");
    let runs: Vec<Json> = (d.get("a.runs.jsonl").lines().skip(1))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let same = |k: u64, args: &str| {
        let (code, out, err) = d.tol(&format!("--deck {k} {args}"));
        assert_eq!(code, 0, "{out}{err}");
        let (code, _, err) = d.run(&format!("a.run{k}.cir --no-ltspice-lib"));
        assert_eq!(code, 0, "{err}");
        let new = d.0.join(format!("a.run{k}.raw"));
        std::fs::rename(&new, d.0.join("deck.raw")).unwrap();
        assert_eq!(d.tol(&format!("--run {k} {args}")).0, 0);
        assert!(data(&new) == data(&d.0.join("deck.raw")), "run {k}");
        d.get(&format!("a.run{k}.cir"))
    };
    for kind in ["budget", "mc", "worst"] {
        let r = runs.iter().rfind(|r| r["kind"] == kind).unwrap();
        let k = r["run"].as_u64().unwrap();
        let text = same(k, "");
        let note = format!("* run {k} of a.toml: values typed in by fastspice tol");
        assert_eq!(text.lines().nth(1), Some(note.as_str()));
        for l in MIXED.lines().filter(|l| l.starts_with(".meas")) {
            assert!(text.contains(l), "{text}");
        }
    }
    // the same again is fine, another file of that name is not touched
    let k = runs.len() - 1;
    assert_eq!(d.tol(&format!("--deck {k}")).0, 0);
    d.put(&format!("a.run{k}.cir"), "mine\n");
    let (code, _, err) = d.tol(&format!("--deck {k}"));
    assert!(code == 2 && err.contains("is not from --deck"), "{err}");
    assert_eq!(d.get(&format!("a.run{k}.cir")), "mine\n");

    // a model for one part only, and a part exchanged for one from a file
    d.put(
        "a.cir",
        "* clamp\nV1 in 0 DC 5 ; supply\nR1 in out\n+ 10k ; one\n* two\n+ tc=1m\nD1 out k dm\n\
         D2 out k dm\nR3 k 0 100k\n.inc \"m.inc\"\n.tran 1u\n\
         .meas tran vout find V(out) at 0.5u\n.end\n",
    );
    d.put("m.inc", "* models\n.model dm D(IS = 1e-14\n+ N=1.1)\n");
    d.put("d.lib", ".model low D(IS=1e-9)\n");
    d.put(
        "a.toml",
        "deck = \"a.cir\"\nruns = 9\n[tolerance]\nV1 = \"1%\"\n\"R*\" = \"1%\"\n\
         \"D1(IS)\" = \"50%\"\n\"dm(N)\" = \"5%\"\n[goal]\nvout = { min = 0.1 }\n\
         [alternative.D2]\nlow = { model = \"low\", file = \"d.lib\" }\n",
    );
    d.tol("--starts 1 --restart");
    let runs: Vec<Json> = (d.get("a.runs.jsonl").lines().skip(1))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    for other in [Json::Null, "D2=low".into()] {
        let r = (runs.iter()).rfind(|r| r["kind"] == "mc" && r["alternative"] == other);
        let text = same(r.unwrap()["run"].as_u64().unwrap(), "");
        for want in [
            "ako:dm D(is=",
            "D1 out k dm_d1",
            "* from m.inc:",
            "* two\nD1",
            "\n.end",
        ] {
            assert!(text.contains(want), "{want}\n{text}");
        }
        assert_eq!(text.contains("D2 out k low"), !other.is_null(), "{text}");
        assert_eq!(text.contains(".lib \"d.lib\""), !other.is_null(), "{text}");
    }
}

/// A goal may name a value of the operating point itself.
#[test]
fn a_goal_that_is_a_value_of_the_operating_point() {
    let d = Dir::new("op");
    let deck = DIVIDER.replace(".tran 1u\n.meas tran vout find V(out) at 0.5u", ".op");
    d.put("a.cir", &deck);
    let study = DIVIDER_STUDY.replace("vout =", "\"V(out)\" =") + "\"I(R1)\" = { max = 1 }\n";
    d.put("a.toml", &study);
    let (code, j) = d.json("--jobs 2 --runs 50");
    assert_eq!(code, 0, "{j}");
    let journal = d.get("a.runs.jsonl");
    let first: Json = serde_json::from_str(journal.lines().nth(1).unwrap()).unwrap();
    assert!(first["points"].to_string().contains("2.5"), "{first}");
    let (code, _, err) = d.tol("--runs 50 --deck 3");
    assert_eq!(code, 0, "{err}");
    assert!(!d.get("a.run3.cir").contains(".meas"));
    // the same runs as with a .meas card, and on threads
    let (_, _, err) = d.tol("--restart --jobs 1 --runs 50");
    assert!(d.get("a.runs.jsonl") == journal, "{err}");
    d.put(
        "a.cir",
        &deck.replace(".op", ".op\n.meas op vout max V(out)"),
    );
    d.put("a.toml", DIVIDER_STUDY);
    let (_, card) = d.json("--jobs 2 --runs 50");
    assert_eq!(
        j["goals"][0]["cases"][0]["stats"],
        card["goals"][0]["cases"][0]["stats"]
    );

    // the optimizer reads the same goals
    d.put("a.cir", &deck);
    d.put(
        "o.toml",
        "deck = \"a.cir\"\n[param]\nR1 = { min = \"1k\", max = \"100k\" }\n[goal]\n\"V(out)\" = { min = 1, max = 1.01 }\n",
    );
    let (code, out, err) = d.run("opt o.toml --no-ltspice-lib");
    assert_eq!(code, 0, "{out}{err}");

    // other analyses need a .meas; a wrong node is found at once
    d.put("a.toml", &study);
    d.put("a.cir", DIVIDER);
    let (code, _, err) = d.tol("--restart");
    assert!(
        code != 0 && err.contains("only if the deck has .op"),
        "{err}"
    );
    d.put("a.cir", &deck);
    d.put("a.toml", &study.replace("V(out)", "V(outt)"));
    let (code, _, err) = d.tol("--restart");
    assert!(code == 1 && err.contains("V(outt)"), "{code} {err}");
}

/// Ctrl-C with worker processes: the terminal sends it to all of them, `kill` to the first only.
/// The journal stays good, no worker is left, and the same command goes on to the same journal.
#[cfg(unix)]
#[allow(unsafe_code)]
#[test]
fn ctrl_c_with_worker_processes() {
    use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
    use std::time::{Duration, Instant};
    unsafe extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }
    // long enough to be cut in the middle; a debug build is that with fewer runs
    let runs = if cfg!(debug_assertions) { 600 } else { 3000 };
    let args = format!("tol a.toml --no-ltspice-lib --only mc --runs {runs} --jobs 3");
    let whole = Dir::new("intr-whole");
    mixed(&whole);
    whole.run(&args);
    let whole = whole.get("a.runs.jsonl");
    for group in [true, false] {
        let d = Dir::new(&format!("intr-{group}"));
        mixed(&d);
        let mut c = Command::new(fs_spec::bin_exe!("fastspice"));
        c.args(args.split_whitespace())
            .current_dir(&d.0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0);
        // tests started with `&` in a script ignore Ctrl-C, and a new process would inherit that
        // SAFETY: `signal` may be called between fork and exec, and no memory is involved
        unsafe {
            c.pre_exec(|| {
                signal(2, 0);
                Ok(())
            })
        };
        let mut c = c.spawn().unwrap();
        let pid = c.id();
        let kill = |sig: &str, to: &str| {
            let k = Command::new("kill").args([sig, "--", to]).output_timeout();
            k.unwrap().status.success()
        };
        let until = |what: &str, f: &mut dyn FnMut() -> bool| {
            let t = Instant::now();
            while !f() {
                assert!(t.elapsed() < Duration::from_secs(60), "{what}");
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let lines = || {
            std::fs::read(d.0.join("a.runs.jsonl")).map_or(0, |b| b.split(|c| *c == b'\n').count())
        };
        until("no runs", &mut || lines() > 30);
        let to = if group {
            format!("-{pid}")
        } else {
            pid.to_string()
        };
        assert!(kill("-INT", &to));
        let mut end = None;
        until("it runs on", &mut || {
            end = c.try_wait().unwrap();
            end.is_some()
        });
        let end = end.unwrap();
        assert!(end.signal() == Some(2) || end.code() == Some(130), "{end}");
        until("a worker is left", &mut || !kill("-0", &format!("-{pid}")));
        let cut = d.get("a.runs.jsonl");
        assert!(
            cut.len() < whole.len() && whole.starts_with(&cut),
            "journal"
        );
        d.run(&args);
        assert!(d.get("a.runs.jsonl") == whole, "restart, group {group}");
    }
}

/// `rand()` and its relatives depend on their argument only, so every board sees the same
/// numbers: they add nothing to the spread, and the journal does not depend on the jobs.
#[test]
fn a_random_source_is_the_same_on_every_board() {
    let d = Dir::new("rand");
    let deck = DIVIDER.replace(
        ".tran 1u\n",
        "B1 n 0 V=rand(time*1e7)\n.tran 1u\n.meas tran vn find V(n) at 0.75u\n",
    );
    d.put("a.cir", &deck);
    d.put(
        "a.toml",
        &DIVIDER_STUDY.replace("[goal]\n", "[goal]\nvn = { min = 0, max = 1 }\n"),
    );
    let (code, j) = d.json("--runs 50 --jobs 1");
    assert_eq!(code, 0, "{j}");
    let want = d.get("a.runs.jsonl");
    let (code, j4) = d.json("--runs 50 --jobs 4");
    assert_eq!((code, &j4["goals"]), (0, &j["goals"]));
    assert!(d.get("a.runs.jsonl") == want, "another journal");
    let goal = |name: &str| {
        let g = j["goals"].as_array().unwrap().iter();
        g.clone().find(|g| g["name"] == name).unwrap().clone()
    };
    // the draw of the index 7, on every board and in the worst case
    let v = fs_ir::rnd::unit(7.0);
    let g = goal("vn");
    close(&g["cases"][0]["nominal"], v, 1e-6);
    for w in g["worst"].as_array().unwrap() {
        close(&w["value"], v, 1e-6);
    }
    close(&goal("vout")["cases"][0]["nominal"], 2.5, 1e-9);
}

/// A MAX over nothing usable is written -inf, as LTspice does; the board has no value and
/// is not good. sqrt(V) with V = -1 or +1: a board is good when it draws +1.
#[test]
fn a_board_without_a_value_is_not_good() {
    let d = Dir::new("novalue");
    let deck = |op: &str| format!("* t\nV1 a 0 0\nR1 a 0 1k\n.op\n.meas op x {op}\n.end\n");
    let toml = |limit: &str| {
        format!(
            "deck = \"a.cir\"\nseed = 19\nruns = 64\n[tolerance]\n\
             V1 = {{ tol = 1, dist = \"corner\" }}\n[goal]\nx = {{ {limit} }}\n[yield]\nmin = 0.9\n"
        )
    };
    // the draws as the documentation gives them: board b is at the lower limit when u < 0.5
    let good = (1..=64u64)
        .filter(|b| fs_analysis::draw::uniform("fs-draw-1", &[&19u64, &"v1", b]) >= 0.5)
        .count() as u64;
    assert_eq!(good, 29);
    for (op, limit) in [
        ("max sqrt(V(a))", "max = 1.1"),
        ("min sqrt(V(a))", "min = -0.1"),
        ("max log(V(a)+0.5)", "max = 1.1"),
        ("max sqrt(V(a))", "min = -1, max = 1.1"),
        ("max 1/(V(a)+1)", "min = 0.1"),
    ] {
        d.put("a.cir", &deck(op));
        d.put("a.toml", &toml(limit));
        let (code, j) = d.json("--only mc");
        assert_eq!(
            (code, &j["yield"]["good"]),
            (7, &good.into()),
            "{op} {limit}"
        );
        assert_eq!(j["yield"]["bad"]["missing"], 64 - good, "{op}");
        let (_, out, _) = d.tol("--only mc --restart");
        for want in ["35 without a value", "boards with a value (29 of 64)"] {
            assert!(out.contains(want), "{op}: {want}\n{out}");
        }
    }
}

/// a: V1 = 0 +-1 V over a divider; R1 alone changes nothing at 0 V, but at 1 V its lower
/// limit gives 1k / 1.5k.
#[test]
fn a_part_without_effect_at_nominal_is_in_the_corners() {
    let d = Dir::new("idle");
    d.put(
        "a.cir",
        "* t\nV1 a 0 0\nR1 a out 1k\nR2 out 0 1k\n.op\n.meas op x max V(out)\n.end\n",
    );
    let toml = "deck = \"a.cir\"\nruns = 8\n[tolerance]\nV1 = 1\nR1 = \"50%\"\n[goal]\n\
                x = { max = 0.6 }\n";
    d.put("a.toml", toml);
    let (code, j) = d.json("--only worst");
    assert_eq!(code, 7);
    close(&j["goals"][0]["worst"][0]["value"], 2.0 / 3.0, 1e-9);
    // too many parts for all corners: the search still tries R1 at the point it found, and says
    // which parts it left out elsewhere
    let mut deck = String::from("* t\nV1 a 0 0\nR1 a out 1k\nR2 out 0 1k\n");
    for i in 1..=12 {
        deck += &format!("Vd{i} d{i} 0 1\nRd{i} d{i} 0 1k\n");
    }
    deck += ".op\n.meas op x max V(out)\n.end\n";
    d.put("a.cir", &deck);
    d.put(
        "a.toml",
        &toml.replace("V1 = 1", "V1 = 1\n\"Vd*\" = \"1%\""),
    );
    let (code, j) = d.json("--only worst");
    assert_eq!(code, 7);
    close(&j["goals"][0]["worst"][0]["value"], 2.0 / 3.0, 1e-9);
    let n = j["notices"].to_string();
    assert!(n.contains("not all corners") && n.contains("r1"), "{n}");
}

/// Every corner of every condition runs while there are few. 24 random functions
/// a + b x + c y + d x y + m (e x + f y + g x y + h x x) of two or three tolerances against the
/// same formula over all levels.
#[test]
fn all_corners_at_all_conditions() {
    let d = Dir::new("grid");
    let study = |goal: &str, m: &str, three: bool| {
        format!(
            "deck = \"a.cir\"\nruns = 2\n[tolerance]\nVx = 1\nVy = {{ plus = 1, minus = 0.5 }}\n\
             {}[condition]\nVm = {m}\n[goal]\nr = {goal}\n",
            if three { "Vz = 0.25\n" } else { "" }
        )
    };
    let deck = |f: &str| {
        format!(
            "* t\nVx x 0 0\nVy y 0 0\nVz z 0 0\nVm m 0 0\nB1 out 0 V={f}\nR1 out 0 1k\n.op\n\
             .meas op r max V(out)\n.end\n"
        )
    };
    // the case of the finding: 1 + x + y at m = 0, x + y - 10 x y at m = 1
    d.put("a.cir", &deck("V(x)+V(y)+1-V(m)*(1+10*V(x)*V(y))"));
    let s = study("{ max = 9.9 }", "[0, 1]", false).replace("{ plus = 1, minus = 0.5 }", "1");
    d.put("a.toml", &s);
    let (code, j) = d.json("--only worst");
    assert_eq!(code, 7);
    close(&j["goals"][0]["worst"][0]["value"], 10.0, 1e-9);

    let u = |k: usize, i: usize| {
        let u = fs_analysis::draw::uniform("grid", &[&k, &i]);
        ((2.0 * u - 1.0) * 800.0).round() / 100.0
    };
    for k in 0..24 {
        let c: Vec<f64> = (0..9).map(|i| u(k, i)).collect();
        let f = |x: f64, y: f64, z: f64, m: f64| {
            c[0] + c[1] * x
                + c[2] * y
                + c[3] * x * y
                + m * (c[4] * x + c[5] * y + c[6] * x * y + c[7] * x * x)
                + c[8] * z * x * y
        };
        let text = format!(
            "({})+({})*V(x)+({})*V(y)+({})*V(x)*V(y)+V(m)*(({})*V(x)+({})*V(y)+({})*V(x)*V(y)\
             +({})*V(x)*V(x))+({})*V(z)*V(x)*V(y)",
            c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7], c[8]
        );
        let three = k % 2 == 1;
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for m in [-1.0, 0.5, 2.0] {
            for x in [-1.0, 0.0, 1.0] {
                for y in [-0.5, 0.0, 1.0] {
                    for z in if three {
                        vec![-0.25, 0.0, 0.25]
                    } else {
                        vec![0.0]
                    } {
                        let v = f(x, y, z, m);
                        (lo, hi) = (lo.min(v), hi.max(v));
                    }
                }
            }
        }
        d.put("a.cir", &deck(&text));
        d.put(
            "a.toml",
            &study("{ min = -1000, max = 1000 }", "[-1, 0.5, 2]", three),
        );
        let (code, j) = d.json("--only worst");
        assert_eq!(code, 0, "{k}");
        let w = &j["goals"][0]["worst"];
        close(&w[0]["value"], lo, 1e-6);
        close(&w[1]["value"], hi, 1e-6);
    }
}

/// A percentage belongs to the set point, whether the condition is a range or a list:
/// 4 V - 10 % to 6 V + 10 %.
#[test]
fn a_range_is_a_list_of_set_points() {
    let d = Dir::new("setpoint");
    d.put(
        "a.cir",
        "* t\n.param vin=5\nV1 out 0 {vin}\nR1 out 0 1k\n.op\n.meas op x max V(out)\n.end\n",
    );
    for tolerance in ["V1", "vin"] {
        for range in ["V1", "vin"] {
            // a tolerance of vin does not reach a V1 that the condition sets
            let (lo, hi) = match (tolerance, range) {
                ("vin", "V1") => (4.0, 6.0),
                _ => (3.6, 6.6),
            };
            for (what, limit, want) in [
                ("{ min = 4, max = 6 }", hi - 0.05, 7),
                ("{ min = 4, max = 6 }", hi + 0.05, 0),
                ("[4, 5, 6]", hi - 0.05, 7),
                ("[4, 5, 6]", hi + 0.05, 0),
            ] {
                d.put(
                    "a.toml",
                    &format!(
                        "deck = \"a.cir\"\nruns = 4\n[tolerance]\n{tolerance} = \"10%\"\n\
                         [condition]\n{range} = {what}\n[goal]\nx = {{ min = 3, max = {limit} }}\n"
                    ),
                );
                let (code, j) = d.json("--only worst");
                let w = &j["goals"][0]["worst"];
                close(&w[0]["value"], lo, 1e-9);
                close(&w[1]["value"], hi, 1e-9);
                assert_eq!(code, want, "{tolerance} {range} {what}");
            }
        }
    }
}

/// The level of a 9k / 1k divider is -20 dB however the card writes it.
#[test]
fn a_level_is_not_taken_twice() {
    let d = Dir::new("level");
    let deck = "* t\n.param one=1\n.func lev(x) {20*log10(x)}\n.func pick(c,a,b) {if(c,a,b)}\n\
         V1 a 0 AC 1\nR1 a b 9k\nR2 b 0 1k\n.ac list 1k\n\
         .meas ac g1 find if(1,db(V(b)),db(V(a))) at=1k\n\
         .meas ac g2 find db(V(b)) at=1k\n\
         .meas ac g3 find IF(one,2*dB(V(b))/2,0) at=1k\n\
         .meas ac g4 find lev(V(b)) at=1k\n\
         .meas ac g5 find pick(0,db(V(a)),db(V(b))) at=1k\n\
         .meas ac g6 find 20*log10(V(b)) at=1k\n\
         .meas ac g7 param if(1,g2,g1)\n\
         .meas ac g8 max if(1,db(V(b)),db(V(a)))\n\
         .meas ac g9 find V(b)*db(10)/20 at=1k\n\
         .meas ac h1 find if(1,V(b),V(a)) at=1k\n\
         .meas ac h2 find if(db(V(b))<0,V(b),V(a)) at=1k\n\
         .meas ac ma find mag(V(a)) at=1k\n.meas ac mb find mag(V(b)) at=1k\n\
         .meas ac k1 find abs(db(V(b))) at=1k\n.meas ac k2 find max(db(V(b)),30) at=1k\n\
         .meas ac k3 param ma/mb\n.meas ac k4 find abs(ph(-V(b))) at=1k\n\
         .meas ac k5 find re(V(b)) at=1k\n.meas ac k6 param 2*3\n\
         .meas ac o1 find max(db(V(b)),-60) at=1k\n.meas ac o2 find min(db(V(b)),-10) at=1k\n\
         .meas ac o3 find limit(db(V(b)),-30,30) at=1k\n.meas ac o4 find im(V(b)) at=1k\n.end\n";
    // numbers are read as they are, no dB is taken of them
    let own = [
        ("ma", 1.0),
        ("mb", 0.1),
        ("k1", 20.0),
        ("k2", 30.0),
        ("k3", 10.0),
        ("k4", 180.0),
        ("k5", 0.1),
        ("k6", 6.0),
        // ordered with their sign
        ("o1", -20.0),
        ("o2", -20.0),
        ("o3", -20.0),
        ("o4", 0.0),
    ];
    d.put("a.cir", deck);
    let names = [
        "g1", "g2", "g3", "g4", "g5", "g6", "g7", "g8", "g9", "h1", "h2",
    ];
    let mut toml = String::from("deck = \"a.cir\"\nruns = 2\n[tolerance]\nR1 = \"1%\"\n[goal]\n");
    for n in names.into_iter().chain(own.iter().map(|x| x.0)) {
        toml += &format!("{n} = {{ max = 1000 }}\n");
    }
    d.put("a.toml", &toml);
    let (code, j) = d.json("--only budget");
    assert_eq!(code, 0);
    for (i, n) in names.iter().enumerate() {
        assert_eq!(j["goals"][i]["name"], **n);
        close(&j["goals"][i]["cases"][0]["nominal"], -20.0, 1e-9);
    }
    for (i, (n, v)) in own.iter().enumerate() {
        let g = &j["goals"][names.len() + i];
        assert_eq!(g["name"], **n);
        close(&g["cases"][0]["nominal"], *v, 1e-9);
    }
}

/// Goals on the dB of a negative voltage of a transient.
#[test]
fn a_level_of_a_negative_voltage() {
    let d = Dir::new("neglevel");
    let own = [
        ("d", "db(V(a))", -20.0),
        ("hi", "max(db(V(a)),-60)", -20.0),
        ("lo", "min(db(V(a)),-60)", -60.0),
        ("ma", "abs(db(V(a)))", 20.0),
        ("pr", "V(b)*db(V(a))", -2.0),
    ];
    let mut deck = String::from("* t\nV1 a 0 -0.1\nV2 b 0 0.1\nR1 a 0 1k\nR2 b 0 1k\n.tran 1m\n");
    let mut toml = String::from("deck = \"a.cir\"\nruns = 2\n[tolerance]\nR1 = \"1%\"\n[goal]\n");
    for (n, e, _) in own {
        deck += &format!(".meas tran {n} find {e} at=0.5m\n");
        toml += &format!("{n} = {{ max = 1000 }}\n");
    }
    d.put("a.cir", &(deck + ".end\n"));
    d.put("a.toml", &toml);
    let (code, j) = d.json("--only budget");
    assert_eq!(code, 0);
    for (i, (n, _, v)) in own.iter().enumerate() {
        assert_eq!(j["goals"][i]["name"], **n);
        close(&j["goals"][i]["cases"][0]["nominal"], *v, 1e-9);
    }
}

/// V(out) = min(V1 - drop, 5.3): at least 5.2 V needs V1 >= 5.2 + drop.
const DROPOUT: &str = "* dropout\nV1 in 0 8\nR1 in 0 1k\nVr ref 0 5.3\nVd d 0 {drop}\n\
                       B1 out 0 V=min(V(in)-V(d),V(ref))\n.op\n.meas op vout max V(out)\n.end\n";

/// Where a range stops working is searched, not only its ends: the list of bad
/// boards has no value of a range, which stood at nominal on every board.
#[test]
fn the_edge_of_a_range_is_found() {
    let d = Dir::new("edge");
    let mut x = 7u64;
    let mut next = || {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (x >> 11) as f64 / (1u64 << 53) as f64
    };
    for k in 0..20 {
        // the first case is the one of the report
        let (drop, lo) = match k {
            0 => (1.2, 4.0),
            _ => (0.5 + 2.0 * next(), 3.0 + 2.0 * next()),
        };
        let edge = 5.2 + drop;
        d.put("a.cir", &DROPOUT.replace("{drop}", &drop.to_string()));
        d.put(
            "a.toml",
            &format!(
                "deck = \"a.cir\"\nruns = 50\n[tolerance]\nVr = \"2.5%\"\n[condition]\n\
                 V1 = {{ min = {lo}, max = 12 }}\n[goal]\nvout = {{ min = 5.2, max = 5.6 }}\n"
            ),
        );
        let (code, j) = d.json("");
        assert_eq!(code, 7);
        let e = &j["range_limits"];
        assert_eq!(e.as_array().unwrap().len(), 1, "{e}");
        let (good, bad) = (
            e[0]["good"].as_f64().unwrap(),
            e[0]["bad"].as_f64().unwrap(),
        );
        assert!(bad < edge && edge <= good, "{bad} {edge} {good}");
        assert!(
            (good - bad - (8.0 - lo) / 1024.0).abs() < 1e-9,
            "{good} {bad}"
        );
        assert!(e[0]["others_as_in_run"].is_null());
        // what is printed was simulated
        let run = e[0]["bad_run"].as_u64().unwrap();
        let (_, out, _) = d.tol(&format!("--print {run}"));
        assert!(out.contains("v1 = "), "{out}");
        if k == 0 {
            let (_, out, _) = d.tol("--restart");
            assert!(out.contains("where a range stops working"), "{out}");
            assert!(out.contains("all else at nominal"), "{out}");
            let boards: Vec<&str> = out.lines().filter(|l| l.starts_with("  board ")).collect();
            assert!(!boards.is_empty(), "{out}");
            assert!(
                boards.iter().all(|l| !l.to_lowercase().contains("v1 ")),
                "{out}"
            );
        }
    }
    // the range alone is good at both ends, 6.5 - 1.2 = 5.3; with 10 % more drop it fails
    // below 5.2 + 1.32 = 6.52
    d.put("a.cir", &DROPOUT.replace("{drop}", "1.2"));
    d.put(
        "a.toml",
        "deck = \"a.cir\"\nruns = 5\n[tolerance]\nVd = \"10%\"\n[condition]\n\
         V1 = { min = 6.5, max = 12 }\n[goal]\nvout = { min = 5.2 }\n",
    );
    let (code, j) = d.json("");
    assert_eq!(code, 7);
    let e = &j["range_limits"][0];
    let (good, bad) = (e["good"].as_f64().unwrap(), e["bad"].as_f64().unwrap());
    assert!(
        bad < 6.52 && 6.52 <= good && good - bad < 0.002,
        "{bad} {good}"
    );
    assert!(e["others_as_in_run"].is_u64(), "{e}");
    // with every end good there is nothing to search
    d.put(
        "a.toml",
        "deck = \"a.cir\"\nruns = 5\n[tolerance]\nVd = \"1%\"\n[condition]\n\
         V1 = { min = 7, max = 12 }\n[goal]\nvout = { min = 5.2 }\n",
    );
    let (code, j) = d.json("");
    assert_eq!((code, j["range_limits"].as_array().unwrap().len()), (0, 0));
}

/// V(out) = V1 + V2 has no numerical noise; 10 % of 10 V must not hide 0.2 % of 1 mV. The
/// worst value is 11 + 1.002e-3.
#[test]
fn a_large_part_is_no_noise() {
    let d = Dir::new("noise");
    d.put(
        "a.cir",
        "* n\nV1 a 0 10\nV2 b 0 1m\nB1 out 0 V = V(a) + V(b)\n.op\n.end\n",
    );
    d.put(
        "a.toml",
        "deck = \"a.cir\"\nruns = 20\n[tolerance]\nV1 = \"10%\"\nV2 = \"0.2%\"\n[goal]\n\
         \"V(out)\" = { min = 9.0, max = 11.001001 }\n",
    );
    let (code, j) = d.json("--only worst");
    assert_eq!(code, 7, "{j}");
    let worst = j["goals"][0]["worst"].as_array().unwrap();
    let top = worst
        .iter()
        .filter_map(|w| w["value"].as_f64())
        .fold(0.0, f64::max);
    assert!((top - 11.001002).abs() < 1e-9, "{top}");
    let (_, out, _) = d.tol("--restart");
    assert!(!out.contains("within the numerical noise"), "{out}");
}

/// A range stands at nominal on every board, so holding it there tells nothing.
#[test]
fn the_freeze_test_leaves_ranges_out() {
    let d = Dir::new("freeze");
    d.put(
        "a.cir",
        "* f\nVin in 0 8\nR1 in out 10k\nR2 out 0 10k\n.op\n.end\n",
    );
    d.put(
        "a.toml",
        "deck = \"a.cir\"\nruns = 40\n[tolerance]\nR1 = \"1%\"\nR2 = \"1%\"\n[condition]\n\
         Vin = { min = 4.0, max = 12.0 }\n[goal]\n\"V(out)\" = { min = 3.98 }\n",
    );
    for (n, want) in [(1, 1), (5, 2)] {
        let (_, j) = d.json(&format!("--freeze {n}"));
        let q = j["freeze"]["quantities"].as_array().unwrap();
        assert_eq!(q.len(), want, "{q:?}");
        for x in q {
            assert!(
                x["name"].as_str().unwrap().to_lowercase().starts_with('r'),
                "{q:?}"
            );
        }
    }
}

/// At m = 0 the output is 1.1 + a, at m = 1 it is 1 + (a + b) / 2 - 50 a b (a, b the
/// deviations of V1 and V2, 0.1 at most): 1.5 at a = -b, although m = 0 looks worse alone.
#[test]
fn the_condition_that_looks_harmless_is_searched() {
    let d = Dir::new("harmless");
    d.put(
        "a.cir",
        "* c\n.param m=0\nV1 a 0 1\nV2 b 0 1\nB1 out 0 V = if(m < 0.5, 1.10 + (V(a)-1), \
         1.00 + 0.5*(V(a)-1) + 0.5*(V(b)-1) - 50*(V(a)-1)*(V(b)-1))\n.op\n.end\n",
    );
    d.put(
        "a.toml",
        "deck = \"a.cir\"\nruns = 10\n[tolerance]\nV1 = \"10%\"\nV2 = \"10%\"\n[condition]\n\
         m = [0, 1]\n[goal]\n\"V(out)\" = { max = 1.30 }\n",
    );
    let (code, j) = d.json("--only worst");
    assert_eq!(code, 7);
    close(&j["goals"][0]["worst"][0]["value"], 1.5, 1e-9);
}
