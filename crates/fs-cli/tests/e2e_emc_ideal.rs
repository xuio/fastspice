//! `fastspice emc --check-parts`: the parts that matter on five boards, a value known on paper, and
//! silence where nothing is missing.

use serde_json::Value as Json;

#[allow(dead_code)] // the numbers of emission tests
mod emc_dir;
use emc_dir::{Dir, near};

const PORT: &str = "[port.dcin]\nwires = [\"vin\"]\noutside = [\"V1\"]\n[test.t]\ntype = \
                    \"conducted-emission\"\nlimits = \"cispr32b\"\n";

fn plan(period: &str, board: &str) -> String {
    format!(
        "deck = \"b.cir\"\n[board]\nplane = {{ C = \"100p\" }}\n{board}{PORT}period = \"{period}\"\n"
    )
}

/// The input of a 24 V converter: pulses of 2 A at 400 kHz and the switch node. `start`: what the
/// coil carries at first, less 2 A.
fn buck(filter: &str, edge: &str, start: &str) -> String {
    format!(
        "* converter\n{filter}I1 in 0 PULSE(2 0 0.5u {edge} {edge} 1.46u 2.5u)\nI2 in 0 PWL(0 {start} 1n \
         0)\nVsw sw 0 PULSE(24 0 0.5u {edge} {edge} 1.46u 2.5u)\nRsw sw 0 1k\n.tran 0 200u\n.end\n"
    )
}

const COIL_22U: &str = "V1 vin 0 24\nL1 vin in 22u\nC1 vin 0 4.7u Rser=5m\nC2 in 0 4.7u Rser=5m\nC3 vin 0 \
                        10u Rser=1\n";

/// 24 V, 1 A pulses at 500 kHz behind a filter; a 3.3 V supply, a reset and a sensor input.
const BOARD: &str = "* board
V1 vin 0 24
C1 vin 0 1u Rser=10m
D8 vin a rev
L1 a in 10u Rser=30m Rpar=1k
C2 in 0 10u Rser=5m
C3 in 0 47u Rser=700m
I1 in 0 PULSE(0 1 0.5u 20n 20n 0.78u 2u)
I2 in 0 PWL(0 0.4 1n 0)
Vsw sw 0 PULSE(0 24 0.5u 20n 20n 0.78u 2u)
Rsw sw 0 1k
B1 reg 0 V=max(min(V(in)-1.5, 3.3), 0)
R1 reg v33 0.5
C4 v33 0 1u Rser=10m
R2 v33 0 100
R3 v33 nrst 10k
C5 nrst 0 1n
Vs s 0 1.2
Rs s sig 1k
C6 sig 0 1n
D1 0 sig clamp
D2 sig v33 clamp
R4 sig adc 10k
C7 adc 0 1n
.model clamp D(IS=1e-12 RS=1 CJO=5p)
.model rev D(IS=1e-9 RS=30m N=1.1 CJO=300p)
.tran 0 200u
.end
";

fn check(d: &Dir, args: &str) -> (i32, Json) {
    let (code, out, err) = d.emc(&format!("--check-parts --json {args}"));
    let mut j: Json = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
    (code, j["check_parts"][0].take())
}

/// The names in order of their margin, the worst first.
fn named(j: &Json) -> Vec<&str> {
    let l = j["parts"].as_array().unwrap_or_else(|| panic!("{j}"));
    l.iter().map(|p| p["part"].as_str().unwrap()).collect()
}

/// The board, how many parts and nodes lack something, and those that matter.
#[track_caller]
fn board(name: &str, deck: &str, plan: &str, asked: u64, parts: &[&str]) -> (Dir, Json) {
    let d = Dir::new(name, deck, plan);
    let (code, j) = check(&d, "");
    assert_eq!((code, j["asked"].as_u64()), (0, Some(asked)), "{j}");
    let mut found = named(&j);
    found.sort_unstable();
    assert_eq!(found, parts, "{j}");
    // each with two runs, and the estimate meets the one it was made for
    for p in j["parts"].as_array().unwrap() {
        let k = usize::from(!p["part"].as_str().unwrap().starts_with("node"));
        let real = p["runs"][k]["margin_db"].as_f64().unwrap();
        near(p["estimated_margin_db"].as_f64().unwrap(), real, 1.0, name);
    }
    (d, j)
}

/// By hand: 0.5 pF from a node with 24 V and edges of 20 ns, in series with the plane capacitance of the
/// board and the network of the receiver, 50.5 dBuV at 4.4 MHz.
#[test]
fn a_switch_node_known_on_paper() {
    let deck = buck(COIL_22U, "20n", "-1.184");
    let (d, j) = board("input", &deck, &plan("2.5u", ""), 7, &["node sw"]);
    let low = &j["parts"][0]["runs"][0];
    near(low["reading"].as_f64().unwrap(), 50.5, 0.3, "reading");
    near(low["frequency"].as_f64().unwrap(), 4.4e6, 1e3, "frequency");
    assert_eq!(
        (&j["word"], &j["pass_hangs_on_it"]),
        (&"PASS".into(), &true.into())
    );
    // the same value in the plan gives the same reading, and nothing is left to say
    std::fs::write(
        d.0.join("a.toml"),
        plan("2.5u", "strays = { sw = \"0.5p\" }\n"),
    )
    .unwrap();
    let (_, k) = check(&d, "");
    near(
        k["margin_db"].as_f64().unwrap(),
        low["margin_db"].as_f64().unwrap(),
        0.1,
        "margin",
    );
    assert_eq!(named(&k), [""; 0], "{k}");
}

