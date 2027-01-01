//! Notice verbosity on stderr: `--notices all` (the default) prints every `NOTICE`
//! line as it comes; `--notices summary` counts them per kind instead and prints one line per
//! kind at the end of the process ([`flush`]; fs-py: at the end of the `run`/`run_many` call).
//! Only stderr changes: the `.log`, the `.raw`, `.meas` and stats are the same in both modes,
//! and WARNING lines, errors and every other stderr line are always printed. The mode is
//! process-wide (a static), so the step and deck worker processes that receive the flag count
//! their own lines and print their own summary when they exit.
//!
//! Loud kinds ([`LOUD`]: the switch-spike and `fs_swloc=0` notices) are printed in both
//! modes.
//!
//! A line is a notice when its message starts with `NOTICE` or is G16's total line
//! (`G16: N accepted point(s) ...`, part of G16's notice block). Its kind is the guard or key
//! named right after `NOTICE: ` (`G16`, `G21`, `G6`, `G-OPPIN`, `core:op:stall-accept`, ...);
//! a device notice (`NOTICE: device <key>: ...`) counts under its device key; the engine
//! notices that carry no key in their text are mapped by their message stem ([`STEMS`])
//! so the summary only says `other` for a notice text it does not know.

//!
//! [`collect`] turns the same lines, and the engine's WARNING lines, into structured entries
//! ([`Notice`]: kind, severity, step, time, count) for library callers (fs-py
//! `Result.notices`); it reads the lines a run already carries and prints nothing.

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
/// unlisted intervals), fs-dev `ltadev/group.rs` (PWMLATCH, its device key). The step cut's
/// lines (`engine.rs`) do name `G16`, but count other events than G16's own lines.
/// `MEAS-DEG` (fs-out `post.rs`) is a key without a `:`.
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
    ("G16 step cut: ", "G16-cut"),
    ("jumped edges: ", "jumped-edges"),
    ("MEAS-DEG: ", "MEAS-DEG"),
    // `.savebias` and `.wave` (`outfiles.rs`, `job.rs`)
    (": no file is written: ", "files"),
    (" write their files in runs of ", "files"),
    (" samples lie beyond +-1 V", "files"),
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
    Some(body_kind(rest.strip_prefix(": ").unwrap_or("")))
}

/// The kind of a line's text after its `NOTICE: ` / `WARNING: `.
fn body_kind(body: &str) -> String {
    // Stems first, as some of these lines start with an element name (`x1:b1 applies
    // ...`), which the key rule below would take for a key
    if let Some((_, k)) = STEMS.iter().find(|(stem, _)| body.contains(stem)) {
        return k.to_string();
    }
    let mut words = body.split_whitespace();
    let word = words.next().unwrap_or("").trim_end_matches([':', ',', ';']);
    if word == "device" {
        // device notice `NOTICE: device <key>: <count> (...) on <names>`
        let key = words.next().unwrap_or("").trim_end_matches(':');
        return if key.is_empty() { "device" } else { key }.to_string();
    }
    let mut ch = word.chars();
    let guard = ch.next() == Some('G') && ch.next().is_some_and(|c| c.is_ascii_digit() || c == '-');
    let id_chars = word
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_'));
    if id_chars && (guard || word.contains(':')) {
        word.to_string()
    } else {
        "other".to_string()
    }
}

/// Kinds of the texts that name no key and are not `NOTICE` lines, by a stem (first match; one
/// unit test per row): the guard warnings (fs-cli `engine.rs`, fs-out `log.rs`), LTspice's
/// circuit warnings (fs-core `plan.rs`, fs-dev `resistor.rs`), the diagnostic variables
/// (`engine.rs`) and the notes of `job.rs`.
const LINE_STEMS: &[(&str, &str)] = &[
    ("implausible node voltage ", "G12"),
    ("unguarded voltage jump to ", "G2"),
    ("voltage jump to ", "G12"),
    ("inaccurate linear solve at ", "G17"),
    ("Def Con (forced time steps without error control)", "G6"),
    (" of the simulated time (", "G6"),
    (" is floating", "core:netlist:floating"),
    (
        "Resistance changed sign due to its tempco(s)",
        "core:resistor:tempco-sign",
    ),
    (" is set: ", "fs:env"),
    ("fast mode was removed", "fs:fast-mode"),
    (" MiB memory bound", "fs:rows-spill"),
    // fs-dev `modelwarn.rs`
    ("Diode model ", "core:model:param-limit"),
    ("BJT model ", "core:model:param-limit"),
    ("JFET model ", "core:model:param-limit"),
    ("IGBT model ", "core:model:param-unknown"),
    // fs-dev `rlgc/mod.rs`
    ("lossy line ", "line:data"),
    // fs-dev `snp.rs`
    ("S-parameter file ", "snp:file"),
    ("S-parameter files ", "snp:file"),
];

/// What directly follows the count of events in a text (first match; one unit test per row).
/// A text with none of them stands for one event.
const COUNT_STEMS: &[&str] = &[
    " accepted point(s)",
    " accepted Newton iterates",
    " such points)",
    " such spikes)",
    " OP/DC Newton convergence(s)",
    " OP/DC Newton iterate(s)",
    " operating point(s) found by",
    " trapezoidal steps retried",
    " step(s) across a discrete-state change retried",
    " step(s) accepted at the cut's bound",
    " consecutive accepted points",
    " Def Con point(s) above",
    " Def Con points)",
    " interval(s)",
    " further Heightened Def Con",
    " breakpoint(s) closer",
    " windows of ",
    " skipped)",
    " one-sided limit()",
    " B sources hold quantised state",
    " program(s) solved with the literal executor",
    " point(s) at a round-off-scale step",
    " point(s) at the round-off floor step",
    " G23 reject(s) went to a Def Con raise",
    " flips of ideal switches",
    " times; see the .log)",
    " times from one level to another",
];

