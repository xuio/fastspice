//! RF immunity in the EMC plan (fs-cli `emc::tone`, `emc::tests::rf`): the voltage at the port is
//! that of the calibration, `.hb` and `.tran ... steady` agree within 1 % on three boards, each
//! board has a planted fault that is found and cured by a variant, and nothing that is in doubt
//! passes.

use std::path::PathBuf;
use std::process::Command;

use fs_spec::OutputTimeout as _;
use serde_json::Value as Json;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str, deck: &str, plan: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-emcrf-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("b.cir"), deck).unwrap();
        std::fs::write(d.join("a.toml"), plan.replace("rf_sensor.cir", "b.cir")).unwrap();
        Dir(d)
    }
    /// `fastspice emc a.toml ARGS`: exit code, stdout, stderr.
    fn emc(&self, args: &str) -> (i32, String, String) {
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["emc", "a.toml", "--no-ltspice-lib", "-j", "2"])
            .args(args.split_whitespace())
            .current_dir(&self.0)
            .output_timeout()
            .unwrap();
        let s = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (o.status.code().unwrap_or(-1), s(o.stdout), s(o.stderr))
    }
    fn json(&self) -> (i32, Json) {
        let (code, out, err) = self.emc("--json");
        let j = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
        (code, j)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        // FS_KEEP_DECKS=1: leave the files for a comparison with LTspice
        if std::env::var_os("FS_KEEP_DECKS").is_none() {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }
}

fn test<'a>(j: &'a Json, name: &str, variant: Option<&str>) -> &'a Json {
    let l = j["tests"].as_array().unwrap();
    (l.iter()
        .find(|t| t["test"] == name && t["variant"].as_str() == variant))
    .unwrap_or_else(|| panic!("{name} {variant:?}: {j}"))
}

/// Every criterion of `a` reads the same as in `b`, within `rel`.
fn same(j: &Json, a: &str, b: &str, rel: f64) {
    let rows = |n: &str| test(j, n, None)["rows"].as_array().unwrap().clone();
    for (x, y) in rows(a).iter().zip(&rows(b)) {
        let v = |r: &Json| r["reading"].as_f64().unwrap_or_else(|| panic!("{r}"));
        eprintln!("{a} / {b} {}: {:e} {:e}", x["criterion"], v(x), v(y));
        assert!((v(x) - v(y)).abs() <= rel * v(x).abs(), "{x}\n{y}");
        assert_eq!(x["word"], y["word"]);
    }
}

/// 150 ohm from the port to the plane: the calibration of the standard.
const JIG: &str = "* jig\nR1 a g 1m\nRz g 0 150\n.tran 0 1u\n.end\n";

#[test]
fn the_voltage_at_the_port_is_that_of_the_calibration() {
    for coupling in ["cdn", "em-clamp", "current-clamp"] {
        let plan = format!(
            "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.p]\nwires = [\"a\"]\nreturn = \
             \"g\"\noutside = []\n[pass.v]\nsignal = \"V(g)\"\npeak = 100\n\
             [test.conducted-rf]\ncoupling = \"{coupling}\"\nlevels = [3]\nfreq = [\"150k\", \
             \"10meg\", \"80meg\"]\n"
        );
        let d = Dir::new(coupling, JIG, &plan);
        let (code, j) = d.json();
        assert_eq!(code, 0, "{j}");
        // half the open-circuit voltage, at the peak of 80 % AM
        let want = 0.5 * 3.0 * std::f64::consts::SQRT_2 * 1.8;
        let got = test(&j, "conducted-rf", None)["rows"][0]["reading"].as_f64();
        let got = got.unwrap_or_else(|| panic!("{j}"));
        assert!((got / want - 1.0).abs() < 0.03, "{coupling}: {got} {want}");
    }
}

/// `n` wires with `ohm` each on one cable whose return is the plane.
fn cable(n: usize, ohm: f64, test: &str) -> (String, String) {
    let wires: Vec<String> = (0..n).map(|k| format!("w{k}")).collect();
    let loads: String = (wires.iter())
        .map(|w| format!("R{w} {w} 0 {ohm}\n"))
        .collect();
    let plan = format!(
        "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.p]\nwires = {wires:?}\noutside = \
         []\nreturn = \"plane\"\nkind = \"signal\"\n[pass.v]\nsignal = \"V(w0)\"\npeak = 20\n\
         [test.t]\n{test}\n"
    );
    (format!("* cable\n{loads}.tran 0 1u\n.end\n"), plan)
}

/// The clamp drives 150 ohm in all, whatever the number of wires: with 150 ohm at the far end
/// of every wire four inputs of 10 kohm read 15.7 V and passed.
#[test]
fn the_other_end_of_a_cable_of_many_wires() {
    for n in [1, 2, 4] {
        let tone =
            "type = \"conducted-rf\"\ncoupling = \"em-clamp\"\nlevels = [10]\nfreq = [\"10meg\"]";
        let (deck, plan) = cable(n, 10e3, tone);
        let (code, j) = Dir::new(&format!("ae{n}"), &deck, &plan).json();
        let r = 10e3 / n as f64;
        let want = 10.0 * std::f64::consts::SQRT_2 * 1.8 * r / (r + 150.0);
        let got = test(&j, "t", None)["rows"][0]["reading"].as_f64().unwrap();
        assert!((got / want - 1.0).abs() < 0.01, "{n}: {got} {want}");
        assert_eq!(code, 7, "{j}");
    }
}

