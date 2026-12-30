//! `--every T` of `fastspice emi` and `every` in a plan of `fastspice emc`: the window holds
//! an event that comes less often than the window is long.

use fs_spec::OutputTimeout as _;
use serde_json::Value as Json;
use std::process::Command;

mod emc_dir;
use emc_dir::{at, near};

struct Deck(std::path::PathBuf);

impl Deck {
    /// Runs the deck.
    fn new(name: &str, text: &str) -> Deck {
        let dir = std::env::temp_dir().join(format!("fs_e2e_every_{name}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b.cir"), text).unwrap();
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["-b", "--no-ltspice-lib"])
            .arg(dir.join("b.cir"))
            .output_timeout()
            .expect("spawn fastspice");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Deck(dir)
    }
    fn emi(&self, args: &str) -> (i32, String, String) {
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("emi")
            .arg(self.0.join("b.raw"))
            .args(args.split(' '))
            .output_timeout()
            .expect("spawn fastspice emi");
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (
            out.status.code().unwrap_or(-1),
            text(&out.stdout),
            text(&out.stderr),
        )
    }
    fn json(&self, args: &str) -> Json {
        let (code, out, err) = self.emi(&format!("{args} --json"));
        assert_eq!(code, 0, "{err}");
        serde_json::from_str(&out).unwrap()
    }
}

