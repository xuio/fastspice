//! S-parameter file as a circuit element (`.snp` card and an `X` line). The data between
//! the points, at 0 Hz and its noise: [`fs_sparam::block`]; stamps: [`crate::nport`]; the card:
//! fs-front `elab/snp.rs`.
//!
//! In a deck with `.tran` the element is a model fitted to the file ([`crate::snptran`]: poles in
//! [`crate::smodel`], or the delay form of a line in [`crate::rlgc`]); its DC phases use S(0) of the
//! model, `.ac` and `.noise` stay with the file.
//!
//! **Noise.** The noise block of a two-port file, whatever the temperature of the deck. Without one a
//! passive file is a network in thermal equilibrium at the temperature of the deck,
//! `C = k T (1 - S S^H)`. An active part without (usable) noise data is noiseless, and the log says so:
//! its noise is not correlated with that of other parts, so the result is a lower bound.

//!
//! **M=.** `n` equal blocks in parallel have `n` times the Y matrix, and Y is proportional to the
//! inverse of the reference impedances: so they are the same S with the references divided by `n`,
//! exactly. The noise waves keep their correlation matrix (the noise currents then add in power).

use std::sync::{Arc, OnceLock};

use fs_ir::{Analysis, Circuit, InstId, InstKind, Instance, SnpBlock, SnpDc, SnpFits};
use fs_sparam::block::{Block, COARSE, DOUBT, DcFrom, DcValue, Quality, dc_value};
use fs_sparam::impedance::{PartKind, part_kind};
use fs_sparam::low_end::Likely;
use fs_sparam::memo::Memo;
use fs_sparam::model::{Dc, TOO_FAR, hz, resistances};
use fs_sparam::ohms::{HIDES, Spread, uncertain};
use fs_sparam::stored::{self, Fit, Form};
use fs_sparam::{C64, NPort, NoisePoint};

use crate::api::{Decline, DeviceKind, Group, PlanCx};
use crate::nport::{NPortGroup, Port, Rows, Source, Transient};
use crate::params;
use crate::rlgc::tran::LineTran;
use crate::smodel::ModelTran;
use crate::snptran::{self, Fitted};

const KEY: &str = "snp:elem";
/// Largest entry of S(0) (and distance of a diagonal entry from 1) that is no connection.
const OPEN: f64 = 1e-6;
/// A singular value above 1 by more than this is worth a line in the log.
const EXCESS: f64 = 1e-4;

/// One card, ready for use.
struct Resolved {
    block: Block,
    dc: DcValue,
    /// The data has no gain, or its gain is an error: without a noise block its noise is thermal.
    passive: bool,
    /// Why the noise block cannot be used (then `block` has none).
    bad_noise: Option<String>,
    /// The file is a model file: every analysis uses the model, `block` holds samples of it.
    model: Option<Arc<Fitted>>,
    /// What only the log lines need, made with the first ones: the kind of a part, the text of the
    /// resistances at 0 Hz, the doubt about them, and [`Block::doubt`] by its frequency.
    kind: OnceLock<Option<PartKind>>,
    ohms: OnceLock<String>,
    unsure: OnceLock<Option<String>>,
    doubt: Memo<(f64, f64)>,
}

impl Resolved {
    fn ohms(&self) -> &str {
        self.ohms.get_or_init(|| {
            let spread = match self.dc.from {
                DcFrom::LowEnd => Spread::of_low_end(self.block.net(), self.dc.error),
                _ => Spread::default(),
            };
            resistances(&self.dc.s0, self.block.net().z0(), &spread)
        })
    }
}

fn quality(b: &SnpBlock) -> Quality {
    let c = &b.data.check;
    Quality {
        sigma: c.sigma,
        sigma_f: c.sigma_f,
        noise: c.noise,
        coarse: c.coarse,
        coarse_f: c.coarse_f,
    }
}

/// The noise block of the file, as it is.
fn noise_rows(b: &SnpBlock) -> Vec<NoisePoint> {
    (b.data.noise.iter())
        .map(|p| NoisePoint {
            f: p.f,
            nfmin_db: p.nfmin_db,
            gopt: C64::new(p.gopt.0, p.gopt.1),
            rn: p.rn,
        })
        .collect()
}