/// Wires with equal loads are one wire with all the loads.
#[test]
fn wires_side_by_side_are_one_wire() {
    let rf = |c: &str| {
        format!(
            "type = \"conducted-rf\"\ncoupling = \"{c}\"\nlevels = [10]\nfreq = [\"1meg\", \"30meg\"]"
        )
    };
    let burst = "type = \"burst\"\nlevels = [500]\npulses = 1\nfar = { C = \"100p\" }";
    for (k, t) in [rf("em-clamp"), rf("current-clamp"), burst.into()]
        .iter()
        .enumerate()
    {
        for ohm in [50.0, 5e3] {
            let read = |n: usize| {
                let (deck, plan) = cable(n, ohm * n as f64, t);
                let (_, j) = Dir::new(&format!("side{k}-{n}"), &deck, &plan).json();
                let v = test(&j, "t", None)["rows"][0]["reading"].as_f64();
                v.unwrap_or_else(|| panic!("{j}"))
            };
            let (one, four) = (read(1), read(4));
            assert!((four / one - 1.0).abs() < 0.01, "{t} {ohm}: {one} {four}");
        }
    }
}

/// A tone with the frequency of a ripple on the supply meets it at its worst phase, in both ways of
/// computing it.
#[test]
fn a_tone_on_a_ripple_of_the_same_frequency() {
    let deck = "* ripple\nV1 vin 0 SINE(24 1 2k 0 0 200)\nR1 vin 0 100\n.tran 0 1m\n.end\n";
    for method in ["hb", "tran"] {
        let plan = format!(
            "deck = \"b.cir\"\n[port.dc]\nwires = [\"vin\"]\noutside = [\"V1\"]\n[pass.v]\nsignal = \
             \"V(vin)\"\npeak = 26.1\n[test.t]\ntype = \"differential-mode\"\nlevels = [1]\nfreq = \
             [2e3]\nmethod = \"{method}\"\n"
        );
        let (code, j) = Dir::new(&format!("ripple-{method}"), deck, &plan).json();
        let t = test(&j, "t", None);
        let got = t["rows"][0]["reading"].as_f64().unwrap_or(0.0);
        // 1 V and the tone behind 10 ohm || j 100 ohm (the coil) into 100 ohm
        let (coil, load) = (
            10.0 / fs_libm::hypot(1.0, 10.0),
            100.0 / fs_libm::hypot(109.901, 0.990),
        );
        let want = 24.0 + (1.0 + std::f64::consts::SQRT_2 * coil) * load;
        assert!((got - want).abs() < 0.01, "{method}: {got} {want}\n{j}");
        assert_eq!(code, 7, "{j}");
        let notes = t["notes"].to_string();
        assert!(notes.contains("the tone meets V1 (2000 Hz)"), "{notes}");
    }
}

/// A trap at the tone with 50 Hz of width lets the side lines of the modulation pass: the run with the held
/// peak reads next to nothing, the one with the real modulation 5.8 times the limit. That is no pass
/// Closed form: two lines of 0.4 x 2 V x sqrt(2) into 100 ohm, half of them at R2, for 0.1 s.
#[test]
fn a_second_method_over_the_limit_is_no_pass() {
    let deck = "* sideband\nV1 x 0 0\nL1 x y 1u Rser=0\nC1 x y 2.5330295910584444u\nR1 x y 10k\n\
                R2 y 0 50\n.tran 0 100u\n.end\n";
    let plan = |energy: &str| {
        format!(
            "deck = \"b.cir\"\n[port.a]\nwires = [\"x\"]\noutside = [\"V1\"]\n[pass.heat]\nsignal = \
             \"V(y)*V(y)/50\"\nenergy = \"{energy}\"\n[test.t]\ntype = \"differential-mode\"\nlevels = \
             [2]\nfreq = [\"100k\"]\nimpedance = 50\nmethod = \"hb\"\ndwell = \"100m\"\n\
             modulation = \"am\"\n"
        )
    };
    let (code, j) = Dir::new("sideband", deck, &plan("100u")).json();
    let t = test(&j, "t", None);
    assert_eq!(t["word"], "INCOMPLETE", "{j}");
    assert!(![0, 7].contains(&code), "{code}");
    let row = &t["rows"][0];
    let why = row["reason"].as_str().unwrap();
    assert!(
        why.contains("the second method breaks the limit") && why.contains("allowed 100 uJ"),
        "{why}"
    );
    assert!(row["passes_to"].is_null(), "{row}");
    // both below: a pass
    let (code, j) = Dir::new("sideband2", deck, &plan("1m")).json();
    assert_eq!(
        (code, &test(&j, "t", None)["word"]),
        (0, &Json::from("PASS")),
        "{j}"
    );
}

