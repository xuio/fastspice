//! `fastspice emc --explain`: shares that are known on paper, part values and switched-off sources
//! against real runs, and the cases without an answer.

use serde_json::Value as Json;

#[allow(dead_code)] // the numbers of emission tests
mod emc_dir;
use emc_dir::{Dir, near};

const PORT: &str = "[port.dcin]\nwires = [\"vin\"]\noutside = [\"V1\"]\n[test.t]\ntype = \
                    \"conducted-emission\"\nlimits = \"cispr32b\"\n";

fn plan(settle: &str, period: &str, stray: &str) -> String {
    format!(
        "deck = \"b.cir\"\nsettle = \"{settle}\"\n[board]\nplane = {{ C = \"100p\" }}\nstrays = {{ {stray} \
         }}\n{PORT}period = \"{period}\"\n"
    )
}

/// Va through a stray capacitance to the plane (common mode), Ib from line to line (differential).
const TWO: &str = "* two sources
V1 vin 0 24
Cin vin 0 100n
Rin vin 0 10k
Va a 0 PULSE(0 10 0 20n 20n 480n 1u)
Ra a 0 1k
Ib vin 0 PULSE(0 5m 0.13u 20n 20n 280n 1u)
.tran 0 20u
.end
";

fn json(d: &Dir, args: &str) -> (i32, Json) {
    let (code, out, err) = d.emc(&format!("{args} --json"));
    let j = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
    (code, j)
}

fn source<'a>(j: &'a Json, name: &str) -> &'a Json {
    let l = j["sources"].as_array().unwrap_or_else(|| panic!("{j}"));
    (l.iter().find(|s| s["source"] == name)).unwrap_or_else(|| panic!("no {name}: {j}"))
}

fn num(j: &Json, key: &str) -> f64 {
    j[key].as_f64().unwrap_or_else(|| panic!("{key}: {j}"))
}

/// The parts that were run again: name and change in dB.
fn change(j: &Json, part: &str) -> f64 {
    let l = j["parts_10_percent_larger"].as_array().unwrap();
    let p = l.iter().find(|p| p["part"] == part);
    num(p.unwrap_or_else(|| panic!("no {part}: {j}")), "change_db")
}

/// By hand (lines of a trapezoid times the divider of stray, plane and network): at 1 MHz 56.9 dBuV
/// from Va and 63.2 dBuV from Ib; they add up to 66.52 dBuV on the return, 58.24 on the wire. At 5 MHz
/// 56.8 and 37.0, together 57.40 on the wire.
#[test]
fn two_sources_known_on_paper() {
    let d = Dir::new("two", TWO, &plan("100u", "1u", "a = \"1p\""));
    let (code, j) = json(&d, "--explain dcin@1meg --parts none");
    assert_eq!(code, 0, "{j}");
    near(num(&j, "reading"), 66.52, 0.15, "reading");
    near(num(&j, "sum"), 66.52, 0.15, "sum");
    assert!(num(&j, "error_db") < 0.3, "{j}");
    let (a, b) = (source(&j, "source Va"), source(&j, "source Ib"));
    near(num(a, "alone"), 56.9, 0.15, "Va alone");
    near(num(b, "alone"), 63.2, 0.15, "Ib alone");
    near(num(a, "share") + num(b, "share"), 1.0, 1e-3, "shares");
    near(num(a, "share"), 0.322, 0.01, "share of Va");
    near(num(a, "without_db"), -3.32, 0.1, "without Va");
    assert_eq!(
        (&a["mode"], &b["mode"]),
        (&"common".into(), &"differential".into())
    );
    assert_eq!(a["way"][0], "stray a", "{j}");
    assert!(b["held_back_by"].to_string().contains("Cin"), "{j}");
    assert_eq!(j["parts_10_percent_larger"].as_array().unwrap().len(), 0);
    // the edges of both, at their own times
    assert_eq!(
        (&j["in_time"]["what"], num(&j["in_time"], "harmonic")),
        (&"switching".into(), 1.0),
        "{j}"
    );
    // another peak has another source
    let (_, j) = json(&d, "--explain dcin@5meg --parts Cin");
    near(num(&j, "reading"), 57.40, 0.15, "5 MHz");
    assert_eq!(j["sources"][0]["source"], "source Va", "{j}");
    // the same as a page
    let (code, _, err) = d.emc("--explain dcin@1meg --parts none --html page.html");
    assert_eq!(code, 0, "{err}");
    let page = std::fs::read_to_string(d.0.join("page.html")).unwrap();
    assert_eq!(page.matches("<rect").count(), 2, "{page}");
    assert!(page.contains("<td>source Va</td><td>32 %</td>"), "{page}");
    let (code, _, err) = d.emc("--explain dcin@1meg --html b.cir");
    assert_eq!(code, 2, "{err}");
    // measured with the deck changed: -0.05 dB
    near(change(&j, "Cin"), -0.05, 0.03, "Cin");
}

