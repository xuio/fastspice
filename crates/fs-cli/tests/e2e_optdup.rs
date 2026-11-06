//! A deck that sets an LTspice option twice keeps the FIRST value, as
//! LTspice 17.2.4 does, across `.options` cards, inside one card, across an `.include` file and
//! after `.tran`. Decks `tests/decks/front/opts/dup/`, LTspice logs
//! `tests/fixtures/ltspice/front/opts/dup/`. `<key>_1` / `<key>_2` set one value,
//! `<key>_12` sets value 1 then value 2, `<key>_21` the reverse.
mod common;

use fs_spec::OutputTimeout as _;
use std::process::Command;

use common::root;

const DIR: &str = "tests/decks/front/opts/dup";
const KEYS: [&str; 5] = ["tnom", "method", "maxstep", "reltol", "abstol"];

struct Out {
    raw: Vec<u8>,
    log: String,
}

/// fastspice on a copy of the deck directory; the raw's `Date:` line and the title (which
/// names the deck) are masked so that two decks compare by their data.
fn run(name: &str) -> Option<Out> {
    let src = root().join(DIR);
    if !fs_spec::test_input(&src.join(format!("{name}.net"))) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-optdup-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    for f in [format!("{name}.net"), "inc_rel.inc".to_string()] {
        std::fs::copy(src.join(&f), dir.join(&f)).unwrap();
    }
    let deck = dir.join(format!("{name}.net"));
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
    let raw = std::fs::read(deck.with_extension("raw")).expect("raw");
    let log = fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
    std::fs::remove_dir_all(&dir).ok();
    Some(Out {
        raw: data_part(&raw),
        log,
    })
}

/// The raw file after its header (the values only).
fn data_part(b: &[u8]) -> Vec<u8> {
    let key: Vec<u8> = "Binary:\n"
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let i = b
        .windows(key.len())
        .position(|w| w == key.as_slice())
        .expect("binary raw");
    b[i + key.len()..].to_vec()
}

fn lt_log(name: &str) -> String {
    let p = root().join(format!("tests/fixtures/ltspice/front/opts/dup/{name}.log"));
    let b = std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display()));
    let u: Vec<u16> = b
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&u)
}

/// `vmax` of a log (LTspice: `vmax: MAX(v(out))=0.35361 FROM ...`).
fn vmax(log: &str) -> f64 {
    let l = log
        .lines()
        .find(|l| l.trim_start().starts_with("vmax"))
        .unwrap_or_else(|| panic!("no vmax in\n{log}"));
    let v = l.split('=').nth(1).expect("vmax=");
    v.split_whitespace()
        .next()
        .unwrap()
        .parse()
        .expect("vmax value")
}

/// The option echo lines LTspice writes (`method = Gear`, `reltol = 0.005`, ...).
fn echo(log: &str) -> Vec<String> {
    log.lines()
        .map(str::trim)
        .filter(|l| {
            ["method =", "reltol =", "abstol =", "tnom ="]
                .iter()
                .any(|k| l.starts_with(k))
        })
        .map(str::to_string)
        .collect()
}

/// In LTspice, the deck with both settings equals the one with the first setting alone; in
/// fastspice too (bit-identical values), and fastspice's echo lines and `vmax` follow LTspice.
#[test]
fn first_setting_wins_like_ltspice() {
    for k in KEYS {
        let Some(one) = run(&format!("{k}_1")) else {
            return;
        };
        let two = run(&format!("{k}_2")).unwrap();
        assert!(one.raw != two.raw, "{k}: the two values give the same run");
        for (dup, first, other) in [("12", &one, &two), ("21", &two, &one)] {
            let name = format!("{k}_{dup}");
            let first_name = format!("{k}_{}", &dup[..1]);
            let lt = lt_log(&name);
            // the reference: LTspice kept the first setting
            assert_eq!(
                echo(&lt),
                echo(&lt_log(&first_name)),
                "{name}: LTspice echo"
            );
            assert_eq!(
                vmax(&lt),
                vmax(&lt_log(&first_name)),
                "{name}: LTspice vmax"
            );
            let fs = run(&name).unwrap();
            assert!(fs.raw == first.raw, "{name}: not the run of {first_name}");
            assert!(fs.raw != other.raw, "{name}");
            for e in echo(&lt) {
                assert!(
                    echo(&fs.log).contains(&e),
                    "{name}: LTspice echoes `{e}`, fastspice:\n{}",
                    fs.log
                );
            }
        }
    }
}

/// Inside one card, across an `.include` and after `.tran`: `vmax` is nearer LTspice's than
/// the value the last setting would give, and the echo lines match.
#[test]
fn first_setting_wins_in_one_card_include_and_after_tran() {
    // deck, a deck whose run the LAST setting would give
    for (name, last) in [
        ("line_43", None),
        ("line_mix", Some("method_2")),
        ("inc_first", Some("inc_last")),
        ("inc_last", Some("inc_first")),
        ("after_tran", Some("reltol_2")),
    ] {
        let Some(fs) = run(name) else {
            return;
        };
        let lt = lt_log(name);
        for e in echo(&lt) {
            assert!(
                echo(&fs.log).contains(&e),
                "{name}: LTspice echoes `{e}`, fastspice:\n{}",
                fs.log
            );
        }
        if let Some(last) = last {
            let alt = run(last).unwrap();
            assert!(fs.raw != alt.raw, "{name}: the run of {last}");
            let (f, l) = (vmax(&fs.log), vmax(&lt));
            let a = vmax(&lt_log(last));
            if a != l {
                assert!(
                    (f - l).abs() < (f - a).abs(),
                    "{name}: vmax {f} nearer the last setting's {a} than LTspice's {l}"
                );
            }
        }
    }
}
