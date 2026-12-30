//! `[fit]`: the program is the laboratory, too, with values that the plan does not know.

use fs_libm::pow;
use serde_json::Value as Json;

#[allow(dead_code)] // the numbers of emission tests
mod emc_dir;
use emc_dir::Dir;

/// A switch node `a` with a stray, and pulses into the input capacitor; `more`: other parts.
fn deck(more: &str) -> String {
    format!(
        "* two sources\nV1 vin 0 24\nCin vin 0 100n Lser=2n\nRin vin 0 10k\nVa a 0 PULSE(0 10 0 20n 20n \
         480n 1u)\nRa a 0 1k\nIb vin 0 PULSE(0 5m 0.13u 20n 20n 280n 1u)\n{more}.tran 0 20u\n.end\n"
    )
}

fn plan(stray: &str, more: &str) -> String {
    format!(
        "deck = \"b.cir\"\nsettle = \"100u\"\n[board]\nplane = {{ C = \"100p\" }}\nstrays = {{ a = \
         \"{stray}\" }}\n[port.dcin]\nwires = [\"vin\"]\noutside = [\"V1\"]\n[test.t]\ntype = \
         \"conducted-emission\"\nlimits = \"cispr32b\"\nperiod = \"1u\"\n{more}"
    )
}

const ONE: &str = "[fit]\n\"stray a\" = [\"0.2p\", \"20p\"]\n";
const FIT: &str = "[fit]\n\"stray a\" = [\"0.2p\", \"20p\"]\nRin = [\"1k\", 100000]\n";

/// The levels of a board as a list of peaks.
fn bench(name: &str, deck: &str, stray: &str) -> String {
    let d = Dir::new(name, deck, &plan(stray, ""));
    let flat: String = (1..30).map(|k| format!("{k},50\n")).collect();
    std::fs::write(
        d.0.join("s.csv"),
        format!("Frequency (MHz),Average (dBuV)\n{flat}"),
    )
    .unwrap();
    let (_, out, err) = d.emc("--measured s.csv --json");
    let j: Json = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {err}"));
    let l = j["measured"][0]["levels"].as_array().unwrap();
    let n = |p: &Json, k: &str| p[k].as_f64().unwrap();
    let line = |(k, p): (usize, &Json)| {
        let ripple = f64::from((k * 7 % 5) as u32) / 4.0 - 0.5;
        format!(
            "{:.6},{:.2}\n",
            n(p, "frequency") * 1.008 / 1e6,
            n(p, "simulated") + ripple
        )
    };
    let all: String = l.iter().enumerate().map(line).collect();
    format!("Frequency (MHz),Average (dBuV)\n{all}")
}

fn fit(d: &Dir, args: &str) -> (i32, Json, String) {
    let (code, out, err) = d.emc(&format!("--measured s.csv --json {args}"));
    let j: Json = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
    (code, j, err)
}

#[test]
fn hidden_values_and_what_is_not_fixed() {
    let table = bench("fitlab", &deck(""), "3.1p");
    let d = Dir::new("fit", &deck(""), &plan("0.5p", FIT));
    std::fs::write(d.0.join("s.csv"), &table).unwrap();
    let (code, j, err) = fit(&d, "--jobs 4");
    assert!(
        err.contains("fit of 2 values: about 60 runs, at most 200; about "),
        "{err}"
    );
    let f = &j["measured"][0]["fit"];
    let v = |i: usize, k: &str| f["values"][i][k].as_f64();
    assert_eq!(f["values"][0]["word"], "FIXED", "{f}");
    let (lo, hi) = (v(0, "from").unwrap(), v(0, "to").unwrap());
    assert!(lo < 3.1e-12 && hi > 3.1e-12 && hi < 1.6 * lo, "{f}");
    // 10 kOhm beside a capacitor does nothing: a word, no number
    assert_eq!(f["values"][1]["word"], "NOT FIXED", "{f}");
    for k in ["value", "from", "to"] {
        assert!(v(1, k).is_none(), "{f}");
    }
    assert!(f["runs"].as_f64().unwrap() < 200.0 && f["condition"].is_string());

    // the verdict is that of the deck; the table [fit] changes no run, --jobs no byte of the fit
    std::fs::write(d.0.join("a.toml"), plan("0.5p", "")).unwrap();
    let (plain, k, _) = fit(&d, "");
    assert_eq!((code, &j["tests"]), (plain, &k["tests"]));
    assert!(k["measured"][0].get("fit").is_none());
    std::fs::write(d.0.join("a.toml"), plan("0.5p", ONE)).unwrap();
    let (_, one, _) = fit(&d, "--jobs 4");
    let one = &one["measured"][0]["fit"];
    let (_, text, err) = d.emc("--measured s.csv --jobs 3 --html p.html");
    assert!(text.contains("from the journal"), "{text}{err}");
    let best = one["values"][0]["value"].as_f64().unwrap();
    let copy = format!("Fit: {} runs.", one["runs"]);
    assert!(text.contains(&copy), "{text}");
    let copy = format!("[board.strays]\n\"a\" = {best:.3e}\n");
    assert!(text.contains(&copy), "{text}");
    let page = std::fs::read_to_string(d.0.join("p.html")).unwrap();
    assert!(page.contains("only if the deck has every part that matters"));

    // a step of tuning does not fit
    let (_, out, err) = d.emc("--tune --json");
    let k: Json = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {err}"));
    assert!(
        k["tune"].is_object() && !err.contains("fit of"),
        "{out}{err}"
    );

    // the values as they are printed do fit
    let new = plan("0.5p", "").replace("\"0.5p\"", &format!("{best:.3e}"));
    std::fs::write(d.0.join("a.toml"), new).unwrap();
    let (_, k, _) = fit(&d, "--restart");
    for l in k["measured"][0]["levels"].as_array().unwrap() {
        let far = l["measured"].as_f64().unwrap() - l["simulated"].as_f64().unwrap();
        assert!(far.abs() < 3.0, "{l}");
    }
}

