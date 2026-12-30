//! S-parameter files in `.tran`: the fit of a `.snp` card, its verdict and its log lines.
//! The fit and its limits: [`fs_sparam::model`]; the element: [`crate::smodel`].
//!
//! **One fit per file and run.** The result is kept with the data of the file
//! ([`fs_ir::SnpFits`]): the planner, every engine, every step point and every thread that share the
//! data share the fit; the first one computes it, the others wait. It is a function of the data and
//! of the card, so who computes it changes nothing.
//!
//! **Two forms.** Poles alone ([`fs_sparam::model`]), or for a long uniform line its delay and few
//! poles ([`fs_sparam::delay::file`], the element of [`crate::rlgc`]). The delay form is asked first
//! when the phase of the data turns more than [`TURNS`] times; below [`LONG`] turns it is taken then
//! only if it is as good as poles are as a rule (half the limit of the error). Otherwise poles; and the
//! delay form with its full limit when the poles were refused for their error, their number or their
//! passivity, or when there are more than [`MANY`].
//! Data with gain has no delay form.
//!
//! **Time.** A fit that takes long is announced before its long part ([`fs_sparam::work::live`]) and
//! looks for a better model than a usable one
//! only up to [`ENOUGH_WORK`]. No size and no time stops it.
//!
//! **Log.** Always: order and errors, the passivity correction, the DC value and where it came from,
//! the band, and the longest delay the points can show. Then every warning of the fit, and a line
//! when a source is faster than the band of the file ([`fastest`]).

use std::sync::Arc;

use fs_ir::{Circuit, InstKind, SnpBlock, WaveKind};
use fs_sparam::NPort;
use fs_sparam::block::DcFrom;
use fs_sparam::delay::file::{FileModel, fit_file};
use fs_sparam::model::{
    Cause, Dc, DcSource, Finding, MOST_ERROR, Model, Options, Report, Verdict, edge, fit_within,
};
use fs_sparam::rational::{Samples, turns};
use fs_sparam::stored::{self, Fit, Form, data_digest};
use fs_sparam::work;
use fs_spec::wave::Waveform;

/// Turns of the phase from which on the delay form is asked first. On uniform lines its error is
/// about ten times smaller than that of poles from here on, with fewer points.
const TURNS: f64 = 4.0;
/// Turns of a long file: about 100 poles.
const LONG: f64 = 50.0;
/// The same limit for the poles of a finished fit: with more of them a run needs many points, and is
/// still less accurate than with the delay.
const MANY: usize = 100;
/// Turns below which there is no delay worth a second try.
const TURN: f64 = 1.0;
/// What to do with a long file that is no line.
const ADVICE: &str = "give pads, vias and other lines files of their own, the line itself as W with \
                      N= or in its own file, or cut the file at a lower frequency";

/// Weighted error up to which a model runs without `maxerr=`, with a warning
/// (from [`Options::max_error`] on). Measured on 69 files of passive parts with 1 to 3 %: for 68 the
/// port waveforms, with loads near the reference, are within 3 % of a direct convolution of the
/// data. Small impedances have a check of their own ([`Report::low`]).
const RUNS: f64 = 0.03;

/// No electrical network is measured above this frequency (Hz). Of 58192 files of parts five end at
/// 1e18 Hz or above, all others at 100 GHz or below.
const LAST: f64 = 1e13;

const NO_GAIN: &str = "for parts without gain (active=1)";

/// A fit that takes longer than this on one core (s) is announced.
const LONG_FIT: f64 = 10.0;
/// The line comes again when the fit turns out to take three times as long and more than this, s.
const AGAIN: f64 = 120.0;
/// With more ports the line before a long fit names only the shortest time.
const MANY_PORTS: usize = 24;
/// After so much work, about 5 minutes on one core, a model within the limits is good enough: a better one
/// is not looked for any more. Operations, not time: every machine ends the same fit at the same place.
const ENOUGH_WORK: f64 = 300.0 * work::PER_SECOND;

/// The model of a file as it comes out of its fit.
enum Shape {
    /// Also a warning, if there are too many of them.
    Poles(Box<Model>, Box<Report>, Option<String>),
    /// Also where S(0) came from, and why the delay was asked for.
    Delay(Box<FileModel>, DcSource, String),
}

