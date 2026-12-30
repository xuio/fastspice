//! Emission tests of `fastspice emc`: readings of boards whose answer is known on paper, a board
//! with a planted fault, and what may never look like a pass.

use fs_libm::{log10, sqrt};
use serde_json::Value as Json;

mod emc_dir;
use emc_dir::{Dir, at, near, run};

/// The frequency of a row.
fn hertz(row: &Json) -> f64 {
    let (n, unit) = at(row, "frequency").split_once(' ').unwrap();
    n.parse::<f64>().unwrap() * if unit == "MHz" { 1e6 } else { 1e3 }
}

/// The reading of `detector` on `line` nearest to the top of the list.
fn reading(t: &Json, detector: &str, line: &str) -> f64 {
    let l = t["rows"].as_array().unwrap();
    (l.iter())
        .find(|r| r["criterion"] == detector && at(r, "line") == line)
        .unwrap_or_else(|| panic!("{detector} {line}: {t}"))["reading"]
        .as_f64()
        .unwrap()
}

fn db(v: f64) -> f64 {
    20.0 * log10(v / 1e-6)
}

/// Magnitude of (r + jx) parallel to 50 ohm: the V-network at `f`.
fn lisn(f: f64) -> f64 {
    let x = 2.0 * std::f64::consts::PI * f * 50e-6;
    50.0 * sqrt(25.0 + x * x) / sqrt(55.0 * 55.0 + x * x)
}

const DC: &str = "[port.dcin]\nwires = [\"vin\"]\noutside = [\"V1\"]\n";

/// 1 mA rms of 1 MHz into the network: current times impedance, on both detectors.
#[test]
fn a_known_current() {
    let deck =
        "* t\nV1 vin 0 24\nR1 vin 0 1meg\nI1 vin 0 SINE(0 1.41421356m 1meg)\n.tran 200u\n.end\n";
    let plan = format!(
        "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n{DC}[test.e]\ntype = \"conducted-emission\"\nlimits = \"cispr32b\"\n"
    );
    let (code, j) = run("sine", deck, &plan);
    assert_eq!(code, 7, "{j}");
    let t = &j["tests"][0];
    let want = db(1e-3 * lisn(1e6));
    // the table of the standard has 49.38 ohm
    near(want, db(1e-3 * 49.38), 0.05, "network");
    for d in ["quasi-peak", "average"] {
        near(reading(t, d, ""), want, 0.2, d);
    }
    let r = &t["rows"][0];
    assert_eq!(r["criterion"], "average");
    near(hertz(r), 1e6, 1e3, "frequency");
    near(r["margin_db"].as_f64().unwrap(), 46.0 - want, 0.2, "margin");
    let notes = t["notes"].to_string();
    assert!(
        notes.contains("only the other lines are measured"),
        "{notes}"
    );
    assert!(!notes.contains("limits below 150 kHz"), "{notes}");
}

