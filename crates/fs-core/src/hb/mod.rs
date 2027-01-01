//! Harmonic balance, `.hb`.
//!
//! The settled state under one or several tones, found in the frequency domain. Method: the
//! linear part is eliminated per frequency with the `.ac` matrix and LU (Nakhla and Vlach, "A
//! piecewise harmonic balance technique", IEEE Trans. CAS 23(2), 1976); unknown are only the
//! voltages (and branch currents) the nonlinear devices read. Those devices are the transient's
//! own code, loaded at every sample of a product grid of the tone phases (Kundert, White,
//! Sangiovanni-Vincentelli, "Steady-State Methods for Simulating Analog and Microwave Circuits",
//! 1990). Newton's linear systems: `solve.rs`.
//!
//! Per line `k` at `w`, with the present mean conductance and capacitance `Gm`, `Cm` of the
//! nonlinear stamps (rows R, columns N): `A = G + jwC + Y(w) + E_R (Gm + jw Cm) E_N^T` and
//! `V = E_N^T A^-1 [B - E_R (I + jw Q - (Gm + jw Cm) V)]`.
//!
//! Currents and charges of a sample come from two transient loads with zero history: `ag0 = 0`
//! gives `A x - b = i(x)`, `ag0 = 2^100` gives `q(x)` (the current's share is 1e-30).

mod ac;
mod beyond;
mod chain;
mod check;
mod cycle;
mod dense;
mod events;
mod floquet;
mod fourier;
mod jumps;
mod krylov;
mod moved;
mod name;
mod noise;
mod osc;
mod phase;
mod ports;
mod power;
mod reads;
mod relations;
mod set;
mod small;
mod solve;
mod source;
mod start;

pub(crate) use ac::{run_ac_hb, side_option};
pub(crate) use floquet::{eigenvalues, stable_option};
pub(crate) use noise::{Difference, input_side, run_noise_hb};

use fs_dev::api::{AcSupport, Class, Decline, Init, IterCx, Mode, Phase, StepCx};
use fs_ir::output::{RowFlags, RowSink};
use fs_ir::{Analysis, Circuit, ExprNode, InstKind, Leaf, Op, Value};
use fs_lu::{C64, Scalar};

use crate::ac::{AcCol, ac_column, col_value, dc_step, engine_err, probe_caps};
use crate::engine::{AcSys, Engine, IterOut};
use crate::newton::Cycle;
use crate::op::op_checked;
use crate::plan::{GroupRecipe, Plan, SaveCol, Target, class_rank};
use crate::sim::{Diag, RunStats, SimError};
pub use chain::HbStart;
pub(crate) use chain::PointDriver;
use fourier::mul;
pub use power::{PowerTerms, power_terms};
pub(crate) use power::{elements, terms};
use set::{FreqSet, NoSet};
use small::HbPoint;
use solve::{Coarse, Elim, Space, Wide};
use source::{Drive, drive};

/// `ag0` of the charge load.
const AG_Q: f64 = fs_dev::api::HB_AG;
/// Samples on the grid, at most.
const MAX_SAMPLES: usize = 1 << 20;

/// `.hb`, resolved.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HbSpec {
    set: FreqSet,
    /// Check whether the solution holds (`floquet.rs`).
    pub stable: bool,
    /// `osc=V(a,b)`: the tone is unknown (`osc.rs`).
    pub osc: Option<(u32, u32)>,
}

pub(crate) use osc::oscillator;
pub(crate) use phase::{harmonic, run_noise_osc};

fn bad(key: &str, msg: impl Into<String>) -> Decline {
    Decline::new(key, None, msg)
}

/// So many samples of the devices are kept side by side before they go to their waveforms.
const TOGETHER: usize = 16;
/// Share of a source's alternating part (rms) that the set may leave out without a word.
const EDGE: f64 = 0.01;
/// Above this share the circuit does not see the source's pulses at all, on the wider set of the check
/// no more than here: no size of the error can be told. (Over 474 runs of random circuits with a source
/// left out in part: where the check gave no error or one too small, it was more than 0.8.)
const BLIND: f64 = 0.3;
/// What is left of `ddt`, `idt` and `delay` after the front end's pass (elab/hbmem.rs).
const MEMORY: &str = "its expression has a memory of its own (idt with a reset, a delay that \
                      changes, or inside Q= or Flux=)";
/// The hint every refusal ends with.
const HINT: &str = "use .tran ... steady for this circuit";

impl HbSpec {
    pub fn resolve(a: &Analysis) -> Result<HbSpec, Decline> {
        let Analysis::Hb {
            tones,
            order,
            maxorder,
            oversample,
            ..
        } = a
        else {
            return Err(bad("fs:hb:internal", "not a .hb card"));
        };
        let n = tones.len();
        if n == 0 || tones.iter().any(|f| !(*f > 0.0 && f.is_finite())) {
            return Err(bad("fs:hb:tones", ".hb needs tone frequencies above 0"));
        }
        if let Some(Err(why)) = a.hb_wave() {
            return Err(bad("fs:hb:wave", format!(".hb: {why}")));
        }
        let per_tone = |v: &[u32], default: u32, what: &str, max: u32| {
            match v.len() {
                0 => Ok(vec![default; n]),
                1 => Ok(vec![v[0]; n]),
                l if l == n => Ok(v.to_vec()),
                l => Err(bad(
                    "fs:hb:list",
                    format!(".hb {what}= has {l} values for {n} tones"),
                )),
            }
            .and_then(
                |v: Vec<u32>| match v.iter().find(|x| **x == 0 || **x > max) {
                    Some(x) => Err(bad(
                        "fs:hb:list",
                        format!(".hb {what}={x}: must be 1 to {max}"),
                    )),
                    None => Ok(v),
                },
            )
        };
        let order = per_tone(
            &a.hb_orders().unwrap_or_else(|| order.clone()),
            1,
            "order",
            4096,
        )?;
        let over = per_tone(oversample, 4, "oversample", 64)?;
        let top = order.iter().copied().max().unwrap_or(1);
        let size = |samples: f64| {
            bad(
                "fs:hb:size",
                format!(
                    ".hb: {samples:.0} time samples for these orders are too many; lower order= or oversample="
                ),
            )
        };
        let grid: f64 = order
            .iter()
            .zip(&over)
            .map(|(&o, &s)| f64::from((s * (2 * o + 1)).next_power_of_two()))
            .product();
        if grid > MAX_SAMPLES as f64 || FreqSet::too_large(&order, &over).is_some() {
            return Err(size(grid));
        }
        // tones with a common period can need more: 10 MHz with 11 MHz are harmonics of 1 MHz
        let common = |samples: f64| {
            bad(
                "fs:hb:size",
                format!(
                    ".hb: the tones have a common period; its {samples:.0} or more time samples for \
                     these orders are too many; lower order= or oversample=, or leave a tone out"
                ),
            )
        };
        let set =
            FreqSet::new(tones, &order, maxorder.unwrap_or(top), &over).map_err(|e| match e {
                NoSet::TooLarge(samples) => common(samples),
                NoSet::Unclear(d) => bad("fs:hb:tones", not_told(tones, &d)),
            })?;
        if set.samples() > MAX_SAMPLES {
            return Err(common(set.samples() as f64));
        }
        Ok(HbSpec {
            set,
            stable: true,
            osc: None,
        })
    }
}

/// Tones that are related or not: nobody can tell.
fn not_told(tones: &[f64], d: &[i64]) -> String {
    let mut sum = String::new();
    // (`d` and `-d` say the same: the first one is positive)
    let first = d.iter().find(|d| **d != 0).map_or(1, |d| d.signum());
    for (d, f) in (d.iter().map(|d| d * first).zip(tones)).filter(|(d, _)| *d != 0) {
        let sign = match (sum.is_empty(), d < 0) {
            (true, _) => "",
            (false, true) => " - ",
            (false, false) => " + ",
        };
        sum += &format!("{sign}{} * {f}", d.abs());
    }
    format!(
        ".hb: the frequencies differ from a common multiple by no more than some rounding steps: \
         {sum} Hz is 0 Hz or not. Write them as exact multiples (the same parameter times whole \
         numbers) or further apart"
    )
}

/// How `.hb` takes an instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// On the time grid (nonlinear) or constant cells (linear).
    Grid,
    /// `Group::ac_freq` per frequency.
    Freq,
    /// The cells of `.ac`, `G + jwC`, are the whole element.
    Linear,
}

