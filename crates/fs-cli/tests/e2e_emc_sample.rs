//! `sample = {...}`: how far a reading of an ADC can be off under a tone. The right values are
//! by hand: a tone of 1 V rms behind 50 ohm at 10 kohm, then 1 kohm and 10 nF.

use fs_libm::{sin, sqrt};
use serde_json::Value as Json;
use std::f64::consts::PI;

#[allow(dead_code)]
mod emc_dir;
use emc_dir::{Dir, at, run};

const DECK: &str =
    "* t\nV1 x 0 0\nR0 x 0 10k\nR1 x pin 1k\nC1 pin 0 10n\nV2 r 0 SIN(0 50m 50k)\n.tran 1m\n.end\n";

fn plan(pass: &str, freq: &str) -> String {
    format!(
        "deck = \"b.cir\"\n[port.a]\nwires = [\"x\"]\noutside = [\"V1\"]\n[pass.p]\n{pass}\n\
         [test.differential-mode]\nlevels = [1]\nimpedance = 50\nfreq = {freq}\n"
    )
}

fn deck() -> String {
    DECK.replace("V2 r 0 SIN(0 50m 50k)\n", "")
}

/// The amplitude at the pin.
fn hand(f: f64) -> f64 {
    let (c, w) = (10e-9, 2.0 * PI * f);
    // 50 ohm || 10k, then 1k and C
    let (v, r) = (sqrt(2.0) * 10e3 / 10050.0, 1e3 + 50.0 * 10e3 / 10050.0);
    v / sqrt(1.0 + (w * r * c) * (w * r * c))
}

fn row(j: &Json) -> &Json {
    &j["tests"][0]["rows"][0]
}

/// The plan runs, the reading is `want` within 1 %, and the row says `text`.
fn is(d: &Dir, want: f64, text: &str) -> Json {
    let (code, j) = d.json();
    let r = row(&j)["reading"].as_f64().unwrap_or_else(|| panic!("{j}"));
    assert!((r / want - 1.0).abs() < 0.01, "{r} against {want}");
    assert!(at(row(&j), "sample").contains(text), "{}", row(&j));
    assert_eq!(code == 7, row(&j)["word"] == "FAIL", "{j}");
    j
}

fn has(text: &str, want: &str) {
    assert!(text.contains(want), "no {want} in {text}");
}

const LSB: &str = "signal = \"V(pin)\"\nshift = \"4 lsb\"\n\
                   sample = { rate = \"10k\", average = 16, bits = 10, range = 2.048 }";

#[test]
fn a_tone_on_a_multiple_counts_in_full() {
    for (f, k) in [(10e3, 1), (30e3, 3), (100e3, 10)] {
        let d = Dir::new("on", &deck(), &plan(LSB, &format!("[{f}]")));
        let text = format!("counts as {k} x 10 kHz, 16 samples averaged, ");
        let j = is(&d, hand(f), &text);
        assert_eq!(row(&j)["limit"].as_f64(), Some(8e-3));
        assert_eq!(row(&j)["word"], "FAIL");
        has(at(row(&j), "sample"), "LSB (allowed 4)");
        if k == 10 {
            has(
                &d.emc("--explain a --parts none").1,
                "reading error of V(pin)",
            );
        }
    }
    // 3.7 kHz beside a multiple most of it is averaged away; the mean alone does not move at all
    let d = Dir::new("off", &deck(), &plan(LSB, "[33.7e3]"));
    let want = hand(33.7e3) / (16.0 * sin(0.37 * PI));
    is(&d, want, "not at a multiple of 10 kHz, 16 samples");
    let mean = plan("signal = \"V(pin)\"\nshift = \"1m\"", "[10e3]");
    assert_eq!(row(&run("mean", &deck(), &mean).1)["word"], "PASS");
}

/// `--boards`: the part of the limit is the reading error against `shift`. Close to the limit, and still
/// nothing runs again finer: that is for pulses.
#[test]
fn boards_have_the_reading_error_as_part_of_the_limit() {
    let s = "signal = \"V(pin)\"\nshift = 1.5\nsample = { rate = \"10k\", average = 16 }";
    let p = plan(s, "[10e3]") + "[tolerance]\nC1 = \"20%\"\n";
    let d = Dir::new("boards", &deck(), &p);
    let json = |args: &str| serde_json::from_str::<Json>(&d.emc(args).1).unwrap();
    let all = json("--boards 3 --json")["tests"][0]["margins"].clone();
    let part = |k: usize| all[k][1].as_f64().unwrap_or_else(|| panic!("{all}"));
    assert!((part(0) / (hand(10e3) / 1.5) - 1.0).abs() < 0.01, "{all}");
    let one = json("--board 2 --json");
    assert_eq!(row(&one)["reading"].as_f64().unwrap() / 1.5, part(2));
    assert!(part(2) != part(0) && row(&one)["finer"].is_null(), "{one}");
}

