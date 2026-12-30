//! `fastspice emc PLAN.toml --filter dcin`: an EMI filter from one switching run.
//!
//! * The run of the emission test gives voltage and current of the port at every harmonic,
//!   [`super::network`] the impedance of the board with its sources off; [`emifilter`] sizes one filter.
//! * It goes into a copy of the deck, and the test runs again with the whole circuit. Only that run
//!   gives a verdict. When it misses, the need goes up where it missed: [`RUNS`] such runs at most.

use std::fmt::Write as _;
use std::path::Path;

use fs_analysis::emifilter::{APART, Bounds, Damping, Filter, Miss, Point, Port, Stray};
use fs_analysis::json::{self, Obj};
use fs_analysis::noisepath::{Phasor, Window};
use fs_emi::limits::With;
use fs_emi::{LimitClass, limit_at};
use fs_front::typed::rewire::{Rewire, rewire};

use super::cmd::{save_deck, spectra};
use super::explain::{Ask, case};
use super::html::{esc, start};
use super::ideal::{CHOKE, COIL, capacitor};
use super::network::Network;
use super::plan::Plan;
use super::report::{Report, Word, eng};
use super::run::{self, Prepared, front, waves};
use super::spectrum::{Spectrum, svg};
use crate::study::StudyOptions;
use crate::study_file::{Data, exit, number};
use crate::tol::run::Failure;

/// Runs of the whole circuit with a filter.
const RUNS: usize = 3;
/// A run may miss the margin by this much (dB); the limit itself never.
const NEAR: f64 = 1.0;
/// Periods the lines are taken from, at most.
const PERIODS: usize = 10;
/// Here the capacitance between the wires of the board is read (Hz).
const LOW: f64 = 2e3;
/// In the second line of the files.
const MADE: &str = "made by fastspice emc --filter";
/// Less than this is no input capacitor (F).
const NONE: f64 = 1e-9;
/// Typical values of real parts; of a choke the low one, known from a winding of 28 mH.
const STRAY: Stray = Stray {
    esl: |c| capacitor(c).high,
    coil: COIL.high,
    choke: CHOKE.low,
};

/// `[filter.PORT]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Wish {
    pub port: String,
    /// dB below the limit.
    pub margin: f64,
    /// Largest values; Y capacitors go to `y_to`: `plane` or a node.
    pub most: Bounds,
    pub y_to: String,
    pub vin_min: Option<f64>,
}

impl Wish {
    pub fn new(port: &str) -> Wish {
        Wish {
            port: port.into(),
            margin: 6.0,
            most: Bounds {
                y: 0.0,
                l_max: f64::INFINITY,
                x_max: f64::INFINITY,
            },
            y_to: String::new(),
            vin_min: None,
        }
    }
}

/// A run of the whole circuit with a filter.
struct Tried {
    filter: Filter,
    damping: Option<Damping>,
    /// dB below the limit, calculated and in the run, and where.
    said: f64,
    word: Word,
    margin: Option<f64>,
    freq: Option<f64>,
    /// Why there is no reading.
    reason: String,
    /// Time to come to rest, when it is longer than that of the user.
    settle: Option<f64>,
    exit: i32,
}

pub struct Answer {
    port: String,
    test: String,
    wish: Wish,
    /// Of the board alone: dB below the limit, and where.
    before: (f64, f64),
    /// The port without a filter.
    input: Port,
    tried: Vec<Tried>,
    miss: Option<Miss>,
    /// Why one stage does not do.
    one: Option<Miss>,
    /// Of the last run, for the page.
    spectra: Vec<Spectrum>,
    /// Tests of the plan that did not run with the filter.
    others: Vec<String>,
    written: Vec<String>,
    /// What the user has to change in the plan by hand.
    by_hand: Option<String>,
}

fn usage(m: impl std::fmt::Display) -> Failure {
    Failure::new(exit::USAGE, format!("--filter: {m}"))
}

