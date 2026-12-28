//! What in a file contradicts itself. Every finding has a line and numbers; nothing is changed.
//!
//! The checks compare the parts of a model that describe the same thing: waveforms against I/V
//! tables, waveforms against each other, ISSO and composite current against I/V tables, `[Ramp]`
//! against the DC levels, pins against models. That a file is consistent does not prove that it
//! describes the real part.

use crate::data::*;
use crate::index::{Kind, similar};
use crate::keyword::Class;
use crate::ktab::{DC_NOTICE, Method, ramp_levels};
use crate::parse::UNUSED;
use crate::part::{IbisPart, PartOptions};
use crate::replay::Fit;
use crate::{Ibis, Level, Note, fmax, fmin};
use std::collections::{BTreeMap, BTreeSet};

/// Replay errors above this part of the swing are reported (waveforms used for the solution).
pub const REPLAY_NOTICE: f64 = 0.02;
/// The same for waveforms that were not used.
pub const UNUSED_NOTICE: f64 = 0.05;
/// A waveform with less swing than this part of the supply is not judged.
pub const MIN_SWING: f64 = 1e-3;
/// Couplings with the wrong sign up to this part of the pins' own capacitance are noise.
const NOISE: f64 = 1e-2;

#[derive(Clone, Debug, Default)]
pub struct CheckOptions {
    /// Only this model (and what it uses); otherwise the whole file.
    pub model: Option<String>,
}

/// Extraction and replay of one model in one corner.
#[derive(Clone, Debug)]
pub struct Extraction {
    pub model: String,
    pub corner: Corner,
    pub method: [Method; 2],
    /// Smallest and largest ku and kd.
    pub range: [(f64, f64); 2],
    /// Largest correction of an end value of ku or kd.
    pub end_error: f64,
    pub fits: Vec<Fit>,
}

impl Extraction {
    /// Largest replay error as part of the swing; `None` if no such waveform can be judged.
    pub fn worst(&self, used: bool, supply: f64) -> Option<f64> {
        let f = self
            .fits
            .iter()
            .filter(|f| f.used == used && f.swing > MIN_SWING * supply);
        f.map(|f| f.part).reduce(fmax)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    /// In file order within each group: file, components, selectors, models, package models.
    pub notes: Vec<Note>,
    pub extractions: Vec<Extraction>,
    /// Models read, and those that cannot be used in at least one corner.
    pub models: usize,
    pub unusable: usize,
}

impl Report {
    pub fn count(&self, l: Level) -> usize {
        self.notes.iter().filter(|n| n.level == l).count()
    }
}

struct Checker<'a> {
    f: &'a Ibis,
    out: Report,
}

/// Checks a file, or one of its models. An error only for a model name that does not exist.
pub fn check(f: &Ibis, o: &CheckOptions) -> Result<Report, crate::Error> {
    let mut c = Checker {
        f,
        out: Report::default(),
    };
    match &o.model {
        Some(m) => {
            let m = f.model(m)?;
            c.model(&m);
        }
        None => {
            c.file();
            for n in &f.components {
                c.component(&f.read_component(n));
            }
            c.selectors();
            for n in &f.models {
                let mut m = f.read_model(n, false);
                // said once for the file
                m.notes.retain(|n| n.code != UNUSED);
                c.model(&m);
            }
            c.unused_submodels();
            for n in &f.packages {
                c.package(&f.read_package(n));
            }
        }
    }
    Ok(c.out)
}

fn percent(x: f64) -> String {
    format!("{:.1} %", 100.0 * x)
}

