//! `fastspice ibis`: what an IBIS file contains (`list`) and where it contradicts itself
//! (`check`). Reader, extraction and checks are crate fs-ibis; this module reads the file and
//! prints; `edges` writes the switching functions a run would use. Nothing is ever changed in the file.
//!
//! ```text
//! fastspice ibis list FILE [--json]
//! fastspice ibis check FILE [--model NAME] [--all] [--json] [--fail]
//! fastspice ibis edges FILE --model NAME [--corner typ|min|max] [--json]
//! ```

use crate::cli::{Comp, Help, Pos, Section, flag, opt};
use fs_analysis::json::{self, Obj};
use fs_ibis::check::{CheckOptions, Extraction, MIN_SWING, Report, check};
use fs_ibis::edges::Drive;
use fs_ibis::ktab::{KTable, Method};
use fs_ibis::supply::Curve;
use fs_ibis::{Component, Corner, Ibis, IbisPart, Level, Model, PartOptions, PinKind};
use std::fmt::Write as _;

/// `fastspice ibis --help`.
pub static HELP: Help = Help {
    name: "ibis",
    summary: "Contents and consistency of an IBIS buffer model file",
    usage: &[
        "ibis list FILE [--json]",
        "ibis check FILE [--model NAME] [--all] [--json] [--fail]",
        "ibis edges FILE --model NAME [--corner typ|min|max] [--json]",
    ],
    about: "Reads an IBIS file (.ibs, .pkg). check compares the parts of each model that \
            describe the same thing (waveforms, I/V tables, ramp, supply droop, supply \
            current), solves the switching functions of all drivers and replays the file's own \
            waveforms with them. A file without findings is consistent; that does not prove \
            that it describes the real part. Data are reported, never changed.",
    positionals: &[
        Pos {
            name: "action",
            comp: Comp::Values(&["list", "check", "edges"]),
            rest: false,
        },
        Pos {
            name: "file",
            comp: Comp::Glob("*.(ibs|pkg|IBS|PKG)"),
            rest: false,
        },
    ],
    sections: &[
        Section {
            title: "Actions",
            opts: &[
                opt(
                    "list",
                    "",
                    Comp::Flag,
                    "Components, pins, model selectors, models and package models.",
                ),
                opt(
                    "check",
                    "",
                    Comp::Flag,
                    "Contradictions with line and size, and the replay error of the waveforms.",
                ),
                opt(
                    "edges",
                    "",
                    Comp::Flag,
                    "Table of ku and kd over the time since the input switched, as a run uses them.",
                ),
            ],
        },
        Section {
            title: "Options",
            opts: &[
                opt(
                    "--model",
                    "NAME",
                    Comp::Free,
                    "check: only this model, with every waveform. edges: the model.",
                ),
                opt(
                    "--corner",
                    "CORNER",
                    Comp::Values(&["typ", "min", "max"]),
                    "edges: typ (default), min (slow, weak) or max (fast, strong).",
                ),
                flag(
                    "--all",
                    "check: every finding (default: the first 3 of a kind and a count).",
                ),
                flag("--json", "Print a JSON document (fastspice-ibis-1)."),
                flag(
                    "--fail",
                    "check: exit 9 when there is a finding of level error.",
                ),
            ],
        },
    ],
    examples: &[
        ("ibis list dram.ibs", "Show pins, selectors and models"),
        ("ibis check dram.ibs", "Check every model in every corner"),
        (
            "ibis edges dram.ibs --model DQ_34",
            "Switching functions of one driver",
        ),
    ],
    exit_codes: &[
        ("0", "ok"),
        ("2", "usage error (unknown model)"),
        ("3", "not an IBIS file"),
        ("4", "I/O error"),
        ("9", "--fail: the file has errors"),
    ],
    hidden: false,
    extends: None,
};

/// Findings of one kind that are printed without `--all`.
const FIRST: usize = 3;

/// `fastspice ibis ARGS`: prints, returns the exit code.
pub fn main(args: &[String]) -> i32 {
    let (mut out, mut err) = (String::new(), String::new());
    let code = run(args, &mut out, &mut err);
    print!("{out}");
    crate::cli::eprint(&err);
    code
}