/// The deck with the filter at the port, and the plan for it.
fn with_filter(
    p: &Prepared,
    so: &StudyOptions,
    w: &Wish,
    f: &Filter,
) -> Result<(Vec<u8>, Plan), Failure> {
    let mut plan = p.plan.clone();
    let deck = plan.deck_path();
    let port = (plan.ports.iter_mut().find(|x| x.name == w.port))
        .ok_or_else(|| usage("the plan has no such port"))?;
    let (wire, ret) = (port.wires[0].clone(), port.ret.clone());
    let (line, back) = (format!("{wire}_emi"), format!("{ret}_emi"));
    let mut add = f.cards("emi_filter");
    let pe = match w.y_to.as_str() {
        "" | "plane" => "emi_pe",
        n => n,
    };
    let mid = (format!("{wire}_emi_mid"), format!("{ret}_emi_mid"));
    let mut from = (&line, &back);
    for k in 1..f.stages {
        let ((a, b), (c, d)) = (from, &mid);
        add.push(format!("Xemi{k} {a} {b} {c} {d} {pe} emi_filter"));
        from = (&mid.0, &mid.1);
    }
    let (a, b) = from;
    add.push(format!("Xemi {a} {b} {wire} {ret} {pe} emi_filter"));
    if pe == "emi_pe" {
        add.push("Remi_pe emi_pe 0 1g".into());
    }
    if w.y_to == "plane" {
        // the capacitors go to the plane, which is no node of the deck
        plan.strays.push((pe.into(), 10e-6));
    }
    let r = Rewire {
        outside: port.outside.clone().unwrap_or_default(),
        nodes: vec![(wire, line.clone()), (ret, back.clone())],
        add,
        ..Rewire::default()
    };
    (port.wires, port.ret) = (vec![line], back);
    let text = rewire(
        &deck,
        &front(so),
        &r,
        &format!("{MADE}: the deck with an EMI filter"),
    )
    .map_err(|e| usage(e.to_string()))?;
    let stem = Path::new(&p.plan.name)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    // beside the deck of the user, whose includes it has
    let to = Path::new(&plan.deck).with_file_name(format!("{stem}.filter.cir"));
    plan.deck = to.to_string_lossy().into();
    Ok((text, plan))
}

/// The user's plan with the things that change; `None`: it is not written that simply.
#[cfg_attr(target_family = "wasm", allow(unused_assignments))]
fn plan_text(text: &str, old: &Plan, new: &Plan, port: &str) -> Option<String> {
    let find = |p: &Plan| p.ports.iter().find(|x| x.name == port).cloned();
    let x = find(new)?;
    let pe = (new.strays.len() > old.strays.len())
        .then(|| new.strays.last())
        .flatten();
    let (mut table, mut placed) = (String::new(), false);
    let mut out = format!("# {} with an EMI filter\n# {MADE}\n", old.name);
    for l in text.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            table = t.split(']').next()?.trim_start_matches('[').trim().into();
        }
        // measured without the filter
        if table.starts_with("measured") || table == "fit" {
            continue;
        }
        let key = t.split('=').next().unwrap_or("").trim();
        let here = table == format!("port.{port}");
        match key {
            "deck" if table.is_empty() => {
                _ = writeln!(out, "deck = \"{}\"", new.deck);
                let longer = new.settle.filter(|_| new.settle != old.settle);
                longer
                    .iter()
                    .for_each(|s| _ = writeln!(out, "settle = {s:e}"));
            }
            "settle" if table.is_empty() && new.settle != old.settle => {}
            "wires" if here => {
                _ = writeln!(out, "wires = [\"{}\"]\nreturn = \"{}\"", x.wires[0], x.ret);
            }
            "return" if here => {}
            "strays" if table == "board" && pe.is_some() => {
                let (n, c) = pe?;
                let rest = t.split_once('{')?.1;
                _ = writeln!(out, "strays = {{ {n} = {c:e}, {rest}");
                placed = true;
            }
            _ => _ = writeln!(out, "{l}"),
        }
    }
    if let Some((n, c)) = pe.filter(|_| !placed) {
        let board = format!("[board]\nstrays = {{ {n} = {c:e} }}");
        out = out.replacen("[board]", &board, 1);
    }
    #[cfg(not(target_family = "wasm"))]
    {
        let read = Plan::parse(&out, &new.name, &new.dir).ok()?;
        let nodes = |p: &Plan| find(p).map(|x| (x.wires, x.ret));
        let mut a = [read.strays.clone(), new.strays.clone()];
        a.iter_mut().for_each(|s| s.sort_by(|a, b| a.0.cmp(&b.0)));
        (read.deck == new.deck
            && read.settle == new.settle
            && nodes(&read) == nodes(new)
            && a[0] == a[1])
            .then_some(out)
    }
    #[cfg(target_family = "wasm")]
    None
}