/// Every instance has a part in `.hb` or the deck is refused, naming the element: a list of
/// what is known to have no memory beyond its charges and fluxes, never a list of exceptions.
fn part_of(c: &Circuit, inst: u32, r: &GroupRecipe) -> Result<Part, String> {
    use InstKind::*;
    let i = &c.instances[inst as usize];
    match i.kind {
        Resistor | Capacitor | ChargeCap | Inductor | FluxInductor | Mutual | Vsource | Isource
        | Vcvs | Vccs | Cccs | Ccvs | BehavioralV | BehavioralI | BehavioralR | Diode | Vdmos
        | Mos1 | Mos2 | Mos3 | Bsim3 | Bsim4 | Bjt | Jfet
            if r.ac == AcSupport::Static || !r.runtime =>
        {
            params_ok(c, i)?;
            Ok(Part::Grid)
        }
        // a capacitor with Rser as one branch: its transient row is divided by `ag0 C`
        CapRser if r.ac == AcSupport::Static => Ok(Part::Linear),
        TLine | LossyLine | Ltra | SParam if r.ac == AcSupport::Frequency => Ok(Part::Freq),
        Bjt => Err("its excess phase (PTF) is a delay".into()),
        BehavioralV | BehavioralI | BehavioralR | ChargeCap | FluxInductor => Err(MEMORY.into()),
        IdealDiode if r.ac == AcSupport::Static => Ok(Part::Grid),
        LtSwitch | LtCSwitch | PSwitch | PCSwitch if hysteresis(c, i) => {
            Err("a switch with hysteresis keeps its state".into())
        }
        LtSwitch | LtCSwitch | PSwitch | PCSwitch if r.ac == AcSupport::Static => Ok(Part::Grid),
        LtSwitch => Err("a switch with Lser and Ilimit or Vser, or beside one".into()),
        LtADevice if kind_of(i).eq_ignore_ascii_case("ota") && r.ac == AcSupport::Static => {
            params_ok(c, i)?;
            Ok(Part::Grid)
        }
        LtADevice => {
            let kind = kind_of(i).to_uppercase();
            Err(format!(
                "{kind} is a device with internal states and delays"
            ))
        }
        Igbt => Err(
            "the charge in an IGBT's base also depends on how fast its voltage \
                     changes, which .hb does not compute"
                .into(),
        ),
        LtMachine | SxLogic | SxDigital => Err("a device with internal states and delays".into()),
        Laplace => laplace(c, i, r),
        k => Err(format!("{k:?} is not in .hb yet")),
    }
}

/// Does the state of a switch depend on where its control comes from? (fs-dev switch.rs and
/// ctlswitch: `Vh` at level 1 without `Von`/`Voff`, `Ih`; a negative one is a smooth transition,
/// PSpice's switches have none.)
fn hysteresis(c: &Circuit, i: &fs_ir::Instance) -> bool {
    let Some(m) = i.model.and_then(|m| c.models.get(m as usize)) else {
        return true;
    };
    let num = |key: &str| {
        (m.params.iter().rev())
            .find(|p| p.key == key)
            .map(|p| match p.value {
                Value::Num(v) => v,
                _ => f64::NAN,
            })
    };
    // (what is no number counts as hysteresis)
    let holds = |v: Option<f64>| v.is_some_and(|v| v.is_nan() || v > 0.0);
    match i.kind {
        InstKind::LtSwitch => {
            num("level") != Some(2.0)
                && num("von").is_none()
                && num("voff").is_none()
                && holds(num("vh"))
        }
        InstKind::LtCSwitch => holds(num("ih")),
        _ => false,
    }
}

/// Does a switch of LTspice change at one level, without a width?
fn jumps(c: &Circuit, i: &fs_ir::Instance) -> bool {
    let m = i.model.and_then(|m| c.models.get(m as usize));
    m.is_some_and(|m| {
        let of = |key: &str| (m.params.iter().rev()).find(|p| p.key == key);
        !hysteresis(c, i)
            && ["level", "von", "voff"].iter().all(|k| of(k).is_none())
            && !["vh", "ih"]
                .iter()
                .any(|k| of(k).is_some_and(|p| matches!(p.value, Value::Num(v) if v < 0.0)))
    })
}

/// `E`/`G` with `LAPLACE`: a rational H(s) is a state space of constant cells and core
/// capacitances around its input expression; any other is exact per frequency behind a linear
/// input. A pole at 0 Hz has no settled state (as in `.tran`).
fn laplace(c: &Circuit, i: &fs_ir::Instance, r: &GroupRecipe) -> Result<Part, String> {
    let Some(l) = &i.laplace else {
        return Err("it has no transfer function".into());
    };
    let at_dc = match &l.h {
        Some(h) => {
            let (re, im) = fs_dev::laplace::hexpr::eval(h, (0.0, 0.0));
            // (0/0 of a pole that cancels, as a zero-order hold, has a limit)
            (re.is_finite() && im.is_finite())
                || (re.is_nan() && fs_dev::laplace::split::limit_at_dc(h).is_some())
        }
        None => l.den.first().is_some_and(|d| *d != 0.0),
    };
    if !at_dc {
        return Err(
            "its LAPLACE function has a pole at 0 Hz, so its output does not settle".into(),
        );
    }
    match r.ac {
        AcSupport::Static => {
            expr_ok(c, l.input)?;
            Ok(Part::Grid)
        }
        // (one such function makes the whole group frequency-dependent)
        AcSupport::Frequency if fs_dev::laplace::linear_input(&c.exprs, l.input) => Ok(Part::Freq),
        _ => Err(
            "a LAPLACE function that is no fraction of polynomials in s, or stands beside \
                  one, needs a linear input"
                .into(),
        ),
    }
}

/// The type of an A-device.
fn kind_of(i: &fs_ir::Instance) -> &str {
    (i.params.iter())
        .find_map(|p| match &p.value {
            Value::Str(t) if p.key == "type" => Some(&**t),
            _ => None,
        })
        .unwrap_or_default()
}

fn params_ok(c: &Circuit, i: &fs_ir::Instance) -> Result<(), String> {
    for p in &i.params {
        if let Value::Expr(e) = p.value {
            expr_ok(c, e)?;
        }
    }
    Ok(())
}

/// Expressions without memory and without the explicit time.
fn expr_ok(c: &Circuit, e: fs_ir::ExprId) -> Result<(), String> {
    let held = (c.exprs.held_calls(e).into_iter()).find_map(|e| match c.exprs.get(e) {
        ExprNode::Op(Op::Sdt, _) => Some("idt"),
        ExprNode::Op(Op::Delay, _) => Some("delay"),
        _ => None,
    });
    if let Some(f) = held {
        return Err(format!(
            "{f}() in an arm of if() stands still in .tran while the arm is not selected, which .hb \
             cannot follow (outside of if() it works)"
        ));
    }
    let mut todo = vec![e];
    let mut seen = vec![false; e as usize + 1];
    while let Some(e) = todo.pop() {
        if std::mem::replace(&mut seen[e as usize], true) {
            continue;
        }
        match c.exprs.get(e) {
            ExprNode::Leaf(Leaf::Time) => {
                return Err(
                    "its expression uses time other than in sin or cos of a*time + b".into(),
                );
            }
            ExprNode::Leaf(Leaf::DeviceCurrent(_)) => {
                return Err("its expression reads a device current".into());
            }
            ExprNode::Op(Op::Ddt | Op::Sdt | Op::Delay | Op::Hold, _) => {
                return Err(MEMORY.into());
            }
            ExprNode::Op(_, a) => todo.extend(a),
            _ => {}
        }
    }
    Ok(())
}

/// A nonlinear matrix entry: positions in R and N.
struct Entry {
    r: usize,
    n: usize,
    slot: usize,
}

#[derive(Default)]
struct PortCells {
    mat: Vec<(usize, usize, f64)>,
    rhs: Vec<(usize, f64)>,
}

/// The nonlinear devices at one iterate, per entry and per row over the grid.
struct Grid {
    /// `[entry][sample]`
    g: Vec<Vec<f64>>,
    c: Vec<Vec<f64>>,
    /// `[row][sample]`
    i: Vec<Vec<f64>>,
    q: Vec<Vec<f64>>,
    /// Device probes, then ports, over the grid, on request: `[probe][sample]`, current and
    /// charge.
    pi: Vec<Vec<f64>>,
    pq: Vec<Vec<f64>>,
    limited: u32,
}

/// What rounding took from the sums `Hb::g`, `Hb::c` per slot; `rough`: a value in the sum of `c` is
/// rounded itself.
struct Low {
    g: Vec<f64>,
    c: Vec<f64>,
    rough: Vec<bool>,
}

/// `to += v`, and what rounding takes goes to `low`.
fn add_to(to: &mut f64, low: &mut f64, v: f64) {
    let (sum, err) = floquet::two_sum(*to, v);
    (*to, *low) = (sum, *low + err);
}

