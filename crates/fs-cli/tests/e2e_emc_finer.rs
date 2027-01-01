//! `fastspice emc`: a pulse run whose peak is near its limit runs again, finer, and that peak counts
//! The boards are two on which the peak at the default accuracy is 7 % too low and 5 % too high;
//! the right values come from LTspice and runs at reltol 1e-7 (surge) and from the equations of the circuit (ESD).

use serde_json::Value as Json;

#[allow(dead_code)] // the numbers of emission tests
mod emc_dir;
use emc_dir::{Dir, near};

/// A 24 V input behind a diode; a surge between its lines. |V(a,vin)|: 93.2 V at first, really 100.2 V.
const SURGE: &str = "* 24 V input\nV1 vin 0 24\nD9 0 vin tvs\nC1 vin 0 1u Rser=10m\nD8 vin a rev\n\
    L1 a in 10u Rser=30m Rpar=1k\nC2 in 0 10u Rser=20m\nR2 in 0 100\n\
    .model rev D(IS=1n RS=30m N=1.1 CJO=300p TT=50n)\n.model tvs D(IS=1p RS=50m BV=28 IBV=10m CJO=2n)\n\
    .tran 0 1m\n.end\n";
/// An ESD into a line with a clamp behind 10 nH. |V(vin)|: 84.6 V at first, really 79.96 V.
const ESD: &str = "* clamp\nV1 vin 0 24\nC1 vin 0 100n Lser=3n\nL2 vin q 10n\nD1 0 q tvs\nC2 q 0 1n\n\
    R1 q 0 1k\n.model tvs D(BV=33 RS=50m CJO=1n TT=5n)\n.tran 0 1m\n.end\n";

fn surge(pass: &str, more: &str) -> String {
    format!(
        "deck = \"b.cir\"\n{more}\n[board]\nplane = {{ C = \"100p\" }}\n[port.dcin]\nwires = [\"vin\"]\n\
         outside = [\"V1\"]\n[pass.p]\n{pass}\n[test.t]\ntype = \"surge\"\ncoupling = \"line-line\"\n\
         levels = [500]\ntail = \"300u\"\n"
    )
}

fn esd(limit: f64) -> String {
    format!(
        "deck = \"b.cir\"\n[board]\nplane = {{ C = \"100p\" }}\n[port.dcin]\nwires = [\"vin\"]\n\
         outside = [\"V1\"]\n[pass.p]\nsignal = \"V(vin)\"\npeak = {limit}\n[test.t]\ntype = \"esd\"\n\
         cable_L = \"1u\"\nlevels = [4000]\n"
    )
}

fn row(j: &Json) -> &Json {
    &j["tests"][0]["rows"][0]
}

const REV: &str = "signal = \"V(a,vin)\"\npeak = ";

#[test]
fn a_wrong_pass_becomes_a_fail() {
    let d = Dir::new("finer", SURGE, &surge(&format!("{REV}97"), ""));
    let (code, out, err) = d.emc("--jobs 4");
    assert_eq!(code, 7, "{out}{err}");
    let shared = std::fs::read(d.0.join("a.runs.jsonl")).unwrap();
    let (code, j) = d.json();
    let r = row(&j);
    assert_eq!((code, r["word"].as_str()), (7, Some("FAIL")), "{r}");
    near(r["reading"].as_f64().unwrap(), 100.2, 0.5, "the finer peak");
    near(
        r["finer"]["before"].as_f64().unwrap(),
        93.2,
        1.0,
        "the first peak",
    );
    let k = r["finer"]["run"].as_u64().unwrap();
    assert!(k > r["run"].as_u64().unwrap(), "{r}");
    assert!(
        out.contains(&format!("run again finer as run {k}: 93.")),
        "{out}"
    );

    // the runs are in the journal, the same ones for every number of jobs, and go on from anywhere in it
    let file = d.0.join("a.runs.jsonl");
    assert_eq!(std::fs::read(&file).unwrap(), shared);
    d.emc("--restart --jobs 1");
    assert_eq!(std::fs::read(&file).unwrap(), shared);
    let text = String::from_utf8(shared).unwrap();
    let cut: Vec<&str> = text.lines().take(3).collect();
    std::fs::write(&file, cut.join("\n") + "\n").unwrap();
    let (code, again, _) = d.emc("--jobs 2");
    assert_eq!((code, std::fs::read_to_string(&file).unwrap()), (7, text));
    // (the last line says how many come from the journal)
    let body = |s: &str| {
        s.lines()
            .filter(|l| !l.contains(" runs"))
            .map(String::from)
            .collect::<Vec<_>>()
    };
    assert_eq!(body(&again), body(&out));

    // the finer run by itself, and as a deck that has its accuracy
    let (code, one, err) = d.emc(&format!("--run {k}"));
    assert_eq!(code, 0, "{one}{err}");
    let (code, _, err) = d.emc(&format!("--deck {k}"));
    assert_eq!(code, 0, "{err}");
    let deck = std::fs::read_to_string(d.0.join(format!("a.run{k}.cir"))).unwrap();
    assert!(deck.contains("reltol=0.00001"), "{deck}");
    let (code, tuned, _) = d.emc("--tune");
    assert_eq!(code, 7, "{tuned}");
}