/// Key and message without the name of the file.
type Refusal = (&'static str, String);

/// What the cards of one file share, in the store of its data ([`fs_ir::SnpFits`]).
struct Prepared {
    net: Result<Arc<NPort>, Refusal>,
    /// By [`resolve_key`]. A `.step` of `dc=` has a card per point: the last ones stay.
    cards: Memo<Result<Arc<Resolved>, Refusal>>,
}

/// Most cards of one file kept at a time: more than threads that work on different ones.
const CARDS: usize = 16;

/// Everything of the card that [`prepare`] depends on besides the data. All fields are named here, so
/// that a new one has to be decided on.
fn resolve_key(b: &SnpBlock) -> Vec<u64> {
    let SnpBlock {
        active,
        active_given,
        // only whether it is there: refused with a model file
        max_error,
        dc,
        // every file has its own store
        data: _,
        // for messages alone, see `resolve`
        name: _,
        file: _,
    } = b;
    let flags = [*active, *active_given, max_error.is_some()];
    let mut key = flags.map(u64::from).to_vec();
    match dc {
        SnpDc::Data => key.push(0),
        SnpDc::Open => key.push(1),
        SnpDc::Short => key.push(2),
        SnpDc::Thru => key.push(3),
        SnpDc::Values(v) => {
            key.push(4);
            key.extend(v.iter().map(|x| x.to_bits()));
        }
    }
    key
}

/// The card, ready for use: made once per process for all runs, step points and workers that share the
/// data. `Err((key, message))`.
fn resolve(b: &SnpBlock) -> Result<Arc<Resolved>, Refusal> {
    let d = &*b.data;
    let all = d.fits.get(SnpFits::PREPARED.to_vec(), || {
        let s = d.s.iter().map(|v| C64::new(v.0, v.1)).collect();
        let net = NPort::new(d.f.clone(), d.z0.clone(), s);
        Prepared {
            net: net.map(Arc::new).map_err(|e| ("file", e.msg)),
            cards: Memo::new(CARDS),
        }
    });
    let make = || prepare(b, all.net.clone()?).map(Arc::new);
    let r = all.cards.get(resolve_key(b), make);
    (*r).clone()
        .map_err(|(key, msg)| (key, format!("{}: {msg}", b.file)))
}

fn prepare(b: &SnpBlock, net: Arc<NPort>) -> Result<Resolved, Refusal> {
    let no = |key, e: fs_sparam::Error| (key, e.msg);
    let d = &*b.data;
    let mut model = None;
    if !d.model.is_empty() {
        if b.dc != SnpDc::Data {
            let msg = "dc= does not go with a model file: its S(0) was fixed when it was made";
            return Err(("dc", msg.into()));
        }
        if b.max_error.is_some() {
            let msg = "maxerr= does not go with a model file: it belongs to `fastspice snp`";
            return Err(("maxerr", msg.into()));
        }
        if b.active_given {
            let msg = "active= does not go with a model file: it belongs to `fastspice snp`";
            return Err(("active", msg.into()));
        }
        // the key of no fit: those have more words
        let m = (d.fits).get(vec![0], || stored::decode(&d.model).map_err(|e| e.msg));
        if let Err(e) = &*m {
            return Err(("file", e.clone()));
        }
        model = Some(m);
    }
    let q = quality(b);
    // `active=1` holds whatever the data shows: gain within the measurement error says nothing
    // about the noise
    let given = b.active_given || model.is_some();
    let passive = !b.active || !given && q.sigma <= q.gain_limit(net.n());
    let dc = match &b.dc {
        SnpDc::Data => Dc::Data,
        SnpDc::Open => Dc::Open,
        SnpDc::Short => Dc::Short,
        SnpDc::Thru => Dc::Thru,
        SnpDc::Values(v) => Dc::Values(v.clone()),
    };
    let dc = dc_value(&net, &dc, &q, b.active).map_err(|e| no("dc", e))?;
    // most files have no noise block: then the cards share the data
    let noisy = if d.noise.is_empty() {
        Ok(Arc::clone(&net))
    } else {
        ((*net).clone().with_noise(noise_rows(b))).map(Arc::new)
    };
    let (block, bad_noise) = match noisy.and_then(|n| Block::new(n, &dc)) {
        Ok(b) => (b, None),
        Err(e) => {
            let b = Block::new(net, &dc).map_err(|e| no("file", e))?;
            (b, Some(e.msg))
        }
    };
    Ok(Resolved {
        block,
        dc,
        passive,
        bad_noise,
        model,
        kind: OnceLock::new(),
        ohms: OnceLock::new(),
        unsure: OnceLock::new(),
        doubt: Memo::new(4),
    })
}

/// An active part whose noise the file does not give.
fn silent(r: &Resolved) -> bool {
    !r.passive && r.block.noise_band().is_none()
}

fn has_tran(c: &Circuit) -> bool {
    (c.analyses.iter()).any(|a| matches!(a, Analysis::Tran { .. }))
}

/// S(0) for the fit: that of the other analyses.
fn dc_of(r: &Resolved) -> Dc {
    match r.dc.from {
        DcFrom::Row => Dc::Data,
        DcFrom::LowEnd | DcFrom::Likely(_) | DcFrom::User => Dc::Values(r.dc.s0.clone()),
    }
}

/// A capacitance with two digits.
fn farad(c: f64) -> String {
    let (k, unit) = match c {
        c if c >= 1e-3 => (1e3, "mF"),
        c if c >= 1e-6 => (1e6, "uF"),
        c if c >= 1e-9 => (1e9, "nF"),
        _ => (1e12, "pF"),
    };
    format!("{:.2} {unit}", c * k)
}

/// What a most likely value rests on.
fn reason(how: Likely) -> &'static str {
    match how {
        Likely::SeriesCapacitor => "the part between the ports acts as a capacitor there",
        Likely::ShuntCapacitor => "the part to ground acts as a capacitor there",
        Likely::Series => "the resistance of the part between the ports at the lowest points",
        Likely::Shunt => "the resistance of the part to ground at the lowest points",
        Likely::Modes => {
            "each current pattern of the ports at the lowest points: open or conducting"
        }
        Likely::Turned => {
            "a small impedance there rises towards 0 Hz like that of a capacitor, or a small admittance \
             like that of an inductor"
        }
        Likely::Form => "the lowest points continued, with a large error",
        Likely::Lowest => "the real part of S at the lowest point",
    }
}