#[test]
fn a_part_the_deck_does_not_have() {
    // a capacitor from the line to the plane, behind a coil: a resonance at 5 MHz
    let own = deck("Lx vin x 1u\nCx x 0 1n\nRx vin y 1\nLy y 0 1u\n");
    let mut table = bench("fitlab2", &own, "3.1p");
    // and a second reason: half of the lines are 15 dB higher
    table = (table.lines().enumerate())
        .map(|(i, l)| match l.split_once(',') {
            Some((f, v)) if i > 0 && i % 2 == 0 => {
                format!("{f},{:.2}\n", v.parse::<f64>().unwrap() + 15.0)
            }
            _ => format!("{l}\n"),
        })
        .collect();
    let d = Dir::new("fit2", &deck(""), &plan("0.5p", ONE));
    std::fs::write(d.0.join("s.csv"), &table).unwrap();
    let (_, j, _) = fit(&d, "--jobs 4");
    let f = &j["measured"][0]["fit"];
    let why = f["no_values"].as_str().unwrap();
    for part in [
        "cannot explain",
        "lines fit within 2.5 dB",
        "Worst: ",
        "MHz (",
        "--check-parts",
        "--explain",
    ] {
        assert!(why.contains(part), "{part}: {why}");
    }
    assert_eq!(f["values"].as_array().unwrap().len(), 0, "{f}");
}

#[test]
fn what_is_refused() {
    let list: String = (1..30)
        .map(|k| format!("{k},{}\n", 60.0 - pow(f64::from(k), 0.5)))
        .collect();
    let d = Dir::new("fit3", &deck(""), &plan("0.5p", FIT));
    std::fs::write(
        d.0.join("s.csv"),
        format!("Frequency (MHz),Average (dBuV)\n{list}"),
    )
    .unwrap();
    let (code, _, err) = d.emc("");
    assert!(
        code == 2 && err.contains("it needs one measurement"),
        "{err}"
    );
    let many: String = (1..6).map(|k| format!("R{k} = [1, 2]\n")).collect();
    for (table, why) in [
        (
            "[fit]\nCin = [\"1n\"]\n".to_string(),
            "the lowest and the highest value",
        ),
        (
            "[fit]\nCin = [\"2n\", \"1n\"]\n".into(),
            "the lowest and the highest value",
        ),
        (format!("[fit]\n{many}"), "name 1 to 4 values"),
        (
            "[fit]\nCin = [1e-9, 1e-6]\ncin = [1e-9, 1e-6]\n".into(),
            "is there twice",
        ),
        ("[fit]\nCfoo = [1e-9, 1e-6]\n".into(), "Cfoo"),
    ] {
        std::fs::write(d.0.join("a.toml"), plan("0.5p", &table)).unwrap();
        let (code, _, err) = d.emc("--measured s.csv");
        assert!(code == 2 && err.contains(why), "{why}: {err}");
    }
    // 4 values need 24 lines
    let four = format!("{FIT}Ra = [100, 10000]\nCin = [1e-8, 1e-6]\n");
    std::fs::write(d.0.join("a.toml"), plan("0.5p", &four)).unwrap();
    let (code, j, _) = fit(&d, "");
    let why = j["measured"][0]["fit"]["no_values"].as_str().unwrap();
    assert!(code != 2 && why.contains("4 values need 24 lines"), "{why}");
}
