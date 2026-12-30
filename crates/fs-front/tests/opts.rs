//! Front-end option and analysis-card items `.options noopiter` is a flag
//! whatever its value (LTspice 17.2.4 probes `tests/decks/front/opts/noopiter_*`, logs in
//! `tests/fixtures/ltspice/front/opts/`), `.options plotwinsize != 0` is noted (no waveform compression), an
//! incomplete `.dc` sweep group is declined (never dropped silently).

use std::path::{Path, PathBuf};

use fs_front::{Deck, FrontOptions, Severity, load};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn diag(d: &Deck, sev: Severity, key: &str) -> bool {
    d.diagnostics
        .iter()
        .any(|x| x.severity == sev && x.key == key)
}

/// Load `text` as a deck from a scratch file.
fn load_text(name: &str, text: &str) -> Deck {
    let dir = std::env::temp_dir().join(format!("fs-front-opts-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("{name}.net"));
    std::fs::write(&p, text).unwrap();
    let d = load(&p, &FrontOptions::default()).expect("load");
    std::fs::remove_file(&p).ok();
    d
}

fn lt_log(p: &Path) -> String {
    let b = std::fs::read(p).unwrap_or_else(|_| panic!("{}", p.display()));
    let u: Vec<u16> = b
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&u)
}

/// LTspice turns noopiter on for `noopiter`, `noopiter=0` and `noopiter=2` alike (its log:
/// `noOpIter = 1`, "Direct Newton iteration for .op point skipped."); so do we.
#[test]
fn noopiter_is_a_flag_whatever_its_value() {
    let mut n = 0;
    for v in ["none", "flag", "eq0", "eq2"] {
        let deck = root().join(format!("tests/decks/front/opts/noopiter_{v}.net"));
        if !fs_spec::test_input(&deck) {
            return;
        }
        let log = lt_log(&root().join(format!(
            "tests/fixtures/ltspice/front/opts/noopiter_{v}.log"
        )));
        let lt_on = log.contains("noOpIter = 1");
        assert_eq!(
            lt_on,
            log.contains("Direct Newton iteration for .op point skipped")
        );
        assert_eq!(lt_on, v != "none", "{v}: LTspice log");
        let d = load(&deck, &FrontOptions::default()).expect("load");
        assert_eq!(d.circuits[0].options.noopiter, lt_on, "{v}");
        n += 1;
    }
    assert_eq!(n, 4);
}

/// plotwinsize: no waveform compression (LTspice's plotwinsize=0); another value is noted (its
/// value still selects nested `.dc`'s point drop).
#[test]
fn plotwinsize_nonzero_is_noted() {
    let body = "* pws\nV1 a 0 1\nR1 a 0 1k\n.tran 1m\n";
    let d0 = load_text("pws0", &format!("{body}.options plotwinsize=0\n.end\n"));
    let d1 = load_text("pws300", &format!("{body}.options plotwinsize=300\n.end\n"));
    let key = "lt:option:plotwinsize-no-compression";
    assert!(!diag(&d0, Severity::Note, key));
    assert!(diag(&d1, Severity::Note, key));
    assert!(
        !d1.diagnostics
            .iter()
            .any(|x| x.severity >= Severity::Unsupported),
        "a note, not a decline"
    );
}

/// `.dc` with an incomplete trailing sweep group declines instead of running the complete
/// groups alone.
#[test]
fn dc_incomplete_sweep_declines() {
    let body = "* dc\nV1 a 0 1\nV2 b 0 1\nR1 a b 1k\n";
    let key = "lt:dc:incomplete-sweep";
    for (name, card) in [
        ("dc_ok", ".dc V1 0 1 0.5"),
        ("dc_ok2", ".dc V1 0 1 0.5 V2 0 2 1"),
        ("dc_short", ".dc V1 0 1 0.5 V2 0 2"),
        ("dc_word", ".dc V1 0 1 0.5 lin"),
        ("dc_one", ".dc V1 0 1"),
    ] {
        let d = load_text(name, &format!("{body}{card}\n.end\n"));
        let declined = diag(&d, Severity::Unsupported, key);
        assert_eq!(
            declined,
            !name.starts_with("dc_ok"),
            "{name}: {:?}",
            d.diagnostics
        );
    }
}

/// stage 2: a single or inner `.dc temp` level becomes one circuit per
/// temperature, the temperature varying fastest and last in the step values, each keeping the
/// `.dc temp` analysis (the job layer joins them into one sweep); two `temp` levels and a
/// `.dc temp` next to `.step temp` decline.
#[test]
fn dc_temp_inner_level_points() {
    let body = "* dc temp\nV1 a 0 1\nR1 a b 1k tc=0.01\nD1 b 0 DX\n.model DX D(Is=1e-14)\n";
    let d = load_text(
        "dct_first",
        &format!("{body}.dc temp 0 50 25 V1 0 1 0.5\n.end\n"),
    );
    assert!(!d.has_errors(), "{}", d.render_diagnostics());
    assert_eq!(d.circuits.len(), 9);
    let want = [0.0, 25.0, 50.0];
    for (k, c) in d.circuits.iter().enumerate() {
        assert_eq!(c.temp, want[k % 3], "point {k}");
        assert_eq!(
            c.step.values.last(),
            Some(&("temp".to_string(), c.temp)),
            "point {k}"
        );
        assert!(
            matches!(c.analyses.first(), Some(fs_ir::Analysis::Dc { sweeps })
                if sweeps.len() == 1 && sweeps[0].source == "temp"),
            "point {k}"
        );
    }
    let d = load_text("dct_single", &format!("{body}.dc temp 50 -50 25\n.end\n"));
    assert!(!d.has_errors(), "{}", d.render_diagnostics());
    let temps: Vec<f64> = d.circuits.iter().map(|c| c.temp).collect();
    assert_eq!(temps, [50.0, 25.0, 0.0, -25.0, -50.0]);
    for (name, card, key) in [
        (
            "dct_twice",
            ".dc temp 0 50 25 temp 0 1 1",
            "lt:dc:temp-twice",
        ),
        (
            "dct_step",
            ".dc temp 0 50 25\n.step temp 0 10 10",
            "lt:dc:temp-step",
        ),
    ] {
        let d = load_text(name, &format!("{body}{card}\n.end\n"));
        assert!(diag(&d, Severity::Unsupported, key), "{name}");
    }
}

/// A coil on a magnetic core with hysteresis is refused by name, never run as a plain
/// coil; `Flux=` stays as it is.
#[test]
fn coil_on_a_magnetic_core_is_refused_by_name() {
    let core = "Hc=16 Bs=.44 Br=.1 A=25u Lm=20m N=1000";
    for (k, l1) in [
        core.to_string(),
        format!("1m {core}"),
        "Lm=20m Hc=16".to_string(),
    ]
    .iter()
    .enumerate()
    {
        let text = format!("t\nV1 a 0 SINE(0 1 50)\nR1 a b 1\nL1 b 0 {l1}\n.tran 20m\n.end\n");
        let d = load_text(&format!("core{k}"), &text);
        let said = d
            .diagnostics
            .iter()
            .find(|x| x.severity == Severity::Unsupported && x.key == "lt:elem:L:core")
            .expect("refused");
        for part in [
            "l1: this source build",
            "released fastspice programs",
            "Flux=",
        ] {
            assert!(said.message.contains(part), "{part}: {}", said.message);
        }
    }
    let d = load_text(
        "coreflux",
        "t\nI1 0 b 1\nL1 b 0 Flux=1m*tanh(x)\n.op\n.end\n",
    );
    assert!(!diag(&d, Severity::Unsupported, "lt:elem:L:core"));
}
