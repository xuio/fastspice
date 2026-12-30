//! `.noise ... hb`: the noise of a circuit while the large signal of the deck's `.hb` card
//! is on. The swept frequency `f` is the OUTPUT frequency; the input source counts at the sideband
//! the card names (`f + sum k_i f_i`, signed).
//!
//! One solve of the transposed system per frequency (`Small::transposed`) gives `z_k`, the effect
//! of 1 A at `f + f_k` on the output, for every pair of nodes and every sideband `k`. A source with
//! the current `m(t) n(t)`, `n` stationary with the density `S`, takes the noise at `f + f_l` to
//! the output with `H_l = sum_k z_k M_(k-l)`, `M` the spectrum of `m`; the density there is the sum
//! of `|H_l|^2 S(|f + f_l|)` over all `l` of the sample grid and all sources (Okumura, Tanimoto,
//! Itakura, Sugawara, IEEE Trans. CAD 12(5), 1993). Every source, white or not, goes through the
//! same sum over the same `l`; a source that does not change has only `M_0`.
//!
//! `m(t)` is the root of the device's own density along the large signal, with the direction of
//! the current for flicker noise (`fs_dev::api::noise::Moving`).
//!
//! Tones with a common divisor: several index vectors stand for one frequency. A small signal
//! there may be written under any of them with the same answer, so it counts once, under the
//! lowest one; the output is the sum over all that stand for `f` itself.

use fs_dev::api::noise::{CTOK, Moving, Psd};
use fs_dev::api::{Init, IterCx, Mode, Phase};
use fs_ir::output::{RowFlags, RowMeta, RowSink};
use fs_lu::{C64, Scalar};

use super::ac::{
    CHECK_DENSE, edge_share, edges, given, larger, measured, named, rank, settled, tag,
};
use super::beyond::{Above, Further, ROUNDS, Solved, continued};
use super::events::Doubt;
use super::set::FreqSet;
use super::small::{Sideband, Small, conj, failed, w_of};
use super::solve::add;
use super::{FLOAT, Hb, Spec, bad, solve_hb, step_cx};
use crate::ac::{dc_step, engine_err};
use crate::engine::Engine;
use crate::noise::{Layout, NoiseSpec, correlated, layout, noise_columns};
use crate::plan::Plan;
use crate::sim::{Diag, RunStats, SimError};

/// More harmonics may move the output noise, a gain or the share of a part by this without a word.
const MOVE: f64 = 0.01;
/// The gain solved forward and transposed, relative to the largest gain of a sideband: a larger
/// difference is said, and one above the second value is no result.
const RECIPROCAL: f64 = 1e-4;
const RECIPROCAL_WORST: f64 = 1e-2;
/// Another sideband with this much more gain than the input's own is said.
const OTHER: f64 = 10.0;
/// Values of the sources that move, all samples (256 MB).
const MAX_VALUES: usize = 1 << 25;
/// The frequency that stands for 0 Hz, in shares of the lowest tone.
const STILL: f64 = 1e-6;
/// Source temperature of the noise figure, K.
const T_REF: f64 = 290.0;

/// The sideband of the input against the tones of the `.hb` card.
pub(crate) fn input_side(k: &mut Vec<i32>, hb: &super::HbSpec) -> Result<(), fs_dev::api::Decline> {
    let n = hb.set.tones.len();
    if k.is_empty() {
        *k = vec![0; n];
    }
    if k.len() != n {
        return Err(bad(
            "fs:hb:noise",
            format!(
                ".noise ... hb {}: {} number(s) for {n} tone(s) of .hb",
                tag(k),
                k.len()
            ),
        ));
    }
    if hb.set.named(k).is_none() {
        return Err(bad(
            "fs:hb:noise",
            format!(
                ".noise ... hb {}: this sideband is not in the frequency set of .hb; raise order= \
                 or maxorder= there",
                tag(k)
            ),
        ));
    }
    Ok(())
}

/// A source that is the same all the time.
pub(super) struct Steady {
    pub slot: usize,
    pub a: usize,
    pub b: usize,
    pub psd: Psd,
    plain: Psd,
}

/// A source that moves with the large signal: `m[sample]`, the density of `n` is `1 / f^ef`.
pub(super) struct Moves {
    pub slot: usize,
    pub a: usize,
    pub b: usize,
    pub ef: Option<f64>,
    pub m: Vec<f64>,
    plain: Option<Vec<f64>>,
}

/// The noise sources along the large signal.
pub(super) struct Sources {
    pub steady: Vec<Steady>,
    pub moving: Vec<Moves>,
    /// Instances whose channel noise is not the formula of `.noise` somewhere.
    pub linear: Vec<u32>,
}

/// `(numerator, exponent)`: the density is `num / f^ef`.
pub(super) fn shape(p: Psd) -> (f64, Option<f64>) {
    match p {
        Psd::White(v) => (v, None),
        Psd::OverF(n) => (n, Some(1.0)),
        Psd::OverPowF { num, den, ef } => (num / den, Some(ef)),
    }
}

/// Without bound at 0 Hz: flicker noise. A capacitor with `Rser=` has an exponent of -2.
pub(super) fn infinite(ef: Option<f64>) -> bool {
    ef.is_some_and(|e| e > 0.0)
}