/// A finished fit; `Err` = why there is no model.
pub type Fitted = Result<Fit, String>;

/// The core whose time the line before a long fit names ([`work::PER_SECOND`]): the 32 ports announced with 40 s take
/// 17 s on an Apple M4.
pub(crate) const OLD_CORE: &str = "on one core of a PC of 2019, about half of that on a new one";

/// The line before a long fit; work of the fit at least and at most.
fn long_fit(least: f64, most: f64) -> Option<String> {
    let s = least / work::PER_SECOND;
    if !(s > LONG_FIT) {
        return None;
    }
    let time = |s: f64| {
        if s < 90.0 {
            format!("{:.0} s", 10.0 * (0.1 * s).ceil())
        } else {
            format!("{:.0} min", (s / 60.0).ceil())
        }
    };
    let time = if most >= ENOUGH_WORK {
        format!("at least {} {OLD_CORE}", time(s))
    } else {
        format!(
            "about {} to {} {OLD_CORE}",
            time(s),
            time(most / work::PER_SECOND)
        )
    };
    Some(format!(
        "the fit takes {time}. Shorter: cut the file at the highest frequency you need, or fewer points"
    ))
}

/// How often the phase of the data turns over the band.
fn turns_of(net: &NPort) -> f64 {
    let start = usize::from(net.f().first() == Some(&0.0));
    let n = net.n();
    turns(&Samples {
        w: &net.f()[start..],
        f: &net.s()[start * n * n..],
        weight: &[],
        at_zero: None,
        floor: &[],
        sums: &[],
    })
}

/// Data at frequencies that no electrical part has.
pub fn wrong_unit(f_last: f64) -> Option<String> {
    (f_last > LAST).then(|| {
        format!(
            "the last point is at {f_last:.1e} Hz, where no electrical part is measured: the file is \
             damaged, or the unit in its line \"# GHz ...\" is wrong"
        )
    })
}

/// The error up to which the model of a card is accepted: `maxerr=`, else [`RUNS`].
fn allow(b: &SnpBlock) -> f64 {
    b.max_error.unwrap_or(RUNS)
}

/// The card itself accepts more than the usual limit; `maxerr=0.01` asks for the opposite.
fn asked(b: &SnpBlock) -> bool {
    b.max_error
        .is_some_and(|x| x > Options::default().max_error)
}

/// The poles were refused because there would have to be more, or better ones.
fn too_long(r: &Report) -> bool {
    let mut bad = (r.findings.iter()).filter(|f| f.verdict == Verdict::Decline);
    let all = |f: &Finding| {
        matches!(
            f.cause,
            Cause::FitError { .. }
                | Cause::TooLarge { .. }
                | Cause::Work { .. }
                | Cause::LowEnd { .. }
                | Cause::NotPassive { .. }
        )
    };
    r.order.is_some() && bad.all(all)
}

/// The model with its log lines, which are the same whether it was fitted now or comes out of the
/// cache.
fn finish(m: Shape, source: [u8; 32], options: String) -> Fit {
    match m {
        Shape::Poles(m, r, note) => {
            let bad = r.findings.iter().filter(|f| f.verdict == Verdict::Warning);
            Fit {
                z0: m.z0.clone(),
                s0: m.s0.clone(),
                band: (r.f_first, r.f_last),
                points: r.points,
                error: r.after.as_ref().map_or(0.0, |e| e.max),
                passive: r.passivity.is_some(),
                noise: None,
                source,
                options,
                log: r.log(),
                warnings: (bad.map(|f| f.text.clone()))
                    .chain(r.hidden())
                    .chain(note)
                    .collect(),
                cached: false,
                long: None,
                form: Form::Poles(*m),
            }
        }
        Shape::Delay(m, from, why) => {
            let mut log = m.log(from);
            if let Some(first) = log.first_mut() {
                *first += &format!(" ({why})");
            }
            let warnings = m.warnings().into_iter().chain(m.hidden(from)).collect();
            let r = m.report;
            Fit {
                z0: r.z0,
                s0: r.s0,
                band: r.band,
                points: r.points,
                error: r.error,
                passive: true,
                noise: None,
                source,
                options,
                log,
                warnings,
                cached: false,
                long: None,
                form: Form::Delay {
                    model: m.model,
                    ports: m.ports,
                },
            }
        }
    }
}

