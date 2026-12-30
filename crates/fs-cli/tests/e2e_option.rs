//! `--option KEY=NUM` and the `.options KEY=NUM` card share one setter
//! (`fs_front::options::set_option`): the same option either way gives a bit-identical raw and
//! log; an unknown key still declines loudly (exit 3, `lt:option:<key>`).
mod common;

use fs_spec::OutputTimeout as _;
use std::process::Command;

use common::root;

struct Out {
    code: i32,
    stderr: String,
    raw: Vec<u8>,
    log: String,
}

fn run(tag: &str, text: &str, args: &[&str]) -> Out {
    let dir = std::env::temp_dir().join(format!("fs-e2e-option-{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("d.net");
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    let raw = mask_date(std::fs::read(deck.with_extension("raw")).unwrap_or_default());
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default()
        .lines()
        // wall-clock lines differ run to run
        .filter(|l| !l.contains("time") && !l.contains("Time"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::remove_dir_all(&dir).ok();
    Out {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        raw,
        log,
    }
}

/// The raw file with its header's `Date:` line (UTF-16LE) masked, as scripts/out_bitcmp.py.
fn mask_date(b: Vec<u8>) -> Vec<u8> {
    let enc = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect() };
    let (key, nl) = (enc("Date: "), enc("\n"));
    let at = {
        let find = |from: usize, pat: &[u8]| {
            (from..b.len().saturating_sub(pat.len() - 1))
                .find(|&k| (k - from) % 2 == 0 && b[k..].starts_with(pat))
        };
        find(0, &key).and_then(|i| find(i, &nl).map(|j| (i, j)))
    };
    match at {
        Some((i, j)) => [&b[..i], &key[..], b"<date>", &b[j..]].concat(),
        None => b,
    }
}

/// `text` with `.options <kv>` as its first card after the title line: the deck's first setting
/// of an LTspice key wins, and `--option` overrides the deck's own setting.
fn with_card(text: &str, kv: &str) -> String {
    let title = text.find('\n').expect("title line") + 1;
    format!("{}.options {kv}\n{}", &text[..title], &text[title..])
}

#[test]
fn option_flag_equals_options_card() {
    let Ok(text) = std::fs::read_to_string(root().join("tests/decks/devprobe/d_tran.net")) else {
        return;
    };
    let base = run("base", &text, &[]);
    assert_eq!(base.code, 0, "{}", base.stderr);
    for (i, kv) in [
        "reltol=1e-4",
        "abstol=1e-10",
        "vntol=1e-5",
        "gmin=1e-10",
        "trtol=3",
        "itl4=20",
        "maxstep=5e-6",
    ]
    .iter()
    .enumerate()
    {
        let flag = run(&format!("flag{i}"), &text, &["--option", kv]);
        let card = run(&format!("card{i}"), &with_card(&text, kv), &[]);
        assert_eq!(flag.code, 0, "--option {kv}: {}", flag.stderr);
        assert_eq!(card.code, 0, ".options {kv}: {}", card.stderr);
        assert!(
            flag.raw == card.raw,
            "{kv}: raw differs between --option and .options"
        );
        assert_eq!(flag.log, card.log, "{kv}: log differs");
        if *kv == "reltol=1e-4" {
            // the option took effect (the deck's own reltol is 1e-6)
            assert!(flag.raw != base.raw, "{kv}: no effect on the run");
        }
    }
}

#[test]
fn unknown_option_still_declines() {
    let Ok(text) = std::fs::read_to_string(root().join("tests/decks/devprobe/d_tran.net")) else {
        return;
    };
    let r = run("unknown", &text, &["--option", "nosuchopt=1"]);
    assert_eq!(r.code, 3, "expected a decline:\n{}", r.stderr);
    assert!(r.stderr.contains("lt:option:nosuchopt"), "{}", r.stderr);
    let r = run("method", &text, &["--option", "method=1"]);
    assert_eq!(r.code, 2, "expected a usage error:\n{}", r.stderr);
}

/// `.options baudrate=` belongs to LTspice's waveform window: a notice, the same result.
#[test]
fn baudrate_is_ignored_with_a_notice() {
    let deck = |o: &str| {
        format!("t\nV1 a 0 PULSE(0 1 0 1n 1n 4n 10n)\nR1 a b 50\nC1 b 0 10p\n{o}.tran 20n\n.end\n")
    };
    let with = run("baud", &deck(".options baudrate=1e9\n"), &[]);
    let without = run("nobaud", &deck(""), &[]);
    assert_eq!((with.code, without.code), (0, 0), "{}", with.stderr);
    assert!(with.raw == without.raw);
    assert!(
        with.stderr.contains("baudrate is ignored"),
        "{}",
        with.stderr
    );
}