/// The same trap where the second method breaks the limit above the needed level: the levels below have to
/// stand it by both methods. The energy goes with the square: 578 uJ at 2 V, 144 at 1, 36 at 0.5.
#[test]
fn a_second_method_checks_the_needed_level() {
    let deck = "* sideband\nV1 x 0 0\nL1 x y 1u Rser=0\nC1 x y 2.5330295910584444u\nR1 x y 10k\n\
                R2 y 0 50\n.tran 0 100u\n.end\n";
    for (energy, needed, word, to) in [
        ("100u", 1.0, "INCOMPLETE", Json::Null),
        ("100u", 0.5, "PASS", Json::from(0.5)),
        ("200u", 0.5, "PASS", Json::from(1.0)),
        ("1m", 1.0, "PASS", Json::from(2.0)),
    ] {
        let plan = format!(
            "deck = \"b.cir\"\n[port.a]\nwires = [\"x\"]\noutside = [\"V1\"]\n[pass.heat]\nsignal = \
             \"V(y)*V(y)/50\"\nenergy = \"{energy}\"\n[test.t]\ntype = \"differential-mode\"\nlevels = \
             [0.5, 1, 2]\nneeded = {needed:?}\nfreq = [\"100k\"]\nimpedance = 50\nmethod = \
             \"hb\"\ndwell = \"100m\"\nmodulation = \"am\"\n"
        );
        let (_, j) = Dir::new(&format!("needed{energy}{needed}"), deck, &plan).json();
        let row = &test(&j, "t", None)["rows"][0];
        assert_eq!(
            (&row["word"], &row["passes_to"]),
            (&word.into(), &to),
            "{j}"
        );
        let why = row["reason"].as_str().unwrap_or("");
        assert_eq!(
            why.contains("the second method breaks the limit"),
            energy != "1m",
            "{why}"
        );
    }
}

/// Held at the peak of the modulation the output goes one way, with the modulation itself the other, over
/// a limit on that side: I = 1 mA (11.772 V^2 - 10.7059 V^4) into 1 kohm with 10 ms.
#[test]
fn a_second_method_over_the_limit_on_the_other_side_is_no_pass() {
    for (sign, min, max) in [("", -1.5, 0.5), ("-", -0.5, 1.5)] {
        let deck = format!(
            "* other side\nR1 x 0 150\nB1 0 y I={sign}1m*(11.772*V(x)**2+(-10.7059)*V(x)**4)\nR2 y 0 \
             1k\nC2 y 0 10u\n.tran 0 1u\n.end\n"
        );
        let plan = |min: f64, max: f64| {
            format!(
                "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.p]\nwires = [\"x\"]\noutside = \
                 []\nreturn = \"plane\"\n[pass.o]\nsignal = \"V(y)\"\nmin = {min:?}\nmax = \
                 {max:?}\n[test.t]\ntype = \"conducted-rf\"\nlevels = [1]\nfreq = [\"1meg\"]\n"
            )
        };
        let (code, j) = Dir::new(&format!("side{max}"), &deck, &plan(min, max)).json();
        let t = test(&j, "t", None);
        assert_eq!(t["word"], "INCOMPLETE", "{j}");
        assert!(![0, 7].contains(&code), "{code}");
        let why = t["rows"][0]["reason"].as_str().unwrap();
        assert!(why.contains("the second method breaks the limit"), "{why}");
        // room on both sides: a pass
        let (code, j) = Dir::new(&format!("side{max}w"), &deck, &plan(-1.5, 1.5)).json();
        assert_eq!(
            (code, &test(&j, "t", None)["word"]),
            (0, &Json::from("PASS")),
            "{j}"
        );
    }
}

/// A sensor on an unscreened cable. Fault: no filter in front of the clamp diodes, which rectify
/// the RF.
const SENSOR: &str = include_str!("../../../docs/examples/emc/rf_sensor.cir");
const SENSOR_PLAN: &str = include_str!("../../../docs/examples/emc/rf_sensor.toml");

/// An amplifier with a transistor behind a cable. Fault: its base-emitter diode rectifies the RF.
const AMPLIFIER: &str = "* amplifier\n\
    Vcc vcc 0 5\n\
    Vs s 0 1.7\n\
    Rs s in 600\n\
    Rb in b 100\n\
    Q1 c b e n1\n\
    Re e 0 1k\n\
    Ce e 0 100p\n\
    Rc vcc c 2k\n\
    Cc c 0 100p\n\
    .model n1 NPN(BF=150 IS=1e-14 RB=50 CJE=10p CJC=4p TF=0.4n)\n\
    .tran 0 50u\n\
    .end\n";

/// A balanced pair with a receiver and protection diodes, on a board with a supply cable. Fault:
/// the two lines are not alike.
const PAIR: &str = "* pair\n\
    Vcc vcc 0 5\n\
    Rcc vcc 0 1k\n\
    Vh h 0 1\n\
    Ra h dp 60\n\
    Rb dm 0 60\n\
    R1 dp mid 60\n\
    R2 dm mid 60\n\
    Cm mid 0 4.7n\n\
    D1 0 dp esd\n\
    D2 0 dm esd\n\
    Cx dp 0 470p\n\
    Gr 0 r dp dm 1m\n\
    Dr r 0 esd2\n\
    Rr r 0 10k\n\
    Cr r 0 10p\n\
    .model esd D(IS=1e-13 RS=1 CJO=2p BV=7)\n\
    .model esd2 D(IS=1e-12 RS=10 CJO=1p)\n\
    .tran 0 20u\n\
    .end\n";

/// The example up to 1.2 MHz: a run of `.tran` at 80 MHz has millions of steps.
fn low(plan: &str) -> String {
    assert!(plan.contains("\"80meg\""));
    plan.replace("\"80meg\"", "\"1200k\"")
}

fn both(kind: &str) -> String {
    ["hb", "tran"]
        .map(|m| format!("[test.{m}]\ntype = \"conducted-rf\"\nmethod = \"{m}\"\n{kind}"))
        .concat()
}

