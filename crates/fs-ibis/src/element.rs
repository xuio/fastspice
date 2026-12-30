//! What the circuit element needs of an [`IbisPart`], in the form in which it is evaluated, and the
//! same as one list of numbers (the circuit description of the engine holds numbers only).

use crate::edges::{Drive, Guard};
use crate::ktab::{KTable, Method};
use crate::supply::{Curve, SupplyCurrent};
use crate::{CComp, Error, IbisPart, Level, Polarity, Pwl, SubmodelMode, Supply};

/// Largest change of `ku` or `kd` that a time step may miss because the input switched inside it.
pub const LATE_TOL: f64 = 1e-3;

/// A supply of the buffer: a voltage `offset` above one of the two supply nodes of the part.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rail {
    /// The node is `supply` (else `ground`).
    pub high: bool,
    pub offset: f64,
}

/// Index into [`Element::rails`].
pub const PULLUP: usize = 0;
pub const PULLDOWN: usize = 1;
pub const POWER_CLAMP: usize = 2;
pub const GND_CLAMP: usize = 3;

/// A current (or charge) into the pad as a function of the pad voltage above a rail.
#[derive(Clone, Debug, PartialEq)]
pub struct Branch {
    pub rail: usize,
    pub f: Pwl,
}

/// The comparator of the receiver.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Receiver {
    /// The output goes low below `lo` and high above `hi`; between them it stays.
    pub lo: f64,
    pub hi: f64,
    /// Both levels move by `factor` times the change of this rail from its nominal voltage.
    pub tracks: Option<(usize, f64)>,
}

/// A bus hold: a small driver on the rails of the pull-up and the pull-down, switched by the pad
/// voltage against node 0 ([`crate::BusHold`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Hold {
    /// Acts while the driver is off (0) and on (1).
    pub active: [bool; 2],
    pub pullup: Option<Pwl>,
    pub pulldown: Option<Pwl>,
    pub drive: Drive,
    pub rise: f64,
    pub fall: f64,
    pub off_delay: Option<f64>,
}

impl Hold {
    /// State at the start of a run for the pad voltage `v`, which was found with the hold low
    /// ("Bus Hold", tables 5 and 7 of the format).
    pub fn starts_high(&self, v: f64) -> bool {
        if self.off_delay.is_some() {
            // off: the side that does not exist is on
            return self.pullup.is_none();
        }
        if v <= self.rise && v < self.fall {
            false
        } else if v > self.rise && v >= self.fall {
            true
        } else {
            v > 0.5 * (self.rise + self.fall)
        }
    }
}

/// A clamp whose rail is offset for a while after a trigger ([`crate::PulsedClamp`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Pulse {
    /// As in [`Hold`].
    pub active: [bool; 2],
    /// [`POWER_CLAMP`] (starts when the pad rises through `trigger`) or [`GND_CLAMP`] (falls).
    pub rail: usize,
    pub clamp: Pwl,
    pub trigger: f64,
    /// Offset over the time since the trigger.
    pub offset: Pwl,
}

impl Pulse {
    /// Length of the pulse.
    pub fn length(&self) -> f64 {
        self.offset.x[self.offset.x.len() - 1]
    }
}

/// A buffer as a circuit element. Order of the terms of the pad current: pull-up, pull-down,
/// then the clamps in the order of the list, the bus holds, the pulsed clamps.
#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    /// Pull-up, pull-down, power clamp, ground clamp.
    pub rails: [Rail; 4],
    /// Nominal voltage of the nodes `supply` and `ground`.
    pub nominal: [f64; 2],
    pub pullup: Option<Pwl>,
    pub pulldown: Option<Pwl>,
    pub isso_pu: Option<Pwl>,
    pub isso_pd: Option<Pwl>,
    /// Clamps and terminations while the driver is off (0) and on (1).
    pub clamps: [Vec<Branch>; 2],
    /// Charges of the clamps (transit times), each while the driver is off (0) and on (1): the
    /// clamps of `odt=` bring their own.
    pub charges: Vec<([bool; 2], Branch)>,
    /// Capacitances from the pad to a rail, with [`SupplyCurrent::c_up`] at the supply.
    pub caps: Vec<(usize, f64)>,
    pub drive: Option<Drive>,
    /// Current from `supply` to `ground` while the driver is on, next to those of the tables.
    pub supply: Option<SupplyCurrent>,
    pub inverting: bool,
    /// The driver can be switched off; `true`: it is on while the enable input is low.
    pub enable: Option<bool>,
    pub receiver: Option<Receiver>,
    pub holds: Vec<Hold>,
    pub pulses: Vec<Pulse>,
}