pub(super) fn density(ef: Option<f64>, f: f64) -> f64 {
    match ef {
        None => 1.0,
        Some(1.0) => 1.0 / f,
        Some(ef) => 1.0 / fs_libm::pow(f, ef),
    }
}

pub(super) fn power(z: C64) -> f64 {
    z.re * z.re + z.im * z.im
}

/// The amplitude of a source at one instant.
fn amplitude(m: &Moving, psd: Psd) -> Result<f64, SimError> {
    let (num, ef) = shape(psd);
    if !(num.is_finite() && num >= 0.0) {
        return Err(SimError::Internal(format!(
            "invalid noise source: k={} ({},{}) {psd:?}",
            m.k, m.a, m.b
        )));
    }
    let sign = if ef.is_none() {
        1.0
    } else {
        m.sign.unwrap_or(1.0)
    };
    Ok(sign * num.sqrt())
}

impl<E: Engine> Hb<'_, E> {
    /// The devices' sources at every sample of the present set, for the solution `v` whose states
    /// the set has. The small-signal load of the operating point is there again afterwards.
    pub(super) fn sources(&mut self, v: &Spec, lay: &Layout) -> Result<Sources, SimError> {
        let p = self.p;
        let ns = self.sp.set.samples();
        let wave: Vec<Vec<f64>> = v.iter().map(|s| self.sp.time_of(s, false)).collect();
        let sc = dc_step(p);
        let ic = IterCx {
            step: &sc,
            mode: Mode {
                phase: Phase::DcOp,
                init: Init::Float,
            },
            iter: 1,
            lin_check: false,
        };
        // no charge current in the junctions: the shot noise is that of the conduction current
        let still = step_cx(p, 0.0, 0.0);
        let mut first: Vec<(usize, Moving)> = Vec::new();
        // index of a source that moves
        let mut at: Vec<Option<usize>> = Vec::new();
        let mut moving: Vec<Moves> = Vec::new();
        let mut linear = std::collections::BTreeSet::new();
        let mut now: Vec<(usize, Moving)> = Vec::new();
        let mut x = self.nowhere();
        for j in 0..ns {
            if let Some(stop) = self.e.interrupt() {
                stop();
            }
            for (w, &u) in wave.iter().zip(&self.nl) {
                x[u] = w[j];
            }
            self.e.set_x(&x);
            self.e.hb_put_state(&self.sp.states[j]);
            let load = IterCx {
                step: &still,
                mode: FLOAT,
                iter: 2,
                lin_check: false,
            };
            (self.e.hb_sample(&self.grid_groups, &load, false))
                .map_err(|x| engine_err(x, ".ac hb"))?;
            self.e
                .ac_load(&ic)
                .map_err(|x| engine_err(x, ".ac hb: noise load"))?;
            now.clear();
            self.e.noise_moving(&mut |g, m| now.push((g, m)));
            if j == 0 {
                for (g, m) in &now {
                    let names = &p.groups[*g].noise_names;
                    let (a, b) = (m.a as usize, m.b as usize);
                    if m.k as usize >= names.len() || a >= p.n_unk || b >= p.n_unk {
                        return Err(SimError::Internal(format!(
                            "invalid noise source: group {g}: k={} ({a},{b})",
                            m.k
                        )));
                    }
                }
                first.clone_from(&now);
                at = vec![None; now.len()];
            }
            let same = |(g, m): &(usize, Moving), (h, n): &(usize, Moving)| {
                (g, m.k, m.a, m.b, shape(m.psd).1) == (h, n.k, n.a, n.b, shape(n.psd).1)
            };
            if now.len() != first.len() || !now.iter().zip(&first).all(|(a, b)| same(a, b)) {
                return Err(SimError::Internal(
                    "the list of noise sources moves with the large signal".into(),
                ));
            }
            for (i, ((g, m), (_, m0))) in now.iter().zip(&first).enumerate() {
                let inst = p.groups[*g].noise_names[m.k as usize].0;
                if m.plain.is_some() {
                    linear.insert(inst);
                }
                let level = amplitude(m, m.psd)?;
                let plain = amplitude(m, m.plain.unwrap_or(m.psd))?;
                let (l0, p0) = (
                    amplitude(m0, m0.psd)?,
                    amplitude(m0, m0.plain.unwrap_or(m0.psd))?,
                );
                if at[i].is_none() && (level != l0 || plain != p0) {
                    if shape(m.psd).1.is_some() && m.sign.is_none() {
                        return Err(failed(format!(
                            "the flicker noise of {} has no direction in this device model",
                            p.circuit.instances[inst as usize].name
                        )));
                    }
                    if (moving.len() + 1) * ns > MAX_VALUES {
                        return Err(failed(format!(
                            "too many noise sources that move with the large signal for {ns} \
                             samples; lower order= in .hb"
                        )));
                    }
                    at[i] = Some(moving.len());
                    moving.push(Moves {
                        slot: lay.slot[lay.goff[*g] + m.k as usize],
                        a: m.a as usize,
                        b: m.b as usize,
                        ef: shape(m.psd).1,
                        m: vec![l0; ns],
                        plain: (p0 != l0).then(|| vec![p0; ns]),
                    });
                }
                if let Some(at) = at[i] {
                    let o = &mut moving[at];
                    if o.plain.is_none() && plain != level {
                        // the same as the level until now
                        o.plain = Some(o.m.clone());
                    }
                    o.m[j] = level;
                    if let Some(v) = &mut o.plain {
                        v[j] = plain;
                    }
                }
            }
        }
        let steady = (first.iter().zip(&at))
            .filter(|(_, at)| at.is_none())
            .map(|((g, m), _)| Steady {
                slot: lay.slot[lay.goff[*g] + m.k as usize],
                a: m.a as usize,
                b: m.b as usize,
                psd: m.psd,
                plain: m.plain.unwrap_or(m.psd),
            })
            .collect();
        self.e.set_x(&self.x_op);
        self.e.hb_put_state(&self.sp.states[0]);
        self.e
            .ac_load(&ic)
            .map_err(|x| engine_err(x, ".hb small-signal load"))?;
        Ok(Sources {
            steady,
            moving,
            linear: linear.into_iter().collect(),
        })
    }
}