/// Mains from 9 to 150 kHz against IEC 61000-6-3:2026: 200 Hz, the network of 50 uH + 5 ohm, whole periods
/// of 50 Hz. 1 mA rms at 20 kHz and 2 mA at 100 kHz from line to neutral read current times impedance; the
/// limits are straight over log f from 120.5 at 9 to 110 at 50 kHz and from 104 to 80 at 150 kHz.
#[test]
fn a_mains_port_below_150_khz() {
    let deck = "* t\nV1 l n SINE(0 325 50)\nR1 l n 100k\nI1 l n SINE(0 1.41421356m 20k)\nI2 l n SINE(0 2.82842712m 100k)\n.tran 40m\n.end\n";
    let plan = "deck = \"b.cir\"\nmax_step = \"0.4u\"\n[board]\nplane = { C = \"100p\" }\n[port.ac]\nwires = [\"l\"]\nreturn = \"n\"\noutside = [\"V1\"]\nmains = 50\n[test.e]\ntype = \"conducted-emission\"\nlimits = \"iec61000-6-3\"\nto = \"150k\"\nearth = \"none\"\nrows = 20\n";
    let (code, j) = run("banda", deck, plan);
    let t = &j["tests"][0];
    let row = |f: f64| {
        (t["rows"].as_array().unwrap().iter())
            .find(|r| {
                r["criterion"] == "quasi-peak"
                    && r["reading"].is_f64()
                    && (hertz(r) / f - 1.0).abs() < 0.01
            })
            .unwrap_or_else(|| panic!("{f}: {j}"))
    };
    for (f, ampere, z, limit) in [
        (
            20e3,
            1e-3,
            7.25,
            120.5 - 10.5 * log10(20.0 / 9.0) / log10(50.0 / 9.0),
        ),
        (100e3, 2e-3, 25.11, 104.0 - 24.0 * log10(2.0) / log10(3.0)),
    ] {
        // the table of the network, which has 5 ohm + 50 uH parallel to 50 ohm
        near(lisn(f), z, 0.01 * z, "network");
        let (r, want) = (row(f), db(ampere * z));
        near(r["reading"].as_f64().unwrap(), want, 0.4, "reading");
        near(
            r["margin_db"].as_f64().unwrap(),
            limit - want,
            0.4,
            "margin",
        );
    }
    assert_eq!(
        (code, row(100e3)["word"].as_str()),
        (7, Some("FAIL")),
        "{j}"
    );
    assert_eq!(t["rows"][0]["criterion"], "quasi-peak", "{j}");
    let notes = t["notes"].to_string();
    assert!(!notes.contains("limits below 150 kHz"), "{notes}");
}

/// Mains: whole periods of 50 Hz although only the range from 150 kHz on is read; a current from
/// line to neutral is differential mode.
#[test]
fn a_mains_port() {
    let deck = "* t\nV1 l n SINE(0 325 50)\nR1 l n 100k\nRg n g 100k\nC1 g 0 1n\nI1 l n SINE(0 1.41421356m 200k)\n.tran 40m\n.end\n";
    let plan = "deck = \"b.cir\"\nmax_step = \"0.2u\"\n[board]\nplane = { C = \"100p\" }\n[port.ac]\nwires = [\"l\"]\nreturn = \"n\"\noutside = [\"V1\"]\nmains = 50\n[test.e]\ntype = \"conducted-emission\"\nlimits = \"cispr32b\"\nto = \"400k\"\nearth = \"g\"\n";
    let d = Dir::new("mains", deck, plan);
    let (code, j) = d.json();
    let t = &j["tests"][0];
    let want = db(1e-3 * lisn(200e3));
    for l in ["l", "n"] {
        near(reading(t, "average", l), want, 0.4, l);
    }
    let r = &t["rows"][0];
    let mode = |k: &str| -> f64 { at(r, k).trim_end_matches(" dBuV").parse().unwrap() };
    near(mode("differential mode"), want, 0.4, "dm");
    assert!(mode("common mode") < want - 20.0, "{r}");
    // the rest of the limits is open, but a FAIL is a FAIL
    assert_eq!(code, 7, "{j}");
    let rows = t["rows"].to_string();
    assert!(
        rows.contains("400 kHz to 30 MHz: left out by the key to"),
        "{rows}"
    );
    // these limits are not the only ones for homes
    let notes = t["notes"].to_string();
    assert!(
        notes.contains("limits below 150 kHz") && notes.contains("without an emission standard"),
        "{notes}"
    );
    // what decides the common mode is asked for
    std::fs::write(d.0.join("a.toml"), plan.replace("earth = \"g\"\n", "")).unwrap();
    let (code, _, err) = d.emc("");
    assert!(code == 2 && err.contains("earth is missing"), "{err}");
}

