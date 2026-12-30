//! `.ac ... hb`: the `.ac` sweep around the solution of the deck's `.hb` card instead of
//! the operating point. The AC sources stand at the swept frequency `f` (sideband `k = 0`, the
//! ordinary columns); the large signal moves the answer to `f + sum k_i f_i` as well, written as
//! columns `V(out@k)`, `V(out@k1:k2)` with several tones. Method and signs: `small.rs`.

use fs_dev::api::Class;
use fs_ir::output::{RowFlags, RowSink};
use fs_ir::{Circuit, UnknownKind, Value};
use fs_lu::{C64, Scalar};

use super::beyond::{Above, Further, ROUNDS, Solved, continued};
use super::events::Doubt;
use super::fourier::mul;
use super::set::FreqSet;
use super::small::{HbPoint, Sideband, Small, conj, failed, w_of};
use super::solve::{Space, Wide, add};
use super::{AG_Q, FLOAT, Hb, MAX_SAMPLES, bad, solve_hb, step_cx};
use crate::ac::{AcCol, AcSpec, ac_column, engine_err, fold_rows};
use crate::engine::Engine;
use crate::plan::{Plan, SaveCol, Target, class_rank};
use crate::sim::{Diag, RunStats, SimError};

/// The answer may move by this share of a node's largest sideband when the harmonics double
/// (the limit of `.hb` itself); what changes by less than a change of all currents by the second
/// share makes is rounding ([`Floor`]).
const TRUNC: f64 = 5e-4;
const SMALL: f64 = 1e-9;
/// Rounding of a Fourier coefficient beside the largest sample, as a share of [`SMALL`].
const SAMPLES: f64 = 16.0 * f64::EPSILON / SMALL;
/// A change below this share of what cancels in a current is rounding of the solution.
const NOISE: f64 = 1e-11;
/// The estimate of the rounding is a change of all terms by [`SMALL`]. A change that is less than this
/// share of it is one by [`NOISE`]: rounding for sure. What is between is said.
const SURE: f64 = NOISE / SMALL;
/// Loop gains `T` whose `T / (1 + T)` differs by less than this are the same: rounding.
const NO_GAIN: f64 = 1e-9;
/// Two sidebands meet on one line of the real spectrum within this share of the frequencies.
const MEET: f64 = 1e-12;
/// The largest system the check factors as a whole.
pub(super) const CHECK_DENSE: usize = 3000;
/// Values per class of data: device cells or entries times samples kept at once (256 MB).
pub(super) const MAX_CELLS: usize = 1 << 25;
/// Loads of the wider solution until no device limits its voltage.
pub(super) const MAX_LOADS: usize = 30;

/// `.options fs_hbside=n`: sidebands up to this sum of `|k_i|` are written (default 1).
pub(crate) fn side_option(c: &Circuit) -> Result<u32, fs_dev::api::Decline> {
    let set = |p: &&fs_ir::Param| p.key == "fs_hbside";
    match c.options.other.iter().rev().find(set).map(|p| &p.value) {
        None => Ok(1),
        Some(Value::Num(v)) if v.fract() == 0.0 && (0.0..=1e6).contains(v) => Ok(*v as u32),
        Some(_) => Err(bad(
            "lt:option:fs_hbside:invalid",
            "option fs_hbside must be a whole number from 0: the largest index sum of the \
             sidebands .ac ... hb writes",
        )),
    }
}

/// One term of a column: `sign * ...`.
enum Term {
    /// `x[u]`
    Unk(usize, f64),
    /// `(g + jw c) x[u]`, the same all the time.
    Fixed(usize, C64),
    /// Cell of a frequency-dependent element at the sideband's frequency: class, cell, column.
    Freq(usize, usize, usize, f64),
    /// `i(t) = g(t) x + d/dt (c(t) x)`: index into the sampled cells, column.
    Vary(usize, usize, f64),
    /// The excitation of a source cell, at `k = 0`: class, cell.
    Drive(usize, usize, f64),
    Cap(usize, f64),
}

/// The columns, and the device cells they need along the large signal.
struct Columns {
    /// `None`: not available.
    terms: Vec<Option<Vec<Term>>>,
    /// (class, cell)
    cells: Vec<(usize, usize)>,
    /// The devices' own currents in them, whose instants can move.
    own: Vec<Vec<Own>>,
}

/// One cell of the transient load in a column.
#[derive(Clone, Copy)]
struct Own {
    inst: u32,
    /// Its row, as unknown.
    row: u32,
    cell: usize,
    /// Of the matrix, else of the right-hand side.
    unk: Option<usize>,
    sign: f64,
}

