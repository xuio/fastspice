//! Is the result of `.hb` right? Newton says that the equations of the set hold. What it cannot say:
//! whether the set has enough lines, whether the samples see what the devices do, whether a number
//! hangs on the last digit or on an element that is there for the operating point only.
//!
//! **More lines, other samples.** The circuit is solved further on a wider set: twice the order and
//! the mixing order. The devices are loaded again at every step, each time on samples moved by
//! another irrational part of a sample, another one per axis ([`SHIFT`]). A product that aliases onto
//! a line turns there with the shift, so it cannot be the same here and in the result. The state is
//! accepted where a load at new samples agrees with it.
//!
//! **What is compared is what is written**: every column, currents too, by the function that writes
//! them; line by line against the largest line of the same column, not against a tolerance: a small
//! signal is a result too. Only a current that changes by less than `abstol` counts as right.
//!
//! **The last digits.** The devices once more with other last digits in their voltages: what a column
//! moves by then is its rounding, below which nothing is said. Too much of it is an expression that
//! compares two equal numbers.
//!
//! **Helpers** ([`Hb::held_by_helpers`]). The operating point has a very small conductance beside every
//! capacitor and at nodes without a path for a direct current. A mean value that hangs on them is none.

use fs_lu::{C64, Scalar};

use super::set::FreqSet;
use super::solve::{
    ABSENT, CHECK_DENSE, Coarse, KNOWN, MAX_Z, NO_ESTIMATE, Space, TRUNC, Wide, measure, size,
};
use super::source::Drive;
use super::{BLIND, Grid, Hb, How, MAX_SAMPLES, Spec, Tones, declined, table, tones_of};
use crate::ac::engine_err;
use crate::engine::{Engine, IterOut};
use crate::sim::{RunStats, SimError};

/// Loads of the wider set at most, and at least (each at other samples).
const LOOKS: usize = 8;
const LEAST: usize = 2;
/// Where a step from the result overshoots (an exponential law), Newton's method with the devices'
/// own voltage limits takes over once, for so many loads at most.
const HELP: u64 = 30;
/// A step of so many times the largest line has overshot: there is nothing to load the devices at.
const OVERSHOT: f64 = 10.0;
/// A load agrees with the solution if no line moves by more than this.
const AGREES: f64 = TRUNC / 10.0;
/// A change is given as a number if the samples blur it by no more than this part.
const SURE: f64 = 0.3;
/// The matrix is made again when the mean stamps moved it by more (`solve.rs`).
const MOVED: f64 = 0.25;
/// Residual of the linear solver; a port's small line beside large ones needs more digits.
const LINEAR: (f64, f64) = (1e-2, 1e-5);
/// Samples times stamps (256 MB).
const MAX_CELLS: usize = 1 << 25;
/// Shifts of the samples per axis, times the number of the look: roots of primes less their
/// whole part, no two of them in a ratio of whole numbers.
const SHIFT: [f64; 4] = [
    0.414_213_562_373_095_1,
    0.732_050_807_568_877_2,
    0.236_067_977_499_789_8,
    0.645_751_311_064_590_7,
];
/// Rounding of a column: so many times what other last digits make of it, and this part of the
/// largest value of its kind.
const ROUNDING: f64 = 8.0;
/// A mean value counts as held by the helpers above this, against itself or its node's largest
/// line; and one below this part of the largest voltage or current of the circuit is none.
const HELD: f64 = 0.1;
const TINY: f64 = 1e-6;

/// The change of a line, relative to the largest one of its column.
#[derive(Clone, Copy, Debug, Default)]
struct Moved {
    share: f64,
    /// Column, or unknown behind them.
    at: usize,
    f: f64,
    from: C64,
    to: C64,
}

/// The solution on the wider set.
struct Wider {
    v: Spec,
    /// How far the last load at other samples still moves it.
    rest: f64,
    /// Every column and every unknown, `[line][..]`.
    all: Vec<Vec<C64>>,
    /// How far other samples alone move an unknown or a device current of the result.
    samples: f64,
    /// The port voltages at their own lines.
    ports: Vec<C64>,
}

/// Why there is none, and by what part the first step moves which unknown.
struct Lost {
    why: String,
    first: (f64, String),
}