/// The buck input of the examples: over the limits at a harmonic of the switching frequency;
/// the coil cures it. The page has the spectrum.
#[test]
fn a_supply_without_its_filter_coil() {
    let deck = include_str!("../../../docs/examples/emc/buck_input.cir");
    let plan = include_str!("../../../docs/examples/emc/buck_input.toml");
    let d = Dir::new("buck", deck, &plan.replace("buck_input.cir", "b.cir"));
    let (code, out, err) = d.emc("-j 2 --json --html p.html");
    let j: Json = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
    assert_eq!(code, 7, "{j}");
    let l = j["tests"].as_array().unwrap();
    assert_eq!(l[0]["word"], "FAIL", "{j}");
    assert_eq!(l[1]["variant"], "coil");
    assert_eq!(l[1]["word"], "PASS", "{j}");
    // a harmonic of 400 kHz, in the differential mode
    let r = &l[0]["rows"][0];
    let order = hertz(r) / 400e3;
    near(order, order.round(), 0.02, "harmonic");
    let mode = |k: &str| -> f64 { at(r, k).trim_end_matches(" dBuV").parse().unwrap() };
    assert!(
        mode("differential mode") > mode("common mode") + 20.0,
        "{r}"
    );
    let page = std::fs::read_to_string(d.0.join("p.html")).unwrap();
    assert!(page.contains("spectrum, line vin") && page.contains("class=\"limit\""));
}

/// The same bytes for every number of jobs.
#[test]
fn jobs_change_nothing() {
    let deck = "* t\nV1 vin 0 24\nR1 vin 0 1meg\nI1 vin 0 SINE(0 1m 1meg)\n.tran 20u\n.end\n";
    let plan = format!(
        "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n{DC}[test.e]\ntype = \"conducted-emission\"\nlimits = \"cispr32b\"\nperiod = \"1u\"\nto = \"3meg\"\n[variant.a]\nR1 = \"1k\"\n[variant.b]\nR1 = \"10k\"\n"
    );
    let d = Dir::new("jobs", deck, &plan);
    let all = |jobs: &str| {
        let (_, out, err) = d.emc(&format!("--restart -j {jobs} --json --html p.html"));
        assert!(out.contains("quasi-peak"), "{out}{err}");
        let file = |n: &str| std::fs::read(d.0.join(n)).unwrap();
        (out, file("a.runs.jsonl"), file("p.html"))
    };
    assert!(all("1") == all("3"));
}

/// The common-mode current of a cable: a node with 1 V against board ground, 10 pF from the
/// ground plane, drives the cable against the plane.
#[test]
fn the_current_of_a_cable() {
    let deck = "* t\nV1 d 0 1\nR1 d 0 1k\nVn x 0 SINE(0 1 1meg)\nRn x 0 1k\n.tran 5m\n.end\n";
    let plan = "deck = \"b.cir\"\n[board]\nplane = { C = \"100p\" }\nstrays = { x = \"10p\" }\n[port.usb]\nwires = [\"d\"]\nkind = \"signal\"\noutside = [\"V1\"]\n[test.e]\ntype = \"conducted-emission\"\nlimits = \"cispr32b-telecom-current\"\nperiod = \"1u\"\nto = \"4meg\"\n";
    let (code, j) = run("cable", deck, plan);
    let t = &j["tests"][0];
    // I = V jw C1 / (1 + jw R (C1 + C2))
    let w = 2.0 * std::f64::consts::PI * 1e6;
    let k = w * 150.0 * 110e-12;
    let i = w * 10e-12 / sqrt(1.0 + k * k) / std::f64::consts::SQRT_2;
    near(reading(t, "average", ""), db(i), 0.6, "current");
    assert_eq!(
        (code, t["rows"][0]["unit"].as_str()),
        (7, Some("dBuA")),
        "{j}"
    );
    let notes = t["notes"].to_string();
    assert!(!notes.contains("UNCONFIRMED"), "{notes}");
    assert!(
        notes.contains("own choice, CISPR 16-1-2") && notes.contains("current probe method"),
        "{notes}"
    );
}