/// S(0) comes from the low end of the data.
fn low_end(from: DcFrom) -> bool {
    matches!(from, DcFrom::LowEnd | DcFrom::Likely(_))
}

fn make(
    b: &SnpBlock,
    net: &NPort,
    dc: Dc,
    s0: &[f64],
    s0_from: DcFrom,
    begin: &mut dyn FnMut(f64, f64),
) -> Result<Shape, String> {
    let from = match dc {
        Dc::Data => DcSource::Data,
        _ if low_end(s0_from) => DcSource::LowEnd,
        _ => DcSource::User,
    };
    let o = Options {
        dc,
        active: b.active,
        allow: allow(b),
        asked: asked(b),
        likely: matches!(s0_from, DcFrom::Likely(_)),
        ..Options::default()
    };
    let turned = turns_of(net);
    // asked once; `Err` = why the data is no such line
    let mut asked: Option<Result<FileModel, String>> = None;
    let line = || fit_file(net, s0, o.target, o.max_error, 0.0);
    let ends = matches!(net.n(), 2 | 4);
    if !b.active && (turned > LONG || turned > TURNS && ends) {
        let good = |m: &FileModel| {
            let r = &m.report;
            r.error <= r.limit - 0.5 * o.max_error && m.warnings().is_empty()
        };
        match line() {
            Ok(m) if turned > LONG || good(&m) => {
                let why = if turned > LONG {
                    format!("poles alone would need about {:.0}", 2.0 * turned)
                } else {
                    format!("the phase turns {turned:.0} times")
                };
                return Ok(Shape::Delay(Box::new(m), from, why));
            }
            other => asked = Some(other),
        }
    }
    let mut q = fit_within(net, &o, ENOUGH_WORK, begin).map_err(|e| e.msg)?;
    if low_end(s0_from) {
        q.report.s0_from = DcSource::LowEnd;
        // the deck has no dc=, and an open capacitor is far from the first point as a rule
        let far = |f: &Finding| matches!(f.cause, Cause::DcFarFromData { .. });
        q.report.findings.retain(|f| !far(f));
    }
    // within the usual limit
    let usual = q.report.needs.is_none();
    if let Some(m) = q.model.take_if(|_| usual) {
        let order = q.report.order.unwrap_or(0);
        let mut no_line = None;
        if order > MANY && b.active {
            no_line = Some(NO_GAIN.into());
        } else if order > MANY && (asked.is_some() || ends) {
            match asked.unwrap_or_else(line) {
                Ok(m) => {
                    let why = format!("poles alone: {order}");
                    return Ok(Shape::Delay(Box::new(m), from, why));
                }
                Err(e) => no_line = Some(e),
            }
        }
        // it runs, but many poles need many points and still miss some percent at the edges
        let note = no_line.map(|e| {
            format!(
                "{order} poles for a long file: slow and less accurate than a real delay, which is \
                 for one uniform line with equal ends ({e}); {ADVICE}"
            )
        });
        return Ok(Shape::Poles(Box::new(m), Box::new(q.report), note));
    }
    let mut why = if q.model.is_some() {
        let after = q.report.after.map_or(0.0, |e| e.weighted);
        format!("fit error {after:.1e} (weighted)")
    } else {
        q.report.reason()
    };
    let mut no_line = None;
    if asked.is_some() || turned > TURN && too_long(&q.report) {
        if b.active {
            // no real delay with gain: the model with the warning about its error
            if let Some(m) = q.model {
                return Ok(Shape::Poles(Box::new(m), Box::new(q.report), None));
            }
            if turned > LONG {
                return Err(format!("{why}; the form with a real delay is {NO_GAIN}"));
            }
            return Err(why);
        }
        match asked.unwrap_or_else(line) {
            Ok(m) => {
                return Ok(Shape::Delay(
                    Box::new(m),
                    from,
                    format!("poles alone: {why}"),
                ));
            }
            Err(e) => no_line = Some(e),
        }
    }
    // what a wider limit brings: poles, or the line if it misses the data by less
    let wide = (no_line.as_ref())
        .and_then(|_| fit_file(net, s0, o.target, o.max_error, MOST_ERROR).ok())
        .map(|m| ((1e3 * m.report.error).ceil() / 1e3, m));
    let needs = q.report.needs;
    let wide = wide.filter(|(x, _)| !needs.is_some_and(|(y, proven)| proven && y <= *x));
    // the report does not know about the line
    let wide_only = needs.is_none() && wide.is_some();
    let needs = wide.as_ref().map(|(x, _)| (*x, true)).or(needs);
    if let Some((_, m)) = wide.filter(|(x, _)| *x <= o.allow) {
        return Ok(Shape::Delay(
            Box::new(m),
            from,
            format!("poles alone: {why}"),
        ));
    }
    if let Some(m) = q.model {
        return Ok(Shape::Poles(Box::new(m), Box::new(q.report), None));
    }
    if wide_only {
        q.report.runs_with_more();
        why = q.report.reason();
    }
    // a file that only a small quantity speaks against needs a key above the narrow limit ([`asked`])
    let needs = needs.map(|(x, proven)| {
        (
            if x > o.max_error {
                x
            } else {
                2.0 * o.max_error
            },
            proven,
        )
    });
    let hint = match needs {
        Some((x, true)) => {
            format!("; maxerr={x} on the card accepts the model as it is, with a warning")
        }
        Some((x, false)) => format!("; maxerr={x} on the card may be enough"),
        None => String::new(),
    };
    Err(match no_line {
        Some(e) if turned > LONG => format!(
            "{why}{hint}; a real delay is for one uniform line with equal ends ({e}); {ADVICE}"
        ),
        // a short part: only worth a word if it could have been a line
        Some(e) if ends && too_long(&q.report) => {
            format!("{why}{hint} (no uniform line either: {e})")
        }
        _ => format!("{why}{hint}"),
    })
}