struct Hb<'a, E: Engine> {
    p: &'a Plan,
    e: &'a mut E,
    /// The present frequency set and what belongs to it.
    sp: Space,
    elim: Option<Elim>,
    keep: Option<Coarse>,
    /// The set and solution of the check with more harmonics (`Hb::check`), for `.ac ... hb`.
    wide: Option<Wide>,
    /// The factorisation over all lines of the check's set, if it needed one.
    check_lu: Option<Coarse>,
    /// The fastest edge in the last period of a transient that the set cannot follow: where, its time,
    /// the shortest one the set can (`cycle.rs`).
    sharp: Option<(String, f64, f64)>,
    /// Newton's steps are searched ([`Hb::search`]): the second attempt.
    searched: bool,
    /// Samples loaded so far, and where the second attempt ends.
    work: (u64, u64),
    grid_groups: Vec<bool>,
    /// Columns N and rows R (unknown ids).
    nl: Vec<usize>,
    rows: Vec<usize>,
    entries: Vec<Entry>,
    /// ITER matrix cells of the grid groups: (cell, entry, column) and RHS cells (cell, row).
    mat: Vec<(usize, usize, usize)>,
    rhs: Vec<(usize, usize)>,
    /// Linear part per slot (`Space::y` has the frequency-dependent part, 0 Hz: the `.op` cells).
    g: Vec<f64>,
    c: Vec<f64>,
    g_dc: Vec<f64>,
    low: Low,
    /// `g`, `c` of the devices half way between the samples of the result.
    half: Option<floquet::Own>,
    /// The constant part of the right-hand side, by unknown id.
    b_dc: Vec<f64>,
    x_op: Vec<f64>,
    /// Where the devices jump along the solution (`jumps.rs`); `Err`: an element that could not
    /// be followed.
    jumps: Result<Vec<jumps::Jump>, u32>,
    /// What the samples do not contain of the devices along the solution (`events.rs`), the jumps
    /// included.
    between: events::Between,
    /// The search was given up for its cost, not for what it found.
    tired: bool,
    /// Transistors and diodes with an edge between two samples.
    steep: Vec<jumps::Steep>,
    /// An answer reached the control of an event with [`events::Term::clash`].
    clashed: Option<u32>,
    /// An element of [`events::Between::refused`] that a small signal reaches.
    denied: Option<(u32, String)>,
    /// The last step of a Newton run that ended on rounding, if it is worth a word.
    rough: Option<String>,
    /// What the last step of a Newton run still moved a line by, if it is too much, and where.
    loose: Option<(f64, String)>,
    /// The equations hold, but no step ends (`cycle.rs`): to what part of its largest line, where.
    near: Option<(f64, String)>,
    /// How the loads go for the check of the result (`check.rs`).
    how: How,
    /// Per entry: the steepest slope the devices had in any load (cycle.rs).
    slopes: Vec<f64>,
    /// The conductances that only help the operating point: `(row, column, siemens)` by unknown.
    helpers: Vec<(usize, usize, f64)>,
    /// Lines every smaller set must keep: the fundamentals of the sources.
    first: Vec<Vec<i32>>,
    /// The sources without a tone in this run and the value they count with.
    still: Vec<(u32, f64)>,
    /// An oscillator's probe (`osc.rs`).
    probe: Option<osc::Probe>,
    /// Port voltages whose change the check reports ([`Hb::check`], `ports.rs`).
    watch: Vec<ports::Watch>,
    /// Constant and per-step cells of the time-domain groups: conductance and capacitance.
    lin: [Vec<(f64, f64)>; 2],
    /// Per contribution: does it belong to a frequency-dependent group?
    net: Vec<bool>,
    /// Per port current ([`crate::plan::PortCol`]): its ITER cells `(cell, column, sign)` and
    /// right-hand sides, taken over the grid after the devices' probes.
    ports: Vec<PortCells>,
    /// Contributions of the frequency-dependent groups, and the operating point's cells.
    freq: Vec<usize>,
    op_cells: [Vec<f64>; 3],
}

/// Loads as Newton needs them, or as the check of its result does.
#[derive(Clone, Debug, Default)]
struct How {
    /// Every sample again until no device limits its voltage.
    settle: bool,
    /// The last digits of the waveforms are others.
    shake: bool,
    /// The nonlinear nodes are held where they were (cycle.rs).
    hold: Option<cycle::Hold>,
}

/// Loads of one sample until no device limits its voltage.
const SETTLE: usize = 100;
/// Lines below this part of the largest one of their kind are 0: what a linear solve leaves at a
/// node that nothing drives (3e-50 V), where an expression asks for 0.
const NOTHING: f64 = 1e-20;

/// Nonlinear unknowns per line: `v[n][line]`.
type Spec = Vec<Vec<C64>>;

fn step_cx(p: &Plan, ag0: f64, t: f64) -> StepCx {
    let mut ag = [0.0; 7];
    ag[0] = ag0;
    StepCx {
        t,
        h: 1.0,
        ag,
        delta_old: [1.0; 7],
        ..dc_step(p)
    }
}

const FLOAT: Mode = Mode {
    phase: Phase::Tran,
    init: Init::Float,
};

impl<'a, E: Engine> Hb<'a, E> {
    fn w(&self, line: usize) -> f64 {
        self.sp.w[line]
    }

    /// Two-sided coefficients over the whole grid.
    fn freq_of(&mut self, x: &[f64]) -> Vec<C64> {
        let mut z: Vec<C64> = x.iter().map(|&v| C64::new(v, 0.0)).collect();
        self.sp.ft.forward(&mut z);
        z
    }

    /// The peak phasor of line `l` in two-sided coefficients.
    fn line(&self, z: &[C64], l: usize) -> C64 {
        if l == 0 {
            return C64::new(z[0].re, 0.0);
        }
        let k = &self.sp.set.lines[l].k;
        let zero = vec![0; k.len()];
        let a = z[self.sp.set.pos(k, &zero, 1)];
        self.sp.back(C64::new(2.0 * a.re, 2.0 * a.im), l)
    }

    /// Load the nonlinear groups at every sample of `v`; `shift`: at the points half a sample
    /// later on every axis, the sample states untouched.
    fn load(&mut self, v: &Spec, probes: bool, shift: bool) -> Result<Grid, IterOut> {
        self.load_all(v, &[], probes, shift)
    }

    /// The unknowns that the devices' currents ([`Grid::pi`]) need beside N: behind a series
    /// resistance the outer node is not a nonlinear unknown.
    fn outer(&self) -> Vec<usize> {
        let p = self.p;
        let mut read = vec![false; p.n_unk];
        let mut of = vec![false; p.circuit.instances.len()];
        for &(inst, ..) in &p.probes.list {
            of[inst as usize] = true;
            for &t in &p.circuit.instances[inst as usize].terminals {
                read[t as usize] = true;
            }
        }
        // the engine's own entries (gmin) count on after the last instance
        let probed = |i: u32| of.get(i as usize) == Some(&true);
        for k in p.contribs.iter().filter(|k| probed(k.inst)) {
            if let Target::Mat(r, n) = k.target {
                (read[r as usize], read[n as usize]) = (true, true);
            }
        }
        for (_, col, _) in self.ports.iter().flat_map(|c| &c.mat) {
            read[*col] = true;
        }
        self.nl.iter().for_each(|&u| read[u] = false);
        (1..p.n_unk).filter(|&u| read[u]).collect()
    }

    /// The lines of [`Hb::outer`] in a solution `[line][unknown]`.
    fn outer_lines(&self, full: &[Vec<C64>]) -> Vec<(usize, Vec<C64>)> {
        (self.outer().into_iter())
            .map(|u| (u, full.iter().map(|x| x[u]).collect()))
            .collect()
    }

    /// Every unknown `[line][unknown]` (0: ground) from the devices `o` along `v`, and the mean
    /// stamps.
    #[allow(clippy::type_complexity)]
    fn unknowns(
        &mut self,
        v: &Spec,
        o: &Grid,
    ) -> Result<(Vec<Vec<C64>>, Vec<(f64, f64)>), SimError> {
        let mean = Self::means(o);
        let fi: Vec<Vec<C64>> = o.i.iter().map(|x| self.freq_of(x)).collect();
        let fq: Vec<Vec<C64>> = o.q.iter().map(|x| self.freq_of(x)).collect();
        let mut full = Vec::with_capacity(self.sp.lines());
        for l in 0..self.sp.lines() {
            let a = self.matrix(l, &mean);
            let b = self.line_rhs(l, 1.0, v, &mean, (&fi, &fq));
            let mut x = self.solve(self.sp.set.lines[l].f, &a, &[b])?.remove(0);
            x.insert(0, C64::ZERO);
            full.push(x);
        }
        Ok((full, mean))
    }

