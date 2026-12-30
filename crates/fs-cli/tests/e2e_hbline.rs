//! The log line that names the rows of a `.hb` result (docs/USER-GUIDE.md 4.8, "The lines by
//! name"): stable text that the Python package and the playground read.

mod common;
use fs_spec::OutputTimeout as _;
use std::process::Command;

/// The log lines of a run that begin with `head`, and the frequencies of the first plot.
fn run(name: &str, text: &str, head: &str) -> (Vec<String>, Vec<f64>) {
    let dir = std::env::temp_dir().join(format!("fs-e2e-hbline-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("t.net");
    std::fs::write(&deck, text).unwrap();
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let log = fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
    let raw = std::fs::read(deck.with_extension("raw")).unwrap();
    let raw = fs_out::raw::read_raw(&raw).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let lines = (log.lines().filter(|l| l.starts_with(head)))
        .map(String::from)
        .collect();
    (lines, raw.plots[0].x().to_vec())
}

const TWO: &str = "* two tones\nV1 a 0 SINE(0 0.3 {F1})\nV2 b a SINE(0 0.2 {F2})\n\
     B1 0 out I=1e-3*(V(b)+0.5*V(b)**2)\nR1 out 0 1k\nR2 b 0 1k\n{CARDS}\n.end\n";

fn two(f1: &str, f2: &str, cards: &str) -> String {
    TWO.replace("{F1}", f1)
        .replace("{F2}", f2)
        .replace("{CARDS}", cards)
}

#[test]
fn every_row_has_its_index() {
    let (l, x) = run(
        "two",
        &two("10Meg", "11Meg", ".hb 10Meg 11Meg order=2,1 maxorder=2"),
        ".hb: ",
    );
    assert_eq!(
        l,
        [".hb: tones 10000000 11000000 Hz, order 2 1, maxorder 2, \
          lines 0:0 -1:1 1:0 0:1 2:0 1:1"]
    );
    assert_eq!(x, [0.0, 1e6, 10e6, 11e6, 20e6, 21e6]);
}

/// Where two products meet the line has one row and one name: that of the engine.
#[test]
fn products_that_meet_have_one_name() {
    let (l, x) = run(
        "meet",
        &two("10Meg", "20Meg", ".hb 10Meg 20Meg order=2,2 maxorder=2"),
        ".hb: ",
    );
    let names: Vec<&str> = l[0].split(", lines ").nth(1).unwrap().split(' ').collect();
    assert_eq!(names.len(), x.len(), "{l:?}");
    for (n, f) in names.iter().zip(&x) {
        let k: Vec<f64> = n.split(':').map(|v| v.parse().unwrap()).collect();
        assert_eq!(k[0] * 10e6 + k[1] * 20e6, *f, "{l:?}");
    }
}

/// The tones read back to the same bits.
#[test]
fn tones_keep_their_bits() {
    let f: f64 = 1e8 / 3.0;
    let (l, x) = run(
        "bits",
        "* t\n.param f={1e8/3}\nV1 a 0 SINE(0 1 {f})\nR1 a 0 1k\n.hb {f} order=3\n.end\n",
        ".hb: ",
    );
    let tone = l[0].split(' ').nth(2).unwrap();
    assert_eq!(tone.parse::<f64>().unwrap().to_bits(), f.to_bits(), "{l:?}");
    assert_eq!(x[1].to_bits(), f.to_bits());
    assert!(
        l[0].ends_with(", order 3, maxorder 3, lines 0 1 2 3"),
        "{l:?}"
    );
}

#[test]
fn one_line_per_step_point_also_for_the_small_signal() {
    let step = ".step param x list 1 2 3\n";
    let (l, _) = run(
        "step",
        &two("10Meg", "11Meg", &format!("{step}.hb 10Meg 11Meg order=2")),
        ".hb: tones",
    );
    assert_eq!(l.len(), 3);
    let ac = "* t\nV1 a 0 SINE(0 1 10Meg) AC 1\nR1 a b 1k\nR2 b 0 1k\n.hb 10Meg order=3\n";
    let (l, _) = run("ac", &format!("{ac}.ac lin 3 1Meg 3Meg hb\n.end\n"), ".");
    assert_eq!(l, [".ac hb: tones 10000000 Hz, order 3, maxorder 3"]);
    let (l, _) = run(
        "noise",
        &format!("{ac}.noise V(b) V1 lin 3 1Meg 3Meg hb -1\n.end\n"),
        ".noise hb: tones",
    );
    assert_eq!(
        l,
        [".noise hb: tones 10000000 Hz, order 3, maxorder 3, input at sideband -1"]
    );
}