/// The model of a card for `.tran`, with the S(0) of the other analyses.
fn model_of(b: &SnpBlock, r: &Resolved) -> Arc<Fitted> {
    if let Some(m) = &r.model {
        return Arc::clone(m);
    }
    snptran::fitted(b, r.block.net(), dc_of(r), &r.dc.s0, r.dc.from)
}

/// [`snptran::poles_alone`] for a card.
pub fn poles_alone(b: &SnpBlock) -> Fitted {
    let r = resolve(b).map_err(|(_, msg)| msg)?;
    if r.model.is_some() {
        return Err("a model file has no data for another fit, use the S-parameter file".into());
    }
    snptran::poles_alone(b, r.block.net(), dc_of(&r), r.dc.from)
}

/// The `.tran` model of a card as a run uses it, without a run (`fastspice snp`); `Err` = why there
/// is none. The log lines that belong to it are those of [`notices`].
pub fn tran_model(b: &SnpBlock) -> Result<Arc<Fitted>, String> {
    let r = resolve(b).map_err(|(_, msg)| msg)?;
    let m = model_of(b, &r);
    match &*m {
        // a model file keeps what it holds
        Ok(_) if r.model.is_some() => Ok(m),
        Ok(fit) => Ok(Arc::new(Ok(Fit {
            noise: Some(noise_rows(b)),
            ..fit.clone()
        }))),
        Err(why) => Err(format!("{}: no model for .tran: {why}", b.file)),
    }
}

fn card_of<'a>(c: &'a Circuit, inst: &Instance) -> Option<&'a SnpBlock> {
    c.snps.get(params::num(&inst.params, "snp")? as usize)
}

struct SnpSource {
    card: Arc<Resolved>,
    /// The reference impedances of the file over `M=`, in the order of the ports of the element.
    z0: Vec<f64>,
    s: Vec<C64>,
    c: Option<[C64; 4]>,
    /// The ports of the element as ports of the file (they differ for the delay form of four ports),
    /// and `s` in that order; empty = the order of the file.
    order: Vec<usize>,
    own: Vec<C64>,
}

impl Source for SnpSource {
    fn rows(&mut self, omega: f64, rows: &mut Rows) {
        let f = omega / std::f64::consts::TAU;
        match self.card.model.as_deref() {
            Some(Ok(m)) => self.s.copy_from_slice(&m.eval(f)),
            _ => self.card.block.s(f, &mut self.s),
        }
        self.c = self.card.block.waves(f, &self.s);
        if self.order.is_empty() {
            rows.from_s(&self.s, &self.z0);
            return;
        }
        let n = self.order.len();
        for (i, a) in self.order.iter().enumerate() {
            for (j, b) in self.order.iter().enumerate() {
                self.own[i * n + j] = self.s[a * n + b];
            }
        }
        rows.from_s(&self.own, &self.z0);
    }
    fn waves(&self) -> Option<(&[C64], &[f64])> {
        Some((self.c.as_ref()?, &self.z0))
    }
    fn passive_tol(&self) -> f64 {
        // up to 1.01 a singular value is measurement error (and the log says so)
        0.05
    }
}

/// The range of all frequency sweeps above 0 Hz, with the products of `.hb` and the sidebands;
/// `None` without one.
fn sweeps(c: &Circuit) -> Option<(f64, f64)> {
    let mut top: Option<f64> = None;
    let mut see = |f: f64| top = Some(top.map_or(f, |t| fs_spec::fmax(t, f)));
    for a in &c.analyses {
        if let Some((_, hi)) = a.hb_range() {
            see(hi);
        }
        if let Analysis::Ac {
            fstart,
            fstop,
            list,
            ..
        }
        | Analysis::Noise {
            fstart,
            fstop,
            list,
            ..
        } = a
        {
            let all = [*fstart, *fstop];
            for &f in if list.is_empty() { &all[..] } else { list } {
                if f > 0.0 {
                    see(f);
                }
            }
        }
    }
    let low = crate::range::lowest(c)?;
    Some((low, top? + fs_ir::sideband_shift(&c.analyses)))
}