/// [`main`] with the outputs as strings.
pub fn run(args: &[String], out: &mut String, err: &mut String) -> i32 {
    let mut usage = |m: String| {
        err.push_str(&crate::cli::usage_error("ibis", &m));
        2
    };
    if args.is_empty() || args.iter().any(|a| matches!(a.as_str(), "-h" | "--help")) {
        out.push_str(&HELP.render(crate::cli::help_width()));
        return 0;
    }
    let action = args[0].as_str();
    if !matches!(action, "list" | "check" | "edges") {
        return usage(format!("unknown action '{action}' (list, check or edges)"));
    }
    let edges = action == "edges";
    let mut corner = Corner::Typ;
    let checks = action == "check";
    let (mut file, mut model) = (None, None);
    let (mut as_json, mut all, mut fail) = (false, false, false);
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => as_json = true,
            "--all" if checks => all = true,
            "--fail" if checks => fail = true,
            "--model" if checks || edges => match it.next() {
                Some(m) => model = Some(m.clone()),
                None => return usage("--model needs a value".into()),
            },
            "--corner" if edges => {
                let c = it.next().map_or("", String::as_str);
                match Corner::ALL.into_iter().find(|k| k.name() == c) {
                    Some(c) => corner = c,
                    None => return usage("--corner needs typ, min or max".into()),
                }
            }
            s if s.starts_with('-') && s.len() > 1 => {
                return usage(crate::cli::unknown_option(s, HELP.flags()));
            }
            s if file.is_none() => file = Some(s.to_string()),
            s => return usage(format!("unexpected argument '{s}'")),
        }
    }
    let Some(path) = file else {
        return usage(format!("{action} needs a file"));
    };
    if edges && model.is_none() {
        return usage("edges needs --model NAME".into());
    }
    let mut fatal = |m: String, code: i32| {
        let _ = writeln!(err, "error: {path}: {m}");
        code
    };
    let data = match std::fs::read(&path) {
        Ok(d) => d,
        Err(e) => return fatal(e.to_string(), 4),
    };
    let f = match Ibis::read(data) {
        Ok(f) => f,
        Err(e) => return fatal(e.to_string(), 3),
    };
    if let (true, Some(m)) = (edges, &model) {
        let p = match f.part(m, corner, &PartOptions::default()) {
            Ok(p) => p,
            Err(e) => return fatal(e.to_string(), 2),
        };
        if let Some(e) = p.refusals().first() {
            return fatal(e.to_string(), 2);
        }
        let Some(d) = &p.drive else {
            return fatal(format!("model {m} has no driver"), 2);
        };
        if as_json {
            edges_json(&path, &p, d, out);
        } else {
            edges_text(&path, &p, d, out);
        }
        return 0;
    }
    if !checks {
        if as_json {
            list_json(&f, &path, out);
        } else {
            list_text(&f, &path, out);
        }
        return 0;
    }
    let o = CheckOptions {
        model: model.clone(),
    };
    let r = match check(&f, &o) {
        Ok(r) => r,
        Err(e) => return fatal(e.to_string(), 2),
    };
    if as_json {
        check_json(&f, &path, &r, out);
    } else {
        check_text(&f, &path, &r, all || model.is_some(), model.is_some(), out);
    }
    if fail && r.count(Level::Error) > 0 {
        9
    } else {
        0
    }
}

fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// The first line of a header field, shortened.
fn first_line(s: &str) -> String {
    let l = s.lines().next().unwrap_or("").trim();
    let mut o: String = l.chars().take(70).collect();
    if o.len() < l.len() || s.lines().nth(1).is_some() {
        o.push_str(" ...");
    }
    o
}

fn volts(m: &Model) -> String {
    let v = m.voltage_range.or(m.pullup_reference);
    let v = v.or(m.power_clamp_reference);
    v.map_or_else(|| "?".into(), |v| format!("{} V", v[0]))
}

/// What a model has besides its I/V tables.
fn extras(m: &Model) -> Vec<String> {
    let mut o = vec![];
    if m.model_type.is_some_and(|t| t.drives()) {
        o.push(match m.waveforms.len() {
            0 if m.ramp.is_some() => "ramp only".into(),
            0 => "no edges".into(),
            n => plural(n, "waveform"),
        });
    }
    if m.waveforms.iter().any(|w| w.composite.is_some()) {
        o.push("supply current".into());
    }
    if m.isso_pu.is_some() || m.isso_pd.is_some() {
        o.push("supply droop".into());
    }
    for s in &m.submodels {
        o.push(format!("submodel {}", s.name));
    }
    for u in &m.unsupported {
        o.push(format!("[{}] not supported", u.what));
    }
    if m.notes.iter().any(|n| n.level == Level::Error) {
        o.push("unreadable (see ibis check)".into());
    }
    o
}