#[test]
fn a_wrong_fail_becomes_a_pass() {
    let d = Dir::new("finer", ESD, &esd(82.0));
    let (code, j) = d.json();
    let r = row(&j);
    assert_eq!((code, r["word"].as_str()), (0, Some("PASS")), "{r}");
    near(r["reading"].as_f64().unwrap(), 79.96, 0.4, "the finer peak");
    assert!(r["finer"]["before"].as_f64().unwrap() > 82.0, "{r}");
    // --tune ends at a FAIL, and the first run is none
    let (code, out, _) = d.emc("--tune");
    assert_eq!(code, 0, "{out}");
}

/// The peak right at the port rings with a period of 90 ps: 81.02 V, from the equations of the board and the
/// generator solved by themselves. Without a largest step the finer run started into the discharge with 20 ps, and
/// its 77.9 V were a PASS.
#[test]
fn the_ringing_at_the_port_is_seen() {
    let deck = ESD
        .replace("100n Lser=3n", "90.6n Lser=2.68n")
        .replace("vin q 10n", "vin q 12.4n")
        .replace("q 0 1n", "q 0 717p")
        .replace("BV=33", "BV=37.8");
    // the finer run needs a million steps for 100 ms and may have them
    for settle in ["", "settle = \"100m\"\n"] {
        let plan = esd(80.0).replacen('\n', &format!("\n{settle}"), 1);
        let d = Dir::new("finer", &deck, &plan);
        let (code, j) = d.json();
        let r = row(&j);
        assert_eq!((code, r["word"].as_str()), (7, Some("FAIL")), "{r}");
        near(r["reading"].as_f64().unwrap(), 81.02, 0.4, "the peak");
    }
}

/// The highest value counts from where the board is by itself: 24 V of 82 V are no disturbance.
#[test]
fn a_window_is_looked_at_too() {
    let d = Dir::new("finer", ESD, &esd(1.0).replace("peak = 1", "max = 82"));
    let (code, j) = d.json();
    let r = row(&j);
    assert_eq!((code, r["word"].as_str()), (0, Some("PASS")), "{r}");
    assert!(r["finer"]["before"].as_f64().unwrap() > 82.0, "{r}");
    let (_, out, _) = d.emc("");
    assert!(out.contains(": highest 80.0"), "{out}");
    // far from it: one run each, and nothing is said
    let d = Dir::new("finer", ESD, &esd(1.0).replace("peak = 1", "max = 200"));
    let (code, j) = d.json();
    assert_eq!((code, row(&j)["finer"].is_null()), (0, true), "{j}");
}

/// A finer run that does not come to its end takes nothing away, but a pass close to its limit needs it.
#[test]
fn without_the_finer_run_a_close_pass_is_open() {
    let steps = |d: &Dir| -> f64 {
        d.json();
        let text = std::fs::read_to_string(d.0.join("a.runs.jsonl")).unwrap();
        let all = text.lines().filter_map(|l| l.split("[\"steps\",").nth(1));
        let all = all.map(|s| s.split(']').next().unwrap().parse::<f64>().unwrap());
        all.fold(0.0, fs_spec::fmax)
    };
    let first = steps(&Dir::new("finer", SURGE, &surge(&format!("{REV}1e6"), "")));
    let more = format!("max_steps = {:.0}", 1.05 * first);
    for (limit, want) in [
        (97, ("INCOMPLETE", 8)),
        (120, ("PASS", 0)),
        (90, ("FAIL", 7)),
    ] {
        let d = Dir::new("finer", SURGE, &surge(&format!("{REV}{limit}"), &more));
        let (code, j) = d.json();
        let r = row(&j);
        assert_eq!((r["word"].as_str().unwrap(), code), want, "{r}");
        let (_, out, _) = d.emc("");
        let says = if limit == 97 {
            "within 10 % of its limit"
        } else {
            "not checked finer: stopped after"
        };
        assert!(out.contains(says), "{limit}: {out}");
    }
}

/// A deck that is that fine already has nothing to repeat.
#[test]
fn a_fine_deck_runs_once() {
    let deck = |o: &str| ESD.replace(".tran", &format!(".options reltol=1e-6{o}\n.tran"));
    let d = Dir::new("finer", &deck(" maxstep=50n"), &esd(83.0));
    let (code, j) = d.json();
    assert_eq!((code, row(&j)["finer"].is_null()), (0, true), "{j}");
    // the accuracy alone does not make the first step after a corner small, and stays the deck's
    let d = Dir::new("finer", &deck(""), &esd(83.0));
    let (code, j) = d.json();
    let k = &row(&j)["finer"]["run"];
    assert_eq!(code, 0, "{j}");
    d.emc(&format!("--deck {k}"));
    let made = std::fs::read_to_string(d.0.join(format!("a.run{k}.cir"))).unwrap();
    assert!(
        made.contains(".options reltol=0.000001 maxstep=1e-7\n"),
        "{made}"
    );
}