/// What is wrong with the connection of a part measured in series or in shunt (a capacitor file):
/// wired the other way it is an open or a short circuit. `uses`: terminals at a node.
fn misplaced(kind: PartKind, t: &[u32], uses: impl Fn(u32) -> usize) -> Option<&'static str> {
    let &[p1, n1, p2, n2] = t else { return None };
    let alone = |p: u32, n: u32| p != n && (uses(p) == 1 || uses(n) == 1);
    match kind {
        PartKind::Series if p1 == p2 && n1 == n2 => Some(
            "is a part in series between its ports, and both ports are at the same nodes: no \
             current flows. One port belongs at the rail, the other at ground",
        ),
        PartKind::Series if alone(p1, n1) || alone(p2, n2) => Some(
            "is a part in series between its ports, and one port is not connected: no current \
             flows. One port belongs at the rail, the other at ground",
        ),
        PartKind::Shunt if (p1 == n1) != (p2 == n2) => Some(
            "is a part from the line to ground (shunt-through), and a port at ground shorts the \
             other one. Leave that port open",
        ),
        _ => None,
    }
}

/// A line about a file, or about the element `part` with it.
struct Line<'a> {
    level: &'a str,
    file: &'a str,
    part: Option<&'a str>,
    text: String,
}

/// Up to this many files have their own lines each.
const FEW: usize = 3;

/// The number of different names, and the first ones as text.
fn list<'a>(names: impl Iterator<Item = &'a str>) -> (usize, String) {
    let mut seen = fs_ir::fx::FxHashSet::default();
    let v: Vec<&str> = names.filter(|n| seen.insert(*n)).collect();
    let more = v.len().saturating_sub(FEW);
    let first = v[..v.len() - more].join(", ");
    (v.len(), format!("{first} and {more} more"))
}

/// `text` with `\0` in place of its measured numbers (with a point, an exponent or a unit, or an order; the
/// number of a port is none), and these numbers: the size and the text with the unit.
fn numbers(text: &str) -> (String, Vec<(f64, String)>) {
    let bare = |w: &str| w.trim_matches(['(', ')', ',', ';', ':', '.']).to_string();
    let factor = |w: &str| {
        let units = ["Hz", "ohm", "F", "H", "%"];
        let k = units.iter().find_map(|u| w.strip_suffix(u))?;
        let at = if k.is_empty() { 4 } else { "pnum kMG".find(k)? };
        Some([1e-12, 1e-9, 1e-6, 1e-3, 1.0, 1e3, 1e6, 1e9][at])
    };
    let (mut shape, mut out, mut last) = (String::new(), Vec::new(), "");
    let mut words = text.split(' ').peekable();
    while let Some(w) = words.next() {
        let mut n = bare(w);
        let next = words.peek().map_or(String::new(), |u| bare(u));
        let by = factor(&next).filter(|_| w.ends_with(&n));
        let mut place = w.to_string();
        if let Ok(x) = n.parse::<f64>()
            && (by.is_some() || n.contains(['.', 'e']) || last == "order")
        {
            place = w.replacen(&n, "\0", 1);
            if by.is_some() {
                place += &words.next().unwrap_or("").replacen(&next, "", 1);
                n = format!("{n} {next}");
            }
            out.push((x * by.unwrap_or(1.0), n));
        }
        shape = shape + &place + " ";
        last = w;
    }
    shape.pop();
    (shape, out)
}

/// The lines as text. What is said in the same words of more than [`FEW`] files is one line in the place of
/// the first one. A number that differs is there with its smallest and its largest value, in a warning with
/// their files.
fn grouped(lines: &[Line]) -> Vec<String> {
    let shapes: Vec<_> = lines.iter().map(|l| numbers(&l.text)).collect();
    let mut groups: std::collections::BTreeMap<_, Vec<usize>> = Default::default();
    for (k, l) in lines.iter().enumerate() {
        let key = (l.level, l.part.is_some(), &shapes[k].0);
        groups.entry(key).or_default().push(k);
    }
    let mut out = Vec::new();
    for ((level, _, shape), all) in groups {
        let (n, files) = list(all.iter().map(|&k| lines[k].file));
        if n <= FEW {
            out.extend(all.iter().map(|&k| {
                let Line {
                    file, text, part, ..
                } = &lines[k];
                let part = part.map_or(String::new(), |p| format!("{p}: "));
                (k, format!("{level}: S-parameter file {file}: {part}{text}"))
            }));
            continue;
        }
        let mut line = format!("{level}: S-parameter files {files}: ");
        if lines[all[0]].part.is_some() {
            line += &(list(all.iter().filter_map(|&k| lines[k].part)).1 + ": ");
        }
        for (i, piece) in shape.split('\0').enumerate() {
            if i > 0 {
                let at = |k: &usize| &shapes[*k].1[i - 1];
                let by = |a: &&usize, b: &&usize| at(a).0.total_cmp(&at(b).0);
                let ends = [all.iter().min_by(by), all.iter().max_by(by)].map(|k| *k.unwrap());
                let [lo, hi] = ends.map(|k| at(&k).1.clone());
                let [a, b] = ends.map(|k| lines[k].file);
                line += &match level {
                    _ if lo == hi => lo,
                    "WARNING" => format!("{lo} ({a}) .. {hi} ({b})"),
                    _ => format!("{lo} .. {hi}"),
                };
            }
            line += piece;
        }
        out.push((all[0], line));
    }
    out.sort();
    out.into_iter().map(|l| l.1).collect()
}