/// The voltage probe goes from wire to wire: 1 MHz behind 10 kohm on two wires that hang together sees
/// 1500 ohm once, not twice (3 dB less for a source of high resistance would be a pass).
#[test]
fn one_voltage_probe_for_two_wires() {
    let deck = "* t\nVn x 0 SINE(0 1 1meg)\nRn x m 10k\nRa m a 1\nRb m b 1\n.tran 200u\n.end\n";
    let plan = "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.p]\nwires = [\"a\", \"b\"]\n\
                outside = []\nkind = \"signal\"\n[test.e]\ntype = \"conducted-emission\"\nlimits = \
                \"cispr14-1-ports\"\nperiod = \"1u\"\nto = \"4meg\"\n";
    let (_, j) = run("vprobe", deck, plan);
    let want = db(1500.0 / 11501.0 / std::f64::consts::SQRT_2);
    let l = j["tests"][0]["rows"].as_array().unwrap();
    for w in ["probe at a", "probe at b"] {
        let r = (l.iter()).find(|r| r["at"].to_string().contains(w) && r["criterion"] == "average");
        let r = r.unwrap_or_else(|| panic!("{w}: {j}"));
        near(r["reading"].as_f64().unwrap(), want, 0.1, w);
    }
}

/// A balanced pair with 10 mV of common mode at the asymmetric network.
#[test]
fn the_common_mode_of_a_pair() {
    let deck = "* t\nR9 hp hn 100\nVc c 0 SINE(0 14.1421356m 1meg)\nR1 c hp 1\nR2 c hn 1\nRh hp hn 1k\n.tran 5m\n.end\n";
    let plan = "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.eth]\nwires = [\"hp\", \"hn\"]\nkind = \"telecom\"\noutside = [\"Rh\"]\n[test.e]\ntype = \"conducted-emission\"\nlimits = \"cispr32a-telecom\"\ncategory = 5\nperiod = \"1u\"\nto = \"4meg\"\n";
    let (_, j) = run("pair", deck, plan);
    near(reading(&j["tests"][0], "average", ""), 80.0, 0.6, "pair");
}

/// 30 MHz and more at the CDNE.
#[test]
fn a_cable_above_30_mhz() {
    let deck = "* t\nV1 vin 0 24\nR1 vin 0 1k\nVn x 0 SINE(0 1.41421356m 50meg)\nRn x 0 1k\n.tran 3m\n.end\n";
    let plan = format!(
        "deck = \"b.cir\"\nsettle = \"3m\"\nmax_step = \"1u\"\n[board]\nplane = {{ C = \"1p\" }}\nstrays = {{ x = \"100p\" }}\n{DC}[test.e]\ntype = \"conducted-emission\"\nlimits = \"cispr15-cdne\"\nperiod = \"20n\"\n"
    )
    .replace("3m", "20u");
    let (code, j) = run("cdne", deck, &plan);
    let t = &j["tests"][0];
    // 1 mV behind 100 pF + 150 ohm || 1 pF
    let w = 2.0 * std::f64::consts::PI * 50e6;
    let k = w * 150.0;
    let v = 1e-3 * k * 100e-12 / sqrt(1.0 + (k * 101e-12) * (k * 101e-12));
    near(reading(t, "quasi-peak", ""), db(v), 0.4, "cdne");
    assert_eq!(code, 0, "{j}");
}