/// 24 V to 5 V, 500 kHz.
const BUCK: &str = "* buck
V1 vin 0 24
Lf vin in 2.2u Rser=20m
C1 vin 0 1u Rser=5m Lser=1n
C2 in 0 4.7u Rser=5m Lser=1n
Lh in d 5n
S1 d sw g 0 swm
D1 0 sw dm
L1 sw out 22u Rser=50m
C3 out 0 22u Rser=10m
R1 out 0 5
Rsn sw sn 10
Csn sn 0 470p
Vg g 0 PULSE(0 1 0 20n 20n 400n 2u)
.model swm SW(Ron=50m Roff=1meg Vt=0.5 Vh=-0.4)
.model dm D(IS=1e-9 RS=20m CJO=200p VJ=0.6 M=0.45)
.ic V(out)=4.7 I(L1)=0.7
.tran 0 100u
.end
";

/// The switch node over the stray capacitance and the pulsed current of the switch; the changes of two
/// parts are those of the deck with these values, read by the same test.
#[test]
fn a_converter_and_its_parts() {
    // up to 5 MHz larger time steps will do
    let plan = plan("3m", "2u", "sw = \"2p\"") + "to = \"5meg\"\n";
    let d = Dir::new("buck", BUCK, &plan);
    let (code, j) = json(&d, "--explain dcin@500k --parts Lf,Csn --jobs 3");
    assert_eq!(code, 0, "{j}");
    near(num(&j, "sum"), num(&j, "reading"), 1.0, "sum");
    let node = source(&j, "node sw (S1, D1)");
    assert_eq!(node["mode"], "common", "{j}");
    assert_eq!(node["way"][0], "stray sw", "{j}");
    let current = source(&j, "current of S1");
    assert_eq!(current["mode"], "differential", "{j}");
    let way = current["way"].to_string();
    assert!(way.contains("Lh") && way.contains("Lf"), "{j}");
    let other = Dir::new("buck2", &BUCK.replace("2.2u", "2.42u"), &plan);
    let (_, k) = json(&other, "--explain dcin@500k --parts none");
    near(
        change(&j, "Lf"),
        num(&k, "reading") - num(&j, "reading"),
        1e-6,
        "Lf",
    );
    assert!(change(&j, "Lf") < -0.05, "{j}");
    // as text, with the parts it finds itself
    let (code, out, err) = d.emc("--explain dcin@500k --jobs 4");
    assert_eq!(code, 0, "{out}{err}");
    assert!(
        err.contains("runs that follow, each with one part 10 % larger"),
        "{err}"
    );
    for s in [
        "add up to",
        "node sw (S1, D1)",
        "way: stray sw > plane",
        "Rsn",
        "part 10 % larger",
    ] {
        assert!(out.contains(s), "{s}: {out}");
    }
}

/// A load that pulses behind a bridge: its noise would count as that of the diodes.
#[test]
fn noise_through_a_diode_has_no_answer() {
    let deck = "* bridge
V1 vin 0 SINE(24 20 10k)
Lx vin a 4.7u Rser=50m
Cx a 0 100n Rser=50m
D1 a p dr
Cb p 0 1u Rser=20m Lser=5n
Rb p 0 1k
I1 p 0 PULSE(0 0.1 0 50n 50n 1.45u 5u)
.model dr D(IS=1e-9 RS=30m CJO=50p)
.tran 0 300u
.end
";
    let plan = plan("1m", "100u", "a = \"1p\"");
    let d = Dir::new("diode", deck, &plan);
    let (code, j) = json(&d, "--explain dcin@200k --parts Cb,Lx");
    assert_eq!(code, 8, "{j}");
    let why = j["no_answer"].as_str().unwrap();
    assert!(why.contains("(D1)") && why.contains("source I1"), "{why}");
    assert!(j["sources"].is_null());
    // the parts are run again all the same
    assert!(change(&j, "Cb").abs() > 0.01, "{j}");
}