impl<E: Engine> Hb<'_, E> {
    /// The terms of an `.ac` column. A device's current is the sum of its own cells, as in
    /// `.ac`, but of the cells of the transient load, whose values along the large signal are
    /// known; `None`: the device has no such sum (`AcProbe::Row` of a nonlinear device).
    fn terms(&self, col: &AcCol, sign: f64, out: &mut Vec<Term>, cx: &mut Cells) -> Option<()> {
        let p = self.p;
        let place = |ci: usize| {
            let k = &p.contribs[ci];
            (class_rank(k.class), k.cell as usize, k.inst as usize)
        };
        match col {
            AcCol::Unk(u) => out.push(Term::Unk(*u, sign)),
            AcCol::Signed(u, s) => out.push(Term::Unk(*u, sign * s)),
            AcCol::Mix(v) => {
                for (c, s) in v {
                    self.terms(c, sign * s, out, cx)?;
                }
            }
            AcCol::Kcl(v) => {
                for c in v {
                    self.terms(c, -sign, out, cx)?;
                }
            }
            AcCol::Sum { mat, rhs, caps } => {
                let a = self.e.ac_bufs();
                for &(ci, u, s) in mat {
                    let (cls, cell, inst) = place(ci);
                    let s = sign * s;
                    out.push(match cx.kind[inst] {
                        Kind::Freq => Term::Freq(cls, cell, u, s),
                        Kind::Linear => {
                            let (g, c) = (a.g[cls][cell], a.c[cls][cell]);
                            Term::Fixed(u, C64::new(s * g, s * c))
                        }
                        Kind::Varying => Term::Vary(cx.want(cls, cell), u, s),
                    });
                }
                for &(ci, s) in rhs {
                    let (cls, cell, _) = place(ci);
                    if a.sre[cls][cell] != 0.0 || a.sim[cls][cell] != 0.0 {
                        out.push(Term::Drive(cls, cell, sign * s));
                    }
                }
                out.extend(caps.iter().map(|&(k, s)| Term::Cap(k, sign * s)));
            }
            AcCol::Row { k, caps } => {
                if cx.kind[p.probes.list[*k].0 as usize] != Kind::Linear {
                    return None;
                }
                for &(u, g, c) in &self.e.ac_bufs().rows[*k] {
                    out.push(Term::Fixed(u as usize, C64::new(sign * g, sign * c)));
                }
                out.extend(caps.iter().map(|&(k, s)| Term::Cap(k, sign * s)));
            }
            AcCol::Nan => return None,
        }
        Some(())
    }

    /// The cells of the transient load in an `.ac` column ([`Hb::terms`]).
    fn own(&self, col: &AcCol, sign: f64, out: &mut Vec<Own>) {
        let p = self.p;
        match col {
            AcCol::Mix(v) => v.iter().for_each(|(c, s)| self.own(c, sign * s, out)),
            AcCol::Kcl(v) => v.iter().for_each(|c| self.own(c, -sign, out)),
            AcCol::Sum { mat, rhs, .. } => {
                let mat = mat.iter().map(|&(ci, u, s)| (ci, Some(u), s));
                for (ci, unk, s) in mat.chain(rhs.iter().map(|&(ci, s)| (ci, None, s))) {
                    let k = &p.contribs[ci];
                    let (Target::Mat(row, _) | Target::Rhs(row)) = k.target;
                    let cell = k.cell as usize;
                    if k.class == Class::Iter && cell < p.n_dev_cells[2] && !self.net[ci] {
                        out.push(Own {
                            inst: k.inst,
                            row,
                            cell,
                            unk,
                            sign: sign * s,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    fn columns(&self) -> Columns {
        let p = self.p;
        let mut kind = vec![Kind::Linear; p.circuit.instances.len()];
        // a linear group with charge (a capacitor with Rser) is off the time grid too, but not here
        for &k in &self.freq {
            kind[p.contribs[k].inst as usize] = Kind::Freq;
        }
        for c in p.contribs.iter().filter(|c| c.class == Class::Iter) {
            let k = &mut kind[c.inst as usize];
            // a core cell stands at its first instance, so only the device's own cells count
            if *k == Kind::Linear && (c.cell as usize) < p.n_dev_cells[2] {
                *k = Kind::Varying;
            }
        }
        let mut cx = Cells {
            kind,
            list: Vec::new(),
            at: std::collections::BTreeMap::new(),
        };
        let terms = (p.saves.iter())
            .map(|s| {
                let mut out = Vec::new();
                self.terms(&ac_column(p, s), 1.0, &mut out, &mut cx)?;
                Some(out)
            })
            .collect();
        let own = (p.saves.iter())
            .map(|s| {
                let mut out = Vec::new();
                self.own(&ac_column(p, s), 1.0, &mut out);
                out
            })
            .collect();
        Columns {
            terms,
            cells: cx.list,
            own,
        }
    }

    /// What the moving instants and the slopes between the samples ([`Hb::known`]) add to the
    /// currents of the devices; a column that has only a part of such an element is not available.
    fn steps(&mut self, cols: &mut Columns) -> Result<Vec<Step>, SimError> {
        let p = self.p;
        let terms = self.known()?.to_vec();
        let mut out = Vec::with_capacity(terms.len());
        if terms.is_empty() {
            return Ok(out);
        }
        // how many cells an element has in a row
        let mut whole: std::collections::BTreeMap<(u32, u32), usize> =
            std::collections::BTreeMap::new();
        for (ci, k) in p.contribs.iter().enumerate() {
            if k.class == Class::Iter && (k.cell as usize) < p.n_dev_cells[2] && !self.net[ci] {
                let (Target::Mat(row, _) | Target::Rhs(row)) = k.target;
                *whole.entry((k.inst, row)).or_default() += 1;
            }
        }
        for t in &terms {
            let mut step = Step {
                own: Vec::new(),
                v: Vec::new(),
            };
            if let Some(leap) = &t.leap {
                step.v = (leap.v.iter()).map(|&(n, v)| (self.nl[n], v)).collect();
                let sides = [0, 1].map(|q| self.currents_at(leap.sample, &leap.sides[q], cols));
                let [Some(a), Some(b)] = sides else {
                    return Err(super::declined(
                        "the currents just before and after an instant of switching have no value; a \
                         higher order= or oversample= can help"
                            .into(),
                    ));
                };
                for (c, (a, b)) in a.iter().zip(&b).enumerate() {
                    step.own.push((c, b.0 - a.0, b.1 - a.1));
                }
            } else {
                for (c, own) in cols.own.iter().enumerate() {
                    let (mut i, mut q) = (0.0, 0.0);
                    for &(r, m, charge) in &t.rows {
                        let key = (t.inst, self.rows[r] as u32);
                        let mine: Vec<f64> = (own.iter())
                            .filter(|o| (o.inst, o.row) == key)
                            .map(|o| if o.unk.is_some() { o.sign } else { -o.sign })
                            .collect();
                        let Some(&s) = mine.first() else { continue };
                        if Some(&mine.len()) != whole.get(&key) || mine.iter().any(|x| *x != s) {
                            cols.terms[c] = None;
                            break;
                        }
                        *(if charge { &mut q } else { &mut i }) += s * m;
                    }
                    step.own.push((c, i, q));
                }
            }
            step.own.retain(|o| o.1 != 0.0 || o.2 != 0.0);
            out.push(step);
        }
        Ok(out)
    }

    /// The devices' own currents and charges in the columns at the unknowns N `n`, from the states
    /// of `sample`.
    fn currents_at(&mut self, sample: usize, n: &[f64], cols: &Columns) -> Option<Vec<(f64, f64)>> {
        let mut x = self.nowhere();
        for (&u, &v) in self.nl.iter().zip(n) {
            x[u] = v;
        }
        self.e.set_x(&x);
        let mut out = vec![(0.0, 0.0); cols.own.len()];
        for ag0 in [0.0, AG_Q] {
            self.load_here(sample, ag0).ok()?;
            let cells = &self.e.hb_cells()[2];
            for (o, own) in out.iter_mut().zip(&cols.own) {
                let one = |c: &Own| c.sign * cells[c.cell] * c.unk.map_or(1.0, |u| x[u]);
                let sum: f64 = own.iter().map(one).sum();
                if ag0 == 0.0 {
                    o.0 = sum;
                    continue;
                }
                // (rounding of parts that nearly cancel is no charge)
                let parts: f64 = own.iter().map(|c| one(c).abs()).sum();
                if (sum - o.0).abs() > 1e-12 * parts {
                    o.1 = (sum - o.0) / AG_Q;
                }
            }
        }
        Some(out)
    }

    /// `g(t)`, `c(t)` of device cells along the solution `v`, `[cell][sample]`.
    fn sample_cells(
        &mut self,
        v: &super::Spec,
        list: &[(usize, usize)],
    ) -> Result<[Vec<Vec<f64>>; 2], SimError> {
        let ns = self.sp.set.samples();
        let mut out = [0, 1].map(|_| vec![vec![0.0; ns]; list.len()]);
        if list.is_empty() {
            return Ok(out);
        }
        let wave: Vec<Vec<f64>> = v.iter().map(|s| self.sp.time_of(s, false)).collect();
        let mut x = self.nowhere();
        for j in 0..ns {
            if let Some(stop) = self.e.interrupt() {
                stop();
            }
            for (w, &u) in wave.iter().zip(&self.nl) {
                x[u] = w[j];
            }
            self.e.set_x(&x);
            for (part, ag0) in [0.0, AG_Q].into_iter().enumerate() {
                self.e.hb_put_state(&self.sp.states[j]);
                let sc = step_cx(self.p, ag0, 0.0);
                let ic = fs_dev::api::IterCx {
                    step: &sc,
                    mode: FLOAT,
                    iter: 2,
                    lin_check: false,
                };
                (self.e.hb_sample(&self.grid_groups, &ic, false))
                    .map_err(|x| engine_err(x, ".ac hb"))?;
                let cells = self.e.hb_cells();
                for (o, &(cls, cell)) in out[part].iter_mut().zip(list) {
                    o[j] = cells[cls][cell];
                }
            }
            let [g, c] = &mut out;
            for (c, g) in c.iter_mut().zip(g) {
                c[j] = (c[j] - g[j]) / AG_Q;
            }
        }
        Ok(out)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The same all the time: the cells of the `.ac` load.
    Linear,
    /// Per frequency (`Group::ac_freq`).
    Freq,
    /// Nonlinear: the cells of the transient load along the large signal.
    Varying,
}

struct Cells {
    kind: Vec<Kind>,
    list: Vec<(usize, usize)>,
    at: std::collections::BTreeMap<(usize, usize), usize>,
}

impl Cells {
    fn want(&mut self, cls: usize, cell: usize) -> usize {
        *self.at.entry((cls, cell)).or_insert_with(|| {
            self.list.push((cls, cell));
            self.list.len() - 1
        })
    }
}

/// One set of output columns: a sideband under one of its names.
struct Group {
    /// `None`: not in the set, NaN.
    side: Option<usize>,
    /// `None`: `k = 0`, the plain names.
    tag: Option<String>,
}

pub(super) fn tag(k: &[i32]) -> String {
    let v: Vec<String> = k.iter().map(i32::to_string).collect();
    v.join(":")
}

pub(super) fn rank(k: &[i32]) -> u32 {
    k.iter().map(|v| v.unsigned_abs()).sum()
}

/// `V(out)` with the sideband inside the brackets.
pub(super) fn named(name: &str, tag: &str) -> String {
    match name.strip_suffix(')') {
        Some(n) => format!("{n}@{tag})"),
        None => format!("{name}@{tag}"),
    }
}

/// The sidebands (`@k1:k2..`) the deck's `.meas` cards name.
pub(super) fn measured(c: &Circuit, tones: usize) -> Vec<Vec<i32>> {
    let mut out: Vec<Vec<i32>> = Vec::new();
    for m in &c.meas {
        for part in m.text.split('@').skip(1) {
            let end = part.find(|c: char| !(c.is_ascii_digit() || matches!(c, '-' | ':')));
            let text = &part[..end.unwrap_or(part.len())];
            let k: Option<Vec<i32>> = text.split(':').map(|v| v.parse().ok()).collect();
            if let Some(k) = k.filter(|k| k.len() == tones && !out.contains(k)) {
                out.push(k);
            }
        }
    }
    out
}

/// The sidebands to write, and what to say about the others. `named`: indices over the deck's
/// tones that a `.meas` uses. Every name has its columns, also where several are the same
/// sideband: a `.step` over the tones changes the values, not the list.
fn groups(
    set: &FreqSet,
    small: &Small,
    limit: u32,
    named: &[Vec<i32>],
    stats: &mut RunStats,
) -> Vec<Group> {
    let mut names = set.all_names(limit);
    names.extend_from_slice(named);
    super::set::sort_names(&mut names);
    let mut out = vec![Group {
        side: Some(0),
        tag: None,
    }];
    for k in names.iter().filter(|k| rank(k) > 0) {
        let side = small.side(set, k);
        if side.is_none() {
            stats.notes.push(format!(
                "WARNING: .ac hb: the sideband @{} a .meas names is not in the frequency set of \
                 .hb (NaN); raise order= or maxorder= there",
                tag(k)
            ));
        }
        let tag = Some(tag(k));
        out.push(Group { side, tag });
    }
    let list: Vec<String> = (out.iter().filter_map(|g| g.tag.as_ref()))
        .take(6)
        .map(|t| format!("@{t}"))
        .collect();
    let written = out.len() - 1;
    let shown: std::collections::BTreeSet<usize> = (out.iter())
        .filter_map(|g| g.side.filter(|s| *s > 0))
        .collect();
    let left = small.sides.len() - 1 - shown.len();
    let tones: Vec<String> = (set.tones.iter().enumerate())
        .map(|(i, f)| {
            if set.tones.len() == 1 {
                format!("k * {f:e} Hz")
            } else {
                format!("k{} * {f:e} Hz", i + 1)
            }
        })
        .collect();
    if written > 0 {
        stats.notes.push(format!(
            "NOTICE: .ac hb: columns V(node@k) are the sidebands at f + {}: {}{} written, {} more \
             left out (.options fs_hbside=n writes those up to index sum n)",
            tones.join(" + "),
            list.join(" "),
            if written > list.len() { " ..." } else { "" },
            left
        ));
    }
    out
}

/// What one [`super::events::Term`] adds to the columns, per move of its instant.
struct Step {
    /// Column, current, charge.
    own: Vec<(usize, f64, f64)>,
    /// Steps of the unknowns, to which the devices do not answer once more.
    v: Vec<(usize, f64)>,
}

/// The device cells along the large signal as spectra: for a written sideband `s` and any
/// sideband `m` the value at `k_s - k_m`.
struct Vary {
    /// `[written side][side]`: into the lists of `g`, `c`.
    at: Vec<Vec<usize>>,
    /// `[cell][index difference]`
    g: Vec<Vec<C64>>,
    c: Vec<Vec<C64>>,
    /// Is the cell one of the transient load, which moves?
    moves: Vec<bool>,
    /// In the order of [`Small::terms`], and whether it is an instant that moves.
    steps: Vec<Step>,
    jumps: Vec<bool>,
}

fn vary<E: Engine>(
    hb: &mut Hb<'_, E>,
    pt: &HbPoint,
    small: &Small,
    cols: &mut Columns,
    written: &[usize],
) -> Result<Vary, SimError> {
    let steps = hb.steps(cols)?;
    let jumps = hb.known()?.iter().map(|t| t.jump).collect();
    let cells = &cols.cells;
    let mut used = std::collections::BTreeMap::new();
    let at: Vec<Vec<usize>> = (written.iter())
        .map(|&s| {
            (small.sides.iter())
                .map(|m| {
                    let p = hb.sp.set.pos(&small.sides[s].k, &m.k, -1);
                    let n = used.len();
                    *used.entry(p).or_insert(n)
                })
                .collect()
        })
        .collect();
    let mut o = Vary {
        at,
        g: Vec::new(),
        c: Vec::new(),
        moves: cells.iter().map(|c| c.0 == 2).collect(),
        steps,
        jumps,
    };
    let ns = hb.sp.set.samples();
    for part in cells.chunks((MAX_CELLS / ns).max(1)) {
        let [g, c] = hb.sample_cells(&pt.v, part)?;
        for (y, to) in [(g, &mut o.g), (c, &mut o.c)] {
            for y in y {
                let mut z: Vec<C64> = y.iter().map(|&v| C64::new(v, 0.0)).collect();
                hb.sp.ft.forward(&mut z);
                let mut few = vec![C64::ZERO; used.len()];
                for (&p, &i) in &used {
                    few[i] = z[p];
                }
                to.push(few);
            }
        }
    }
    Ok(o)
}

/// The value of a column at a sideband. `x[side][unknown - 1]`, and without the steps of the
/// voltages at instants that move; `f`: the signed frequency; `row`: the sideband in `Vary::at`.
fn value<E: Engine>(
    hb: &Hb<'_, E>,
    terms: &[Term],
    (x, bare): (&[Vec<C64>], &[Vec<C64>]),
    (side, row): (usize, usize),
    f: f64,
    vary: &Vary,
) -> C64 {
    let w = w_of(f);
    let at = |s: usize, u: usize| if u == 0 { C64::ZERO } else { x[s][u - 1] };
    let a = hb.e.ac_bufs();
    let mut sum = C64::ZERO;
    for t in terms {
        let z = match *t {
            Term::Unk(u, s) => {
                let z = at(side, u);
                C64::new(s * z.re, s * z.im)
            }
            Term::Fixed(u, y) => mul(C64::new(y.re, w * y.im), at(side, u)),
            Term::Freq(cls, cell, u, s) => {
                let y = if w == 0.0 {
                    C64::new(hb.op_cells[cls][cell], 0.0)
                } else {
                    C64::new(
                        a.g[cls][cell] + a.fre[cls][cell],
                        w.abs() * a.c[cls][cell] + a.fim[cls][cell],
                    )
                };
                let z = mul(if w < 0.0 { conj(y) } else { y }, at(side, u));
                C64::new(s * z.re, s * z.im)
            }
            Term::Vary(cell, u, s) => {
                let (g, c) = (&vary.g[cell], &vary.c[cell]);
                let x = if vary.moves[cell] { bare } else { x };
                let at = |s: usize, u: usize| if u == 0 { C64::ZERO } else { x[s][u - 1] };
                let mut z = C64::ZERO;
                for (m, &d) in vary.at[row].iter().enumerate() {
                    let (g, c) = (g[d], c[d]);
                    let y = C64::new(g.re - w * c.im, g.im + w * c.re);
                    z = add(z, mul(y, at(m, u)));
                }
                C64::new(s * z.re, s * z.im)
            }
            Term::Drive(cls, cell, s) if side == 0 => {
                C64::new(s * a.sre[cls][cell], s * a.sim[cls][cell])
            }
            Term::Drive(..) => C64::ZERO,
            Term::Cap(k, s) => {
                let caps = &hb.p.caps;
                let v = at(side, caps.a[k] as usize).sub(at(side, caps.b[k] as usize));
                let wc = s * w * caps.c[k];
                C64::new(-wc * v.im, wc * v.re)
            }
        };
        sum = add(sum, z);
    }
    sum
}

/// All columns at the written sidebands, `[written side][column]`; NaN: not available.
fn values<E: Engine>(
    hb: &mut Hb<'_, E>,
    cols: &Columns,
    small: &Small,
    x: &[Vec<C64>],
    (written, vary): (&[usize], &Vary),
    f: f64,
) -> Vec<Vec<C64>> {
    let sides = &small.sides;
    let mut bare = std::borrow::Cow::Borrowed(x);
    let mut moved = vec![C64::ZERO; vary.steps.len()];
    let list = || small.terms.iter().zip(&vary.steps).zip(&vary.jumps);
    // (the slopes between the samples are those of devices: they see no impulse either)
    for (((t, step), _), moved) in list().zip(&mut moved).filter(|t| *t.0.1) {
        let s = t.moved(|i, n| x[i][hb.nl[n] - 1]);
        *moved = s;
        for &(u, d) in &step.v {
            for (x, e) in bare.to_mut().iter_mut().zip(&t.turn) {
                let z = mul(s, conj(*e));
                let x = &mut x[u - 1];
                *x = x.sub(C64::new(d * z.re, d * z.im));
            }
        }
    }
    for (((t, _), _), moved) in list().zip(&mut moved).filter(|t| !*t.0.1) {
        *moved = t.moved(|i, n| bare[i][hb.nl[n] - 1]);
    }
    let freq = (cols.terms.iter().flatten().flatten()).any(|t| matches!(t, Term::Freq(..)));
    (written.iter().enumerate())
        .map(|(r, &s)| {
            let fs = f + sides[s].shift;
            if freq && fs != 0.0 {
                hb.e.ac_freq(w_of(fs.abs()));
            }
            let mut v: Vec<C64> = (cols.terms.iter())
                .map(|t| match t {
                    Some(t) => value(hb, t, (x, &bare), (s, r), fs, vary),
                    None => C64::new(fs_spec::NAN, fs_spec::NAN),
                })
                .collect();
            for ((t, step), sum) in small.terms.iter().zip(&vary.steps).zip(&moved) {
                let z = mul(*sum, conj(t.turn[s]));
                for &(c, i, q) in &step.own {
                    v[c] = add(v[c], mul(C64::new(i, w_of(fs) * q), z));
                }
            }
            v
        })
        .collect()
}

/// What can cancel in [`value`]: the sum of the sizes of the same terms.
fn gross<E: Engine>(
    hb: &Hb<'_, E>,
    terms: &[Term],
    x: &[Vec<C64>],
    (side, row): (usize, usize),
    f: f64,
    vary: &Vary,
) -> f64 {
    let w = w_of(f).abs();
    let abs = |z: C64| fs_libm::hypot(z.re, z.im);
    let at = |s: usize, u: usize| if u == 0 { 0.0 } else { abs(x[s][u - 1]) };
    let a = hb.e.ac_bufs();
    (terms.iter())
        .map(|t| match *t {
            Term::Unk(u, s) => s.abs() * at(side, u),
            Term::Fixed(u, y) => (y.re.abs() + w * y.im.abs()) * at(side, u),
            Term::Freq(cls, cell, u, s) => {
                let g = a.g[cls][cell].abs() + a.fre[cls][cell].abs() + a.fim[cls][cell].abs();
                s.abs() * (g + w * a.c[cls][cell].abs()) * at(side, u)
            }
            Term::Vary(cell, u, s) => {
                let sum: f64 = (vary.at[row].iter().enumerate())
                    .map(|(m, &d)| (abs(vary.g[cell][d]) + w * abs(vary.c[cell][d])) * at(m, u))
                    .sum();
                s.abs() * sum
            }
            Term::Drive(cls, cell, s) if side == 0 => {
                s.abs() * (a.sre[cls][cell].abs() + a.sim[cls][cell].abs())
            }
            Term::Drive(..) => 0.0,
            Term::Cap(k, s) => {
                let c = &hb.p.caps;
                let v = at(side, c.a[k] as usize) + at(side, c.b[k] as usize);
                s.abs() * w * c.c[k].abs() * v
            }
        })
        .sum()
}

/// `.ac ... hb`: the large signal with its own checks and messages, then one linear solve over
/// the sidebands per frequency.
pub(crate) fn run_ac_hb<E: Engine>(
    p: &Plan,
    spec: &AcSpec,
    limit: u32,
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
    let pt = exact(&mut hb, s.point)?;
    let mut small = pt.small(&hb)?;
    small.consider(&hb, hb.known()?);
    hb.e.ac_sweep(spec.freqs.len() * small.sides.len());
    let b: Vec<C64> = {
        let a = hb.e.ac_bufs();
        let (mut re, mut im) = (vec![0.0; p.n_unk], vec![0.0; p.n_unk]);
        fold_rows(p, [&a.sre[0], &a.sre[1], &a.sre[2]], &mut re);
        fold_rows(p, [&a.sim[0], &a.sim[1], &a.sim[2]], &mut im);
        (1..p.n_unk).map(|r| C64::new(re[r], im[r])).collect()
    };
    if !b.iter().all(|z| z.re.is_finite() && z.im.is_finite()) {
        return Err(failed("non-finite AC excitation (G1)".into()));
    }
    // `.loopgain`: two injections per probe, their answers at the swept frequency itself
    let mut b = vec![b];
    b.extend(spec.loops.iter().flat_map(|l| l.rhs(p.n)));

    let names = measured(&p.circuit, hb.sp.set.tones.len());
    stats.hb_lines = Some(hb.sp.set.sides_line(".ac hb", None));
    let groups = groups(&hb.sp.set, &small, limit, &names, stats);
    let mut cols = hb.columns();
    let mut written: Vec<usize> = groups.iter().filter_map(|g| g.side).collect();
    written.sort_unstable();
    written.dedup();
    let row_of = |s: usize| written.partition_point(|&w| w < s);
    let vary = vary(&mut hb, &pt, &small, &mut cols, &written)?;
    lost(p, &cols, stats);
    // a column that is not available stands once, at k = 0
    let mut list: Vec<(usize, usize)> = Vec::new();
    let mut head: Vec<String> = Vec::new();
    for (g, group) in groups.iter().enumerate() {
        for (c, name) in p.columns.iter().enumerate() {
            match &group.tag {
                None => head.push(name.clone()),
                Some(t) if cols.terms[c].is_some() => head.push(named(name, t)),
                Some(_) => continue,
            }
            list.push((g, c));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    if let Some(n) = head[p.columns.len()..].iter().find(|n| {
        p.columns.iter().any(|c| c.eq_ignore_ascii_case(n)) || !seen.insert(n.to_lowercase())
    }) {
        return Err(failed(format!(
            "the column {n} of a sideband has the name of a node of the deck"
        )));
    }
    head.extend(spec.loops.iter().map(|l| l.column.clone()));
    let mut meta = p.meta.clone();
    meta.plain_columns.resize(head.len(), false);
    meta.axis_log = spec.log;
    sink.begin("ac", &head);
    sink.meta(&meta);

    let edge = edges(&hb.sp.set, &small.sides);
    // the offset with the largest share at the edge of the set, for the check
    let mut worst = (0.0, spec.freqs.first().copied().unwrap_or(0.0));
    // the first offset with sidebands on one real line, and the number of such offsets
    let mut twins: Option<(f64, Vec<(usize, usize)>)> = None;
    let mut meetings = 0;
    let sorted = Sorted::new(&small.sides);
    // the offset nearest to `|T| = 1` per probe: where its margins are read
    let mut unity = vec![(f64::INFINITY, 0.0); spec.loops.len()];
    let mut row = vec![0.0; 2 * head.len()];
    let mut undefined = vec![0u64; spec.loops.len()];
    let mut doubt = Doubt::default();
    for &f in &spec.freqs {
        if let Some(stop) = hb.e.interrupt() {
            stop();
        }
        let mut x = small.answers(&mut hb, f, &b)?;
        x.iter().for_each(|x| hb.reaches(x, false));
        hb.no_clash()?;
        if small.doubtful() {
            let y = small.without_open(|s| s.answers(&mut hb, f, &b))?;
            (x.iter().zip(&y)).for_each(|(x, y)| hb.weigh(&mut doubt, (x, y), f));
            hb.doubt(&doubt, ".ac hb")?;
        }
        let injected = x.split_off(1);
        let x = x.remove(0);
        for x in std::iter::once(&x).chain(&injected) {
            let share = edge_share(&hb.nl, &edge, x);
            if share > worst.0 {
                worst = (share, f);
            }
        }
        let v = sorted.meet(f, &small.sides, &written);
        if !v.is_empty() {
            meetings += 1;
            twins.get_or_insert((f, v));
        }
        let vals = values(&mut hb, &cols, &small, &x, (&written, &vary), f);
        for (o, &(g, c)) in row.chunks_exact_mut(2).zip(&list) {
            let z = match groups[g].side {
                Some(s) => add(C64::ZERO, vals[row_of(s)][c]),
                None => C64::new(fs_spec::NAN, fs_spec::NAN),
            };
            (o[0], o[1]) = (z.re, z.im);
        }
        let gains = row[2 * list.len()..].chunks_exact_mut(2);
        for ((((o, l), y), n), unity) in gains
            .zip(&spec.loops)
            .zip(injected.chunks_exact(2))
            .zip(&mut undefined)
            .zip(&mut unity)
        {
            let t = loop_gain(l, y).unwrap_or_else(|| {
                *n += 1;
                C64::new(fs_spec::NAN, fs_spec::NAN)
            });
            let away = fs_libm::log(fs_libm::hypot(t.re, t.im)).abs();
            if away < unity.0 {
                *unity = (away, f);
            }
            (o[0], o[1]) = (t.re, t.im);
        }
        sink.row_flags(f, &row, RowFlags::default());
        stats.rows += 1;
    }
    sink.end();
    stats.notes.extend(hb.steep_note(".ac hb"));
    stats.notes.extend(hb.unsure_notes(".ac hb"));
    stats.notes.extend(hb.doubt(&doubt, ".ac hb")?);
    if !spec.loops.is_empty() {
        stats.notes.push(
            "NOTICE: .loopgain with .ac ... hb: the loop gain at the swept frequency while the \
             large signal is on; its margins are a figure for this wire, not the verdict: whether \
             the state is stable is checked by .hb itself, with a WARNING if it is not"
                .into(),
        );
    }
    for (l, &count) in spec.loops.iter().zip(&undefined).filter(|(_, n)| **n > 0) {
        stats.diagnostics.push(fs_dev::api::Diagnostic {
            inst: l.inst,
            key: "core:ac:loopgain_nan",
            count,
            message: "loop gain of .loopgain infinite at some frequencies, written as NaN",
        });
    }
    if let Some((f, v)) = twins {
        let name = |s: usize| match s {
            0 => "k = 0".to_string(),
            s => format!("@{}", tag(&small.sides[s].name)),
        };
        let few: Vec<String> = (v.iter().take(3))
            .map(|&(a, b)| format!("{} and {}", name(a), name(b)))
            .collect();
        let more = match v.len() - few.len() {
            0 => String::new(),
            n => format!(" ({n} more pairs)"),
        };
        stats.notes.push(format!(
            "NOTICE: .ac hb: at {f:e} Hz the sidebands {}{more} fall on the same line of the \
             real spectrum (one is at the negative frequency): the line is the sum of the first \
             and the conjugate of the other, so it depends on the phase between the small signal \
             and the tone; the columns hold the two apart{}",
            few.join(", "),
            match meetings {
                1 => String::new(),
                n => format!(" ({n} frequencies of this sweep have such pairs)"),
            }
        ));
    }
    if !hb.nl.is_empty() && !spec.freqs.is_empty() {
        let mut at = vec![spec.freqs[0], spec.freqs[spec.freqs.len() - 1], worst.1];
        at.extend(unity.iter().filter(|u| u.0 < f64::INFINITY).map(|u| u.1));
        at.sort_by(f64::total_cmp);
        at.dedup();
        let cols = Written {
            cols,
            sides: &written,
            vary,
        };
        check(&mut hb, small, (&b, &spec.loops), cols, &at, stats)?;
    }
    (stats.loads, stats.solves, stats.lu_fallbacks) = hb.e.work();
    (stats.lu_branch_moved, stats.lu_branch_risk) = hb.e.lu_branch();
    hb.e.diagnostics(&mut stats.diagnostics);
    crate::sim::run_declined(stats)
}

/// The loop gain at a probe from the answers to its two injections, read at the swept frequency
/// itself: the other sidebands stay closed through the circuit.
fn loop_gain(l: &crate::ac::LoopSpec, y: &[Vec<Vec<C64>>]) -> Option<C64> {
    let read = |y: &[Vec<C64>]| {
        let z = l.read(&y[0]);
        (add(C64::ZERO, z.0), add(C64::ZERO, z.1))
    };
    crate::ac::loop_gain(read(&y[0]), read(&y[1]))
}

/// The sidebands in the order of their shifts.
struct Sorted(Vec<(f64, usize)>);

impl Sorted {
    fn new(sides: &[Sideband]) -> Sorted {
        let mut v: Vec<(f64, usize)> = (sides.iter().enumerate())
            .map(|(i, s)| (s.shift, i))
            .collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        Sorted(v)
    }

    /// The pairs at the offset `f` that are at a frequency and at its negative, one of them
    /// written: `f + s_a = -(f + s_b)`.
    fn meet(&self, f: f64, sides: &[Sideband], written: &[usize]) -> Vec<(usize, usize)> {
        let mut v = Vec::new();
        for &a in written {
            let want = -(2.0 * f + sides[a].shift);
            let near = MEET * (2.0 * f + sides[a].shift.abs() + want.abs());
            let from = self.0.partition_point(|s| s.0 < want - near);
            for &(shift, b) in &self.0[from..] {
                if shift > want + near {
                    break;
                }
                // (one with itself: the line at 0 Hz)
                if a != b && !v.contains(&(b, a)) {
                    v.push((a, b));
                }
            }
        }
        v
    }
}

/// One notice that names the columns without a value.
fn lost(p: &Plan, cols: &Columns, stats: &mut RunStats) {
    let v: Vec<&str> = (cols.terms.iter().zip(&p.columns))
        .filter(|(t, _)| t.is_none())
        .map(|(_, n)| n.as_str())
        .collect();
    if !v.is_empty() {
        let few = v.iter().take(8).copied().collect::<Vec<_>>().join(", ");
        stats.notes.push(format!(
            "NOTICE: .ac hb: {} current column(s) are not available on a .hb solution and written \
             as NaN (terminals that share a node or ground): {few}{}; a 0 V source in series \
             measures such a current",
            v.len(),
            if v.len() > 8 { ", ..." } else { "" }
        ));
    }
}

/// The sidebands at the edge of the set.
pub(super) fn edges(set: &FreqSet, sides: &[Sideband]) -> Vec<usize> {
    (sides.iter().enumerate())
        .filter(|(_, s)| set.at_edge(s.line))
        .map(|(i, _)| i)
        .collect()
}

/// The largest share of a nonlinear unknown's answer that stands at the edge of the set.
pub(super) fn edge_share(nl: &[usize], edge: &[usize], x: &[Vec<C64>]) -> f64 {
    let size = |z: &C64| z.re.abs() + z.im.abs();
    let mut big = 0.0;
    for &u in nl {
        let top = x.iter().fold(0.0, |m, x| fs_spec::fmax(m, size(&x[u - 1])));
        for &s in edge {
            if top > 0.0 {
                big = fs_spec::fmax(big, size(&x[s][u - 1]) / top);
            }
        }
    }
    big
}

/// A sideband that moves with more harmonics.
#[derive(Default)]
struct Move {
    share: f64,
    unk: usize,
    side: usize,
    f: f64,
    /// Index of the right-hand side.
    from: usize,
}

/// A change above the limit that rounding could make.
struct Excused {
    /// The value and where, for the message.
    name: String,
    f: f64,
    /// Here, on the wider set, and what rounding could change.
    vals: [f64; 2],
    noise: f64,
    /// The change as a multiple of `noise`.
    of: f64,
}

/// The columns at the written sidebands.
struct Written<'a> {
    cols: Columns,
    sides: &'a [usize],
    /// Of the cells they need, on the present set.
    vary: Vary,
}

/// The answers of the present set at one offset.
struct Before {
    f: f64,
    /// `[right-hand side][side][unknown - 1]`
    x: Vec<Vec<Vec<C64>>>,
    /// `[written side][column]`
    vals: Vec<Vec<C64>>,
}

/// What the wider set changes.
#[derive(Default)]
struct Moves {
    node: Move,
    /// The same for a written current or difference of voltages; `unk` is its column.
    column: Move,
    /// Share, probe, frequency, the loop gain here and there.
    gain: Option<(f64, usize, f64, [C64; 2])>,
    /// The one that is most likely more than rounding.
    excused: Option<Excused>,
}

/// A change that could be the largest one.
struct Candidate {
    share: f64,
    unk: usize,
    side: usize,
    change: f64,
}

/// `[side][unknown - 1]` for two sets of signs.
type Two = [Vec<Vec<C64>>; 2];

/// What rounding does to each value: the answers when the terms of every row, node by node, change
/// by `SMALL` of their size (the componentwise error bound `|A^-1| |A| |x|`, Skeel 1979; Higham,
/// "Accuracy and Stability of Numerical Algorithms", ch. 7, here by two sets of signs). So a large
/// current counts as far as it reaches, not for a value it has nothing to do with.
struct Floor<'a> {
    pt: &'a HbPoint,
    f: f64,
    /// `[right-hand side]`, `[side][unknown - 1]` of the first set of signs and of the second.
    /// `None`: no answer there.
    known: std::collections::BTreeMap<(usize, usize), Option<Two>>,
}

impl Floor<'_> {
    /// At sideband `s` of the present set, for the answers `x` to right-hand side `from`; `None`: the
    /// solver found no answer.
    fn at<E: Engine>(
        &mut self,
        hb: &mut Hb<'_, E>,
        small: &mut Small,
        (from, x): (usize, &[Vec<C64>]),
        s: usize,
    ) -> Option<&Two> {
        if !self.known.contains_key(&(from, s)) {
            let two = self.solve(hb, small, x, s).ok();
            self.known.insert((from, s), two);
        }
        self.known[&(from, s)].as_ref()
    }

    fn solve<E: Engine>(
        &self,
        hb: &mut Hb<'_, E>,
        small: &mut Small,
        x: &[Vec<C64>],
        s: usize,
    ) -> Result<Two, SimError> {
        let size = |z: C64| fs_libm::hypot(z.re, z.im);
        let n = hb.p.n;
        let fs = self.f + small.sides[s].shift;
        let w = w_of(fs).abs();
        let mut row = vec![0.0; n + 1];
        for (k, &(r, c)) in hb.p.slot_rc.iter().enumerate().filter(|(_, rc)| rc.1 > 0) {
            row[r as usize] += (hb.g[k].abs() + w * hb.c[k].abs()) * size(x[s][c as usize - 1]);
        }
        // Two sums that hold the same current. Over the sidebands: a path whose Fourier coefficient is 0
        // brings nothing, however large the derivative is along the period. Over the time: a
        // switch has its large conductance while its voltage is small. The smaller one is
        // what can cancel; the samples themselves are rounded in the second.
        let ns = hb.sp.set.samples();
        let mut wave: Vec<Option<Vec<f64>>> = vec![None; n];
        for (i, e) in hb.entries.iter().enumerate() {
            let u = hb.nl[e.n] - 1;
            let wave = wave[u].get_or_insert_with(|| {
                let mut v = vec![C64::ZERO; ns];
                for (side, x) in small.sides.iter().zip(x) {
                    v[side.pos] = x[u];
                }
                hb.sp.ft.inverse(&mut v);
                v.into_iter().map(size).collect()
            });
            let moments = |y: &[f64]| -> f64 {
                y.iter()
                    .zip(wave.iter())
                    .map(|(y, v)| y.abs() * v)
                    .sum::<f64>()
                    / ns as f64
            };
            let time = moments(&self.pt.g[i]) + w * moments(&self.pt.c[i]);
            let paths = (x.iter().enumerate())
                .map(|(m, x)| {
                    let [g, c] = small.through(hb, i, s, m);
                    (size(g) + w * size(c)) * size(x[u])
                })
                .sum::<f64>();
            row[hb.rows[e.r]] += fs_spec::fmin(time, paths) + SAMPLES * time;
        }
        let mut seed = 1u64;
        let mut signs = || -> Vec<C64> {
            (row[1..].iter())
                .map(|r| {
                    seed =
                        (seed.wrapping_mul(6364136223846793005)).wrapping_add(1442695040888963407);
                    let r = SMALL * r;
                    C64::new(if seed >> 63 == 0 { r } else { -r }, 0.0)
                })
                .collect()
        };
        let b = [signs(), signs()];
        // around the sideband itself: the one at `k` from there is `k` further on
        let y = small.answers(hb, fs.abs(), &b)?;
        let from = &small.sides[s].k;
        let at: Vec<Option<usize>> = (small.sides.iter())
            .map(|t| {
                let k: Vec<i32> = (t.k.iter().zip(from))
                    .map(|(t, s)| if fs < 0.0 { s - t } else { t - s })
                    .collect();
                small.sides.iter().position(|s| s.k == k)
            })
            .collect();
        let turned = |y: &Vec<Vec<C64>>| -> Vec<Vec<C64>> {
            (at.iter())
                .map(|at| match at {
                    Some(k) if fs < 0.0 => y[*k].iter().map(|z| conj(*z)).collect(),
                    Some(k) => y[*k].clone(),
                    None => vec![C64::ZERO; n],
                })
                .collect()
        };
        Ok([turned(&y[0]), turned(&y[1])])
    }
}

impl Moves {
    /// Is one of them said?
    fn large(&self) -> bool {
        self.node.share > TRUNC
            || self.column.share > TRUNC
            || self.gain.as_ref().is_some_and(|g| g.0 > TRUNC)
    }

    /// Rounding could make this `change`: keep it if it is not sure that it does.
    fn excuse(&mut self, change: f64, noise: f64, f: f64, vals: [f64; 2], name: String) {
        let of = change / noise;
        if of > fs_spec::fmax(SURE, self.excused.as_ref().map_or(0.0, |e| e.of)) {
            self.excused = Some(Excused {
                name,
                f,
                vals,
                noise,
                of,
            });
        }
    }

    /// The written currents here and there, `[written side][column]`, that change by more than
    /// what cancels in them, the largest share first. The nodes are judged apart.
    fn columns<E: Engine>(
        &self,
        hb: &Hb<'_, E>,
        cols: &Columns,
        // what cancels in a column at a written side
        gross: impl Fn(&[Term], usize) -> f64,
        vals: [&[Vec<C64>]; 2],
    ) -> Vec<Candidate> {
        let size = |z: C64| fs_libm::hypot(z.re, z.im);
        let nodal = |c: usize| match hb.p.saves[c] {
            SaveCol::Unk(u) => matches!(
                hb.p.unk_kind[u as usize],
                UnknownKind::Node | UnknownKind::Internal
            ),
            _ => false,
        };
        let mut out = Vec::new();
        for (c, terms) in cols.terms.iter().enumerate().filter(|(c, _)| !nodal(*c)) {
            let Some(terms) = terms else { continue };
            let of = vals.iter().flat_map(|v| v.iter()).map(|v| size(v[c]));
            let top = of.fold(0.0, fs_spec::fmax);
            for (side, (x, y)) in vals[0].iter().zip(vals[1]).enumerate() {
                let change = size(y[c].sub(x[c]));
                let share = change / top;
                // (what cancels is summed only where it can matter)
                if share > fs_spec::fmax(self.column.share, TRUNC)
                    && change > NOISE * gross(terms, side)
                {
                    out.push(Candidate {
                        share,
                        unk: c,
                        side,
                        change,
                    });
                }
            }
        }
        out.sort_by(|a, b| b.share.total_cmp(&a.share));
        out
    }
}

/// Is the set large enough for the small signal? The large signal of `.hb`'s own check (twice
/// the order, one Newton step from the solution) gives new `g(t)`, `c(t)` on a grid twice as
/// fine; the answers at a few offsets are solved again on that set. Larger changes than `.hb`
/// allows itself are said, also when the check was not possible.
fn check<E: Engine>(
    hb: &mut Hb<'_, E>,
    mut small: Small,
    (b, loops): (&[Vec<C64>], &[crate::ac::LoopSpec]),
    mut written: Written,
    at: &[f64],
    stats: &mut RunStats,
) -> Result<(), SimError> {
    let old = given(&hb.sp.set);
    let unclear = |old: &str, hint: &str| {
        format!(
            "WARNING: .ac hb: could not check whether the harmonics are enough for the small signal \
             ({old}): it has products above {hint} that are not small, and no larger set could be \
             solved; compare with a larger order in .hb"
        )
    };
    let Some(wide) = hb.wide.take() else {
        stats.notes.push(format!(
            "WARNING: .ac hb: could not check whether the harmonics are enough for the small \
             signal ({old})"
        ));
        return Ok(());
    };
    let mut base = Vec::with_capacity(at.len());
    for &f in at {
        let x = small.answers(hb, f, b)?;
        let w = (written.sides, &written.vary);
        let vals = values(hb, &written.cols, &small, &x[0], w, f);
        base.push(Before { f, x, vals });
    }
    // the last factorisation stands for the same sidebands of the wider set
    let keep = small.keep.take();
    let sides = std::mem::take(&mut small.sides);
    drop(small);

    let own = hb.sp.set.clone();
    let mut hint = given(&wide.set);
    let (mut sp, v) = larger(hb, wide);
    let mut from = Solved {
        sides: sides.clone(),
        keep,
        v,
    };
    let mut inner = own;
    let mut round = 0;
    // what falls off above the set was judged before (`Above::rises`)
    let mut good: Option<Moves> = None;
    let moves = loop {
        let before = std::mem::replace(&mut hb.sp, sp);
        let r = wider(hb, from, (b, loops), (&mut written, &sides), &base, &inner);
        let used = std::mem::replace(&mut hb.sp, before);
        let Some((moves, above, solved)) = r? else {
            if let Some(moves) = good {
                break moves;
            }
            stats.notes.push(if round == 0 {
                format!(
                    "WARNING: .ac hb: could not check whether the harmonics are enough for the small \
                     signal ({old}); compare with {hint} in .hb"
                )
            } else {
                unclear(&old, &hint)
            });
            return Ok(());
        };
        if moves.large() {
            break moves;
        }
        match above.further(hb, &used.set, round == 0) {
            Further::Enough => break moves,
            Further::Set(set) if round < ROUNDS => {
                hint = given(&set);
                let v;
                (sp, v) = continued(hb, *set, &used, &solved.v);
                from = Solved { v, ..solved };
                inner = used.set;
                round += 1;
                good = (!above.rises).then_some(moves);
            }
            _ => {
                stats.notes.push(unclear(&old, &given(&used.set)));
                return Ok(());
            }
        }
    };
    let gain = moves.gain.filter(|g| g.0 > TRUNC);
    if let Some((_, l, f, [t, u])) = gain {
        let show = |t: C64| {
            let size = fs_libm::hypot(t.re, t.im);
            let turn = fs_libm::atan2(t.im, t.re) * 180.0 / std::f64::consts::PI;
            format!("{size:.4e} at {turn:.2} degrees")
        };
        stats.notes.push(format!(
            "WARNING: .ac hb: too few harmonics for the small signal ({old}): with {hint} in .hb, \
             {} at {f:.4e} Hz would be {} instead of {}; use that or more",
            loops[l].column,
            show(u),
            show(t)
        ));
    }
    match moves.node {
        // the loop gain itself is said
        m if m.from > 0 && gain.is_some() => {}
        m if m.share > TRUNC => {
            let name = node_name(hb, &sides[m.side], m.unk, (m.from, loops));
            stats.notes.push(format!(
                "WARNING: .ac hb: too few harmonics for the small signal ({old}): with {hint} in \
                 .hb, {name} would change by about {:.2} % of the node's largest sideband at \
                 {:.4e} Hz; use that or more",
                100.0 * m.share,
                m.f
            ));
        }
        _ if moves.column.share > TRUNC => {
            let m = moves.column;
            let name = column_name(hb, &sides[written.sides[m.side]], m.unk);
            stats.notes.push(format!(
                "WARNING: .ac hb: too few harmonics for the small signal ({old}): with {hint} in \
                 .hb, {name} would change by about {:.2} % of its largest written sideband at \
                 {:.4e} Hz; use that or more",
                100.0 * m.share,
                m.f
            ));
        }
        _ if gain.is_some() => {}
        _ => {
            if let Some(e) = moves.excused {
                stats.notes.push(format!(
                    "NOTICE: .ac hb: not clear whether the harmonics are enough for the small signal \
                     ({old}): with {hint} in .hb, the size of {} would be {:.4e} instead of {:.4e} at \
                     {:.4e} Hz, but rounding could change it by {:.1e} there; compare with that",
                    e.name, e.vals[1], e.vals[0], e.f, e.noise
                ));
            }
        }
    }
    Ok(())
}

/// A node at a sideband. `from`: the right-hand side, the sources of the deck, then two injections per
/// probe.
fn node_name<E: Engine>(
    hb: &Hb<'_, E>,
    side: &Sideband,
    unk: usize,
    (from, loops): (usize, &[crate::ac::LoopSpec]),
) -> String {
    let name = &hb.p.unknown_names()[unk];
    let at = if side.k.iter().all(|k| *k == 0) {
        String::new()
    } else {
        format!("@{}", tag(&side.name))
    };
    let of = match from {
        0 => String::new(),
        q => format!(" (under the injection of {})", loops[(q - 1) / 2].column),
    };
    format!("V({name}{at}){of}")
}

/// A written column at a sideband.
fn column_name<E: Engine>(hb: &Hb<'_, E>, side: &Sideband, col: usize) -> String {
    let name = &hb.p.columns[col];
    if side.k.iter().all(|k| *k == 0) {
        name.clone()
    } else {
        named(name, &tag(&side.name))
    }
}

/// The set as the `.hb` card would give it.
pub(super) fn given(s: &FreqSet) -> String {
    let v: Vec<String> = s.order.iter().map(u32::to_string).collect();
    let mut t = format!("order={}", v.join(","));
    if s.order.len() > 1 {
        t += &format!(" maxorder={}", s.maxorder);
    }
    t
}

/// The check's set on a grid twice as fine (where that is not too much), with states to start
/// from, and its solution.
pub(super) fn larger<E: Engine>(hb: &Hb<'_, E>, wide: Wide) -> (Space, super::Spec) {
    let set = &wide.set;
    let fine: Vec<usize> = set.grid.iter().map(|g| 2 * g).collect();
    let samples: usize = fine.iter().product();
    let grid = if samples <= MAX_SAMPLES && samples * hb.entries.len() <= MAX_CELLS {
        fine
    } else {
        set.grid.clone()
    };
    let mut sp = Space::new(set.on_grid(grid));
    sp.take_states(&hb.sp);
    (sp.y, sp.b) = (wide.y, wide.b);
    (sp, wide.v)
}

/// The solution with every instant of switching where it is (`moved.rs`).
pub(super) fn exact<E: Engine>(hb: &mut Hb<'_, E>, pt: HbPoint) -> Result<HbPoint, SimError> {
    match hb.exact(&pt.v, true) {
        Ok(new) => Ok(new.unwrap_or(pt)),
        Err(Some(e)) => Err(e),
        Err(None) => hb.not_exact(&pt.v).map(|()| pt),
    }
}

/// The devices along `v` on the present set, loaded until none limits its voltage, with their
/// instants of switching; `None`: they do not settle.
pub(super) fn settled<E: Engine>(
    hb: &mut Hb<'_, E>,
    v: super::Spec,
) -> Result<Option<HbPoint>, SimError> {
    match hb.exact(&v, false) {
        Ok(None) => {}
        Ok(new) => return Ok(new),
        Err(_) => return Ok(None),
    }
    let mut loads = 0;
    let o = loop {
        let Ok(o) = hb.load(&v, false, false) else {
            return Ok(None);
        };
        if o.limited == 0 {
            break o;
        }
        loads += 1;
        if loads == MAX_LOADS {
            return Ok(None);
        }
    };
    let mean = |x: &[f64]| x.iter().sum::<f64>() / x.len() as f64;
    Ok(Some(HbPoint {
        v,
        full: Vec::new(),
        mean: (o.g.iter().zip(&o.c))
            .map(|(g, c)| (mean(g), mean(c)))
            .collect(),
        g: o.g,
        c: o.c,
    }))
}

/// Where the sidebands of one set stand in another.
pub(super) fn mapped(sides: &[Sideband], to: &[Sideband]) -> Option<Vec<usize>> {
    (sides.iter())
        .map(|s| to.iter().position(|t| t.k == s.k))
        .collect()
}

/// The largest change on the present (wider) set against the answers `base` at the sidebands `own`,
/// and what the devices bring outside it; `None`: no answer there. `from`: the set before, `inner`.
fn wider<E: Engine>(
    hb: &mut Hb<'_, E>,
    from: Solved,
    (b, loops): (&[Vec<C64>], &[crate::ac::LoopSpec]),
    (written, own): (&mut Written, &[Sideband]),
    base: &[Before],
    inner: &FreqSet,
) -> Result<Option<(Moves, Above, Solved)>, SimError> {
    let Some(pt) = settled(hb, from.v)? else {
        return Ok(None);
    };
    let Ok(mut small) = pt.small(hb) else {
        return Ok(None);
    };
    let maps = (mapped(own, &small.sides), mapped(&from.sides, &small.sides));
    let (Some(map), Some(last)) = maps else {
        return Ok(None);
    };
    let sides = own;
    small.dense = CHECK_DENSE;
    small.keep = from.keep.map(|f| f.at(&last));
    small.consider(hb, hb.known()?);
    let node: Vec<bool> = (hb.p.unk_kind[1..].iter())
        .map(|k| matches!(k, UnknownKind::Node | UnknownKind::Internal))
        .collect();
    let there: Vec<usize> = written.sides.iter().map(|&s| map[s]).collect();
    let vary = vary(hb, &pt, &small, &mut written.cols, &there)?;
    let size = |z: C64| fs_libm::hypot(z.re, z.im);
    let mut out = Moves::default();
    let mut above = Above::default();
    for Before { f, x: base, vals } in base {
        let f = *f;
        let Ok(y) = small.answers(hb, f, b) else {
            return Ok(None);
        };
        let new = values(hb, &written.cols, &small, &y[0], (&there, &vary), f);
        let mut floor = Floor {
            pt: &pt,
            f,
            known: Default::default(),
        };
        let most = (vals.iter().chain(&new).flatten())
            .map(|z| size(*z))
            .filter(|z| z.is_finite())
            .fold(0.0, fs_spec::fmax);
        let list = {
            let cancels = |terms: &[Term], side: usize| {
                let s = there[side];
                gross(hb, terms, &y[0], (s, side), f + small.sides[s].shift, &vary)
            };
            out.columns(hb, &written.cols, cancels, [vals, &new])
        };
        for c in list {
            let s = there[c.side];
            let two = floor.at(hb, &mut small, (0, &y[0]), s);
            let Some(terms) = &written.cols.terms[c.unk] else {
                continue;
            };
            let fs = f + small.sides[s].shift;
            if terms.iter().any(|t| matches!(t, Term::Freq(..))) && fs != 0.0 {
                hb.e.ac_freq(w_of(fs.abs()));
            }
            // (without the drive of the sources, which is not solved for)
            let of = |x: &[Vec<C64>]| value(hb, terms, (x, x), (s, c.side), fs, &vary);
            let none = of(&vec![vec![C64::ZERO; hb.p.n]; small.sides.len()]);
            let noise: f64 = match two {
                Some(two) => two.iter().map(|x| size(of(x).sub(none))).sum(),
                None => SMALL * most,
            };
            if c.change > noise {
                out.column = Move {
                    share: c.share,
                    unk: c.unk,
                    side: c.side,
                    f,
                    from: 0,
                };
                break;
            }
            let at = [&vals[c.side][c.unk], &new[c.side][c.unk]].map(|z| size(*z));
            let name = column_name(hb, &sides[written.sides[c.side]], c.unk);
            out.excuse(c.change, noise, f, at, name);
        }
        let pairs = base[1..].chunks_exact(2).zip(y[1..].chunks_exact(2));
        for (l, ((x, y), spec)) in pairs.zip(loops).enumerate() {
            let t = [loop_gain(spec, x), loop_gain(spec, y)];
            let [Some(t), Some(u)] = t else { continue };
            let d = size(u.sub(t));
            let back = |t: C64| size(C64::new(1.0 + t.re, t.im));
            let share = d / fs_spec::fmax(size(t), size(u));
            if d > NO_GAIN * back(t) * back(u) && share > out.gain.map_or(0.0, |g| g.0) {
                out.gain = Some((share, l, f, [t, u]));
            }
        }
        for (from, (x, y)) in base.iter().zip(&y).enumerate() {
            // (a node can be still here and answer there)
            let top: Vec<f64> = (0..hb.p.n)
                .map(|u| {
                    (x.iter().zip(&map)).fold(0.0, |m, (x, &to)| {
                        fs_spec::fmax(m, fs_spec::fmax(size(x[u]), size(y[to][u])))
                    })
                })
                .collect();
            let most = (top.iter().zip(&node))
                .filter(|(_, n)| **n)
                .fold(0.0, |m, (t, _)| fs_spec::fmax(m, *t));
            let mut list = Vec::new();
            for u in (0..hb.p.n).filter(|&u| node[u] && top[u] > 0.0) {
                for (side, (x, &to)) in x.iter().zip(&map).enumerate() {
                    let change = size(y[to][u].sub(x[u]));
                    let share = change / top[u];
                    if share > fs_spec::fmax(out.node.share, TRUNC) {
                        list.push(Candidate {
                            share,
                            unk: u + 1,
                            side,
                            change,
                        });
                    }
                }
            }
            list.sort_by(|a, b| b.share.total_cmp(&a.share));
            for c in list {
                let s = map[c.side];
                let noise: f64 = match floor.at(hb, &mut small, (from, y), s) {
                    Some(two) => two.iter().map(|x| size(x[s][c.unk - 1])).sum(),
                    None => SMALL * most,
                };
                if c.change > noise {
                    out.node = Move {
                        share: c.share,
                        unk: c.unk,
                        side: c.side,
                        f,
                        from,
                    };
                    break;
                }
                let at = [x[c.side][c.unk - 1], y[s][c.unk - 1]].map(size);
                let name = node_name(hb, &sides[c.side], c.unk, (from, loops));
                out.excuse(c.change, noise, f, at, name);
            }
        }
        if !out.large() {
            for y in &y {
                above.see(hb, &small, (f, y, false), (inner, TRUNC));
            }
        }
    }
    let solved = Solved {
        sides: std::mem::take(&mut small.sides),
        keep: small.keep.take(),
        v: Vec::new(),
    };
    drop(small);
    Ok(Some((out, above, Solved { v: pt.v, ..solved })))
}