/// The frequencies of the sample grid, where noise enters: shift, position of the opposite index
/// vector.
pub(super) struct Places {
    grid: Vec<(f64, usize)>,
}

impl Places {
    pub fn new(set: &FreqSet) -> Places {
        let n = set.base.len();
        let zero = vec![0; n];
        let mut grid: Vec<(f64, usize)> = (0..set.samples())
            .map(|mut p| {
                let mut k = vec![0i32; n];
                for (k, &g) in k.iter_mut().zip(&set.grid).rev() {
                    let i = p % g;
                    p /= g;
                    *k = if 2 * i < g {
                        i as i32
                    } else {
                        i as i32 - g as i32
                    };
                }
                let f = k.iter().zip(&set.base).map(|(&k, &t)| f64::from(k) * t);
                (f.sum(), set.pos(&zero, &k, -1))
            })
            .collect();
        grid.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        Places { grid }
    }
}

/// The output density at one frequency.
pub(super) struct Sum {
    /// Per power slot; `None`: infinite (flicker noise at 0 Hz).
    pub pw: Vec<Option<f64>>,
    /// The total with the channel noise of `.noise` minus the total.
    pub plain: f64,
}

impl Sum {
    fn add(&mut self, slot: usize, v: f64) {
        if let Some(s) = &mut self.pw[slot] {
            *s += v;
        }
    }

    pub fn total(&self) -> Option<f64> {
        self.pw.iter().try_fold(0.0, |s, v| v.map(|v| s + v))
    }

    /// The column of each part, squared.
    fn parts(&self, lay: &Layout) -> Vec<Option<f64>> {
        (lay.cols.iter())
            .map(|&(a, b)| (self.pw[a..b].iter()).try_fold(0.0, |s: f64, v| v.map(|v| s + v)))
            .collect()
    }
}

/// Everything the density needs on one frequency set.
pub(super) struct Table<'a> {
    pub src: Sources,
    pub at: Places,
    pub lay: &'a Layout,
    pub freq: bool,
}

