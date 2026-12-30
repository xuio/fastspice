//! `fastspice emc --explain` for a test that fails: boards that are built so that the answer is known, and
//! the cases without an answer.

use serde_json::Value as Json;

#[allow(dead_code)] // the numbers of emission tests
mod emc_dir;
use emc_dir::{Dir, near};

const BURST: &str = "tail = \"20u\"\nlevels = [2000]\npolarity = \"both\"\n";

fn plan(strays: &str, pass: &str, test: &str) -> String {
    format!(
        "deck = \"b.cir\"\n[board]\nplane = {{ C = \"100p\" }}\nstrays = {{ {strays} }}\n[port.dcin]\n\
         wires = [\"vin\"]\noutside = [\"Vin\"]\n[pass.output]\nsignal = \"V(out)\"\n{pass}\n[test.burst]\n\
         pulses = 2\n{test}"
    )
}

/// Exit code, JSON, and the lines.
fn explain(d: &Dir, args: &str) -> (i32, Json, Vec<String>) {
    let (code, out, err) = d.emc(&format!("--explain {args} --json"));
    let j: Json = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
    let lines = j["lines"].as_array().unwrap().iter();
    let lines = lines.map(|l| l.as_str().unwrap().to_string()).collect();
    (code, j, lines)
}

fn has(l: &[String], starts: &str, holds: &str) {
    let ok = |l: &String| l.starts_with(starts) && l.contains(holds);
    assert!(l.iter().any(ok), "no {starts} .. {holds}: {l:#?}");
}

/// The voltage in the line after the one that starts with `part`.
fn held(l: &[String], part: &str) -> f64 {
    let i = l.iter().position(|l| l.starts_with(part)).unwrap();
    let words: Vec<&str> = l[i + 1].split_whitespace().collect();
    let units = [("V,", 1.0), ("mV,", 1e-3), ("uV,", 1e-6)];
    let of = |w: &[&str]| Some(w[0].parse::<f64>().ok()? * units.iter().find(|u| u.0 == w[1])?.1);
    words.windows(2).find_map(of).unwrap()
}

/// The enable line trips the comparator Bc, that opens the supply switch S1; the clamp D7 beside it only
/// limits the voltage.
const CHAIN: &str = "* chain
Vin vin 0 12
Cin vin 0 10u Rser=20m
R3 vin en 100k
R4 en 0 22k
Cen en 0 5p
D7 en v5 clamp
B5 v5 0 V=5
Bc g 0 V=5*u(V(en)-1.2)
Rg g gd 1k
Cg gd 0 100p
S1 vin out gd 0 swm
Co out 0 1u
Rl out 0 20
.model swm SW(Ron=50m Roff=1meg Vt=2.5 Vh=-0.5)
.model clamp D(IS=1e-12 RS=2 CJO=2p)
.tran 0 100u
.end
";

#[test]
fn the_first_of_a_chain_and_the_way_to_it() {
    let d = Dir::new("chain", CHAIN, &plan("en = \"2p\"", "min = 11.7", BURST));
    let (code, j, l) = explain(&d, "dcin --html p.html");
    assert_eq!(
        (code, &j["parts"]),
        (0, &serde_json::json!(["Bc"])),
        "{l:#?}"
    );
    assert_eq!(l[0], "Bc reacts first");
    near(j["reading"].as_f64().unwrap(), 11.42, 0.02, "V(out)");
    // without a comparator that trips the switch stays on: 12 V over 50 mohm and 20 ohm, less the ripple
    near(held(&l, "reacts first  Bc"), 11.95, 0.02, "Bc held back");
    near(held(&l, "follows       S1"), 11.95, 0.02, "S1 held back");
    near(held(&l, "also reacts   D7"), 11.51, 0.02, "D7 held back");
    has(&l, "reacts first", "its output goes from 5 V to 0 V");
    has(&l, "way ", "outside > stray en 401");
    has(&l, "way ", "mA > en > D7 401 mA > v5 > B5 401 mA > ground");
    has(
        &l,
        "              without stray en: V(out) 11.95 V",
        "passes",
    );
    // twice the divider or the capacitor: real runs of the board
    has(&l, "  R3 ", "the board fails without the disturbance");
    has(&l, "  Cen ", "V(out) 11.18 V, fails");
    has(&l, "not judged: none", "");
    has(&l, "judged: ", "D7, Bc, S1");
    assert_eq!(l.last().unwrap(), "holds for the circuit as modelled");
    let page = std::fs::read_to_string(d.0.join("p.html")).unwrap();
    assert!(page.contains("<li>Bc reacts first</li>"));
    // the level can be named, and the parts to double
    let (code, _, l) = explain(&d, "dcin@2000 --parts Rg");
    assert_eq!((code, l[0].as_str()), (0, "Bc reacts first"));
    has(&l, "  Rg ", "fails");
    assert!(!l.iter().any(|l| l.starts_with("  Cen")), "{l:#?}");
    let (code, out, err) = d.emc("--explain dcin@1000");
    assert_eq!((code, &*out), (1, ""));
    assert!(
        err.contains("nothing to explain: no run of this test fails"),
        "{err}"
    );
}