/// What was not measured is no pass.
#[test]
fn an_open_range_is_no_pass() {
    let deck = "* t\nV1 vin 0 24\nR1 vin 0 1meg\nI1 vin 0 SINE(0 1u 1meg)\n.tran 200u\n.end\n";
    let plan = |more: &str| {
        format!(
            "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n{DC}[test.e]\ntype = \"conducted-emission\"\nperiod = \"1u\"\n{more}"
        )
    };
    let b = "limits = \"cispr32b\"\n";
    let (code, j) = run("good", deck, &plan(b));
    assert_eq!((code, j["word"].as_str()), (0, Some("PASS")), "{j}");
    // too short for the bandwidth: with the length that is needed
    let (code, j) = run(
        "short",
        deck,
        &format!(
            "settle = \"20u\"\n{}",
            plan(&format!("{b}length = \"100u\"\n"))
        ),
    );
    let why = j["tests"][0]["reason"].as_str().unwrap();
    assert_eq!((code, j["word"].as_str()), (8, Some("INCOMPLETE")), "{j}");
    assert!(
        why.contains("150 kHz to 30 MHz") && why.contains("556 us"),
        "{why}"
    );
    // no source of disturbance
    let quiet = deck.replace("SINE(0 1u 1meg)", "1m");
    let (code, j) = run("quiet", &quiet, &plan(b));
    let why = j["tests"][0]["reason"].as_str().unwrap();
    assert!(
        code == 8 && why.contains("nothing disturbs this port"),
        "{why}"
    );
    // still charging: 1 mF behind 1 ohm
    let slow = deck.replace("R1 vin 0 1meg", "R1 vin c 1\nC1 c 0 1m IC=0");
    let (code, j) = run(
        "slow",
        &slow.replace(".tran 200u", ".tran 200u uic"),
        &plan(b),
    );
    let why = j["tests"][0]["reason"].as_str().unwrap();
    assert!(code == 8 && why.contains("make settle longer"), "{why}");
}

#[test]
fn problems_are_named() {
    let deck = "* t\nV1 vin 0 24\nR1 vin 0 1meg\nI1 vin 0 SINE(0 1m 1meg)\n.tran 20u\n.end\n";
    let plan = format!(
        "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n{DC}[test.e]\ntype = \"conducted-emission\"\nlimits = \"cispr32b\"\n"
    );
    let d = Dir::new("bad", deck, &plan);
    for (from, to, want) in [
        ("limits = \"cispr32b\"\n", "", "limits is missing"),
        ("cispr32b", "cispr23b", "did you mean cispr32b"),
        ("cispr32b", "cispr32b-radiated", "type radiated-emission"),
        ("cispr32b", "cispr14-1-power", "type disturbance-power"),
        ("cispr32b", "cispr32b-telecom", "signal or telecom port"),
        ("cispr32b", "iec61000-6-3-dc-delta", "not the ground plane"),
        ("cispr32b", "cispr15-cdne", "no common mode"),
        (
            "cispr32b\"",
            "cispr32b\"\nto = \"100k\"",
            "no limit up to this",
        ),
        (
            "cispr32b\"",
            "cispr32b\"\nrows = 0.5",
            "rows: need a whole number",
        ),
        (
            "cispr32b\"",
            "cispr32b\"\ncategory = 5",
            "asymmetric network",
        ),
        ("cispr32b\"", "cispr32b\"\nearth = \"pe\"", "no node pe"),
        ("cispr32b\"", "cispr32b\"\nlevels = [1]", "has no levels"),
        ("cispr32b\"", "cispr32b\"\nlimit = 1", "did you mean limits"),
    ] {
        assert!(plan.contains(from), "{from}");
        std::fs::write(d.0.join("a.toml"), plan.replacen(from, to, 1)).unwrap();
        let (code, _, err) = d.emc("--list");
        assert!(code == 2 && err.contains(want), "{to}: {code} {err}");
    }
    // a standard nobody has checked: not run, and no pass
    std::fs::write(d.0.join("a.toml"), plan.replace("cispr32b", "cispr25-5")).unwrap();
    let (code, j) = d.json();
    assert_eq!(
        (code, j["tests"][0]["word"].as_str()),
        (8, Some("NOT RUN")),
        "{j}"
    );
}