#[test]
fn a_sensor_whose_diodes_rectify() {
    let d = Dir::new("sensor", SENSOR, &low(SENSOR_PLAN));
    let (code, j) = d.json();
    assert_eq!(code, 7, "{j}");
    let t = test(&j, "rf", None);
    assert_eq!(t["word"], "FAIL", "{t}");
    assert_eq!(test(&j, "rf", Some("filter"))["word"], "PASS", "{j}");
    // the second method has run
    let notes = t["notes"].to_string();
    assert!(notes.contains("with .tran steady (run"), "{notes}");
    // every number of this test is from the text of the standard
    assert!(!notes.contains("UNCONFIRMED"), "{notes}");
    assert!(notes.contains("port supply ends in 150 ohm"), "{notes}");
}

fn sensor_both() -> String {
    let (head, rest) = SENSOR_PLAN.split_once("[test.rf]").unwrap();
    assert!(rest.contains("[variant"));
    head.to_string() + &both("ports = [\"sensor\"]\nlevels = [3]\nfreq = [\"1meg\", \"5meg\"]\n")
}

#[test]
fn two_ways_agree_on_the_sensor() {
    let d = Dir::new("sensor2", SENSOR, &sensor_both());
    let (_, j) = d.json();
    same(&j, "hb", "tran", 0.01);
}

#[test]
fn an_amplifier_that_rectifies() {
    let plan = "deck = \"b.cir\"\n[board]\nplane = { C = \"50p\" }\n[port.in]\nwires = \
        [\"in\"]\noutside = [\"Vs\", \"Rs\"]\nkind = \"signal\"\ncdn = \"cdn_af2\"\n[pass.out]\n\
        signal = \"V(c)\"\nshift = \"50m\"\n"
        .to_string()
        + &both("levels = [1]\nfreq = [\"2meg\", \"5meg\"]\n")
        + "[variant.cap]\nadd = [\"Cf in 0 100n\"]\n";
    let d = Dir::new("amp", AMPLIFIER, &plan);
    let (code, j) = d.json();
    assert_eq!(code, 7, "{j}");
    same(&j, "hb", "tran", 0.01);
    assert_eq!(test(&j, "hb", None)["word"], "FAIL", "{j}");
    assert_eq!(test(&j, "hb", Some("cap"))["word"], "PASS", "{j}");
}

#[test]
fn a_pair_that_is_not_balanced() {
    let plan = "deck = \"b.cir\"\n[board]\nplane = { C = \"100p\" }\n[port.bus]\nwires = [\"dp\", \
        \"dm\"]\noutside = [\"Vh\", \"Ra\", \"Rb\"]\nkind = \"signal\"\ncdn = \"cdn_t2\"\n\
        [port.supply]\nwires = [\"vcc\"]\noutside = [\"Vcc\"]\n\
        [pass.level]\nsignal = \"V(r)\"\nshift = \"5m\"\n"
        .to_string()
        + &both("ports = [\"bus\"]\nlevels = [10]\nfreq = [\"2meg\"]\n")
        + "[variant.even]\nadd = [\"Cy dm 0 470p\"]\n";
    let d = Dir::new("pair", PAIR, &plan);
    let (code, j) = d.json();
    assert_eq!(code, 7, "{j}");
    same(&j, "hb", "tran", 0.01);
    assert_eq!(test(&j, "hb", Some("even"))["word"], "PASS", "{j}");
    // the check with the real modulation needs more harmonics, and then it says something
    let notes = test(&j, "hb", None)["notes"].to_string();
    assert!(notes.contains("with the modulation (run"), "{notes}");
    let notices = j["notices"].to_string();
    assert!(!notices.contains("not checked by"), "{notices}");
}

/// A step-down stage with a switch: `.hb` cannot take it.
const SWITCHED: &str = "* switched\n\
    V1 vin 0 12\n\
    Cin vin 0 1u Rser=50m\n\
    S1 vin sw g 0 sw1\n\
    Vg g 0 PULSE(0 1 0 20n 20n 980n 2u)\n\
    D1 0 sw dd\n\
    L1 sw out 10u\n\
    C1 out 0 1u Rser=10m\n\
    R1 out 0 5\n\
    Rf out fb 100k\n\
    Df 0 fb dd\n\
    Rg fb 0 100k\n\
    .model sw1 SW(RON=50m ROFF=1meg VT=0.5 VH=-0.2)\n\
    .model dd D(IS=1e-9 RS=20m CJO=20p)\n\
    .tran 0 300u\n\
    .end\n";

/// An IGBT in the circuit: `.hb` refuses it, the test runs with `.tran ... steady`.
#[test]
fn an_igbt_goes_to_the_transient() {
    let deck = "* igbt stage\nV1 vin 0 24\nCin vin 0 1u Rser=50m\nRL vin c 100\nVG g 0 7\n\
        RG g gi 100\nZ1 c gi 0 ig\nRf c fb 100k\nRf2 fb 0 100k\n.model ig NIGBT(tau=1u)\n\
        .tran 0 300u\n.end\n";
    let plan = "deck = \"b.cir\"\n[board]\nplane = { C = \"100p\" }\n[port.in]\nwires = [\"vin\"]\n\
        outside = [\"V1\"]\n[pass.fb]\nsignal = \"V(fb)\"\nshift = \"50m\"\n[test.conducted-rf]\n\
        levels = [3]\nfreq = [\"1meg\"]\n";
    let d = Dir::new("igbt", deck, plan);
    let (code, out, err) = d.emc("--list");
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("steady because .hb: cannot take z1"), "{out}");
    let (code, j) = d.json();
    let t = test(&j, "conducted-rf", None);
    assert!(code == 0 && t["word"] == "PASS", "{code} {j}");
}