/// What the port is: from the run of the test.
fn port(
    p: &Prepared,
    so: &StudyOptions,
    w: &Wish,
) -> Result<(String, (f64, f64), Port, f64), Failure> {
    let own = p.plan.ports.iter().find(|x| x.name == w.port);
    let own = own.ok_or_else(|| usage("the plan has no such port"))?;
    if own.mains.is_some() {
        return Err(usage(
            "not for a mains port. Its bridge conducts for a part of the time, so the board has \
             no fixed impedance there",
        ));
    }
    let on_plane = p.plan.plane.is_some_and(|x| x.is_node_0()) && own.ret == "0";
    if own.wires.len() != 1 || own.alone() || on_plane {
        return Err(usage("needs one wire and a return, off the plane"));
    }
    let ask = Ask {
        port: w.port.clone(),
        freq: None,
        parts: None,
    };
    let v = ["V(emc_e1)", "V(emc_e2)", "V(emc_ref)"].map(String::from);
    let (test, c) = case(p, so, ("--filter", &ask), &v).map_err(|e| swings(p, so, w, e))?;
    let unit = &p.units[c.run.unit];
    let s = &c.spot;
    let keys = &p.plan.tests[unit.test].keys;
    let limits = match keys.get("limits").map(|n| &n.data) {
        Some(Data::Text(t)) => LimitClass::parse(t.trim()),
        _ => None,
    };
    let limits = limits.filter(|l| l.with() == With::Lisn);
    let limits = limits.ok_or_else(|| usage("only for limits with a V-network"))?;
    if s.several.is_some() {
        return Err(usage("the receiver sees several harmonics at once"));
    }
    let bad = |m: String| Failure::new(super::report::INCOMPLETE, format!("--filter: {m}"));
    let win = (2..=PERIODS)
        .rev()
        .find_map(|n| Window::last(&c.waves.t, s.period, n));
    let win = win.ok_or_else(|| bad("the run is shorter than two periods".into()))?;
    let col = |n: &str| {
        let y = c.waves.cols.iter().find(|c| c.0.eq_ignore_ascii_case(n));
        y.map(|c| c.1.clone())
            .ok_or_else(|| bad(format!("{n} is not recorded")))
    };
    let r = col("V(emc_ref)")?;
    let minus =
        |a: Vec<f64>, b: &[f64]| -> Vec<f64> { a.iter().zip(b).map(|(a, b)| a - b).collect() };
    let volts = [minus(col("V(emc_e1)")?, &r), minus(col("V(emc_e2)")?, &r)];
    let amps = [col("I(Vemc_a1)")?, col("I(Vemc_a2)")?];
    let (lo, hi) = limits.range();
    let top = keys.get("to").and_then(number);
    let hi = fs_spec::fmin(hi, top.unwrap_or(hi));
    let rate = 1.0 / s.period;
    let freqs: Vec<f64> = ((lo / rate).ceil() as u64..=(hi / rate * (1.0 + 1e-9)) as u64)
        .map(|k| k as f64 * rate)
        .collect();
    let cols = &c.waves.cols;
    let net =
        Network::new(c.circuit, &win, s.freq, cols, (Vec::new(), so.opts.spec)).map_err(bad)?;
    let z = net.port(true, &freqs, false).map_err(bad)?;
    let own = net.port(false, &freqs, false).map_err(bad)?;
    let mut points = Vec::new();
    for ((f, z), own) in freqs.iter().zip(z).zip(own) {
        let Some(l) = limit_at(limits, *f) else {
            continue;
        };
        let of = |y: &[Vec<f64>; 2]| [win.line(&y[0], *f), win.line(&y[1], *f)];
        let (v, i) = (of(&volts), of(&amps));
        // with nothing connected: V - Z I
        let open =
            [0, 1].map(|k: usize| v[k].minus(z[k][0].times(i[0])).minus(z[k][1].times(i[1])));
        let limit = fs_spec::fmin(l.qp, l.avg.unwrap_or(l.qp));
        points.push(Point {
            f: *f,
            z,
            open,
            net: own[0][0],
            target: limit - w.margin,
        });
    }
    let (u, i) = (
        win.mean(&volts[0]) - win.mean(&volts[1]),
        win.mean(&amps[0]),
    );
    let at = w.vin_min.map_or(1.0, |v| (v / u) * (v / u));
    let r_in = (u * i > 0.0).then_some(u / i * at);
    let low = net.port(true, &[LOW], true).map_err(bad)?[0];
    let between: Phasor = low[0][0].plus(low[1][1]).minus(low[0][1]).minus(low[1][0]);
    let size = between.size();
    let c_in = -between.im / (size * size) / (2.0 * std::f64::consts::PI * LOW);
    let limit = fs_spec::fmin(s.average_limit.unwrap_or(s.limit), s.limit);
    let port = Port {
        points,
        volts: u,
        amps: i,
        r_in: r_in.unwrap_or(f64::INFINITY),
        // no capacitor there: the damping branch has to do it alone
        c_in: if c_in > NONE { c_in } else { NONE },
    };
    // from the plan, or from the .tran of the deck, which the new deck does not have
    let settle = unit.made.starts[0];
    Ok((test, (limit - s.reading, s.freq), port, settle))
}

