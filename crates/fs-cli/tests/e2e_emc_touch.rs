//! Touch current of `fastspice emc` against closed forms: the three networks, every case of a mains
//! filter, the line about stray capacitance, and plans that are refused.

use std::f64::consts::{PI, SQRT_2};

use fs_cli::emcnet::find;
use fs_libm::hypot;
use fs_spec::OutputTimeout as _;

mod common;
mod emc_dir;
use emc_dir::{Dir, at, near, run};

type C = (f64, f64);
fn mul(a: C, b: C) -> C {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}
fn inv(a: C) -> C {
    let d = a.0 * a.0 + a.1 * a.1;
    (a.0 / d, -a.1 / d)
}
fn add(a: C, b: C) -> C {
    (a.0 + b.0, a.1 + b.1)
}
fn par(a: C, b: C) -> C {
    inv(add(inv(a), inv(b)))
}
fn mag(a: C) -> f64 {
    hypot(a.0, a.1)
}

/// Input and transfer impedance on paper, from the part values of IEC 60990:2016, Figures 3 to 5, written
/// down here a second time.
fn paper(net: &str, f: f64) -> (C, C) {
    let c = |c: f64| (0.0, -1.0 / (2.0 * PI * f * c));
    let body = par((1500.0, 0.0), c(0.22e-6));
    let out = match net {
        "touch_unweighted" => return (add(body, (500.0, 0.0)), (500.0, 0.0)),
        "touch_perception" => c(22e-9),
        _ => par(c(9.1e-9), add((20e3, 0.0), c(6.2e-9))),
    };
    let way = add((10e3, 0.0), out);
    let top = par((500.0, 0.0), way);
    (add(body, top), mul(top, mul(out, inv(way))))
}

fn close(a: f64, b: f64, rel: f64, what: &str) {
    assert!(
        (a - b).abs() <= rel * b.abs(),
        "{what}: {a:e} against {b:e}"
    );
}

#[test]
fn the_networks() {
    let dir = Dir::new("touchnet", "", "");
    for name in ["touch_unweighted", "touch_perception", "touch_letgo"] {
        let d = dir.0.join(format!("{name}.net"));
        let sub = find(name).unwrap().subckt();
        let deck = format!("* t\n{sub}X1 a 0 rx {name}\nI1 0 a AC 1\n.ac dec 3 20 1meg\n.end\n");
        std::fs::write(&d, deck).unwrap();
        let o = std::process::Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["-b", d.to_str().unwrap(), "--no-ltspice-lib"])
            .output_timeout()
            .unwrap();
        assert!(o.status.success());
        let raw = std::fs::read(d.with_extension("raw")).unwrap();
        let p = fs_out::raw::read_raw(&raw).unwrap().plots.remove(0);
        let f = common::complex(&p, "frequency");
        let (a, rx) = (common::complex(&p, "v(a)"), common::complex(&p, "v(rx)"));
        for ((f, a), rx) in f.iter().zip(a).zip(rx) {
            let (z, t) = paper(name, f.0);
            close(mag(a), mag(z), 1e-6, name);
            close(mag(rx), mag(t), 1e-6, name);
        }
    }
    // single points of Annex K, as printed
    for (net, f, want) in [
        ("touch_perception", 1e3, 284.0),
        ("touch_letgo", 1e3, 340.0),
    ] {
        close(mag(paper(net, f).1), want, 2e-3, net);
    }
}

const BOARD: &str = "* t\nV1 l n SIN(0 325 50)\nR1 l n 1k\nC1 l 0 4.7n\nC2 n 0 2.2n\nC3 l out 1n\nC4 n out 470p\n.tran 60m\n.end\n";
const PORT: &str =
    "deck = \"b.cir\"\n[port.ac]\nwires = [\"l\", \"n\"]\noutside = [\"V1\"]\nmains = 50\n";