impl Checker<'_> {
    fn note(&mut self, level: Level, code: &'static str, line: usize, on: &str, msg: String) {
        self.out.notes.push(Note {
            level,
            code,
            line,
            subject: on.into(),
            msg,
        });
    }

    fn file(&mut self) {
        self.out.notes.extend(self.f.notes.iter().cloned());
        for k in &self.f.keywords {
            let what = match k.class {
                Class::Unused => {
                    let msg = format!(
                        "[{}] is not used ({} times): what contains it is simulated without it",
                        k.keyword, k.count
                    );
                    if !k.keyword.starts_with("end ") {
                        self.note(Level::Notice, UNUSED, k.first_line, "", msg);
                    }
                    continue;
                }
                Class::Declined => "is not supported",
                Class::Unknown => "is no keyword of the format",
                _ => continue,
            };
            if k.keyword.starts_with("end ") {
                continue;
            }
            let msg = format!(
                "[{}] {what} ({} times): what contains it is declined, the rest of the file is \
                 usable",
                k.keyword, k.count
            );
            self.note(Level::Notice, "keyword", k.first_line, "", msg);
        }
        // the version is not used for reading; a wrong one tells that nobody checked the file
        let version = self
            .f
            .header
            .version
            .split_whitespace()
            .next()
            .unwrap_or("");
        let v = version.parse::<f64>().ok();
        if v.is_none() {
            let msg = format!("[IBIS Ver] '{version}' is not a number");
            self.note(Level::Warning, "version", 1, "", msg);
        }
        for (key, since) in [
            ("composite current", 5.0),
            ("isso pu", 5.0),
            ("isso pd", 5.0),
            ("initial delay", 6.1),
        ] {
            let k = self.f.keywords.iter().find(|k| k.keyword == key);
            if let (Some(k), Some(v)) = (k, v)
                && v < since
            {
                let msg = format!(
                    "[IBIS Ver] is {version}, but [{key}] exists since {since:.1}; it is used"
                );
                self.note(Level::Notice, "version", k.first_line, "", msg);
            }
        }
    }

    /// Model or selector `name`; otherwise what is wrong with it.
    fn resolve(&self, name: &str) -> Result<(), String> {
        if self.f.has(Kind::Model, name) || self.f.has(Kind::Selector, name) {
            return Ok(());
        }
        let all = self.f.models.iter().chain(&self.f.selectors);
        Err(match similar(name, all.map(|n| n.name.as_str())).first() {
            Some(s) => format!("'{name}' is no model and no model selector (similar: {s})"),
            None => format!("'{name}' is no model and no model selector"),
        })
    }

    fn component(&mut self, c: &Component) {
        let on = format!("component {}", c.name);
        self.out.notes.extend(c.notes.iter().cloned());
        for u in &c.unsupported {
            let msg = format!("[{}]: pins that need it are declined", u.what);
            self.note(Level::Warning, "unsupported", u.line, &on, msg);
        }
        let mut missing: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
        for p in c.pins.iter().filter(|p| p.kind == PinKind::Signal) {
            let e = missing.entry(&p.model).or_insert((p.line, 0));
            e.1 += 1;
        }
        for (name, (line, n)) in missing {
            if let Err(e) = self.resolve(name) {
                let msg = format!("{n} pins cannot be used: {e}");
                self.note(Level::Error, "pin-model", line, &on, msg);
            }
        }
        if let Some((name, line)) = &c.package_model
            && !self.f.has(Kind::Package, name)
        {
            let msg = format!(
                "[Package Model] {name} is not in this file (a separate .pkg file?). A run looks for \
                 it in the .pkg files next to this file"
            );
            self.note(Level::Warning, "package-model", *line, &on, msg);
        }
        let known: BTreeSet<&str> = c.pins.iter().map(|p| p.name.as_str()).collect();
        let pairs = c.diff.iter().flat_map(|d| {
            [
                (&d.pin, d.line, "Diff Pin"),
                (&d.inv_pin, d.line, "Diff Pin"),
            ]
        });
        let maps = c.mapping.iter().map(|m| (&m.pin, m.line, "Pin Mapping"));
        for (pin, line, k) in pairs.chain(maps) {
            if !known.contains(pin.as_str()) {
                let msg = format!("[{k}]: there is no pin {pin}");
                self.note(Level::Error, "pin", line, &on, msg);
            }
        }
        if !c.mapping.is_empty() {
            let mapped: BTreeSet<&str> = c.mapping.iter().map(|m| m.pin.as_str()).collect();
            let open = c
                .pins
                .iter()
                .filter(|p| p.kind == PinKind::Signal && !mapped.contains(p.name.as_str()));
            let n = open.count();
            if n > 0 {
                let msg = format!("[Pin Mapping] says nothing about {n} signal pins");
                self.note(Level::Warning, "pin-mapping", c.mapping[0].line, &on, msg);
            }
        }
        if let Some(s) = c.series.first() {
            let msg = format!(
                "[Series Pin Mapping]: {} elements between pins are not simulated; these pins are \
                 declined",
                c.series.len()
            );
            self.note(Level::Warning, "series-pins", s.line, &on, msg);
        }
    }

    fn selectors(&mut self) {
        let mut open = (0, 0);
        for n in &self.f.selectors {
            let s = self.f.read_selector(n);
            let on = format!("model selector {}", s.name);
            for c in &s.choices {
                if !self.f.has(Kind::Model, &c.model) {
                    let near = similar(&c.model, self.f.models.iter().map(|m| m.name.as_str()));
                    let hint = near
                        .first()
                        .map_or(String::new(), |n| format!(" (similar: {n})"));
                    let msg = format!("there is no model {}{hint}", c.model);
                    self.note(Level::Error, "selector", c.line, &on, msg);
                }
            }
            if s.choices.is_empty() {
                self.note(
                    Level::Error,
                    "selector",
                    s.line,
                    &on,
                    "no models are listed".into(),
                );
            }
            if s.choices.len() > 1 {
                open = (open.0 + 1, if open.1 == 0 { s.line } else { open.1 });
            }
        }
        if open.0 > 0 {
            let msg = format!(
                "{} model selectors have several choices (drive strength, termination): a run must \
                 name one, the first is not taken silently",
                open.0
            );
            self.note(Level::Notice, "selector", open.1, "", msg);
        }
        // sorted by size, not by corner ("C Comp Corner")
        let differs = |m: &Model| {
            let min_max = m
                .c_comp
                .iter()
                .flatten()
                .any(|c| c[1] != c[2] && !c[1].is_nan());
            min_max && m.c_comp_corner.iter().all(Option::is_none)
        };
        let v: Vec<usize> = self
            .f
            .models
            .iter()
            .map(|n| self.f.read_model(n, false))
            .filter(differs)
            .map(|m| m.line)
            .collect();
        if let Some(line) = v.first() {
            let msg = format!(
                "in {} models C_comp min and max are the smallest and largest value and may belong \
                 to the other corner; the extraction and the run use the same value, so the effect \
                 is small",
                v.len()
            );
            self.note(Level::Notice, "c-comp-order", *line, "", msg);
        }
    }

    fn unused_submodels(&mut self) {
        let mut used = BTreeSet::new();
        for n in &self.f.models {
            used.extend(
                self.f
                    .read_model(n, false)
                    .submodels
                    .into_iter()
                    .map(|s| s.name),
            );
        }
        for n in self.f.submodels.iter().filter(|n| !used.contains(&n.name)) {
            let on = format!("submodel {}", n.name);
            self.note(
                Level::Notice,
                "submodel",
                n.line,
                &on,
                "no model uses it".into(),
            );
        }
    }

    fn package(&mut self, p: &PackageModel) {
        let on = format!("package model {}", p.name);
        self.out.notes.extend(p.notes.iter().cloned());
        for u in &p.unsupported {
            let msg = format!(
                "[{}] is not supported: the package model is declined",
                u.what
            );
            self.note(Level::Warning, "unsupported", u.line, &on, msg);
        }
        // conditions of a passive network ("RLC Matrix Notes")
        for (m, what) in [
            (&p.r, "Resistance"),
            (&p.l, "Inductance"),
            (&p.c, "Capacitance"),
        ] {
            let Some(m) = m else { continue };
            let diag: Vec<f64> = (0..p.pins.len()).map(|i| m.get(i, i)).collect();
            let mut sum = vec![0.0; diag.len()];
            let mut over = None;
            for &(i, j, v) in m.entries.iter().filter(|e| e.0 != e.1) {
                sum[i] += v.abs();
                sum[j] += v.abs();
                // a mutual inductance may be larger than the smaller of its two inductances
                let small = match what {
                    "Capacitance" => v.abs() >= diag[i] || v.abs() >= diag[j],
                    "Inductance" => v * v >= diag[i] * diag[j],
                    _ => v * v > diag[i] * diag[j],
                };
                if over.is_none() && v != 0.0 && small {
                    over = Some((i, j, v));
                }
            }
            if let Some(i) = diag.iter().position(|d| !(*d >= 0.0)) {
                let msg = format!(
                    "[{what} Matrix]: the diagonal of pin {} is negative",
                    p.pins[i]
                );
                self.note(Level::Error, "matrix", m.line, &on, msg);
            }
            if let Some((i, j, v)) = over {
                let msg = format!(
                    "[{what} Matrix]: the coupling {v:e} of pins {} and {} is not smaller than \
                     their own values: not passive",
                    p.pins[i], p.pins[j]
                );
                self.note(Level::Error, "matrix", m.line, &on, msg);
            }
            let at = match what {
                "Capacitance" => None,
                _ if over.is_some() => None,
                _ => m.indefinite_at(p.pins.len(), what == "Resistance"),
            };
            if let Some(i) = at {
                let msg = format!(
                    "[{what} Matrix] is not positive definite (pin {}): not passive",
                    p.pins[i]
                );
                self.note(Level::Error, "matrix", m.line, &on, msg);
            }
            // rounding of the text allows a little
            let weak = (0..diag.len())
                .filter(|&i| sum[i] > diag[i] * 1.000_001)
                .count();
            if what == "Capacitance" && weak > 0 {
                let msg = format!(
                    "[Capacitance Matrix]: {weak} rows are not diagonally dominant (negative \
                     capacitance to ground)"
                );
                self.note(Level::Warning, "matrix", m.line, &on, msg);
            }
            let plus = || m.entries.iter().filter(|e| e.0 != e.1 && e.2 > 0.0);
            if what == "Capacitance"
                && let Some(e) = plus().next()
            {
                let part = |e: &(usize, usize, f64)| e.2 / fmin(diag[e.0], diag[e.1]).abs();
                let most = plus().fold(0.0, |a, e| fmax(a, part(e)));
                let n = plus().count();
                let (level, msg) = if most > NOISE {
                    let msg = format!(
                        "[Capacitance Matrix]: {n} couplings are positive, first pins {} and {}; \
                         the format asks for Maxwell's coefficients, which are negative",
                        p.pins[e.0], p.pins[e.1]
                    );
                    (Level::Error, msg)
                } else {
                    let msg = format!(
                        "[Capacitance Matrix]: {n} couplings are positive, at most {most:.1e} of \
                         the pins' own values: noise of the field solver"
                    );
                    (Level::Notice, msg)
                };
                self.note(level, "matrix", m.line, &on, msg);
            }
        }
    }

    fn model(&mut self, m: &Model) {
        self.out.models += 1;
        let on = format!("model {}", m.name);
        for u in &m.unsupported {
            let what = match u.class {
                Class::Unknown => "is unknown in a model",
                _ => "is not supported",
            };
            let msg = format!("'{}' {what}: a run with this model is declined", u.what);
            self.note(Level::Warning, "unsupported", u.line, &on, msg);
        }
        if m.notes.iter().any(|n| n.level == Level::Error) {
            self.out.notes.extend(m.notes.iter().cloned());
            self.out.unusable += 1;
            return;
        }
        if m.model_type.is_some_and(ModelType::series) {
            self.out.notes.extend(m.notes.iter().cloned());
            return;
        }
        let mut parts = vec![];
        let mut notes: Vec<Note> = vec![];
        for c in Corner::ALL {
            match self.f.part_of(m, c, &PartOptions::default()) {
                Ok(mut p) => {
                    p.replay();
                    merge(&mut notes, &p.notes);
                    parts.push(p);
                }
                Err(e) => {
                    let n = Note {
                        level: Level::Error,
                        code: "model",
                        line: e.line,
                        subject: on.clone(),
                        msg: e.msg,
                    };
                    merge(&mut notes, &[n]);
                }
            }
        }
        if notes.iter().any(|n| n.level == Level::Error) {
            self.out.unusable += 1;
        }
        self.out.notes.append(&mut notes);
        if let Some(p) = parts.first() {
            self.submodels(&on, p);
        }
        self.supplies(&on, m);
        self.waveforms(&on, m, &parts);
        self.tables(&on, m, &parts);
        self.ramp(&on, m, &parts);
        self.composite(&on, m, &parts);
        for p in parts {
            let Some(d) = &p.drive else { continue };
            let ends =
                [&d.rise, &d.fall].map(|q| q.end_error.iter().fold(0.0, |a, e| fmax(a, e.abs())));
            self.out.extractions.push(Extraction {
                model: p.name.clone(),
                corner: p.corner,
                method: [d.rise.method, d.fall.method],
                range: d.range,
                end_error: fmax(ends[0], ends[1]),
                fits: p.fits,
            });
        }
    }

    fn supplies(&mut self, on: &str, m: &Model) {
        for (v, k) in [
            (&m.voltage_range, "Voltage Range"),
            (&m.pullup_reference, "Pullup Reference"),
            (&m.power_clamp_reference, "POWER Clamp Reference"),
        ] {
            if let Some(v) = v
                && (v[1] > v[0] || v[2] < v[0])
            {
                let msg = format!(
                    "[{k}] {} / {} / {} V is not in the order min <= typ <= max; min is the slow \
                     column, not the smallest value",
                    v[0], v[1], v[2]
                );
                self.note(Level::Notice, "supply-order", m.line, on, msg);
            }
        }
    }

    /// On-die termination that sits in a submodel is easy to miss: without it a simulation shows
    /// a plausible, too open eye.
    fn submodels(&mut self, on: &str, p: &IbisPart) {
        let when = |m: SubmodelMode| match m {
            SubmodelMode::All => "always active",
            SubmodelMode::Driving => "active only while the buffer drives",
            SubmodelMode::NonDriving if p.model_type.drives() => {
                "active only while the buffer does not drive (receiving or switched off)"
            }
            SubmodelMode::NonDriving => "active as this model never drives",
        };
        let s = p.supplies;
        for c in &p.static_clamps {
            let at = |v: f64| {
                let a = c
                    .power_clamp
                    .as_ref()
                    .map_or(0.0, |t| t.at(v - s.power_clamp).0);
                let b = c
                    .gnd_clamp
                    .as_ref()
                    .map_or(0.0, |t| t.at(v - s.gnd_clamp).0);
                a + b
            };
            let msg = format!(
                "submodel {} (static clamp) is {}. {}",
                c.name,
                when(c.mode),
                match termination(&at, s.gnd_clamp, s.power_clamp) {
                    Some((r, v)) => format!(
                        "It is an on-die termination of about {r:.0} ohm to {v:.2} V: a simulation \
                         that ignores submodels shows no termination here"
                    ),
                    None => "Between the supplies it carries little current: a clamp, not a \
                             termination"
                        .into(),
                }
            );
            self.note(Level::Notice, "submodel", c.line, on, msg);
        }
        for h in &p.holds {
            let off = match h.off_delay {
                Some(d) => format!("; it turns off {d:.3e} s after it turned on"),
                None => String::new(),
            };
            let msg = format!(
                "submodel {} (bus hold) is {}. The pad switches it: high above {} V, low below {} \
                 V{off}",
                h.name,
                when(h.mode),
                h.rise,
                h.fall
            );
            self.note(Level::Notice, "submodel", h.line, on, msg);
        }
        for c in &p.pulsed {
            let msg = format!(
                "submodel {} (pulsed {} clamp) is {}. A pad that {} through {} V starts its pulse",
                c.name,
                if c.power { "power" } else { "ground" },
                when(c.mode),
                if c.power { "rises" } else { "falls" },
                c.trigger
            );
            self.note(Level::Notice, "submodel", c.line, on, msg);
        }
        for t in &p.triggered {
            let msg = format!(
                "submodel {} (fall-back) is {}. It is not simulated: a run with this model is \
                 declined",
                t.submodel.name,
                when(t.mode)
            );
            self.note(Level::Warning, "submodel", t.submodel.line, on, msg);
        }
        if !p.model_type.drives() {
            let at = |v: f64| p.clamps_at(v).0;
            if let Some((r, v)) = termination(&at, s.gnd_clamp, s.power_clamp) {
                let msg = format!(
                    "the clamp tables contain a termination of about {r:.0} ohm to {v:.2} V"
                );
                self.note(Level::Notice, "termination", p.line, on, msg);
            }
        }
    }

    fn waveforms(&mut self, on: &str, m: &Model, parts: &[IbisPart]) {
        for w in &m.waveforms {
            let edge = if w.rising { "rising" } else { "falling" };
            // (part of the swing, corner, fit)
            let mut level: Option<(f64, Corner, Fit)> = None;
            let mut shape: Option<(f64, Corner, Fit)> = None;
            let mut typ = 0.0;
            for p in parts {
                let span = (p.supplies.pullup - p.supplies.pulldown).abs();
                let Some(f) = p.fits.iter().find(|f| f.line == w.line) else {
                    continue;
                };
                if !(f.swing > MIN_SWING * span) {
                    continue;
                }
                let dc = fmax(f.dc[0].abs(), f.dc[1].abs()) / f.swing;
                if p.corner == Corner::Typ {
                    typ = dc;
                }
                if level.is_none_or(|l| dc > l.0) {
                    level = Some((dc, p.corner, *f));
                }
                if shape.is_none_or(|s| f.part > s.0) {
                    shape = Some((f.part, p.corner, *f));
                }
                if f.failed > 0 {
                    let msg = format!("{} steps of the replay did not converge", f.failed);
                    self.note(Level::Warning, "replay", w.line, on, msg);
                }
            }
            let mut dc_off = false;
            if let Some((x, c, f)) = level
                && !(x <= DC_NOTICE)
            {
                dc_off = true;
                let guess = c != Corner::Typ
                    && w.v_fixture[c as usize].is_nan()
                    && w.v_fixture[0] != 0.0
                    && typ < 0.5 * x;
                let msg = format!(
                    "{edge} waveform ({}): the I/V tables settle {:+.4} V before and {:+.4} V after \
                     the edge away from it, up to {} of its swing. The settled levels of a run \
                     follow the I/V tables{}",
                    c.name(),
                    f.dc[0],
                    f.dc[1],
                    percent(x),
                    if f.dc[1].abs() > f.dc[0].abs() && f.drift > 0.05 * f.dc[1].abs() {
                        ". The waveform still moves at the end of the table: the table is too short"
                    } else if guess {
                        ". V_fixture is given for typ only and typ fits: V_fixture_min and \
                         V_fixture_max are probably missing"
                    } else {
                        ""
                    }
                );
                let code = if guess { "fixture-corner" } else { "dc-levels" };
                self.note(Level::Warning, code, w.line, on, msg);
            }
            if let Some((x, c, f)) = shape {
                if f.used && x > REPLAY_NOTICE && !dc_off {
                    let msg = format!(
                        "{edge} waveform ({}): replayed with an error of {}",
                        c.name(),
                        percent(x)
                    );
                    self.note(Level::Warning, "replay", w.line, on, msg);
                }
                if !f.used && x > UNUSED_NOTICE {
                    let msg = format!(
                        "{edge} waveform ({}): it was not needed for the switching functions and \
                         differs from them by {} of its swing. The speed of this driver depends on \
                         its load; a run is right only near the load of the waveforms used",
                        c.name(),
                        percent(x)
                    );
                    self.note(Level::Warning, "unused-waveform", w.line, on, msg);
                }
            }
        }
    }

    fn tables(&mut self, on: &str, m: &Model, parts: &[IbisPart]) {
        // current that falls while the pad voltage rises, in the sum the pad sees
        let states = [("high", 1.0, 0.0), ("low", 0.0, 1.0)];
        for (name, ku, kd) in states {
            let mut worst: Option<(f64, f64, f64, Corner)> = None;
            for p in parts.iter().filter(|p| p.drive.is_some()) {
                let (d, a, b) = drop_of(p, ku, kd);
                if d > 0.01 && worst.is_none_or(|w| d > w.0) {
                    worst = Some((d, a, b, p.corner));
                }
            }
            if let Some((d, a, b, c)) = worst {
                let msg = format!(
                    "output {name} ({}): the total current falls by {} of its largest value while \
                     the pad rises from {a:.3} V to {b:.3} V (negative resistance)",
                    c.name(),
                    percent(d)
                );
                self.note(Level::Notice, "iv-not-monotone", m.line, on, msg);
            }
        }
        let Some(p) = parts.first() else { return };
        // a body diode 1 V beyond the supply carries far more than the channel 1 V inside
        let s = p.supplies;
        let pd = |v: f64| p.pulldown_at(v).0.abs();
        let pu = |v: f64| p.pullup_at(v).0.abs();
        let cl = |v: f64| p.clamps_at(v).0.abs();
        for (t, x, y, k) in [
            (&m.pulldown, s.pulldown - 1.0, s.pulldown + 1.0, "Pulldown"),
            (&m.pullup, s.pullup + 1.0, s.pullup - 1.0, "Pullup"),
        ] {
            let Some(t) = t else { continue };
            if p.model_type.ecl() {
                continue;
            }
            let f: &dyn Fn(f64) -> f64 = if k == "Pullup" { &pu } else { &pd };
            if cl(x) > 0.0 && f(x) > cl(x) && f(x) > 3.0 * f(y) {
                let msg = format!(
                    "[{k}] carries {:.3e} A one volt beyond its supply, the clamps {:.3e} A: is the \
                     clamp current counted twice?",
                    f(x),
                    cl(x)
                );
                self.note(Level::Notice, "double-clamp", t.line, on, msg);
            }
        }
    }

    fn ramp(&mut self, on: &str, m: &Model, parts: &[IbisPart]) {
        let Some(r) = &m.ramp else {
            return;
        };
        for (rising, v) in [(true, &r.rise), (false, &r.fall)] {
            for p in parts.iter().filter(|p| p.drive.is_some()) {
                let dv = v[p.corner as usize].0;
                let (_, [a, z]) = ramp_levels(p, r.r_load, rising);
                let want = 0.6 * (z - a).abs();
                if (dv - want).abs() > 0.2 * want {
                    let msg = format!(
                        "[Ramp] {} edge ({}): dV is {dv:.4} V, 60 % of the swing of the I/V tables \
                         into {} ohm is {want:.4} V",
                        if rising { "rising" } else { "falling" },
                        p.corner.name(),
                        r.r_load
                    );
                    self.note(Level::Notice, "ramp", r.line, on, msg);
                    break;
                }
            }
        }
    }

    /// `[Composite Current]` before and after the edge against pull-up plus power clamp.
    fn composite(&mut self, on: &str, m: &Model, parts: &[IbisPart]) {
        let mut worst: Option<(f64, f64, f64, usize, Corner)> = None;
        for p in parts {
            let Some(d) = &p.drive else { continue };
            for (w, x) in m
                .waveforms
                .iter()
                .filter(|w| w.composite.is_some())
                .zip(&p.composite)
            {
                let Some(v) = p.waves.iter().find(|v| v.line == w.line) else {
                    continue;
                };
                let top = x.i.iter().fold(0.0, |a, i| fmax(a, i.abs()));
                for (last, high) in [(false, !w.rising), (true, w.rising)] {
                    let at = |t: &[f64]| if last { t[t.len() - 1] } else { t[0] };
                    let pad = at(&v.v);
                    let clamp = p.power_clamp.as_ref();
                    let clamp = clamp.map_or(0.0, |c| c.at(pad - p.supplies.power_clamp).0);
                    let model = -(d.settled(high).0 * p.pullup_at(pad).0 + clamp);
                    let diff = (at(&x.i) - model).abs() / top;
                    if diff > 0.1 && worst.is_none_or(|w| diff > w.0) {
                        worst = Some((diff, at(&x.i), model, x.line, p.corner));
                    }
                }
            }
        }
        if let Some((d, file, model, line, c)) = worst {
            let msg = format!(
                "[Composite Current] ({}): settled supply current {:.3} mA, pull-up and power clamp \
                 draw {:.3} mA: {} of the largest value",
                c.name(),
                1e3 * file,
                1e3 * model,
                percent(d)
            );
            self.note(Level::Notice, "composite", line, on, msg);
        }
    }
}

