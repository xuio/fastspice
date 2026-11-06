//! `.options measdgt`: `.meas` log lines printed with LTspice 17.2.4's digit count,
//! checked against the LTspice log of tests/decks/meas/measdgt_dg12.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Runs a tests/decks/meas deck and returns its `.log` text.
fn run_log(name: &str) -> String {
    let src = root().join(format!("tests/decks/meas/{name}.net"));
    let dir = std::env::temp_dir().join(format!("fs-e2e-measdgt-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
    std::fs::remove_dir_all(&dir).ok();
    log
}

fn line<'a>(log: &'a str, name: &str) -> &'a str {
    log.lines()
        .find(|l| l.starts_with(&format!("{name}:")))
        .unwrap_or_else(|| panic!("no line {name}: in\n{log}"))
}

#[test]
fn measdgt12_lines_match_ltspice() {
    let p = root().join("tests/fixtures/ltspice/meas/measdgt_dg12.log");
    let lt = fs_out::log::decode_log(&std::fs::read(p).expect("LT fixture"));
    let ours = run_log("measdgt_dg12");
    // parameter values: the text LTspice prints, byte for byte (12 significant digits, also
    // through `{k}` with a deck `.param k`)
    for m in ["m01", "m07", "m08", "m09"] {
        assert_eq!(line(&ours, m), line(&lt, m), "{m}");
    }
    // a waveform value: the abscissa text byte for byte, the value to the solver's accuracy
    let (lv, la) = line(&lt, "m10")
        .rsplit_once('=')
        .unwrap()
        .1
        .split_once(" at ")
        .unwrap();
    let (ov, oa) = line(&ours, "m10")
        .rsplit_once('=')
        .unwrap()
        .1
        .split_once(" at ")
        .unwrap();
    assert_eq!(oa, la, "m10 abscissa");
    // more than the default 6 significant digits, at most 12 (%g drops trailing zeros)
    let sig = ov.chars().filter(|c| c.is_ascii_digit()).count();
    assert!((7..=12).contains(&sig), "m10 digit count: {ov} vs {lv}");
    let (o, l): (f64, f64) = (ov.parse().unwrap(), lv.parse().unwrap());
    assert!((o - l).abs() <= 1e-6 * l.abs(), "m10 {o} vs {l}");
}

/// AVG/RMS/INTEG of a constant are exact (AVG = RMS = c, INTEG = c * width) on an
/// uneven time grid; before, the Simpson sum carried ~75 ulp (100 + 1.07e-12 crossed a
/// `<= 100` gate). The differences are scaled by 1e15 so the 6-digit log shows any ulp.
#[test]
fn meas_avg_rms_integ_of_a_constant_are_exact() {
    let text = "* measdgt\nV1 a 0 100\nR1 a 0 1k\nV2 b 0 SIN(0 1 1.37k)\nR2 b 0 1k\n\
                .tran 0 3m 0 7u\n.meas tran p AVG v(a)\n.meas tran q RMS v(a)\n\
                .meas tran r INTEG v(a)\n.meas tran p2 AVG v(a) FROM 0.3m TO 2.9m\n\
                .meas tran dp PARAM (p-100)*1e15\n.meas tran dq PARAM (q-100)*1e15\n\
                .meas tran dr PARAM (r-100*3m)*1e15\n.meas tran dp2 PARAM (p2-100)*1e15\n.end\n";
    let r = common::try_run_text("f1141", text, &[]).unwrap();
    let m = common::meas_lines(r.log.lines());
    for name in ["dp", "dq", "dr", "dp2"] {
        let v = m.iter().find(|(n, _)| n == name).map(|x| x.1);
        assert_eq!(v, Some(0.0), "{name}: {m:?}\n{}", r.log);
    }
}