impl Drop for Deck {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 1 MHz with amplitudes in V: `rest` all the time, `on` more from 1 ms on for `cycles` us.
fn tone(name: &str, rest: f64, on: f64, cycles: u32) -> Deck {
    Deck::new(
        name,
        &format!(
            "* t\nV1 a b SIN(0 {on} 1meg 1m 0 0 {cycles})\nV2 b 0 SIN(0 {rest} 1meg)\nR1 a 0 50\n.tran 0 4m 0 10n\n.end\n"
        ),
    )
}

/// dBuV (rms) of a sine of amplitude `v`.
fn dbu(v: f64) -> f64 {
    20.0 * fs_libm::log10(v / std::f64::consts::SQRT_2 / 1e-6)
}

fn row(j: &Json, det: &str) -> f64 {
    (j["runs"][0]["lines"][0]["rows"].as_array().unwrap().iter())
        .map(|r| r[det].as_f64().unwrap())
        .fold(f64::NEG_INFINITY, fs_spec::fmax)
}

/// A burst of 0.5 ms: the average is its share of the time, and a FAIL of the window alone is a
/// PASS when it comes every 100 ms.
#[test]
fn a_burst_that_comes_seldom() {
    let d = tone("burst", 0.0, 2e-3, 500);
    let j = d.json("V(a)");
    assert_eq!(j["verdict"], "FAIL", "{j}");
    assert!(j.get("every").is_none(), "{j}");
    let j = d.json("V(a) --every 20m");
    near(j["every"].as_f64().unwrap(), 20e-3, 1e-12, "every");
    let share = 20.0 * fs_libm::log10(0.5 / 20.0);
    near(row(&j, "avg"), dbu(2e-3) + share, 0.05, "average");
    let j = d.json("V(a) --every 100m");
    assert_eq!(j["verdict"], "PASS", "{j}");
    let (_, out, _) = d.emi("V(a) --every 100m");
    assert!(
        out.contains("comes every 100 ms")
            && out.contains("everything that happens within 100 ms has to be in the window"),
        "{out}"
    );
}

/// A step that goes back: the rest goes on, silence would read 26 dB less.
#[test]
fn a_step_and_its_way_back() {
    let d = tone("step", 200e-6, 2e-3, 500);
    let j = d.json("V(a) --every 1");
    near(row(&j, "avg"), dbu(200e-6), 0.4, "average");
    assert_eq!(j["verdict"], "PASS", "{j}");
}

/// Without the way back there is no PASS, and what is over the limit only because the end goes on is
/// no FAIL either; what is over it anyway stays one.
#[test]
fn a_step_without_a_way_back() {
    for (on, want) in [
        (100e-6, "INCOMPLETE"),
        (0.8e-3, "INCOMPLETE"),
        (10e-3, "FAIL"),
    ] {
        let d = tone("half", 10e-6, on, 5000);
        let j = d.json("V(a) --every 100m");
        assert_eq!(j["verdict"], want, "{on}: {j}");
        let said = j.to_string().contains("the way back is missing");
        assert_eq!(said, want == "INCOMPLETE", "{j}");
    }
}

#[test]
fn what_is_refused() {
    let d = tone("refused", 0.0, 1e-3, 500);
    for (args, why) in [
        ("--every 3m", "is not longer than the window"),
        ("--every 1 --period 1m", "do not go together"),
        ("--every 1 --qp-model exponential", "needs --qp-model diode"),
        ("--every 0", "must be > 0"),
    ] {
        let (code, _, err) = d.emi(&format!("V(a) {args}"));
        assert!(code == 2 && err.contains(why), "{args}: {code} {err}");
    }
    let j = d.json("V(a) --every 1 --from 0.5m --to 1.7m");
    assert_eq!(j["verdict"], "INCOMPLETE", "{j}");
    assert!(
        j.to_string()
            .contains("needs a window of at least 1.267 ms"),
        "{j}"
    );
}

/// The key of a plan. 1 mA (peak) of 1 MHz for 0.5 ms into the network, every 20 ms.
#[test]
fn the_key_of_a_plan() {
    let deck = |cycles: u32| {
        format!(
            "* t\nV1 vin 0 24\nR1 vin 0 1meg\nI1 vin 0 SINE(0 1m 1meg 2m 0 0 {cycles})\n.tran 200u\n.end\n"
        )
    };
    let plan = |port: &str, keys: &str| {
        format!(
            "deck = \"b.cir\"\nsettle = \"1m\"\n[board]\nplane = \"direct\"\n[port.dcin]\nwires = [\"vin\"]\noutside = [\"V1\"]\n{port}[test.e]\ntype = \"conducted-emission\"\nlimits = \"cispr32b\"\n{keys}"
        )
    };
    let go = |name: &str, cycles, port: &str, keys: &str| {
        emc_dir::run(name, &deck(cycles), &plan(port, keys))
    };
    // 50 ohm parallel to 50 uH + 5 ohm at 1 MHz: 49.38 ohm (the table of the standard)
    let on = dbu(1e-3 * 49.38);
    let (code, j) = go("every", 500, "", "every = \"20m\"\nlength = \"3m\"\n");
    let t = &j["tests"][0];
    let read = |what: &str| {
        let l = t["rows"].as_array().unwrap();
        let r = l.iter().find(|r| r["criterion"] == what);
        r.unwrap_or_else(|| panic!("{what}: {t}"))["reading"]
            .as_f64()
            .unwrap()
    };
    let share = 20.0 * fs_libm::log10(0.5 / 20.0);
    near(read("average"), on + share, 0.1, "average");
    let (f, unit) = at(&t["rows"][0], "frequency").split_once(' ').unwrap();
    let khz = f.parse::<f64>().unwrap() * if unit == "MHz" { 1e3 } else { 1.0 };
    near(khz, 1e3, 2.0, "frequency in kHz");
    assert!(
        read("quasi-peak") < on - 2.0 && read("quasi-peak") > on - 5.0,
        "{t}"
    );
    assert_eq!(code, 7, "{j}");
    assert!(
        t["notes"]
            .to_string()
            .contains("within 20 ms has to be in the window"),
        "{t}"
    );
    // no way back
    let (_, j) = go("half", 5000, "", "every = \"1\"\nlength = \"3m\"\n");
    assert!(j.to_string().contains("the way back is missing"), "{j}");
    let words: Vec<&Json> = (j["tests"][0]["rows"].as_array().unwrap().iter())
        .map(|r| &r["verdict"])
        .collect();
    assert!(
        !words.is_empty() && !j.to_string().contains("\"PASS\""),
        "{j}"
    );
    for (port, keys, why) in [
        ("", "every = \"20m\"\n", "give length too"),
        (
            "",
            "every = \"2m\"\nlength = \"3m\"\n",
            "not longer than length",
        ),
        (
            "mains = 50\n",
            "every = \"1\"\nlength = \"3m\"\nearth = \"none\"\n",
            "not for a port with mains",
        ),
    ] {
        let dir = emc_dir::Dir::new("no", &deck(500), &plan(port, keys));
        let (code, out, err) = dir.emc("");
        assert!(code == 2 && err.contains(why), "{why}: {code} {out}{err}");
    }
}

const BUCK: &str = "* own buck, 24 V to 5 V, 200 kHz, with a V-network at its input
Vs s 0 24
Ln s in 50u Rser=5m
Cn in rx 100n
Rn rx 0 50
Cr s 0 1u
Lf in a 1u Rser=10m Rpar=100
C1 a 0 4.7u Rser=10m Lser=1n
C2 a 0 22u Rser=1
S1 a sw g 0 swm
D1 0 sw dm
Vclk clk 0 PULSE(0 1 0 10n 10n 1u 5u)
.model swm SW(Ron=50m Roff=1Meg Vt=0.5 Vh=0.1)
.model dm D(IS=1e-9 RS=30m N=1 CJO=200p)
.save V(rx)
.options plotwinsize=0
";
/// 0.5 ms on, then off, every 25 ms.
const BURST: &str = "Ven en 0 PULSE(0 1 1.5025m 10n 10n 0.5m 25m)
Bg g 0 V=V(clk)*V(en)
L1 sw o 22u Rser=20m
Vo o 0 5
";
/// 0.5 A, and 3 A for 0.5 ms every 25 ms.
const LOAD: &str = "Bg g 0 V=V(clk)
L1 sw o 47u Rser=20m
C3 o 0 47u Rser=0.2 IC=4.6
R1 o 0 10
I1 o 0 PULSE(0 2.5 1.5m 1u 1u 0.5m 25m)
";

/// A run of 4 ms with the option reads what a run of three whole periods of 25 ms reads: every
/// point of the scan within 45 dB of the highest, the average where it is less than 20 dB below its
/// limit.
fn short_against_long(name: &str, rest: &str) {
    let deck = |w: &str, tran: &str| {
        Deck::new(
            &format!("{name}_{w}"),
            &format!("{BUCK}{rest}.tran 0 {tran} 4n\n.end\n"),
        )
    };
    let (short, long) = std::thread::scope(|s| {
        let long = s.spawn(|| deck("long", "75m 50m").json("V(rx) --period 25m --scan"));
        let short = deck("short", "4m 0").json("V(rx) --from 1m --every 25m --scan");
        (short, long.join().unwrap())
    });
    assert!(
        !short.to_string().contains("INCOMPLETE"),
        "{}",
        short["runs"][0]["lines"][0]["notices"]
    );
    let scan = |j: &Json, k: &str| -> Vec<f64> {
        let s = &j["runs"][0]["lines"][0]["scan"][0][k];
        s.as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect()
    };
    let (f, lq, la) = (scan(&long, "f"), scan(&long, "qp"), scan(&long, "avg"));
    let (sq, sa) = (scan(&short, "qp"), scan(&short, "avg"));
    let top = lq
        .iter()
        .fold(f64::NEG_INFINITY, |m, v| fs_spec::fmax(m, *v));
    let (mut q, mut a, mut far, mut n) = (0.0, 0.0, 0.0, 0);
    for i in (0..f.len()).filter(|&i| lq[i] > top - 45.0) {
        n += 1;
        q = fs_spec::fmax(q, (sq[i] - lq[i]).abs());
        let limit = fs_emi::limit_at(fs_emi::LimitClass::Cispr32B, f[i]).unwrap();
        let d = (sa[i] - la[i]).abs();
        if la[i] > limit.avg.unwrap() - 20.0 {
            a = fs_spec::fmax(a, d);
        } else {
            far = fs_spec::fmax(far, d);
        }
    }
    println!(
        "{name}: {n} points, quasi-peak {q:.2} dB, average {a:.2} dB, far below the limit {far:.2} dB"
    );
    assert!(
        n > 40 && q < 0.5 && a < 0.5,
        "{name}: {n} points, {q} dB, {a} dB"
    );
}

#[test]
#[ignore = "half a minute in release: cargo test --release --test e2e_emi_every -- --ignored"]
fn a_buck_in_bursts() {
    short_against_long("burst", BURST);
}

#[test]
#[ignore = "half a minute in release: cargo test --release --test e2e_emi_every -- --ignored"]
fn a_buck_with_a_load_step() {
    short_against_long("load", LOAD);
}
