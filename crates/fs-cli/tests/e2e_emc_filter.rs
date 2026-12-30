//! `fastspice emc --filter`: a converter without a filter gets one, and the whole circuit passes with
//! it; the boards that get none, and why.

use serde_json::Value as Json;

#[allow(dead_code)] // the numbers of emission tests
mod emc_dir;
use emc_dir::Dir;

/// The input of a converter: 2 A pulses and a switch node. It starts with the mean current of 0.816 A.
const BOARD: &str = "* converter input
V1 vin 0 24
C2 vin 0 4.7u Rser=5m Lser=1n
I1 vin 0 PULSE(2 0 0.5u 20n 20n 1.46u 2.5u)
I2 vin 0 PWL(0 -1.184 1n 0)
Vsw sw 0 PULSE(24 0 0.5u 20n 20n 1.46u 2.5u)
Rsw sw 0 1k
.tran 0 200u
.end
";

fn plan(stray: &str, more: &str) -> String {
    format!(
        "deck = \"b.cir\"\nsettle = \"2m\"\n[board]\nplane = {{ C = \"100p\" }}\nstrays = {{ sw = \
         \"{stray}\" }}\n[port.dcin]\nwires = [\"vin\"]\noutside = [\"V1\"]\n[test.t]\ntype = \
         \"conducted-emission\"\nlimits = \"cispr32b\"\nperiod = \"2.5u\"\n{more}"
    )
}

fn json(d: &Dir, args: &str) -> (i32, Json) {
    let (code, out, err) = d.emc(&format!("{args} --json"));
    let j = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
    (code, j)
}

fn num(j: &Json, key: &str) -> f64 {
    j[key].as_f64().unwrap_or_else(|| panic!("{key}: {j}"))
}

/// 43 dB over the limit without a filter. The calculated margin is that of the run, and the written
/// plan gives the same verdict again.
#[test]
fn a_converter_gets_its_filter() {
    let lab = "[fit]\nC1 = [1e-9, 1e-6]\n[measured.lab]\nfile = \"scan.csv\"\n";
    let d = Dir::new("bi", BOARD, &plan("0.2p", lab));
    let (code, j) = json(&d, "--filter dcin");
    assert_eq!(code, 0, "{j}");
    emc_dir::near(num(&j, "margin_before_db"), -43.2, 0.3, "before");
    let all = j["filters"].as_array().unwrap();
    let last = all.last().unwrap();
    assert_eq!(last["word"], "PASS", "{j}");
    assert!(num(last, "margin_db") >= 5.0, "{j}");
    let (said, got) = (num(last, "calculated_margin_db"), num(last, "margin_db"));
    emc_dir::near(said, got, 1.0, "calculated against the run");
    assert!(num(last, "largest_impedance") <= num(&j, "input_resistance") / 2.0);
    assert_eq!(num(last, "y"), 0.0, "Y capacitors that nobody allowed");
    let own = std::fs::read_to_string(d.0.join("b.cir")).unwrap();
    assert_eq!(own, BOARD, "the deck of the user");
    let new = std::fs::read_to_string(d.0.join("a.filter.toml")).unwrap();
    assert!(
        !new.contains("scan.csv"),
        "measured without the filter: {new}"
    );
    std::fs::rename(d.0.join("a.filter.toml"), d.0.join("a.toml")).unwrap();
    let (code, again) = json(&d, "");
    assert_eq!(code, 0, "{again}");
    let row = &again["tests"][0]["rows"][0];
    emc_dir::near(num(row, "margin_db"), got, 0.05, "the written plan");
}

/// The time to settle is that of the `.tran` card, which the deck with the filter does not have.
#[test]
fn the_time_comes_from_the_deck() {
    let deck = BOARD.replace(".tran 0 200u", ".tran 0 2m");
    let d = Dir::new(
        "tran",
        &deck,
        &plan("0.2p", "").replace("settle = \"2m\"\n", ""),
    );
    let (code, out, err) = d.emc("--filter dcin");
    assert_eq!(code, 0, "{out}{err}");
    let new = std::fs::read_to_string(d.0.join("a.filter.toml")).unwrap();
    assert!(new.contains("\nsettle = 2e-3\n"), "{new}");
}

/// 20 pF from the switch node to the plane: one choke, with 20 pF of its own, is about 4.4 dB short,
/// two stages hold it with the Y capacitance of one. 200 pF are too much for both.
#[test]
fn too_much_common_mode_for_one_stage() {
    let y = "[filter.dcin]\ny = { max = \"2.2n\", to = \"plane\" }\n";
    let d = Dir::new("bicm", BOARD, &plan("20p", y));
    let (code, out, err) = d.emc("--filter dcin --html p.html");
    assert_eq!(code, 0, "{out}{err}");
    let (_, short) = out.split_once("one stage is not enough: ").unwrap();
    let (db, place) = short.split_once(" dB short at ").unwrap();
    emc_dir::near(db.parse().unwrap(), 4.4, 0.3, "short by");
    assert!(place.starts_with("4.4 MHz, common mode"), "{place}");
    assert!(out.contains("two stages, each: "), "{out}");
    let deck = std::fs::read_to_string(d.0.join("a.filter.cir")).unwrap();
    assert!(
        deck.contains("Xemi1 vin_emi 0_emi vin_emi_mid 0_emi_mid emi_pe emi_filter"),
        "{deck}"
    );
    let page = std::fs::read_to_string(d.0.join("p.html")).unwrap();
    assert_eq!(page.matches("<svg").count(), 2, "a picture of each line");
    let d = Dir::new("bicm2", BOARD, &plan("2n", y));
    let (code, j) = json(&d, "--filter dcin");
    assert_eq!(
        (code, j["filters"].as_array().map(Vec::len)),
        (7, Some(0)),
        "{j}"
    );
    let why = j["no_filter"].as_str().unwrap();
    assert!(
        why.starts_with("no filter with two stages: ") && why.ends_with("common mode"),
        "{why}"
    );
}

