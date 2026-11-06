//! Notice verbosity on stderr: `--notices all` (the default) prints every `NOTICE`
//! line as it comes; `--notices summary` counts them per kind instead and prints one line per
//! kind at the end of the process ([`flush`]; fs-py: at the end of the `run`/`run_many` call).
//! Only stderr changes: the `.log`, the `.raw`, `.meas` and stats are the same in both modes,
//! and WARNING lines, errors and every other stderr line are always printed. The mode is
//! process-wide (a static), so the step and deck worker processes that receive the flag count
//! their own lines and print their own summary when they exit.
//!
//! A line is a notice when its message starts with `NOTICE` or is G16's total line
//! (`G16: N accepted point(s) ...`, part of G16's notice block). Its kind is the guard or key
//! named right after `NOTICE: ` (`G16`, `G21`, `G6`, `G-OPPIN`, `core:op:stall-accept`, ...);
//! a device notice (`NOTICE: device <key>: ...`) counts under its device key; the engine
//! notices that carry no key in their text are mapped by their message stem ([`STEMS`])
//! so the summary only says `other` for a notice text it does not know.

use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static SUMMARY: AtomicBool = AtomicBool::new(false);

/// Sets the mode (`true`: summary only) and returns the previous one.
pub fn set_summary(on: bool) -> bool {
    SUMMARY.swap(on, Ordering::SeqCst)
}

/// `--notices` value: `all` -> false, `summary` -> true.
pub fn parse_mode(v: &str) -> Option<bool> {
    match v {
        "all" => Some(false),
        "summary" => Some(true),
        _ => None,
    }
}

/// Kinds of the engine notices whose text names no key, by a stem of their message
/// (one unit test per row). The texts are in fs-core `plan.rs` (held state, NaN currents,
/// block LU), fs-cli `engine.rs` (OP last resort, G14 tape, G6 LTE-limited) and `job.rs` (G6
/// unlisted intervals), fs-dev `ltadev/group.rs` (PWMLATCH, its device key).
const STEMS: &[(&str, &str)] = &[
    (") to its own node voltage V(", "core:bsrc:held-state"),
    (" B sources hold quantised state", "core:bsrc:held-state"),
    ("no element reports this current", "core:out:nan-current"),
    ("reports no current per pin", "core:out:nan-current"),
    ("block LU used (", "core:matrix:block-used"),
    (
        "operating point found only by the OP last resort",
        "core:op:last-resort",
    ),
    ("the compiled complex LU (", "G14"),
    (" s the step stayed LTE-limited", "G6"),
    ("further Heightened Def Con interval(s) not listed", "G6"),
    (
        "PWMLATCH nobreak cycles",
        "lt:adev:PWMLATCH:clock-unmeasured",
    ),
];

/// The notice kind of a stderr message (without the `fastspice: ` prefix), `None` when it is
/// not a notice.
fn kind(msg: &str) -> Option<String> {
    if let Some(rest) = msg.strip_prefix("G16: ") {
        return rest
            .contains("accepted point(s)")
            .then(|| "G16".to_string());
    }
    let rest = msg.strip_prefix("NOTICE")?;
    let body = rest.strip_prefix(": ").unwrap_or("");
    // Stems first, as some of these lines start with an element name (`x1:b1 applies
    // ...`), which the key rule below would take for a key
    if let Some((_, k)) = STEMS.iter().find(|(stem, _)| body.contains(stem)) {
        return Some(k.to_string());
    }
    let mut words = body.split_whitespace();
    let word = words.next().unwrap_or("").trim_end_matches([':', ',', ';']);
    if word == "device" {
        // device notice `NOTICE: device <key>: <count> (...) on <names>`
        let key = words.next().unwrap_or("").trim_end_matches(':');
        return Some(if key.is_empty() { "device" } else { key }.to_string());
    }
    let mut ch = word.chars();
    let guard = ch.next() == Some('G') && ch.next().is_some_and(|c| c.is_ascii_digit() || c == '-');
    let id_chars = word
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_'));
    Some(if id_chars && (guard || word.contains(':')) {
        word.to_string()
    } else {
        "other".to_string()
    })
}

/// Notice counts per kind, in first-seen order.
#[derive(Debug, Default)]
struct Counts(Vec<(String, u64)>);

