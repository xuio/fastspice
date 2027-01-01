//! End-to-end harness: run a probe deck through the real `fastspice -b` binary and compare its
//! raw file with the LTspice fixture written by `tests/decks/devprobe/run_probes.py`.
//! When the workspace is packaged without `tests/` (nix build), every helper returns `None` and
//! the tests skip.
#![allow(dead_code)]

use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};

pub fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// LTspice fixture `tests/fixtures/ltspice/devprobe/<name>.json` of a real (non-AC) plot:
/// (column names, rows). An AC fixture (complex rows) panics with a pointer to
/// [`fixture_complex`]: dropping the imaginary parts silently would be wrong.
pub fn fixture(name: &str) -> Option<(Vec<String>, Vec<Vec<f64>>)> {
    let (names, rows) = fixture_complex(name)?;
    let rows = rows
        .into_iter()
        .map(|r| {
            r.into_iter()
                .map(|(re, im)| {
                    assert!(
                        im == 0.0,
                        "{name}: complex (AC) fixture; read it with fixture_complex"
                    );
                    re
                })
                .collect()
        })
        .collect();
    Some((names, rows))
}

/// Takes the row at 0 Hz out of a file written by `--snp`: the tests about files WITHOUT that row need one.
pub fn drop_zero_hz(file: &std::path::Path) {
    let text = std::fs::read_to_string(file).unwrap();
    let mut left = 0;
    let (mut kept, mut dropped, mut zero) = (Vec::new(), 0, false);
    for l in text.lines() {
        let data = l.trim_start().starts_with(|c: char| c.is_ascii_digit());
        let n = l.split_whitespace().count();
        // a line with an odd number of values starts a frequency, the others continue it
        if n % 2 == 1 {
            zero = data && l.split_whitespace().next().unwrap().parse() == Ok(0.0);
            dropped += usize::from(zero);
            left += usize::from(data && !zero);
        }
        if !zero {
            kept.push(l.to_string());
        }
    }
    assert_eq!(dropped, 1, "{}", file.display());
    for l in &mut kept {
        if l.starts_with("[Number of Frequencies]") {
            *l = format!("[Number of Frequencies] {left}");
        }
    }
    std::fs::write(file, kept.join("\n") + "\n").unwrap();
}

/// Fixture rows: per point, the (re, im) of every column.
pub type ComplexRows = Vec<Vec<(f64, f64)>>;

/// LTspice fixture `tests/fixtures/ltspice/devprobe/<name>.json` of any plot: (column names,
/// rows of (re, im) per column). `run_probes.py` writes AC rows as `[re, im]` pairs and real
/// rows as plain numbers (read as im = 0).
pub fn fixture_complex(name: &str) -> Option<(Vec<String>, ComplexRows)> {
    let p = root().join(format!("tests/fixtures/ltspice/devprobe/{name}.json"));
    fs_spec::parse_test_input(&p, |s| {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        let names = v["names"]
            .as_array()?
            .iter()
            .map(|n| n.as_str().unwrap().to_string())
            .collect();
        let rows = v["rows"]
            .as_array()?
            .iter()
            .map(|r| r.as_array().unwrap().iter().map(cell).collect())
            .collect();
        Some((names, rows))
    })
}

/// One fixture cell: a number (im = 0) or an AC `[re, im]` pair.
fn cell(x: &serde_json::Value) -> (f64, f64) {
    match x.as_array() {
        Some(z) => {
            assert!(z.len() == 2, "fixture cell {x} is not a [re, im] pair");
            (z[0].as_f64().unwrap(), z[1].as_f64().unwrap())
        }
        None => (x.as_f64().unwrap(), 0.0),
    }
}

/// The `.meas` results `name: expr=value ...` of a log, as (name, value).
pub fn meas_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<(String, f64)> {
    lines
        .into_iter()
        .filter_map(|l| {
            let (name, rest) = l.split_once(": ")?;
            let v = rest.split_once('=')?.1.split_whitespace().next()?;
            Some((name.trim().to_lowercase(), v.parse().ok()?))
        })
        .collect()
}