/// The output falls only when both supervisors trip.
const BOTH: &str = "* both
Vin vin 0 12
Cin vin 0 10u Rser=20m
Ra vin ea 100k
Rb ea 0 22k
Rc vin eb 100k
Rd eb 0 27k
B1 ga 0 V=u(1.2-V(ea))
B2 gb 0 V=u(1.2-V(eb))
B3 o 0 V=5*(1-V(ga)*V(gb))
R1 o out 1k
C1 out 0 10p
.tran 0 100u
.end
";

#[test]
fn two_parts_are_needed() {
    let p = plan("ea = \"2p\", eb = \"2p\"", "min = 4", BURST);
    let (code, j, l) = explain(&Dir::new("both", BOTH, &p), "dcin");
    assert_eq!(
        (code, &j["parts"]),
        (0, &serde_json::json!(["B1", "B2"])),
        "{l:#?}"
    );
    assert_eq!(l[0], "B1 and B2 have to react, one is not enough");
    for part in ["needed        B1", "needed        B2", "follows       B3"] {
        near(held(&l, part), 5.0, 0.01, part);
    }
}

/// S1 and D1 of a step-down converter switch all the time; Bg opens S1 for as long as the enable line is
/// low.
fn converter(gate: &str) -> String {
    format!(
        "* converter
Vin vin 0 12
Cin vin 0 10u Rser=20m
R3 vin en 100k
R4 en 0 22k
Vc ck 0 PULSE(0 1 0 10n 10n 0.8u 2u)
{gate}
S1 vin sw g 0 swm
D1 0 sw dm
L1 sw out 22u Rser=50m
C1 out 0 4.7u Rser=5m
Rl out 0 5
.model swm SW(Ron=50m Roff=1meg Vt=.5 Vh=-.1)
.model dm D(IS=1u RS=30m CJO=200p)
.tran 0 300u
.end
"
    )
}

#[test]
fn a_part_that_switches_by_itself_is_not_judged() {
    let p = plan("en = \"2p\"", "shift = \"50m\"", BURST);
    let d = Dir::new("sw", &converter("Bg g 0 V=V(ck)*u(V(en)-1.2)"), &p);
    let (code, j, l) = explain(&d, "dcin");
    assert_eq!(
        (code, &j["parts"]),
        (0, &serde_json::json!(["Bg"])),
        "{l:#?}"
    );
    has(&l, "not judged, switches by itself: S1, D1", "");
    has(&l, "judged: Bg", "");
    // nothing but the switch and the diode: no answer, and no "no part has to react"
    let p = plan("sw = \"20p\"", "shift = \"50m\"", BURST);
    let d = Dir::new("none", &converter("Rg ck g 1"), &p);
    let (code, j, l) = explain(&d, "dcin");
    assert_eq!((code, &j["parts"]), (8, &serde_json::json!([])), "{l:#?}");
    assert_eq!(l[0], "not found: no part could be judged");
    // the pulse is over when the output is highest
    has(
        &l,
        "way ",
        "not found: the largest current comes from the board: ground > D1",
    );
}

/// Two equal diodes at the input of a sensor: with one of them the shift is almost the same.
const TWO: &str = "* two
Vs s 0 1.2
Rs s sig 1k
D1 0 sig clamp
D2 0 sig clamp
R1 sig adc 10k
C1 adc 0 1n
Vdd vsup 0 3.3
Rl vsup 0 1k
.model clamp D(IS=1e-12 RS=2 CJO=2p)
.tran 0 200u
.end
";