#[test]
fn a_circuit_that_hb_refuses() {
    let plan = "deck = \"b.cir\"\n[board]\nplane = { C = \"100p\" }\n[port.in]\nwires = [\"vin\"]\n\
        outside = [\"V1\"]\n[pass.fb]\nsignal = \"V(fb)\"\nshift = \"50m\"\n[test.conducted-rf]\n\
        levels = [3]\nfreq = [\"1meg\"]\nclock = \"500k\"\n";
    let d = Dir::new("switched", SWITCHED, plan);
    let (code, out, err) = d.emc("--list");
    assert_eq!(code, 0, "{out}{err}");
    assert!(
        out.contains("steady because .hb: cannot take ") && out.contains("time steps"),
        "{out}"
    );
    let (code, j) = d.json();
    assert_eq!(code, 0, "{j}");
    let notes = test(&j, "conducted-rf", None)["notes"].to_string();
    assert!(notes.contains("no second method"), "{notes}");
    // without the clock 27.12 MHz and 500 kHz + 1 Hz have no common period: no result, no pass
    let odd = plan
        .replace("clock = \"500k\"\n", "tail = \"100u\"\n")
        .replace("1meg", "1.0372931meg");
    let d = Dir::new("odd", SWITCHED, &odd);
    let (code, out, _) = d.emc("");
    assert_eq!(code, 8, "{out}");
    assert!(
        out.contains("INCOMPLETE") && out.contains("no early stop"),
        "{out}"
    );
}

#[test]
fn problems_are_named() {
    let base = sensor_both();
    for (from, to, want) in [
        (
            "\"cdn_af2\"",
            "\"cdn_t4\"",
            "has 4 lines, the port has 1 wires",
        ),
        ("\"cdn_af2\"", "\"cdn_x\"", "there is no cdn_x"),
        (
            "[\"1meg\", \"5meg\"]",
            "{ from = \"1meg\", stop = 3 }",
            "unknown key stop",
        ),
        (
            "[\"1meg\", \"5meg\"]",
            "{ from = \"1meg\", to = \"1k\" }",
            "freq: need",
        ),
        (
            "method = \"hb\"",
            "method = \"ac\"",
            "method: need \"hb\" or \"tran\"",
        ),
        (
            "method = \"hb\"",
            "other = \"usb\"",
            "other: need \"supply\"",
        ),
    ] {
        assert!(base.contains(from), "{from}");
        let d = Dir::new("bad", SENSOR, &base.replacen(from, to, 1));
        let (code, out, err) = d.emc("--list");
        assert!(code == 2 && err.contains(want), "{to}: {code} {out}{err}");
    }
    // a preset has no keys for this test: said, and the other tests of the plan go on
    for (from, to, want) in [
        ("cdn = \"cdn_af2\" ", "", "cdn is missing: which network"),
        (
            "shift = ",
            "after = \"1m\"\nshift = ",
            "there is no time after it",
        ),
    ] {
        assert!(base.contains(from), "{from}");
        let d = Dir::new("open", SENSOR, &base.replacen(from, to, 1));
        let (code, out, err) = d.emc("--list");
        assert!(code == 0 && err.is_empty(), "{to}: {code} {out}{err}");
        assert!(out.contains("NOT RUN: hb") && out.contains(want), "{out}");
    }
}

/// `find = "lowest"`, restart and the same bytes for every number of jobs, with the repeats and
/// checks in the journal.
#[test]
fn journal_and_search() {
    let d = Dir::new("journal", SENSOR, &low(SENSOR_PLAN));
    let (code, one, err) = d.emc("");
    assert_eq!(code, 7, "{one}{err}");
    let file = d.0.join("a.runs.jsonl");
    let all = std::fs::read_to_string(&file).unwrap();
    let n = all.lines().count() - 1;
    let half: Vec<&str> = all.lines().take(n / 2).collect();
    std::fs::write(&file, half.join("\n") + "\n").unwrap();
    let (_, two, err) = d.emc("-j 1");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), all, "{err}");
    let table = |s: &str| s.split("\n\n").take(2).collect::<String>();
    assert_eq!(table(&one), table(&two));
    // the last run is the check: it can be repeated and written as a deck
    let (code, out, err) = d.emc(&format!("--run {}", n - 1));
    assert_eq!(code, 0, "{out}{err}");
    let (code, out, err) = d.emc(&format!("--deck {}", n - 1));
    assert_eq!(code, 0, "{out}{err}");
}

/// A sensor input with a filter. Fault: it is too fast for a tone of 100 kHz.
const FILTER: &str = "* filter\n\
    Vs s 0 1.2\n\
    Rs s sig 1k\n\
    R1 sig adc 10k\n\
    C1 adc 0 100p\n\
    .tran 0 200u\n\
    .end\n";

const FILTER_PLAN: &str = "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.s]\nwires = \
    [\"sig\"]\noutside = [\"Vs\", \"Rs\"]\nkind = \"signal\"\n[pass.adc]\nsignal = \"V(adc)\"\n\
    min = 1.1\nmax = 1.3\n[test.common-mode]\nlevels = [1]\n";