/// The LTspice log lines of `tests/fixtures/ltspice/devprobe/<name>.json`.
pub fn fixture_log(name: &str) -> Option<Vec<String>> {
    let p = root().join(format!("tests/fixtures/ltspice/devprobe/{name}.json"));
    fs_spec::parse_test_input(&p, |s| {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        v["log"]
            .as_array()?
            .iter()
            .map(|l| l.as_str().map(str::to_string))
            .collect()
    })
}

pub struct Run {
    /// One plot per `.step` point.
    pub plots: Vec<Plot>,
    pub log: String,
    pub stderr: String,
    /// `<deck>.stats.json` (empty when the run wrote none).
    #[allow(dead_code)]
    pub stats: String,
}

/// Run `fastspice -b <deck> <args>` on a copy of `tests/decks/devprobe/<name>.net` in a fresh
/// temp directory. Panics if the run fails or the deck is missing from a present `tests/` tree
/// (no vacuous pass); `None` only when the workspace has no `tests/` tree.
pub fn run_deck(name: &str, args: &[&str]) -> Option<Run> {
    run_deck_with(name, args, |t| t)
}

/// [`run_deck`] on the deck text after `edit` (e.g. a rewrite the engine needs that keeps
/// LTspice's meaning).
#[allow(dead_code)]
pub fn run_deck_with(
    name: &str,
    args: &[&str],
    edit: impl FnOnce(String) -> String,
) -> Option<Run> {
    try_run_deck_with(name, args, edit).map(|r| r.unwrap_or_else(|e| panic!("{e}")))
}

/// [`run_deck_with`], but a failed run is `Err(stderr)` instead of a panic.
/// `<pid>-<seq>`, unique per call: the tag of every e2e temp dir. Two tests of one binary may
/// run the same deck concurrently (e2e_tline runs tl_tdlong in two tests), and a name+pid dir
/// is removed under the other's feet.
/// `s` with the work directory `dir` replaced by `<dir>` (`<dir>/` for it plus the platform's
/// separator), in both spellings fastspice prints: the one it was given (file headers) and the
/// canonical one (source locations: `fs_front::library::canonical`). They differ where the temp
/// dir is a symlink (macOS `/var` -> `/private/var`) and in letter case on a case-insensitive
/// filesystem (Windows as SYSTEM: `temp_dir` is `C:\WINDOWS\SystemTemp`, canonical
/// `C:\Windows\SystemTemp`). The canonical form goes first: it may contain the given one.
#[allow(dead_code)]
pub fn norm_dir(s: &str, dir: &std::path::Path) -> String {
    let canon = fs_front::library::canonical(dir);
    let mut out = s.to_string();
    for d in [canon.as_path(), dir] {
        let d = d.to_string_lossy();
        out = out
            .replace(&format!("{d}{}", std::path::MAIN_SEPARATOR), "<dir>/")
            .replace(&*d, "<dir>");
    }
    out
}

#[allow(dead_code)]
pub fn tmp_tag() -> String {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{}-{seq}", std::process::id())
}

#[allow(dead_code)]
pub fn try_run_deck_with(
    name: &str,
    args: &[&str],
    edit: impl FnOnce(String) -> String,
) -> Option<Result<Run, String>> {
    let src = root().join(format!("tests/decks/devprobe/{name}.net"));
    let text = edit(fs_spec::read_test_input(&src)?);
    Some(try_run_text(name, &text, args))
}