    /// [`Hb::load`] with the lines of further unknowns.
    fn load_all(
        &mut self,
        v: &Spec,
        more: &[(usize, Vec<C64>)],
        probes: bool,
        shift: bool,
    ) -> Result<Grid, IterOut> {
        let ns = self.sp.set.samples();
        self.work.0 += ns as u64;
        let unks: Vec<usize> = (self.nl.iter().copied())
            .chain(more.iter().map(|m| m.0))
            .collect();
        let mut wave: Vec<Vec<f64>> = (v.iter().chain(more.iter().map(|m| &m.1)))
            .map(|s| self.sp.time_of(s, shift))
            .collect();
        let big = self.largest(v);
        let least = self.least();
        for ((s, w), &u) in (v.iter().chain(more.iter().map(|m| &m.1)))
            .zip(&mut wave)
            .zip(&unks)
        {
            let all: f64 = s.iter().map(|z| solve::size(*z)).sum();
            let of = big[usize::from(!self.is_node(u))];
            // (beside the 1e24 V of a logarithm of a negative number 4 V are not nothing)
            if all <= NOTHING * of && all <= least[usize::from(!self.is_node(u))] {
                w.fill(0.0);
            } else if self.how.shake {
                // (a value that is itself rounding can have either sign)
                let by = if all <= solve::KNOWN * of {
                    2.0 * all
                } else {
                    2.0 * f64::EPSILON * all
                };
                let mut bits = 0x9e37_79b9_7f4a_7c15u64 ^ u as u64;
                for w in w.iter_mut() {
                    bits = bits.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0xb);
                    *w += if bits >> 63 == 0 { by } else { -by };
                }
            }
        }
        let z = |n: usize| vec![vec![0.0; ns]; n];
        let nd = self.p.probes.list.len();
        let np = if probes { nd + self.ports.len() } else { 0 };
        let mut o = Grid {
            g: z(self.entries.len()),
            c: z(self.entries.len()),
            i: z(self.rows.len()),
            q: z(self.rows.len()),
            pi: z(np),
            pq: z(np),
            limited: 0,
        };
        // The values of some samples side by side: a sample writes to one place, and every waveform
        // gets a run of samples at once.
        let (ne, nr) = (self.entries.len(), self.rows.len());
        let width = (2 * (ne + nr + np)).max(1);
        let mut few = vec![0.0; TOGETHER * width];
        // what is not in `unks` nothing may read (reads.rs)
        let mut x = self.nowhere();
        for j in 0..ns {
            let row = &mut few[j % TOGETHER * width..][..width];
            let (stamps, currents) = row.split_at_mut(2 * (ne + nr));
            if let Some(stop) = self.e.interrupt() {
                stop();
            }
            for (w, &u) in wave.iter().zip(&unks) {
                x[u] = w[j];
            }
            self.e.set_x(&x);
            // the charge load first; both start from the sample's own states, and the states
            // of the current load are the ones kept
            let mut again = 0;
            loop {
                let mut limited = 0;
                stamps.fill(0.0);
                let (now, later) = stamps.split_at_mut(ne + nr);
                for (ag0, inv) in [(AG_Q, 1.0 / AG_Q), (0.0, 1.0)] {
                    self.e.hb_put_state(&self.sp.states[j]);
                    let sc = step_cx(self.p, ag0, 0.0);
                    let ic = IterCx {
                        step: &sc,
                        mode: FLOAT,
                        iter: 2,
                        lin_check: false,
                    };
                    let lim = self.e.hb_sample(&self.grid_groups, &ic, probes)?;
                    let cells = &self.e.hb_cells()[2];
                    let charge = ag0 != 0.0;
                    let (a, r) = (if charge { &mut *later } else { &mut *now }).split_at_mut(ne);
                    for &(cell, ent, col) in &self.mat {
                        let v = cells[cell] * inv;
                        a[ent] += v;
                        r[self.entries[ent].r] += v * x[col];
                    }
                    for &(cell, row) in &self.rhs {
                        r[row] -= cells[cell] * inv;
                    }
                    if !a.iter().chain(r.iter()).all(|v| v.is_finite()) {
                        return Err(IterOut::NonFinite);
                    }
                    if probes {
                        let (i, q) = currents.split_at_mut(np);
                        let t = if charge { q } else { i };
                        for (t, v) in t.iter_mut().take(nd).zip(self.e.hb_probes()) {
                            *t = v * inv;
                        }
                        let cells = &self.e.hb_cells()[2];
                        for (t, c) in t.iter_mut().skip(nd).zip(&self.ports) {
                            let a = c.mat.iter().map(|&(k, u, sg)| sg * cells[k] * x[u]);
                            let b = c.rhs.iter().map(|&(k, sg)| sg * cells[k]);
                            *t = a.chain(b).fold(0.0, |s, v| s + v * inv);
                        }
                    }
                    if !charge {
                        limited = lim;
                    }
                    if !charge && !shift {
                        self.sp.states[j].copy_from_slice(self.e.state(0));
                    }
                }
                if !(self.how.settle && limited > 0 && again < SETTLE) {
                    o.limited += limited;
                    break;
                }
                again += 1;
                self.work.0 += 1;
            }
            // take the current's share out of the charge load
            for (v, n) in [(stamps, ne + nr), (currents, np)] {
                let (now, later) = v.split_at_mut(n);
                for (q, i) in later.iter_mut().zip(now) {
                    *q -= *i / AG_Q;
                }
            }
            if (j + 1) % TOGETHER == 0 || j + 1 == ns {
                let from = j - j % TOGETHER;
                let waves = [&mut o.g, &mut o.i, &mut o.c, &mut o.q, &mut o.pi, &mut o.pq];
                for (k, w) in waves.into_iter().flatten().enumerate() {
                    for (w, row) in w[from..=j].iter_mut().zip(few.chunks_exact(width)) {
                        *w = row[k];
                    }
                }
            }
        }
        self.slopes.resize(self.entries.len(), 0.0);
        for (s, g) in self.slopes.iter_mut().zip(&o.g) {
            *s = g.iter().fold(*s, |m, g| fs_spec::fmax(m, g.abs()));
        }
        if let Some(h) = &self.how.hold {
            h.put(&mut o, &self.entries, &wave);
        }
        Ok(o)
    }

    /// The stamps of the frequency-dependent groups at `w` (0: the operating point's).
    fn network(&mut self, w: f64) -> Vec<(usize, C64)> {
        if self.freq.is_empty() {
            return Vec::new();
        }
        if w > 0.0 {
            self.e.ac_freq(w);
        }
        let a = self.e.ac_bufs();
        (self.freq.iter().map(|&k| &self.p.contribs[k]))
            .filter(|k| matches!(k.target, Target::Mat(..)))
            .map(|k| {
                let (cls, cell) = (class_rank(k.class), k.cell as usize);
                let y = if w == 0.0 {
                    C64::new(self.op_cells[cls][cell], 0.0)
                } else {
                    C64::new(
                        a.g[cls][cell] + a.fre[cls][cell],
                        w * a.c[cls][cell] + a.fim[cls][cell],
                    )
                };
                (k.index as usize, y)
            })
            .collect()
    }

    /// `A` of line `l` with the mean stamps.
    fn matrix(&self, l: usize, mean: &[(f64, f64)]) -> Vec<C64> {
        self.matrix_at(self.w(l), l == 0, &self.sp.y[l], mean)
    }

    /// `A` at any frequency; `dc`: the line 0 itself.
    fn matrix_at(&self, w: f64, dc: bool, y: &[(usize, C64)], mean: &[(f64, f64)]) -> Vec<C64> {
        let mut a: Vec<C64> = (0..self.g.len())
            .map(|s| {
                C64::new(
                    self.g[s] + if dc { self.g_dc[s] } else { 0.0 },
                    w * self.c[s],
                )
            })
            .collect();
        for &(s, v) in y {
            a[s] = C64::new(a[s].re + v.re, a[s].im + v.im);
        }
        for (e, &(g, c)) in self.entries.iter().zip(mean) {
            a[e.slot] = C64::new(a[e.slot].re + g, a[e.slot].im + w * c);
        }
        a
    }

    /// The excitation of line `l`, tones scaled by `level`.
    fn excitation(&self, l: usize, level: f64) -> Vec<C64> {
        let mut b = vec![C64::ZERO; self.p.n];
        if l == 0 {
            for (r, o) in b.iter_mut().enumerate() {
                o.re = self.b_dc[r + 1];
            }
        }
        for &(row, v) in &self.sp.b[l] {
            let o = &mut b[row - 1];
            *o = C64::new(o.re + level * v.re, o.im + level * v.im);
        }
        b
    }

    fn solve(&mut self, f: f64, a: &[C64], rhs: &[Vec<C64>]) -> Result<Vec<Vec<C64>>, SimError> {
        let fwd: Vec<&[C64]> = rhs.iter().map(Vec::as_slice).collect();
        let mut xs = vec![vec![C64::ZERO; self.p.n]; rhs.len()];
        let r = {
            let mut o: Vec<&mut [C64]> = xs.iter_mut().map(Vec::as_mut_slice).collect();
            let rhs = fs_lu::MultiRhs {
                fwd: &fwd,
                adj: &[],
            };
            self.e
                .ac_multi_lanes(AcSys::Circuit, &[a], &rhs, &mut o, &mut [])
        };
        r.map_err(|(_, e)| match e {
            IterOut::Mismatch | IterOut::TooLarge(_) => engine_err(e, ".hb"),
            _ => fail(format!("singular matrix of the linear part at {f:e} Hz")),
        })?;
        if !(xs.iter().flatten()).all(|v| v.re.is_finite() && v.im.is_finite()) {
            return Err(fail(format!("non-finite solution at {f:e} Hz (G1)")));
        }
        Ok(xs)
    }

    /// `B - E_R (I + jw Q - (Gm + jw Cm) V)` of line `l`.
    fn line_rhs(
        &self,
        l: usize,
        level: f64,
        v: &Spec,
        mean: &[(f64, f64)],
        (fi, fq): (&[Vec<C64>], &[Vec<C64>]),
    ) -> Vec<C64> {
        let w = self.w(l);
        let mut b = self.excitation(l, level);
        for (r, &u) in self.rows.iter().enumerate() {
            let (i, q) = (self.line(&fi[r], l), self.line(&fq[r], l));
            let o = &mut b[u - 1];
            *o = C64::new(o.re - (i.re - w * q.im), o.im - (i.im + w * q.re));
        }
        for (e, &(g, c)) in self.entries.iter().zip(mean) {
            let t = mul(C64::new(g, w * c), v[e.n][l]);
            let o = &mut b[self.rows[e.r] - 1];
            *o = C64::new(o.re + t.re, o.im + t.im);
        }
        b
    }
}

/// A file name for the deck of a unit test (wasm has neither a temporary folder nor process ids).
#[cfg(test)]
fn deck_file() -> std::path::PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (dir, id) = if cfg!(target_family = "wasm") {
        ("/tmp".into(), 0)
    } else {
        (std::env::temp_dir(), std::process::id())
    };
    dir.join(format!("fs_hbu_{id}_{n}.net"))
}

fn fail(why: String) -> SimError {
    SimError::OpFailed {
        reason: format!(".hb: {why}; {HINT}"),
    }
}

/// An element or option `.hb` cannot take: declined (exit code 3), like every other unsupported
/// construct.
fn refuse(p: &Plan, inst: u32, why: &str) -> SimError {
    let name = &p.circuit.instances[inst as usize].name;
    declined(format!("cannot take {name}: {why}"))
}

/// [`refuse`] with every reason once: its first element and how many more it holds for.
fn refuse_all(p: &Plan, mut refused: Vec<(u32, String)>) -> SimError {
    refused.sort_by_key(|r| r.0);
    let mut reasons: Vec<(u32, String, usize)> = Vec::new();
    for (inst, why) in refused {
        match reasons.iter_mut().find(|r| r.1 == why) {
            Some(r) => r.2 += 1,
            None => reasons.push((inst, why, 0)),
        }
    }
    let one = |(inst, why, more): &(u32, String, usize)| {
        let name = &p.circuit.instances[*inst as usize].name;
        match more {
            0 => format!("{name}: {why}"),
            n => format!("{name} and {n} more: {why}"),
        }
    };
    let all: Vec<String> = reasons.iter().map(one).collect();
    declined(format!("cannot take {}", all.join("; ")))
}