const TEST: &str = "[test.touch]\ntype = \"touch-current\"\nvoltage = 200\ntolerance = 5\nneutral = \"n\"\nearth = \"0\"\nat = [\"0\", \"out\"]\n";
const PASS: &str = "[pass.a]\ntouch = \"perception\"\npeak = \"1m\"\n";

fn plan(pass: &str) -> String {
    format!("{PORT}{TEST}{pass}")
}

/// Peak and rms of every run, from the journal.
fn values(text: &str) -> Vec<[f64; 2]> {
    let get = |l: &str, k: &str| {
        let from = l.split_once(&format!("[\"{k}\","))?.1;
        from.split_once(']')?.0.parse().ok()
    };
    (text.lines())
        .filter_map(|l| Some([get(l, "peak")?, get(l, "rms")?]))
        .collect()
}

/// Two parts, two networks, both polarities; earth closed, earth open, neutral open.
#[test]
fn every_case_of_a_filter() {
    let p = plan(
        "[pass.a]\ntouch = \"perception\"\npeak = \"1m\"\n[pass.b]\ntouch = \"unweighted\"\nrms = \"0.2m\"\n",
    );
    let d = Dir::new("touch", BOARD, &p);
    let (code, j) = d.json();
    let runs = values(&std::fs::read_to_string(d.0.join("a.runs.jsonl")).unwrap());
    assert_eq!(runs.len(), 24, "{j}");
    // through `c` from the hot wire, `cold` from the earthed one, into the network
    let (v, w) = (210.0, 2.0 * PI * 50.0);
    let rms = |net: &str, c: f64, cold: f64| {
        let (z, t) = paper(net, 50.0);
        let y = add(inv(z), (0.0, w * (c + cold)));
        let u = mul((0.0, w * c * v), inv(y));
        mag(mul(mul(u, inv(z)), t)) / 500.0
    };
    let mut k = 0;
    for (l, n) in [(4.7e-9, 2.2e-9), (1e-9, 0.47e-9)] {
        for net in ["touch_perception", "touch_unweighted"] {
            for (hot, cold) in [(l, n), (n, l)] {
                let closed = if l > 2e-9 { 0.0 } else { rms(net, hot, cold) };
                let open = rms(net, hot, cold);
                // the load ties both wires to the hot one, and the earth holds node 0
                let neutral = if l > 2e-9 { 0.0 } else { rms(net, l + n, 0.0) };
                for want in [closed, open, neutral] {
                    let [peak, got] = runs[k];
                    // 1 Gohm carries up to 0.3 uA
                    let ok = |x: f64, y: f64| (x - y).abs() <= 5e-7 + 2e-3 * y;
                    assert!(ok(got, want), "run {k}: {got:e} against {want:e}");
                    assert!(ok(peak, SQRT_2 * want), "run {k}: {peak:e}, {want:e}");
                    k += 1;
                }
            }
        }
    }
    // one row for each limit: the worst case
    let t = &j["tests"][0];
    let rows = t["rows"].as_array().unwrap();
    assert_eq!((rows.len(), code), (2, 7), "{t}");
    assert_eq!(
        (&rows[0]["word"], &rows[1]["word"]),
        (&"PASS".into(), &"FAIL".into())
    );
    let want = 1e3 * rms("touch_unweighted", 4.7e-9, 2.2e-9);
    near(
        rows[1]["reading"].as_f64().unwrap(),
        want,
        2e-3 * want,
        "worst",
    );
    assert_eq!(
        at(&rows[1], "set-up"),
        "0 to earth, unweighted, earth open, 210 V"
    );
}