impl IbisPart {
    /// The reasons why this part must not be simulated: everything the file says about it that
    /// would be left out without a trace in the waveforms.
    pub fn refusals(&self) -> Vec<Error> {
        let mut v = vec![];
        // the cause first: what is missing or contradicts itself may follow from it
        let ty = self.model_type;
        if ty.series() || ty == crate::ModelType::TrueDiff {
            let msg = format!("Model_type {} is not supported", ty.name());
            v.push(Error::at(self.line, msg));
        }
        for d in &self.declined {
            let msg = format!("{} is not supported", d.what);
            v.push(Error::at(d.line, msg));
        }
        for t in &self.triggered {
            let msg = format!("submodel {} (fall-back) is not supported", t.submodel.name);
            v.push(Error::at(t.submodel.line, msg));
        }
        for n in self.notes.iter().filter(|n| n.level == Level::Error) {
            v.push(Error::at(n.line, n.msg.clone()));
        }
        if ty.drives() && self.drive.is_none() && v.is_empty() {
            v.push(Error::at(self.line, "no switching tables"));
        }
        v
    }

    /// The element of this part. `odt`: a model whose clamps, terminations and thresholds count
    /// instead of the own ones while the driver is off.
    pub fn element(&self, odt: Option<&IbisPart>) -> Result<Element, Error> {
        for p in [Some(self), odt].into_iter().flatten() {
            if let Some(e) = p.refusals().into_iter().next() {
                let msg = format!("model {}: {}", p.name, e.msg);
                return Err(Error::at(e.line, msg));
            }
        }
        let s = &self.supplies;
        if let Some(o) = odt
            && o.supplies != *s
        {
            let msg = format!(
                "models {} and {} have different supply voltages",
                self.name, o.name
            );
            return Err(Error::at(o.line, msg));
        }
        let ecl = self.model_type.ecl();
        let high = |v: f64| Rail {
            high: true,
            offset: v - s.pullup,
        };
        let low = |v: f64| Rail {
            high: false,
            offset: v - s.pulldown,
        };
        let rails = [
            high(s.pullup),
            if ecl { high(s.pullup) } else { low(s.pulldown) },
            high(s.power_clamp),
            low(s.gnd_clamp),
        ];
        let mut charges = vec![];
        for (of, active) in [(Some(self), [odt.is_none(), true]), (odt, [true, false])] {
            let Some(of) = of else { continue };
            let t = &of.terminator;
            for (p, tt, rail) in [
                (&of.power_clamp, t.ttpower, POWER_CLAMP),
                (&of.gnd_clamp, t.ttgnd, GND_CLAMP),
            ] {
                if let (Some(p), true) = (p, tt > 0.0) {
                    let f = Pwl {
                        x: p.x.clone(),
                        y: p.y.iter().map(|y| tt * y).collect(),
                        lo: tt * p.lo,
                        hi: tt * p.hi,
                    };
                    charges.push((active, Branch { rail, f }));
                }
            }
        }
        let caps = match self.c_comp {
            CComp::Lumped(c) => vec![(PULLDOWN, c)],
            CComp::Split(c) => c.into_iter().enumerate().collect(),
        };
        // what `[Composite Current]` found at the supply is no longer at the ground: one capacitor
        // from the pad to each of the two
        let caps = match &self.supply_current {
            Some(i) if i.c_up != 0.0 => {
                let at = |high: bool| {
                    (caps.iter().filter(|c| rails[c.0].high == high)).fold(0.0, |s, c| s + c.1)
                };
                vec![
                    (POWER_CLAMP, at(true) + i.c_up),
                    (GND_CLAMP, at(false) - i.c_up),
                ]
            }
            _ => caps,
        };
        let caps = caps.into_iter().filter(|c| c.1 != 0.0).collect();
        let enable = (self.model_type.can_disable()).then_some(self.enable_active_low);
        // submodels that never act are left out: a driver without enable input is always on
        let modes = match (&self.drive, enable) {
            (Some(_), None) => [false, true],
            (None, _) => [true, false],
            _ => [true, true],
        };
        let (mut holds, mut pulses) = (vec![], vec![]);
        for (p, has) in [(Some(self), [odt.is_none(), true]), (odt, [true, false])] {
            let Some(p) = p else { continue };
            let when = |m: SubmodelMode| {
                let at = |d: usize| modes[d] && has[d] && m.active(d == 1);
                Some([at(0), at(1)]).filter(|a| a[0] || a[1])
            };
            for h in &p.holds {
                let Some(active) = when(h.mode) else { continue };
                holds.push(Hold {
                    active,
                    pullup: h.pullup.clone(),
                    pulldown: h.pulldown.clone(),
                    drive: h.drive.clone(),
                    rise: h.rise,
                    fall: h.fall,
                    off_delay: h.off_delay,
                });
            }
            for c in &p.pulsed {
                let Some(active) = when(c.mode) else { continue };
                pulses.push(Pulse {
                    active,
                    rail: if c.power { POWER_CLAMP } else { GND_CLAMP },
                    clamp: c.clamp.clone(),
                    trigger: c.trigger,
                    offset: c.offset.clone(),
                });
            }
        }
        Ok(Element {
            rails,
            nominal: [s.pullup, s.pulldown],
            pullup: self.pullup.clone(),
            pulldown: self.pulldown.clone(),
            isso_pu: self.isso_pu.clone(),
            // the pull-down of an ECL output hangs on the supply: the table does not describe it
            isso_pd: self.isso_pd.clone().filter(|_| !ecl),
            clamps: [odt.unwrap_or(self).clamps(false), self.clamps(true)],
            charges,
            caps,
            drive: self.drive.clone(),
            supply: self.supply_current.clone(),
            inverting: self.polarity == Polarity::Inverting,
            enable,
            receiver: odt
                .and_then(IbisPart::comparator)
                .or_else(|| self.comparator()),
            holds,
            pulses,
        })
    }