fn top(z: impl Iterator<Item = C64>) -> f64 {
    z.fold(0.0, |m, z| fs_spec::fmax(m, size(z)))
}

impl<E: Engine> Hb<'_, E> {
    /// The set of the check and its order as the card would say it. `None`: not one line more fits.
    fn wider_set(&self) -> Option<(FreqSet, String)> {
        let set = &self.sp.set;
        let mut order: Vec<u32> = set.order.iter().map(|&o| (2 * o).max(o + 4)).collect();
        // (1 names no product of two tones, 2 none that comes back to a tone)
        let mut mix = (2 * set.maxorder).max(set.maxorder + 2);
        loop {
            if let Some(stop) = self.e.interrupt() {
                stop();
            }
            let mut w = set.wider(&order, mix);
            // one axis is cheap: also twice the samples
            if let ([g], [own]) = (&w.grid[..], &set.grid[..])
                && 2 * own > *g
                && 2 * own <= MAX_SAMPLES
            {
                w = w.on_grid(vec![2 * own]);
            }
            let cells = w.samples().saturating_mul(self.entries.len().max(1));
            let z = w.lines.len() * self.nl.len() * self.rows.len();
            if w.samples() <= MAX_SAMPLES && cells <= MAX_CELLS && z <= MAX_Z {
                let list: Vec<String> = order.iter().map(u32::to_string).collect();
                let mut hint = format!("order={}", list.join(","));
                if order.len() > 1 {
                    hint += &format!(" maxorder={mix}");
                }
                return (w.lines.len() > set.lines.len()).then_some((w, hint));
            }
            if order == set.order && mix == set.maxorder {
                return None;
            }
            (order.iter_mut().zip(&set.order)).for_each(|(o, &own)| *o = u32::midpoint(*o, own));
            mix = u32::midpoint(mix, set.maxorder);
        }
    }

    /// Messages about the result: `v` of the nonlinear unknowns, the devices `o` there with their
    /// probes, every unknown and the mean stamps.
    pub(super) fn check(
        &mut self,
        v: &Spec,
        o: &Grid,
        (full, mean): (&[Vec<C64>], &[(f64, f64)]),
        drives: &[Drive],
        stats: &mut RunStats,
    ) -> Result<Vec<String>, SimError> {
        let mut notes = Vec::new();
        self.wide = None;
        if let Some((part, name)) = self.loose.take() {
            notes.push(format!(
                "WARNING: .hb: Newton's method came to a stand with {name} (or a current there) \
                 still moving by {:.2} % of its largest line",
                100.0 * part
            ));
        }
        if let Some((part, name)) = self.near.take() {
            notes.push(format!(
                "WARNING: .hb: Newton's method finds no end at a limit without any width; the voltages \
                 fit the currents to {:.4} % of the largest line of {name}, a current of the limit \
                 itself can be further off, and whether the harmonics are enough \
                 could not be checked; compare with .tran ... steady",
                100.0 * part
            ));
            // (from here no wider set finds an end either)
            return Ok(notes);
        }
        let balance = self.balance(v, o, full, mean);
        if let Some((part, name)) = balance.filter(|_| notes.is_empty()) {
            notes.push(format!(
                "WARNING: .hb: the currents at {name} do not balance: {:.2} % of the largest line of \
                 what the devices there carry is left over",
                100.0 * part
            ));
        }
        let own = self.written(o, full, (drives, &tones_of(drives)));
        let floor = self.last_digits(v, full, &own, drives)?;
        notes.extend(self.decided_by_rounding(&own, &floor));
        // An unknown that is not written counts through the columns that are, and a current that
        // changes by less than the smallest one the deck asks for is right.
        let nc = self.p.columns.len();
        let floor: Vec<f64> = (floor.iter().enumerate())
            .map(|(k, &f)| match self.is_amps(k) {
                _ if nc > 0 && k >= nc => f64::INFINITY,
                true => fs_spec::fmax(f, self.p.run.abstol),
                false => f,
            })
            .collect();

        let given = {
            let list: Vec<String> = self.sp.set.order.iter().map(u32::to_string).collect();
            list.join(",")
        };
        let finer = {
            let over = (self.sp.set).per_tone(|g, r| 2 * (g as u32 / (2 * r + 1)).max(1));
            let list: Vec<String> = over.iter().map(u32::to_string).collect();
            format!("oversample={}", list.join(","))
        };
        let Some((set, hint)) = self.wider_set() else {
            notes.push(format!(
                "WARNING: .hb: could not check whether the harmonics are enough (order={given}): a \
                 larger set is too large"
            ));
            return Ok(notes);
        };
        let kept = self.elim.take();
        let (sp, map, tones) = self.wider_space(set, drives);
        let base = std::mem::replace(&mut self.sp, sp);
        let how = std::mem::replace(
            &mut self.how,
            How {
                settle: true,
                shake: false,
                hold: None,
            },
        );
        let few = (o, &base);
        let r = self.on_wider(v, few, (&map, &floor), (drives, &tones), stats);
        let lines: Vec<f64> = self.sp.set.lines.iter().map(|l| l.f).collect();
        let wider = std::mem::replace(&mut self.sp, base);
        (self.elim, self.how) = (kept, how);
        let w = match r? {
            Ok(w) => w,
            Err(Lost { why, first }) if first.0 > TRUNC => {
                notes.push(format!(
                    "WARNING: .hb: too few harmonics or time samples (order={given}): with {hint}, {} \
                     would change, by more than can be estimated from this result ({why}); compare the \
                     two",
                    first.1
                ));
                return Ok(notes);
            }
            Err(Lost { why, .. }) => {
                notes.push(format!(
                    "WARNING: .hb: could not check whether the harmonics are enough (order={given}): \
                     {why}; compare with {hint}"
                ));
                return Ok(notes);
            }
        };
        for (k, z) in w.ports.iter().enumerate() {
            let (a, b) = self.watch[k].nodes;
            let own = (self.sp.set.find(self.watch[k].f))
                .map_or(C64::ZERO, |l| full[l][a as usize].sub(full[l][b as usize]));
            self.watch[k].moved = size(z.sub(own));
        }
        let [more, absent] = compare(&own, &w.all, &map, &floor, &lines);
        self.wide = Some(Wide {
            set: wider.set,
            v: w.v,
            y: wider.y,
            b: wider.b,
        });

        let name = |m: &Moved| self.name_of(m.at);
        let much = |m: &Moved| {
            let show = |z: C64| if m.f == 0.0 { z.re } else { size(z) };
            format!(
                "{} would change by {:.2} % of its largest line, at {:.4e} Hz from {:.4e} to {:.4e}",
                name(m),
                100.0 * m.share,
                m.f,
                show(m.from),
                show(m.to)
            )
        };
        let by_samples = w.samples > TRUNC;
        let sure = w.rest <= fs_spec::fmax(AGREES, SURE * more.share);
        if more.share > TRUNC && !sure {
            notes.push(format!(
                "WARNING: .hb: too few harmonics or time samples (order={given}): with {hint}, {} \
                 would change, by more than can be estimated from this result (a hard switch or \
                 edge); compare the two",
                name(&more)
            ));
        } else if w.rest > TRUNC && !sure {
            notes.push(format!(
                "WARNING: .hb: could not check whether the harmonics are enough (order={given}): with \
                 {hint} the result still changes with the time samples; compare with {finer}"
            ));
        } else if more.share > TRUNC && drives.iter().any(|d| d.rest(&self.sp.set) > BLIND) {
            notes.push(format!(
                "WARNING: .hb: too few harmonics (order={given}): with {hint}, {} would change; how far \
                 it is off cannot be told, because a large part of a source's waveform is missing; compare the \
                 two",
                name(&more)
            ));
        } else if more.share > TRUNC && by_samples && 2.0 * w.samples > more.share {
            notes.push(format!(
                "WARNING: .hb: too few time samples per period: on others, and more of them, {}; use \
                 {finer} or more",
                much(&more)
            ));
        } else if more.share > TRUNC {
            let end = if more.share > NO_ESTIMATE {
                "a hard switch or edge; compare the two"
            } else {
                "use that or more"
            };
            let also = if by_samples {
                format!(" and {finer}")
            } else {
                String::new()
            };
            notes.push(format!(
                "WARNING: .hb: too few harmonics (order={given}): with {hint}, {}; {end}{also}",
                much(&more)
            ));
        }
        if absent.share > ABSENT {
            notes.push(format!(
                "NOTICE: .hb: lines above the order are not in the result, the largest: {} has \
                 about {:.1} % of its largest line at {:.4e} Hz; {hint} shows them",
                name(&absent),
                100.0 * absent.share,
                absent.f
            ));
        }
        Ok(notes)
    }

    /// The name of entry `at` of [`Hb::written`].
    fn name_of(&self, at: usize) -> String {
        let nc = self.p.columns.len();
        match self.p.columns.get(at) {
            Some(c) => c.clone(),
            None if self.is_node(at - nc + 1) => {
                format!("V({})", self.p.unknown_names()[at - nc + 1])
            }
            None => self.p.unknown_names()[at - nc + 1].to_string(),
        }
    }

    /// Is entry `at` of [`Hb::written`] a current?
    fn is_amps(&self, at: usize) -> bool {
        let nc = self.p.columns.len();
        match self.p.columns.get(at) {
            Some(c) => !c.to_ascii_lowercase().starts_with("v("),
            None => !self.is_node(at - nc + 1),
        }
    }

    /// Every column and behind them every unknown, `[line][..]`.
    fn written(&mut self, o: &Grid, full: &[Vec<C64>], of: (&[Drive], &Tones)) -> Vec<Vec<C64>> {
        let mut t = table(self, of, o, full);
        for (t, x) in t.iter_mut().zip(full) {
            t.extend_from_slice(&x[1..]);
        }
        t
    }

    /// The largest part of a device current line that has no way through the rest of the circuit.
    /// The linear solve of `full` has the mean stamps on the solution's place, so what is left over
    /// is what they carry of the difference.
    fn balance(
        &self,
        v: &Spec,
        o: &Grid,
        full: &[Vec<C64>],
        mean: &[(f64, f64)],
    ) -> Option<(f64, String)> {
        let nl = self.sp.lines();
        let mut left = vec![vec![C64::ZERO; nl]; self.rows.len()];
        for (e, &(g, c)) in self.entries.iter().zip(mean) {
            let u = self.nl[e.n];
            for (l, left) in left[e.r].iter_mut().enumerate() {
                let d = full[l][u].sub(v[e.n][l]);
                let t = super::mul(C64::new(g, self.sp.w[l] * c), d);
                *left = C64::new(left.re + t.re, left.im + t.im);
            }
        }
        let none = vec![0.0; self.nl.len() * (2 * nl - 1)];
        let (part, name) = self.part((v, &none), (&self.currents(o), &left), o);
        (part > TRUNC).then_some((part, name))
    }

    /// Per entry of [`Hb::written`]: how far other last digits of the devices' voltages move it, and
    /// what it can be known to at all.
    fn last_digits(
        &mut self,
        v: &Spec,
        full: &[Vec<C64>],
        own: &[Vec<C64>],
        drives: &[Drive],
    ) -> Result<Vec<f64>, SimError> {
        let states = self.sp.states.clone();
        self.how.shake = true;
        let more = self.outer_lines(full);
        let o = self.load_all(v, &more, true, false);
        self.how.shake = false;
        self.sp.states = states;
        let near = match o {
            Ok(o) => {
                let (x, _) = self.unknowns(v, &o)?;
                Some(self.written(&o, &x, (drives, &tones_of(drives))))
            }
            Err(e @ (IterOut::Mismatch | IterOut::Unwritten(_) | IterOut::TooLarge(_))) => {
                return Err(engine_err(e, ".hb check"));
            }
            Err(_) => None,
        };
        let n = own.first().map_or(0, Vec::len);
        let amps = |k: usize| self.is_amps(k);
        let least = self.least();
        // the largest value of each kind
        let mut big = [0.0f64; 2];
        for k in 0..n {
            let b = &mut big[usize::from(amps(k))];
            let t = top(own.iter().map(|r| r[k]));
            *b = fs_spec::fmax(*b, measure(t));
        }
        Ok((0..n)
            .map(|k| {
                let moved = near.as_ref().map_or(0.0, |near| {
                    top(own.iter().zip(near).map(|(a, b)| a[k].sub(b[k])))
                });
                // (one sample on the other side of a switch counts as rounding, but never as so much
                // that a change worth a message is hidden by it)
                let most = TRUNC * top(own.iter().map(|r| r[k]));
                let rounding = if moved <= most {
                    fs_spec::fmin(ROUNDING * moved, most)
                } else {
                    ROUNDING * moved
                };
                rounding + KNOWN * big[usize::from(amps(k))] + least[usize::from(amps(k))]
            })
            .collect())
    }

    /// A column that the last digits decide.
    fn decided_by_rounding(&self, own: &[Vec<C64>], floor: &[f64]) -> Option<String> {
        let share = |k: usize| {
            let t = top(own.iter().map(|r| r[k]));
            floor[k] / (ROUNDING * t)
        };
        // (a column that is itself no more than rounding is none)
        let least = 1e3 * KNOWN * greatest(own);
        let k = (0..floor.len())
            .filter(|&k| {
                let t = top(own.iter().map(|r| r[k]));
                t.is_finite() && t > least && t > self.least()[1]
            })
            .max_by(|&a, &b| share(a).total_cmp(&share(b)))?;
        (share(k) > TRUNC).then(|| {
            format!(
                "WARNING: .hb: {} is decided by the last digits of the voltages ({:.2} % of its largest \
                 line): an expression compares two values that are equal, or a step lies exactly on \
                 one",
                self.name_of(k),
                100.0 * share(k)
            )
        })
    }

    /// The wider set with everything that belongs to it, its lines in the result, the sources on it.
    fn wider_space(
        &mut self,
        set: FreqSet,
        drives: &[Drive],
    ) -> (Space, Vec<Option<usize>>, Tones) {
        let mut sp = Space::new(set);
        let map = sp.map_to(&self.sp);
        for (l, at) in map.iter().enumerate() {
            match at {
                Some(at) => {
                    sp.y[l].clone_from(&self.sp.y[*at]);
                    sp.b[l].clone_from(&self.sp.b[*at]);
                }
                None => sp.y[l] = self.network(sp.w[l]),
            }
        }
        let mut back = vec![usize::MAX; self.sp.lines()];
        for (l, at) in map.iter().enumerate() {
            if let Some(at) = at {
                back[*at] = l;
            }
        }
        let mut tones = Tones::new();
        for d in drives {
            let mut all: Vec<(usize, C64)> = d.tones.iter().map(|&(l, z)| (back[l], z)).collect();
            // the sources' further harmonics
            for (l, z) in d.series(&sp.set) {
                if map[l].is_none() {
                    all.push((l, z));
                    for &(row, _, s) in &d.rows {
                        sp.b[l].push((row, C64::new(s * z.re, s * z.im)));
                    }
                }
            }
            tones.push(all);
        }
        sp.take_states(&self.sp);
        (sp, map, tones)
    }

    /// Newton on the present (wider) set from the result `v`, a load at other samples each time.
    /// `few`: the devices at the result and its set.
    fn on_wider(
        &mut self,
        v: &Spec,
        few: (&Grid, &Space),
        (map, floor): (&[Option<usize>], &[f64]),
        of: (&[Drive], &Tones),
        stats: &mut RunStats,
    ) -> Result<Result<Wider, Lost>, SimError> {
        let start: Spec = (v.iter())
            .map(|s| map.iter().map(|m| m.map_or(C64::ZERO, |m| s[m])).collect())
            .collect();
        let mut v = start.clone();
        let old: Vec<usize> = (0..map.len()).filter(|&l| map[l].is_some()).collect();
        // the dense factorisation of the result's own set, on the same lines of the wider one
        let own = self.keep.clone().map(|c| c.at(old.clone()));
        // a neighbour's over all lines of the wider set comes first
        let mut all = (self.check_lu.take()).filter(|c| c.idx.len() == map.len());
        let goal = if self.watch.is_empty() {
            LINEAR.0
        } else {
            LINEAR.1
        };
        let mut samples = 0.0;
        let mut last = f64::INFINITY;
        let mut first = (0.0, String::new());
        let mut helped = false;
        let mut overshot = false;
        self.elim = None;
        for look in 0..LOOKS {
            self.look_at(look);
            let mut o = if overshot { None } else { self.at_rest(&v)? };
            if o.is_none() && look > 0 && !helped {
                helped = true;
                v.clone_from(&start);
                if let Err(why) = self.with_limits(&mut v, (&mut all, own.as_ref()), stats)? {
                    return Ok(Err(Lost { why, first }));
                }
                last = f64::INFINITY;
                o = self.at_rest(&v)?;
            }
            let Some(o) = o else {
                let why = "a device has no finite current on the way there".into();
                return Ok(Err(Lost { why, first }));
            };
            let mean = Self::means(&o);
            let el = match self.elim.take() {
                Some(el) if self.moved(&el, &mean) <= MOVED => el,
                _ => self.eliminate(mean)?,
            };
            let y = self.currents(&o);
            if look == 0 {
                samples = self.by_samples(&v, few, (&o, &y), map)?;
            }
            let f = self.residual(&el, &v, 1.0, y.clone());
            let jac = self.jac(&el, &o, None);
            let scale = self.scale_of_lines(&v);
            let d = jac.any(&f, (&scale, goal), (&mut all, own.as_ref()), &old);
            stats.solves += 1;
            let Some(d) = d else {
                let why = "the linear solver stalls there".into();
                return Ok(Err(Lost { why, first }));
            };
            let dy = jac.change(&d);
            let (part, name) = self.part((&v, &d), (&y, &dy), &o);
            if look == 0 {
                first = (part, name);
            }
            self.elim = Some(el);
            let settled = part <= AGREES && look + 1 >= LEAST;
            // samples that never agree: more looks say no more
            let idle = look + 1 > 2 * LEAST && part > 0.5 * last;
            last = part;
            overshot = !helped && part > OVERSHOT;
            if settled || idle || look + 1 == LOOKS {
                self.check_lu = all;
                let (all, x) = self.columns_at(&v, of)?;
                // what of the written numbers the samples decide (a node's own balance of currents
                // can be a small difference of large ones, and `part` with it)
                let rest = if settled {
                    part
                } else {
                    self.look_at(look + 1);
                    let (other, _) = self.columns_at(&v, of)?;
                    let same: Vec<Option<usize>> = (0..map.len()).map(Some).collect();
                    let f = vec![0.0; map.len()];
                    compare(&all, &other, &same, floor, &f)[0].share
                };
                let ports = (self.watch.iter())
                    .map(|w| {
                        let l = self.sp.set.find(w.f);
                        l.map_or(C64::ZERO, |l| {
                            x[l][w.nodes.0 as usize].sub(x[l][w.nodes.1 as usize])
                        })
                    })
                    .collect();
                return Ok(Ok(Wider {
                    all,
                    v,
                    rest,
                    samples,
                    ports,
                }));
            }
            let flat = self.flat();
            for (n, s) in v.iter_mut().enumerate() {
                for (l, z) in s.iter_mut().enumerate() {
                    *z = z.sub(flat.get(&d, n, l));
                }
            }
        }
        let why = "no end".into();
        Ok(Err(Lost { why, first }))
    }

    /// The samples of look `n`.
    fn look_at(&mut self, n: usize) {
        let by: Vec<f64> = (0..self.sp.set.grid.len())
            .map(|a| {
                let s = (n + 1) as f64 * SHIFT[a % SHIFT.len()];
                s - s.floor()
            })
            .collect();
        self.sp.move_samples(&by);
    }

    /// [`Hb::written`] along `v` on the present samples, and every unknown.
    #[allow(clippy::type_complexity)]
    fn columns_at(
        &mut self,
        v: &Spec,
        of: (&[Drive], &Tones),
    ) -> Result<(Vec<Vec<C64>>, Vec<Vec<C64>>), SimError> {
        let err = |e| engine_err(e, ".hb check");
        let o = self.load(v, true, false).map_err(err)?;
        let (x, _) = self.unknowns(v, &o)?;
        let more = self.outer_lines(&x);
        let o = if more.is_empty() {
            o
        } else {
            self.load_all(v, &more, true, false).map_err(err)?
        };
        Ok((self.written(&o, &x, of), x))
    }

    /// Everything written of an oscillator against its solution with more harmonics (`osc.rs`).
    pub(super) fn check_oscillator(
        &mut self,
        v: &Spec,
        o: &Grid,
        full: &[Vec<C64>],
        drives: &[Drive],
    ) -> Result<Option<String>, SimError> {
        let Some((set, more)) = (self.wide.as_ref()).map(|w| (w.set.clone(), w.v.clone())) else {
            return Ok(None);
        };
        let own = self.written(o, full, (drives, &tones_of(drives)));
        let mut floor = self.last_digits(v, full, &own, drives)?;
        for (k, f) in floor.iter_mut().enumerate() {
            // (nor what the tolerances do not see)
            let volts = self.name_of(k).to_ascii_lowercase().starts_with("v(");
            let run = &self.p.run;
            *f = fs_spec::fmax(*f, if volts { run.vntol } else { run.abstol });
        }
        let kept = self.elim.take();
        let (mut sp, map, tones) = self.wider_space(set, drives);
        for l in 0..sp.lines() {
            // (its frequency is a little different)
            sp.y[l] = self.network(sp.w[l]);
        }
        let base = std::mem::replace(&mut self.sp, sp);
        let all = self.columns_at(&more, (drives, &tones));
        let lines: Vec<f64> = self.sp.set.lines.iter().map(|l| l.f).collect();
        let order = std::mem::replace(&mut self.sp, base).set.order[0];
        self.elim = kept;
        let [m, _] = compare(&own, &all?.0, &map, &floor, &lines);
        let given = self.sp.set.order[0];
        Ok((m.share > TRUNC).then(|| {
            let show = |z: C64| if m.f == 0.0 { z.re } else { size(z) };
            format!(
                "WARNING: .hb: too few harmonics (order={given}): with order={order}, {} would change \
                 by {:.2} % of its largest line, at {:.4e} Hz from {:.4e} to {:.4e}; use that or more",
                self.name_of(m.at),
                100.0 * m.share,
                m.f,
                show(m.from),
                show(m.to)
            )
        }))
    }

    /// The devices exactly at `v`. `None`: one has no finite current there.
    fn at_rest(&mut self, v: &Spec) -> Result<Option<Grid>, SimError> {
        match self.load(v, false, false) {
            Ok(o) if o.limited == 0 => Ok(Some(o)),
            Err(e @ (IterOut::Mismatch | IterOut::Unwritten(_) | IterOut::TooLarge(_))) => {
                Err(engine_err(e, ".hb check"))
            }
            _ => Ok(None),
        }
    }

    /// Newton's method as for the result itself, on the present set and samples.
    fn with_limits(
        &mut self,
        v: &mut Spec,
        (all, own): (&mut Option<Coarse>, Option<&Coarse>),
        stats: &mut RunStats,
    ) -> Result<Result<(), String>, SimError> {
        let (keep, how) = (self.keep.take(), std::mem::take(&mut self.how));
        let (rough, loose) = (self.rough.take(), self.loose.take());
        let work = self.work.1;
        self.work.1 = self.work.0 + HELP * self.sp.set.samples() as u64;
        self.keep = all.take().or_else(|| own.cloned());
        let r = self.newton(v, 1.0, (1.0, CHECK_DENSE), stats);
        *all = (self.keep.take()).filter(|c| c.idx.len() == self.sp.lines());
        (self.keep, self.how, self.work.1) = (keep, how, work);
        (self.rough, self.loose) = (rough, loose);
        r
    }

    /// How far the lines of the result move if only the devices' currents become those of the
    /// samples `(o, y)`: the largest part of an unknown's or a current's largest line.
    fn by_samples(
        &mut self,
        v: &Spec,
        (few, base): (&Grid, &Space),
        (o, y): (&Grid, &[Vec<C64>]),
        map: &[Option<usize>],
    ) -> Result<f64, SimError> {
        // the currents of the result's own samples, on its own lines
        let was: Vec<Vec<C64>> = (few.i.iter().zip(&few.q))
            .map(|(i, q)| base.currents_of(i, q))
            .collect();
        let dy: Vec<Vec<C64>> = (was.iter().zip(y))
            .map(|(was, y)| {
                (map.iter().zip(y))
                    .map(|(at, y)| at.map_or(C64::ZERO, |at| was[at].sub(*y)))
                    .collect()
            })
            .collect();
        let mean = Self::means(o);
        let flat = self.flat();
        let mut d = vec![0.0; self.nl.len() * (2 * self.sp.lines() - 1)];
        for (l, _) in map.iter().enumerate().filter(|(_, at)| at.is_some()) {
            let mut rhs = vec![C64::ZERO; self.p.n];
            for (dy, &u) in dy.iter().zip(&self.rows) {
                rhs[u - 1] = dy[l];
            }
            let m = self.matrix(l, &mean);
            let x = self.solve(self.sp.set.lines[l].f, &m, &[rhs])?.remove(0);
            for (n, &u) in self.nl.iter().enumerate() {
                flat.add(&mut d, n, l, x[u - 1]);
            }
        }
        Ok(self.part((v, &d), (y, &dy), o).0)
    }

    /// Mean values that hang on the conductances which only help the operating point: a node whose
    /// direct current has no other way out has no settled state. `Err`: refused by name.
    pub(super) fn held_by_helpers(
        &mut self,
        full: &[Vec<C64>],
        mean: &[(f64, f64)],
    ) -> Result<Option<String>, SimError> {
        let x0 = &full[0];
        let mut rhs = vec![C64::ZERO; self.p.n];
        for &(r, n, g) in &self.helpers {
            if r > 0 {
                rhs[r - 1].re += g * x0[n].re;
            }
        }
        let a = self.matrix(0, mean);
        // (a circuit whose matrix needs the helpers to be regular is just the case: the matrix has
        // them, the answer is then the whole mean value)
        let d = self.solve(0.0, &a, &[rhs])?.remove(0);
        // Nodes only: they are what the helpers hold. The current of a helper itself goes the same way
        // as every direct current, and through a supply that feeds only capacitors and gates these few
        // pA are all there is: right as far as the operating point is.
        let nodes = || (1..=d.len()).filter(|&u| self.is_node(u));
        let big = (full.iter().flat_map(|x| nodes().map(|u| size(x[u]))))
            .fold(0.0, |b, x| fs_spec::fmax(b, measure(x)));
        let mut worst = (0.0f64, 0);
        for u in nodes() {
            let (d, of) = (size(d[u - 1]), top(full.iter().map(|x| x[u])));
            if of > TINY * big && d > worst.0 * of {
                worst = (d / of, u);
            }
        }
        let (share, u) = worst;
        if share <= TRUNC {
            return Ok(None);
        }
        let name = self.p.unknown_names()[u].to_string();
        if share > HELD {
            return Err(declined(format!(
                "{name} has no settled mean value: a direct current that flows there has no way out \
                 (only capacitors, or a node without a path to ground)"
            )));
        }
        Ok(Some(format!(
            "WARNING: .hb: the mean value of {name} is held by the very small conductances of the \
             operating point (about {:.2} % of it): it has hardly a path for a direct current, and \
             .tran needs very long to get there",
            100.0 * share
        )))
    }
}