#[test]
fn common_mode_up_to_150_khz() {
    // the voltage at the port: 50 ohm, then 200 ohm and 1 uF for each of two lines, into 150 ohm. The
    // level is full at 15 Hz and from 15 kHz on and a tenth of it from 150 Hz to 1.5 kHz
    for (freq, share) in [
        (150e3, 1.0),
        (15e3, 1.0),
        (6e3, 0.4),
        (1e3, 0.1),
        (50.0, 0.3),
    ] {
        let plan = format!(
            "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.p]\nwires = [\"a\"]\nreturn = \
             \"g\"\noutside = []\n[pass.v]\nsignal = \"V(g)\"\npeak = 100\n[test.common-mode]\n\
             levels = [10]\nfreq = [{freq}]\n"
        );
        let d = Dir::new("cmjig", JIG, &plan);
        let (code, j) = d.json();
        assert_eq!(code, 0, "{j}");
        let x = 1.0 / (2.0 * std::f64::consts::PI * freq * 2e-6);
        let want = 10.0 * std::f64::consts::SQRT_2 * share * 150.0 / fs_libm::hypot(300.0, x);
        let got = test(&j, "common-mode", None)["rows"][0]["reading"].as_f64();
        let got = got.unwrap_or_else(|| panic!("{j}"));
        assert!((got / want - 1.0).abs() < 1e-3, "{freq}: {got} {want}");
    }
    // found, and cured by a slower filter
    let plan = FILTER_PLAN.to_string()
        + "freq = [\"1k\", \"100k\", \"150k\"]\n[variant.slow]\nC1 = \"100n\"\n";
    let d = Dir::new("filter", FILTER, &plan);
    let (code, j) = d.json();
    assert_eq!(code, 7, "{j}");
    let t = test(&j, "common-mode", None);
    assert_eq!(t["word"], "FAIL", "{t}");
    assert!(
        t["notes"]
            .to_string()
            .contains("checked with .tran steady (run"),
        "{t}"
    );
    assert_eq!(test(&j, "common-mode", Some("slow"))["word"], "PASS", "{j}");
    // DC goes past the filter
    let plan = FILTER_PLAN.to_string() + "freq = [\"1k\"]\ndc = \"5m\"\n";
    let d = Dir::new(
        "dc",
        FILTER,
        &plan.replace("min = 1.1\nmax = 1.3", "shift = \"100m\""),
    );
    let (code, j) = d.json();
    assert_eq!(code, 7, "{j}");
    let row = &test(&j, "common-mode", None)["rows"][0];
    assert!(row["at"].to_string().contains("DC"), "{row}");
}

/// A supply input with a filter coil. Fault: nothing damps it.
const INPUT: &str = "* input filter\n\
    V1 vin 0 12\n\
    L1 vin a 10u\n\
    Rl a out 200m\n\
    C1 out 0 10u\n\
    R1 out 0 100\n\
    .tran 0 1m\n\
    .end\n";

const INPUT_PLAN: &str = "deck = \"b.cir\"\n[port.in]\nwires = [\"vin\"]\noutside = [\"V1\"]\n\
    [pass.out]\nsignal = \"V(out)\"\nmax = 14\n[test.differential-mode]\nlevels = [1]\n";

#[test]
fn differential_mode_meets_a_resonance() {
    let plan = INPUT_PLAN.to_string()
        + "impedance = \"1m\"\nfreq = [\"5k\", \"16k\", \"50k\"]\n[variant.damped]\nadd = [\"Rd out d 1\", \"Cd d 0 \
           100u\"]\n";
    let d = Dir::new("input", INPUT, &plan);
    let (code, j) = d.json();
    assert_eq!(code, 7, "{j}");
    let t = test(&j, "differential-mode", None);
    assert_eq!(t["word"], "FAIL", "{t}");
    // the resonance is a little below 16 kHz, 1 / (2 pi sqrt(L C)) = 15.9 kHz without the damping
    let at = t["rows"][0]["at"].to_string();
    assert!(at.contains("15.757 kHz, our own"), "{t}");
    assert_eq!(
        test(&j, "differential-mode", Some("damped"))["word"],
        "PASS",
        "{j}"
    );
    // the voltage at the port is the one of the level
    let plan = INPUT_PLAN.replace("V(out)\"\nmax = 14", "V(vin)\"\npeak = 100")
        + "impedance = \"1m\"\nfreq = [\"100k\"]\n";
    let d = Dir::new("dmjig", INPUT, &plan);
    let (_, j) = d.json();
    let got = test(&j, "differential-mode", None)["rows"][0]["reading"].as_f64();
    let coil = 10.0 / fs_libm::hypot(1.0, 10.0);
    let want = 12.0 + std::f64::consts::SQRT_2 * coil;
    assert!(
        (got.unwrap_or_else(|| panic!("{j}")) - want).abs() < 2e-3,
        "{j}"
    );
}