fn declined(why: String) -> SimError {
    SimError::RunDeclined {
        key: "fs:hb:unsupported",
        reason: format!(".hb: {why}; {HINT}"),
    }
}

/// A singular operating point at the integral of an `idt` (elab/hbmem.rs: the current of an
/// inductor at the integrated voltage): nothing determines its mean.
fn loose_integral(c: &Circuit, e: SimError) -> SimError {
    let SimError::OpFailed { reason } = &e else {
        return e;
    };
    let loose = (c.instances.iter()).find_map(|i| {
        let (owner, _) = i.name.split_once("#idt").filter(|_| i.flags.synthetic)?;
        (reason.contains(&format!("Singular (column i({}))", i.name))).then_some(owner)
    });
    match loose {
        Some(owner) => declined(format!(
            "cannot take {owner}: its integral has no settled value, because nothing it acts on \
             leads back to it (idt)"
        )),
        None => e,
    }
}

/// An output column.
enum Col {
    /// From the solution and the linear stamps, as in `.ac`.
    Ac(AcCol),
    /// A device probe on the time grid plus core capacitors.
    Grid(usize, Vec<(usize, f64)>),
    /// An independent current source.
    Drive(usize, f64),
    /// A subcircuit port ([`crate::plan::PortCol`]).
    Port(usize),
    Mix(Vec<(Col, f64)>),
    Nan,
}

impl<E: Engine> Hb<'_, E> {
    fn column(&self, s: &SaveCol, drives: &[Drive]) -> Col {
        let p = self.p;
        let group = |inst: u32| (0..p.groups.len()).find(|&g| p.groups[g].insts.contains(&inst));
        match *s {
            SaveCol::Probe(k) | SaveCol::StateProbe(_, k) => {
                let inst = p.probes.list[k as usize].0;
                let i = &p.circuit.instances[inst as usize];
                if i.kind == InstKind::Isource {
                    return match drives.iter().position(|d| d.inst == inst) {
                        Some(d) => Col::Drive(d, i.m),
                        None => Col::Nan,
                    };
                }
                let nonlin = p
                    .contribs
                    .iter()
                    .any(|c| c.inst == inst && c.class == Class::Iter);
                match group(inst) {
                    // (a constant B source has no nonlinear stamp, and `.ac` no current for it)
                    Some(g)
                        if self.grid_groups[g] && (nonlin || i.kind == InstKind::BehavioralI) =>
                    {
                        if p.groups[g].probes_from_cells {
                            Col::Nan
                        } else {
                            Col::Grid(k as usize, probe_caps(p, k))
                        }
                    }
                    // the 0 Hz cells of a network element are the operating point's
                    Some(g) if !self.grid_groups[g] => match ac_column(p, s) {
                        c @ (AcCol::Signed(..) | AcCol::Unk(_)) => Col::Ac(c),
                        _ => Col::Nan,
                    },
                    _ => Col::Ac(ac_column(p, s)),
                }
            }
            SaveCol::Sum(ref v) => {
                Col::Mix(v.iter().map(|c| (self.column(c, drives), 1.0)).collect())
            }
            SaveCol::Port(j) => {
                let c = &p.port_cols[j as usize];
                if c.nan {
                    return Col::Nan;
                }
                // plus the terminal currents that elements report on their own
                let own = c.cols.iter().map(|(c, sg)| (self.column(c, drives), *sg));
                Col::Mix(
                    std::iter::once((Col::Port(j as usize), 1.0))
                        .chain(own)
                        .collect(),
                )
            }
            SaveCol::Nan => Col::Nan,
            _ => Col::Ac(ac_column(p, s)),
        }
    }
}

/// `.hb`: the operating point, the solution, one output row per distinct frequency.
pub(crate) fn run_hb<E: Engine>(
    p: &Plan,
    e: &mut E,
    sink: &mut dyn RowSink,
    stats: &mut RunStats,
    diag: Diag,
) -> Result<(), SimError> {
    if let Some(net) = p.circuit.hb_net() {
        return ports::run(p, net, e, None, sink, stats, diag).map(|_| ());
    }
    let mut s = solve_hb(p, e, stats, diag)?;
    write(&mut s.hb, &s.drives, &s.grid, &s.point.full, sink, stats);
    Ok(())
}

/// A finished `.hb` solution with everything a further analysis on it needs.
struct Solved<'a, E: Engine> {
    hb: Hb<'a, E>,
    point: HbPoint,
    drives: Vec<Drive>,
    /// The devices' currents, charges and probes at the solution (`g`, `c` are in `point`).
    grid: Grid,
}

/// The operating point, the solution and its checks (notes go into `stats`).
fn solve_hb<'a, E: Engine>(
    p: &'a Plan,
    e: &'a mut E,
    stats: &mut RunStats,
    diag: Diag,
) -> Result<Solved<'a, E>, SimError> {
    solve_from(p, e, None, stats, diag)
}

/// [`solve_hb`], first from a neighbour's solution.
fn solve_from<'a, E: Engine>(
    p: &'a Plan,
    e: &'a mut E,
    start: Option<HbStart>,
    stats: &mut RunStats,
    diag: Diag,
) -> Result<Solved<'a, E>, SimError> {
    solve_only(p, e, start, None, stats, diag)
}