fn greatest(own: &[Vec<C64>]) -> f64 {
    (own.iter().flatten())
        .map(|z| measure(size(*z)))
        .fold(0.0, fs_spec::fmax)
}

/// The largest change of a line that the result has, and the largest line that it has not.
fn compare(
    own: &[Vec<C64>],
    wide: &[Vec<C64>],
    map: &[Option<usize>],
    floor: &[f64],
    f: &[f64],
) -> [Moved; 2] {
    let mut out = [Moved::default(); 2];
    for (k, &floor) in floor.iter().enumerate() {
        let of = |t: &[Vec<C64>], f: &dyn Fn(usize) -> bool| {
            top((t.iter().enumerate())
                .filter(|(l, _)| f(*l))
                .map(|(_, r)| r[k]))
        };
        let most = fs_spec::fmax(of(own, &|l| l > 0), of(wide, &|l| l > 0));
        let mean = fs_spec::fmax(size(own[0][k]), size(wide[0][k]));
        // (a column that is not available is NaN)
        if !(most.is_finite() && mean.is_finite()) {
            continue;
        }
        for (l, at) in map.iter().enumerate() {
            let from = at.map_or(C64::ZERO, |at| own[at][k]);
            let to = wide[l][k];
            let d = size(to.sub(from));
            let of = if l == 0 {
                fs_spec::fmax(most, mean)
            } else {
                most
            };
            let out = &mut out[usize::from(at.is_none())];
            if d > floor && d > out.share * of {
                *out = Moved {
                    share: d / of,
                    at: k,
                    f: f[l],
                    from,
                    to,
                };
            }
        }
    }
    out
}