impl Table<'_> {
    /// `z[side][unknown - 1]` of the transposed solve at `f`.
    pub fn sum<E: Engine>(
        &self,
        hb: &mut Hb<'_, E>,
        sides: &[Sideband],
        z: &[Vec<C64>],
        f: f64,
    ) -> Result<Sum, SimError> {
        let zero = |shift: f64| hb.sp.set.zero(f, shift);
        let effect = |s: usize, a: usize, b: usize| {
            let at = |u: usize| if u == 0 { C64::ZERO } else { z[s][u - 1] };
            at(a).sub(at(b))
        };
        let mut o = Sum {
            pw: vec![Some(0.0); self.lay.nslots],
            plain: 0.0,
        };
        for q in &self.src.steady {
            let flicker = infinite(shape(q.psd).1);
            for (s, side) in sides.iter().enumerate() {
                let h = power(effect(s, q.a, q.b));
                if h == 0.0 || shape(q.psd).0 == 0.0 && q.plain == q.psd {
                    continue;
                }
                if flicker && zero(side.shift) {
                    o.pw[q.slot] = None;
                    continue;
                }
                let fs = (f + side.shift).abs();
                let v = h * q.psd.at(fs);
                o.add(q.slot, v);
                if q.plain != q.psd {
                    o.plain += h * q.plain.at(fs) - v;
                }
            }
        }
        let ns = hb.sp.set.samples();
        // the densities by exponent, the waveform by the pair of nodes: neighbours share them
        let mut shapes: Vec<(Option<f64>, Vec<f64>)> = Vec::new();
        let mut wave = ((0, 0), vec![C64::ZERO; ns], false);
        for q in &self.src.moving {
            if (q.a, q.b) != wave.0 {
                wave = ((q.a, q.b), vec![C64::ZERO; ns], false);
                for (s, side) in sides.iter().enumerate() {
                    let h = effect(s, q.a, q.b);
                    wave.1[side.opposite] = h;
                    wave.2 |= power(h) > 0.0;
                }
                if wave.2 {
                    hb.sp.ft.inverse(&mut wave.1);
                }
            }
            if !wave.2 {
                continue;
            }
            let n = shapes.iter().position(|s| s.0 == q.ef).unwrap_or_else(|| {
                let v = (self.at.grid.iter())
                    .map(|g| match q.ef {
                        ef if infinite(ef) && zero(g.0) => f64::INFINITY,
                        ef => density(ef, (f + g.0).abs()),
                    })
                    .collect();
                shapes.push((q.ef, v));
                shapes.len() - 1
            });
            let part = |m: &[f64]| {
                let mut y: Vec<C64> = (wave.1.iter().zip(m))
                    .map(|(w, m)| C64::new(w.re * m, w.im * m))
                    .collect();
                hb.sp.ft.forward(&mut y);
                let mut sum = 0.0;
                for (&(_, p), &d) in self.at.grid.iter().zip(&shapes[n].1) {
                    sum += power(y[p]) * d;
                }
                sum
            };
            let v = part(&q.m);
            if v == f64::INFINITY || v.is_nan() {
                o.pw[q.slot] = None;
                continue;
            }
            o.add(q.slot, v);
            if let Some(m) = &q.plain {
                o.plain += part(m) - v;
            }
        }
        if self.freq {
            for (z, side) in z.iter().zip(sides) {
                let fs = f + side.shift;
                let mut x = vec![C64::ZERO];
                x.extend(z.iter().map(|z| if fs < 0.0 { conj(*z) } else { *z }));
                // a line has no small-signal cells at 0 Hz: its noise there is the limit
                let fs = if zero(side.shift) {
                    let low = hb
                        .sp
                        .set
                        .tones
                        .iter()
                        .copied()
                        .fold(f64::INFINITY, fs_spec::fmin);
                    STILL * low
                } else {
                    fs.abs()
                };
                hb.e.ac_freq(w_of(fs));
                let mut got: Vec<(usize, f64)> = Vec::new();
                let wrong = correlated(hb.p, hb.e, &[&x], fs, |g, k, c| {
                    got.push((self.lay.slot[self.lay.goff[g] + k], c[0].re));
                });
                if let Some(e) = wrong {
                    return Err(e);
                }
                for (slot, v) in got {
                    o.add(slot, v);
                }
            }
        }
        Ok(o)
    }
}

/// The input source: its unit excitation as `(row - 1, value)`, and its own resistance.
struct Input {
    unit: Vec<(usize, f64)>,
    /// Power slot of `Rser=` and 290 K over its temperature.
    rser: Option<(usize, f64)>,
    nodes: (usize, usize),
    psd: f64,
}

/// 1 V or 1 A of the input source as `(row - 1, value)`.
pub(super) fn unit(p: &Plan, spec: &NoiseSpec) -> Vec<(usize, f64)> {
    let inst = &p.circuit.instances[spec.input as usize];
    let t = |i: usize| inst.terminals[i] as usize;
    let unit = if spec.input_is_i {
        vec![(t(0), -1.0), (t(1), 1.0)]
    } else {
        vec![(inst.branch.map_or(0, |b| b as usize), 1.0)]
    };
    (unit.into_iter())
        .filter(|u| u.0 != 0)
        .map(|(u, v)| (u - 1, v))
        .collect()
}

impl Input {
    fn new(p: &Plan, spec: &NoiseSpec, lay: &Layout, src: &Sources) -> Input {
        let inst = &p.circuit.instances[spec.input as usize];
        let mut o = Input {
            unit: unit(p, spec),
            rser: None,
            nodes: (0, 0),
            psd: 0.0,
        };
        // the front end makes `Rser=` of a voltage source a resistor `<name>#...` of its own
        let own = format!("{}#", inst.name.to_lowercase());
        let mut found = Vec::new();
        for (r, off) in p.groups.iter().zip(&lay.goff) {
            for (k, &(i, _)) in r.noise_names.iter().enumerate() {
                let x = &p.circuit.instances[i as usize];
                if x.flags.synthetic && x.name.to_lowercase().starts_with(&own) {
                    found.push(lay.slot[off + k]);
                }
            }
        }
        if let ([slot], false) = (found.as_slice(), spec.input_is_i)
            && let Some(q) = src.steady.iter().find(|q| q.slot == *slot)
            && let Psd::White(psd) = q.psd
            && psd > 0.0
            && p.run.temp + CTOK > 0.0
        {
            (o.rser, o.nodes, o.psd) =
                (Some((*slot, T_REF / (p.run.temp + CTOK))), (q.a, q.b), psd);
        }
        o
    }

    fn gain(&self, z: &[C64]) -> C64 {
        (self.unit.iter()).fold(C64::ZERO, |s, &(u, v)| {
            add(s, C64::new(v * z[u].re, v * z[u].im))
        })
    }

    /// The density at the output of `Rser` at 290 K from one sideband alone.
    fn thermal(&self, z: &[C64]) -> f64 {
        let at = |u: usize| if u == 0 { C64::ZERO } else { z[u - 1] };
        let hot = self.rser.map_or(0.0, |r| r.1);
        power(at(self.nodes.0).sub(at(self.nodes.1))) * self.psd * hot
    }
}