/// Why a converter does not settle at the network.
fn swings(p: &Prepared, so: &StudyOptions, w: &Wish, e: Failure) -> Failure {
    let names = ["V(emc_e1)", "V(emc_e2)", "I(Vemc_a1)"].map(String::from);
    let mut runs = p.runs.iter().filter(|_| e.message.contains("drifts"));
    let run = runs.find(|r| p.plan.ports[p.units[r.unit].port].name == w.port);
    let Some((t, y)) = run.and_then(|r| waves(p, so, r, &names).ok()) else {
        return e;
    };
    // it swings: from the power over the whole run
    let power = |k: usize| (y[0].1[k] - y[1].1[k]) * y[2].1[k];
    let power: Vec<f64> = (0..t.len()).map(power).collect();
    let mean = |y: &[f64]| Window::last(&t, 0.5 * t[t.len() - 1], 2).map_or(0.0, |w| w.mean(y));
    let (v, power) = (mean(&y[0].1) - mean(&y[1].1), mean(&power));
    if power <= 0.0 {
        return e;
    }
    let m = format!(
        "{}. A converter takes more current when its voltage falls and can swing with the 50 uH of the \
         network: its input resistance is {}, averaged over this run. A larger capacitor at its input, \
         with some ohm in series, stops that",
        e.message,
        eng(v * v / power, "ohm")
    );
    Failure::new(e.code, m)
}

/// `4.4 MHz` of a report.
fn hertz(s: &str) -> Option<f64> {
    let (v, unit) = s.split_once(' ')?;
    let k = match unit {
        "Hz" => 1.0,
        "kHz" => 1e3,
        "MHz" => 1e6,
        _ => return None,
    };
    Some(v.parse::<f64>().ok()? * k)
}