impl Counts {
    /// Counts `msg` when it is a notice (returns `true`), else leaves it (`false`).
    fn count(&mut self, msg: &str) -> bool {
        let Some(k) = kind(msg) else { return false };
        match self.0.iter_mut().find(|(n, _)| *n == k) {
            Some((_, n)) => *n = n.saturating_add(1),
            None => self.0.push((k, 1)),
        }
        true
    }
    /// One summary line per kind (without the `fastspice: ` prefix), then empty.
    fn take_lines(&mut self) -> Vec<String> {
        std::mem::take(&mut self.0)
            .into_iter()
            .map(|(k, n)| {
                format!(
                    "NOTICE summary: {k}: {n} line(s) not shown (--notices summary; the full \
                     lines are in the log)"
                )
            })
            .collect()
    }
}

static COUNTS: Mutex<Counts> = Mutex::new(Counts(Vec::new()));

/// Whether `msg` is printed now; in summary mode a notice is counted instead.
pub fn pass(msg: &str) -> bool {
    !SUMMARY.load(Ordering::Relaxed) || !COUNTS.lock().unwrap_or_else(|e| e.into_inner()).count(msg)
}

/// `writeln!(err, "fastspice: {prefix}{msg}")` unless [`pass`] counts it.
pub fn emit(err: &mut dyn Write, prefix: &str, msg: &str) {
    if pass(msg) {
        let _ = writeln!(err, "fastspice: {prefix}{msg}");
    }
}

/// `eprintln!("fastspice: {msg}")` unless [`pass`] counts it.
pub fn eprint(msg: &str) {
    if pass(msg) {
        eprintln!("fastspice: {msg}");
    }
}

/// A deck process's stderr as it came back from a worker host (default mode there), passed
/// through [`pass`] line by line (fs-py `run_many(hosts=...)`): in summary mode its
/// notice lines (`fastspice: [step N: ]NOTICE...`) are counted here instead and every other
/// byte is kept; in the default mode the bytes are returned unchanged.
pub fn filter_stderr(stderr: &[u8]) -> Vec<u8> {
    if !SUMMARY.load(Ordering::Relaxed) {
        return stderr.to_vec();
    }
    filter_lines(stderr, pass)
}

/// The lines of `stderr` whose message (after `fastspice: ` and a `step N: `) `keep` accepts,
/// plus every line without the `fastspice: ` prefix.
fn filter_lines(stderr: &[u8], mut keep: impl FnMut(&str) -> bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(stderr.len());
    for line in stderr.split_inclusive(|&b| b == b'\n') {
        let msg = std::str::from_utf8(line)
            .ok()
            .and_then(|t| t.trim_end_matches(['\n', '\r']).strip_prefix("fastspice: "))
            .map(strip_step);
        if msg.is_none_or(&mut keep) {
            out.extend_from_slice(line);
        }
    }
    out
}