/// Whether `dc=` says what the first point shows: a capacitor between two ports, or one to ground.
fn capacitor(dc: &SnpDc, s: &[C64]) -> bool {
    let side = match dc {
        SnpDc::Open => 1.0,
        SnpDc::Thru => -1.0,
        _ => return false,
    };
    // in series S11 + S21 = 1, to ground S21 - S11 = 1
    let &[r, _, t, _] = s else { return false };
    let off = fs_libm::hypot(t.re + side * r.re - 1.0, t.im + side * r.im);
    off < 0.4 * fs_libm::hypot(r.re, r.im) && side * t.im > 0.0
}

/// The log lines of all S-parameter files, one group per `.snp` card (cards that decline have
/// none): everything that is not simply the content of the file. More than [`FEW`] files: [`grouped`].
pub fn notices(c: &Circuit) -> Vec<String> {
    if c.snps.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let many = list(c.snps.iter().map(|b| &b.file[..])).0 > FEW;
    let range = sweeps(c);
    let noisy = c.wants_noise();
    let mut uses: fs_ir::fx::FxHashMap<u32, usize> = Default::default();
    for &u in c.instances.iter().flat_map(|i| &i.terminals) {
        *uses.entry(u).or_default() += 1;
    }
    for (id, b) in c.snps.iter().enumerate() {
        let Ok(r) = resolve(b) else { continue };
        let (file, about) = (&b.file, std::cell::Cell::new(None));
        let mut say = |level, text| {
            let part = about.take();
            out.push(Line {
                level,
                file,
                part,
                text,
            });
        };
        let q = quality(b);
        let net = r.block.net();
        let first = usize::from(net.f()[0] == 0.0);
        let f1 = net.f()[first];
        let last = net.f()[net.f().len() - 1];
        for t in &b.data.notices {
            say("NOTICE", t.clone());
        }
        for t in &b.data.warnings {
            say("WARNING", t.clone());
        }
        if let Some(t) = snptran::wrong_unit(last) {
            say("WARNING", t);
        }
        if let Some(kind) = *r.kind.get_or_init(|| part_kind(net)) {
            let mine = |i: &&Instance| {
                i.kind == InstKind::SParam
                    && params::num(&i.params, "snp").is_some_and(|k| k as usize == id)
            };
            for i in c.instances.iter().filter(mine) {
                let at = |u: u32| uses.get(&u).copied().unwrap_or(0);
                if let Some(e) = misplaced(kind, &i.terminals, at) {
                    about.set(Some(&i.name[..]));
                    say("WARNING", format!("the file {e}"));
                }
            }
        }
        if let Some(e) = &r.bad_noise {
            say("WARNING", format!("{e}; not used"));
        }
        if noisy && let Some(f) = r.block.doubtful_noise() {
            say(
                "WARNING",
                format!(
                    "the noise parameters at {} do not fit together (Rn is too small for NFmin and \
                     Gopt); used are the nearest ones that a two-port can have",
                    hz(f)
                ),
            );
        }
        if noisy && silent(&r) {
            say(
                "WARNING",
                "an active part without usable noise data: its own noise is missing, so noise \
                 and noise figure are lower bounds"
                    .into(),
            );
        }
        if r.dc.from == DcFrom::Row && net.at(0).iter().any(|x| x.im.abs() > 1e-6) {
            say(
                "NOTICE",
                "the imaginary parts of the row at 0 Hz are ignored".into(),
            );
        }
        if !b.active_given && !b.data.gain.is_empty() {
            let key = if b.active {
                "active=0 if it is a passive part"
            } else {
                "active=1 if it is an active part"
            };
            say(
                "WARNING",
                format!("{}. .ac uses the data as they are; {key}", b.data.gain),
            );
        } else if !r.passive {
            say(
                "NOTICE",
                if q.sigma > 1.0 {
                    format!(
                        "active=1: gain, singular value up to {:.4} at {}",
                        q.sigma,
                        hz(q.sigma_f)
                    )
                } else {
                    "active=1: an active part, although its data shows no gain".into()
                },
            );
        } else if q.sigma > 1.0 + EXCESS {
            say(
                "WARNING",
                format!(
                    "not passive by {:.1e} at {} (measurement error?), used as it is",
                    q.sigma - 1.0,
                    hz(q.sigma_f)
                ),
            );
        }
        if let Some(h) = &r.dc.hint {
            let ports: Vec<String> = h.ports.iter().map(|p| (p + 1).to_string()).collect();
            let s = if ports.len() > 1 { "s" } else { "" };
            let at = if h.between { "between" } else { "to ground at" };
            say(
                "WARNING",
                format!(
                    "the small impedance {at} port{s} {} rises a little towards 0 Hz, as with a \
                     capacitor of about {} in series, but not more than an error of a measurement \
                     could: if it is a capacitor, dc= has to say so (dc=thru for one to ground, \
                     dc=open for one between the ports)",
                    ports.join(", "),
                    farad(h.c),
                ),
            );
        }
        match r.dc.from {
            DcFrom::Row => {}
            DcFrom::LowEnd => say(
                "WARNING",
                format!(
                    "no value at 0 Hz; continued from the low end: {} (S within {:.1e}). A \
                     capacitor, a transformer or a coil to ground that acts only far below {} cannot be \
                     seen in this file; \
                     dc= sets the value",
                    r.ohms(),
                    r.dc.error,
                    hz(f1)
                ),
            ),
            DcFrom::Likely(how) => say(
                "WARNING",
                format!(
                    "no value at 0 Hz, and the low end of the data ({}) does not show it; taken as \
                     most likely: {} ({}; {:.1e} from S at the first point). .op, .dc and the start of \
                     .tran depend on it; dc= sets the value",
                    hz(f1),
                    r.ohms(),
                    reason(how),
                    r.dc.step
                ),
            ),
            DcFrom::User if many && capacitor(&b.dc, net.at(first)) => {}
            DcFrom::User => say(
                "NOTICE",
                format!(
                    "dc= is {:.1e} away from S at the first point, {}",
                    r.dc.step,
                    hz(f1)
                ),
            ),
        }
        // the model for .tran knows from where on
        let said = || {
            let known = |t: &String| t.starts_with(TOO_FAR);
            has_tran(c) && matches!(&*model_of(b, &r), Ok(m) if m.warnings.iter().any(known))
        };
        if q.coarse > COARSE && !said() {
            say(
                "WARNING",
                format!(
                    "the points are too far apart near {}: the values between them are wrong by \
                     about {:.1e}",
                    hz(q.coarse_f),
                    q.coarse
                ),
            );
        }
        // .tran has a mean of the row and the low end, the other analyses have the row
        let mut row = r.dc.from == DcFrom::Row
            && (!has_tran(c)
                || c.analyses
                    .iter()
                    .any(|a| !matches!(a, Analysis::Tran { .. })));
        if has_tran(c)
            && let Ok(fit) = &*model_of(b, &r)
        {
            row &= !fit.warnings.iter().any(|t| t.starts_with(HIDES));
            for (level, text) in snptran::lines(c, fit) {
                say(level, text);
            }
        }
        let unsure = || uncertain(&r.dc.s0, net.z0(), &Spread::of_row(net));
        if row && let Some(t) = r.unsure.get_or_init(unsure) {
            say("WARNING", t.clone());
        }
        let Some((lo, hi)) = range else { continue };
        if r.dc.from != DcFrom::Row && lo < f1 * (1.0 - 1e-9) {
            say(
                "NOTICE",
                format!(
                    "starts at {}, the analysis at {}: continued to the value at 0 Hz",
                    hz(f1),
                    hz(lo)
                ),
            );
        }
        if lo < f1 * (1.0 - 1e-9) {
            let (d, at) = *(r.doubt).get(vec![lo.to_bits()], || r.block.doubt(lo));
            if !(d <= DOUBT) {
                say(
                    "WARNING",
                    format!(
                        "it has no points between 0 Hz and {}, and its low end does not fix S there: \
                         uncertain by about {d:.1e} near {}; use a file that starts lower",
                        hz(f1),
                        hz(at)
                    ),
                );
            } else if r.dc.from == DcFrom::Row {
                say(
                    "NOTICE",
                    format!(
                        "it has no points between 0 Hz and {}, the analysis starts at {}: a smooth curve \
                         is taken there; a capacitance that changes below {} is not seen",
                        hz(f1),
                        hz(lo),
                        hz(f1)
                    ),
                );
            }
        }
        if hi > last * (1.0 + 1e-9) {
            say(
                "WARNING",
                format!(
                    "ends at {}, the analysis goes to {}: {}",
                    hz(last),
                    hz(hi),
                    match r.model {
                        Some(_) => "the model goes on, but nothing there was checked",
                        None => "the last value is kept",
                    }
                ),
            );
        }
        if noisy
            && let Some((a, b)) = r.block.noise_band()
            && (lo < a * (1.0 - 1e-9) || hi > b * (1.0 + 1e-9))
        {
            say(
                "WARNING",
                format!(
                    "its noise data covers {} to {}, the analysis {} to {}: the noise of the \
                     nearest row is kept outside",
                    hz(a),
                    hz(b),
                    hz(lo),
                    hz(hi)
                ),
            );
        }
    }
    grouped(&out)
}