/// `.noise ... hb`: the large signal with its own checks and messages, then one transposed solve
/// over the sidebands per frequency.
pub(crate) fn run_noise_hb<E: Engine>(
    p: &Plan,
    (spec, k): (&NoiseSpec, &[i32]),
    e: &mut E,
    sink: &mut dyn RowSink,
    stats: &mut RunStats,
    diag: Diag,
) -> Result<(), SimError> {
    run(p, (spec, k), e, sink, stats, diag).map_err(|e| match e {
        // the solver under `.ac ... hb` is the same
        SimError::OpFailed { reason } => SimError::OpFailed {
            reason: reason.replace(".ac hb", ".noise hb"),
        },
        e => e,
    })
}

fn run<E: Engine>(
    p: &Plan,
    (spec, k): (&NoiseSpec, &[i32]),
    e: &mut E,
    sink: &mut dyn RowSink,
    stats: &mut RunStats,
    diag: Diag,
) -> Result<(), SimError> {
    if p.ss.hb.is_none() {
        return Err(SimError::NoAnalysis("hb"));
    }
    let s = solve_hb(p, e, stats, diag)?;
    let mut hb = s.hb;
    let pt = super::ac::exact(&mut hb, s.point)?;
    let mut small = pt.small(&hb)?;
    small.consider(&hb, hb.known()?);
    let lay = layout(p);
    let freq = (p.groups.iter()).any(|r| r.ac == fs_dev::api::AcSupport::Frequency);
    let table = Table {
        src: hb.sources(&pt.v, &lay)?,
        at: Places::new(&hb.sp.set),
        lay: &lay,
        freq,
    };
    hb.e.ac_sweep(spec.freqs.len() * small.sides.len());
    let input = Input::new(p, spec, &lay, &table.src);
    let side = |k: &[i32]| small.side(&hb.sp.set, k);
    let own = side(k).ok_or_else(|| failed(format!("no sideband @{}", tag(k))))?;
    stats.hb_lines = Some(hb.sp.set.sides_line(".noise hb", Some(k)));
    let minus: Vec<i32> = k.iter().map(|k| -k).collect();
    // (where `k` is no shift at all the image is the input itself: one band)
    let image = side(&minus).filter(|_| rank(k) > 0);

    // the gains of the other sidebands, by the rule of `.ac ... hb`
    let names = measured(&p.circuit, k.len());
    let mut list = hb.sp.set.all_names(spec.limit);
    list.retain(|name| name != k);
    list.extend_from_slice(&names);
    super::set::sort_names(&mut list);
    let shown: Vec<(Option<usize>, String)> = list.iter().map(|k| (side(k), tag(k))).collect();
    for k in names.iter().filter(|k| side(k).is_none()) {
        stats.notes.push(format!(
            "WARNING: .noise hb: the sideband @{} a .meas names is not in the frequency set of \
             .hb (NaN); raise order= or maxorder= there",
            tag(k)
        ));
    }
    let out = selector(p, spec);
    let mut cols = noise_columns(p, spec);
    let plain = cols.len();
    cols.extend(shown.iter().map(|(_, tag)| named("V(gain)", tag)));
    if input.rser.is_some() {
        cols.push("V(nfssb)".into());
        if image.is_some() {
            cols.push("V(nfdsb)".into());
        }
    }
    sink.begin("noise", &cols);
    sink.meta(&RowMeta {
        axis_log: spec.log,
        plain_columns: vec![false; cols.len()],
        ..RowMeta::default()
    });

    let edge = edges(&hb.sp.set, &small.sides);
    let mut worst = (0.0, 0);
    let mut most = Difference::default();
    let mut other = (0usize, 0.0, 0usize, 0.0);
    let mut endless: Option<f64> = None;
    let mut doubt = Doubt::default();
    let mut done: Vec<Point> = Vec::with_capacity(spec.freqs.len());
    let mut row = vec![0.0; cols.len()];
    for (at, &f) in spec.freqs.iter().enumerate() {
        if let Some(stop) = hb.e.interrupt() {
            stop();
        }
        let z = small.transposed(&mut hb, f, &out, &[0])?;
        let share = edge_share(&hb.nl, &edge, &z);
        if share > worst.0 {
            worst = (share, at);
        }
        hb.reaches(&z, true);
        hb.no_clash()?;
        let sum = table.sum(&mut hb, &small.sides, &z, f)?;
        if small.doubtful() {
            let y = small.without_open(|s| s.transposed(&mut hb, f, &out, &[0]))?;
            // (flicker noise at 0 Hz has no value in both)
            let part = |s: &Sum| s.pw.iter().flatten().sum::<f64>().sqrt();
            let with = [part(&sum), part(&table.sum(&mut hb, &small.sides, &y, f)?)];
            let own = |z: &[Vec<C64>]| power(input.gain(&z[own])).sqrt();
            let gain = [own(&z), own(&y)];
            for (what, [a, b]) in [("V(onoise)", with), ("V(gain)", gain)] {
                let share = (a - b).abs() / fs_spec::fmax(a, b);
                if share > doubt.share {
                    doubt = Doubt {
                        share,
                        what: what.into(),
                        f,
                        minor: false,
                    };
                }
            }
            hb.doubt(&doubt, ".noise hb")?;
        }
        let gain = |s: usize| power(input.gain(&z[s])).sqrt();
        row[0] = gain(own);
        for (o, v) in row[1..].iter_mut().zip(sum.parts(&lay)) {
            *o = v.map_or(fs_spec::NAN, f64::sqrt);
        }
        let total = sum.total();
        if total.is_none() {
            endless.get_or_insert(f);
        }
        let onoise = total.map_or(fs_spec::NAN, f64::sqrt);
        if total.is_some() && !onoise.is_finite() || !row[0].is_finite() {
            return Err(failed(format!("non-finite noise density at {f:e} Hz (G1)")));
        }
        row[plain - 2] = onoise;
        row[plain - 1] = onoise / row[0];
        for (o, (s, _)) in row[plain..].iter_mut().zip(&shown) {
            *o = s.map_or(fs_spec::NAN, gain);
        }
        if let Some((slot, hot)) = input.rser {
            // the source's own resistor at 290 K in the total as well
            let all = match (total, sum.pw[slot]) {
                (Some(t), Some(r)) => t - r + r * hot,
                _ => fs_spec::NAN,
            };
            let db = |signal: f64| fs_sparam::noise::db10(all / signal);
            let one = input.thermal(&z[own]);
            let nf = &mut row[plain + shown.len()..];
            nf[0] = db(one);
            if let Some(i) = image {
                let two = if i == own { 0.0 } else { input.thermal(&z[i]) };
                nf[1] = db(one + two);
            }
        }
        if let Some(t) = total {
            most.see(t, t + sum.plain, f);
        }
        let (big, s) = (0..small.sides.len())
            .filter(|&s| s != own)
            .map(|s| (gain(s), s))
            .fold((0.0, 0), |m, v| if v.0 > m.0 { v } else { m });
        if big > OTHER * row[0] {
            other.0 += 1;
            let ratio = big / row[0];
            if ratio > other.1 {
                other = (other.0, ratio, s, f);
            }
        }
        done.push(Point { f, total });
        sink.row_flags(f, &row, RowFlags::default());
        stats.rows += 1;
    }
    sink.end();
    stats.notes.extend(hb.steep_note(".noise hb"));
    stats.notes.extend(hb.unsure_notes(".noise hb"));
    stats.notes.extend(hb.doubt(&doubt, ".noise hb")?);
    if 2 * other.0 > done.len() {
        let t = tag(&small.sides[other.2].name);
        let ratio = if other.1.is_finite() {
            format!("{:.0} times the gain", other.1)
        } else {
            "gain and the input's own has none".into()
        };
        stats.notes.push(format!(
            "NOTICE: .noise hb: the input counts at sideband {}, but sideband {t} has {ratio} (at \
             {:.4e} Hz): V(inoise) and the noise figure of a frequency converter need .noise ... \
             hb {t}",
            tag(k),
            other.3
        ));
    }
    if let Some(f) = endless {
        stats.notes.push(format!(
            "NOTICE: .noise hb: at {f:e} Hz a sideband stands at 0 Hz, where flicker noise is \
             infinite: these columns are NaN there; sweep beside the multiples of the tones"
        ));
    }
    most.say(
        p,
        (".noise hb", " for at least part of the period", ".noise"),
        &table.src.linear,
        stats,
    );
    if !hb.nl.is_empty() && !done.is_empty() {
        let mut at = vec![0, done.len() - 1, worst.1];
        at.sort_unstable();
        at.dedup();
        let at: Vec<&Point> = at.into_iter().map(|i| &done[i]).collect();
        reciprocal(&mut hb, &mut small, (&input, &out), &at, stats)?;
        check(&mut hb, small, (&input, &out, own), table, &at, stats)?;
    }
    (stats.loads, stats.solves, stats.lu_fallbacks) = hb.e.work();
    (stats.lu_branch_moved, stats.lu_branch_risk) = hb.e.lu_branch();
    hb.e.diagnostics(&mut stats.diagnostics);
    crate::sim::run_declined(stats)
}