fn type_name(m: &Model) -> &'static str {
    m.model_type.map_or("?", |t| t.name())
}

fn list_text(f: &Ibis, path: &str, out: &mut String) {
    let h = &f.header;
    let _ = writeln!(out, "{path}: IBIS {}", h.version);
    for (k, v) in [
        ("file name", &h.file_name),
        ("revision", &h.file_rev),
        ("date", &h.date),
        ("source", &h.source),
        ("notes", &h.notes),
        ("disclaimer", &h.disclaimer),
        ("copyright", &h.copyright),
    ] {
        if !v.is_empty() {
            let _ = writeln!(out, "  {k:<11} {}", first_line(v));
        }
    }
    for n in &f.components {
        let Ok(c) = f.component(&n.name) else {
            continue;
        };
        let signals = c.pins.iter().filter(|p| p.kind == PinKind::Signal).count();
        let _ = writeln!(
            out,
            "\ncomponent {} ({}): {}, {signals} of them signals",
            c.name,
            first_line(&c.manufacturer),
            plural(c.pins.len(), "pin")
        );
        if let Some((p, _)) = &c.package_model {
            let _ = writeln!(out, "  package model {p}");
        }
        let w = c
            .pins
            .iter()
            .map(|p| p.name.chars().count())
            .max()
            .unwrap_or(0);
        let s = c
            .pins
            .iter()
            .map(|p| p.signal.chars().count())
            .max()
            .unwrap_or(0);
        for p in c.pins.iter().filter(|p| p.kind == PinKind::Signal) {
            let pair = c.diff.iter().find(|d| d.pin == p.name);
            let pair = pair.map_or(String::new(), |d| format!("  (pair with {})", d.inv_pin));
            let _ = writeln!(out, "  {:<w$}  {:<s$}  {}{pair}", p.name, p.signal, p.model);
        }
        for (bus, side, pins) in buses(&c) {
            let _ = writeln!(out, "  {side} bus {bus}: {}", pins.join(" "));
        }
    }
    for n in &f.selectors {
        let Ok(s) = f.selector(&n.name) else { continue };
        let _ = writeln!(out, "\nmodel selector {}", s.name);
        let w = s
            .choices
            .iter()
            .map(|c| c.model.chars().count())
            .max()
            .unwrap_or(0);
        for c in &s.choices {
            let _ = writeln!(out, "  {:<w$}  {}", c.model, c.description);
        }
    }
    if !f.models.is_empty() {
        let _ = writeln!(out, "\nmodels");
    }
    let w = f
        .models
        .iter()
        .map(|m| m.name.chars().count())
        .max()
        .unwrap_or(0);
    for n in &f.models {
        // a name that is given twice cannot be read by name
        let Ok(m) = f.model(&n.name) else {
            let _ = writeln!(out, "  {:<w$}  defined more than once", n.name);
            continue;
        };
        let _ = writeln!(
            out,
            "  {:<w$}  {:<15} {:>7}  {}",
            m.name,
            type_name(&m),
            volts(&m),
            extras(&m).join(", ")
        );
    }
    for n in &f.packages {
        let Ok(p) = f.package_model(&n.name) else {
            continue;
        };
        let _ = writeln!(
            out,
            "\npackage model {}: {}",
            p.name,
            plural(p.pins.len(), "pin")
        );
    }
}