/// The kinds of fit in the cache, with the version of this code ([`stored::kept`]).
const SNP: &str = concat!("snp ", env!("CARGO_PKG_VERSION"));
const POLES: &str = concat!("poles ", env!("CARGO_PKG_VERSION"));

/// Everything a fit of a card depends on: first the card, then the data and what else is given; and the
/// digest of the data, and what was asked for as text.
struct Request {
    key: Vec<u64>,
    source: [u8; 32],
    options: String,
}

/// The part of the key that is the card's own: everything of the card that changes the model or
/// whether it is accepted. All fields are named here, so that a new one has to be decided on.
fn card_key(b: &SnpBlock, dc: &Dc, s0_from: DcFrom) -> Vec<u64> {
    let SnpBlock {
        // in the key: by itself, and in `allow` and `asked`
        active: _,
        max_error: _,
        // `dc` and `s0_from` are what became of it
        dc: _,
        // `request` has its digest; in a process every file has its own store
        data: _,
        // for messages alone
        name: _,
        file: _,
        active_given: _,
    } = b;
    let from = match s0_from {
        DcFrom::Row | DcFrom::User => 0,
        DcFrom::LowEnd => 1,
        DcFrom::Likely(_) => 2,
    };
    let mut key = vec![
        u64::from(b.active) | u64::from(asked(b)) << 1,
        from,
        allow(b).to_bits(),
    ];
    match dc {
        Dc::Data => key.push(0),
        Dc::Open => key.push(1),
        Dc::Short => key.push(2),
        Dc::Thru => key.push(3),
        Dc::Values(v) => {
            key.push(4);
            key.extend(v.iter().map(|x| x.to_bits()));
        }
    }
    key
}

/// `s0`: S(0) of the other analyses, which the delay form starts from.
fn request(b: &SnpBlock, dc: &Dc, s0: &[f64], s0_from: DcFrom) -> Request {
    let d = &b.data;
    let source = data_digest(&d.f, &d.z0, d.s.iter().copied());
    let mut key = card_key(b, dc, s0_from);
    let digest = source.chunks_exact(8);
    key.extend(digest.map(|c| c.iter().fold(0, |v, b| v << 8 | u64::from(*b))));
    key.extend(s0.iter().map(|x| x.to_bits()));
    Request {
        key,
        source,
        options: options(b, dc, s0_from),
    }
}