const TONE: &str = "deck = \"b.cir\"\n[board]\nplane = { C = \"50p\" }\n[port.sensor]\nwires = [\"sig\"]\n\
                    outside = [\"Vs\", \"Rs\"]\nkind = \"signal\"\ncdn = \"cdn_af2\"\n[port.supply]\nwires = [\"vsup\"]\n\
                    outside = [\"Vdd\"]\n[pass.reading]\n\
                    signal = \"V(adc)\"\nshift = \"20m\"\n[test.rf]\ntype = \"conducted-rf\"\n\
                    ports = [\"sensor\"]\nfreq = [\"1meg\"]\nlevels = [3]\n";

#[test]
fn a_tone_and_two_parts_that_are_each_enough() {
    // computed by .hb in the plan, and by .tran
    for method in ["", "method = \"tran\"\n"] {
        let d = Dir::new("two", TWO, &(TONE.to_string() + method));
        let (code, j, l) = explain(&d, "sensor");
        let mut parts: Vec<&str> = (j["parts"].as_array().unwrap().iter())
            .map(|p| p.as_str().unwrap())
            .collect();
        parts.sort_unstable();
        assert_eq!((code, &parts[..]), (0, &["D1", "D2"][..]), "{l:#?}");
        assert!(l[0].ends_with("react, each alone is enough"));
        // the same as with one of them really taken out
        let one = Dir::new(
            "one",
            &TWO.replace("D2 0 sig clamp\n", ""),
            &(TONE.to_string() + method),
        );
        let (_, alone, _) = explain(&one, "sensor");
        let alone = alone["reading"].as_f64().unwrap();
        near(held(&l, "enough alone  D1"), alone, 2e-3, "D1 held back");
        near(held(&l, "enough alone  D2"), alone, 2e-3, "D2 held back");
    }
}

#[test]
fn no_part_reacts() {
    // the comparator is not in the way of the enable line itself
    let p = plan("en = \"2p\"", "min = 11.7", BURST)
        .replace("V(out)\"\nmin = 11.7", "V(en)\"\nmin = 1.2");
    let (code, j, l) = explain(&Dir::new("lin", CHAIN, &p), "dcin");
    assert_eq!((code, &j["parts"]), (0, &serde_json::json!([])), "{l:#?}");
    assert!(l[0].starts_with("no part has to react: ") && l[0].contains("gets to V(en) over"));
    has(&l, "way ", "outside > stray en");
    // two kinds of tests at the port: the user chooses
    let two =
        p + "[test.emi]\ntype = \"conducted-emission\"\nlimits = \"cispr32b\"\nperiod = \"1u\"\n";
    let (code, _, err) = Dir::new("two", CHAIN, &two).emc("--explain dcin");
    assert_eq!(code, 2);
    assert!(
        err.contains("several tests at this port (burst, emi); choose with --only"),
        "{err}"
    );
}

/// The example of the guide at the level that fails: the tone settles so slowly that the plan computes the
/// settled state, and the run with the board at rest beside it ends before.
#[test]
fn a_failure_that_has_not_settled_is_explained() {
    let deck = include_str!("../../../docs/examples/emc/rf_sensor.cir");
    let plan = include_str!("../../../docs/examples/emc/rf_sensor.toml");
    let new = [
        ("deck = \"rf_sensor.cir\"", "deck = \"b.cir\""),
        (
            "freq = { from = \"150k\", to = \"80meg\", step = \"100%\" }",
            "freq = [\"80meg\"]",
        ),
        ("levels = [1, 3, 10]", "levels = [1.25]"),
        ("needed = 3\nfind = \"lowest\"\n", ""),
    ];
    let plan = new.iter().fold(plan.to_string(), |p, (from, to)| {
        assert!(p.contains(from), "{from}");
        p.replace(from, to)
    });
    let (code, j, l) = explain(&Dir::new("slow", deck, &plan), "sensor --parts none");
    assert_eq!(
        (code, &j["parts"]),
        (0, &serde_json::json!(["D1"])),
        "{l:#?}"
    );
    near(
        j["reading"].as_f64().unwrap(),
        28.29e-3,
        1e-4,
        "the settled shift",
    );
    has(
        &l,
        "beside the board at rest: shift of V(adc) 27.",
        "still fails",
    );
    assert!(held(&l, "reacts first  D1") < 1e-3, "{l:#?}");
    assert!(held(&l, "also reacts   D2") > 20e-3, "{l:#?}");
}