/// A part of 0.9 % that dies away before `settle` counts as settled, but is not read.
#[test]
fn only_the_periods_after_settle() {
    let deck = "* t\nV1 l n SIN(0 325 50)\nR1 l n 1k\nR2 n 0 1\nI1 0 x SIN(0 100u 50)\nI2 0 x SIN(0 0.9u 50 0 40)\n.tran 100m\n.end\n";
    let p = plan("[pass.a]\ntouch = \"unweighted\"\nrms = \"1m\"\n");
    let p = p
        .replace("[\"0\", \"out\"]", "\"x\"")
        .replace("earth = \"0\"", "earth = \"none\"");
    let (code, j) = run("late", deck, &p);
    assert_eq!(code, 0, "{j}");
    let got = j["tests"][0]["rows"][0]["reading"].as_f64().unwrap();
    near(got, 0.1 / SQRT_2, 1e-4, "mA rms");
}

#[test]
fn a_loose_deck_is_run_tighter() {
    for (deck, first) in [("1e-3", "1e-4"), ("1e-5", "1e-5")] {
        let text = BOARD.replace(".end\n", &format!(".options reltol={deck}\n.end\n"));
        let d = Dir::new(&format!("tol{deck}"), &text, &plan(PASS));
        d.emc("--deck 0");
        let run = std::fs::read_to_string(d.0.join("a.run0.cir")).unwrap();
        let got = run.lines().find(|l| l.contains("reltol"));
        assert!(got.unwrap().ends_with(first), "{got:?}");
    }
}

/// No result without the line about stray capacitance, whatever shows it.
#[test]
fn stray_capacitance_is_named() {
    let p = plan("[pass.a]\ntouch = \"let-go\"\npeak = \"5m\"\n[tolerance]\nC1 = \"10%\"\n");
    let d = Dir::new("stray", BOARD, &p);
    for args in [
        "",
        "--json",
        "--html o.html",
        "--tune",
        "--boards 2",
        "--boards 2 --json",
    ] {
        let (code, out, err) = d.emc(args);
        assert_eq!(code, 0, "{args}: {out}{err}");
        assert!(
            out.contains("PASS") || args.contains("--json"),
            "{args}: {out}"
        );
        assert!(out.contains("too LOW"), "{args}: {out}");
    }
    assert!(
        std::fs::read_to_string(d.0.join("o.html"))
            .unwrap()
            .contains("too LOW")
    );
}

#[test]
fn plans_that_are_refused() {
    let ok = plan(PASS);
    for (from, to, why) in [
        (PASS, "", "has the networks, not the limits"),
        ("tolerance = 5\n", "", "tolerance is missing"),
        ("voltage = 200\n", "", "voltage is missing"),
        ("neutral = \"n\"", "neutral = \"0\"", "are both 0"),
        ("neutral = \"n\"", "neutral = \"x\"", "no wire of the port"),
        ("[\"0\", \"out\"]", "[\"box\"]", "no node box"),
        ("[\"0\", \"out\"]", "[\"l\"]", "wire of the mains"),
        ("[\"0\", \"out\"]", "[[\"0\", \"0\"]]", "twice in one pair"),
        ("peak = \"1m\"", "shift = \"1m\"", "shift"),
        ("peak = \"1m\"", "", "no limit"),
        ("\"perception\"", "\"hand\"", "need \"perception\""),
        (
            TEST,
            "[test.burst]\nlevels = [500]\npass = [\"a\"]\n",
            "criterion",
        ),
    ] {
        assert!(ok.contains(from), "{from}");
        let (code, out, err) = Dir::new("bad", BOARD, &ok.replace(from, to)).emc("");
        assert!(code != 0 && err.contains(why), "{why}: {code} {out}{err}");
    }
    // two hands, and equipment without an earth
    let two = ok.replace("[\"0\", \"out\"]", "[[\"out\", \"0\"]]");
    let two = two.replace("earth = \"0\"", "earth = \"none\"");
    let (code, j) = run("two", BOARD, &two);
    let got = at(&j["tests"][0]["rows"][0], "set-up");
    assert_eq!(code, 0, "{j}");
    assert!(got.starts_with("out to 0, perception, no earth"), "{got}");
}