    fn clamps(&self, driving: bool) -> Vec<Branch> {
        let mut v = vec![];
        let mut add = |rail: usize, f: &Option<Pwl>| {
            if let Some(f) = f {
                v.push(Branch { rail, f: f.clone() });
            }
        };
        let r = |r: Option<f64>| r.map(|r| resistor(1.0 / r));
        add(POWER_CLAMP, &self.power_clamp);
        add(GND_CLAMP, &self.gnd_clamp);
        add(POWER_CLAMP, &r(self.terminator.rpower));
        add(GND_CLAMP, &r(self.terminator.rgnd));
        for c in self.static_clamps.iter().filter(|c| c.active(driving)) {
            add(POWER_CLAMP, &c.power_clamp);
            add(GND_CLAMP, &c.gnd_clamp);
        }
        v
    }

    fn comparator(&self) -> Option<Receiver> {
        // the levels of a pair say nothing about one pin, and the defaults of the format neither
        let t = self
            .thresholds
            .filter(|t| !(t.assumed && t.vdiff.is_some()))?;
        let rail = |s: Supply| match s {
            Supply::Pullup => Some(PULLUP),
            Supply::Pulldown => Some(PULLDOWN),
            Supply::PowerClamp => Some(POWER_CLAMP),
            Supply::GndClamp => Some(GND_CLAMP),
            Supply::External => None,
        };
        let (lo, hi) = match t.hysteresis {
            // the guaranteed levels: the latest switching in both directions
            Some(h) => (h.fall_min, h.rise_max),
            None => (t.vinl, t.vinh),
        };
        // crossed levels (reported as a warning by the reader) would make it oscillate
        let (lo, hi) = if lo > hi { (hi, lo) } else { (lo, hi) };
        Some(Receiver {
            lo,
            hi,
            tracks: t.tracks.and_then(|(s, k)| Some((rail(s)?, k))),
        })
    }
}

fn resistor(g: f64) -> Pwl {
    Pwl {
        x: vec![0.0, 1.0],
        y: vec![0.0, g],
        lo: g,
        hi: g,
    }
}