/// Works the filter out, writes the deck and the plan, runs the test with them.
pub fn filter(
    p: &Prepared,
    so: &StudyOptions,
    (name, file, text, page): (&str, &Path, &[u8], bool),
    say: &mut dyn FnMut(&str),
) -> Result<Answer, Failure> {
    let wish = p.plan.filters.iter().find(|f| f.port == name).cloned();
    let wish = wish.unwrap_or_else(|| Wish::new(name));
    let (test, before, input, first) = port(p, so, &wish)?;
    let mut settle = None;
    let mut port = input.clone();
    let others = (p.plan.tests.iter())
        .filter(|t| t.name != test)
        .map(|t| t.name.clone());
    let mut a = Answer {
        port: name.into(),
        test: test.clone(),
        others: others.collect(),
        before,
        input,
        tried: Vec::new(),
        miss: None,
        one: None,
        spectra: Vec::new(),
        written: Vec::new(),
        by_hand: None,
        wish,
    };
    if before.0 >= a.wish.margin {
        return Ok(a);
    }
    while a.tried.len() < RUNS {
        let mut design = port.design(&a.wish.most, STRAY, 1);
        if let Err(m) = design {
            a.one = Some(m);
            design = port.design(&a.wish.most, STRAY, 2);
        }
        let (filter, damping) = match design {
            Ok(x) => x,
            Err(m) => {
                a.miss = Some(m);
                break;
            }
        };
        let (deck, mut plan) = with_filter(p, so, &a.wish, &filter)?;
        plan.settle = settle.or(Some(first));
        let path = plan.deck_path();
        let save =
            |to: &Path, b: &[u8]| save_deck(&p.plan.deck_path(), so, to, MADE, &|| Ok(b.to_vec()));
        save(&path, &deck)?;
        a.written = vec![path.display().to_string()];
        let text = std::str::from_utf8(text).unwrap_or("");
        match plan_text(text, &p.plan, &plan, name) {
            Some(t) => {
                let to = file.with_extension("filter.toml");
                save(&to, t.as_bytes())?;
                a.written.push(to.display().to_string());
            }
            None => {
                let x = plan.ports.iter().find(|x| x.name == name);
                let s = &plan.strays[p.plan.strays.len()..];
                a.by_hand = x.map(|x| {
                    let nodes = format!("wires = {:?}, return = {:?}", x.wires, x.ret);
                    let time = plan.settle.unwrap_or(first);
                    format!(
                        "deck = {:?}, settle = {time:e}, {nodes}, more strays {s:?}",
                        plan.deck
                    )
                });
            }
        }
        let k = a.tried.len() + 1;
        say(&format!("run {k} of at most {RUNS} with the whole circuit"));
        let o = run::Options {
            only: vec![test.clone()],
            port: Some(name.into()),
            progress: true,
            ..run::Options::default()
        };
        let again = Prepared::new(plan, so, &o)?;
        let done = run::run(&again, so, None, None)?;
        let r = Report::new(&again, &done);
        if page {
            a.spectra = spectra(&again, so, &done, &r)?
                .into_iter()
                .map(|s| s.1)
                .collect();
        }
        let mut tests = r.tests.iter();
        let t = tests.find(|t| t.test == test && t.variant.is_none());
        let row = t.and_then(|t| t.rows.get(t.worst?));
        let margin = row.and_then(|r| r.margin_db);
        let freq = row.and_then(|r| r.at.iter().find(|a| a.0 == "frequency"));
        let freq = freq.and_then(|f| hertz(&f.1));
        let said = a.wish.margin - a.input.worst(Some(&filter)).0;
        let word = t.map_or(Word::Incomplete, |t| t.word);
        a.tried.push(Tried {
            filter,
            damping,
            said,
            word,
            margin,
            freq,
            reason: t.map_or(String::new(), |t| t.reason.clone()),
            settle,
            exit: r.exit_code(),
        });
        let (Some(m), Some(f)) = (margin, freq) else {
            if !t.is_some_and(|t| t.reason.contains("drifts")) {
                break;
            }
            // the same filter: larger parts take longer to come to rest
            settle = Some(3.0 * settle.unwrap_or(first));
            continue;
        };
        let short = a.wish.margin - m;
        if word == Word::Pass && short <= NEAR {
            break;
        }
        let near = |p: &&mut Point| (p.f - f).abs() as u64;
        if let Some(p) = port.points.iter_mut().min_by_key(near) {
            p.target -= fs_spec::fmax(short, NEAR);
        }
    }
    Ok(a)
}