/// `e_out`: +1 at the output node, -1 at the reference node.
pub(super) fn selector(p: &Plan, spec: &NoiseSpec) -> Vec<C64> {
    let mut c = vec![C64::ZERO; p.n];
    for (u, v) in [(spec.out.0, 1.0), (spec.out.1, -1.0)] {
        if u != 0 {
            c[u as usize - 1].re += v;
        }
    }
    c
}

/// A row that was written.
struct Point {
    f: f64,
    total: Option<f64>,
}

/// The largest difference to the channel noise of `.noise` as LTspice has it.
#[derive(Default)]
pub(crate) struct Difference {
    share: f64,
    f: f64,
}

impl Difference {
    pub(crate) fn see(&mut self, own: f64, plain: f64, f: f64) {
        let plain = fs_spec::fmax(plain, 0.0).sqrt();
        let own = own.sqrt();
        if own > 0.0 && (plain / own - 1.0).abs() > self.share.abs() {
            *self = Difference {
                share: plain / own - 1.0,
                f,
            };
        }
    }

    /// `linear`: the instances; `when`: for how long they are in the linear region; `other`:
    /// who has the other formula.
    pub(crate) fn say(
        &self,
        p: &Plan,
        (card, when, other): (&str, &str, &str),
        linear: &[u32],
        stats: &mut RunStats,
    ) {
        if linear.is_empty() {
            return;
        }
        let v: Vec<&str> = (linear.iter().take(8))
            .map(|&i| p.circuit.instances[i as usize].name.as_str())
            .collect();
        stats.notes.push(format!(
            "NOTICE: {card}: {}{} in the linear region{when}: channel \
             noise there from the channel's conductance (4kT*gds at Vds = 0); with the formula of \
             {other} (8/3*kT*gm) V(onoise) would differ by {:+.2} % (largest, at {:.4e} Hz)",
            v.join(", "),
            if linear.len() > 8 { ", ..." } else { "" },
            100.0 * self.share,
            self.f
        ));
    }
}