/// `[Pin Mapping]`: the buses in the order of the file, `supply` or `ground`, and their pins.
fn buses(c: &Component) -> Vec<(&str, &'static str, Vec<&str>)> {
    let mut v: Vec<(&str, &'static str, Vec<&str>)> = vec![];
    for m in &c.mapping {
        for (side, bus) in [
            ("supply", &m.pullup),
            ("supply", &m.power_clamp),
            ("ground", &m.pulldown),
            ("ground", &m.gnd_clamp),
        ] {
            let Some(bus) = bus else { continue };
            let k = v.iter().position(|b| b.0 == bus && b.1 == side);
            let k = k.unwrap_or_else(|| {
                v.push((bus, side, vec![]));
                v.len() - 1
            });
            if v[k].2.last() != Some(&&*m.pin) {
                v[k].2.push(&m.pin);
            }
        }
    }
    v
}

fn list_json(f: &Ibis, path: &str, out: &mut String) {
    let h = &f.header;
    let header = Obj::new()
        .str("version", &h.version)
        .str("file_name", &h.file_name)
        .str("file_rev", &h.file_rev)
        .str("date", &h.date)
        .str("source", &h.source)
        .str("notes", &h.notes)
        .str("disclaimer", &h.disclaimer)
        .str("copyright", &h.copyright)
        .finish();
    let names = |v: Vec<String>| json::arr(v.iter().map(|s| json::str(s)));
    let tri = |v: Option<[f64; 3]>| v.map_or("null".into(), |v| json::arr(v.map(json::num)));
    let components = f
        .components
        .iter()
        .filter_map(|n| f.component(&n.name).ok());
    let components = components.map(|c| {
        let pins = c.pins.iter().map(|p| {
            Obj::new()
                .str("name", &p.name)
                .str("signal", &p.signal)
                .str("model", &p.model)
                .num("r", p.r)
                .num("l", p.l)
                .num("c", p.c)
                .finish()
        });
        let pairs = c.diff.iter().map(|d| {
            Obj::new()
                .str("pin", &d.pin)
                .str("inv_pin", &d.inv_pin)
                .num("vdiff", d.vdiff)
                .raw("tdelay", tri(Some(d.tdelay)))
                .finish()
        });
        let rails = buses(&c).into_iter().map(|(bus, side, pins)| {
            Obj::new()
                .str("name", bus)
                .str("side", side)
                .raw("pins", names(pins.into_iter().map(String::from).collect()))
                .finish()
        });
        let rails: Vec<String> = rails.collect();
        Obj::new()
            .str("name", &c.name)
            .int("line", c.line)
            .str("manufacturer", &c.manufacturer)
            .raw("r_pkg", tri(c.package[0]))
            .raw("l_pkg", tri(c.package[1]))
            .raw("c_pkg", tri(c.package[2]))
            .opt_str(
                "package_model",
                c.package_model.as_ref().map(|p| p.0.as_str()),
            )
            .raw("pins", json::arr(pins))
            .raw("diff_pins", json::arr(pairs))
            .raw("supply_buses", json::arr(rails))
            .finish()
    });
    let selectors = f.selectors.iter().filter_map(|n| f.selector(&n.name).ok());
    let selectors = selectors.map(|s| {
        let v = s.choices.iter().map(|c| {
            Obj::new()
                .str("model", &c.model)
                .str("description", &c.description)
                .finish()
        });
        Obj::new()
            .str("name", &s.name)
            .int("line", s.line)
            .raw("choices", json::arr(v))
            .finish()
    });
    let models = f.models.iter().filter_map(|n| f.model(&n.name).ok());
    let models = models.map(|m| {
        let subs = m.submodels.iter().map(|s| s.name.clone()).collect();
        let no = m.unsupported.iter().map(|s| s.what.clone()).collect();
        Obj::new()
            .str("name", &m.name)
            .int("line", m.line)
            .str("type", type_name(&m))
            .raw("supply", tri(m.voltage_range.or(m.pullup_reference)))
            .raw("c_comp", tri(m.c_comp[0]))
            .int("waveforms", m.waveforms.len())
            .bool("ramp", m.ramp.is_some())
            .bool(
                "composite_current",
                m.waveforms.iter().any(|w| w.composite.is_some()),
            )
            .bool("isso", m.isso_pu.is_some() || m.isso_pd.is_some())
            .raw("submodels", names(subs))
            .raw("unsupported", names(no))
            .bool("readable", m.notes.iter().all(|n| n.level != Level::Error))
            .finish()
    });
    let doc = Obj::new()
        .str("format", "fastspice-ibis-1")
        .str("kind", "list")
        .str("file", path)
        .raw("header", header)
        .raw("components", json::arr(components))
        .raw("selectors", json::arr(selectors))
        .raw("models", json::arr(models))
        .raw(
            "package_models",
            names(f.packages.iter().map(|p| p.name.clone()).collect()),
        )
        .finish();
    out.push_str(&doc);
    out.push('\n');
}

/// Two tables, each as columns separated by blanks: for plotting.
fn edges_text(path: &str, p: &IbisPart, d: &Drive, out: &mut String) {
    let _ = writeln!(
        out,
        "# {path}: model {}, corner {}",
        p.name,
        p.corner.name()
    );
    for (name, t) in [("rising", &d.rise), ("falling", &d.fall)] {
        let _ = writeln!(out, "# {name} edge ({}): time ku kd", method(t.method));
        for (k, x) in t.t.iter().enumerate() {
            let _ = writeln!(out, "{x:e} {:e} {:e}", t.ku[k], t.kd[k]);
        }
        out.push('\n');
    }
    if let Some(s) = &p.supply_current {
        for (name, c) in [("rising", &s.rise), ("falling", &s.fall)] {
            let _ = writeln!(out, "# {name} edge: time, pre-driver current of the supply");
            for (t, i) in c.t.iter().zip(&c.i) {
                let _ = writeln!(out, "{t:e} {i:e}");
            }
            out.push('\n');
        }
    }
}

fn edges_json(path: &str, p: &IbisPart, d: &Drive, out: &mut String) {
    let nums = |v: &[f64]| json::arr(v.iter().map(|x| json::num(*x)));
    let edge = |t: &KTable, c: Option<&Curve>| {
        let o = Obj::new()
            .str("method", method(t.method))
            .raw("t", nums(&t.t))
            .raw("ku", nums(&t.ku))
            .raw("kd", nums(&t.kd));
        match c {
            Some(c) => o.raw("supply_t", nums(&c.t)).raw("supply_i", nums(&c.i)),
            None => o,
        }
        .finish()
    };
    let s = p.supply_current.as_ref();
    let doc = Obj::new()
        .str("format", "fastspice-ibis-1")
        .str("kind", "edges")
        .str("file", path)
        .str("model", &p.name)
        .str("corner", p.corner.name())
        .num("c_comp", p.c_comp.total())
        .num("supply", p.supplies.pullup)
        .num("ground", p.supplies.pulldown)
        .raw("rising", edge(&d.rise, s.map(|s| &s.rise)))
        .raw("falling", edge(&d.fall, s.map(|s| &s.fall)))
        .finish();
    out.push_str(&doc);
    out.push('\n');
}

fn method(m: Method) -> &'static str {
    match m {
        Method::TwoWaveforms => "two waveforms",
        Method::OneWaveform => "one waveform",
        Method::OneSided => "one waveform, one-sided driver",
        Method::Ramp => "ramp",
    }
}