/// The model of a card. `dc`: S(0) as the other analyses use it, `s0`: its values, `s0_from`: how
/// they were found.
pub fn fitted(b: &SnpBlock, net: &NPort, dc: Dc, s0: &[f64], s0_from: DcFrom) -> Arc<Fitted> {
    b.data.fits.get(card_key(b, &dc, s0_from), || {
        let a = request(b, &dc, s0, s0_from);
        let fit = || {
            let mut long: Option<String> = None;
            let mut told = 0.0;
            let mut begin = |least: f64, most: f64| {
                // how often the correction has to look at many ports is not known before
                let again = told > 0.0 && least > 3.0 * told && least > AGAIN * work::PER_SECOND;
                let most = if net.n() > MANY_PORTS && !again {
                    f64::INFINITY
                } else {
                    most
                };
                // again when it turns out to be far longer: only the fit tells how large the correction is
                if (long.is_none() || again)
                    && let Some(text) = long_fit(least, most)
                {
                    // the same words as in the lines of the run
                    let file = &b.file;
                    work::live(&format!(
                        "NOTICE: S-parameter file {file}: model for .tran: {text}"
                    ));
                    told = least;
                    long = Some(text);
                }
            };
            let m = make(b, net, dc, s0, s0_from, &mut begin);
            let odd = wrong_unit(net.f().last().copied().unwrap_or(0.0));
            let m = m.map_err(|e| odd.map_or(e.clone(), |t| format!("{t} ({e})")))?;
            let mut m = finish(m, a.source, a.options);
            m.long = long;
            Ok(m)
        };
        stored::kept(SNP, &a.key, stored::decode_entry, stored::encode, fit)
    })
}

/// The model of a card as poles alone, for programs without the delay form (`fastspice snp`); the same
/// limits as for a run. Always [`Form::Poles`].
pub fn poles_alone(b: &SnpBlock, net: &NPort, dc: Dc, s0_from: DcFrom) -> Fitted {
    let a = request(b, &dc, &[], s0_from);
    let make = || {
        let o = Options {
            dc,
            active: b.active,
            allow: allow(b),
            asked: asked(b),
            likely: matches!(s0_from, DcFrom::Likely(_)),
            ..Options::default()
        };
        let mut q = fit_within(net, &o, ENOUGH_WORK, &mut |_, _| ()).map_err(|e| e.msg)?;
        if low_end(s0_from) {
            q.report.s0_from = DcSource::LowEnd;
            let far = |f: &Finding| matches!(f.cause, Cause::DcFarFromData { .. });
            q.report.findings.retain(|f| !far(f));
        }
        match q.model {
            Some(m) => {
                let m = Shape::Poles(Box::new(m), Box::new(q.report), None);
                Ok(finish(m, a.source, a.options))
            }
            None => Err(q.report.reason()),
        }
    };
    stored::kept(POLES, &a.key, stored::decode_entry, stored::encode, make)
}

/// What was asked for, as on the card.
fn options(b: &SnpBlock, dc: &Dc, s0_from: DcFrom) -> String {
    let dc = match dc {
        _ if s0_from == DcFrom::LowEnd => "from the low end".to_string(),
        _ if low_end(s0_from) => "the most likely one".to_string(),
        Dc::Data => "from the data".to_string(),
        Dc::Open => "dc=open".to_string(),
        Dc::Short => "dc=short".to_string(),
        Dc::Thru => "dc=thru".to_string(),
        Dc::Values(_) => "dc= given".to_string(),
    };
    let active = if b.active { ", active=1" } else { "" };
    let most = b.max_error.map(|x| format!(", maxerr={x}"));
    format!("S(0) {dc}{active}{}", most.unwrap_or_default())
}

/// What limits the band a source needs.
#[derive(Clone, Debug, PartialEq)]
pub enum Fast {
    /// Duration of an edge (0 to 100 %), s.
    Edge(f64),
    /// Frequency of a sine, Hz.
    Sine(f64),
}