/// Adds the notes of one corner: the k-th note of a kind and line is the same finding as the k-th
/// one of an earlier corner.
fn merge(notes: &mut Vec<Note>, new: &[Note]) {
    const MORE: &str = " (similar in another corner)";
    let same = |a: &Note, b: &Note| a.code == b.code && a.line == b.line && a.level == b.level;
    let before = notes.len();
    for (i, n) in new.iter().enumerate() {
        let k = new[..i].iter().filter(|o| same(o, n)).count();
        match notes[..before].iter_mut().filter(|o| same(o, n)).nth(k) {
            Some(o) if o.msg == n.msg || o.msg.ends_with(MORE) => {}
            Some(o) => o.msg.push_str(MORE),
            None => notes.push(n.clone()),
        }
    }
}

/// Resistance and voltage of a straight line through the current at 1/4 and 3/4 of the supply, if
/// that is less than 2 kohm.
fn termination(i: &dyn Fn(f64) -> f64, lo: f64, hi: f64) -> Option<(f64, f64)> {
    let (a, b) = (lo + 0.25 * (hi - lo), lo + 0.75 * (hi - lo));
    let (x, y) = (i(a), i(b));
    let g = (y - x) / (b - a);
    (g > 1.0 / 2000.0).then(|| (1.0 / g, a - x / g))
}