/// The numbered levels of the differential mode: the voltage falls from 9 to 95 kHz, straight in log-log, to a
/// fifth of the level, at level 4 to a half. A level in V stays what it is. 10 ohm into 1 Mohm.
#[test]
fn differential_mode_levels_of_the_standard() {
    let deck = "* t\nV1 in 0 0\nR1 in 0 1meg\n.tran 0 1m\n.end\n";
    let middle = fs_libm::sqrt(9e3 * 95e3);
    for (level, freq, volts) in [
        ("level = 3", 5e3, 12.0),
        ("level = 3", middle, 12.0 * fs_libm::sqrt(0.2)),
        ("level = 3", 120e3, 2.4),
        ("level = 4", 120e3, 10.0),
        ("levels = [12]", 120e3, 12.0),
    ] {
        let plan = format!(
            "deck = \"b.cir\"\n[port.p]\nwires = [\"in\"]\noutside = [\"V1\"]\n[pass.v]\nsignal = \
             \"V(in)\"\npeak = 100\n[test.differential-mode]\n{level}\nfreq = [{freq}]\nmethod = \
             \"hb\"\n"
        );
        let (code, j) = Dir::new("dmlevels", deck, &plan).json();
        assert_eq!(code, 0, "{j}");
        let coil = 10.0 / fs_libm::hypot(1.0, 10.0);
        let want = volts * std::f64::consts::SQRT_2 * coil;
        let got = test(&j, "differential-mode", None)["rows"][0]["reading"].as_f64();
        let got = got.unwrap_or_else(|| panic!("{j}"));
        assert!(
            (got / want - 1.0).abs() < 2e-3,
            "{level} {freq}: {got} {want}"
        );
    }
}

#[test]
fn problems_of_the_tests_up_to_150_khz() {
    for (deck, plan, want) in [
        (
            FILTER,
            format!("{FILTER_PLAN}profile = 3\n"),
            "profile: need true or false",
        ),
        (
            FILTER,
            format!("{FILTER_PLAN}dc = \"x\"\n"),
            "dc: need the time",
        ),
        (
            INPUT,
            format!("{INPUT_PLAN}impedance = 0\n"),
            "impedance: need ohm",
        ),
        (
            INPUT,
            INPUT_PLAN.replace("levels = [1]", "level = 5"),
            "level 5: there are 1, 2, 3, 4",
        ),
    ] {
        let d = Dir::new("bad2", deck, &plan);
        let (code, out, err) = d.emc("--list");
        assert!(code == 2 && err.contains(want), "{want}: {code} {out}{err}");
    }
    let plan = FILTER_PLAN.replace("common-mode", "differential-mode");
    let (_, out, _) = Dir::new("kind", FILTER, &plan).emc("--list");
    assert!(
        out.contains("only supply ports have a coupling network"),
        "{out}"
    );
}

/// Volts at the peak of the modulation for 1 V/m of a level.
const PEAK: f64 = 1.8 * std::f64::consts::SQRT_2;

fn reading(j: &Json) -> f64 {
    let r = &test(j, "radiated-rf", None)["rows"][0];
    r["reading"].as_f64().unwrap_or_else(|| panic!("{j}"))
}

#[test]
fn a_field_into_a_cable_is_that_of_the_solver() {
    use fs_emi::radiate::{Cable, FarEnd, Site};
    let cable = Cable {
        board: 0.16,
        length: 1.0,
        height: 0.8,
        drop: 0.0,
        radius: 1e-3,
        end: FarEnd::Open,
    };
    // the board's capacitance is a part of the antenna: it does not change the result
    for (plane, shield) in [
        ("\"direct\"", 1.0),
        ("{ C = \"20p\" }", 1.0),
        ("\"direct\"", 0.1),
    ] {
        for f in [30e6, 110e6, 700e6] {
            let plan = format!(
                "deck = \"b.cir\"\n[board]\nplane = {plane}\n[port.p]\nwires = [\"a\"]\nreturn = \
                 \"g\"\noutside = []\ncable = {{ length = 1, board = 0.16 }}\n[pass.v]\nsignal = \
                 \"V(g)\"\npeak = 100\n[test.radiated-rf]\nlevels = [3]\nfreq = [{f:e}]\n{}",
                if shield < 1.0 { "shielding = 20\n" } else { "" }
            );
            let d = Dir::new("antenna", JIG, &plan);
            let (code, j) = d.json();
            assert_eq!(code, 8, "an estimate has no verdict: {j}");
            assert_eq!(test(&j, "radiated-rf", None)["word"], "ESTIMATE", "{j}");
            let a = cable.solve(f, Site::FreeSpace).unwrap();
            let all = fs_libm::hypot(a.z.re + 150.0, a.z.im);
            let want = 3.0 * PEAK * shield * a.worst_pickup().0 * 150.0 / all;
            let got = reading(&j);
            eprintln!("cable {plane} {f:e} Hz: {got:e} V, solver {want:e} V");
            assert!(
                (got / want - 1.0).abs() < 1e-3,
                "{plane} {f:e}: {got} {want}"
            );
        }
    }
}