/// The supply that decides whether a waveform has a swing worth judging.
fn supply(f: &Ibis, model: &str, c: Corner) -> f64 {
    let m = f.model(model).ok();
    let v = m.and_then(|m| m.voltage_range.or(m.pullup_reference));
    v.map_or(0.0, |v| c.of(&v).abs())
}

/// Median, 95 % and largest value.
fn spread(mut v: Vec<f64>) -> Option<[f64; 3]> {
    v.sort_by(f64::total_cmp);
    let at = |p: usize| v[(v.len() - 1) * p / 100];
    (!v.is_empty()).then(|| [at(50), at(95), at(100)])
}

fn check_text(f: &Ibis, path: &str, r: &Report, all: bool, waves: bool, out: &mut String) {
    let _ = writeln!(
        out,
        "{path}: IBIS {}, {} checked in 3 corners, {} unusable",
        f.header.version,
        plural(r.models, "model"),
        r.unusable
    );
    for level in [Level::Error, Level::Warning, Level::Notice] {
        let mut kinds: Vec<&str> = vec![];
        for n in r.notes.iter().filter(|n| n.level == level) {
            if !kinds.contains(&n.code) {
                kinds.push(n.code);
            }
        }
        for k in kinds {
            let v: Vec<_> = r
                .notes
                .iter()
                .filter(|n| n.level == level && n.code == k)
                .collect();
            let show = if all { v.len() } else { v.len().min(FIRST) };
            for n in &v[..show] {
                let at = if n.line > 0 {
                    format!("line {}: ", n.line)
                } else {
                    String::new()
                };
                let on = if n.subject.is_empty() {
                    String::new()
                } else {
                    format!("{}: ", n.subject)
                };
                let _ = writeln!(out, "{}: {at}{on}{} [{k}]", level.name(), n.msg);
            }
            if show < v.len() {
                let more = v.len() - show;
                let _ = writeln!(
                    out,
                    "{}: {more} more of this kind [{k}] (--all)",
                    level.name()
                );
            }
        }
    }
    if waves {
        for e in &r.extractions {
            let _ = writeln!(
                out,
                "{} {}: rising edge from {}, falling from {}; ku {:.3} to {:.3}, kd {:.3} to {:.3}",
                e.model,
                e.corner.name(),
                method(e.method[0]),
                method(e.method[1]),
                e.range[0].0,
                e.range[0].1,
                e.range[1].0,
                e.range[1].1
            );
            for q in &e.fits {
                let _ = writeln!(
                    out,
                    "  {} waveform in line {} ({}): error {:.2} % of {:.4} V",
                    if q.rising { "rising" } else { "falling" },
                    q.line,
                    if q.used { "used" } else { "not used" },
                    100.0 * q.part,
                    q.swing
                );
            }
        }
    }
    for (used, what) in [
        (true, "waveforms used for the solution"),
        (false, "other waveforms"),
    ] {
        let v: Vec<f64> = judged(f, &r.extractions, used);
        let n = v.len();
        if let Some([a, b, c]) = spread(v) {
            let _ = writeln!(
                out,
                "replay of {n} {what}: error median {:.2} %, 95 % below {:.2} %, largest {:.2} % \
                 of the swing",
                100.0 * a,
                100.0 * b,
                100.0 * c
            );
        }
    }
    let _ = writeln!(
        out,
        "{}, {}, {}",
        plural(r.count(Level::Error), "error"),
        plural(r.count(Level::Warning), "warning"),
        plural(r.count(Level::Notice), "notice")
    );
}