/// One runtime notice or warning of a run ([`collect`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    /// The guard or key (`G16`, `G6`, `core:op:stall-accept`, a device key; `other` for a text
    /// without a known one), as `--notices summary` names it.
    pub kind: String,
    /// `WARNING` line (a possibly wrong or less accurate result), else a notice.
    pub warning: bool,
    /// `.step` point (from 0); `None`: once for the deck.
    pub step: Option<usize>,
    /// Time of the (first) event, when the text names one.
    pub t: Option<f64>,
    /// Number of events.
    pub count: u64,
    /// The line, as on stderr or in the `.log` (the first one of a merged entry).
    pub message: String,
}

/// Kind, severity (true: warning) and text body of a run message that is a notice or a
/// warning; `None` for the others (OP status, Def Con intervals).
fn classify(msg: &str) -> Option<(String, bool, &str)> {
    let warning = msg.starts_with("WARNING: ") || msg.starts_with("ERROR: ");
    let notice = ["NOTICE", "G13: ", "device "]
        .iter()
        .any(|p| msg.starts_with(p));
    if !warning && !notice && kind(msg).is_none() {
        return None;
    }
    let mut body = msg;
    // a saturated guard's text is `WARNING: NOTICE: core:...`
    for p in ["WARNING: ", "ERROR: ", "NOTICE: "] {
        body = body.strip_prefix(p).unwrap_or(body);
    }
    Some((line_kind(body), warning, body))
}

fn line_kind(body: &str) -> String {
    match body_kind(body) {
        k if k == "other" => LINE_STEMS
            .iter()
            .find(|(stem, _)| body.contains(stem))
            .map_or(k, |(_, k)| k.to_string()),
        k => k,
    }
}

/// Whether [`collect`] takes this run message.
pub fn is_notice(msg: &str) -> bool {
    classify(msg).is_some()
}

/// The count a text names ([`COUNT_STEMS`]; a device line: the number after its key).
fn count_of(body: &str) -> Option<u64> {
    if let Some(rest) = body.strip_prefix("device ") {
        let (_, n) = rest.split_once(": ")?;
        return n.split(' ').next()?.parse().ok();
    }
    // three are named
    if let Some(rest) = body.strip_prefix("S-parameter files ") {
        let (names, _) = rest.split_once(" more: ")?;
        return Some(names.rsplit(' ').next()?.parse::<u64>().ok()? + 3);
    }
    COUNT_STEMS.iter().find_map(|stem| {
        let head = &body[..body.find(stem)?];
        let digits = head.len() - head.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        head[head.len() - digits..].parse().ok()
    })
}

/// The first `t = <number>` of a text.
fn time_of(body: &str) -> Option<f64> {
    body.match_indices("t = ").find_map(|(i, m)| {
        let word = body[i + m.len()..]
            .split([' ', ',', ';', ')', ':'])
            .next()?;
        (i == 0 || body[..i].ends_with(' '))
            .then(|| word.parse().ok())
            .flatten()
    })
}

/// `text` without its words that hold a digit: equal for two lines of one kind of event.
fn shape(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace()
        .filter(|w| !w.bytes().any(|b| b.is_ascii_digit()))
}