/// [`solve_from`] with at most one port of a `.net ... hb` card driven.
fn solve_only<'a, E: Engine>(
    p: &'a Plan,
    e: &'a mut E,
    start: Option<HbStart>,
    only: Option<(ports::Only<'_>, Vec<ports::Watch>)>,
    stats: &mut RunStats,
    diag: Diag,
) -> Result<Solved<'a, E>, SimError> {
    let (only, watch) = only.unzip();
    let port = only.as_ref().map(ports::Only::name);
    let Some(spec) = &p.ss.hb else {
        return Err(SimError::NoAnalysis("hb"));
    };
    let set = &spec.set;
    let c = &*p.circuit;
    let mut grid_groups = vec![true; p.groups.len()];
    let mut linear = vec![false; p.groups.len()];
    let mut refused = Vec::new();
    for (g, r) in p.groups.iter().enumerate() {
        for &inst in &r.insts {
            match part_of(c, inst, r) {
                Ok(part) => {
                    grid_groups[g] = part == Part::Grid;
                    linear[g] = part == Part::Linear;
                }
                Err(why) => refused.push((inst, why)),
            }
        }
    }
    let mut drives: Vec<Drive> = Vec::new();
    let mut sources_ok = true;
    for (k, i) in c.instances.iter().enumerate() {
        if matches!(i.kind, InstKind::Vsource | InstKind::Isource) {
            match drive(c, set, k as u32) {
                Ok(d) => drives.push(d),
                Err(why) => {
                    sources_ok = false;
                    let why = match spec.osc {
                        Some(_) => {
                            format!("no source may repeat beside an oscillator (osc=); {why}")
                        }
                        None => why,
                    };
                    refused.push((k as u32, why));
                }
            }
        }
    }
    if spec.osc.is_some() {
        refused.extend((drives.iter().filter(|d| !d.first().is_empty())).map(|d| {
            let why = "no source may repeat beside an oscillator (osc=)";
            (d.inst, why.into())
        }));
    } else if sources_ok && drives.iter().all(|d| d.first().is_empty()) {
        // nothing is left that repeats: not what the card asks for
        refused.extend(drives.iter().filter_map(|d| {
            let why = "does not repeat, and no other source has a tone";
            Some((d.inst, format!("{} {why}", d.ended?)))
        }));
    }
    if !refused.is_empty() {
        return Err(refuse_all(p, refused));
    }
    if p.opts.gshunt != 0.0 {
        return Err(declined("the option gshunt is not in .hb".into()));
    }
    if p.nojac_unk.iter().any(|v| *v) {
        return Err(declined("a NoJacob B source is not in .hb".into()));
    }
    let lowest = (set.tones.iter()).fold(f64::INFINITY, |a, &f| fs_spec::fmin(a, f));
    stats.notes.extend(ended_notes(c, &drives, 1.0 / lowest));
    stats.notes.extend(ic_note(c));

    // the operating point and the small-signal load there
    let sc = dc_step(p);
    e.s2(Phase::DcOp).map_err(SimError::Internal)?;
    let mut cyc = Cycle::new(p.n_unk, p.n_decisions);
    cyc.g7_off = diag.g7_off;
    stats.op_path =
        op_checked(e, &sc, Phase::DcOp, stats, &mut cyc).map_err(|x| loose_integral(c, x))?;
    let ic = IterCx {
        step: &sc,
        mode: Mode {
            phase: Phase::DcOp,
            init: Init::Float,
        },
        iter: 1,
        lin_check: false,
    };
    e.ac_load(&ic)
        .map_err(|x| engine_err(x, ".hb small-signal load"))?;
    let nlines = set.lines.len();
    e.ac_sweep(nlines);
    let x_op = e.x().to_vec();
    let op_cells = e.hb_cells().clone();
    let group_of: Vec<Option<usize>> = {
        let mut v = vec![None; c.instances.len()];
        for (g, r) in p.groups.iter().enumerate() {
            for &i in &r.insts {
                v[i as usize] = Some(g);
            }
        }
        v
    };
    let is_core = |k: &crate::plan::Contrib| k.cell as usize >= p.n_dev_cells[class_rank(k.class)];
    let is_linear = |k: &crate::plan::Contrib| {
        !is_core(k) && group_of[k.inst as usize].is_some_and(|g| linear[g])
    };
    let is_freq = |k: &crate::plan::Contrib| {
        !is_core(k) && group_of[k.inst as usize].is_some_and(|g| !grid_groups[g] && !linear[g])
    };

    let n_slots = p.sym.n_slots();
    let mut hb = Hb {
        p,
        e,
        sp: Space::new(set.clone()),
        elim: None,
        keep: None,
        wide: None,
        check_lu: None,
        sharp: None,
        searched: false,
        work: (0, u64::MAX),
        grid_groups: grid_groups.clone(),
        nl: Vec::new(),
        rows: Vec::new(),
        entries: Vec::new(),
        mat: Vec::new(),
        rhs: Vec::new(),
        g: vec![0.0; n_slots],
        c: vec![0.0; n_slots],
        g_dc: vec![0.0; n_slots],
        low: Low {
            g: vec![0.0; n_slots],
            c: vec![0.0; n_slots],
            rough: vec![false; n_slots],
        },
        half: None,
        b_dc: vec![0.0; p.n_unk],
        x_op,
        jumps: Ok(Vec::new()),
        between: events::Between::default(),
        tired: false,
        steep: Vec::new(),
        clashed: None,
        denied: None,
        rough: None,
        loose: None,
        near: None,
        how: How::default(),
        slopes: Vec::new(),
        helpers: Vec::new(),
        first: drives.iter().flat_map(Drive::first).collect(),
        still: Vec::new(),
        probe: None,
        watch: watch.unwrap_or_default(),
        lin: [Vec::new(), Vec::new()],
        net: p.contribs.iter().map(&is_freq).collect(),
        ports: Vec::new(),
        freq: Vec::new(),
        op_cells,
    };

    // frequency-dependent elements: the .op cells at 0 Hz, the .ac cells elsewhere
    hb.freq = (0..p.contribs.len())
        .filter(|&k| is_freq(&p.contribs[k]))
        .collect();
    for l in 0..nlines {
        hb.sp.y[l] = hb.network(hb.w(l));
    }
    for k in hb.freq.iter().map(|&k| &p.contribs[k]) {
        if let Target::Rhs(r) = k.target {
            // offsets of the .op stamps belong to DC itself, not to a product on 0 Hz
            hb.b_dc[r as usize] += hb.op_cells[class_rank(k.class)][k.cell as usize];
        }
    }

    // the time-domain groups in their transient phase: constant and per-step cells once
    hb.e.hb_begin(&grid_groups).map_err(SimError::Internal)?;
    hb.e.hb_put_state(&vec![0.0; p.n_states]);
    let mut step_cells = Vec::new();
    for ag0 in [0.0, AG_Q] {
        let sc = step_cx(p, ag0, 0.0);
        let ic = IterCx {
            step: &sc,
            mode: FLOAT,
            iter: 2,
            lin_check: false,
        };
        let x = hb.x_op.clone();
        hb.e.set_x(&x);
        hb.e.hb_sample(&grid_groups, &ic, false)
            .map_err(|x| engine_err(x, ".hb"))?;
        step_cells.push(hb.e.hb_cells()[1].clone());
    }
    let consts = hb.e.hb_cells()[0].clone();
    hb.lin = [
        consts.iter().map(|&g| (g, 0.0)).collect(),
        (step_cells[0].iter().zip(&step_cells[1]))
            .map(|(&a, &b)| (a, (b - a) / AG_Q))
            .collect(),
    ];
    hb.ports = (p.port_cols.iter())
        .map(|c| {
            let iter = |k: usize| {
                let k = &p.contribs[k];
                (k.class == Class::Iter && !is_freq(k)).then_some(k.cell as usize)
            };
            PortCells {
                mat: (c.mat.iter())
                    .filter_map(|&(k, col, sg)| Some((iter(k)?, col, sg)))
                    .collect(),
                rhs: (c.rhs.iter())
                    .filter_map(|&(k, sg)| Some((iter(k)?, sg)))
                    .collect(),
            }
        })
        .collect();
    let source = |i: u32| {
        matches!(
            c.instances[i as usize].kind,
            InstKind::Vsource | InstKind::Isource
        )
    };
    // the linear elements: at 0 Hz the capacitances have their conductance of the operating
    // point, but no `ic=`, which only a start has
    for k in p.contribs.iter().filter(|k| is_linear(k)) {
        let (cls, cell, at) = (class_rank(k.class), k.cell as usize, k.index as usize);
        let (g, c) = {
            let a = hb.e.ac_bufs();
            (a.g[cls][cell], a.c[cls][cell])
        };
        if let Target::Mat(row, col) = k.target {
            hb.lin[cls][cell] = (g, c);
            add_to(&mut hb.g[at], &mut hb.low.g[at], g);
            add_to(&mut hb.c[at], &mut hb.low.c[at], c);
            hb.low.rough[at] |= c != 0.0;
            let help = fs_spec::defaults::CAP_OP_G.value * c;
            hb.g_dc[at] += help;
            hb.helpers.push((row as usize, col as usize, help));
        }
    }
    let mut in_n = vec![usize::MAX; p.n_unk];
    let mut in_r = vec![usize::MAX; p.n_unk];
    let mut ent_of = vec![usize::MAX; n_slots];
    for k in (p.contribs.iter()).filter(|k| !is_freq(k) && !is_linear(k)) {
        let (cell, at) = (k.cell as usize, k.index as usize);
        match (k.class, k.target) {
            (Class::Const, Target::Mat(..)) => {
                add_to(&mut hb.g[at], &mut hb.low.g[at], consts[cell]);
            }
            (Class::Const, Target::Rhs(_)) => hb.b_dc[at] += consts[cell],
            (Class::Step, _) if is_core(k) => {}
            (Class::Step, Target::Mat(..)) => {
                let c = (step_cells[1][cell] - step_cells[0][cell]) / AG_Q;
                add_to(&mut hb.g[at], &mut hb.low.g[at], step_cells[0][cell]);
                add_to(&mut hb.c[at], &mut hb.low.c[at], c);
                hb.low.rough[at] |= c != 0.0;
            }
            (Class::Step, Target::Rhs(_)) if source(k.inst) => {}
            (Class::Step, Target::Rhs(_)) => hb.b_dc[at] += step_cells[0][cell],
            (Class::Iter, _) if source(k.inst) => {
                return Err(refuse(
                    p,
                    k.inst,
                    "a source that depends on its own voltage",
                ));
            }
            (Class::Iter, Target::Mat(r, n)) => {
                let (r, n) = (r as usize, n as usize);
                if in_r[r] == usize::MAX {
                    in_r[r] = hb.rows.len();
                    hb.rows.push(r);
                }
                if in_n[n] == usize::MAX {
                    in_n[n] = hb.nl.len();
                    hb.nl.push(n);
                }
                if ent_of[at] == usize::MAX {
                    ent_of[at] = hb.entries.len();
                    hb.entries.push(Entry {
                        r: in_r[r],
                        n: in_n[n],
                        slot: at,
                    });
                }
                hb.mat.push((cell, ent_of[at], n));
            }
            (Class::Iter, Target::Rhs(r)) => {
                let r = r as usize;
                if in_r[r] == usize::MAX {
                    in_r[r] = hb.rows.len();
                    hb.rows.push(r);
                }
                hb.rhs.push((cell, in_r[r]));
            }
        }
    }
    // what a device reads without a matrix cell for it (a hard switch compares its control)
    let laws: std::collections::BTreeSet<u32> = (p.contribs.iter())
        .filter(|k| k.class == Class::Iter && !is_core(k) && !is_freq(k) && !is_linear(k))
        .map(|k| k.inst)
        .collect();
    for u in laws.into_iter().flat_map(|i| reads::declared(c, i)) {
        let u = u as usize;
        if in_n[u] == usize::MAX {
            in_n[u] = hb.nl.len();
            hb.nl.push(u);
        }
    }
    // the core's linear capacitors and inductors
    let slot = |cell: u32| {
        p.contribs
            .iter()
            .filter(move |k| k.class == Class::Step && k.cell == cell)
            .filter_map(|k| match k.target {
                Target::Mat(r, n) => Some((k.index as usize, r as usize, n as usize)),
                Target::Rhs(_) => None,
            })
    };
    for a in &p.cagg {
        for (s, r, n) in slot(a.cell) {
            add_to(&mut hb.c[s], &mut hb.low.c[s], a.sum);
            let help = a.c_value(0.0, true);
            hb.g_dc[s] += help;
            hb.helpers.push((r, n, help));
        }
    }
    for a in &p.lagg {
        for (s, ..) in slot(a.cell) {
            add_to(&mut hb.c[s], &mut hb.low.c[s], -a.sum);
        }
    }
    // the conductance to ground of a node without a way for a direct current
    for k in p.contribs.iter().filter(|k| k.class == Class::Const) {
        if let Target::Mat(r, n) = k.target
            && p.op_shunt_cells.contains(&k.cell)
        {
            (hb.helpers).push((r as usize, n as usize, consts[k.cell as usize]));
        }
    }

    sources(&mut hb, &mut drives, only.as_ref())?;
    hb.still = (drives.iter().filter(|d| d.tones.is_empty()))
        .map(|d| (d.inst, d.dc))
        .collect();
    if let Some(inst) = hb.frozen() {
        return Err(refuse(
            p,
            inst,
            "it reads a voltage or a current that .hb does not follow (a fault of fastspice, \
             please report it)",
        ));
    }

    hb.sp.states = vec![vec![0.0; p.n_states]; set.samples()];
    let v = if let Some(nodes) = spec.osc {
        hb.oscillate(nodes, stats)?
    } else if hb.nl.is_empty() {
        Vec::new()
    } else {
        let file = (c.hb_start.as_ref()).and_then(|f| Some((f, f.pick(&c.step.values, port)?)));
        match file.filter(|(_, from)| from.same || start.is_none()) {
            Some((f, from)) => {
                if from.doubt {
                    stats.notes.push(format!(
                        "WARNING: .hb: start={} has more than one solution within 1e-9 of these .step values \
                         and none for them exactly; the nearest one is taken",
                        f.name
                    ));
                }
                if !from.same {
                    let of = (from.solution.step.iter()).map(|(n, v)| format!(" {n}={v}"));
                    let of = of.chain(from.solution.port.iter().map(|p| format!(" port {p}")));
                    let of: String = of.collect();
                    stats.notes.push(format!(
                        "NOTICE: .hb: no solution in start={} has this run's .step values and port; its first \
                         one{} is taken",
                        f.name,
                        if of.is_empty() { of } else { format!(" ({})", of.trim_start()) }
                    ));
                }
                hb.find_from(from.solution, &f.name, stats)?
            }
            None => hb.find(start, stats)?,
        }
    };

    // (an oscillator's has another tone than the card's)
    let own = hb.sp.set.clone();
    let set = &own;
    // the devices at the solution, then every unknown (the last step can be more than a device allows
    // at once, beside a line of many volts)
    hb.how.settle = true;
    let o = hb.load(&v, true, false);
    hb.how.settle = false;
    let mut o = o.map_err(|x| engine_err(x, ".hb"))?;
    if o.limited > 0 {
        return Err(fail(
            "a device still limits its voltage at the solution".into(),
        ));
    }
    let (full, fg) = hb.unknowns(&v, &o)?;
    for (n, spec) in v.iter().enumerate() {
        let sum = |of: &dyn Fn(usize, &C64) -> C64| -> f64 {
            (spec.iter().enumerate())
                .map(|(l, z)| of(l, z))
                .map(|z| z.re.abs() + z.im.abs())
                .sum()
        };
        let d = sum(&|l, z| full[l][hb.nl[n]].sub(*z));
        if d > hb.tol(n, sum(&|_, z| *z)) {
            return Err(fail(format!(
                "the solution does not satisfy the circuit at {} (off by {d:.3e})",
                p.unknown_names()[hb.nl[n]]
            )));
        }
    }
    // the devices' currents once more where they need more unknowns than the solution's
    let more = hb.outer_lines(&full);
    if !more.is_empty() {
        let all = hb
            .load_all(&v, &more, true, false)
            .map_err(|x| engine_err(x, ".hb"))?;
        (o.pi, o.pq) = (all.pi, all.pq);
    }

    if let Some(last) = hb.rough.take() {
        stats.notes.push(format!(
            "NOTICE: .hb: solved as far as the last digits of the device currents go: {last}, less \
             than its tolerance (reltol, vntol, abstol)"
        ));
    }
    stats.notes.extend(hb.held_by_helpers(&full, &fg)?);
    if spec.osc.is_some() {
        let note = hb.check_oscillator(&v, &o, &full, &drives)?;
        stats.notes.extend(note);
    } else if !hb.nl.is_empty() {
        let notes = hb.check(&v, &o, (&full, &fg), &drives, stats)?;
        stats.notes.extend(notes);
    }
    for d in &drives {
        let rest = d.rest(set);
        if rest > EDGE {
            // a linear circuit has no mixing: its lines are right whatever is left out
            let (kind, why) = if hb.nl.is_empty() {
                ("NOTICE", "the lines shown are right")
            } else {
                let far = "the result cannot be trusted, and how far it is off cannot be told from it; \
                           its edges need more harmonics (order=)";
                let near = "its edges need more harmonics (order=)";
                ("WARNING", if rest > BLIND { far } else { near })
            };
            stats.notes.push(format!(
                "{kind}: .hb: the harmonics of {} leave out {:.1} % (rms) of its waveform: {why}",
                p.circuit.instances[d.inst as usize].name,
                100.0 * rest
            ));
        }
    }
    // (an oscillator's: osc.rs)
    let driven = spec.osc.is_none();
    if (spec.stable && driven) || p.ss.ac.is_some() || p.ss.noise.is_some() {
        hb.look_at_edges(&v, p.ss.ac.is_some() || p.ss.noise.is_some());
    }
    if spec.stable && driven {
        hb.half = (hb.load(&v, false, true).ok()).map(|o| (o.g, o.c));
        stats
            .notes
            .extend(hb.stability_note(&v, (&o.g, &o.c), (&o.i, &o.q)));
    }
    if c.hb_save {
        stats.hb_saved.push(start::saved(p, set, &full, port));
    }
    let point = HbPoint {
        v,
        full,
        mean: fg,
        g: std::mem::take(&mut o.g),
        c: std::mem::take(&mut o.c),
    };
    Ok(Solved {
        hb,
        point,
        drives,
        grid: o,
    })
}