/// 5 kHz: two lines in the bandwidth of 9 kHz.
#[test]
fn several_lines_in_the_bandwidth_have_no_answer() {
    let deck = TWO
        .replace("480n 1u", "480n 200u")
        .replace("280n 1u", "280n 200u");
    let d = Dir::new("lines", &deck, &plan("1m", "200u", "a = \"1p\""));
    let (code, j) = json(&d, "--explain dcin@1meg");
    assert_eq!(code, 8, "{j}");
    let why = j["no_answer"].as_str().unwrap();
    assert!(
        why.contains("more than one line") && why.contains("5000 Hz"),
        "{why}"
    );
    assert_eq!(j["parts_10_percent_larger"].as_array().unwrap().len(), 0);
}

/// A changed part can take the reading away: that is said, it is no 0.0 dB.
#[test]
fn a_rerun_without_a_reading_says_so() {
    // above 1.05 V at x a current that dies away slowly
    let deck = TWO.replace(
        "Rin vin 0 10k",
        "Rin vin 0 10k\nB1 vin 0 I=if(V(x)>1.05, 20m*exp(-time/3m), 0)\nIx 0 x 1\nRx x 0 1",
    );
    let d = Dir::new("drift", &deck, &plan("100u", "1u", "a = \"1p\""));
    let (_, j) = json(&d, "--explain dcin@1meg --parts Rx,Cin");
    let l = j["parts_10_percent_larger"].as_array().unwrap();
    assert!(l[0]["change_db"].is_null(), "{j}");
    assert!(
        l[0]["no_reading"].as_str().unwrap().contains("settle"),
        "{j}"
    );
    assert!(change(&j, "Cin").is_finite());
    let (_, out, _) = d.emc("--explain dcin@1meg --parts Rx");
    // (the line of the part: the sources may well add up to 0.00 dB)
    let line = out.lines().find(|l| l.trim_start().starts_with("Rx "));
    let line = line.unwrap_or_else(|| panic!("{out}"));
    assert!(
        line.contains("no reading: ") && !line.contains(" dB"),
        "{out}"
    );
}

#[test]
fn what_is_asked_wrongly() {
    let d = Dir::new("wrong", TWO, &plan("100u", "1u", "a = \"1p\""));
    for (args, code, text) in [
        (
            "--explain dcin@1meg --parts C9",
            2,
            "no resistor, capacitor, coil or coupling",
        ),
        ("--explain dcin@x", 2, "x is no frequency"),
        ("--explain nosuch", 2, "nosuch"),
        ("--explain dcin --list", 2, "does not go with"),
        ("--parts Cin", 2, "--parts belongs to --explain"),
        ("--explain dcin@1.5meg", 8, "multiples of 1 MHz"),
        ("--explain dcin@100meg", 8, "the test reads from"),
    ] {
        let (got, _, err) = d.emc(args);
        assert_eq!(got, code, "{args}: {err}");
        assert!(err.contains(text), "{args}: {err}");
    }
    // no journal: nothing of it is a run of the plan
    assert!(!d.0.join("a.runs.jsonl").exists());
}

/// A transistor inside a `.subckt`, driven over a resistor, in front of a resistive load; behind a
/// diode against wrong polarity.
const SWITCH: &str = "* load switch
V1 vin 0 24
D9 vin in dp
C1 in 0 1u Rser=20m
C2 in 0 22u Rser=1
RL in d 50
X1 d g 0 power
Rg g gg 10
Vg gg 0 PULSE(0 10 0 20n 20n 900n 2u)
.subckt power d g s
Ld d di 2n Rser=1m
M1 di g s s fet
.ends
.model fet VDMOS(Rg=2 Vto=3 Rd=20m Rs=5m Kp=30 Cgdmax=300p Cgdmin=20p Cgs=500p Cjo=200p Is=1p Rb=10m)
.model dp D(IS=1e-9 RS=20m CJO=500p)
.tran 0 100u
.end
";