/// Replay errors of all waveforms with a swing.
fn judged(f: &Ibis, e: &[Extraction], used: bool) -> Vec<f64> {
    let mut o = vec![];
    let mut last = (String::new(), [0.0; 3]);
    for e in e {
        if last.0 != e.model {
            last = (e.model.clone(), Corner::ALL.map(|c| supply(f, &e.model, c)));
        }
        let least = MIN_SWING * last.1[e.corner as usize];
        let v = e.fits.iter().filter(|q| q.used == used && q.swing > least);
        o.extend(v.map(|q| q.part));
    }
    o
}

fn check_json(f: &Ibis, path: &str, r: &Report, out: &mut String) {
    let notes = r.notes.iter().map(|n| {
        Obj::new()
            .str("level", n.level.name())
            .str("code", n.code)
            .int("line", n.line)
            .str("subject", &n.subject)
            .str("message", &n.msg)
            .finish()
    });
    let pair = |v: (f64, f64)| json::arr([json::num(v.0), json::num(v.1)]);
    let ex = r.extractions.iter().map(|e| {
        let fits = e.fits.iter().map(|q| {
            Obj::new()
                .int("line", q.line)
                .bool("rising", q.rising)
                .bool("used", q.used)
                .num("error", q.part)
                .num("error_v", q.volts)
                .num("swing_v", q.swing)
                .raw("dc_v", pair((q.dc[0], q.dc[1])))
                .finish()
        });
        Obj::new()
            .str("model", &e.model)
            .str("corner", e.corner.name())
            .str("rising_from", method(e.method[0]))
            .str("falling_from", method(e.method[1]))
            .raw("ku", pair(e.range[0]))
            .raw("kd", pair(e.range[1]))
            .num("end_correction", e.end_error)
            .raw("waveforms", json::arr(fits))
            .finish()
    });
    let doc = Obj::new()
        .str("format", "fastspice-ibis-1")
        .str("kind", "check")
        .str("file", path)
        .str("version", &f.header.version)
        .int("models", r.models)
        .int("unusable", r.unusable)
        .int("errors", r.count(Level::Error))
        .int("warnings", r.count(Level::Warning))
        .int("notices", r.count(Level::Notice))
        .raw("findings", json::arr(notes))
        .raw("extractions", json::arr(ex))
        .finish();
    out.push_str(&doc);
    out.push('\n');
}