/// Every edge (0: a vertical step of a PWL) and every highest frequency of the independent sources.
pub(crate) fn speeds(c: &Circuit) -> Vec<(&str, Fast)> {
    let exp_h = crate::source::run_exp_scale(c);
    let mut out = vec![];
    for i in &c.instances {
        if !matches!(i.kind, InstKind::Vsource | InstKind::Isource) {
            continue;
        }
        let Some(w) = i.source.as_ref().and_then(|s| s.wave.as_ref()) else {
            continue;
        };
        let mut edge = |t: f64| out.push((i.name.as_str(), Fast::Edge(t)));
        match w.kind {
            WaveKind::Pulse => {
                if let Ok(Waveform::Pulse(p)) = Waveform::pulse(&w.args, w.ncycles)
                    && p.v1 != p.v2
                {
                    edge(p.tr);
                    edge(p.tf);
                }
            }
            // starts with the slope of an edge of one time constant
            WaveKind::Exp => {
                if let Ok(Waveform::Exp(x)) = Waveform::exp(&w.args, exp_h)
                    && x.v1 != x.v2
                {
                    edge(x.tau1);
                    edge(x.tau2);
                }
            }
            WaveKind::Pwl => {
                for q in w.pwl.windows(2) {
                    if q[0].1 != q[1].1 {
                        edge(q[1].0 - q[0].0);
                    }
                }
            }
            WaveKind::Sin => {
                if let Ok(Waveform::Sin(s)) = Waveform::sin(&w.args, w.ncycles) {
                    out.push((&i.name, Fast::Sine(s.freq)));
                }
            }
            // the carrier at its highest
            WaveKind::Sffm => {
                if let Ok(Waveform::Sffm(s)) = Waveform::sffm(&w.args) {
                    let f = s.fc.abs() + (s.mdi * s.fs).abs();
                    out.push((&i.name, Fast::Sine(f)));
                }
            }
            WaveKind::Tones => {
                let tones = w.args.iter().skip(2).step_by(3);
                out.extend(tones.map(|f| (i.name.as_str(), Fast::Sine(*f))));
            }
            // every line between two samples
            WaveKind::File => edge(1.0 / w.args.first().copied().unwrap_or(1.0)),
            WaveKind::Fra => {
                if let Ok(s) = fs_spec::fra::Schedule::decode(&w.args) {
                    let tones = s.segs.iter().map(|g| Fast::Sine(1.0 / g.t_hi()));
                    out.extend(tones.map(|t| (i.name.as_str(), t)));
                }
            }
        }
    }
    out
}

/// The fastest edge and the highest sine frequency of the independent sources, with their names.
pub fn fastest(c: &Circuit) -> Vec<(String, Fast)> {
    let mut edge: Option<(&str, f64)> = None;
    let mut sine: Option<(&str, f64)> = None;
    for (name, x) in speeds(c) {
        match x {
            Fast::Edge(t) if edge.is_none_or(|(_, e)| t < e) => edge = Some((name, t)),
            Fast::Sine(f) if sine.is_none_or(|(_, e)| f > e) => sine = Some((name, f)),
            _ => {}
        }
    }
    let edge = edge.map(|(n, t)| (n.to_string(), Fast::Edge(t)));
    let sine = sine.map(|(n, f)| (n.to_string(), Fast::Sine(f)));
    edge.into_iter().chain(sine).collect()
}

