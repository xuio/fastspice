//! Pulses, supply dips and magnetic fields in the EMC test plan (fs-cli `emc/tests/`): what
//! arrives at a calibration load is what the standard and the self-tests of the networks say
//! (`e2e_networks`), a board with a planted fault fails and a variant cures it, and wrong plans
//! are named.

mod common;

use std::path::PathBuf;
use std::process::Command;

use fs_cli::emcnet::find;
use fs_spec::OutputTimeout as _;
use serde_json::Value as Json;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str, deck: &str, plan: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-emcp-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        let d = Dir(d);
        d.put("b.cir", deck);
        d.put("a.toml", plan);
        d
    }
    fn put(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }
    /// `fastspice ARGS`: exit code, stdout, stderr.
    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(args)
            .arg("--no-ltspice-lib")
            .current_dir(&self.0)
            .output_timeout()
            .unwrap();
        let s = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (o.status.code().unwrap_or(-1), s(o.stdout), s(o.stderr))
    }
    fn json(&self) -> Json {
        let (_, out, err) = self.run(&["emc", "a.toml", "--json"]);
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"))
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        // FS_KEEP_DECKS=1: for a comparison with LTspice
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

fn near(what: &str, x: f64, want: f64, rel: f64) {
    eprintln!("{what}: {x:.5e} (wanted {want:.5e})");
    assert!(
        (x - want).abs() <= rel * want.abs(),
        "{what}: {x:.5e}, wanted {want:.5e} +-{} %",
        rel * 100.0
    );
}

/// The peak current of `part` in A over the runs of a test.
fn peak(t: &Json, part: &str) -> f64 {
    let l = t["stress"].as_array().unwrap();
    let s = l.iter().find(|s| s["part"] == part);
    s.unwrap_or_else(|| panic!("{part}: {t}"))["peak"]
        .as_f64()
        .unwrap()
}

/// The reading of the first criterion.
fn reading(t: &Json) -> f64 {
    let r = &t["rows"][0]["reading"];
    r.as_f64().unwrap_or_else(|| panic!("no reading: {t}"))
}

// ---------------------------------------------------------------------------------------------
// what arrives

/// One load per port; the ground plane is node 0.
const LOADS: &str = "* calibration loads
Re esd 0 2
Rb1 b1 0 100
Rb2 b2 0 100
Vb b1 b2 0
Rs s1 s2 10m
Rs2 s2 0 1m
Vs s1 s2 0
Rd1 d1 0 10m
Rd2 d2 0 10m
Vd d1 d2 0
Rt1 t1 0 1m
Rt2 t2 0 100k
Rtx t1 t2 1g
.tran 0 1u
.end
";
const LOADS_PLAN: &str = r#"deck = "b.cir"
[board]
plane = "direct"
[port.esd]
wires = ["esd"]
outside = []
[port.burst]
wires = ["b1"]
return = "b2"
outside = ["Vb"]
[port.surge]
wires = ["s1"]
return = "s2"
outside = ["Vs"]
[port.damped]
wires = ["d1"]
return = "d2"
outside = ["Vd"]
[port.line]
wires = ["t1", "t2"]
outside = ["Rtx"]
kind = "telecom"
[pass.any]
signal = "I(Re)"
peak = 1e6
[test.esd]
ports = ["esd"]
level = 2
[test.air]
type = "esd-air"
ports = ["esd"]
level = 2
[test.burst]
ports = ["burst"]
levels = [2000]
pulses = 1
[test.pair]
type = "surge"
ports = ["surge"]
coupling = "line-line"
level = 3
[test.ground]
type = "surge"
ports = ["surge"]
coupling = "line-ground"
levels = [1000]
[test.ring]
type = "ring-wave"
ports = ["surge"]
coupling = "line-line"
levels = [1000]
[test.ringg]
type = "ring-wave"
ports = ["surge"]
coupling = "line-ground"
impedance = 30
levels = [1000]
[test.slow]
type = "damped-oscillation"
ports = ["damped"]
levels = [1000]
[test.fast]
type = "damped-oscillation"
ports = ["damped"]
freq = ["3meg", "10meg", "30meg"]
levels = [1000]
[test.slowll]
type = "damped-oscillation"
ports = ["surge"]
coupling = "line-line"
levels = [1000]
[test.telecom]
type = "surge"
ports = ["line"]
levels = [1000]
"#;

#[test]
fn calibration_loads_get_the_pulse_of_the_standard() {
    let d = Dir::new("loads", LOADS, LOADS_PLAN);
    let j = d.json();
    let p = |t: &str, part: &str| peak(test(&j, t, None), part);
    // 15 A at 4 kV (Table 3), 2 kV open / (50 + 50) ohm in two loads, 2 ohm, 12 ohm (Table 6)
    near("esd", p("esd", "re"), 15.0, 0.03);
    assert!(p("air", "re") < 15.0);
    near("burst", p("burst", "rb1"), 10.0, 0.05);
    near("surge between the lines", p("pair", "rs"), 500.0, 0.10);
    near("surge to ground", p("ground", "rs"), 1e3 / 12.0, 0.10);
    near("ring wave", p("ring", "rs"), 1e3 / 12.0, 0.03);
    near("ring wave to ground", p("ringg", "rs"), 1e3 / 30.0, 0.03);
    // 200 and 50 ohm, half into each line
    near("slow wave", p("slow", "rd1"), 2.5, 0.03);
    near("fast wave", p("fast", "rd1"), 10.0, 0.03);
    near("slow wave between the lines", p("slowll", "rs"), 5.0, 0.03);
    // one wire shorted: 15 + 25 ohm
    near("10/700 us", p("telecom", "rt1"), 25.0, 0.10);
    // an estimate has no verdict, whatever the board does
    let air = test(&j, "air", None);
    assert_eq!(
        (air["word"].as_str(), air["rows"][0]["word"].as_str()),
        (Some("ESTIMATE"), Some("ESTIMATE")),
        "{air}"
    );
    assert_eq!(test(&j, "pair", None)["needed"], 1000.0);
}

/// The surge into a shield comes through 18 uF, so the generator is no load for what stands on the shield:
/// 0.1 A into 100 ohm stay 10 V. The 2 ohm alone pulled them to 0.2 V.
#[test]
fn the_surge_into_a_shield_has_its_capacitor() {
    let deck = "* shield\nI1 0 sh 0.1\nR1 sh 0 100\nR2 a sh 1k\n.tran 0 1u\n.end\n";
    let plan = "deck = \"b.cir\"\n[board]\nground = \"sh\"\n[port.usb]\nwires = \
                [\"a\"]\nreturn = \"sh\"\noutside = []\nkind = \"signal\"\n[pass.v]\nsignal = \
                \"I(R1)\"\npeak = 1\n[test.surge]\ncoupling = \"shield\"\nlevels = [1]\npolarity = \
                \"+\"\n";
    let j = Dir::new("shield", deck, plan).json();
    near("shield", reading(test(&j, "surge", None)), 0.11, 0.05);
}

/// The largest |V(node)| of a deck run by itself.
fn alone(d: &Dir, name: &str, deck: &str, node: &str) -> f64 {
    d.put(&format!("{name}.cir"), deck);
    let (code, out, err) = d.run(&["-b", &format!("{name}.cir")]);
    assert_eq!(code, 0, "{out}{err}");
    let raw = std::fs::read(d.0.join(format!("{name}.raw"))).unwrap();
    let p = fs_out::raw::read_raw(&raw).unwrap().plots.remove(0);
    let v = common::real(&p, node);
    v.iter().fold(0.0, |a, x| fs_spec::fmax(a, x.abs()))
}

/// The clamp of the plan against the same circuit written by hand from `fastspice networks`.
#[test]
fn the_clamp_is_the_one_of_the_library() {
    let deck = "* signal line\nR1 w1 0 100\nR2 w2 0 100\nRf w1 w2 1m\n.tran 0 1u\n.end\n";
    let plan = r#"deck = "b.cir"
[board]
plane = "direct"
[port.io]
wires = ["w1"]
return = "w2"
outside = ["Rf"]
kind = "signal"
[pass.w]
signal = "V(w1)"
peak = 1e6
[test.burst]
levels = [2000]
pulses = 1
far = "direct"
clamp_C = "200p"
"#;
    let d = Dir::new("clamp", deck, plan);
    let j = d.json();
    let t = test(&j, "burst", None);
    let sub = |n: &str| find(n).unwrap().subckt();
    let hand = format!(
        "* by hand\n{}{}Xg src 0 gen_burst_pulse level=2000 t0=1u\nXc w1 w2 f1 f2 0 src \
         burst_clamp_2 cc=200p\nR1 w1 0 100\nR2 w2 0 100\nRf f1 f2 1m\nVf f2 0 0\n.tran 0 1.5u 0 \
         0.2n\n.end\n",
        sub("gen_burst_pulse"),
        sub("burst_clamp_2")
    );
    let want = alone(&d, "hand", &hand, "v(w1)");
    near("clamp", reading(t), want, 0.02);
    assert!(want > 300.0, "{want}");
    let notes = t["notes"].to_string();
    assert!(!notes.contains("own choice"), "{notes}");
}

/// 24 V DC and 230 V AC; two loops of 1 cm2 x 100.
const SUPPLIES: &str = "* supplies
V1 vin 0 24
R1 vin 0 24
Vm l n SINE(0 325 50)
Rm l n 100
Rn n 0 1meg
Rl a 0 1k
Ra a 0 1m
Ri p q 1k
Ci q 0 1u
Rp p 0 1m
.tran 0 1m
.end
";
const SUPPLIES_PLAN: &str = r#"deck = "b.cir"
[port.dc]
wires = ["vin"]
outside = ["V1"]
[port.ac]
wires = ["l", "n"]
outside = ["Vm"]
mains = 50
[pass.dc]
signal = "24-V(vin)"
peak = 1e3
[pass.ac]
signal = "V(l,n)-V(l_emc,n_emc)"
peak = 1e3
[pass.loop]
signal = "I(Rl)"
peak = 1
[pass.pulse]
signal = "V(q)"
peak = 1
[test.down]
type = "dc-dips"
ports = ["dc"]
levels = [40]
duration = "1m"
pass = ["dc"]
[test.up]
type = "dc-dips"
ports = ["dc"]
levels = [20]
duration = "1m"
fall = "0.2m"
rise = "0.2m"
up = true
pass = ["dc"]
[test.open]
type = "dc-dips"
ports = ["dc"]
levels = [100]
duration = ["1m", "3m"]
open = true
pass = ["dc"]
[test.crest]
type = "dips"
ports = ["ac"]
levels = [100]
duration = "100u"
phases = [90]
pass = ["ac"]
[test.zero]
type = "dips"
ports = ["ac"]
levels = [100]
duration = "100u"
phases = [0]
pass = ["ac"]
[test.row]
type = "dips"
ports = ["ac"]
level = 1
pass = ["ac"]
[test.hum]
type = "magnetic-field"
loops = [{ part = "Rl", area = 1e-2 }]
level = 5
freq = 50
pass = ["loop"]
[test.pulse]
type = "impulse-field"
loops = [{ part = "Ri", area = "1m", turns = 10 }]
level = 5
pass = ["pulse"]
"#;

#[test]
fn dips_and_fields_have_their_size() {
    // the criteria of the dips read nodes that only their own set-ups have
    let d = Dir::new("supplies", SUPPLIES, SUPPLIES_PLAN);
    let j = d.json();
    let r = |t: &str| reading(test(&j, t, None));
    near("dip by 40 %", r("down"), 9.6, 1e-3);
    near("rise by 20 %", r("up"), 4.8, 1e-3);
    near("wire open", r("open"), 24.0, 1e-3);
    // from the crest on, and from the zero crossing on
    near("dip at 90 deg", r("crest"), 325.0, 2e-3);
    let sin = 325.0 * fs_libm::sin(2.0 * std::f64::consts::PI * 50.0 * 102.5e-6);
    near("dip at 0 deg", r("zero"), sin, 5e-3);
    // row 1: all of it for half a period, from 0 and from 180 degrees on
    near("row 1", r("row"), 325.0, 2e-3);
    let row = test(&j, "row", None);
    assert_eq!(row["needed"], 100.0);
    assert_eq!(row["runs"].as_array().unwrap().len(), 4, "{row}");
    assert!(
        row["notes"]
            .to_string()
            .contains("at 0 and at 180 degrees, more than the standard asks")
    );
    // 2 pi f mu0 H A sqrt(2) into 1 kohm
    let pi = std::f64::consts::PI;
    let emf = 2.0 * pi * 50.0 * 4e-7 * pi * 100.0 * 1e-2 * fs_libm::sqrt(2.0);
    near("mains field", r("hum"), emf / 1e3, 5e-3);
    // the integral of the voltage is mu0 H A N, here over 1 ms
    near(
        "field pulse",
        r("pulse"),
        4e-7 * pi * 1e3 * 1e-2 / 1e-3,
        0.03,
    );
    // however long the board settles first: 1 - 1.06 % by the resistor beside C (fine steps)
    let long = SUPPLIES_PLAN.replace("deck = \"b.cir\"", "deck = \"b.cir\"\nsettle = \"50m\"");
    let j2 = Dir::new("supplies-long", SUPPLIES, &long).json();
    let v = reading(test(&j2, "pulse", None));
    near("field pulse, settled", v, 1.2433e-2, 5e-3);
    assert_eq!(test(&j, "hum", None)["port"], "dc");
    assert!(
        test(&j, "hum", None)["notes"]
            .to_string()
            .contains("ran once")
    );
}

// ---------------------------------------------------------------------------------------------
// boards with a fault

/// `test` fails for the deck as it is and passes with the variant `fix`.
fn fault(name: &str, deck: &str, plan: &str) -> Json {
    let d = Dir::new(name, deck, plan);
    let j = d.json();
    let t = &j["tests"][0];
    let of = t["test"].as_str().unwrap();
    let fix = test(&j, of, Some("fix"));
    if t["type"] == "dc-dips" {
        // an estimate: the level that fails, and no word
        assert_eq!(
            (&t["word"], &fix["word"]),
            (&"ESTIMATE".into(), &"ESTIMATE".into())
        );
        assert!(t["rows"][0]["fails_from"].is_f64(), "{name}: {j}");
        assert!(fix["rows"][0]["fails_from"].is_null(), "{name}: {j}");
        return j;
    }
    assert_eq!(t["word"], "FAIL", "{name}: {j}");
    assert_eq!(fix["word"], "PASS", "{name}: {j}");
    j
}

/// An input pin without a protection diode.
const PIN: &str = "* input pin
R1 io in 1k
C1 in 0 10p
R2 in 0 100k
Vx io 0 0
.model esdz D(BV=6 RS=0.5 CJO=5p)
.tran 0 1u
.end
";

#[test]
fn a_pin_without_a_protection_diode() {
    let plan = r#"deck = "b.cir"
[board]
plane = { C = "100p" }
[port.io]
wires = ["io"]
outside = ["Vx"]
kind = "signal"
[pass.input]
signal = "V(in)"
peak = 20
[test.esd]
levels = [4000]
cable_L = "1u"
[variant.fix]
add = ["Dtvs 0 io esdz"]
"#;
    let j = fault("pin", PIN, plan);
    // the diode the variant adds is the part that takes the pulse: 330 ohm in the generator
    let fix = test(&j, "esd", Some("fix"));
    let d = peak(fix, "dtvs");
    assert!((10.0..16.0).contains(&d), "{d}: {fix}");
    let energy = |t: &Json, part: &str| {
        let l = t["stress"].as_array().unwrap();
        let s = l.iter().find(|s| s["part"] == part).unwrap();
        s["energy"].as_f64().unwrap()
    };
    assert!(energy(fix, "dtvs") > 1e-6, "{fix}");
    let own = test(&j, "esd", None)["stress"].to_string();
    assert!(!own.contains("dtvs"), "{own}");
    // the same diode as a subcircuit, and a part with three pins that only gets a note
    let sub = plan.replace(
        "\"Dtvs 0 io esdz\"",
        "\"X9 0 io tvs2\", \"X8 io 0 in tvs3\", \".subckt tvs2 a k\\nD1 a k esdz\\n.ends\", \
         \".subckt tvs3 a b c\\nR1 a b 1g\\nR2 b c 1g\\n.ends\"",
    );
    let js = fault("pinsub", PIN, &sub);
    let x = test(&js, "esd", Some("fix"));
    near("diode in a subcircuit", peak(x, "x9"), d, 0.01);
    near("its energy", energy(x, "x9"), energy(fix, "dtvs"), 0.01);
    let notes = x["notes"].to_string();
    assert!(
        notes.contains("X8 of the variant") && !notes.contains("X9"),
        "{notes}"
    );
    let t = test(&j, "esd", None);
    assert!(
        t["notes"]
            .to_string()
            .contains("no discharge into the return")
    );
    let plan = plan
        .replace(
            "[test.esd]",
            "[test.burst]\nfar = { C = \"100p\" }\npulses = 2",
        )
        .replace("cable_L = \"1u\"", "tail = \"2u\"")
        .replace("[4000]", "[2000]");
    fault("pinburst", PIN, &plan);
}

/// A 24 V input: nothing takes the energy of a surge, and the capacitor is too small.
const INPUT: &str = "* 24 V input
Vin vin 0 24
C1 vin 0 100n Rser=10m
R1 vin 0 100
.model tvs D(BV=33 RS=50m CJO=1n)
.tran 0 1m
.end
";

#[test]
fn an_input_without_a_suppressor() {
    let head = r#"deck = "b.cir"
[port.dcin]
wires = ["vin"]
outside = ["Vin"]
[pass.input]
signal = "V(vin)"
min = -20
max = 60
"#;
    let tvs = "[variant.fix]\nadd = [\"Dtvs 0 vin tvs\"]\n";
    let cap = "[variant.fix]\nC1 = \"22u\"\n";
    let test = |t: &str| format!("coupling = \"line-line\"\nlevels = [{t}]\n");
    let plan = format!("{head}[test.surge]\n{}{tvs}", test("500"));
    fault("surge", INPUT, &plan);
    let plan = format!("{head}[test.ring-wave]\n{}{cap}", test("1000"));
    fault("ring", INPUT, &plan);
    let plan = format!("{head}[test.damped-oscillation]\n{}{cap}", test("2000"));
    fault("damped", INPUT, &plan);
}

/// The supply is away for 10 ms: the capacitor behind the diode is too small.
#[test]
fn a_supply_without_storage() {
    let deck = "* hold-up\nV1 vin 0 24\nD1 vin out dm\nC1 out 0 10u\nR1 out 0 240\n\
                .model dm D(RS=10m)\n.tran 0 5m\n.end\n";
    let plan = r#"deck = "b.cir"
[port.dcin]
wires = ["vin"]
outside = ["V1"]
[pass.out]
signal = "V(out)"
min = 18
[test.dc-dips]
levels = [30, 100]
duration = "10m"
[variant.fix]
C1 = "1m"
"#;
    let j = fault("dc", deck, plan);
    // 24 V - 30 % is enough
    let r = &test(&j, "dc-dips", None)["rows"][0];
    assert_eq!(
        (r["passes_to"].as_f64(), r["fails_from"].as_f64()),
        (None, Some(30.0)),
        "{r}"
    );
    let deck = "* rectifier\nV1 l n SINE(0 34 50)\nD1 l out dm\nC1 out n 220u\nR1 out n 500\n\
                Rn n 0 1\n.model dm D(RS=10m)\n.tran 0 60m\n.end\n";
    let plan = plan
        .replace("[\"vin\"]", "[\"l\", \"n\"]\nmains = 50")
        .replace("V(out)", "V(out,n)")
        .replace("min = 18", "min = 25")
        .replace("dc-dips", "dips")
        .replace(
            "levels = [30, 100]\nduration = \"10m\"",
            "level = 1\ntail = \"40m\"",
        )
        .replace("\"1m\"", "\"2.2m\"");
    fault("ac", deck, &plan);
}

/// A sensor of 1 kohm whose wire makes a loop of 1 dm2, without a filter.
#[test]
fn a_loop_without_a_filter() {
    let deck = "* loop\nVs s 0 1\nR1 s adc 1k\nC1 adc 0 100p\nR2 adc 0 1meg\n.tran 0 1m\n.end\n";
    let plan = r#"deck = "b.cir"
[port.sensor]
wires = ["adc"]
kind = "signal"
[pass.adc]
signal = "V(adc)"
min = 0.9985
max = 0.9995
[test.magnetic-field]
levels = [300]
loops = [{ part = "R1", area = 1e-2, axis = "z" }, { part = "Vs", area = 1e-6, axis = "x" }]
[variant.fix]
C1 = "100u"
"#;
    let j = fault("hum", deck, plan);
    let t = test(&j, "magnetic-field", None);
    assert!(
        t["rows"][0]["at"].to_string().contains("field along z"),
        "{t}"
    );
    let plan = plan
        .replace("magnetic-field", "impulse-field")
        .replace("[300]", "[1000]")
        .replace("min = 0.9985\nmax = 0.9995", "min = 0.9\nmax = 1.1");
    fault("pulse", deck, &plan);
}

/// The field meets the mains of the board at its worst phase, whatever the settle time: in the
/// loop 2 pi f mu0 H sqrt(2) A = 0.2945 V on 4.721 V. With the phase of the settle time, 72 degrees
/// at 20 ms, it read 4.818 V and passed.
#[test]
fn a_field_on_top_of_the_mains() {
    let deck = "* m\nV1 x 0 SIN(0 4.721 60)\nL1 x y 1u Rser=0\nR1 y 0 1k\n.tran 0 100m\n.end\n";
    let plan = |settle: &str, more: &str| {
        format!(
            "deck = \"b.cir\"\nsettle = \"{settle}\"\n[port.p]\nwires = [\"x\"]\noutside = [\"V1\"]\n\
             [pass.v]\nsignal = \"V(y)\"\npeak = 4.863\n[test.t]\ntype = \"magnetic-field\"\n\
             levels = [64.32]\nloops = [{{ part = \"L1\", area = 6.835 }}]\n{more}\n"
        )
    };
    let read = |deck: &str, settle: &str, more: &str| {
        let j = Dir::new("m60", deck, &plan(settle, more)).json();
        let t = test(&j, "t", None).clone();
        (reading(&t), t)
    };
    let want = 4.721 + 0.2945;
    for settle in ["20m", "16.6666666666667m", "25m", "50m"] {
        let (v, t) = read(deck, settle, "freq = [60]");
        near(settle, v, want, 3e-4);
        assert_eq!(t["word"], "FAIL", "{t}");
        let row = t["rows"][0]["at"].to_string();
        assert!(row.contains("phase") && row.contains(" deg"), "{row}");
    }
    // one polarity: the phases go all the way round; a source that starts at another phase
    let (v, _) = read(deck, "20m", "freq = [60]\npolarity = \"-\"");
    near("one polarity", v, want, 3e-4);
    let late = deck.replace("60)", "60 3m 0 77)");
    let (v, _) = read(&late, "20m", "freq = [60]");
    near("late mains", v, want, 3e-4);
    // a frequency that nobody can read
    let hidden = deck.replace(
        "V1 x 0 SIN(0 4.721 60)",
        "V1 x w 0\nB1 w 0 V=4.721*sin(2*pi*60*time)",
    );
    let (v, t) = read(&hidden, "20m", "freq = [60]");
    near("hidden", v, want, 0.035 * 0.2945 / want + 1e-3);
    assert!(t["notes"].to_string().contains("cannot be read"), "{t}");
    // 3 : 4, few phases; and a frequency that meets nearly all of them in the run
    let more = |f: &str| format!("freq = [{f}]\nduration = \"300m\"");
    let (v, t) = read(deck, "20m", &more("45"));
    // the best of three phases, from the two sines
    near("45 Hz", v, 4.94006, 3e-4);
    assert!(t["notes"].to_string().contains("meets V1 (60 Hz)"), "{t}");
    let (v, t) = read(deck, "20m", &more("43.7"));
    // the highest crest in 320 ms from 20 ms on; the two sines never have their crests at one time
    near("43.7 Hz", v, 4.93463, 3e-4);
    assert!(t["notes"].to_string().contains("another frequency"), "{t}");
    // the plan's own phases
    let (v, _) = read(deck, "20m", "freq = [60]\nphases = [90]");
    near("90 deg", v, 4.7302, 1e-3);
}

/// A field six times as fast as something on the board is at the same place in each of its periods, and only
/// one of the steps shows the peak: 2 pi f mu0 H sqrt(2) A N / 2 = 1.675 V, 0.07 V in the first.
#[test]
fn a_field_at_a_multiple_of_a_clock() {
    let deck = "* clock\nV1 clk 0 PULSE(0 1 0 1u 1u 20u 20m)\nR1 clk 0 1k\nR2 a 0 1k\nR3 a 0 1k\n\
                B1 out 0 V=V(a)*V(clk)\nR4 out 0 1k\n.tran 0 20m\n.end\n";
    for (f, duration) in [(300.0, "45m"), (600.0, "45m"), (302.5, "210m")] {
        let plan = format!(
            "deck = \"b.cir\"\nsettle = \"20m\"\n[pass.v]\nsignal = \"V(out)\"\npeak = 0.5\n\
             [test.t]\ntype = \"magnetic-field\"\nfreq = [{f}]\nlevels = [1000]\nduration = \
             \"{duration}\"\nloops = [{{ part = \"R2\", area = 0.02, turns = 50 }}]\n"
        );
        let j = Dir::new(&format!("clock{f}"), deck, &plan).json();
        let t = test(&j, "t", None);
        assert_eq!(t["word"], "FAIL", "{j}");
        let want = 1.6749 * f / 300.0;
        near(&format!("{f} Hz"), reading(t), want, 0.036);
        let all = t["notes"].to_string().contains("another frequency than V1");
        assert_eq!(all, f == 302.5, "{t}");
    }
}

/// A pulse is short against the mains: on an AC port it starts at four phases, elsewhere a note says at
/// which one.
#[test]
fn a_pulse_and_the_mains() {
    let deck = "* m\nV1 l n SIN(0 325 50)\nRn n 0 1m\nR1 l n 1k\nR2 s 0 1k\n.tran 0 5m\n.end\n";
    let plan = "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.ac]\nwires = [\"l\", \"n\"]\n\
                outside = [\"V1\", \"Rn\"]\nmains = 50\n[port.io]\nwires = [\"s\"]\nkind = \"signal\"\n\
                outside = []\n[pass.v]\nsignal = \"V(l,n)\"\npeak = 1e5\n[test.burst]\nlevels = \
                [500]\npulses = 1\nfar = \"direct\"\n";
    let d = Dir::new("shot", deck, plan);
    let (_, out, _) = d.run(&["emc", "a.toml", "--list"]);
    for p in [
        "phase 0 deg",
        "phase 90 deg",
        "phase 180 deg",
        "phase 270 deg",
    ] {
        assert!(out.contains(p), "{p}: {out}");
    }
    let j = d.json();
    let notes = j["tests"].to_string();
    assert!(
        notes.contains("it starts at one phase of V1 (50 Hz) only"),
        "{notes}"
    );
}

/// The reset line next to a coupling plane has no capacitor.
#[test]
fn a_reset_line_near_a_plane() {
    let deck = "* reset\nV1 vdd 0 3.3\nR1 vdd nrst 100k\nC1 nrst 0 5p\n.tran 0 10u\n.end\n";
    let plan = r#"deck = "b.cir"
[board]
plane = { C = "50p" }
[port.supply]
wires = ["vdd"]
outside = ["V1"]
[pass.reset]
signal = "V(nrst)"
min = 2.0
max = 5
[test.esd-plane]
levels = [4000]
board_C = "50p"
plane_C = "100p"
nodes = { nrst = "0.5p" }
[variant.fix]
C1 = "100n"
"#;
    fault("plate", deck, plan);
}

/// The steps of a pulse follow from its rise, not from `settle` and `tail`: the peak behind a filter, at a load
/// and at a clamp is the one of a run with small steps.
#[test]
fn the_steps_belong_to_the_pulse() {
    let surge = "type = \"surge\"\ncoupling = \"line-line\"\nlevels = [1000]\ntail = \"300u\"";
    let esd = "type = \"esd\"\ncable_L = \"1u\"\nlevels = [4000]\ntail = \"200n\"";
    let filter = "L1 x a 10u Rser=0.05\nCa a 0 1u\nR2 a 0 50";
    let load = "R1 x a 0.5\nR2 a 0 50";
    let clamp = "L1 x a 1u Rser=0.05\nD1 0 a tvs\nR2 a 0 50\n.model tvs D(IS=1e-12 RS=0.2 BV=33 IBV=1m CJO=1n)";
    for (name, parts, test, small, limit) in [
        ("filter", filter, surge, "20n", 1275.0),
        ("load", load, esd, "10p", 635.0),
        ("clamp", clamp, surge, "20n", 100.0),
    ] {
        let deck = format!("* {name}\nV1 x 0 24\n{parts}\n.tran 0 1m\n.end\n");
        let run = |settle: &str| {
            let plan = format!(
                "deck = \"b.cir\"\nsettle = {settle}\n[board]\nplane = \"direct\"\n\
                 [port.p]\nwires = [\"x\"]\noutside = [\"V1\"]\n\
                 [pass.v]\nsignal = \"V(a)\"\npeak = {limit}\n\
                 [test.t]\npolarity = \"+\"\n{test}\n"
            );
            Dir::new(name, &deck, &plan).json()
        };
        let own = run("\"20m\"");
        let fine = run(&format!("\"10u\"\nmax_step = \"{small}\""));
        let (own, fine) = (&own["tests"][0], &fine["tests"][0]);
        assert_eq!(own["word"], "FAIL", "{name}: {own}");
        near(name, reading(own), reading(fine), 5e-3);
    }
}

// ---------------------------------------------------------------------------------------------
// plans and circuits

/// A mains input: line, neutral and protective earth.
const MAINS: &str = "* mains input\nV1 l n SINE(0 325 50)\nRn n 0 1m\nCx l n 100n\nCy1 l 0 2n\n\
                     Cy2 n 0 2n\nR1 l n 1k\n.tran 0 20m\n.end\n";
const MAINS_PLAN: &str = r#"deck = "b.cir"
[port.mains]
wires = ["l", "n"]
outside = ["V1", "Rn"]
mains = 50
[pass.x]
signal = "V(l,n)"
peak = 1e6
[test.surge]
earth = true
levels = [1000]
"#;

#[test]
fn the_circuits_of_a_mains_port() {
    let d = Dir::new("mains", MAINS, MAINS_PLAN);
    let (code, out, err) = d.run(&["emc", "a.toml", "--list"]);
    assert_eq!(code, 0, "{err}");
    // l-n, l-earth, n-earth: 4 phases, with 2 polarities and without a disturbance
    assert!(out.ends_with("36 runs\n"), "{out}");
    for has in [
        "set-up l to n,",
        "set-up l to 0,",
        "set-up n to 0,",
        "phase 270 deg",
    ] {
        assert!(out.contains(has), "{has}: {out}");
    }
    let (code, _, err) = d.run(&["emc", "a.toml", "--deck", "35"]);
    assert_eq!(code, 0, "{err}");
    let deck = std::fs::read_to_string(d.0.join("a.run35.cir")).unwrap();
    // n is the surged wire and stands first, the supply behind the network, earth is not cut
    for has in [
        "Xemc_cdn n l n_emc l_emc 0 emc_hot emc_surge_cdn_lg_2",
        "Rn n_emc 0 1m",
        "V1 l_emc n_emc SINE",
    ] {
        assert!(deck.contains(has), "{has}\n{deck}");
    }
    // 5 lines: three phases, neutral, earth
    let wires = "wires = [\"a\", \"b\", \"c\", \"n\"]";
    let three = "* three phases\nV1 a n SINE(0 325 50)\nV2 b n SINE(0 325 50 0 0 240)\n\
                 V3 c n SINE(0 325 50 0 0 120)\nRn n 0 1m\nRa a x 100\nRb b x 100\nRc c x 100\n\
                 Rx x n 1k\n.tran 0 20m\n.end\n";
    let plan = MAINS_PLAN
        .replace("wires = [\"l\", \"n\"]", wires)
        .replace("[\"V1\", \"Rn\"]", "[\"V1\", \"V2\", \"V3\", \"Rn\"]")
        .replace("V(l,n)", "V(a,n)")
        .replace("[test.surge]\nearth = true", "[test.burst]\npulses = 1")
        + "[board]\nplane = { C = \"100p\" }\n";
    let d = Dir::new("three", three, &plan);
    let j = d.json();
    assert_eq!(test(&j, "burst", None)["word"], "PASS", "{j}");
}

#[test]
fn problems_are_named() {
    let d = Dir::new("bad", MAINS, "");
    let run = |plan: &str| {
        d.put("a.toml", plan);
        let (code, out, err) = d.run(&["emc", "a.toml", "--list"]);
        (code, format!("{out}{err}"))
    };
    let with = |t: &str| MAINS_PLAN.replace("[test.surge]\nearth = true\nlevels = [1000]", t);
    for (t, want) in [
        (
            "[test.surge]\nlevel = 3",
            "make one test with coupling = \"line-line\"",
        ),
        (
            "[test.surge]\ncoupling = \"line\"\nlevels = [1]",
            "need \"line-line\" or",
        ),
        (
            "[test.surge]\ncoupling = \"line-line\"\nlevel = 1",
            "level 1: there are 2, 3, 4",
        ),
        (
            "[test.surge]\nthrough = \"arrestor\"\nlevels = [1]",
            "belongs to signal ports",
        ),
        ("[test.surge]\nlevels = [1]", "[board] plane is missing"),
        (
            "[test.ring-wave]\nimpedance = 50\nlevels = [1]",
            "need 12 or 30",
        ),
        (
            "[test.damped-oscillation]\nfreq = \"2meg\"\nlevels = [1]",
            "need frequencies out of",
        ),
        (
            "[test.damped-oscillation]\nfreq = [\"1meg\", \"3meg\"]\nlevel = 1",
            "make two tests",
        ),
        (
            "[test.damped-oscillation]\nlevel = 4",
            "level 4: there are 1, 2, 3",
        ),
        ("[test.esd]\nlevels = [1]", "cable_L = \"1u\" is missing"),
        (
            "[test.esd]\nat = \"shell\"\nlevels = [1]",
            "at: the deck has no node shell",
        ),
        (
            "[test.esd-plane]\nlevels = [1]",
            "board_C = \"50p\" is missing",
        ),
        ("[test.dips]\nlevels = [30]", "periods = 25"),
        (
            "[test.dips]\nlevel = 9",
            "level 9: there are 1, 2, 3, 4, 5, 6",
        ),
        ("[test.dips]\nlevel = 1\nperiods = 3", "its own duration"),
        ("[test.dips]\nlevels = [130]\nperiods = 1", "at most 100 %"),
        (
            "[test.dips]\nlevels = [30]\nperiods = 1\nopen = true",
            "a loss of 100 % only",
        ),
        (
            "[test.dips]\nlevels = [30]\nperiods = 1\nwire = \"x\"",
            "x is not one of l, n",
        ),
        (
            "[test.dc-dips]\nlevels = [30]\nduration = 1",
            "its test is dips",
        ),
        (
            "[test.magnetic-field]\nlevels = [3]",
            "the loops the field goes through",
        ),
        (
            "[test.impulse-field]\nlevels = [3]\nloops = [{ part = \"R1\" }]",
            "area is missing",
        ),
        (
            "[test.impulse-field]\nlevels = [3]\nloops = [{ part = \"R9\", area = 1 }]",
            "no part R9",
        ),
        (
            "[test.impulse-field]\nlevels = [3]\nloops = [{ part = \"R1\", size = 1 }]",
            "unknown key size",
        ),
    ] {
        let (code, all) = run(&with(t));
        assert!(code == 2 && all.contains(want), "{t}: {all}");
    }
    let signal = with("[test.burst]\nlevels = [1]").replace("mains = 50", "kind = \"signal\"");
    let (code, all) = run(&signal);
    assert!(code == 2 && all.contains("far is missing"), "{all}");
    let (code, all) =
        run(&with("[test.ring-wave]\nlevels = [1]").replace("mains = 50", "kind = \"signal\""));
    assert!(
        code == 0 && all.contains("NOT RUN") && all.contains("only supply ports"),
        "{all}"
    );
    // phases count from time 0: a mains that starts elsewhere would be hit at another angle
    d.put("b.cir", &MAINS.replace("325 50)", "325 50 0 0 90)"));
    let (code, all) = run(MAINS_PLAN);
    assert!(
        code == 2 && all.contains("starts at time 0 with phase 0"),
        "{all}"
    );
    d.put("b.cir", &MAINS.replace("325 50)", "325 60)"));
    let (code, all) = run(MAINS_PLAN);
    assert!(code == 2 && all.contains("has 60 Hz"), "{all}");
}

/// The board looks at its supply for an eighth of each clock period only, from 90 degrees on: a pulse of
/// 50 ns gets there at one of eight phases. The end of the settle time, where every pulse started
/// before, is phase 0.
#[test]
fn a_pulse_and_the_clock_of_the_board() {
    let deck = "* clocked input\nVin vin 0 5\nR1 vin 0 1k\nVclk clk 0 PULSE(0 1 0 10n 10n 4u 8u)\n\
                R2 clk 0 1k\nVwin win 0 PULSE(0 1 2u 10n 10n 980n 8u)\nR3 win 0 1k\n\
                B1 out 0 V=V(vin)*V(win)\nR4 out 0 1k\n.tran 0 40u 0 100n\n.end\n";
    let plan = |more: &str| {
        format!(
            "deck = \"b.cir\"\nsettle = \"40u\"\n[board]\nplane = \"direct\"\n[port.dc]\n\
             wires = [\"vin\"]\noutside = [\"Vin\"]\n[pass.v]\nsignal = \"V(out)\"\npeak = 20\n\
             [test.burst]\nlevels = [500]\npulses = 1\npolarity = \"+\"\n{more}"
        )
    };
    let j = Dir::new("clk", deck, &plan("")).json();
    let t = test(&j, "burst", None);
    assert_eq!(t["word"], "FAIL", "{j}");
    let text = t.to_string();
    assert!(text.contains("[\"phase\",\"90 deg\"]"), "{text}");
    assert!(
        text.contains("phases count from the rising edge of VCLK (125 kHz)"),
        "{text}"
    );
    // the one phase of the versions before
    let j = Dir::new("clk0", deck, &plan("phases = [0]\n")).json();
    assert_eq!(test(&j, "burst", None)["word"], "PASS", "{j}");
    // the time before the pulse is simulated once: the numbers are those of whole runs
    let d = Dir::new("clk1", deck, &plan(""));
    for jobs in ["1", "3"] {
        let (_, out, err) = d.run(&["emc", "a.toml", "--json", "--jobs", jobs, "--restart"]);
        let again: Json = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
        assert_eq!(again["tests"], {
            let j = Dir::new("clk", deck, &plan("")).json();
            j["tests"].clone()
        });
    }
    // no clock: one start, as before
    let still = deck
        .replace("PULSE(0 1 0 10n 10n 4u 8u)", "1")
        .replace("PULSE(0 1 2u 10n 10n 980n 8u)", "0");
    let (_, out, _) = Dir::new("still", &still, &plan("")).run(&["emc", "a.toml", "--list"]);
    assert!(!out.contains("phase"), "{out}");
}

/// Runs share the time before the pulse only when the test does nothing there: this one charges a
/// capacitor from the start of the run on, 1 A into 1 uF. From the state without it, the charge of
/// the settle time, 40 V, would be missing.
#[test]
fn a_test_that_acts_before_its_start() {
    let deck = "* clocked input\nVin vin 0 5\nR1 vin 0 1k\nVclk clk 0 PULSE(0 1 0 10n 10n 4u 8u)\n\
                R2 clk 0 1k\nC1 mem 0 1u\nR3 mem 0 1meg\n.tran 0 40u 0 100n\n.end\n";
    let plan = "deck = \"b.cir\"\nsettle = \"40u\"\n[board]\nplane = \"direct\"\n[port.dc]\n\
                wires = [\"vin\"]\noutside = [\"Vin\"]\n[pass.v]\nsignal = \"V(mem)\"\npeak = 60\n\
                [test.early]\ntype = \"own\"\ncards = [\"Iemc_s 0 mem PULSE(0 {emc_level*emc_sign} 0 1n 1n 1)\", \
                \"Vemc_t emc_t 0 PULSE(0 1 {emc_t0} 10n 10n 1u)\"]\nlength = \"1u\"\n\
                tail = \"10u\"\nlevels = [1]\npolarity = \"+\"\n";
    let j = Dir::new("early", deck, plan).json();
    let t = test(&j, "early", None);
    assert!(t.to_string().contains("rising edge of VCLK"), "{t}");
    // 1 V per us since the start of the run, whatever the length of the run that decides
    let row = &t["rows"][0];
    let at = row["at"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a[0] == "time");
    let at = at.unwrap()[1].as_str().unwrap();
    let us: f64 = at.strip_suffix(" us").unwrap().parse().unwrap();
    near("volts", row["reading"].as_f64().unwrap(), us, 1e-3);
}