/// Edges of 20 ns: what a reading loses by the time step stays below what the report allows for,
/// a = 1.3 (pi f h)^2 of the amplitude, also for the weak lines between strong ones. The exact
/// level: a trapezoid of A = 10 mA, 420 ns wide at half height with edges of 20 ns, has the lines
/// 2 A 0.42 sinc(pi n 0.42) sinc(pi n 0.02), and they flow into 10 nF, 1 kohm and the network
/// (50 uH + 5 ohm beside 50 ohm) in parallel: 42.2 dBuV at 20 MHz, 31.6 dBuV at 30 MHz.
#[test]
fn a_large_step_reads_too_low() {
    let pi = std::f64::consts::PI;
    let deck = "* t\nV1 vin 0 24\nR1 vin 0 1k\nI1 vin 0 PULSE(0 10m 0 20n 20n 400n 1u)\nC1 vin 0 10n\n.tran 5u\n.end\n";
    // the largest step the test allows up to 30 MHz
    let h = 1.0 / 240e6;
    let plan = format!(
        "deck = \"b.cir\"\nmax_step = {h:e}\n[board]\nplane = \"direct\"\n{DC}[test.e]\ntype = \"conducted-emission\"\nlimits = \"cispr32b\"\nperiod = \"1u\"\nrows = 60\n"
    );
    let exact = |f: f64| {
        let sinc = |x: f64| fs_libm::sin(x).abs() / x;
        let n = f / 1e6;
        let amps = 2.0 * 10e-3 * 0.42 * sinc(pi * n * 0.42) * sinc(pi * n * 0.02) / sqrt(2.0);
        let (w, x) = (2.0 * pi * f, 2.0 * pi * f * 50e-6);
        let g = 1e-3 + 1.0 / 50.0 + 5.0 / (25.0 + x * x);
        let b = w * 10e-9 - x / (25.0 + x * x);
        db(amps / sqrt(g * g + b * b))
    };
    near(exact(20e6), 42.2, 0.05, "20 MHz by hand");
    near(exact(30e6), 31.6, 0.05, "30 MHz by hand");
    let (_, j) = run("step", deck, &plan);
    let mut seen = 0;
    for r in j["tests"][0]["rows"].as_array().unwrap() {
        if r["criterion"] != "quasi-peak" || !at(r, "no harmonic of").is_empty() {
            continue;
        }
        let f = (hertz(r) / 1e6).round() * 1e6;
        let lost = exact(f) - r["reading"].as_f64().unwrap();
        let x = pi * f * h;
        let a = 1.3 * x * x;
        let most = 8.686 * (a + 0.5 * a * a);
        assert!(lost < most + 0.05, "{f} Hz: {lost:.3} dB, {most:.3}");
        assert!(lost > -0.15, "{f} Hz reads too high: {lost:.3} dB");
        seen += 1;
    }
    assert!(seen >= 10, "{seen}");
}

/// A buck whose diode recovers in 10 ns, with a snubber: narrow spikes on uneven time steps. The
/// level of 400 kHz, and with it the word, must not hang on the accuracy of the run (with
/// LTspice's output smoothing it was a pass at the default and a fail with `reltol=1e-4`).
#[test]
fn spikes_of_a_recovering_diode() {
    let deck = "* 24 V to 5 V, 1.1 A\nV1 vin 0 24\nC1 vin 0 4.7u Rser=5m Lser=1n\nC3 vin 0 10u Rser=2 Lser=10n\n\
        Lf vin in 2.2u Rser=10m Rpar=1k Cpar=5p\nC2 in 0 4.7u Rser=5m Lser=1n\nS1 in sw g sw sw\nD1 0 sw dx\n\
        L1 sw out 22u Rser=30m Cpar=5p\nCo out 0 4.7u Rser=5m Lser=1n\nR1 out 0 4.3\n\
        Vg g sw PULSE(0 5 0.2u 10n 10n 0.55u 2.5u)\nRsn sw nsn 2\nCsn nsn 0 1n\n\
        * the mean input current from the start: the coils of the network do not ring\n\
        I2 in 0 PWL(0 0.2723 1n 0)\n.ic V(out)=4.91287 I(L1)=0.951351\n\
        .model sw SW(Ron=30m Roff=1meg Vt=2.5 Vh=-2)\n.model dx D(IS=1e-9 N=1.05 RS=20m TT=10n)\n\
        .tran 0 100u\n.end\n";
    let plan = format!(
        "deck = \"b.cir\"\nsettle = \"0.3m\"\n[board]\nplane = {{ C = \"100p\" }}\nstrays = {{ sw = \"0.1p\" }}\n{DC}[test.e]\ntype = \"conducted-emission\"\nlimits = \"cispr32b\"\nperiod = \"2.5u\"\n"
    );
    let level = |deck: &str| {
        let (code, j) = run("recovery", deck, &plan);
        let r = &j["tests"][0]["rows"][0];
        assert_eq!((code, r["word"].as_str()), (7, Some("FAIL")), "{j}");
        near(hertz(r), 400e3, 1e3, "frequency");
        r["reading"].as_f64().unwrap()
    };
    let fine = level(&deck.replace(".tran", ".options reltol=1e-4\n.tran"));
    near(level(deck), fine, 0.3, "400 kHz");
}