/// The structured notices of a run: `deck` are its deck-wide lines (each one is taken;
/// an unknown text gets the kind `other`), `steps` the run messages of each point, of which
/// the notices and warnings are taken. In that order, one entry per line, except that
/// - G16's lines of a point are one entry: the first event listed, counted by G16's total line
///   (the engine lists only the first events);
/// - lines of a point that differ only in their numbers and name a count (the points of a
///   `.dc temp` sweep) are one entry with the sum, and so are equal lines.
pub fn collect<'a, S>(deck: &[String], steps: S) -> Vec<Notice>
where
    S: IntoIterator<Item = (usize, &'a [String])>,
{
    let mut out: Vec<Notice> = Vec::new();
    for m in deck {
        let (kind, warning, body) = classify(m).unwrap_or_else(|| (line_kind(m), false, m));
        merge(&mut out, 0, None, m, (kind, warning, body));
    }
    for (step, messages) in steps {
        let from = out.len();
        for m in messages {
            if let Some(c) = classify(m) {
                merge(&mut out, from, Some(step), m, c);
            }
        }
    }
    out
}

/// Adds one line to `out[from..]` ([`collect`]'s rules).
fn merge(
    out: &mut Vec<Notice>,
    from: usize,
    step: Option<usize>,
    msg: &str,
    (kind, warning, body): (String, bool, &str),
) {
    let own = count_of(body);
    let g16_total = kind == "G16" && own.is_some();
    let same = |n: &Notice| {
        n.kind == kind
            && n.warning == warning
            && (kind == "G16"
                || n.message == msg
                || (own.is_some() && shape(&n.message).eq(shape(msg))))
    };
    match out[from..].iter_mut().find(|n| same(n)) {
        // the total replaces the count of the listed events before it
        Some(n) if g16_total => n.count = own.unwrap_or(n.count),
        Some(n) => n.count = n.count.saturating_add(own.unwrap_or(1)),
        None => out.push(Notice {
            kind,
            warning,
            step,
            t: time_of(body),
            // a saturated guard may name 0 accepted events: the line itself is one
            count: own.unwrap_or(1).max(1),
            message: msg.to_string(),
        }),
    }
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

/// Notice kinds printed in summary mode too (loud notices, a `.meas` value
/// that depends on the time step is never reduced to a count).
const LOUD: &[&str] = &[
    "core:meas:order",
    "core:meas:switch-spike",
    "core:tran:swloc-off",
];

/// What a card says at every point of a `.step` alike is printed at the first point that has it,
/// with the number of such points; the `.log` has it at each (`core:meas:order`).
pub struct OncePerCard<'a> {
    /// The card, the first point and the number of points.
    seen: Vec<(&'a str, usize, usize)>,
    points: usize,
}

impl<'a> OncePerCard<'a> {
    pub fn new(steps: &'a [Vec<String>]) -> Self {
        let mut seen: Vec<(&str, usize, usize)> = Vec::new();
        for (k, ws) in steps.iter().enumerate() {
            for c in ws.iter().filter_map(|w| Self::card(w)) {
                match seen.iter_mut().find(|s| s.0 == c) {
                    Some(s) => s.2 += 1,
                    None => seen.push((c, k, 1)),
                }
            }
        }
        OncePerCard {
            seen,
            points: steps.len(),
        }
    }

    /// `.meas NAME` of a notice of that kind.
    fn card(w: &str) -> Option<&str> {
        let t = w.strip_prefix("NOTICE: core:meas:order: ")?;
        Some(t.split_once(": ").map_or(t, |c| c.0))
    }

    /// The line to print for `w` of point `k` (0-based); `None`: an earlier point said it.
    pub fn line(&self, k: usize, w: &str) -> Option<String> {
        let Some(c) = Self::card(w) else {
            return Some(w.to_string());
        };
        let (_, first, n) = *self.seen.iter().find(|s| s.0 == c)?;
        (first == k).then(|| format!("{w} ({n} of {} points)", self.points))
    }
}

/// The WARNING about an operating point with a voltage no circuit has once per run: of the points' `messages` only the first keeps it, with the number
/// of such points; returned for stderr.
pub fn one_beyond<'a>(messages: impl Iterator<Item = &'a mut Vec<String>>) -> Option<String> {
    let is = |w: &String| w.starts_with("WARNING: core:op:beyond:");
    let mut all: Vec<_> = messages.collect();
    let points = all.len();
    all.retain(|m| m.iter().any(is));
    let n = all.len();
    (all.iter_mut().skip(1)).for_each(|m| m.retain(|w| !is(w)));
    let w = all.into_iter().next()?.iter_mut().find(|w| is(w))?;
    if points > 1 {
        *w += &format!(" ({n} of {points} points, this is the first)");
    }
    Some(w.clone())
}

/// Lines shown while the run was going on ([`live`]).
static SHOWN: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Shows a line on stderr at once, whatever the mode: it says why nothing happens for a while.
/// The same line among the notices at the end of the run is then only in the log.
pub fn live(msg: &str) {
    eprintln!("fastspice: {msg}");
    let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    if !shown.iter().any(|s| s == msg) {
        shown.push(msg.to_string());
    }
}

/// The WARNING lines about the model or the data of an S-parameter file or a lossy line among a
/// point's netlist warnings: they go to stderr too, once per deck. The others (a floating node,
/// LTspice's own lines) stay in the log, as in LTspice, and so do the NOTICE lines.
pub fn model_warnings(lines: &[String]) -> impl Iterator<Item = &String> {
    const HEADS: [&str; 13] = [
        "WARNING: .heat",
        "WARNING: .pop: ",
        "WARNING: .ac with .pop: ",
        "WARNING: S-parameter file ",
        "WARNING: S-parameter files ",
        "WARNING: lossy line ",
        "WARNING: .hb: ",
        "WARNING: .ac hb: ",
        "WARNING: .noise hb: ",
        "WARNING: .net hb: ",
        // a result that misses its accuracy
        "NOTICE: .noise hb: too few harmonics",
        "NOTICE: .noise hb: could not check",
        // another operating point than the first one found
        "NOTICE: core:op:envelope: ",
    ];
    (lines.iter()).filter(|l| HEADS.iter().any(|h| l.starts_with(h)) || l.contains(MORE_WARNINGS))
}

/// In the line that counts further `.step` points with a warning ([`StepWarnings::lines`]).
const MORE_WARNINGS: &str = " more .step points have a warning like the one before";

/// The lines of a harmonic balance point about its result, from the engine's lines of that point.
pub fn hb_lines(lines: &[String]) -> Vec<String> {
    let about = |l: &str| {
        (l.strip_prefix("WARNING: .").or(l.strip_prefix("NOTICE: .")))
            .and_then(|l| l.split_once(": "))
            .is_some_and(|(card, _)| matches!(card, "hb" | "ac hb" | "noise hb" | "net hb"))
    };
    (lines.iter()).filter(|l| about(l)).cloned().collect()
}

/// What `.hb` says in the log only, without the ` (.step v=1)` at its end.
fn hb_notices(lines: &[String]) -> impl Iterator<Item = String> {
    const HEADS: [&str; 3] = ["NOTICE: .hb: ", "NOTICE: .ac hb: ", "NOTICE: .noise hb: "];
    (lines.iter())
        .filter(|l| HEADS.iter().any(|h| l.starts_with(h)))
        .filter(|l| model_warnings(std::slice::from_ref(l)).next().is_none())
        .map(|l| pointless(l).to_string())
}

/// A notice without its numbers; the names of elements keep theirs (`V2`, `d1#a`).
fn told_as(l: &str) -> String {
    let word = |w: &&str| w.starts_with(|c: char| c.is_ascii_alphabetic());
    (l.split_whitespace().filter(word))
        .map(|w| w.split_once('=').map_or(w, |(name, _)| name))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A line of `.hb` without the point it names itself.
fn pointless(l: &str) -> &str {
    match l.rfind(" (.step ") {
        Some(k) if l.ends_with(')') && l.contains(".hb: ") => &l[..k],
        _ => l,
    }
}

/// The [`model_warnings`] of a run's `.step` points, added in step order. The first
/// point's lines are printed as they are; [`StepWarnings::lines`] are those that only a later
/// point has, each different text once, with the first point that has it. The [`hb_notices`]
/// too, but one that differs from an earlier one only in its numbers says nothing new.
#[derive(Default)]
pub struct StepWarnings {
    points: usize,
    first: Vec<String>,
    later: Vec<Later>,
    index: std::collections::HashMap<String, usize>,
    /// The notices told so far, without their numbers.
    told: std::collections::HashSet<String>,
}

struct Later {
    text: String,
    /// `.step len=0.4`, as in the log: its first point, and all with their number.
    at: String,
    all: Vec<(usize, String)>,
}

/// Texts that differ only in their numbers (a stepped length gives another error at every
/// point): so many are listed, one more line counts the others.
const STEP_LIKE_MAX: usize = 10;

impl StepWarnings {
    pub fn add(&mut self, warnings: &[String], values: &[(String, f64)]) {
        self.points += 1;
        let mut own: Vec<String> = Vec::new();
        for w in model_warnings(warnings).map(|w| pointless(w).to_string()) {
            if !own.contains(&w) && !self.first.contains(&w) {
                own.push(w);
            }
        }
        for w in hb_notices(warnings) {
            if self.index.contains_key(&w) || self.told.insert(told_as(&w)) {
                own.push(w);
            }
        }
        if self.points == 1 {
            self.first = own;
            return;
        }
        let at = match values {
            [] => format!("point {}", self.points),
            _ => fs_out::log::step_line(values),
        };
        for w in &own {
            let here = (self.points, at.clone());
            if let Some(&k) = self.index.get(w) {
                self.later[k].all.push(here);
                continue;
            }
            self.index.insert(w.clone(), self.later.len());
            self.later.push(Later {
                text: w.clone(),
                at: at.clone(),
                all: vec![here],
            });
        }
    }

    pub fn lines(&self) -> Vec<String> {
        // the text without its numbers: names of elements and nodes keep theirs
        let split = |t: &str| {
            let k = t.match_indices(": ").nth(1).map_or(0, |(i, m)| i + m.len());
            (t[..k].to_string(), told_as(&t[k..]))
        };
        let mut out = Vec::new();
        let mut like: Vec<((String, String), Vec<&Later>)> = Vec::new();
        for l in &self.later {
            let key = split(&l.text);
            let k = like.iter().position(|(k, _)| *k == key).unwrap_or_else(|| {
                like.push((key, Vec::new()));
                like.len() - 1
            });
            like[k].1.push(l);
        }
        for ((head, _), all) in &like {
            for l in all.iter().take(STEP_LIKE_MAX) {
                out.push(format!(
                    "{} ({}; {} of {} points)",
                    l.text,
                    l.at,
                    l.all.len(),
                    self.points
                ));
            }
            // points, not texts: a point counts once
            let rest = all.iter().skip(STEP_LIKE_MAX).flat_map(|l| &l.all);
            let rest: std::collections::BTreeSet<_> = rest.collect();
            if let Some((_, last)) = rest.last() {
                let loud = model_warnings(std::slice::from_ref(&all[0].text)).next();
                let more = match loud {
                    Some(_) => MORE_WARNINGS,
                    None => " more .step points have a notice like the one before",
                };
                out.push(format!(
                    "{head}{}{more} with other numbers, the last at {last}",
                    rest.len()
                ));
            }
        }
        out
    }
}

/// Whether `msg` is printed now; in summary mode a notice is counted instead (a [`LOUD`] kind
/// is always printed). A line that was shown before ([`live`]) is not.
pub fn pass(msg: &str) -> bool {
    let shown = |s: &Vec<String>| s.iter().any(|s| s == msg);
    if shown(&SHOWN.lock().unwrap_or_else(|e| e.into_inner())) {
        return false;
    }
    !SUMMARY.load(Ordering::Relaxed)
        || kind(msg).is_some_and(|k| LOUD.contains(&k.as_str()))
        || !COUNTS.lock().unwrap_or_else(|e| e.into_inner()).count(msg)
}

/// `writeln!(err, "fastspice: {prefix}{msg}")` unless [`pass`] counts it.
pub fn emit(err: &mut dyn Write, prefix: &str, msg: &str) {
    if pass(msg) {
        let _ = writeln!(err, "fastspice: {prefix}{msg}");
    }
}

thread_local! {
    /// [`held`]: this thread's lines so far.
    static HELD: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f` and returns the lines it gave to [`eprint`] on this thread, neither printed nor
/// counted (a deck of a multi-machine batch on a thread of this process: its lines go the way of
/// a deck process's stderr, [`filter_stderr`]).
pub fn held<T>(f: impl FnOnce() -> T) -> (T, Vec<u8>) {
    HELD.set(Some(Vec::new()));
    let r = f();
    (r, HELD.take().unwrap_or_default())
}

/// `eprintln!("fastspice: {msg}")` unless [`pass`] counts it (or [`held`] keeps it).
pub fn eprint(msg: &str) {
    let kept = HELD.with_borrow_mut(|h| {
        h.as_mut()
            .map(|v| v.extend_from_slice(format!("fastspice: {msg}\n").as_bytes()))
    });
    if kept.is_none() && pass(msg) {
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

    /// The switch-spike notice is a loud kind (printed with `--notices summary` too).
    #[test]
    fn switch_spike_is_loud() {
        let m = "NOTICE: core:meas:switch-spike: .meas pk (t = 1e-06) decided in a switch-closure \
                 spike";
        let k = kind(m).expect("a notice");
        assert_eq!(k, "core:meas:switch-spike");
        assert!(LOUD.contains(&k.as_str()));
        assert!(!LOUD.contains(&"G16"));
        // the run-level `fs_swloc=0` notice
        let m = fs_out::log::swloc_off_notice(4);
        assert_eq!(kind(&m).as_deref(), Some("core:tran:swloc-off"));
        assert!(LOUD.contains(&"core:tran:swloc-off"));
    }

    #[test]
    fn once_per_card_of_a_step() {
        let order = |c: &str, x: &str| format!("NOTICE: core:meas:order: .meas {c}: would be {x}");
        let spike = "NOTICE: core:meas:switch-spike: .meas a: x".to_string();
        let steps = [
            vec![order("a", "1")],
            vec![order("a", "2"), order("ab", "3"), spike.clone()],
            vec![order("a", "4"), spike.clone()],
        ];
        let o = OncePerCard::new(&steps);
        let said: Vec<String> = (steps.iter().enumerate())
            .flat_map(|(k, ws)| ws.iter().map(move |w| (k, w)))
            .filter_map(|(k, w)| o.line(k, w))
            .collect();
        assert_eq!(
            said,
            [
                order("a", "1") + " (3 of 3 points)",
                order("ab", "3") + " (1 of 3 points)",
                spike.clone(),
                spike,
            ]
        );
    }

    #[test]
    fn model_warnings_only() {
        let lines = [
            "WARNING: Node n003 is floating.",
            "NOTICE: S-parameter file a.s2p: model for .tran: order 8",
            "WARNING: S-parameter file a.s2p: model for .tran: misses the file by 2 %",
            "NOTICE: lossy line o1: R0 = 1",
            "WARNING: lossy line o1: the table has no row at 0 Hz",
            "NOTICE: .ac hb: columns V(node@k) are the sidebands at f + k * 1e8 Hz",
            "WARNING: .ac hb: too few harmonics for the small signal (order=5)",
        ]
        .map(String::from);
        let got: Vec<&String> = model_warnings(&lines).collect();
        assert_eq!(got, [&lines[2], &lines[4], &lines[6]]);
        assert_eq!(hb_lines(&lines), lines[5..]);
        // never counted away by `--notices summary`
        assert!(got.iter().all(|l| kind(l).is_none()));
    }

    #[test]
    fn warnings_of_later_points() {
        let w = |t: &str| format!("WARNING: lossy line {t}");
        let run = |points: &[&[String]]| {
            let mut s = StepWarnings::default();
            for (k, p) in points.iter().enumerate() {
                s.add(p, &[("r".into(), 5.0), ("Len".into(), 0.5 * k as f64)]);
            }
            s.lines()
        };
        let (a, b) = (w("w1: edge too fast"), w("w1: error 1.2 %"));
        let other = "WARNING: Node n003 is floating.".to_string();
        let one = std::slice::from_ref::<String>;
        // the same everywhere, and what the first point has: nothing to add
        assert!(run(&[one(&a), one(&a)]).is_empty());
        assert!(run(&[&[a.clone(), b.clone()], one(&a)]).is_empty());
        assert_eq!(
            run(&[
                one(&a),
                &[a.clone(), b.clone(), b.clone(), other],
                &[],
                one(&b)
            ]),
            [format!("{b} (.step len=0.5 r=5; 2 of 4 points)")]
        );
        // many alike, for each line
        let many: Vec<Vec<String>> = (0..14)
            .map(|k| {
                vec![
                    w(&format!("w1: error {k} %")),
                    w(&format!("w2: error {k} %")),
                ]
            })
            .collect();
        let many: Vec<&[String]> = many.iter().map(|p| &p[..]).collect();
        let l = run(&many);
        assert_eq!(l.len(), 2 * (STEP_LIKE_MAX + 1));
        assert_eq!(
            l[STEP_LIKE_MAX],
            w(
                "w1: 3 more .step points have a warning like the one before with other numbers, \
               the last at .step len=6.5 r=5"
            )
        );
        // points are counted, not texts: 12 of 14 texts are new, the last one stands at two points
        let twice: Vec<Vec<String>> = (0..14)
            .map(|k| vec![w(&format!("w1: error {} %", i32::min(k, 12)))])
            .collect();
        let l = run(&twice.iter().map(|p| &p[..]).collect::<Vec<_>>());
        assert_eq!(
            l[STEP_LIKE_MAX],
            w(
                "w1: 3 more .step points have a warning like the one before with other numbers, \
               the last at .step len=6.5 r=5"
            )
        );
        // another element is another line, and the count of a NOTICE about the accuracy is shown
        let of = |k: usize| match k {
            12.. => format!("WARNING: .ac hb: b2 switches: V(o2) is {k} % wrong"),
            _ => format!("WARNING: .ac hb: b1 switches: V(o1) is {k} % wrong"),
        };
        let more: Vec<Vec<String>> = (0..14)
            .map(|k| {
                let n = format!("NOTICE: .noise hb: too few harmonics: {k} %");
                vec![of(k), n]
            })
            .collect();
        let l = run(&more.iter().map(|p| &p[..]).collect::<Vec<_>>());
        assert_eq!(
            l.iter().filter(|l| l.contains(": b2 switches")).count(),
            2,
            "{l:?}"
        );
        let shown: Vec<&String> = model_warnings(&l).collect();
        assert_eq!(shown.len(), l.len());
        assert!(
            l.iter()
                .any(|l| l.starts_with("NOTICE: .noise hb: 3 more .step points")),
            "{l:?}"
        );
    }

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
                "NOTICE: MEAS-DEG: .meas s1 applies sin/cos/tan to an argument with time, freq or",
                "MEAS-DEG",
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
            (
                "NOTICE: G16 step cut: 5 step(s) across a discrete-state change retried at a",
                "G16-cut",
            ),
            (
                "NOTICE: jumped edges: b1 went about 4322 times from one level to another inside one",
                "jumped-edges",
            ),
            (
                "NOTICE: .savebias b.nds: no file is written: the run has no operating point",
                "files",
            ),
            (
                "NOTICE: .savebias and .wave write their files in runs of the command line only",
                "files",
            ),
            (
                "NOTICE: .wave o.wav: 3 samples lie beyond +-1 V or +-1 A and are cut there",
                "files",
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

    /// One text per run message of the engine (shape as printed) with its kind,
    /// severity, time and count.
    #[test]
    fn collect_texts() {
        let cases: &[(&str, &str, bool, Option<f64>, u64)] = &[
            (
                "WARNING: implausible node voltage 1.0e9 V on V(x) at t = 1.500000e-3 s (step \
                 1.0e-9 s; G12 limit 1.0e8 V; 4 such points): the result",
                "G12",
                true,
                Some(1.5e-3),
                4,
            ),
            (
                "WARNING: voltage jump to 1.0e2 V on unknown #3 at t = 2.0e-3 s within one \
                 round-off-scale step of 1.0e-18 s and back within a few points (limit 1.0e1 V = \
                 the node's initial G2 envelope; 7 such spikes): no node",
                "G12",
                true,
                Some(2e-3),
                7,
            ),
            (
                "WARNING: unguarded voltage jump to 1.0e2 V on V(y) at t = 2.0e-3 s (step 1.0e-9 \
                 s; G2 envelope 1.0e1 V; 5 such points): the G2 jump guard",
                "G2",
                true,
                Some(2e-3),
                5,
            ),
            (
                "WARNING: inaccurate linear solve at 6 accepted Newton iterates (first at t = \
                 3.0e-6 s, backward error 1.00e-3, worst",
                "G17",
                true,
                Some(3e-6),
                6,
            ),
            (
                "WARNING: Def Con (forced time steps without error control) in 9 interval(s) (the \
                 first 8 checked) over 3 of 100 time bins, 0.100 % of the simulated time; no",
                "G6",
                true,
                None,
                9,
            ),
            (
                "WARNING: 3.1 % of the simulated time (1.0e-3 s in 12 Def Con points) was",
                "G6",
                true,
                None,
                12,
            ),
            (
                "WARNING: G6 crawl: 10000 consecutive accepted points below the step floor at t = \
                 1.0e-3 s (largest count 10001); the run",
                "G6",
                true,
                Some(1e-3),
                10000,
            ),
            (
                "NOTICE: G6 heightened gmin: 11 Def Con point(s) above the gmin level cap",
                "G6",
                false,
                None,
                11,
            ),
            (
                "NOTICE: G6 heightened gmin: 13 accepted point(s) (first at t = 4.0e-3 s) were",
                "G6",
                false,
                Some(4e-3),
                13,
            ),
            (
                "NOTICE: G6 Def Con raise across a breakpoint sliver: 2 breakpoint(s) closer than \
                 1e-3 of the raise step counted as reached (first at t = 5.000000000000000e-3 s); the",
                "G6",
                false,
                Some(5e-3),
                2,
            ),
            (
                "NOTICE: from t = 1.000000e-3 s the step stayed LTE-limited: 8 windows of 100",
                "G6",
                false,
                Some(1e-3),
                8,
            ),
            (
                "NOTICE: 3 further Heightened Def Con interval(s) not listed (the log keeps",
                "G6",
                false,
                None,
                3,
            ),
            (
                "NOTICE: G21: 40 trapezoidal steps retried at order 1 (backward Euler)",
                "G21",
                false,
                None,
                40,
            ),
            (
                "NOTICE: G16 step cut: 17 step(s) across a discrete-state change retried at a \
                 quarter of the step (.options fs_g16cut)",
                "G16-cut",
                false,
                None,
                17,
            ),
            (
                "WARNING: G16 step cut: 6 step(s) accepted at the cut's bound, first at t = \
                 1.250000e-6 s: the state change there still needed a long Newton path and may",
                "G16-cut",
                true,
                Some(1.25e-6),
                6,
            ),
            (
                "WARNING: jumped edges: b1 went about 4322 times from one level to another inside one time \
                 step (14.00 % of the run), first before t = 4.209688e-6 s; the instants of these",
                "jumped-edges",
                true,
                Some(4.209688e-6),
                4322,
            ),
            (
                "G13: 3 OP/DC Newton convergence(s) at a singular limit",
                "G13",
                false,
                None,
                3,
            ),
            (
                "WARNING: G13: 0 OP/DC Newton convergence(s) at a singular limit (linear",
                "G13",
                true,
                None,
                1,
            ),
            (
                "NOTICE: core:op:stall-accept: 2 OP/DC Newton iterate(s) accepted at a",
                "core:op:stall-accept",
                false,
                None,
                2,
            ),
            (
                "WARNING: NOTICE: core:op:stall-accept: 2 OP/DC Newton iterate(s) accepted at a",
                "core:op:stall-accept",
                true,
                None,
                2,
            ),
            (
                "NOTICE: core:op:ptran-pcap: 1 operating point(s) found by the pseudo",
                "core:op:ptran-pcap",
                false,
                None,
                1,
            ),
            (
                "WARNING: core:op:skipped: every OP method failed (x); the transient ran without \
                 its operating point, from the uic start without the .ic node values \
                 (2 skipped)",
                "core:op:skipped",
                true,
                None,
                2,
            ),
            (
                "NOTICE: operating point found only by the OP last resort: every",
                "core:op:last-resort",
                false,
                None,
                1,
            ),
            (
                "NOTICE: G-OPPIN: at the transient operating point with .ic constraints, 3 \
                 one-sided limit() current clamp(s) hold",
                "G-OPPIN",
                false,
                None,
                3,
            ),
            (
                "NOTICE: 7 B sources hold quantised state (5 listed)",
                "core:bsrc:held-state",
                false,
                None,
                7,
            ),
            (
                "NOTICE: the compiled complex LU (5 multiply-adds + ~8 bytes of tape and lanes) \
                 exceeds the G14 budget of 4 multiply-adds (raise with .options fs_lumaxfma=<n>): \
                 2 program(s) solved with the literal executor (same",
                "G14",
                false,
                None,
                2,
            ),
            (
                "NOTICE: adev:isrc:schmitt-hiz:unverified: u1, u2: SCHMITT with",
                "adev:isrc:schmitt-hiz:unverified",
                false,
                None,
                1,
            ),
            (
                "WARNING: device lt:adev:chatter-drive: 40 (drives a switch) on a9; 2 of 3 step \
                 points",
                "lt:adev:chatter-drive",
                true,
                None,
                40,
            ),
            ("device warn:pd: 6 (m) on m1", "warn:pd", false, None, 6),
            (
                "WARNING: Node n003 is floating.",
                "core:netlist:floating",
                true,
                None,
                1,
            ),
            (
                "ERROR: Node n1 is floating and connected to current source i1",
                "core:netlist:floating",
                true,
                None,
                1,
            ),
            (
                "WARNING: Resistance changed sign due to its tempco(s).  Resistor:r1",
                "core:resistor:tempco-sign",
                true,
                None,
                1,
            ),
            ("WARNING: FASTSPICE_X=1 is set: y", "fs:env", true, None, 1),
            // never dropped
            ("NOTICE: something new 12", "other", false, None, 1),
            ("WARNING: something new", "other", true, None, 1),
            (
                "NOTICE: G23: 3 point(s) at a round-off-scale step were not resolved by the",
                "G23",
                false,
                None,
                3,
            ),
            (
                "NOTICE: G24: after 2 G23 reject(s) at round-off-scale steps, 5 point(s) at the \
                 round-off floor step were accepted although a step-error test rejected them",
                "G24",
                false,
                None,
                5,
            ),
            (
                "NOTICE: G24: 7 G23 reject(s) went to a Def Con raise instead of the round-off \
                 floor step: 12500 or more accepted points in a row were below the step floor",
                "G24",
                false,
                None,
                7,
            ),
            (
                "NOTICE: core:meas:switch-spike: .meas pk (t = 2e-06) decided in a switch-closure \
                 spike (first: extremum 0 s after the ideal S/W switch flip at t = 1e-06, back",
                "core:meas:switch-spike",
                false,
                Some(1e-6),
                1,
            ),
            (
                "NOTICE: MEAS-DEG: .meas s1 (also c1) applies sin/cos/tan to an argument with",
                "MEAS-DEG",
                false,
                None,
                1,
            ),
            (
                "NOTICE: meas:tstart-axis: FROM/TO/AT outside the saved time 0..0.001 s: with",
                "meas:tstart-axis",
                false,
                None,
                1,
            ),
            (
                "NOTICE: device lt:expr:zero-power-limit: 2 (slope taken as a limit) on b1, b2",
                "lt:expr:zero-power-limit",
                false,
                None,
                2,
            ),
            (
                "WARNING: device lt:laplace:dc-trouble: 1 (Laplace H(0) is not finite) on e1",
                "lt:laplace:dc-trouble",
                true,
                None,
                1,
            ),
            (
                "WARNING: Diode model dm: coefficient FC=0.99 limited to 0.95 (as LTspice).",
                "core:model:param-limit",
                true,
                None,
                1,
            ),
            (
                "WARNING: JFET model jm: depletion cap. coefficient FC=0.99 limited to 0.95",
                "core:model:param-limit",
                true,
                None,
                1,
            ),
            (
                "WARNING: BJT model qm: Early voltage VAF=-1 is negative; ignored",
                "core:model:param-limit",
                true,
                None,
                1,
            ),
            (
                "WARNING: S-parameter file a.s2p: ends at 1 GHz, the analysis goes to 2 GHz: the \
                 last value is kept",
                "snp:file",
                true,
                None,
                1,
            ),
            (
                "WARNING: lossy line w1: the table has no row at 0 Hz; used at DC: R = 5 ohm/m",
                "line:data",
                true,
                None,
                1,
            ),
            (
                "NOTICE: lt:value:trailing-dot at d.net:3: value 1.5.3k read as 1.5 (LTspice \
                 ignores the text from the second '.') (12 times; see the .log)",
                "lt:value:trailing-dot",
                false,
                None,
                12,
            ),
            // the last row: checked against the text of fs-out below
            (
                "NOTICE: IGBT model ig: not a parameter of this model, ignored (as LTspice): foo",
                "core:model:param-unknown",
                false,
                None,
                1,
            ),
            (
                "NOTICE: core:tran:swloc-off: fs_swloc=0: switch-closure spikes are not resolved \
                 (4 flips of ideal switches that close onto a capacitance); peaks after switch \
                 flips may be underestimated; the default (fs_swloc=1) resolves them",
                "core:tran:swloc-off",
                false,
                None,
                4,
            ),
        ];
        for &(m, k, warning, t, count) in cases {
            let want = Notice {
                kind: k.into(),
                warning,
                step: Some(2),
                t,
                count,
                message: m.into(),
            };
            assert_eq!(collect(&[], [(2, &[m.to_string()][..])]), [want], "{m}");
        }
        assert_eq!(fs_out::log::swloc_off_notice(4), cases[cases.len() - 1].0);
        // deck-wide lines are taken whatever they say
        let deck = [
            "S-parameter files a.s2p, b.s2p, c.s2p and 297 more: ends".to_string(),
            fs_core::FAST_MODE_REMOVED.to_string(),
            "900 rows: those past the 1 MiB memory bound (--rows-mem) were kept".to_string(),
            "a new note".to_string(),
        ];
        let kinds: Vec<_> = collect(&deck, [])
            .into_iter()
            .map(|n| (n.kind, n.step, n.warning, n.count))
            .collect();
        let row = |k: &str| (k.to_string(), None, false, 1);
        assert_eq!(
            kinds,
            [
                ("snp:file".to_string(), None, false, 300),
                row("fs:fast-mode"),
                row("fs:rows-spill"),
                row("other")
            ]
        );
        // every stem row is exercised above
        let texts = || cases.iter().map(|c| c.0).chain(deck.iter().map(|m| &**m));
        for stem in COUNT_STEMS.iter().chain(LINE_STEMS.iter().map(|(s, _)| s)) {
            assert!(texts().any(|m| m.contains(stem)), "untested stem {stem}");
        }
    }

    /// G16's lines are one entry per point with the total; lines of one point that
    /// differ only in numbers add up; other run messages are left out.
    #[test]
    fn collect_merges() {
        let s = |v: &[&str]| v.iter().map(|m| m.to_string()).collect::<Vec<String>>();
        let hit = |t: &str| format!("NOTICE: G16 long Newton path at t = {t} s (step 1e-9 s)");
        let p0 = s(&[
            "Direct Newton iteration for .op point succeeded.",
            "Heightened Def Con from 0.001 to 0.002",
            &hit("1.0e-3"),
            &hit("2.0e-3"),
            "G16: 24 accepted point(s) with a long Newton path (>= 13 iterations) across a \
             discrete-state change (2 listed)",
        ]);
        let p1 = s(&[
            "NOTICE: core:op:stall-accept: 2 OP/DC Newton iterate(s) accepted",
            "NOTICE: core:op:stall-accept: 3 OP/DC Newton iterate(s) accepted",
            "WARNING: Node a is odd",
            "WARNING: Node b is odd",
            "WARNING: Node b is odd",
        ]);
        let got = collect(&[], [(0, &p0[..]), (1, &p1[..])]);
        let brief: Vec<_> = got
            .iter()
            .map(|n| (n.kind.as_str(), n.step, n.t, n.count, n.message.as_str()))
            .collect();
        assert_eq!(
            brief,
            [
                ("G16", Some(0), Some(1e-3), 24, &*p0[2]),
                ("core:op:stall-accept", Some(1), None, 5, &*p1[0]),
                ("other", Some(1), None, 1, &*p1[2]),
                ("other", Some(1), None, 2, &*p1[3]),
            ]
        );
    }

    /// The step cut's lines stay apart from G16's own lines, in either order, and from
    /// each other (severity); G16 keeps its total.
    #[test]
    fn collect_keeps_the_step_cut_apart() {
        let g16 = [
            "NOTICE: G16 long Newton path at t = 1.0e-3 s (step 1e-9 s)",
            "NOTICE: G16 long Newton path at t = 2.0e-3 s (step 1e-9 s)",
            "G16: 24 accepted point(s) with a long Newton path (>= 15 iterations) across a \
             discrete-state change (2 listed)",
        ];
        let cut = [
            "NOTICE: G16 step cut: 17 step(s) across a discrete-state change retried at a \
             quarter of the step (.options fs_g16cut)",
            "WARNING: G16 step cut: 6 step(s) accepted at the cut's bound, first at t = 3.0e-3 \
             s: the state change there",
        ];
        let long = ("G16", false, Some(1e-3), 24);
        let cuts = [
            ("G16-cut", false, None, 17),
            ("G16-cut", true, Some(3e-3), 6),
        ];
        for (lines, want) in [
            ([&g16[..], &cut[..]].concat(), [long, cuts[0], cuts[1]]),
            ([&cut[..], &g16[..]].concat(), [cuts[0], cuts[1], long]),
        ] {
            let lines: Vec<String> = lines.iter().map(|m| m.to_string()).collect();
            let got = collect(&[], [(0, &lines[..])]);
            let brief: Vec<_> = got
                .iter()
                .map(|n| (n.kind.as_str(), n.warning, n.t, n.count))
                .collect();
            assert_eq!(brief, want);
        }
        // `--notices summary`: a kind of its own; the warning is always printed
        let mut c = Counts::default();
        for m in g16.iter().chain(&cut[..1]) {
            assert!(c.count(m), "{m}");
        }
        assert!(!c.count(cut[1]));
        assert_eq!(c.0, [("G16".to_string(), 3), ("G16-cut".to_string(), 1)]);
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