/// `m` without a leading `step N: ` (the per-step prefix of [`emit`]).
fn strip_step(m: &str) -> &str {
    m.strip_prefix("step ")
        .and_then(|r| r.split_once(": "))
        .filter(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .map_or(m, |(_, rest)| rest)
}

/// The summary lines of the counted notices (one per kind, first-seen order), then reset.
/// Prints nothing when nothing was counted (always so in `--notices all`).
pub fn flush(err: &mut dyn Write) {
    let lines = COUNTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take_lines();
    for l in lines {
        let _ = writeln!(err, "fastspice: {l}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds() {
        let k = |m: &str| kind(m);
        assert_eq!(k("NOTICE: G16 long Newton path").as_deref(), Some("G16"));
        assert_eq!(
            k("NOTICE: G21: 12 trapezoidal steps").as_deref(),
            Some("G21")
        );
        assert_eq!(k("NOTICE: G-OPPIN: at the").as_deref(), Some("G-OPPIN"));
        assert_eq!(
            k("NOTICE: core:op:stall-accept: 3 OP").as_deref(),
            Some("core:op:stall-accept")
        );
        assert_eq!(
            k("NOTICE: device lt:adev:X:y: 2 (m) on U1").as_deref(),
            Some("lt:adev:X:y")
        );
        assert_eq!(k("NOTICE: device").as_deref(), Some("device"));
        assert_eq!(k("NOTICE: something new here").as_deref(), Some("other"));
        assert_eq!(
            k("G16: 5 accepted point(s) with a long Newton path").as_deref(),
            Some("G16")
        );
        assert_eq!(k("WARNING: G12 implausible"), None);
        assert_eq!(k("G16: something else"), None);
        assert_eq!(k("1 step(s), 0 measurement(s)"), None);
    }

    /// One engine text per [`STEMS`] row (shape as printed, names hierarchical where
    /// the engine puts an element name first) gets its kind, never `other`.
    #[test]
    fn stem_kinds() {
        let cases = [
            (
                "NOTICE: x1:b1 applies round() to its own node voltage V(x1:n) (held discrete \
                 state, e.g. a counter): its flips are not located in time",
                "core:bsrc:held-state",
            ),
            (
                "NOTICE: 7 B sources hold quantised state (5 listed)",
                "core:bsrc:held-state",
            ),
            (
                "NOTICE: I(x1:k1): no element reports this current (written as NaN).",
                "core:out:nan-current",
            ),
            (
                "NOTICE: Ix(u1:a), Ix(u1:b) of U1: a behavioural block, and it reports no current \
                 per pin, so the port current cannot be split between them (written as NaN).",
                "core:out:nan-current",
            ),
            (
                "NOTICE: block LU used (forced; block path): 10 unknowns",
                "core:matrix:block-used",
            ),
            (
                "NOTICE: operating point found only by the OP last resort: every",
                "core:op:last-resort",
            ),
            (
                "NOTICE: the compiled complex LU (5 multiply-adds + ~8 bytes of tape and lanes)",
                "G14",
            ),
            (
                "NOTICE: from t = 1.000000e-3 s the step stayed LTE-limited: 8 windows of 100",
                "G6",
            ),
            (
                "NOTICE: 3 further Heightened Def Con interval(s) not listed (the log keeps",
                "G6",
            ),
            (
                "NOTICE: PWMLATCH nobreak cycles: a falling set input was skipped",
                "lt:adev:PWMLATCH:clock-unmeasured",
            ),
        ];
        for (m, want) in cases {
            assert_eq!(kind(m).as_deref(), Some(want), "{m}");
        }
        // every row is exercised above
        for (stem, _) in STEMS {
            assert!(
                cases.iter().any(|(m, _)| m.contains(stem)),
                "untested stem {stem}"
            );
        }
    }

    /// Summary mode counts notices per kind (first-seen order) and leaves everything else;
    /// the summary is one line per kind, once. (The process-wide mode itself is not toggled
    /// here: lib tests run in parallel and print through it.)
    #[test]
    fn summary_counts_per_kind() {
        let mut c = Counts::default();
        for _ in 0..3 {
            assert!(c.count("NOTICE: G16 long Newton path"));
        }
        assert!(c.count("G16: 3 accepted point(s) with a long Newton path"));
        assert!(c.count("NOTICE: G21: 3 steps"));
        assert!(!c.count("WARNING: y"));
        let l = c.take_lines();
        assert_eq!(l.len(), 2, "{l:?}");
        assert!(
            l[0].starts_with("NOTICE summary: G16: 4 line(s) not shown"),
            "{l:?}"
        );
        assert!(
            l[1].starts_with("NOTICE summary: G21: 1 line(s) not shown"),
            "{l:?}"
        );
        assert!(c.take_lines().is_empty());
    }

    /// The default mode prints every line as given (the byte-identical stderr of before).
    /// Summary mode counts the notice lines of a returned stderr (with or without a
    /// `step N: ` prefix) and keeps every other byte; the default mode keeps it all.
    #[test]
    fn filter_stderr_counts_notices() {
        let err = b"fastspice: NOTICE: G21: 3 trapezoidal steps\n\
                    fastspice: step 2: NOTICE: G16 long Newton path at t\n\
                    fastspice: WARNING: G12 x\n\
                    plain line\n\
                    fastspice: deck.net: 1 step(s)";
        let mut c = Counts::default();
        assert_eq!(
            filter_lines(err, |m| !c.count(m)),
            b"fastspice: WARNING: G12 x\nplain line\nfastspice: deck.net: 1 step(s)".to_vec()
        );
        assert_eq!(c.0, vec![("G21".to_string(), 1), ("G16".to_string(), 1)]);
        // default mode (the process-wide mode is never switched on in the unit tests)
        assert_eq!(filter_stderr(err), err.to_vec());
    }

    #[test]
    fn default_mode_prints_everything() {
        assert!(!SUMMARY.load(Ordering::SeqCst));
        let mut out = Vec::new();
        emit(&mut out, "", "NOTICE: G21: 3 steps");
        emit(&mut out, "step 2: ", "WARNING: x");
        assert_eq!(
            String::from_utf8_lossy(&out),
            "fastspice: NOTICE: G21: 3 steps\nfastspice: step 2: WARNING: x\n"
        );
    }
}