/// `6.6 dB below the limit`.
fn below(m: f64) -> String {
    let side = if m < 0.0 { "OVER" } else { "below" };
    format!("{:.1} dB {side} the limit", m.abs())
}

/// `4.3 dB short at 4.4 MHz, common mode`.
fn why(m: Miss) -> String {
    let (short, f, mode) = match m {
        Miss::Damping => return "no capacitor can damp it for this converter".into(),
        Miss::Common(short, f) => (short, f, "common"),
        Miss::Differential(short, f) => (short, f, "differential"),
    };
    format!("{short:.1} dB short at {}, {mode} mode", eng(f, "Hz"))
}

impl Tried {
    fn parts(&self) -> String {
        let f = &self.filter;
        let each = if f.stages > 1 {
            "two stages, each: "
        } else {
            ""
        };
        let mut v = vec![format!("{each}X {}", eng(f.x, "F"))];
        let mut add = |there: f64, s: String| v.extend((there > 0.0).then_some(s));
        add(f.choke, format!("choke 2 x {}", eng(f.choke, "H")));
        add(f.coil, format!("coil {}", eng(f.coil, "H")));
        add(f.y, format!("Y 2 x {}", eng(f.y, "F")));
        add(
            f.cd,
            format!("damping {} + {}", eng(f.cd, "F"), eng(f.rd, "ohm")),
        );
        v.join(", ")
    }

    fn result(&self) -> String {
        let at = self.freq.map(|f| format!(" at {}", eng(f, "Hz")));
        let margin = self.margin.map_or(self.reason.clone(), below);
        format!("{}, {margin}{}", self.word.name(), at.unwrap_or_default())
    }
}

impl Answer {
    /// Of the last run with a filter; without one the board alone counts.
    pub fn exit_code(&self) -> i32 {
        match (self.tried.last(), self.miss) {
            // it can pass with less than the margin that was asked for
            (Some(t), _) => t.exit,
            (None, Some(_)) => exit::MISSED,
            (None, None) => exit::MET,
        }
    }

    fn no_filter(&self) -> Option<String> {
        let more = if self.tried.is_empty() { "" } else { "larger " };
        let miss = self.miss?;
        let y = match miss {
            Miss::Common(..) if self.wish.most.y == 0.0 => {
                format!("; [filter.{}] y allows Y capacitors", self.port)
            }
            _ => String::new(),
        };
        let why = why(miss);
        Some(format!("no {more}filter with two stages: {why}{y}"))
    }