/// The DC connections of an element for the floating-node rule of the core, from
/// S(0). A port is a connection between its two nodes unless it is open. Ports with the same `-`
/// node that conduct into each other are one group of `+` nodes; the `-` node belongs to it unless
/// the group passes every current on (equal voltages on all its ports drive no current).
pub fn dc_groups(c: &Circuit, inst: &Instance) -> Vec<Vec<u32>> {
    let Some(r) = card_of(c, inst).and_then(|b| resolve(b).ok()) else {
        return Vec::new();
    };
    let (n, s, z0) = (r.block.net().n(), &r.dc.s0, r.block.net().z0());
    let t = &inst.terminals;
    if t.len() != 2 * n {
        return Vec::new();
    }
    let joined = |i: usize, j: usize| {
        t[2 * i + 1] == t[2 * j + 1] && (s[i * n + j].abs() > OPEN || s[j * n + i].abs() > OPEN)
    };
    let mut seen = vec![false; n];
    let mut out = Vec::new();
    for i in 0..n {
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        let mut group = vec![i];
        let mut k = 0;
        while k < group.len() {
            for (j, seen) in seen.iter_mut().enumerate() {
                if !*seen && joined(group[k], j) {
                    *seen = true;
                    group.push(j);
                }
            }
            k += 1;
        }
        // current into port k with 1 V at every port of the group, times its reference
        let floats = group.iter().all(|&k| {
            let sum: f64 = (group.iter())
                .map(|&j| (z0[k] / z0[j]).sqrt() * s[k * n + j])
                .sum();
            (1.0 - sum).abs() <= OPEN
        });
        let mut nodes: Vec<u32> = group.iter().map(|&k| t[2 * k]).collect();
        if !floats {
            nodes.push(t[2 * i + 1]);
        }
        if nodes.len() > 1 {
            out.push(nodes);
        }
    }
    out
}