/// `fastspice -b <name>.net <args>` on the deck text `text` in a fresh temp directory; a
/// failed run is `Err(stderr)`.
#[allow(dead_code)]
pub fn try_run_text(name: &str, text: &str, args: &[&str]) -> Result<Run, String> {
    let dir = std::env::temp_dir().join(format!("fs-e2e-{name}-{}", tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        std::fs::remove_dir_all(&dir).ok();
        return Err(format!(
            "fastspice -b {name} failed ({:?}):\n{stderr}",
            out.status
        ));
    }
    let raw = std::fs::read(deck.with_extension("raw")).expect("raw written");
    let log = fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
    let rf = fs_out::raw::read_raw(&raw).expect("raw readable");
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    Ok(Run {
        plots: rf.plots,
        log,
        stderr,
        stats,
    })
}

pub fn real<'a>(p: &'a Plot, col: &str) -> &'a [f64] {
    match p.column(col) {
        Some(Column::Real(v)) => v,
        Some(Column::Complex(_)) => panic!("column {col} is complex (AC): use complex()"),
        None => panic!("no column {col}; have {:?}", p.names),
    }
}

/// Column `col` of `p` as (re, im) pairs: AC columns as they are, real columns with im = 0.
pub fn complex(p: &Plot, col: &str) -> Vec<(f64, f64)> {
    match p.column(col) {
        Some(Column::Real(v)) => v.iter().map(|&x| (x, 0.0)).collect(),
        Some(Column::Complex(v)) => v.iter().map(|z| (z.re, z.im)).collect(),
        None => panic!("no column {col}; have {:?}", p.names),
    }
}

/// Linear interpolation of (xs, ys) at x (xs ascending; clamped at the ends).
pub fn interp(xs: &[f64], ys: &[f64], x: f64) -> f64 {
    let k = xs.partition_point(|&t| t < x);
    if k == 0 {
        return ys[0];
    }
    if k >= xs.len() {
        return ys[xs.len() - 1];
    }
    let (x0, x1) = (xs[k - 1], xs[k]);
    if x1 == x0 {
        return ys[k];
    }
    ys[k - 1] + (ys[k] - ys[k - 1]) * (x - x0) / (x1 - x0)
}

/// Worst error of our transient column against LTspice's at LTspice's time points, relative to
/// the LTspice column's peak-to-peak span (plus `floor`). Returns (err, time of worst).
pub fn tran_err(
    ours: &Plot,
    lt: &(Vec<String>, Vec<Vec<f64>>),
    col: &str,
    floor: f64,
) -> (f64, f64) {
    let j =
        lt.0.iter()
            .position(|n| n == col)
            .unwrap_or_else(|| panic!("fixture has no {col}"));
    let ys = real(ours, col);
    let xs = ours.x();
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for r in &lt.1 {
        lo = fs_spec::fmin(lo, r[j]);
        hi = fs_spec::fmax(hi, r[j]);
    }
    let span = (hi - lo) + floor;
    let mut worst = fs_testkit::Worst::new();
    for r in &lt.1 {
        worst.add((interp(xs, ys, r[0]) - r[j]).abs() / span, r[0]);
    }
    worst.result(col, MIN_ROWS)
}

/// Fewest fixture rows a transient column comparison must cover (a truncated or empty fixture
/// is a failure, not a pass).
pub const MIN_ROWS: usize = 10;

/// Relative error `|a - b| / (|b| + floor)`.
pub fn rel(a: f64, b: f64, floor: f64) -> f64 {
    (a - b).abs() / (b.abs() + floor)
}

/// The raw file with its header's `Date:` line (UTF-16LE, wall-clock seconds) masked, as
/// scripts/out_bitcmp.py: runs that cross a second boundary differ only there.
pub fn mask_date(b: Vec<u8>) -> Vec<u8> {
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

/// A `.stats.json` text without its walls: `wall_s` and the `*_wall_s` keys (timing,
/// different on every run), each with its value and separator.
#[allow(dead_code)]
pub fn norm_walls(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("wall_s\": ") {
        let key = rest[..i].rfind('"').unwrap_or(i);
        out.push_str(&rest[..key]);
        let after = &rest[i + "wall_s\": ".len()..];
        let end = after.find([',', '}']).unwrap_or(after.len());
        rest = &after[end..];
        // the separator after a removed key goes with it
        rest = rest.strip_prefix(", ").unwrap_or(rest);
    }
    out.push_str(rest);
    out
}