/// The board's own 50 kHz sits on 5 x 10 kHz, the tone 2.5 kHz beside a multiple.
#[test]
fn the_ripple_of_the_board_is_named() {
    let s = "signal = \"V(pin)+V(r)\"\nshift = 1\nsample = { rate = \"10k\", average = 16 }";
    let d = Dir::new("clock", DECK, &(plan(s, "[62.5e3]") + "clock = \"50k\"\n"));
    let want = 0.05 + hand(62.5e3) / (16.0 * sin(0.25 * PI));
    is(&d, want, "16 samples averaged, up to 51");
    let text = d.emc("").1;
    has(&text, "of it is the board's own ripple, reading error ");
    let rule = "a frequency within 1 % of a multiple counts as on it";
    assert_eq!(text.matches(rule).count(), 1, "{text}");
}

/// The same without `sample`: the beat of tone and clock is no motion, a slow rise under it is.
#[test]
fn a_beat_with_the_clock_is_settled_and_a_drift_is_not() {
    let clock = "clock = \"50k\"\n";
    for limit in ["peak = 1", "max = 1", "min = -1", "shift = 0.1"] {
        let p = plan(&format!("signal = \"V(pin)+V(r)\"\n{limit}"), "[62.5e3]") + clock;
        let j = run("beat", DECK, &p).1;
        assert_eq!(row(&j)["word"], "PASS", "{limit}: {j}");
        if limit == "peak = 1" {
            let r = row(&j)["reading"].as_f64().unwrap();
            assert!((r / (0.05 + hand(62.5e3)) - 1.0).abs() < 0.01, "{r}");
        }
    }
    // a detector that the tone charges to more than 1 V, in some 10 times the run
    let slow = DECK.replace(
        "R1 x pin 1k\nC1 pin 0 10n",
        "D1 x k DM\nR1 k pin 100k\nC1 pin 0 330n\nR2 pin 0 10meg\n.model DM D(Is=1e-9)",
    );
    let p = plan("signal = \"V(pin)+V(r)\"\nmax = 1", "[62.5e3]") + clock;
    let j = run("drift", &slow, &p.replace("levels = [1]", "levels = [3]")).1;
    assert_eq!(row(&j)["word"], "INCOMPLETE", "{j}");
}

/// 80 % AM: the second run with the real modulation agrees, and a coarse list gets the multiples.
#[test]
fn the_other_runs_see_it_too() {
    let p = "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.a]\nwires = [\"x\"]\n\
             outside = [\"V1\"]\nkind = \"signal\"\ncdn = \"cdn_af2\"\n[pass.p]\n\
             signal = \"V(pin)\"\nshift = \"300m\"\nsample = { rate = \"1meg\", average = 16 }\n\
             [test.conducted-rf]\nlevels = [1, 3]\nfind = \"lowest\"\nfreq = [\"700k\", \"5.5meg\"]\n\
             [variant.c]\nC1 = \"1u\"\n";
    let d = Dir::new("rf", &deck().replace("10n", "100p"), p);
    let j = d.json().1;
    assert_eq!(at(row(&j), "frequency"), "1 MHz, our own", "{j}");
    let (t, v) = (&j["tests"][0], &j["tests"][1]);
    let notes = t["notes"].to_string();
    has(&notes, "our own: 5 of them from 1 MHz to 5 MHz");
    has(&notes, "with the modulation (run 49), at most 0.1 % apart");
    assert_eq!((&t["word"], &v["word"]), (&"FAIL".into(), &"PASS".into()));
    has(&d.emc("--tune").1, "reading error");
}

#[test]
fn what_does_not_go_is_said() {
    let v = "signal = \"V(pin)\"\nshift = 1\nsample = { rate = 1e4 }";
    for (from, to, want) in [
        (
            "shift = 1",
            "shift = \"4 lsb\"",
            "needs bits and range in sample",
        ),
        ("rate = 1e4", "average = 4", "rate is missing"),
        ("1e4", "1e4, bits = 12", "belong together"),
        ("shift", "max = 2\nshift", "with shift alone"),
    ] {
        let (code, _, err) = Dir::new("bad", &deck(), &plan(&v.replace(from, to), "[1e4]")).emc("");
        assert_eq!(code, 2);
        has(&err, want);
    }
    let p = plan(v, "[1e4]").replace(
        "[port.a]",
        "[board]\nplane = \"direct\"\n[port.a]\nkind = \"supply\"",
    );
    let pulse = p[..p.find("[test.").unwrap()].to_string() + "[test.surge]\nlevels = [500]\n";
    let j = run("pulse", &deck(), &pulse).1;
    assert_eq!(j["tests"][0]["word"], "NOT RUN", "{j}");
    has(
        &j["tests"][0]["reason"].to_string(),
        "hits a pulse is chance",
    );
}