/// `(level, text)` of the log lines of an accepted model.
pub fn lines(c: &Circuit, m: &Fit) -> Vec<(&'static str, String)> {
    let f_last = m.band.1;
    let cached = m.cached.then(|| stored::CACHED.to_string());
    let first = m.long.iter().cloned();
    let mut v: Vec<_> = (first.chain(m.log.iter().cloned()).chain(cached))
        .map(|t| ("NOTICE", format!("model for .tran: {t}")))
        .collect();
    let bad = m.warnings.iter();
    v.extend(bad.map(|t| ("WARNING", format!("model for .tran: {t}"))));
    for (name, x) in fastest(c) {
        match x {
            Fast::Edge(t) => {
                if let Some((level, text)) = edge(t, f_last) {
                    let level = if level == Verdict::Warning {
                        "WARNING"
                    } else {
                        "NOTICE"
                    };
                    v.push((level, format!("source {name}: {text}")));
                }
            }
            Fast::Sine(f) if f > f_last => v.push((
                "WARNING",
                format!(
                    "source {name}: {f:.3e} Hz is above the end of the data at {:.3e} Hz",
                    f_last
                ),
            )),
            Fast::Sine(_) => {}
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_sparam::C64;

    /// An inductance in series that falls from 16 to 10 nH within the first decade without a loss: no
    /// passive network has that. In S the model is right within 0.01, but its L at the low end is a third
    /// too small.
    fn falling() -> NPort {
        let mut seed = 1u64;
        let mut noise = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005);
            seed = seed.wrapping_add(1_442_695_040_888_963_407);
            1e-6 * ((seed >> 11) as f64 / (1u64 << 53) as f64 - 0.5)
        };
        let (mut f, mut s) = (Vec::new(), Vec::new());
        for k in 0..=80 {
            let x = 1e6 * fs_libm::pow(10.0, f64::from(k) * 3.0 / 80.0);
            let l = 1e-8 * (1.0 + fs_libm::exp(-x / 5e6));
            // z = Z / 100, S21 = 1 / (1 + z), S11 = 1 - S21
            let (re, im) = (1e-4, std::f64::consts::TAU * x * l / 100.0);
            let d = (1.0 + re) * (1.0 + re) + im * im;
            let (a, b) = ((1.0 + re) / d, -im / d);
            let mut c = |a: f64, b: f64| C64::new(a + noise(), b + noise());
            let (s11, s21, s22) = (c(1.0 - a, -b), c(a, b), c(1.0 - a, -b));
            f.push(x);
            s.extend([s11, s21, s21, s22]);
        }
        NPort::new(f, vec![50.0; 2], s).unwrap()
    }

    /// [`falling`] and a third port by itself, whose S33 rises to `size` and comes 1 ns before its cause: no
    /// model follows that.
    fn falling_and_early(size: f64) -> NPort {
        let two = falling();
        let mut s = Vec::new();
        for (k, x) in two.f().iter().enumerate() {
            let (si, co) = fs_libm::sincos(std::f64::consts::TAU * 1e-9 * x);
            let r = size * x / 1e9;
            let (a, o) = (two.at(k), C64::new(0.0, 0.0));
            s.extend([a[0], a[1], o, a[2], a[3], o, o, o]);
            s.push(C64::new(r * co, r * si));
        }
        NPort::new(two.f().to_vec(), vec![50.0; 3], s).unwrap()
    }

    /// What changes the model or its acceptance changes the key; what stands in messages alone does not.
    #[test]
    fn every_setting_has_its_own_key() {
        let card = |active, max_error, z0: f64| SnpBlock {
            name: "n".into(),
            file: "n.s2p".into(),
            data: Arc::new(fs_ir::SnpData {
                f: vec![0.0, 1e9],
                z0: vec![z0],
                s: vec![(0.5, 0.0), (0.4, 0.1)],
                ..fs_ir::SnpData::default()
            }),
            dc: fs_ir::SnpDc::Data,
            active,
            active_given: false,
            max_error,
        };
        let plain = card(false, None, 50.0);
        let row = DcFrom::Row;
        let mut all = vec![
            request(&plain, &Dc::Data, &[0.5], row).key,
            request(&card(true, None, 50.0), &Dc::Data, &[0.5], row).key,
            request(&card(false, None, 75.0), &Dc::Data, &[0.5], row).key,
            request(&plain, &Dc::Data, &[0.6], row).key,
            request(&plain, &Dc::Data, &[0.5], DcFrom::LowEnd).key,
            request(
                &plain,
                &Dc::Data,
                &[0.5],
                DcFrom::Likely(fs_sparam::low_end::Likely::Form),
            )
            .key,
        ];
        for e in [0.005, 0.01, 0.02, 0.05] {
            all.push(request(&card(false, Some(e), 50.0), &Dc::Data, &[0.5], row).key);
            all.push(request(&card(true, Some(e), 50.0), &Dc::Data, &[0.5], row).key);
        }
        // the usual error named on the card is asked for, and gets other verdicts
        all.push(request(&card(false, Some(RUNS), 50.0), &Dc::Data, &[0.5], row).key);
        for dc in [Dc::Open, Dc::Short, Dc::Thru, Dc::Values(vec![0.5])] {
            all.push(request(&plain, &dc, &[0.5], row).key);
        }
        let n = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), n);
        let mut other = plain.clone();
        (other.name, other.file, other.active_given) = ("m".into(), "m.s2p".into(), true);
        let a = |b| request(b, &Dc::Data, &[0.5], row).key;
        assert_eq!(a(&other), a(&plain));
    }

    /// An amplifier with a delay of two turns whose samples scatter by some percent: its model runs with a
    /// warning, also where a passive file would be tried as a line.
    #[test]
    fn an_amplifier_with_a_delay() {
        let mut seed = 1u64;
        let mut noise = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005);
            seed = seed.wrapping_add(1_442_695_040_888_963_407);
            0.08 * ((seed >> 11) as f64 / (1u64 << 53) as f64 - 0.5)
        };
        let (mut f, mut s) = (Vec::new(), Vec::new());
        for k in 0..=100 {
            let turn = std::f64::consts::TAU * 0.02 * f64::from(k);
            f.push(5e7 * f64::from(k));
            let (a, b) = (3.0 * fs_libm::cos(turn), -3.0 * fs_libm::sin(turn));
            for (a, b) in [(0.1, 0.0), (0.0, 0.0), (a, b), (0.1, 0.0)] {
                let im = if k == 0 { 0.0 } else { noise() };
                s.push(C64::new(a + noise(), b + im));
            }
        }
        // Touchstone's order of the entries does not matter here: S21 is the third value of a row
        let net = NPort::new(f, vec![50.0; 2], s).unwrap();
        let b = SnpBlock {
            name: "n".into(),
            file: "n.s2p".into(),
            data: Arc::new(fs_ir::SnpData::default()),
            dc: fs_ir::SnpDc::Data,
            active: true,
            active_given: false,
            max_error: None,
        };
        let s0: Vec<f64> = net.at(0).iter().map(|x| x.re).collect();
        let m = fitted(&b, &net, Dc::Data, &s0, DcFrom::Row);
        let m = m.as_ref().as_ref().unwrap();
        assert!(matches!(m.form, Form::Poles(_)));
        let said = "the part has gain and its model is not made passive";
        assert!(
            m.warnings.iter().any(|t| t.contains(said)),
            "{:?}",
            m.warnings
        );
    }

    /// Only a small impedance speaks against the file: refused without `maxerr=` and with the narrow
    /// limit, a warning with any other value, unless the model is too far off for every value; cards that share the file have their own verdicts.
    #[test]
    fn small_impedance_and_maxerr() {
        let with = |net: &NPort, data: &Arc<fs_ir::SnpData>, max_error: Option<f64>| {
            // through from port 1 to 2
            let n = net.n();
            let mut s0 = vec![0.0; n * n];
            (s0[1], s0[n]) = (1.0, 1.0);
            let b = SnpBlock {
                name: "n".into(),
                file: "n.s2p".into(),
                data: data.clone(),
                dc: fs_ir::SnpDc::Values(s0.clone()),
                active: false,
                active_given: false,
                max_error,
            };
            fitted(&b, net, Dc::Values(s0.clone()), &s0, DcFrom::User)
        };
        let (net, data) = (falling(), Arc::new(fs_ir::SnpData::default()));
        let model = |max_error| with(&net, &data, max_error);
        let said = "the low end is not met: port 1 to 2";
        // the same limit of the error, once by itself and once by name
        for (key, runs) in [(Some(RUNS), true), (None, false), (Some(0.01), false)] {
            match &*model(key) {
                Ok(m) => {
                    assert!(runs, "{key:?}");
                    assert!(matches!(m.form, Form::Poles(_)), "{key:?}");
                    assert!(
                        m.warnings.iter().any(|t| t.contains(said)),
                        "{:?}",
                        m.warnings
                    );
                    assert!(m.error < 0.01, "{}", m.error);
                }
                Err(e) => {
                    assert!(!runs, "{key:?}: {e}");
                    // what the wider limit is worth stands with its value
                    let hint = "; with maxerr= it runs: right for a signal connection near 50 ohm, not for \
                                a supply path; maxerr=0.02 on the card accepts the model as it is, with \
                                a warning";
                    assert!(e.contains(said) && e.contains(hint), "{e}");
                }
            }
        }
        // no limit is enough: the message does not promise one
        let (net, data) = (falling_and_early(0.9), Arc::new(fs_ir::SnpData::default()));
        for key in [None, Some(fs_sparam::model::MOST_ERROR)] {
            let e = with(&net, &data, key);
            let e = e.as_ref().as_ref().err().unwrap();
            assert!(e.contains("fit error"), "{e}");
            assert_eq!(e.contains(said), key.is_none(), "{e}");
            assert!(!e.contains("maxerr"), "{e}");
        }
    }
}