/// A pure tone of 1 MHz into a linear board has no line at 3 MHz. What the time steps leave there stays 10 dB below
/// the limit (with LTspice's output smoothing it was 1.3 dB above it, a false fail).
#[test]
fn a_pure_tone_has_no_harmonics() {
    let deck = "* t\nV1 vin 0 24\nR1 vin 0 1meg\nI1 vin 0 SINE(0 1m 1meg)\n.tran 20u\n.end\n";
    let plan = format!(
        "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n{DC}[test.e]\ntype = \"conducted-emission\"\nlimits = \"cispr32b\"\nperiod = \"1u\"\nto = \"3meg\"\nrows = 60\n"
    );
    let (_, j) = run("pure", deck, &plan);
    let l = j["tests"][0]["rows"].as_array().unwrap();
    let is = |r: &&Json, f: f64| !at(r, "frequency").is_empty() && (hertz(r) - f).abs() < 50e3;
    let line = |f: f64| {
        let r = l.iter().find(|r| r["criterion"] == "average" && is(r, f));
        r.unwrap_or_else(|| panic!("{f}: {j}"))["margin_db"]
            .as_f64()
            .unwrap()
    };
    // the tone itself: 90.9 dBuV against 46
    near(
        line(1e6),
        46.0 - db(1e-3 / sqrt(2.0) * lisn(1e6)),
        0.2,
        "1 MHz",
    );
    assert!(line(3e6) > 10.0, "{}", line(3e6));
}

/// Tests `only` of the complete example: the surge finds the missing diode, the diode cures it, and
/// everything else passes.
fn one_board(only: &str) {
    let deck = include_str!("../../../docs/examples/emc/dc_board.cir");
    let plan = include_str!("../../../docs/examples/emc/dc_board.toml");
    let name = format!("board-{}", only.replace(',', "-"));
    // one of its three tones at one of twelve phases to the converter: a debug build takes 20 s for each
    let list = "freq = [\"1meg\", \"3meg\", \"10meg\"]";
    assert!(plan.contains(list));
    let plan = plan.replace(list, "freq = [\"3meg\"]\nphases = [0]");
    let d = Dir::new(&name, deck, &plan.replace("dc_board.cir", "b.cir"));
    let (code, out, err) = d.emc(&format!("--json --only {only}"));
    let j: Json = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
    let all = j["tests"].as_array().unwrap();
    let ran: Vec<&Json> = all.iter().filter(|t| t["word"] != "NOT RUN").collect();
    assert_eq!(ran.len(), 2 * only.split(',').count(), "{j}");
    let surge = |t: &Json| t["test"] == "surge" && t["variant"].is_null();
    for t in &ran {
        assert_eq!(t["word"], if surge(t) { "FAIL" } else { "PASS" }, "{t}");
    }
    assert_eq!(code, if only.contains("surge") { 7 } else { 0 }, "{j}");
}

#[test]
fn one_board_emission() {
    one_board("emission");
}