/// Largest fall of the static current over a rising pad voltage, between one supply below ground
/// and one above the supply: part of the largest current, from, to.
fn drop_of(p: &IbisPart, ku: f64, kd: f64) -> (f64, f64, f64) {
    let s = p.supplies;
    let span = (s.pullup - s.pulldown).abs();
    let (lo, hi) = (
        fmin(s.pulldown, s.pullup) - span,
        fmax(s.pulldown, s.pullup) + span,
    );
    let low = if p.model_type.ecl() {
        s.pullup
    } else {
        s.pulldown
    };
    let mut v = vec![lo, hi];
    for (t, r) in [
        (&p.pullup, s.pullup),
        (&p.pulldown, low),
        (&p.power_clamp, s.power_clamp),
        (&p.gnd_clamp, s.gnd_clamp),
    ] {
        if let Some(t) = t {
            v.extend(t.x.iter().map(|x| x + r).filter(|x| *x > lo && *x < hi));
        }
    }
    v.sort_by(f64::total_cmp);
    let (mut top, mut peak, mut worst) = (0.0, (f64::NEG_INFINITY, lo), (0.0, lo, lo));
    for x in v {
        let i = p.current_at(x, ku, kd).0;
        top = fmax(top, i.abs());
        if i > peak.0 {
            peak = (i, x);
        }
        if peak.0 - i > worst.0 {
            worst = (peak.0 - i, peak.1, x);
        }
    }
    (
        if top > 0.0 { worst.0 / top } else { 0.0 },
        worst.1,
        worst.2,
    )
}