    pub fn text(&self) -> String {
        let (w, (margin, f)) = (&self.wish, self.before);
        let (port, amps) = (&self.port, eng(self.input.amps, "A"));
        let (margin, f, r_in) = (below(margin), eng(f, "Hz"), eng(self.input.r_in, "ohm"));
        let mut v = vec![format!("{port} ({}): {margin} at {f}", self.test)];
        if self.tried.is_empty() && self.miss.is_none() {
            let m = w.margin;
            v.push(format!("no filter needed for {m} dB below the limit"));
        }
        if let Some(m) = self.one {
            v.push(format!("one stage is not enough: {}", why(m)));
        }
        for (k, t) in self.tried.iter().enumerate() {
            let settle = t.settle.map(|s| format!(", settle = {}", eng(s, "s")));
            v.push(format!(
                "filter {}: {}{}",
                k + 1,
                t.parts(),
                settle.unwrap_or_default()
            ));
            v.push(format!("  calculated: {}", below(t.said)));
            v.push(format!("  WHOLE CIRCUIT RUN WITH IT: {}", t.result()));
        }
        v.extend(self.no_filter());
        if let Some(t) = self.tried.last() {
            if self.input.c_in <= NONE {
                v.push("STABILITY NOT KNOWN: the board shows no input capacitor".into());
            } else if let Some(d) = t.damping {
                let at = match w.vin_min {
                    Some(v) => format!("at vin_min = {}", eng(v, "V")),
                    None => "at the voltage of this run; vin_min in the plan gives another".into(),
                };
                v.push(format!(
                    "stability, calculated for a stiff supply: the converter takes {amps} at {}, an input resistance of {r_in} {at}. The \
                     filter has at most {} at {}, {:.0} times less; {APART} times is enough",
                    eng(self.input.volts, "V"),
                    eng(d.peak, "ohm"),
                    eng(d.f, "Hz"),
                    self.input.r_in / d.peak
                ));
            }
            v.push(format!(
                "not in this result: coils that lose their value with current (they carry {amps}), and the \
                 layout. The parts have typical stray values; put those of yours into the .subckt"
            ));
            if w.most.y == 0.0 {
                v.push(format!("no Y capacitors: [filter.{port}] y allows them"));
            }
            if !self.others.is_empty() {
                let others = self.others.join(", ");
                v.push(format!("NOT run with the filter: {others}"));
            }
            let files = self.written.join(", ");
            v.push(format!(
                "written: {files} (written over by the next --filter)"
            ));
        }
        if let Some(k) = &self.by_hand {
            v.push(format!("change your plan by hand, it needs {k}"));
        }
        v.join("\n") + "\n"
    }

    /// The same as a page without any other file, with the spectrum of the last run.
    pub fn page(&self) -> String {
        let text = self.text();
        let mut lines = text.lines();
        let mut o = start(lines.next().unwrap_or_default());
        lines.for_each(|l| o += &format!("<p>{}</p>", esc(l)));
        for s in &self.spectra {
            let mut s = s.clone();
            s.curves.truncate(1);
            s.curves.push(("without".into(), self.input.levels(None)));
            o += &format!(
                "<h2>{}</h2><p>Solid: quasi-peak of the run with the last filter. Dotted: \
                 harmonics of the louder line without it.</p>{}",
                esc(&s.title),
                svg(&s, esc)
            );
        }
        o + "</body></html>\n"
    }

    pub fn json(&self) -> String {
        let row = |t: &Tried| {
            let f = &t.filter;
            let keys = ["x", "choke", "coil", "y", "damping_c", "damping_r"];
            let parts = keys.iter().zip([f.x, f.choke, f.coil, f.y, f.cd, f.rd]);
            (parts.fold(Obj::new().int("stages", f.stages), |o, (k, v)| o.num(k, v)))
                .opt("largest_impedance", t.damping.map(|d| d.peak))
                .num("calculated_margin_db", t.said)
                .str("word", t.word.name())
                .opt("margin_db", t.margin)
                .opt("frequency", t.freq)
                .finish()
        };
        let strs = |l: &[String]| json::arr(l.iter().map(|s| json::str(s)));
        Obj::new()
            .str("port", &self.port)
            .str("test", &self.test)
            .num("margin_before_db", self.before.0)
            .num("margin_asked_db", self.wish.margin)
            .num("input_voltage", self.input.volts)
            .num("input_current", self.input.amps)
            .num("input_resistance", self.input.r_in)
            .num("input_capacitance", self.input.c_in)
            .raw("filters", json::arr(self.tried.iter().map(row)))
            .opt_str("one_stage", self.one.map(why).as_deref())
            .opt_str("no_filter", self.no_filter().as_deref())
            .raw("not_run", strs(&self.others))
            .raw("written", strs(&self.written))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frequency_of_the_report() {
        assert_eq!(hertz("4.4 MHz"), Some(4.4e6));
        assert_eq!(hertz("500 kHz"), Some(5e5));
        assert_eq!(hertz("500"), None);
    }
}