#[test]
fn one_board_pulses() {
    one_board("esd,burst,surge");
}

#[test]
fn one_board_radio_frequency() {
    one_board("rf");
}

/// A second converter that does not run in step with the first: its line at 1.73405 MHz is
/// no harmonic of 10 kHz, and the window of six periods closed to a ring read it 0.9 dB too low:
/// 45.8 dBuV, a pass. 611.7 uV behind 50 ohm into the network are 46.69 dBuV.
#[test]
fn a_second_clock() {
    let deck = "* t\nV1 vin 0 0\nV2 a 0 SINE(0 200u 100k)\nV3 b a SINE(0 611.709u 1734050)\nC1 b c 10u\nR1 c vin 50\n.tran 0 50u\n.end\n";
    let plan = |uv: &str, more: &str| {
        let plan = format!(
            "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n{DC}[test.e]\ntype = \"conducted-emission\"\nlimits = \"cispr32b\"\n{more}"
        );
        run("clocks", &deck.replace("611.709u", uv), &plan)
    };
    let (f, x) = (1.73405e6, 2.0 * std::f64::consts::PI * 1.73405e6 * 50e-6);
    // 50 ohm parallel to 5 ohm + jx, and 50 ohm of the source
    let d = 55.0 * 55.0 + x * x;
    let (re, im) = (50.0 * (5.0 * 55.0 + x * x) / d, 50.0 * 50.0 * x / d);
    let rms = 611.709e-6 / std::f64::consts::SQRT_2;
    let want = db(rms * lisn(f) / fs_libm::hypot(50.0 + re, im));
    let (code, j) = plan("611.709u", "period = \"100u\"\n");
    assert_eq!(code, 7, "{j}");
    let r = &j["tests"][0]["rows"][0];
    assert_eq!(
        (&r["criterion"], &r["word"]),
        (&"average".into(), &"FAIL".into()),
        "{j}"
    );
    near(r["reading"].as_f64().unwrap(), want, 0.1, "average");
    near(hertz(r), f, 2e3, "frequency");
    // 1.4 dB less is a pass
    let (code, j) = plan("520u", "period = \"100u\"\n");
    assert_eq!(code, 0, "{j}");
}

/// Two second clocks 400 Hz apart, 47 dBuV together against 46, in a window of 560 us, a quarter of
/// their beat. Nobody gives a period, the 100 kHz current shows one. Whatever part of the
/// beat the window has, it is no pass; where the lines are weakest it was one. One clock alone
/// 2 dB below the limit is a pass.
#[test]
fn two_clocks_close_together() {
    let deck = "* t\nV1 vin 0 0\nV2 a 0 SINE(0 2 100k)\nV3 b a SINE(0 {first} 1.7341meg)\nV4 d b SINE(0 {second} 1.7345meg 0 0 {turn})\nC1 d c 10u\nR1 c vin 50\n.tran 0 50u\n.end\n";
    let plan = format!(
        "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n{DC}[test.e]\ntype = \"conducted-emission\"\nlimits = \"cispr32b\"\n"
    );
    let run = |first: &str, second: &str, turn: u32| {
        let deck = (deck.replace("{first}", first))
            .replace("{second}", second)
            .replace("{turn}", &turn.to_string());
        run(&format!("close{turn}"), &deck, &plan)
    };
    let mut open = 0;
    for turn in [0, 60, 120, 180, 240, 300] {
        let (code, j) = run("535u", "480u", turn);
        assert_ne!(code, 0, "{turn}: {j}");
        let rows = j["tests"][0]["rows"].as_array().unwrap();
        open += usize::from(rows.iter().any(|r| {
            let why = r["reason"].as_str().unwrap_or("");
            r["word"] == "INCOMPLETE" && why.contains("changes slowly")
        }));
    }
    assert!(open > 0, "no part of the beat hides the limit");
    let (code, j) = run("455u", "0", 7);
    assert_eq!(code, 0, "{j}");
}