#[test]
fn a_whole_board() {
    let (d, _) = board("board", BOARD, &plan("2u", ""), 18, &["node sw"]);
    let (code, out, err) = d.emc("--check-parts --html page.html");
    assert_eq!(code, 0);
    // what is known already is said while the runs go on
    assert!(err.contains("one typical value: 2, about"), "{err}");
    assert!(
        err.contains("  node sw, 0.5 pF: 53.1 dBuV at 500 kHz"),
        "{err}"
    );
    assert!(out.contains("This PASS hangs on it."), "{out}");
    let page = std::fs::read_to_string(d.0.join("page.html")).unwrap();
    assert!(
        page.contains("node sw: capacitance to the ground plane"),
        "{page}"
    );
    assert!(!d.0.join("a.runs.jsonl").exists());
}

/// Without a filter coil the inductance of both capacitors counts.
#[test]
fn a_filter_without_a_coil() {
    let filter = COIL_22U.replace("22u", "10n");
    let deck = buck(&filter, "20n", "-1.184");
    board(
        "bridge",
        &deck,
        &plan("2.5u", ""),
        6,
        &["C1", "C2", "node sw"],
    );
}

#[test]
fn a_small_coil_and_fast_edges() {
    let filter = "V1 vin 0 24\nL1 vin in 2.2u Rser=10m\nC1 vin 0 10u Rser=5m\nC2 in 0 10u Rser=5m\nC3 vin 0 \
                  10u Rser=1\n";
    let deck = buck(filter, "5n", "-1.172");
    board("tight", &deck, &plan("2.5u", ""), 7, &["node sw"]);
}

/// The windings of a choke, and its two capacitors; the coupling of 1 is no reason.
#[test]
fn a_common_mode_choke() {
    let filter = "V1 vin rt 24\nLa vin in 1m Rser=10m\nLb rt 0 1m Rser=10m\nK1 La Lb 1\nC1 vin rt 10u \
                  Rser=5m\nC2 in 0 10u Rser=5m\nC3 vin rt 10u Rser=1\n";
    let deck = buck(filter, "10n", "-1.176");
    let p =
        plan("2.5u", "strays = { sw = \"5p\" }\n").replace("outside", "return = \"rt\"\noutside");
    board("choke", &deck, &p, 8, &["C1", "C2", "La", "Lb"]);
}

/// The boards of the guide give their strays, and what else they lack does not matter.
#[test]
fn the_example_plans_stay_silent() {
    let dir = fs_spec::manifest_dir!().join("../../docs/examples/emc");
    for (name, test) in [("buck_input", "supply"), ("dc_board", "emission")] {
        let read = |e: &str| std::fs::read_to_string(dir.join(format!("{name}.{e}"))).unwrap();
        let p = read("toml").replace(&format!("{name}.cir"), "b.cir");
        let d = Dir::new(name, &read("cir"), &p);
        let (code, j) = check(&d, "--port dcin");
        assert_eq!((code, named(&j)), (0, vec![]), "{j}");
        assert!(j["asked"].as_u64() > Some(2), "{j}");
        let (_, out, _) = d.emc(&format!("--only {test}"));
        assert!(!out.contains("Hints"), "{out}");
        let (_, out, _) = d.emc(&format!("--only {test} --json"));
        assert!(!out.contains("\"hints\""), "{out}");
    }
}

/// The hint is there without any strays, and it changes nothing else.
#[test]
fn a_hint_and_no_answer() {
    let deck = buck(COIL_22U, "20n", "-1.184");
    let d = Dir::new("hint", &deck, &plan("2.5u", ""));
    let (code, j) = d.json();
    assert_eq!((code, &j["word"]), (0, &"PASS".into()), "{j}");
    assert_eq!(j["hints"].as_array().map(Vec::len), Some(1), "{j}");
    assert!(!j["notices"].to_string().contains("check-parts"), "{j}");
    assert!(d.emc("").1.contains("Hints:"));

    // 5 kHz: two lines in 9 kHz
    let slow = "* slow\nV1 vin 0 24\nCin vin 0 100n\nRin vin 0 10k\nIb vin 0 PULSE(0 5m 0 20n 20n 280n \
                200u)\n.tran 0 20u\n.end\n";
    let d = Dir::new(
        "slow",
        slow,
        &format!("settle = \"1m\"\n{}", plan("200u", "")),
    );
    let (code, j) = check(&d, "");
    assert_eq!(code, 8, "{j}");
    assert!(
        j["no_answer"]
            .as_str()
            .unwrap()
            .contains("more than one line"),
        "{j}"
    );

    // what comes only now and then does not repeat within the run
    let rare = "* 0.5 ms of 1 MHz\nV1 vin 0 24\nR1 vin 0 1meg\nI1 vin 0 SINE(0 1m 1meg 2m 0 0 500)\n.tran \
                200u\n.end\n";
    let keys = plan("", "").replace("period = \"\"", "every = \"20m\"\nlength = \"3m\"");
    let d = Dir::new("rare", rare, &format!("settle = \"1m\"\n{keys}"));
    let (code, j) = check(&d, "");
    assert_eq!(code, 8, "{j}");
    assert!(
        j["no_answer"].as_str().unwrap().contains("the key every"),
        "{j}"
    );

    let (_, _, err) = d.emc("--check-parts --port usb");
    assert!(err.contains("no such port, only dcin"), "{err}");

    let burst = plan("2u", "").replace("conducted-emission", "burst");
    let burst = burst.replace("limits = \"cispr32b\"\nperiod = \"2u\"", "level = 1");
    let burst = burst + "[pass.on]\nsignal = \"V(in)\"\nmin = 1\n";
    let (code, _, err) = Dir::new("none", &deck, &burst).emc("--check-parts");
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("no conducted-emission test"), "{err}");
}