/// So many sources that end are told one by one.
const ENDED_LINES: usize = 5;

/// What `.hb` takes for the sources that do not repeat. A run prints these lines once per deck
/// (its first `.step` point's), so the point the values belong to is named. `period`: that of the
/// lowest tone. A source that is something else before its end for longer than that has two
/// settled states, and a `.tran` that ends earlier shows the other one: a WARNING.
fn ended_notes(c: &Circuit, drives: &[Drive], period: f64) -> Vec<String> {
    let at = match &c.step.values[..] {
        [] => String::new(),
        v => {
            let v: Vec<String> = v.iter().rev().map(|(n, v)| format!("{n}={v}")).collect();
            format!(" (.step {})", v.join(" "))
        }
    };
    let mut out = Vec::new();
    for doubt in [true, false] {
        let mut lines = Vec::new();
        let mut some = Vec::new();
        for d in drives {
            let Some(what) = d.ended else { continue };
            let before = d.before.as_ref().filter(|b| b.1 > period);
            if before.is_some() != doubt {
                continue;
            }
            let i = &c.instances[d.inst as usize];
            let unit = if i.kind == InstKind::Vsource {
                "V"
            } else {
                "A"
            };
            let say = |v: f64| {
                if v == 0.0 || (1e-3..1e6).contains(&v.abs()) {
                    format!("{v}")
                } else {
                    format!("{v:e}")
                }
            };
            // (an EXP comes back to its first value within rounding)
            let v = say(format!("{:.11e}", d.dc).parse().unwrap_or(d.dc));
            let v = format!("{v} {unit}");
            some.push(format!("{} {v}", i.name));
            lines.push(match before {
                None => format!(
                    "NOTICE: .hb: {} is {what}: it counts as its final value {v} (as in .tran \
                     after its end){at}",
                    i.name
                ),
                Some((state, time)) => format!(
                    "WARNING: .hb: {} is {what} that {state} for {} s: it counts as its final \
                     value {v}, the state after that; a .tran that ends before shows another one \
                     (write the value that is meant as DC){at}",
                    i.name,
                    say(format!("{time:.3e}").parse().unwrap_or(*time))
                ),
            });
        }
        if lines.len() <= ENDED_LINES {
            out.extend(lines);
            continue;
        }
        let more = some.len() - ENDED_LINES;
        let (key, rest) = if doubt {
            (
                "WARNING",
                "; they are something else for longer than a period before, so a .tran that ends \
                 before shows another state",
            )
        } else {
            ("NOTICE", "")
        };
        out.push(format!(
            "{key}: .hb: {} sources do not repeat, each counts as its final value (as in .tran \
             after its end): {} and {more} more{rest}{at}",
            some.len(),
            some[..ENDED_LINES].join(", "),
        ));
    }
    out
}

/// Is `ic=` of this element an initial condition?
fn has_ic(i: &fs_ir::Instance) -> bool {
    matches!(
        i.kind,
        InstKind::Capacitor
            | InstKind::ChargeCap
            | InstKind::CapRser
            | InstKind::Inductor
            | InstKind::FluxInductor
    )
}

/// Initial conditions say nothing about the settled state (the planner holds none, `plan.rs`).
fn ic_note(c: &Circuit) -> Option<String> {
    let mut names: Vec<String> = (c.ic.iter())
        .map(|&(u, _)| {
            let u = &c.unknowns[u as usize];
            match u.kind {
                fs_ir::UnknownKind::Branch => format!(".ic {}", u.name),
                _ => format!(".ic V({})", u.name),
            }
        })
        .collect();
    names.extend(
        (c.instances.iter())
            .filter(|i| has_ic(i) && i.params.iter().any(|p| p.key == "ic"))
            .map(|i| match i.name.split_once("#idt") {
                Some((owner, _)) if i.flags.synthetic => {
                    format!("the initial value of idt() in {owner}")
                }
                _ => format!("IC= of {}", i.name),
            }),
    );
    let first = names.first()?;
    let more = match names.len() {
        1 => String::new(),
        n => format!(" and {} more", n - 1),
    };
    Some(format!(
        "NOTICE: .hb: {first}{more} ignored: .hb gives the settled state (.nodeset selects one \
         of several)"
    ))
}

