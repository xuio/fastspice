//! The removed fast mode (`.options fsmode=fast`) and the diagnostic variables end to
//! end: the `fsmode` decline, `fsmode=fast` as the normal engine with
//! one notice line, the removed `fs_f*` tuning knobs, and the WARNING / refusal of
//! `FASTSPICE_FASTMODE_DIAG`.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

struct Out {
    code: Option<i32>,
    stderr: String,
    log: Option<String>,
    stats: String,
    raw: Option<Vec<u8>>,
    dir: PathBuf,
}

impl Drop for Out {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

/// `fastspice -b <deck> --no-raw --stats <args>` on `text` in a fresh temp dir, with `env`.
fn run(tag: &str, text: &str, args: &[&str], env: &[(&str, &str)]) -> Out {
    run_opt(tag, text, args, env, false)
}

/// [`run`], with the `.raw` written and read back when `raw`.
fn run_opt(tag: &str, text: &str, args: &[&str], env: &[(&str, &str)], raw: bool) -> Out {
    let dir = std::env::temp_dir().join(format!("fs-e2e-fast-{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("x.net");
    std::fs::write(&deck, text).unwrap();
    let mut cmd = Command::new(fs_spec::bin_exe!("fastspice"));
    cmd.arg("-b")
        .arg(&deck)
        .args(if raw {
            &["--stats"][..]
        } else {
            &["--no-raw", "--stats"]
        })
        .args(args);
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("FASTSPICE_") {
            cmd.env_remove(k);
        }
    }
    cmd.envs(env.iter().copied());
    let out = cmd.output_timeout().expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log"))
        .ok()
        .map(|b| fs_out::log::decode_log(&b));
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
    let raw = std::fs::read(deck.with_extension("raw")).ok();
    Out {
        code: out.status.code(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        log,
        stats,
        raw,
        dir,
    }
}

/// A top-level counter of `stats.json`.
fn counter(stats: &str, key: &str) -> u64 {
    let pat = format!("\"{key}\": ");
    let k = stats
        .find(&pat)
        .unwrap_or_else(|| panic!("{key} in {stats}"));
    stats[k + pat.len()..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap()
}

/// A linear RC ladder driven by a PULSE (the grid acts on it: its matrix
/// depends only on the step), so the grid-on and grid-off trajectories differ; two `.step` points
/// check that the notice is one line per run, not per point.
fn probe_deck(opts: &str) -> String {
    format!(
        "* step grid probe\nV1 a 0 PULSE(0 1 1n 0.2n 0.2n 3n 8n)\nR1 a b {{r}}\nC1 b 0 1p\n\
         R2 b c 2\nC2 c 0 2p\nR3 c 0 50\n.tran 0 20n\n.step param r 1 2 1\n{opts}.end\n"
    )
}

/// The `.raw` without its `Date:` line (the run's clock time); the header is UTF-16LE.
fn raw_no_date(raw: &[u8]) -> Vec<u8> {
    let utf16 = |t: &str| t.bytes().flat_map(|c| [c, 0]).collect::<Vec<u8>>();
    let (date, nl) = (utf16("Date: "), utf16("\n"));
    let k = raw
        .windows(date.len())
        .position(|w| w == date)
        .expect("Date: line");
    let e = k
        + raw[k..]
            .chunks_exact(2)
            .position(|w| w == nl)
            .expect("end of the Date: line")
            * 2
        + 2;
    [&raw[..k], &raw[e..]].concat()
}

#[test]
fn fsmode_bad_value_declines() {
    let o = run(
        "decline",
        "* d\nV1 a 0 1\nR1 a 0 1k\n.tran 1m\n.options fsmode=quick\n.end\n",
        &[],
        &[],
    );
    assert_eq!(o.code, Some(3), "{}", o.stderr);
    assert!(o.stderr.contains("fs:option:fsmode"), "{}", o.stderr);
}

/// Fast mode was removed: every spelling that asked for it (`fast` in any case, `1`,
/// `--option fsmode=1`, which takes numbers only) runs the normal engine: `.raw` (but its
/// date) and `stats.json` counts equal to the run without the option, and exactly one notice line on stderr and in the `.log`.
/// `ltcompat` / `0` is silent. The step grid runs only on an explicit `fs_dtq=1`, with `fsmode=fast`
/// or without; it must change this deck (control: the comparison sees a different step sequence).
#[test]
fn fsmode_fast_runs_the_normal_engine_with_a_notice() {
    let lw = "NOTICE: fsmode=fast: fast mode was removed; the normal engine is used";
    let w = format!("fastspice: {lw}");
    let raw_of = |o: &Out| raw_no_date(o.raw.as_deref().expect(".raw"));
    let run1 = |tag: &str, opts: &str, args: &[&str]| {
        let o = run_opt(tag, &probe_deck(opts), args, &[], true);
        assert_eq!(o.code, Some(0), "{tag}: {}", o.stderr);
        o
    };
    let base = run1("base", "", &[]);
    let grid = run1("grid", ".options fs_dtq=1\n", &[]);
    assert!(
        raw_of(&grid) != raw_of(&base),
        "the grid does not change the probe deck"
    );
    for (tag, opts, args, notes, want) in [
        ("fast", ".options fsmode=fast\n", &[][..], 1, &base),
        ("upper", ".options FSMODE=Fast\n", &[][..], 1, &base),
        ("num", ".options fsmode=1\n", &[][..], 1, &base),
        ("flag", "", &["--option", "fsmode=1"][..], 1, &base),
        (
            "gate",
            ".options fsmode=fast fs_dtqmin=0\n",
            &[][..],
            1,
            &base,
        ),
        ("dtq", ".options fsmode=fast fs_dtq=1\n", &[][..], 1, &grid),
        ("compat", ".options fsmode=ltcompat\n", &[][..], 0, &base),
        ("zero", ".options fsmode=0\n", &[][..], 0, &base),
        ("none", "", &[][..], 0, &base),
    ] {
        let o = run1(tag, opts, args);
        assert_eq!(o.stderr.matches(&w).count(), notes, "{tag}: {}", o.stderr);
        assert_eq!(
            o.stderr.matches("fs_dtq").count(),
            notes,
            "{tag}: {}",
            o.stderr
        );
        let log = o.log.as_deref().unwrap();
        assert_eq!(log.matches(lw).count(), notes, "{tag}: {log}");
        assert!(raw_of(&o) == raw_of(want), "{tag}: .raw differs");
        for k in ["points", "rejected"] {
            assert_eq!(counter(&o.stats, k), counter(&want.stats, k), "{tag}: {k}");
        }
        assert!(!o.stats.contains("\"fast_"), "{tag}: {}", o.stats);
    }
}

/// The removed fast mode's tuning knobs are unknown options now: declined by name, as any other
/// `fs_*` option the engine does not know, never silently ignored.
#[test]
fn removed_knobs_decline() {
    for k in ["fs_ftrtol", "fs_fastsmooth"] {
        let o = run("knob", &probe_deck(&format!(".options {k}=1\n")), &[], &[]);
        assert_eq!(o.code, Some(3), "{k}: {}", o.stderr);
        assert!(o.stderr.contains(&format!("lt:option:{k}")), "{}", o.stderr);
    }
}

/// `FASTSPICE_FASTMODE_DIAG`: a bad value is refused before the run (exit 2, no outputs); a set
/// value warns on stderr and in the log; empty is unset.
#[test]
fn diag_variable_warns_and_refuses() {
    let deck = "* d\nV1 a 0 PULSE(0 1 0 1u 1u 5u 10u)\nR1 a b 1k\nC1 b 0 1n\n.tran 20u\n.end\n";
    for bad in ["abc", "1.5", "256", "-1"] {
        let o = run("envbad", deck, &[], &[("FASTSPICE_FASTMODE_DIAG", bad)]);
        assert_eq!(o.code, Some(2), "{bad}: {}", o.stderr);
        assert!(o.stderr.contains("FASTSPICE_FASTMODE_DIAG"), "{}", o.stderr);
        assert!(o.log.is_none(), "{bad}: no run");
    }
    let o = run("envset", deck, &[], &[("FASTSPICE_FASTMODE_DIAG", "1")]);
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    let w = "WARNING: FASTSPICE_FASTMODE_DIAG=1 is set";
    assert!(o.stderr.contains(w), "{}", o.stderr);
    assert!(o.log.as_deref().unwrap().contains(w));
    for quiet in [
        vec![],
        vec![
            ("FASTSPICE_FASTMODE_DIAG", ""),
            ("FASTSPICE_FS2_ABLATION", "0"),
        ],
    ] {
        let o = run("envnone", deck, &[], &quiet);
        assert_eq!(o.code, Some(0), "{}", o.stderr);
        assert!(!o.stderr.contains("WARNING: FASTSPICE_"), "{}", o.stderr);
        assert!(!o.log.as_deref().unwrap().contains("FASTSPICE_"));
    }
    let o = run("envabl", deck, &[], &[("FASTSPICE_FS2_ABLATION", "1")]);
    assert!(
        o.stderr
            .contains("WARNING: FASTSPICE_FS2_ABLATION=1 is set"),
        "{}",
        o.stderr
    );
}

/// Diagnostic bit 8 (the `xtask fsref` reference path `FASTSPICE_FASTMODE_DIAG=9`): the
/// T-line wave LTE is on, so a T-line deck takes another trajectory than under bit 1 alone; a
/// deck without T-lines is unchanged by it.
#[test]
fn diag_bit8_tline_wave_lte() {
    let root = fs_spec::manifest_dir!().join("../../tests/decks/devprobe");
    let Ok(text) = std::fs::read_to_string(root.join("tl_match.net")) else {
        return;
    };
    let pts = |tag: &str, text: &str, bits: &str| {
        let o = run(tag, text, &[], &[("FASTSPICE_FASTMODE_DIAG", bits)]);
        assert_eq!(o.code, Some(0), "{}", o.stderr);
        counter(&o.stats, "points")
    };
    assert_ne!(pts("b8tl1", &text, "1"), pts("b8tl9", &text, "9"));
    let rc = "* d\nV1 a 0 PULSE(0 1 0 1u 1u 5u 10u)\nR1 a b 1k\nC1 b 0 1n\n.tran 20u\n.end\n";
    assert_eq!(pts("b8rc1", rc, "1"), pts("b8rc9", rc, "9"));
}