/// The gain at sideband 0 from the ordinary system must be that of the transposed one.
fn reciprocal<E: Engine>(
    hb: &mut Hb<'_, E>,
    small: &mut Small,
    (input, out): (&Input, &[C64]),
    at: &[&Point],
    stats: &mut RunStats,
) -> Result<(), SimError> {
    let mut worst = (0.0, 0.0);
    let mut b = vec![C64::ZERO; hb.p.n];
    for &(u, v) in &input.unit {
        b[u].re += v;
    }
    let b = [b];
    for q in at {
        let x = small.answers(hb, q.f, &b)?.remove(0);
        let z = small.transposed(hb, q.f, out, &[0])?;
        let mut h = C64::ZERO;
        for (x, e) in x[0].iter().zip(out) {
            h = add(h, C64::new(e.re * x.re, e.re * x.im));
        }
        let g = input.gain(&z[0]);
        let top = (z.iter()).fold(0.0, |m, z| fs_spec::fmax(m, power(input.gain(z)).sqrt()));
        let d = power(g.sub(h)).sqrt();
        if d > worst.0 * top {
            worst = (d / top, q.f);
        }
    }
    let (d, f) = worst;
    if d > RECIPROCAL_WORST {
        return Err(failed(format!(
            "the gain at {f:e} Hz solved forward and backward differs by {d:.1e} of its size"
        )));
    }
    if d > RECIPROCAL {
        stats.notes.push(format!(
            "WARNING: .noise hb: the gain at {f:.4e} Hz solved forward and backward differs by \
             {d:.1e} of its size: the equations are nearly singular, the noise is no better than that"
        ));
    }
    Ok(())
}

/// What can change with more harmonics.
#[derive(Clone, Copy, Default)]
enum What {
    #[default]
    Total,
    /// The gain of a sideband.
    Gain(usize),
    /// The column of a part.
    Part(usize),
}

/// The largest change with more harmonics.
#[derive(Default)]
struct Shift {
    share: f64,
    what: What,
    f: f64,
    new: f64,
    old: f64,
}