impl KTable {
    /// How late after the switching of the input a time step may end before it has missed a change
    /// of more than `tol` of `ku` or `kd`; the length of the table when that never happens.
    pub fn slack(&self, tol: f64) -> f64 {
        let far = |i: usize| {
            let (u, d) = (self.ku[i] - self.ku[0], self.kd[i] - self.kd[0]);
            crate::fmax(u.abs(), d.abs())
        };
        crate::ktab::slack(&self.t, tol, far)
    }
}

struct Writer(Vec<f64>);

impl Writer {
    fn n(&mut self, n: usize) {
        self.0.push(n as f64);
    }
    fn b(&mut self, b: bool) {
        self.n(usize::from(b));
    }
    fn list(&mut self, v: &[f64]) {
        self.n(v.len());
        self.0.extend_from_slice(v);
    }
    fn opt<T>(&mut self, v: &Option<T>, f: impl Fn(&mut Writer, &T)) {
        self.b(v.is_some());
        if let Some(v) = v {
            f(self, v);
        }
    }
    fn pwl(&mut self, p: &Pwl) {
        self.list(&p.x);
        self.list(&p.y);
        self.0.extend([p.lo, p.hi]);
    }
    fn branch(&mut self, b: &Branch) {
        self.n(b.rail);
        self.pwl(&b.f);
    }
    fn branches(&mut self, v: &[Branch]) {
        self.n(v.len());
        for b in v {
            self.branch(b);
        }
    }
    fn curve(&mut self, c: &Curve) {
        self.list(&c.t);
        self.list(&c.i);
        self.list(&c.step);
    }
    fn active(&mut self, a: [bool; 2]) {
        self.b(a[0]);
        self.b(a[1]);
    }
    fn drive(&mut self, d: &Drive) {
        self.table(&d.rise);
        self.table(&d.fall);
        self.opt(&d.guard, |w, g| {
            w.0.extend(g.cover);
            w.0.extend([g.low, g.high, g.width]);
        });
    }
    fn table(&mut self, t: &KTable) {
        self.list(&t.t);
        self.list(&t.ku);
        self.list(&t.kd);
        self.list(&t.step);
        self.0.extend([t.active.0, t.active.1]);
    }
}

struct Reader<'a>(&'a [f64]);

impl Reader<'_> {
    fn f(&mut self) -> Option<f64> {
        let (a, b) = self.0.split_first()?;
        self.0 = b;
        Some(*a)
    }
    fn n(&mut self, max: usize) -> Option<usize> {
        let v = self.f()?;
        (v >= 0.0 && v <= max as f64 && v == v.floor()).then_some(v as usize)
    }
    fn b(&mut self) -> Option<bool> {
        Some(self.n(1)? == 1)
    }
    fn list(&mut self) -> Option<Vec<f64>> {
        let n = self.n(self.0.len())?;
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        a.iter().all(|v| v.is_finite()).then(|| a.to_vec())
    }
    fn opt<T>(&mut self, f: impl Fn(&mut Self) -> Option<T>) -> Option<Option<T>> {
        Some(if self.b()? { Some(f(self)?) } else { None })
    }
    fn pwl(&mut self) -> Option<Pwl> {
        let p = Pwl {
            x: self.list()?,
            y: self.list()?,
            lo: self.f()?,
            hi: self.f()?,
        };
        let ok = p.x.len() >= 2 && p.x.len() == p.y.len() && rising(&p.x);
        (ok && p.lo.is_finite() && p.hi.is_finite()).then_some(p)
    }
    fn many<T>(&mut self, f: impl Fn(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let n = self.n(self.0.len())?;
        (0..n).map(|_| f(self)).collect()
    }
    fn branch(&mut self) -> Option<Branch> {
        Some(Branch {
            rail: self.n(3)?,
            f: self.pwl()?,
        })
    }
    fn branches(&mut self) -> Option<Vec<Branch>> {
        self.many(Reader::branch)
    }
    fn active(&mut self) -> Option<[bool; 2]> {
        Some([self.b()?, self.b()?])
    }
    fn drive(&mut self) -> Option<Drive> {
        Some(Drive::new(
            self.table()?,
            self.table()?,
            self.opt(|r| {
                Some(Guard {
                    cover: [r.f()?, r.f()?],
                    low: r.f()?,
                    high: r.f()?,
                    width: r.f()?,
                })
            })?,
        ))
    }
    fn curve(&mut self) -> Option<Curve> {
        let c = Curve {
            t: self.list()?,
            i: self.list()?,
            step: self.list()?,
        };
        let n = c.t.len();
        let ok = n >= 2 && c.i.len() == n && c.step.len() == n - 1;
        (ok && rising(&c.t) && c.step.iter().all(|h| *h > 0.0)).then_some(c)
    }
    fn table(&mut self) -> Option<KTable> {
        let t = KTable {
            t: self.list()?,
            ku: self.list()?,
            kd: self.list()?,
            step: self.list()?,
            active: (self.f()?, self.f()?),
            method: Method::TwoWaveforms,
            lines: [0; 2],
            det: 0.0,
            singular: 0,
            end_error: [0.0; 4],
        };
        let n = t.t.len();
        let ok = n >= 2 && t.ku.len() == n && t.kd.len() == n && t.step.len() == n - 1;
        (ok && rising(&t.t) && t.step.iter().all(|h| *h > 0.0)).then_some(t)
    }
}