pub struct SnpElement;

impl DeviceKind for SnpElement {
    fn key(&self) -> &'static str {
        KEY
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::SParam
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut group = NPortGroup::default();
        for &i in insts {
            let c = cx.circuit();
            let inst = &c.instances[i as usize];
            let no = |key: &str, msg: String| {
                Decline::new(
                    format!("snp:{key}"),
                    Some(i),
                    format!("{}: {msg}", inst.name),
                )
            };
            params::check_known(inst, i, &["snp"], "snp:param")?;
            let card = card_of(c, inst).ok_or_else(|| no("card", "no .snp card".into()))?;
            let r = resolve(card).map_err(|(key, msg)| no(key, msg))?;
            let mut order = Vec::new();
            let tran: Option<Box<dyn Transient>> = if has_tran(c) {
                match model_of(card, &r).as_ref().as_ref().map(|m| &m.form) {
                    Ok(Form::Poles(m)) => Some(Box::new(ModelTran::new(m, inst.m))),
                    Ok(Form::Delay { model, ports }) => {
                        if !ports.iter().enumerate().all(|(i, p)| i == *p) {
                            order.clone_from(ports);
                        }
                        Some(Box::new(LineTran::new(&model.parallel(inst.m))))
                    }
                    Err(why) => {
                        return Err(no(
                            "tran",
                            format!("{}: no model for .tran: {why}", card.file),
                        ));
                    }
                }
            } else {
                None
            };
            let silent = silent(&r);
            let (n, t) = (r.block.net().n(), &inst.terminals);
            if t.len() != 2 * n {
                return Err(no("nodes", format!("{} nodes for {n} ports", t.len())));
            }
            let at = |k: usize| order.get(k).copied().unwrap_or(k);
            let ports = (0..n)
                .map(at)
                .map(|k| Port {
                    p: t[2 * k],
                    n: t[2 * k + 1],
                    probe: fs_ir::line_currents().get(k).copied(),
                    back: None,
                })
                .collect();
            let z0 = (0..n)
                .map(at)
                .map(|k| r.block.net().z0()[k] / inst.m)
                .collect();
            let src = SnpSource {
                z0,
                own: vec![C64::new(0.0, 0.0); order.len() * order.len()],
                order,
                card: r,
                s: vec![C64::new(0.0, 0.0); n * n],
                c: None,
            };
            let temp = (!silent).then(|| inst.temp.unwrap_or(cx.run().temp));
            match tran {
                Some(t) => group.add_transient(cx, i, ports, Box::new(src), t, temp),
                None => group.add(cx, i, ports, Box::new(src), temp),
            }
        }
        Ok(Some(Box::new(group)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_ir::SnpData;

    /// 2 ohm and 5 nH in series.
    fn data() -> SnpData {
        let f: Vec<f64> = (1..=40).map(|k| f64::from(k) * 1e7).collect();
        let point = |f: &f64| {
            let z = C64::new(2.0, std::f64::consts::TAU * f * 5e-9);
            let k = 1.0 / ((z.re + 100.0) * (z.re + 100.0) + z.im * z.im);
            let t = (100.0 * (z.re + 100.0) * k, -100.0 * z.im * k);
            let r = (1.0 - t.0, -t.1);
            [r, t, t, r]
        };
        SnpData {
            s: f.iter().flat_map(point).collect(),
            z0: vec![50.0; 2],
            f,
            ..SnpData::default()
        }
    }

    /// Up to three files keep their lines. For more there is one line with three names, and the ends of a
    /// number that differs; the number of a port stays, and so does a line that only one file has.
    #[test]
    fn many_files_say_it_once() {
        let f = ["a", "b", "c", "d", "e"];
        let line = |k: usize, level, part, text: String| Line {
            level,
            file: f[k],
            part,
            text,
        };
        let of = |n: usize| {
            let mut v = Vec::new();
            for k in 0..n {
                let at = [3.0, 20.0, 0.5, 7.0, 1.0][k];
                v.push(line(
                    k,
                    "WARNING",
                    None,
                    format!("ends at {}, port 1", hz(at * 1e5)),
                ));
                v.push(line(
                    k,
                    "NOTICE",
                    None,
                    format!("order {}, {at:.1e} off (2 %)", 4 * k + 8),
                ));
                v.push(line(k, "WARNING", Some(f[k]), "the file".into()));
            }
            v.push(line(1, "WARNING", None, "ends at 1 MHz, port 2".into()));
            grouped(&v)
        };
        let three = of(3);
        assert_eq!(three.len(), 10);
        assert_eq!(
            three[0],
            "WARNING: S-parameter file a: ends at 300 kHz, port 1"
        );
        assert_eq!(
            three[1],
            "NOTICE: S-parameter file a: order 8, 3.0e0 off (2 %)"
        );
        assert_eq!(three[2], "WARNING: S-parameter file a: a: the file");
        assert_eq!(
            of(5),
            [
                "WARNING: S-parameter files a, b, c and 2 more: ends at 50 kHz (c) .. 2 MHz (b), port 1",
                "NOTICE: S-parameter files a, b, c and 2 more: order 8 .. 24, 5.0e-1 .. 2.0e1 off (2 %)",
                "WARNING: S-parameter files a, b, c and 2 more: a, b, c and 2 more: the file",
                "WARNING: S-parameter file b: ends at 1 MHz, port 2",
            ]
        );
    }

    #[test]
    fn dc_of_a_capacitor() {
        // z = Z / 100 in series: S21 = 1 / (1 + z); y = 50 Y / 2 to ground: S21 = 1 / (1 + y)
        let of = |side: f64, re: f64, im: f64| {
            let d = (1.0 + re) * (1.0 + re) + im * im;
            let t = C64::new((1.0 + re) / d, -im / d);
            let r = C64::new(side * (1.0 - t.re), -side * t.im);
            [r, t, t, r]
        };
        for x in [1e-4, 0.1, 30.0] {
            assert!(capacitor(&SnpDc::Open, &of(1.0, 1e-5, -x)));
            assert!(!capacitor(&SnpDc::Open, &of(1.0, 1e-5, x)), "a coil");
            assert!(capacitor(&SnpDc::Thru, &of(-1.0, 1e-5, x)));
            assert!(!capacitor(&SnpDc::Open, &of(-1.0, 1e-5, x)));
            assert!(!capacitor(&SnpDc::Short, &of(1.0, 1e-5, -x)));
        }
    }

    /// Cards of one file share one preparation if they say the same, and only then; the name of the file
    /// stays that of each card.
    #[test]
    fn a_card_is_prepared_once() {
        let data = Arc::new(data());
        let card = |file: &str, dc, active| SnpBlock {
            name: "n".into(),
            file: file.into(),
            data: Arc::clone(&data),
            dc,
            active,
            max_error: None,
            active_given: false,
        };
        let of = |b: &SnpBlock| resolve(b).map_err(|e| e.1);
        let a = of(&card("a", SnpDc::Data, false)).unwrap();
        assert!(Arc::ptr_eq(
            &a,
            &of(&card("b", SnpDc::Data, false)).unwrap()
        ));
        let values = |r: f64| SnpDc::Values(vec![r, 1.0 - r, 1.0 - r, r]);
        let others = [
            card("a", SnpDc::Open, false),
            card("a", SnpDc::Data, true),
            card("a", values(0.02), false),
            card("a", values(0.03), false),
        ];
        let mut seen = vec![a];
        for b in &others {
            let r = of(b).unwrap();
            assert!(seen.iter().all(|x| !Arc::ptr_eq(x, &r)));
            // the result is that of a card alone with its data
            let alone = SnpBlock {
                data: Arc::new((*data).clone()),
                ..b.clone()
            };
            assert_eq!(of(&alone).unwrap().dc, r.dc);
            assert_eq!(r.block.net().s(), seen[0].block.net().s());
            seen.push(r);
        }
        assert_eq!(seen[3].dc.s0[0], 0.02);
        assert_eq!(seen[4].dc.s0[0], 0.03);
        for file in ["a", "b"] {
            let e = of(&card(file, values(1.5), false)).err().unwrap();
            assert!(e.starts_with(&format!("{file}: dc= has gain")), "{e}");
        }
    }
}
