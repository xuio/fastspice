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

use std::sync::Arc;

use fs_ir::{Analysis, Circuit, InstId, InstKind, Instance, SnpBlock, SnpDc};
use fs_sparam::block::{Block, COARSE, DOUBT, DcFrom, DcValue, Quality, dc_value};
use fs_sparam::impedance::{PartKind, part_kind};
use fs_sparam::low_end::Likely;
use fs_sparam::model::{Dc, hz, resistances};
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

/// `Err((key, message))`.
fn resolve(b: &SnpBlock) -> Result<Resolved, (&'static str, String)> {
    let no = |key, e: fs_sparam::Error| (key, format!("{}: {}", b.file, e.msg));
    let d = &*b.data;
    let c64 = |v: &(f64, f64)| C64::new(v.0, v.1);
    let net = NPort::new(d.f.clone(), d.z0.clone(), d.s.iter().map(c64).collect())
        .map_err(|e| no("file", e))?;
    let mut model = None;
    if !d.model.is_empty() {
        if b.dc != SnpDc::Data {
            let msg = "dc= does not go with a model file: its S(0) was fixed when it was made";
            return Err(("dc", format!("{}: {msg}", b.file)));
        }
        if b.max_error.is_some() {
            let msg = "maxerr= does not go with a model file: it belongs to `fastspice snp`";
            return Err(("maxerr", format!("{}: {msg}", b.file)));
        }
        if b.active_given {
            let msg = "active= does not go with a model file: it belongs to `fastspice snp`";
            return Err(("active", format!("{}: {msg}", b.file)));
        }
        // the key of no fit: those have more words
        let m = (d.fits).get(vec![0], || stored::decode(&d.model).map_err(|e| e.msg));
        if let Err(e) = &*m {
            return Err(("file", format!("{}: {e}", b.file)));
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
    let noisy = (net.clone().with_noise(noise_rows(b))).and_then(|n| Block::new(Arc::new(n), &dc));
    let (block, bad_noise) = match noisy {
        Ok(b) => (b, None),
        Err(e) => {
            let b = Block::new(Arc::new(net), &dc).map_err(|e| no("file", e))?;
            (b, Some(e.msg))
        }
    };
    Ok(Resolved {
        block,
        dc,
        passive,
        bad_noise,
        model,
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
    block: Block,
    model: Option<Arc<Fitted>>,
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
        match self.model.as_deref() {
            Some(Ok(m)) => self.s.copy_from_slice(&m.eval(f)),
            _ => self.block.s(f, &mut self.s),
        }
        self.c = self.block.waves(f, &self.s);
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

/// The log lines of all S-parameter files, one group per `.snp` card (cards that decline have
/// none): everything that is not simply the content of the file.
pub fn notices(c: &Circuit) -> Vec<String> {
    let mut out = Vec::new();
    if c.snps.is_empty() {
        return out;
    }
    let range = sweeps(c);
    let noisy = c.wants_noise();
    let mut uses: fs_ir::fx::FxHashMap<u32, usize> = Default::default();
    for &u in c.instances.iter().flat_map(|i| &i.terminals) {
        *uses.entry(u).or_default() += 1;
    }
    for (id, b) in c.snps.iter().enumerate() {
        let Ok(r) = resolve(b) else { continue };
        let mut say = |level: &str, text: String| {
            out.push(format!("{level}: S-parameter file {}: {text}", b.file));
        };
        let q = quality(b);
        let net = r.block.net();
        let f1 = net.f()[usize::from(net.f()[0] == 0.0)];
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
        if let Some(kind) = part_kind(net) {
            let mine = |i: &&Instance| {
                i.kind == InstKind::SParam
                    && params::num(&i.params, "snp").is_some_and(|k| k as usize == id)
            };
            for i in c.instances.iter().filter(mine) {
                let at = |u: u32| uses.get(&u).copied().unwrap_or(0);
                if let Some(e) = misplaced(kind, &i.terminals, at) {
                    say("WARNING", format!("{}: the file {e}", i.name));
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
                    resistances(&r.dc.s0, net.z0(), &Spread::of_low_end(net, r.dc.error)),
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
                    resistances(&r.dc.s0, net.z0(), &Spread::default()),
                    reason(how),
                    r.dc.step
                ),
            ),
            DcFrom::User => say(
                "NOTICE",
                format!(
                    "dc= is {:.1e} away from S at the first point, {}",
                    r.dc.step,
                    hz(f1)
                ),
            ),
        }
        if q.coarse > COARSE {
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
        if row && let Some(t) = uncertain(&r.dc.s0, net.z0(), &Spread::of_row(net)) {
            say("WARNING", t);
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
            let (d, at) = r.block.doubt(lo);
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
    out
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
                block: r.block,
                model: r.model,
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