fn rising(x: &[f64]) -> bool {
    x.windows(2).all(|w| w[0] < w[1])
}

/// First number of the list: version of the layout.
const LAYOUT: f64 = 4.0;

impl Element {
    /// All numbers of the element in a fixed order. How a table was found is not part of it.
    pub fn encode(&self) -> Vec<f64> {
        let mut w = Writer(vec![LAYOUT]);
        for r in &self.rails {
            w.b(r.high);
            w.0.push(r.offset);
        }
        w.0.extend(self.nominal);
        for p in [&self.pullup, &self.pulldown, &self.isso_pu, &self.isso_pd] {
            w.opt(p, Writer::pwl);
        }
        for c in &self.clamps {
            w.branches(c);
        }
        w.n(self.charges.len());
        for (active, b) in &self.charges {
            w.active(*active);
            w.branch(b);
        }
        w.n(self.caps.len());
        for (rail, c) in &self.caps {
            w.n(*rail);
            w.0.push(*c);
        }
        w.opt(&self.drive, Writer::drive);
        w.opt(&self.supply, |w, s| {
            w.curve(&s.rise);
            w.curve(&s.fall);
            w.0.extend([s.c_up, s.size]);
        });
        w.b(self.inverting);
        w.opt(&self.enable, |w, low| w.b(*low));
        w.opt(&self.receiver, |w, r| {
            w.0.extend([r.lo, r.hi]);
            w.opt(&r.tracks, |w, (rail, k)| {
                w.n(*rail);
                w.0.push(*k);
            });
        });
        w.n(self.holds.len());
        for h in &self.holds {
            w.active(h.active);
            w.opt(&h.pullup, Writer::pwl);
            w.opt(&h.pulldown, Writer::pwl);
            w.drive(&h.drive);
            w.0.extend([h.rise, h.fall]);
            w.opt(&h.off_delay, |w, d| w.0.push(*d));
        }
        w.n(self.pulses.len());
        for p in &self.pulses {
            w.active(p.active);
            w.n(p.rail);
            w.pwl(&p.clamp);
            w.0.push(p.trigger);
            w.pwl(&p.offset);
        }
        w.0
    }