/// Is the set large enough? The same as for `.ac ... hb`: solution and sources on a set with twice
/// the order, a few output frequencies solved again.
fn check<E: Engine>(
    hb: &mut Hb<'_, E>,
    mut small: Small,
    (input, out, own): (&Input, &[C64], usize),
    table: Table,
    at: &[&Point],
    stats: &mut RunStats,
) -> Result<(), SimError> {
    let old = given(&hb.sp.set);
    let lost = |hint: String| {
        format!(
            "NOTICE: .noise hb: could not check whether the harmonics are enough for the noise \
             ({old}){hint}"
        )
    };
    let Some(wide) = hb.wide.take() else {
        stats.notes.push(lost(String::new()));
        return Ok(());
    };
    let gains_of =
        |z: &[Vec<C64>]| -> Vec<f64> { (z.iter()).map(|z| power(input.gain(z)).sqrt()).collect() };
    let mut base = Vec::with_capacity(at.len());
    for q in at {
        let z = small.transposed(hb, q.f, out, &[0])?;
        let parts = table.sum(hb, &small.sides, &z, q.f)?.parts(table.lay);
        base.push((gains_of(&z), parts));
    }
    let (lay, freq) = (table.lay, table.freq);
    drop(table);
    let keep = small.keep.take();
    let sides = std::mem::take(&mut small.sides);
    drop(small);
    let wider = |hb: &mut Hb<'_, E>, from: Solved, inner: &FreqSet| {
        let Some(pt) = settled(hb, from.v)? else {
            return Ok(None);
        };
        let Ok(mut small) = pt.small(hb) else {
            return Ok(None);
        };
        let map = super::ac::mapped(&sides, &small.sides);
        let last = super::ac::mapped(&from.sides, &small.sides);
        let (Some(map), Some(last)) = (map, last) else {
            return Ok(None);
        };
        small.dense = CHECK_DENSE;
        small.keep = from.keep.map(|f| f.at(&last));
        small.consider(hb, hb.known()?);
        let src = match hb.sources(&pt.v, lay) {
            Ok(s) => s,
            // e.g. too many for the finer grid: the result stands, the check does not
            Err(SimError::OpFailed { .. }) => return Ok(None),
            Err(e) => return Err(e),
        };
        let table = Table {
            src,
            at: Places::new(&hb.sp.set),
            lay,
            freq,
        };
        let mut above = Above::default();
        // the total and the gains, the parts
        let mut most = [Shift::default(), Shift::default()];
        for (q, (base, own_parts)) in at.iter().zip(&base) {
            let Ok(z) = small.transposed(hb, q.f, out, &[0]) else {
                return Ok(None);
            };
            above.see(hb, &small, (q.f, &z, true), (inner, MOVE));
            let sum = table.sum(hb, &small.sides, &z, q.f)?;
            let (total, parts) = (sum.total(), sum.parts(lay));
            let z = gains_of(&z);
            let mut see = |old: f64, new: f64, of: f64, what: What| {
                let share = (new - old).abs() / of;
                let most = &mut most[usize::from(matches!(what, What::Part(_)))];
                if share > most.share {
                    *most = Shift {
                        share,
                        what,
                        f: q.f,
                        new,
                        old,
                    };
                }
            };
            if let (Some(a), Some(b)) = (total, q.total) {
                see(b.sqrt(), a.sqrt(), b.sqrt(), What::Total);
                // every part against itself, down to where it is rounding beside the total
                for (i, (old, new)) in own_parts.iter().zip(parts).enumerate() {
                    let (Some(old), Some(new)) = (old, new) else {
                        continue;
                    };
                    let (old, new) = (old.sqrt(), new.sqrt());
                    see(old, new, fs_spec::fmax(old, 1e-6 * b.sqrt()), What::Part(i));
                }
            }
            // every gain against the largest one, the input's own against itself where it is no
            // rounding; a gain of 0 can be one there
            let top = |z: &[f64]| z.iter().fold(0.0, |m, z| fs_spec::fmax(m, *z));
            let top = fs_spec::fmax(top(base), top(&z));
            for (s, (&old, &to)) in base.iter().zip(&map).enumerate() {
                let of = if s == own && old > 1e-6 * top {
                    old
                } else {
                    top
                };
                see(old, z[to], of, What::Gain(s));
            }
        }
        let solved = Solved {
            sides: std::mem::take(&mut small.sides),
            keep: small.keep.take(),
            v: Vec::new(),
        };
        drop((small, table));
        Ok(Some((most, above, Solved { v: pt.v, ..solved })))
    };
    let mut hint = given(&wide.set);
    let (mut sp, v) = larger(hb, wide);
    let mut from = Solved {
        sides: sides.clone(),
        keep,
        v,
    };
    let mut inner = hb.sp.set.clone();
    let mut round = 0;
    // what falls off above the set was judged before (`Above::rises`)
    let mut good: Option<Shift> = None;
    let worst = loop {
        let before = std::mem::replace(&mut hb.sp, sp);
        let r = wider(hb, from, &inner);
        let used = std::mem::replace(&mut hb.sp, before);
        let Some(([all, part], above, solved)) = r? else {
            break good;
        };
        // the largest change of all columns: a part's can be far above the total's
        let worst = if part.share > all.share { part } else { all };
        if worst.share > MOVE {
            break Some(worst);
        }
        match above.further(hb, &used.set, round == 0) {
            Further::Enough => break Some(worst),
            Further::Set(set) if round < ROUNDS => {
                hint = given(&set);
                let v;
                (sp, v) = continued(hb, *set, &used, &solved.v);
                from = Solved { v, ..solved };
                inner = used.set;
                round += 1;
                good = (!above.rises).then_some(worst);
            }
            _ => {
                stats.notes.push(lost(format!(
                    ": there are products above {} that are not small, and no larger set could be \
                     solved; compare with a larger order in .hb",
                    given(&used.set)
                )));
                return Ok(());
            }
        }
    };
    match worst {
        None => stats
            .notes
            .push(lost(format!("; compare with {hint} in .hb"))),
        Some(m) if m.share > MOVE => {
            let what = match m.what {
                What::Total => "V(onoise)".to_string(),
                What::Gain(s) if s == own => "gain".into(),
                What::Gain(s) => named("V(gain)", &tag(&sides[s].name)),
                What::Part(i) => lay.names[i].clone(),
            };
            let by = if m.old > 1e-6 * m.new {
                format!("change by about {:.1} %", 100.0 * m.share)
            } else {
                format!("be {:.4e} instead of {:.4e}", m.new, m.old)
            };
            stats.notes.push(format!(
                "NOTICE: .noise hb: too few harmonics for the noise ({old}): with {hint} in .hb, \
                 {what} would {by} at {:.4e} Hz; use that or more",
                m.f
            ));
        }
        Some(_) => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    /// This module's loads take turns with those of `.ac`, and the core writes no cell of a
    /// device in between: the seal of `engine.rs` watches in every unit test.
    #[test]
    fn devices_own_their_cells() {
        let path = fs_spec::manifest_dir!().join("../../tests/decks/hb/nz_mixer.net");
        let d = fs_front::load(&path, &fs_front::FrontOptions::default()).expect("deck loads");
        let p = crate::plan(&d.circuits[0], &crate::PlanOptions::default())
            .unwrap_or_else(|d| panic!("{d:?}"));
        for tier in [crate::ExecTier::T0, crate::ExecTier::T1] {
            let mut sim = crate::Sim::new(&p).unwrap();
            let mut w = fs_ir::output::Waveforms::default();
            sim.run_noise(tier, &mut w).expect("run completes");
        }
    }
}