/// The diode is a part of the way: it always conducts, with a voltage that changes by less than a run
/// is accurate, or it goes on and off with the load. A transistor that is always on is no source either.
#[test]
fn a_transistor_in_a_subcircuit_behind_a_diode() {
    let plan = plan("8m", "2u", "d = \"2p\"") + "to = \"5meg\"\n";
    let c2 = "C2 in 0 22u Rser=1";
    // I2: the run starts with the mean current
    let start = "C2 in 0 47u Rser=50m\nC4 in 0 47u Rser=1\nI2 in 0 PWL(0 0.218 1n 0)";
    let large = SWITCH.replace(c2, start);
    let fet = "M9 vin 0 in in pf\n.model pf VDMOS(pchan Rg=3 Vto=-2 Rd=15m Rs=5m Kp=30 Cgdmax=500p \
               Cgdmin=50p Cgs=1n Cjo=500p Is=1p Rb=10m)";
    let decks = [
        ("D9", large.clone(), "x1.Ld,C1"),
        ("D9", SWITCH.replace(c2, "C2 in 0 100n"), "none"),
        ("M9", large.replace("D9 vin in dp", fet), "none"),
    ];
    for (part, deck, parts) in decks {
        let d = Dir::new("sub", &deck, &plan);
        let (code, j) = json(&d, &format!("--explain dcin@500k --parts {parts}"));
        assert_eq!(code, 0, "{j}");
        assert!(num(&j, "error_db") < 0.3, "{j}");
        let s = &j["sources"][0];
        assert_eq!(s["source"], "inside X1", "{j}");
        near(num(s, "share"), 1.0, 0.02, part);
        assert!(s["way"].to_string().contains(part), "{j}");
        if parts != "none" {
            assert!(change(&j, "C1").is_finite(), "{j}");
            assert!(change(&j, "X1.ld").abs() < 0.01, "{j}");
        }
    }
}

/// The converter with 30 nH in front of the switch and 1 nF at its node. By hand 31 nH (with C2) and
/// 1.04 nF (with the diode at 24 V) ring at 28.0 MHz after the edge that rises. The run has steps of
/// 2.7 ns there, and the trapezoidal rule rings slower by (2 pi f h)^2 / 12 = 2 %: 27.4 MHz.
#[test]
fn a_ringing_is_named_and_damping_it_helps() {
    let deck = (BUCK.replace("Lh in d 5n", "Lh in d 30n\nCx sw 0 1n")).replace("470p", "1f");
    let damped = (deck.replace("Rsn sw sn 10", "Rsn sw sn 5")).replace("sn 0 1f", "sn 0 10n");
    let inside = (deck.replace(
        "Lh in",
        "X1 in sw g 0 stage\n.subckt stage in sw g gnd\nLh in",
    ))
    .replace(
        "S1 d sw g 0 swm\nD1 0 sw dm",
        "S1 d sw g gnd swm\nD1 gnd sw dm\n.ends",
    );
    let ask = "--explain dcin@27.5meg --parts none";
    let mut readings = Vec::new();
    // over the plane from the node, along the wires from the current
    for (deck, stray, source, edge) in [
        (&inside, "2p", "X1", "rising"),
        // I(S1) is below 0 while it conducts
        (&deck, "0.001p", "current of S1", "falling"),
        (&deck, "2p", "node sw (S1, D1)", "rising"),
        (&damped, "2p", "", ""),
    ] {
        let plan = plan("3m", "2u", &format!("sw = \"{stray}\""));
        let d = Dir::new(&format!("ring{}", readings.len()), deck, &plan);
        let (code, j) = json(&d, ask);
        assert_eq!(code, 0, "{j}");
        readings.push(num(&j, "reading"));
        let t = &j["in_time"];
        assert_eq!(t["what"] == "ringing", !source.is_empty(), "{j}");
        if source.is_empty() {
            continue;
        }
        assert!(
            t["source"].as_str().unwrap().contains(source) && t["edge"] == edge,
            "{j}"
        );
        near(num(t, "frequency"), 27.6e6, 0.5e6, "frequency");
        assert!(num(t, "without_db_calculated_from_curve") < -20.0, "{j}");
    }
    assert!(readings[3] < readings[2] - 20.0, "{readings:?}");
    let d = Dir::new("ringt", &deck, &plan("3m", "2u", "sw = \"2p\""));
    let (_, out, _) = d.emc(ask);
    let first = "in time: node sw (S1, D1): ringing after the rising edge at";
    assert!(
        out.contains(first) && out.contains("at least 6 dB lower"),
        "{out}"
    );
}