    /// The element of a list made by [`Element::encode`]; `None` for any other list.
    pub fn decode(v: &[f64]) -> Option<Element> {
        let mut r = Reader(v);
        if r.f()? != LAYOUT {
            return None;
        }
        let mut rails = [Rail {
            high: false,
            offset: 0.0,
        }; 4];
        for x in &mut rails {
            *x = Rail {
                high: r.b()?,
                offset: r.f()?,
            };
        }
        let e = Element {
            rails,
            nominal: [r.f()?, r.f()?],
            pullup: r.opt(Reader::pwl)?,
            pulldown: r.opt(Reader::pwl)?,
            isso_pu: r.opt(Reader::pwl)?,
            isso_pd: r.opt(Reader::pwl)?,
            clamps: [r.branches()?, r.branches()?],
            charges: r.many(|r| Some((r.active()?, r.branch()?)))?,
            caps: {
                let n = r.n(4)?;
                (0..n)
                    .map(|_| Some((r.n(3)?, r.f()?)))
                    .collect::<Option<_>>()?
            },
            drive: r.opt(Reader::drive)?,
            supply: r.opt(|r| {
                Some(SupplyCurrent {
                    rise: r.curve()?,
                    fall: r.curve()?,
                    c_up: r.f().filter(|c| c.is_finite())?,
                    size: r.f().filter(|s| *s > 0.0 && s.is_finite())?,
                })
            })?,
            inverting: r.b()?,
            enable: r.opt(Reader::b)?,
            receiver: r.opt(|r| {
                Some(Receiver {
                    lo: r.f()?,
                    hi: r.f()?,
                    tracks: r.opt(|r| Some((r.n(3)?, r.f()?)))?,
                })
            })?,
            holds: r.many(|r| {
                Some(Hold {
                    active: r.active()?,
                    pullup: r.opt(Reader::pwl)?,
                    pulldown: r.opt(Reader::pwl)?,
                    drive: r.drive()?,
                    rise: r.f()?,
                    fall: r.f()?,
                    off_delay: r.opt(Reader::f)?,
                })
            })?,
            pulses: r.many(|r| {
                Some(Pulse {
                    active: r.active()?,
                    rail: r.n(3)?,
                    clamp: r.pwl()?,
                    trigger: r.f()?,
                    offset: r.pwl()?,
                })
            })?,
        };
        r.0.is_empty().then_some(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selfmade::{Contents, OdtForm, Toy, file};
    use crate::{Corner, Ibis, PartOptions};

    fn part(o: &Contents) -> IbisPart {
        let f = Ibis::read(file("M", &Toy::cmos(), o).into_bytes()).unwrap();
        let n = f.models[0].name.clone();
        f.part(&n, Corner::Typ, &PartOptions::default()).unwrap()
    }

    #[test]
    fn the_list_of_numbers_is_the_element() {
        for odt in [None, Some((OdtForm::Submodel, 50.0))] {
            let o = Contents {
                isso: true,
                composite: true,
                odt,
                ..Contents::default()
            };
            let e = part(&o).element(None).unwrap();
            assert_eq!(e.clamps[0].len() > e.clamps[1].len(), odt.is_some());
            let v = e.encode();
            let d = Element::decode(&v).unwrap();
            assert_eq!(d.encode(), v);
            assert_eq!(d.clamps, e.clamps);
            assert!(e.supply.is_some() && d.supply == e.supply);
            // damaged lists are refused, never read past their end
            for n in 0..v.len().min(400) {
                assert!(Element::decode(&v[..n]).is_none());
            }
            assert!(Element::decode(&[&v[..], &[0.0]].concat()).is_none());
        }
    }

    #[test]
    fn the_currents_are_those_of_the_part() {
        let o = Contents {
            odt: Some((OdtForm::Submodel, 50.0)),
            ..Contents::default()
        };
        let p = part(&o);
        let e = p.element(None).unwrap();
        for driving in [false, true] {
            for v in [-0.7, 0.0, 0.31, 0.6, 1.2, 1.9] {
                let want = p.clamps_at(v).0 + p.submodels_at(v, driving).0;
                let got = e.clamps[usize::from(driving)].iter().fold(0.0, |i, b| {
                    let r = e.rails[b.rail];
                    let node = e.nominal[usize::from(!r.high)];
                    i + b.f.at(v - (node + r.offset)).0
                });
                assert!((got - want).abs() < 1e-15, "{driving} {v}: {got} {want}");
            }
        }
    }

    #[test]
    fn slack_ends_where_the_edge_begins() {
        let p = part(&Contents::default());
        let q = &p.drive.as_ref().unwrap().rise;
        let s = q.slack(LATE_TOL);
        assert!(s > 0.0 && s < q.active.0, "{s:e} {:?}", q.active);
        let (a, b) = (q.at(s), q.at(0.0));
        let d = crate::fmax((a.0 - b.0).abs(), (a.1 - b.1).abs());
        assert!((d - LATE_TOL).abs() < 1e-9, "{d:e}");
    }

    #[test]
    fn a_part_with_something_left_out_is_refused() {
        let mut p = part(&Contents::default());
        assert!(p.refusals().is_empty());
        p.declined.push(crate::Unsupported {
            what: "[Driver Schedule]".into(),
            line: 7,
            class: crate::Class::Declined,
        });
        let e = p.element(None).unwrap_err();
        assert!(e.to_string().starts_with("line 7: model "), "{e}");
    }
}