/// The sources' right-hand sides per line. The scale of every source cell is taken from the
/// device's own transient value and checked at more times, so a source whose waveform is
/// not the one assumed here is refused, never approximated.
fn sources<E: Engine>(
    hb: &mut Hb<'_, E>,
    drives: &mut [Drive],
    ports: Option<&ports::Only<'_>>,
) -> Result<(), SimError> {
    let p = hb.p;
    let only: Vec<bool> = (p.groups.iter())
        .map(|r| {
            (r.insts.first()).is_some_and(|&i| {
                matches!(
                    p.circuit.instances[i as usize].kind,
                    InstKind::Vsource | InstKind::Isource
                )
            })
        })
        .collect();
    for d in drives {
        let cells: Vec<(usize, usize)> = (p.contribs.iter())
            .filter(|k| k.inst == d.inst && k.class == Class::Step)
            .filter_map(|k| match k.target {
                Target::Rhs(r) if (k.cell as usize) < p.n_dev_cells[1] => {
                    Some((k.cell as usize, r as usize))
                }
                _ => None,
            })
            .collect();
        let mut seen = Vec::new();
        for (t, want) in d.probes() {
            let sc = step_cx(p, 0.0, t);
            let ic = IterCx {
                step: &sc,
                mode: FLOAT,
                iter: 2,
                lin_check: false,
            };
            hb.e.hb_sample(&only, &ic, false)
                .map_err(|x| engine_err(x, ".hb sources"))?;
            let got = &hb.e.hb_cells()[1];
            seen.push((
                want,
                cells.iter().map(|&(c, _)| got[c]).collect::<Vec<f64>>(),
            ));
        }
        let size = d.size();
        let best = (0..seen.len())
            .max_by(|&a, &b| seen[a].0.abs().total_cmp(&seen[b].0.abs()))
            .unwrap_or(0);
        if let Some(o) = ports {
            o.apply(d);
        }
        for (q, &(cell, row)) in cells.iter().enumerate() {
            let scale = if seen[best].0 == 0.0 {
                0.0
            } else {
                seen[best].1[q] / seen[best].0
            };
            if scale == 0.0 && size > 0.0 {
                return Err(refuse(p, d.inst, "its waveform could not be read"));
            }
            let same = |(w, g): &(f64, Vec<f64>)| {
                (g[q] - scale * w).abs() <= 1e-6 * fs_spec::fmax(scale.abs(), 1.0) * size
            };
            if !seen.iter().all(same) {
                return Err(refuse(p, d.inst, "its waveform is not a settled one"));
            }
            d.rows.push((row, cell, scale));
            // the tones' level also takes the source from its .op value to its mean
            let op = hb.op_cells[1][cell];
            hb.b_dc[row] += op;
            let more = scale * d.dc - op;
            if more != 0.0 {
                hb.sp.b[0].push((row, C64::new(more, 0.0)));
            }
            for &(l, z) in &d.tones {
                hb.sp.b[l].push((row, C64::new(scale * z.re, scale * z.im)));
            }
        }
    }
    Ok(())
}

/// What the sources drive on the lines of the present set: `[source]`, line and peak phasor.
type Tones = Vec<Vec<(usize, C64)>>;

/// Every column on every line of the present set, `[line][column]`, from the devices `o` along
/// the solution `full`.
fn table<E: Engine>(
    hb: &mut Hb<'_, E>,
    (drives, tones): (&[Drive], &Tones),
    o: &Grid,
    full: &[Vec<C64>],
) -> Vec<Vec<C64>> {
    let p = hb.p;
    let cols: Vec<Col> = p.saves.iter().map(|s| hb.column(s, drives)).collect();
    fn uses(c: &Col, out: &mut Vec<usize>) {
        match c {
            Col::Grid(k, _) => out.push(*k),
            Col::Mix(v) => v.iter().for_each(|c| uses(&c.0, out)),
            _ => {}
        }
    }
    let mut used = Vec::new();
    cols.iter().for_each(|c| uses(c, &mut used));
    let nd = p.probes.list.len();
    used.extend(nd..o.pi.len());
    let mut spec: Vec<Option<(Vec<C64>, Vec<C64>)>> = vec![None; o.pi.len()];
    for k in used {
        if spec[k].is_none() {
            spec[k] = Some((hb.freq_of(&o.pi[k]), hb.freq_of(&o.pq[k])));
        }
    }
    let freq_dep = !hb.freq.is_empty();
    let net = freq_dep && !hb.ports.is_empty();
    (0..full.len())
        .map(|l| {
            let w = hb.w(l);
            // only a port current reads the cells of a network element
            if net && l > 0 {
                hb.e.ac_freq(w);
            }
            let a = hb.e.ac_bufs();
            (cols.iter())
                .map(|c| value(hb, a, c, l, w, freq_dep, &full[l], &spec, (drives, tones)))
                .collect()
        })
        .collect()
}

/// The sources' lines on the set of the card.
fn tones_of(drives: &[Drive]) -> Tones {
    drives.iter().map(|d| d.tones.clone()).collect()
}

/// One row per distinct frequency, ascending from 0 Hz; peak phasors, cosine reference.
fn write<E: Engine>(
    hb: &mut Hb<'_, E>,
    drives: &[Drive],
    o: &Grid,
    full: &[Vec<C64>],
    sink: &mut dyn RowSink,
    stats: &mut RunStats,
) {
    let p = hb.p;
    let lost: Vec<&str> = (p.saves.iter().zip(&p.columns))
        .filter(|(s, _)| matches!(hb.column(s, drives), Col::Nan))
        .map(|(_, n)| n.as_str())
        .collect();
    if let Some(first) = lost.first() {
        stats.notes.push(format!(
            "NOTICE: .hb: {} current column(s) are not available yet and written as NaN: {first}{}",
            lost.len(),
            if lost.len() > 1 { ", ..." } else { "" }
        ));
    }
    stats.hb_lines = Some(hb.sp.set.rows_line());
    let rows = table(hb, (drives, &tones_of(drives)), o, full);
    sink.begin("hb", &p.columns);
    sink.meta(&p.meta);
    let mut row = vec![0.0; 2 * p.columns.len()];
    for l in hb.sp.set.sorted() {
        for (k, z) in rows[l].iter().enumerate() {
            // (`+ 0.0`: no minus sign on a zero)
            row[2 * k] = z.re + 0.0;
            row[2 * k + 1] = if l == 0 && !z.im.is_nan() {
                0.0
            } else {
                z.im + 0.0
            };
        }
        sink.row_flags(hb.sp.set.lines[l].f, &row, RowFlags::default());
        stats.rows += 1;
    }
    sink.end();
}

#[allow(clippy::too_many_arguments)]
fn value<E: Engine>(
    hb: &Hb<'_, E>,
    a: &crate::engine::AcBufs,
    c: &Col,
    l: usize,
    w: f64,
    freq_dep: bool,
    x: &[C64],
    spec: &[Option<(Vec<C64>, Vec<C64>)>],
    (drives, tones): (&[Drive], &Tones),
) -> C64 {
    match c {
        Col::Ac(c) => col_value(hb.p, a, x, w, freq_dep, c),
        Col::Grid(k, caps) => {
            let Some((i, q)) = &spec[*k] else {
                return C64::new(fs_spec::NAN, fs_spec::NAN);
            };
            let (i, q) = (hb.line(i, l), hb.line(q, l));
            let z = C64::new(i.re - w * q.im, i.im + w * q.re);
            crate::ac::cap_sum(hb.p, caps, x, w, z)
        }
        Col::Drive(d, m) => {
            let mut z = C64::new(if l == 0 { m * drives[*d].dc } else { 0.0 }, 0.0);
            for &(t, v) in &tones[*d] {
                if t == l {
                    z = C64::new(z.re + m * v.re, z.im + m * v.im);
                }
            }
            z
        }
        Col::Mix(v) => v.iter().fold(C64::ZERO, |s, (c, sg)| {
            let z = value(hb, a, c, l, w, freq_dep, x, spec, (drives, tones));
            C64::new(s.re + sg * z.re, s.im + sg * z.im)
        }),
        Col::Port(j) => {
            let p = hb.p;
            let c = &p.port_cols[*j];
            // `ac_freq` ran at this line's frequency ([`write`]); line 0 itself is the .op's
            let cell = |k: usize| {
                let net = hb.net[k];
                let k = &p.contribs[k];
                let (cls, cell) = (class_rank(k.class), k.cell as usize);
                match cls {
                    _ if net && l == 0 => C64::new(hb.op_cells[cls][cell], 0.0),
                    _ if net => C64::new(
                        a.g[cls][cell] + a.fre[cls][cell],
                        w * a.c[cls][cell] + a.fim[cls][cell],
                    ),
                    2 => C64::ZERO,
                    _ => {
                        let (g, c) = hb.lin[cls][cell];
                        C64::new(g, w * c)
                    }
                }
            };
            let mut z = C64::ZERO;
            for &(k, u, sg) in &c.mat {
                let v = mul(cell(k), x[u]);
                z = C64::new(z.re + sg * v.re, z.im + sg * v.im);
            }
            for &(k, sg) in &c.rhs {
                let k0 = &p.contribs[k];
                if let Some(at) = drives.iter().position(|d| d.inst == k0.inst) {
                    let s = (drives[at].rows.iter())
                        .find(|r| r.1 == k0.cell as usize)
                        .map_or(0.0, |r| r.2);
                    let own = Col::Drive(at, s);
                    let v = value(hb, a, &own, l, w, freq_dep, x, spec, (drives, tones));
                    z = C64::new(z.re + sg * v.re, z.im + sg * v.im);
                } else if l == 0 {
                    z.re += sg * cell(k).re;
                }
            }
            if let Some((i, q)) = &spec[p.probes.list.len() + *j] {
                let (i, q) = (hb.line(i, l), hb.line(q, l));
                z = C64::new(z.re + i.re - w * q.im, z.im + i.im + w * q.re);
            }
            crate::ac::cap_sum(p, &c.caps, x, w, z)
        }
        Col::Nan => C64::new(fs_spec::NAN, fs_spec::NAN),
    }
}
