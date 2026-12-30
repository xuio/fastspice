//! Which runs of a continuous tone count in the EMC plan: what the criteria read and the
//! board decide, not the test's own network and not a node nobody reads; what is not settled has
//! no result and is named.

use std::path::PathBuf;
use std::process::Command;

use fs_spec::OutputTimeout as _;
use serde_json::Value as Json;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str, deck: &str, plan: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-emcset-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("b.cir"), deck).unwrap();
        std::fs::write(d.join("a.toml"), plan).unwrap();
        Dir(d)
    }
    /// `fastspice emc ARGS`: exit code, stdout, stderr.
    fn emc(&self, args: &str) -> (i32, String, String) {
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["emc", "--no-ltspice-lib", "-j", "2"])
            .args(args.split_whitespace())
            .current_dir(&self.0)
            .output_timeout()
            .unwrap();
        let s = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (o.status.code().unwrap_or(-1), s(o.stdout), s(o.stderr))
    }
    fn json(&self) -> (i32, Json) {
        let (code, out, err) = self.emc("a.toml --json --restart");
        let j = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
        (code, j)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn has(l: &Json, all: &[&str]) -> bool {
    let l = l.as_array().unwrap().iter().map(|n| n.as_str().unwrap());
    l.into_iter().any(|n| all.iter().all(|a| n.contains(a)))
}

/// A line with clamps, its supply and a filter behind it; `cj`: capacitance of a clamp, `more`:
/// more parts.
fn clamps(cj: &str, more: &str) -> String {
    format!(
        "* clamps\nVs s 0 1\nRs s x 50\nD1 x h dd\nD2 0 x dd\nVh h 0 3\nR1 x a 10k\nC1 a 0 100p\n\
         R2 a 0 100k\n{more}.model dd D(IS=1e-14 RS=0.1 N=0.3 CJO={cj})\n.tran 0 20u\n.end\n"
    )
}

/// The plan for [`clamps`] with the keys `test` of the conducted-rf test.
fn plan(test: &str) -> String {
    format!(
        "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.line]\nwires = [\"x\"]\noutside = \
         [\"Vs\", \"Rs\"]\nkind = \"signal\"\ncdn = \"cdn_af2\"\n[pass.a]\nsignal = \
         \"V(a)\"\nshift = 0.1\n[test.conducted-rf]\nmodulation = \"none\"\nfreq = \
         [\"2meg\"]\n{test}"
    )
}

#[test]
fn the_choke_of_the_test_network_may_drift() {
    let d = Dir::new(
        "choke",
        &clamps("5p", ""),
        &plan("method = \"tran\"\ntail = \"100u\"\nlevels = [5]\n"),
    );
    let (code, j) = d.json();
    let t = &j["tests"][0];
    // the clamps move the filtered voltage (0.29 V; after 50 us 1.3 mV were left, more than 1 % of the
    // limit): a verdict, and a note that names the part of the network
    assert_eq!((code, &t["word"]), (7, &Json::from("FAIL")), "{j}");
    assert!(
        has(
            &t["notes"],
            &[
                "went to its end",
                "does not change the verdict",
                "(xemc_rf."
            ]
        ),
        "{j}"
    );
    assert!(has(&j["notices"], &["no early stop", "(xemc_rf."]), "{j}");
}

#[test]
fn a_node_of_the_board_that_moves_is_named() {
    // a peak rectifier that takes 0.1 s and that no criterion reads
    let slow = clamps("5p", "D3 x s1 dd\nR3 s1 s2 1meg\nC3 s2 0 100n\n");
    let p = plan("method = \"tran\"\ntail = \"400u\"\nlevels = [10]\n");
    let d = Dir::new("slow", &slow, &p);
    // what broke the limit did break it; the report says what else could still come
    let (code, j) = d.json();
    let t = &j["tests"][0];
    assert_eq!((code, &t["word"]), (7, &Json::from("FAIL")), "{j}");
    let line = ["no criterion reads it", "V(s2) has moved by", "longer run"];
    assert!(has(&t["notes"], &line), "{j}");
    let at = t["rows"][0]["at"].to_string();
    assert!(
        at.contains(".tran over 800 periods, it can still move by"),
        "{at}"
    );
    // inside the limit: a voltage that drifts so far could still switch something
    std::fs::write(d.0.join("b.cir"), slow.replace("100n", "2n")).unwrap();
    std::fs::write(d.0.join("a.toml"), p.replace("shift = 0.1", "shift = 1")).unwrap();
    let (code, j) = d.json();
    let why = j["tests"][0]["rows"][0]["reason"].as_str().unwrap();
    assert!(
        code == 8
            && why.contains("V(s2) of the board has not settled")
            && why.contains("longer tail"),
        "{why}"
    );
    assert!(why.contains("shift so far"), "{why}");
    // read by a criterion: how far it still has to go, against the limit
    std::fs::write(d.0.join("a.toml"), p.replace("V(a)", "V(s2)")).unwrap();
    let (code, j) = d.json();
    let why = j["tests"][0]["rows"][0]["reason"].as_str().unwrap();
    assert!(
        code == 8 && why.contains("V(s2) (shift so far") && why.contains("it can still move"),
        "{j}"
    );
}

/// The tone charges an enable node slowly; long after the end of the run it crosses the threshold of
/// the switch behind it, and the output that the criterion reads falls.
#[test]
fn a_threshold_that_is_crossed_after_the_run_is_no_pass() {
    // `en` goes from 0.42 to 0.70 V with 5 ms, and the run takes 0.2 ms; 0.6 V switches. `jitter` (V,
    // peak) of an oscillator of the board at 1.37 MHz lies on it
    let deck = |c: &str, jitter: f64| {
        let more = format!(
            "D3 x s1 dd\nR3 s1 en 100k\nR4 en 0 100k\nC3 en j {c}\nEj j 0 p 0 1\n\
             Bp 0 p I=8.6187m*(V(q)-1)\nBq 0 q I=-8.6187m*(V(p)-1)\nCp p 0 1n\nCq q 0 1n\n\
             .ic V(p)={} V(q)=1\nVk k0 0 3\nRk k0 k 1k\n\
             Bk k 0 I=1m*(1+tanh(100*(V(en)-0.6)))\n",
            1.0 + jitter
        );
        clamps("5p", &more)
    };
    let p = plan("method = \"tran\"\ntail = \"200u\"\nlevels = [10]\n").replace("V(a)", "V(k)");
    let d = Dir::new("enable", &deck("100n", 0.0), &p);
    for jitter in [0.0, 3e-3] {
        std::fs::write(d.0.join("b.cir"), deck("100n", jitter)).unwrap();
        let (code, j) = d.json();
        let why = j["tests"][0]["rows"][0]["reason"].as_str().unwrap();
        assert!(
            code == 8 && why.contains("V(en) of the board has not settled: it drifts"),
            "{jitter}: {j}"
        );
    }
    // a small capacitor: it is there within the run, and the output is out of its limit
    std::fs::write(d.0.join("b.cir"), deck("1n", 0.0)).unwrap();
    let (code, j) = d.json();
    let word = &j["tests"][0]["word"];
    assert_eq!((code, word), (7, &Json::from("FAIL")), "{j}");
}

/// A switch behind the node `en` that opens at `at` V, and the plan that reads its output.
fn switched(more: &str, at: f64) -> String {
    let more = format!("{more}Vk k0 0 3\nRk k0 k 1k\nBk k 0 I=1m*(1+tanh(400*(V(en)-{at})))\n");
    clamps("5p", &more)
}

/// The row of the PASS names a node that moves so little that it blocks nothing, in all three reports.
fn pass_names(d: &Dir, all: &[&str]) {
    let (code, j) = d.json();
    let row = &j["tests"][0]["rows"][0];
    let later = row["later"].as_str().unwrap();
    assert!(
        code == 0 && row["word"] == "PASS" && all.iter().all(|a| later.contains(a)),
        "{j}"
    );
    let (_, text, err) = d.emc("a.toml --html r.html --restart");
    let html = std::fs::read_to_string(d.0.join("r.html")).unwrap_or_else(|e| panic!("{e}: {err}"));
    for t in [&text, &html] {
        let row = |l: &&str| l.contains("PASS") && l.contains("but run ");
        let row = t.lines().find(row).unwrap_or_else(|| panic!("{t}"));
        assert!(all.iter().all(|a| row.contains(a)), "{row}");
    }
}

/// The limit of that rule: an enable node that moves by less than about 1 % of its value in the run
/// refuses no pass, though it crosses a threshold later. The report has to say so where the PASS stands.
#[test]
fn a_pass_names_the_node_that_drifts_on() {
    // 1.005 V, 10 % still to go with 30 times the run
    let slow = "Bd dr 0 V=1+0.1033*0.5*(1+tanh(100*(V(a)-1.05)))\nRe dr en 100k\nCe en 0 60n\n";
    let p = plan("method = \"tran\"\ntail = \"200u\"\nlevels = [10]\n").replace("V(a)", "V(k)");
    let d = Dir::new("later", &switched(slow, 1.05), &p);
    pass_names(
        &d,
        &[
            "V(en)",
            "of the board drifts: moved by 0.",
            "could move on by up to",
            "a longer tail shows it",
        ],
    );
    // it builds up by e^1.2 in the time of the run, from 1 mV
    let grows =
        "Cn en 0 1n\nBn 0 en I=6u*((V(en)-1)+1m*0.5*(1+tanh(100*(V(a)-1.05))))\n.ic V(en)=1\n";
    std::fs::write(d.0.join("b.cir"), switched(grows, 1.1)).unwrap();
    pass_names(
        &d,
        &["V(en) of the board drifts: moved by 0.1", "it gets faster"],
    );
    // and that is what comes
    std::fs::write(d.0.join("a.toml"), p.replace("200u", "2m")).unwrap();
    let (code, j) = d.json();
    let row = &j["tests"][0]["rows"][0];
    assert_eq!(
        (code, &row["word"], &row["later"]),
        (7, &Json::from("FAIL"), &Json::from("")),
        "{j}"
    );
}

/// The change arrives at what is judged behind a line that is longer than the run: until then all is at
/// rest, and that is no pass.
#[test]
fn a_run_that_ends_before_the_delay_is_no_pass() {
    let line = "Bs s0 0 V=V(a)\nRd s0 s1 50\nT1 s1 0 s2 0 Z0=50 Td=100u\nR3 s2 0 50\n";
    let p = plan("method = \"tran\"\ntail = \"60u\"\nlevels = [10]\n").replace("V(a)", "V(s2)");
    let d = Dir::new("delay", &clamps("5p", line), &p);
    let (code, j) = d.json();
    let row = &j["tests"][0]["rows"][0];
    let why = row["reason"].as_str().unwrap();
    assert_eq!((code, &row["word"]), (8, &Json::from("INCOMPLETE")), "{j}");
    assert!(why.contains("the longest delay of the circuit is"), "{j}");
    // long enough: the shift of V(a), half of it
    std::fs::write(d.0.join("a.toml"), p.replace("60u", "800u")).unwrap();
    let (code, j) = d.json();
    let word = &j["tests"][0]["rows"][0]["word"];
    assert_eq!((code, word), (7, &Json::from("FAIL")), "{j}");
}

/// A peak rectifier into 50 kohm and `c`: `en` goes from 0.423 to 0.700 V.
fn rectifier(c: &str) -> String {
    clamps(
        "5p",
        &format!("D3 x s1 dd\nR3 s1 en 100k\nR4 en 0 100k\nC3 en 0 {c}\n"),
    )
}

/// The coupling network fades beside the slow capacitor (30 times the run), which looks like an end that is
/// near: 0.63 V at most, where it goes to 0.70 V.
#[test]
fn a_fast_part_hides_no_slow_one() {
    let p = plan("method = \"tran\"\ntail = \"50u\"\nlevels = [10]\n");
    let p = p
        .replace("V(a)", "V(en)")
        .replace("shift = 0.1", "max = 0.66");
    let d = Dir::new("gap", &rectifier("30n"), &p);
    let (code, j) = d.json();
    let why = j["tests"][0]["rows"][0]["reason"].as_str().unwrap();
    assert!(
        code == 8 && why.contains("V(en) (highest value so far") && why.contains("so close"),
        "{j}"
    );
}

/// What a longer run would show can be asked for, and the report says how.
#[test]
fn a_run_that_is_too_short_can_be_longer() {
    let test = "method = \"tran\"\nlevels = [10]\n";
    let of = |more: &str| {
        plan(&format!("{test}{more}"))
            .replace("V(a)", "V(en)")
            .replace("shift = 0.1", "max = 1")
            .replace("2meg", "200k")
    };
    // (with 20n the end is computed within 200 periods)
    let d = Dir::new("budget", &rectifier("100n"), &of(""));
    let (code, j) = d.json();
    let why = j["tests"][0]["rows"][0]["reason"].as_str().unwrap();
    assert!(
        code == 8 && why.contains("after 200 periods") && why.contains("budget = 4 in the test"),
        "{j}"
    );
    std::fs::write(d.0.join("a.toml"), of("budget = 4\n")).unwrap();
    let (code, j) = d.json();
    let at = j["tests"][0]["rows"][0]["at"].to_string();
    assert!(code == 0 && at.contains(".tran over 800 periods"), "{j}");
    std::fs::write(d.0.join("a.toml"), of("budget = 4\ntail = \"1m\"\n")).unwrap();
    let (code, _, err) = d.emc("a.toml");
    assert!(code == 2 && err.contains("give budget"), "{code} {err}");
}

#[test]
fn harmonics_of_a_node_nobody_reads() {
    let d = Dir::new(
        "sharp",
        &clamps("0", ""),
        &plan("tail = \"100u\"\nlevels = [9]\n"),
    );
    let (code, j) = d.json();
    let t = &j["tests"][0];
    assert_eq!((code, &t["word"]), (7, &Json::from("FAIL")), "{j}");
    assert!(
        has(
            &t["notes"],
            &[
                "more harmonics would change",
                "less than 2 %",
                "too few harmonics"
            ]
        ),
        "{j}"
    );
    // .tran steady gives the same, although the choke drifts in it
    assert!(
        has(&t["notes"], &["checked with .tran steady", "apart"]),
        "{j}"
    );
    assert!(!has(&j["notices"], &["WARNING: conducted-rf"]), "{j}");
    // without a disturbance, with 15 and 63 harmonics, not with 255
    let runs = std::fs::read_to_string(d.0.join("a.runs.jsonl")).unwrap();
    let orders: Vec<f64> = (runs.lines())
        .filter_map(|l| serde_json::from_str::<Json>(l).ok())
        .filter_map(|e| {
            let set = e["set"].as_array()?.clone();
            set.iter().find(|s| s[0] == "emc_order")?[1].as_f64()
        })
        .collect();
    assert_eq!(
        orders,
        [15.0, 15.0, 63.0],
        "at rest, at the level, repeated"
    );
}

#[test]
fn a_limit_of_time_and_a_reason_once() {
    let p = plan("method = \"tran\"\nlevels = [10]\n")
        .replace("[board]", "time_limit = 0.001\n[board]")
        .replace(
            "[pass.a]",
            "[pass.b]\nsignal = \"V(x)\"\nshift = 1\n[pass.a]",
        );
    let d = Dir::new("limit", &clamps("5p", ""), &p);
    let (code, out, err) = d.emc("a.toml");
    assert_eq!(code, 8, "{out}{err}");
    assert_eq!(
        out.matches("stopped after 0.001 s (time_limit)").count(),
        1,
        "{out}"
    );
    let (code, _, err) = d.emc("--json b.cir");
    assert!(
        code == 2 && err.contains("b.cir is a deck, not a plan"),
        "{err}"
    );
}