#[test]
fn a_field_onto_a_line_is_that_of_the_line_equations() {
    use fs_cli::emcnet::field::{Conductor, Line, Wave};
    // a wave along a line with its own impedance at both ends: 2 E h sin(kL) where it comes from,
    // nothing at the other end
    for (azimuth, part) in [(180.0, 1.0), (0.0, 0.0)] {
        let line = Line {
            length: 0.3,
            height: 1e-3,
            conductor: Conductor::Trace { width: 2e-3 },
            wave: Wave {
                azimuth,
                elevation: 0.0,
                vertical: true,
            },
        };
        let z = line.z0();
        let deck = format!("* line\nRz a 0 {z}\nRf a 0 {z}\n.tran 0 1u\n.end\n");
        let plan = format!(
            "deck = \"b.cir\"\n[port.p]\nwires = [\"a\"]\noutside = [\"Rf\"]\nline = {{ length = \
             0.3, height = 1e-3, width = 2e-3 }}\n[pass.v]\nsignal = \"V(a)\"\npeak = 100\n\
             [test.radiated-rf]\nlevels = [10]\nfreq = [\"100meg\"]\nwaves = [{{ azimuth = \
             {azimuth}, pol = \"v\" }}]\n"
        );
        let d = Dir::new("line", &deck, &plan);
        let (code, j) = d.json();
        assert_eq!(code, 8, "{j}");
        let kl = 2.0 * std::f64::consts::PI * 100e6 * 0.3 / 299_792_458.0;
        let full = 10.0 * PEAK * 2e-3 * fs_libm::sin(kl);
        let got = reading(&j);
        eprintln!("line from {azimuth}: {got:e} V, {:e} V", part * full);
        assert!((got - part * full).abs() < 0.01 * full, "{got} {full}");
    }
}

/// The sensor with its cable in a field: the clamp diodes rectify, the filter cures it.
#[test]
fn a_sensor_in_a_field() {
    let (head, _) = SENSOR_PLAN.split_once("[test.rf]").unwrap();
    let plan = head.replace(
        "kind = \"signal\"\n",
        "kind = \"signal\"\ncable = { length = 1, board = 0.16 }\n",
    ) + "[test.field]\ntype = \"radiated-rf\"\nports = [\"sensor\"]\nlevels = [18]\nfreq = \
         [\"60meg\", \"100meg\"]\nmodulation = \"none\"\n[variant.filter]\nadd = [\"Cf sig 0 100n\"]\n";
    // faster parts, so that the run of .tran at 100 MHz stays short
    let mut deck = SENSOR.to_string();
    for (from, to) in [
        ("C1 adc 0 1n", "C1 adc 0 50p"),
        ("Cv vdd 0 1u", "Cv vdd 0 100n"),
        (".tran 0 200u", ".tran 0 6u"),
    ] {
        assert!(deck.contains(from), "{from}");
        deck = deck.replace(from, to);
    }
    assert!(plan.contains("cable"));
    let d = Dir::new("field", &deck, &plan);
    let (code, j) = d.json();
    assert_eq!(code, 8, "{j}");
    let t = test(&j, "field", None);
    assert_eq!(t["word"], "ESTIMATE", "{t}");
    let shift = |v| test(&j, "field", v)["rows"][0]["reading"].as_f64().unwrap();
    let (bad, good) = (shift(None), shift(Some("filter")));
    assert!(bad > 0.02 && good < 1e-3, "{bad} {good}");
    let notes = t["notes"].to_string();
    assert!(notes.contains("checked with .tran steady (run"), "{j}");
    assert!(notes.contains("splits evenly"), "{notes}");
    assert!(notes.contains("geometry error about 7 dB"), "{notes}");
    assert!(notes.contains("loops on the board"), "{notes}");
    // a screen takes the current
    let d = Dir::new(
        "screen",
        &deck,
        &plan.replace("board = 0.16", "board = 0.16, screen = true"),
    );
    let (_, j) = d.json();
    let t = test(&j, "field", None);
    assert!(t["rows"][0]["reading"].as_f64().unwrap() < 1e-6, "{t}");
    assert!(t["notes"].to_string().contains("transfer impedance"), "{t}");
}

#[test]
fn problems_of_the_radiated_estimate() {
    let plan = |port: &str, test: &str| {
        format!(
            "deck = \"b.cir\"\n[port.p]\nwires = [\"a\"]\nreturn = \"g\"\noutside = []\n{port}\n\
             [pass.v]\nsignal = \"V(g)\"\npeak = 100\n[test.radiated-rf]\nlevels = [3]\n{test}\n"
        )
    };
    let cable = "cable = { length = 1, board = 0.16 }";
    for (port, test, want) in [
        ("cable = { length = 1 }", "", "cable.board is missing"),
        (
            "cable = { length = 9, board = 0.1 }",
            "",
            "cable length = 9 m",
        ),
        ("cable = { len = 1, board = 0.1 }", "", "unknown key len"),
        (cable, "freq = [\"20meg\"]", "only from 30 MHz to 1 GHz"),
        (cable, "freq = [\"2g\"]", "only from 30 MHz to 1 GHz"),
        (cable, "shielding = \"x\"", "shielding"),
        (
            "cable = { length = 1, board = 0.1, pair = 1 }",
            "",
            "pair: need 10 to 1000 ohm",
        ),
        (
            cable,
            "freq = [\"2e8\"]\nshielding = { freq = [3e8, 1e9], db = [30, 10] }",
            "shielding: no value at 200 MHz",
        ),
        ("line = { length = 1, height = 0.05 }", "", "need radius"),
        (
            "line = { length = 1, height = 0.05, radius = 1e-3 }",
            "freq = [\"900meg\"]",
            "1/10 of the wavelength",
        ),
    ] {
        let d = Dir::new("bad3", JIG, &plan(port, test));
        let (code, out, err) = d.emc("--list");
        assert!(code == 2 && err.contains(want), "{want}: {code} {out}{err}");
    }
    let (_, out, err) = Dir::new("bare", JIG, &plan("", "")).emc("--list");
    assert!(
        out.contains("NOT RUN: radiated-rf") && out.contains("says nothing about its wiring"),
        "{out}{err}"
    );
}