/// A file that is there already goes only when it is from `--filter`.
#[test]
fn a_file_of_the_user_stays() {
    let d = Dir::new("there", BOARD, &plan("0.2p", ""));
    for name in ["a.filter.cir", "a.filter.toml"] {
        let own = d.0.join(name);
        std::fs::write(&own, "* mine\n* and this\n").unwrap();
        let (code, _, err) = d.emc("--filter dcin");
        assert!(
            code == 2 && err.contains(name) && err.contains("is there already"),
            "{err}"
        );
        assert_eq!(
            std::fs::read_to_string(&own).unwrap(),
            "* mine\n* and this\n"
        );
        std::fs::remove_file(own).unwrap();
    }
}

/// A diode against wrong polarity switches, but the 4.7 uF behind it are what has to be damped. By hand:
/// 47 mohm of the diode (25.9 mV / 0.816 A + RS) in front of them make 4.69996 uF at 2 kHz, so 4.7 uF is
/// the smallest standard value that is not below them. With 68 uH + 94 uH (what 0.99 leaves of the choke)
/// it gives sqrt(162u / 4.7u) * sqrt(6) = 14.4 ohm, less than half of 24 V / 0.816 A = 29.4 ohm.
#[test]
fn a_diode_in_the_wire() {
    let behind = BOARD
        .replace(
            "C2 vin",
            ".model dp D(IS=1e-7 RS=15m CJO=300p)\nDp vin vi dp\nC2 vi",
        )
        .replace("I1 vin", "I1 vi")
        .replace("I2 vin", "I2 vi");
    let d = Dir::new("diode", &behind, &plan("0.2p", ""));
    let (code, j) = json(&d, "--filter dcin");
    let last = j["filters"].as_array().unwrap().last().unwrap();
    assert_eq!((code, &last["word"]), (0, &"PASS".into()), "{j}");
    assert_eq!(num(last, "damping_c"), 4.7e-6, "{j}");
    emc_dir::near(num(last, "largest_impedance"), 14.4, 0.1, "ohm");
    emc_dir::near(num(&j, "input_capacitance") * 1e6, 4.69996, 1e-5, "uF");
}

/// 30 W at 12 V: the converter swings with the network of the test, and the message says why.
#[test]
fn a_converter_that_swings_with_the_network() {
    let deck = BOARD
        .replace("V1 vin 0 24", "V1 vin 0 12\nC3 vin 0 100u Rser=0.3")
        .replace("4.7u Rser=5m", "10u Rser=3m")
        .replace("I1 vin", "B1 vin 0 I=V(p)*75/max(V(vin),6)\nVp p")
        .replace("PULSE(2 0", "PULSE(1 0");
    let d = Dir::new("swing", &deck, &plan("2p", ""));
    let (code, _, err) = d.emc("--filter dcin");
    assert_eq!(code, 8, "{err}");
    let (_, r) = err.split_once("its input resistance is ").expect(&err);
    let r: f64 = r.split(' ').next().unwrap().parse().unwrap();
    // 12 V x 12 V / 30.6 W = 4.7 ohm at rest; below 6 V it takes less than the 30.6 W
    assert!((4.5..20.0).contains(&r), "{err}");
}

#[test]
fn what_gets_no_filter() {
    let quiet = BOARD
        .replace("PULSE(2 0", "PULSE(1m 0")
        .replace("-1.184", "-0.592m")
        .replace("PULSE(24 0", "PULSE(24m 0");
    let d = Dir::new("quiet", &quiet, &plan("0.2p", ""));
    let (code, out, _) = d.emc("--filter dcin");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("no filter needed for 6 dB"), "{out}");
    assert!(!d.0.join("a.filter.cir").exists());
    for (more, args, word) in [
        ("", "--filter nix", "no such port"),
        ("", "--filter dcin --list", "does not go with"),
        (
            "[filter.nix]\nmargin = 3\n",
            "--filter dcin",
            "there is no port with this name",
        ),
        ("[filter.dcin]\ny = \"2n\"\n", "--filter dcin", "need { max"),
    ] {
        let d = Dir::new("no", BOARD, &plan("0.2p", more));
        let (code, out, err) = d.emc(args);
        assert_eq!(code, 2, "{out}{err}");
        assert!(err.contains(word), "{word}: {err}");
    }
}
