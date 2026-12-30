//! The group driver shared by the vector-first kinds (BJT, JFET, MOS2/3): instances in fixed
//! pairs, parameters pre-packed per pair (SoA over [`F2`]), exact skipping per pair, gather of
//! node voltages and states, one generic kernel call, scatter of stamps, states and decisions.
//!
//! T0 ([`Tier::Ref`]) evaluates every instance in order with `R = f64` (the scalar spec
//! function); T1 ([`Tier::Fast`]) evaluates pairs with `R = F2`. The kernel is the same generic
//! function, so both produce identical bits. A T1 pair is skipped when both of its instances'
//! inputs (node voltages and the whole state slice) are bitwise equal to their last evaluation
//! under the same step key (api.rs): re-evaluating it would write exactly the values
//! its cells, decisions and states already hold. An odd last instance is evaluated in a pair
//! with itself; the duplicate lane's outputs are discarded.

use fs_ir::{InstId, UnknownId};

use super::{F2, Mask, Real};
use crate::api::{
    AcCx, AcFreq, AcProbe, AcStamp, AcSupport, CellId, Class, DecisionId, Decisions, Diagnostic,
    EvalError, Group, Init, IterCx, IterStatus, Phase, PhaseCx, RunCx, StateId, States, StepCx,
    Tier, class_index,
    noise::{Moving, Psd},
};

/// Group-uniform context of one kernel evaluation.
#[derive(Clone, Copy)]
pub struct KCx<'a> {
    pub step: &'a StepCx,
    pub init: Init,
    pub phase: Phase,
    pub gmin: f64,
    pub reltol: f64,
    pub abstol: f64,
    pub uic: bool,
    /// Small-signal evaluation (SPICE3's `MODEINITSMSIG`): phase DcOp, junction
    /// voltages from the lane's states (no limiting), and the kernel writes its AC conductances
    /// into `KOut::cells`, its capacitances `dQ/dx` into `KOut::ac` and its frequency data into
    /// `KOut::fd`. Only [`LaneGroup`]'s `ac_load` sets it, on a scratch copy of the states.
    pub smsig: bool,
    /// FSSPEC-2 S1 (`IterCx::lin_check`, only for kinds with [`Kernel::LIN_CHECK`]): this
    /// transient FLOAT load is at x1; the kernel sets [`KOut::lin_fail`] for every lane whose
    /// linearization residual against the previous load (state0 on entry) fails its tolerance.
    pub lin_check: bool,
}

/// Most states per instance of a lane kind (the local state 0 buffer of [`KState`]).
pub const MAX_NS: usize = 48;

/// State 0 of one kernel call: lane `i`'s state `k` at `s[i][k]`, read and written in place in
/// the core's state vector (no copy into a local buffer before the call and back
/// after, as had it; the same values are read and written). Each lane holds its
/// own exact-length (`K::NS`) state slice (no `start + k` index add per access;
/// per-lane history slices as well cut instructions too but were 2-3 % slower on M4 wall, a
/// larger struct). Lanes whose state ranges overlap are evaluated on a local copy instead
/// ([`LaneGroup::eval_pair`]). `h(j, k)` reads state j+1 of lane `i` at `hist[j][base[i] + k]`.
/// A single-lane (f64) call uses lane 0 only (lane 1's state slice is empty).
pub struct KState<'a> {
    s: [&'a mut [f64]; 2],
    hist: [&'a [f64]; 3],
    base: [usize; 2],
}

impl<'a> KState<'a> {
    /// One lane: states `s0` (length `K::NS`), history states at `hist[j][st..st + ns]`.
    #[inline(always)]
    fn one(s0: &'a mut [f64], hist: [&'a [f64]; 3], st: usize) -> Self {
        KState {
            s: [s0, &mut []],
            hist,
            base: [st, st],
        }
    }
    /// Two lanes: states `s` (each of length `K::NS`), history states at `hist[j][st[i]..]`.
    #[inline(always)]
    fn two(s: [&'a mut [f64]; 2], hist: [&'a [f64]; 3], st: [usize; 2]) -> Self {
        KState { s, hist, base: st }
    }
}

/// Lane states `s0[a..a + n]` and `s0[b..b + n]` of two disjoint ranges as two `&mut` slices.
#[inline(always)]
fn lanes_mut(s0: &mut [f64], a: usize, b: usize, n: usize) -> [&mut [f64]; 2] {
    if a < b {
        let (lo, hi) = s0.split_at_mut(b);
        [&mut lo[a..a + n], &mut hi[..n]]
    } else {
        let (lo, hi) = s0.split_at_mut(a);
        let (x, y) = (&mut hi[..n], &mut lo[b..b + n]);
        [x, y]
    }
}

impl KState<'_> {
    #[inline(always)]
    pub fn s0<R: Real>(&self, k: usize) -> R {
        R::from_fn(|i| self.s[i][k])
    }
    #[inline(always)]
    pub fn h<R: Real>(&self, j: usize, k: usize) -> R {
        R::from_fn(|i| self.hist[j][self.base[i] + k])
    }
    /// The previous load's state `k`: the accepted point's (state 1) or the iteration's (state 0).
    #[inline(always)]
    pub fn prev<R: Real>(&self, from_hist: bool, k: usize) -> R {
        if from_hist { self.h(0, k) } else { self.s0(k) }
    }
    #[inline(always)]
    pub fn set<R: Real>(&mut self, k: usize, v: R) {
        for i in 0..R::W {
            self.s[i][k] = v.get(i);
        }
    }
}

/// `v - v`: +0 in every finite lane, NaN in a non-finite one (a sum of these is NaN exactly in
/// the lanes with a non-finite term, in any order of summation).
#[inline(always)]
#[allow(clippy::eq_op)]
fn nan_unless_finite<R: Real>(v: R) -> R {
    v - v
}

/// The sum of `nan_unless_finite` over `v`: NaN exactly in the lanes with a non-finite value.
/// Four independent partial sums: the add chain's latency is a quarter of one
/// running sum's; the result is NaN in the same lanes, as every term is +0 or NaN.
#[inline(always)]
fn nan_sum<R: Real>(v: &[R]) -> R {
    let mut acc = [R::splat(0.0); 4];
    let mut it = v.chunks_exact(4);
    for c in &mut it {
        for i in 0..4 {
            acc[i] = acc[i] + nan_unless_finite(c[i]);
        }
    }
    for (i, x) in it.remainder().iter().enumerate() {
        acc[i] = acc[i] + nan_unless_finite(*x);
    }
    (acc[0] + acc[1]) + (acc[2] + acc[3])
}

/// `nan_sum` of one lane's `f64` values, two values per `F2` operation (adjacent pairs): NaN
/// exactly when a value is not finite, as every term is +0 or NaN in any grouping (the same
/// verdict as the scalar sum, half the operations).
#[inline(always)]
fn nan_sum_f64(v: &[f64]) -> f64 {
    let mut acc = [F2::splat(0.0); 4];
    let mut it = v.chunks_exact(8);
    for c in &mut it {
        for i in 0..4 {
            acc[i] = acc[i] + nan_unless_finite(F2::load(&c[2 * i..]));
        }
    }
    let r = (acc[0] + acc[1]) + (acc[2] + acc[3]);
    let mut s = r.get(0) + r.get(1);
    for x in it.remainder() {
        s += nan_unless_finite(*x);
    }
    s
}

/// Outputs of one evaluation besides the states.
pub struct KOut<'a, R: Real> {
    /// ITER cell values in the kind's declaration order.
    pub cells: &'a mut [R],
    /// Crossing values of the decisions (the bit is `cross > 0`).
    pub cross: &'a mut [R],
    /// Small-signal evaluation only ([`KCx::smsig`]): the capacitances `dQ/dx` at the first
    /// [`Kernel::NAC`] ITER cells (the matrix cells, declaration order). Untouched otherwise.
    pub ac: &'a mut [R],
    /// Small-signal evaluation only: [`Kernel::NFD`] values for [`Kernel::ac_freq`].
    pub fd: &'a mut [R],
    /// FSSPEC-2 S1 ([`KCx::lin_check`] only): lanes whose linearization residual failed.
    /// False on entry; kernels without [`Kernel::LIN_CHECK`] leave it.
    pub lin_fail: R::M,
    /// Device bypass ([`Kernel::NBYP`] values per lane, transient loads only): what
    /// [`Kernel::bypass_apply`] needs of this evaluation besides its cells and states (BJT: the
    /// charge Jacobian). Untouched outside transient.
    pub byp: &'a mut [R],
}

/// One vector-first device kind.
pub trait Kernel: Send + Sync + 'static {
    /// Per-lane parameters with every field a lane value.
    type P<R: Real>: Copy + Send + Sync;
    /// Node voltages gathered per lane (terminals and internal nodes).
    const NN: usize;
    /// States per instance.
    const NS: usize;
    /// ITER cells per instance (matrix then RHS).
    const NI: usize;
    /// CONST cells per instance.
    const NC: usize;
    /// Decisions per instance.
    const ND: usize;
    /// Error text for a non-finite evaluation.
    const WHAT: &'static str;
    /// FSSPEC-2 S1 hook: true if `eval` checks its linearization residual on a
    /// [`KCx::lin_check`] load (reporting through [`KOut::lin_fail`], NONCON or CONVFAIL), so
    /// the group answers `Group::lin_check` = true. The residual of every current the kind
    /// stamps (junction and charge currents, any memory state) must be tested:
    /// `|f(x1) - f0 - J0 (x1 - x0)| <= reltol max(|f(x1)|, |f0|) + abstol` with `f0`, `J0` the
    /// previous load's (state0 on entry); a lane the kind cannot check must fail. Default
    /// false: the group has no S1 rule (S1 is off for the run).
    const LIN_CHECK: bool = false;
    /// The `RunCx::s1_lanes` level from which the rule is in force: 1 = with
    /// `.options fs_s1lanes=1` (opt-in; default 0), 2 = `fs_s1lanes=2`.
    const S1_LEVEL: u8 = 1;

    fn pack(a: &Self::P<f64>, b: &Self::P<f64>) -> Self::P<F2>;
    /// CONST cell values (scalar, once per phase).
    fn eval_const(p: &Self::P<f64>, out: &mut [f64]);
    /// The device evaluation (the spec function): returns (noncon, convfail) per lane. `ps`
    /// are the scalar parameters of the lanes (for per-lane scalar sub-functions; both entries
    /// equal at width 1).
    fn eval<R: Real>(
        p: &Self::P<R>,
        ps: [&Self::P<f64>; 2],
        cx: &KCx,
        x: &[R],
        st: &mut KState,
        out: &mut KOut<R>,
    ) -> (R::M, R::M);

    // ---- small signal. A kind takes part in `.ac` by setting
    // `NAC` and handling `KCx::smsig` in `eval`; the group's `ac_load` then runs that
    // evaluation per instance (scalar, both tiers) at the OP states.

    /// ITER matrix cells (the leading ITER cells) of the small-signal outputs; 0 = no AC stamp
    /// (`.ac` decks decline `core:ac:<kind>`).
    const NAC: usize = 0;
    /// Per-instance frequency data of the small-signal evaluation (`KOut::fd`).
    const NFD: usize = 0;
    /// AC current probes: the instance terminal index of each probe prefix (`Ic` -> 0, ...).
    const PROBE_TERMS: &'static [(&'static str, usize)] = &[];
    /// Runtime regime warning (diagnostic only, no effect on results): `(state index, key,
    /// message)`. The kernel writes 1.0 to that state when its last load was in the regime;
    /// the group latches it per lane at every final point ([`Group::observe`]) and reports
    /// each latched instance once ([`Group::diagnostics`], count 1). States are restored on a
    /// T1 exact-skip hit, so every tier latches the same lanes.
    const FLAG: Option<(usize, &'static str, &'static str)> = None;
    /// Whether the instance's small-signal form is known (identified against LTspice): a group
    /// with any instance answering false declines `.ac` (`core:ac:<kind>`), never a silently
    /// different AC result.
    fn ac_lane(_p: &Self::P<f64>) -> bool {
        true
    }
    /// Whether the instance has frequency-dependent small-signal cells ([`Kernel::ac_freq`]).
    fn ac_freq_lane(_p: &Self::P<f64>) -> bool {
        false
    }
    /// Frequency-dependent cells of one instance at angular frequency `omega`, added to
    /// `G + jwC` at the first `NAC` ITER cells (`re`, `im`, zero on entry); `fd` from its
    /// small-signal evaluation.
    fn ac_freq(_p: &Self::P<f64>, _fd: &[f64], _omega: f64, _re: &mut [f64], _im: &mut [f64]) {}

    // ---- device bypass. A kind takes part by setting `NBYP` > 0,
    // writing `KOut::byp` in transient loads and implementing the three functions below; the
    // group then keeps a record of every lane's last transient evaluation under the current
    // step key and bypasses a lane in a FLOAT load (not an S1 `lin_check` load) when
    // `bypass_ok` holds: its cells and decisions stay the record's and `bypass_apply` writes
    // its states. Both tiers decide and apply per lane with the same scalar code.

    /// Per-lane bypass extras (`KOut::byp`); 0 = the kind never bypasses.
    const NBYP: usize = 0;
    /// Groups with fewer lanes never bypass (`fs_spec::guards::BYPASS_MIN_LANES`).
    const BYPASS_MIN_LANES: usize = fs_spec::guards::BYPASS_MIN_LANES;
    /// Diagnostic keys `(bypassed, evaluated)` of the kind's bypass counts.
    const BYPASS_KEYS: (&'static str, &'static str) = ("", "");
    /// The bypass `kappa` of the kind in this run (0 = off).
    fn bypass_kappa(_run: &RunCx) -> f64 {
        0.0
    }
    /// May lane `p` at inputs `x` (the NN gathered voltages) reuse its record (`rec`: the
    /// states its last evaluation wrote, `byp` that evaluation's extras)? Scalar.
    fn bypass_ok(_p: &Self::P<f64>, _cx: &KCx, _x: &[f64], _rec: &[f64], _kappa: f64) -> bool {
        false
    }
    /// States `s0` of a bypassed lane at inputs `x` from its record (`rec` states, `cells` its
    /// ITER cells, `byp` extras). Scalar.
    fn bypass_apply(
        _p: &Self::P<f64>,
        _cx: &KCx,
        _x: &[f64],
        _rec: &[f64],
        _cells: &[f64],
        _byp: &[f64],
        _s0: &mut [f64],
    ) {
    }

    // ---- noise. Kept out of `eval`: the sources are read from
    // the small-signal cells and the OP states the AC load already produced.

    /// Noise component names of every instance (`V(q1.rc)`, ...), in LTspice's column order;
    /// empty = no noise contract (`.noise` declines `core:noise:<kind>`).
    const NOISE: &'static [&'static str] = &[];
    /// Whether the instance's noise sources are identified against LTspice: a group with any
    /// instance answering false declines `.noise` (`core:noise:<kind>`).
    fn noise_lane(_p: &Self::P<f64>) -> bool {
        true
    }
    /// Whether the instance has noise sources at all (false: a `noiseless` model flag; no
    /// noise columns, nothing in the totals).
    fn noisy(_p: &Self::P<f64>) -> bool {
        true
    }
    /// Noise sources of one instance at its OP, circuit temperature `temp` (Celsius): `g` =
    /// its `NAC` small-signal matrix cells (as `ac_load` stamped them, `m` included), `s0` =
    /// its OP states. `sink(component, a, b, psd)`: index into [`Kernel::NOISE`], gathered node
    /// indices (`< NN`) of the current's entry and exit, PSD in A^2/Hz as a function of the
    /// frequency ([`Psd`]). Several calls may share a component; the call order is part of the
    /// bits.
    fn noise(
        _p: &Self::P<f64>,
        _g: &[f64],
        _s0: &[f64],
        _temp: f64,
        _sink: &mut dyn FnMut(usize, usize, usize, Psd),
    ) {
    }
    /// The direction of the current that modulates the instance's flicker noise, and the channel
    /// noise `(component, PSD)` where it is not that of [`Kernel::noise`]
    /// ([`crate::api::Group::noise_moving`]).
    fn noise_moving(
        _p: &Self::P<f64>,
        _s0: &[f64],
        _temp: f64,
    ) -> (Option<f64>, Option<(usize, Psd)>) {
        (None, None)
    }
}

/// Planned data of one instance.
pub struct LaneInfo {
    pub inst: InstId,
    /// Unknowns of the NN gathered voltages (ground = 0).
    pub nodes: Vec<u32>,
    pub st: StateId,
    pub iter_cells: Vec<CellId>,
    pub const_cells: Vec<CellId>,
    pub dec: Vec<DecisionId>,
    /// Current probes: (LTspice prefix, state index holding the value).
    pub probes: Vec<(&'static str, usize)>,
    /// Per probe: its AC form as `(class, cell, sign)` cells of this instance
    /// ([`AcProbe::Cells`]); empty = the terminal's row sum ([`Kernel::PROBE_TERMS`]).
    pub ac_cells: Vec<Vec<(Class, CellId, f64)>>,
    /// Per probe: the core-owned capacitors added to it (`Group::probe_caps`); missing = none.
    pub probe_caps: Vec<Vec<(u32, f64)>>,
    /// Per probe: `Some(r)` = [`AcProbe::Row`] from row `r` of the small-signal stamp (the
    /// leading `NN*NN` of the `K::NAC` cells, row-major over `nodes`); overrides `ac_cells`
    /// and the terminal. Missing = none.
    pub ac_rows: Vec<Option<usize>>,
    /// Per probe: non-empty = [`AcProbe::Row`] summed from the listed `(j, u, sign)` entries
    /// of the device's own small-signal stamp (`j` < `K::NAC`: G and C of stamp cell `j`,
    /// column unknown `u`), cells on ground rows included (a terminal on node 0 that
    /// shares it with another current-carrying terminal, where the core's KCL remainder
    /// would absorb the other's current). Overrides `ac_cells` and the terminal; `ac_rows`
    /// overrides it. Missing = none.
    pub ac_stamp: Vec<Vec<(usize, UnknownId, f64)>>,
}

pub struct LaneGroup<K: Kernel> {
    /// `(evaluated, total)` lanes of the last load (diagnostic, `Group::eval_lanes`).
    evald: (u32, u32),
    lanes: Vec<LaneInfo>,
    /// Instances of the grouping-time group (`PlanCx::group_insts`; one lane per instance):
    /// the bypass size rule uses it, so MT-1 chunking does not change results.
    group_n: usize,
    p1: Vec<K::P<f64>>,
    p2: Vec<K::P<F2>>,
    phase: Phase,
    run: RunCx,
    key: [u64; 9],
    key_valid: bool,
    // skip records (T1): inputs of the last evaluation per lane (NN voltages + NS states)
    last: Vec<u64>,
    have: Vec<bool>,
    /// Per pair: adaptive exact skip ([`SkipRun`]).
    skip: Vec<SkipRun>,
    /// Per lane, contiguous (stride [`Self::FW`]): node unknowns (NN), ITER cells (NI),
    /// decisions (ND), state base (one cache-friendly record instead of three
    /// vectors per lane).
    flat: Vec<u32>,
    /// States written by the last evaluation per lane (restored on a hit).
    st_out: Vec<f64>,
    noncon: Vec<bool>,
    convfail: Vec<bool>,
    /// FSSPEC-2 S1 per lane: the linearization residual failed (`KOut::lin_fail`).
    lin_fail: Vec<bool>,
    /// Per probe (flat over the lanes): the instance terminal of its AC column.
    ac_terms: Vec<usize>,
    /// Per probe (flat over the lanes): its AC cells (empty: `ac_terms`).
    ac_cells: Vec<Vec<(Class, CellId, f64)>>,
    /// Per probe (flat over the lanes): (lane, row of an `AcProbe::Row`).
    ac_rows: Vec<(usize, Option<usize>)>,
    /// Per probe (flat over the lanes): its own-stamp row entries ([`LaneInfo::ac_stamp`]).
    ac_stamp: Vec<Vec<(usize, UnknownId, f64)>>,
    /// Per probe (flat over the lanes): its core-owned capacitors.
    probe_caps: Vec<Vec<(u32, f64)>>,
    /// Per lane: G then C of the `K::NAC` small-signal cells of the last `ac_load` (only with
    /// `AcProbe::Row` probes).
    acrow: Vec<f64>,
    /// Per lane: `K::NFD` frequency data of the last small-signal load.
    fd: Vec<f64>,
    /// Per lane: the `K::NAC` small-signal matrix cells of the last small-signal load (noise).
    acg: Vec<f64>,
    /// Per lane: [`Kernel::FLAG`] seen at a final point (empty without a flag).
    flagged: Vec<bool>,
    /// Device bypass records ([`Kernel::NBYP`] > 0 only).
    byp: Byp,
    // scratch
    s1: Scratch<f64>,
    s2: Scratch<F2>,
    /// Per lane its node voltages at the last DCOP load (`K::NN` each), the step context
    /// of that load (`None` before the first one) and a scratch for the re-evaluation in
    /// [`Group::currents`] (`currents` takes `&self` and must not allocate).
    at_x: Vec<f64>,
    at_step: Option<StepCx>,
    re: std::cell::RefCell<(Scratch<f64>, Vec<f64>)>,
}

/// Device bypass records of one group: per lane the outputs of
/// its last transient evaluation under the step key `key` (empty vectors for kinds without
/// bypass).
#[derive(Default)]
struct Byp {
    key: [u64; 9],
    /// Per lane: a record of this key exists.
    have: Vec<bool>,
    /// Per lane: bypassed in this load.
    now: Vec<bool>,
    /// Per lane: ITER cells (NI), decision crossings (ND), states (NS), extras (NBYP).
    cells: Vec<f64>,
    cross: Vec<f64>,
    st: Vec<f64>,
    ext: Vec<f64>,
    /// Gathered inputs of one lane (NN).
    xl: Vec<f64>,
    /// Lanes evaluated in this load (scratch).
    todo: Vec<usize>,
    /// Bypassed lane loads and lane evaluations while records were kept (diagnostics).
    n_byp: u64,
    n_eval: u64,
}

/// Misses in a row after which a pair's records rest (first time).
const SKIP_MISSES: u8 = 4;
/// FLOAT loads of the first rest; each failed retry doubles it, up to `SKIP_REST << SKIP_LEVELS`.
const SKIP_REST: u16 = 16;
const SKIP_LEVELS: u8 = 6;

/// Adaptive exact skip of one pair. Taking and comparing a pair's records costs
/// about a third of its evaluation, and on circuits whose nodes all move between iterations no
/// pair ever hits (ngs_adder_bip, MC1648: 0 of 4.5M / 7.7M lanes). A pair whose records missed
/// [`SKIP_MISSES`] times in a row rests: no records (hence no compare) for `SKIP_REST << level`
/// FLOAT loads; after a rest one more miss starts the next, longer rest; a hit resets it.
/// Results are unchanged by construction: a hit only reuses what re-evaluating the pair would
/// write, so when records are taken changes the cost, never the bits.
#[derive(Clone, Copy, Default)]
struct SkipRun {
    miss: u8,
    level: u8,
    rest: u16,
}

impl SkipRun {
    /// A compare that missed.
    #[inline]
    fn miss(&mut self) {
        self.miss += 1;
        if self.miss >= if self.level == 0 { SKIP_MISSES } else { 1 } {
            self.miss = 0;
            self.rest = SKIP_REST << self.level;
            self.level = (self.level + 1).min(SKIP_LEVELS);
        }
    }

    /// Whether this FLOAT evaluation is recorded (a resting pair counts down instead).
    #[inline]
    fn take(&mut self) -> bool {
        if self.rest > 0 {
            self.rest -= 1;
            false
        } else {
            true
        }
    }
}

struct Scratch<R> {
    x: Vec<R>,
    cells: Vec<R>,
    cross: Vec<R>,
    ac: Vec<R>,
    fd: Vec<R>,
    byp: Vec<R>,
}

impl<R: Real> Scratch<R> {
    fn new<K: Kernel>() -> Self {
        Scratch {
            x: vec![R::splat(0.0); K::NN],
            cells: vec![R::splat(0.0); K::NI],
            cross: vec![R::splat(0.0); K::ND],
            ac: vec![R::splat(0.0); K::NAC],
            fd: vec![R::splat(0.0); K::NFD],
            byp: vec![R::splat(0.0); K::NBYP],
        }
    }
}

impl<K: Kernel> LaneGroup<K> {
    /// Stride of [`LaneGroup::flat`].
    const FW: usize = K::NN + K::NI + K::ND + 1;

    /// Lane `l`'s flat record: nodes, ITER cells, decisions, state base.
    #[inline(always)]
    fn idx(&self, l: usize) -> &[u32] {
        &self.flat[l * Self::FW..(l + 1) * Self::FW]
    }

    /// The grouping-time group's instance count (`PlanCx::group_insts`; `None`: this group's).
    pub fn group_insts(mut self, n: Option<usize>) -> Self {
        if let Some(n) = n {
            self.group_n = n;
        }
        self
    }

    pub fn new(lanes: Vec<LaneInfo>, p1: Vec<K::P<f64>>, run: RunCx) -> Self {
        assert!(
            K::NS <= MAX_NS && K::NN + K::NS <= 64,
            "lane kind exceeds the state buffer / skip record"
        );
        let n = lanes.len();
        let mut flat = Vec::with_capacity(n * Self::FW);
        for li in &lanes {
            assert!(
                li.nodes.len() == K::NN && li.iter_cells.len() == K::NI && li.dec.len() == K::ND,
                "lane plan does not match the kernel's NN/NI/ND"
            );
            flat.extend_from_slice(&li.nodes);
            flat.extend_from_slice(&li.iter_cells);
            flat.extend_from_slice(&li.dec);
            flat.push(li.st);
        }
        let ac_terms = lanes
            .iter()
            .flat_map(|l| l.probes.iter())
            .map(|(name, _)| {
                K::PROBE_TERMS
                    .iter()
                    .find(|(p, _)| p == name)
                    .map_or(usize::MAX, |(_, t)| *t)
            })
            .collect();
        let ac_cells = lanes
            .iter()
            .flat_map(|l| {
                (0..l.probes.len()).map(|k| l.ac_cells.get(k).cloned().unwrap_or_default())
            })
            .collect();
        let ac_rows: Vec<(usize, Option<usize>)> = lanes
            .iter()
            .enumerate()
            .flat_map(|(l, li)| {
                (0..li.probes.len()).map(move |k| (l, li.ac_rows.get(k).copied().flatten()))
            })
            .collect();
        let probe_caps = lanes
            .iter()
            .flat_map(|l| {
                (0..l.probes.len()).map(|k| l.probe_caps.get(k).cloned().unwrap_or_default())
            })
            .collect();
        let ac_stamp: Vec<Vec<(usize, UnknownId, f64)>> = lanes
            .iter()
            .flat_map(|l| {
                (0..l.probes.len()).map(|k| l.ac_stamp.get(k).cloned().unwrap_or_default())
            })
            .collect();
        assert!(
            ac_stamp.iter().flatten().all(|e| e.0 < K::NAC),
            "own-stamp AC row entry beyond the K::NAC small-signal cells"
        );
        assert!(
            lanes.iter().all(|l| {
                !l.ac_rows.iter().any(|r| r.is_some()) || l.nodes.len() * l.nodes.len() <= K::NAC
            }),
            "AcProbe::Row needs the NN*NN small-signal stamp"
        );
        let any_row =
            ac_rows.iter().any(|r| r.1.is_some()) || ac_stamp.iter().any(|s| !s.is_empty());
        let p2 = (0..n.div_ceil(2))
            .map(|k| K::pack(&p1[2 * k], &p1[(2 * k + 1).min(n - 1)]))
            .collect();
        LaneGroup {
            evald: (0, 0),
            group_n: lanes.len(),
            lanes,
            p1,
            p2,
            phase: Phase::Tran,
            run,
            key: [0; 9],
            key_valid: false,
            last: vec![0; n * (K::NN + K::NS)],
            have: vec![false; n],
            skip: vec![SkipRun::default(); n.div_ceil(2)],
            flat,
            st_out: vec![0.0; n * K::NS],
            noncon: vec![false; n],
            convfail: vec![false; n],
            lin_fail: vec![false; n],
            ac_terms,
            ac_cells,
            ac_rows,
            ac_stamp,
            probe_caps,
            acrow: if any_row {
                vec![0.0; n * 2 * K::NAC]
            } else {
                Vec::new()
            },
            fd: vec![0.0; n * K::NFD],
            acg: if K::NOISE.is_empty() {
                Vec::new()
            } else {
                vec![0.0; n * K::NAC]
            },
            flagged: if K::FLAG.is_some() {
                vec![false; n]
            } else {
                Vec::new()
            },
            byp: if K::NBYP > 0 {
                Byp {
                    key: [0; 9],
                    have: vec![false; n],
                    now: vec![false; n],
                    cells: vec![0.0; n * K::NI],
                    cross: vec![0.0; n * K::ND],
                    st: vec![0.0; n * K::NS],
                    ext: vec![0.0; n * K::NBYP],
                    xl: vec![0.0; K::NN],
                    todo: Vec::with_capacity(n),
                    n_byp: 0,
                    n_eval: 0,
                }
            } else {
                Byp::default()
            },
            s1: Scratch::new::<K>(),
            s2: Scratch::new::<K>(),
            at_x: vec![0.0; n * K::NN],
            at_step: None,
            re: std::cell::RefCell::new((Scratch::new::<K>(), vec![0.0; K::NS])),
        }
    }

    /// Device bypass at the start of a load: records are kept (`true`) in every
    /// transient load of a kind with bypass on (`Kernel::bypass_kappa` of the step's run > 0);
    /// a new step key drops them; in a FLOAT load that is not an S1 `lin_check` load, lane `l`
    /// bypasses (`byp.now[l]`) when it has a record and `Kernel::bypass_ok` holds. The same
    /// scalar decision in both tiers.
    fn byp_begin(&mut self, cx: &IterCx, x: &[f64]) -> bool {
        let kappa = K::bypass_kappa(&cx.step.run);
        if K::NBYP == 0
            || !(kappa > 0.0)
            || self.phase != Phase::Tran
            || self.group_n < K::BYPASS_MIN_LANES
        {
            return false;
        }
        let mut key = Self::step_key(cx, self.run.gmin);
        // records serve every mode of the step (an iteration-1 PRED/TRAN load is iteration 2's)
        key[7] &= !3;
        let kcx = self.kcx(cx);
        let b = &mut self.byp;
        if key != b.key {
            b.key = key;
            b.have.iter_mut().for_each(|h| *h = false);
        }
        let on = cx.mode.init == Init::Float && !cx.lin_check;
        for l in 0..self.lanes.len() {
            b.now[l] = on && b.have[l] && {
                let idx = &self.flat[l * Self::FW..l * Self::FW + K::NN];
                for (v, &u) in b.xl.iter_mut().zip(idx) {
                    *v = x[u as usize];
                }
                K::bypass_ok(
                    &self.p1[l],
                    &kcx,
                    &b.xl,
                    &b.st[l * K::NS..(l + 1) * K::NS],
                    kappa,
                )
            };
        }
        true
    }

    /// `scatter` of lane `j` of `sc` to instance `l` (`idx`) and, with `keep`, `byp_store` of
    /// it (its states in `s0`), fused: each cell and crossing is read from the scratch once and
    /// written to both places (the same values, two disjoint destinations, so
    /// the same bits as the two passes; one pass over the cells instead of two per evaluation).
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn scatter_keep<R: Real>(
        idx: &[u32],
        sc: &Scratch<R>,
        j: usize,
        out: &mut [f64],
        dec: &mut Decisions,
        keep: Option<(&mut Byp, usize, &[f64])>,
    ) {
        let Some((b, l, s0)) = keep else {
            return Self::scatter(idx, sc, j, out, dec);
        };
        let (cells, rest) = idx[K::NN..].split_at(K::NI);
        // a counted loop over slices of exactly K::NI entries (as `scatter`):
        // a constant trip count after monomorphization, unrolled; the same stores in the same
        // order as the zip
        let vals = &sc.cells[..K::NI];
        let rec = &mut b.cells[l * K::NI..(l + 1) * K::NI];
        for k in 0..K::NI {
            let x = vals[k].get(j);
            out[cells[k] as usize] = x;
            rec[k] = x;
        }
        for ((i, v), d) in rest[..K::ND]
            .iter()
            .zip(&sc.cross)
            .zip(&mut b.cross[l * K::ND..(l + 1) * K::ND])
        {
            let c = v.get(j);
            dec.bits[*i as usize] = c > 0.0;
            dec.cross[*i as usize] = c;
            *d = c;
        }
        Self::byp_store_rest(b, l, sc, j, s0);
    }

    /// Records lane `l`, evaluated just now as lane `j` of `sc` (its states in `s0`).
    fn byp_store<R: Real>(b: &mut Byp, l: usize, sc: &Scratch<R>, j: usize, s0: &[f64]) {
        for (d, v) in b.cells[l * K::NI..(l + 1) * K::NI]
            .iter_mut()
            .zip(&sc.cells)
        {
            *d = v.get(j);
        }
        for (d, v) in b.cross[l * K::ND..(l + 1) * K::ND]
            .iter_mut()
            .zip(&sc.cross)
        {
            *d = v.get(j);
        }
        Self::byp_store_rest(b, l, sc, j, s0);
    }

    /// `byp_store` after the cells and crossings: extras, states, the record flag.
    #[inline(always)]
    fn byp_store_rest<R: Real>(b: &mut Byp, l: usize, sc: &Scratch<R>, j: usize, s0: &[f64]) {
        for (d, v) in b.ext[l * K::NBYP..(l + 1) * K::NBYP]
            .iter_mut()
            .zip(&sc.byp)
        {
            *d = v.get(j);
        }
        b.st[l * K::NS..(l + 1) * K::NS].copy_from_slice(s0);
        b.have[l] = true;
        b.n_eval += 1;
    }

    /// Bypasses lane `l`: the record's cells and decisions stand, `Kernel::bypass_apply`
    /// writes its states at `x`; no NONCON, CONVFAIL or S1 failure. `write`: write the
    /// record's cells and decisions (T0, which poisons the cells before every load); T1's cell
    /// and decision arrays still hold them (only the lane's own evaluation writes its cells,
    /// as the exact skip relies on).
    #[allow(clippy::too_many_arguments)]
    fn byp_restore(
        &mut self,
        kcx: &KCx,
        l: usize,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
        write: bool,
    ) {
        let idx = &self.flat[l * Self::FW..(l + 1) * Self::FW];
        let b = &mut self.byp;
        for (v, &u) in b.xl.iter_mut().zip(&idx[..K::NN]) {
            *v = x[u as usize];
        }
        if write {
            let (cells, rest) = idx[K::NN..].split_at(K::NI);
            for (c, v) in cells.iter().zip(&b.cells[l * K::NI..(l + 1) * K::NI]) {
                out[*c as usize] = *v;
            }
            for (d, &c) in rest[..K::ND]
                .iter()
                .zip(&b.cross[l * K::ND..(l + 1) * K::ND])
            {
                dec.bits[*d as usize] = c > 0.0;
                dec.cross[*d as usize] = c;
            }
        }
        let s = idx[Self::FW - 1] as usize;
        K::bypass_apply(
            &self.p1[l],
            kcx,
            &b.xl,
            &b.st[l * K::NS..(l + 1) * K::NS],
            &b.cells[l * K::NI..(l + 1) * K::NI],
            &b.ext[l * K::NBYP..(l + 1) * K::NBYP],
            &mut st.s0[s..s + K::NS],
        );
        self.noncon[l] = false;
        self.convfail[l] = false;
        self.lin_fail[l] = false;
        b.n_byp += 1;
    }

    fn kcx<'a>(&self, cx: &'a IterCx) -> KCx<'a> {
        KCx {
            step: cx.step,
            init: cx.mode.init,
            phase: self.phase,
            gmin: self.run.gmin,
            reltol: self.run.reltol,
            abstol: self.run.abstol,
            uic: self.run.uic,
            smsig: false,
            lin_check: K::LIN_CHECK && self.run.s1_lanes >= K::S1_LEVEL && cx.lin_check,
        }
    }

    /// Everything outside the lane inputs the evaluation depends on (as the diode's key; the
    /// FLOAT flag keeps a PRED/TRAN/JCT evaluation from being reused by a FLOAT iteration).
    fn step_key(cx: &IterCx, gmin: f64) -> [u64; 9] {
        let s = cx.step;
        [
            s.t.to_bits(),
            s.h.to_bits(),
            s.ag[0].to_bits(),
            s.ag[1].to_bits(),
            s.ag[2].to_bits(),
            gmin.to_bits(),
            s.src_fact.to_bits(),
            ((s.order as u64) << 2)
                | ((cx.lin_check as u64) << 1)
                | (cx.mode.init == Init::Float) as u64,
            s.delta_old[1].to_bits(),
        ]
    }

    /// Lane `l`'s inputs (NN voltages, then NS states) bitwise equal to its record.
    fn same(&self, l: usize, x: &[f64], st: &States) -> bool {
        let w = K::NN + K::NS;
        let idx = self.idx(l);
        let r = &self.last[l * w..(l + 1) * w];
        let mut d = 0u64;
        for (&u, &v) in idx[..K::NN].iter().zip(&r[..K::NN]) {
            d |= x[u as usize].to_bits() ^ v;
        }
        let s = idx[Self::FW - 1] as usize;
        for (a, &v) in st.s0[s..s + K::NS].iter().zip(&r[K::NN..]) {
            d |= a.to_bits() ^ v;
        }
        d == 0
    }

    /// Record lane `l`'s inputs (NN voltages, then NS states) bitwise.
    fn record(&mut self, l: usize, x: &[f64], st: &States) {
        let w = K::NN + K::NS;
        let idx = &self.flat[l * Self::FW..(l + 1) * Self::FW];
        let r = &mut self.last[l * w..(l + 1) * w];
        for (&u, v) in idx[..K::NN].iter().zip(&mut r[..K::NN]) {
            *v = x[u as usize].to_bits();
        }
        let s = idx[Self::FW - 1] as usize;
        for (a, v) in st.s0[s..s + K::NS].iter().zip(&mut r[K::NN..]) {
            *v = a.to_bits();
        }
    }

    fn check_finite<R: Real>(sc: &Scratch<R>, lane: usize, s0: &[f64]) -> bool {
        !sc.cells
            .iter()
            .fold(false, |bad, v| bad | !v.get(lane).is_finite())
            & crate::lanes::all_finite(s0)
    }

    /// Scatter lane `j` of the scratch cells and decisions to instance `l` (inlined: `j` is a
    /// constant at the pair commit).
    #[inline(always)]
    #[allow(clippy::needless_range_loop)]
    fn scatter<R: Real>(
        idx: &[u32],
        sc: &Scratch<R>,
        j: usize,
        out: &mut [f64],
        dec: &mut Decisions,
    ) {
        let (cells, rest) = idx[K::NN..].split_at(K::NI);
        // a counted loop over two slices of exactly K::NI entries: the trip
        // count is a constant after monomorphization, so the loop unrolls with only the `out`
        // bounds check left per cell (the zip kept an 8-instruction loop per cell on x86); the
        // same stores in the same order
        let vals = &sc.cells[..K::NI];
        for k in 0..K::NI {
            out[cells[k] as usize] = vals[k].get(j);
        }
        for (d, v) in rest[..K::ND].iter().zip(&sc.cross) {
            let c = v.get(j);
            dec.bits[*d as usize] = c > 0.0;
            dec.cross[*d as usize] = c;
        }
    }

    fn eval_ref(
        &mut self,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
        keep: bool,
    ) -> Result<IterStatus, EvalError> {
        let kcx = self.kcx(cx);
        let mut status = IterStatus::default();
        for l in 0..self.lanes.len() {
            if keep && self.byp.now[l] {
                self.byp_restore(&kcx, l, x, st, out, dec, true);
                continue;
            }
            let li = &self.lanes[l];
            let sc = &mut self.s1;
            for (k, &u) in li.nodes.iter().enumerate() {
                sc.x[k] = x[u as usize];
            }
            let s = li.st as usize;
            let (nc, cf, lf) = {
                let mut ks = KState::one(&mut st.s0[s..s + K::NS], st.hist, s);
                let mut ko = KOut {
                    cells: &mut sc.cells,
                    cross: &mut sc.cross,
                    ac: &mut sc.ac,
                    fd: &mut sc.fd,
                    byp: &mut sc.byp,
                    lin_fail: false,
                };
                let (nc, cf) = K::eval(
                    &self.p1[l],
                    [&self.p1[l], &self.p1[l]],
                    &kcx,
                    &sc.x,
                    &mut ks,
                    &mut ko,
                );
                (nc, cf, ko.lin_fail)
            };
            if !Self::check_finite(sc, 0, &st.s0[s..s + K::NS]) {
                return Err(EvalError {
                    inst: li.inst,
                    what: K::WHAT,
                });
            }
            Self::scatter(self.idx(l), &self.s1, 0, out, dec);
            if keep {
                Self::byp_store(&mut self.byp, l, &self.s1, 0, &st.s0[s..s + K::NS]);
            }
            self.noncon[l] = nc;
            self.convfail[l] = cf;
            self.lin_fail[l] = lf;
            status.noncon += nc as u32;
            status.convfail += cf as u32;
            status.lin_fail += (kcx.lin_check && lf) as u32;
        }
        Ok(status)
    }

    /// T1 evaluation of the single lane `l` with the f64 kernel (the unpaired last lane of
    /// [`Self::eval_fast`]): the same inputs, outputs, records and error as a pair's lane.
    #[allow(clippy::too_many_arguments)]
    fn eval_single(
        &mut self,
        kcx: &KCx,
        l: usize,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
        record: bool,
        keep: bool,
    ) -> Result<(), EvalError> {
        let sc = &mut self.s1;
        let idx = &self.flat[l * Self::FW..(l + 1) * Self::FW];
        for (k, &u) in idx[..K::NN].iter().enumerate() {
            sc.x[k] = x[u as usize];
        }
        let s = idx[Self::FW - 1] as usize;
        let (nc, cf, lf) = {
            let mut ks = KState::one(&mut st.s0[s..s + K::NS], st.hist, s);
            let mut ko = KOut {
                cells: &mut sc.cells,
                cross: &mut sc.cross,
                ac: &mut sc.ac,
                fd: &mut sc.fd,
                byp: &mut sc.byp,
                lin_fail: false,
            };
            let (nc, cf) = K::eval(
                &self.p1[l],
                [&self.p1[l], &self.p1[l]],
                kcx,
                &sc.x,
                &mut ks,
                &mut ko,
            );
            (nc, cf, ko.lin_fail)
        };
        if !Self::check_finite(&self.s1, 0, &st.s0[s..s + K::NS]) {
            self.key_valid = false;
            return Err(EvalError {
                inst: self.lanes[l].inst,
                what: K::WHAT,
            });
        }
        Self::scatter(idx, &self.s1, 0, out, dec);
        if record {
            self.st_out[l * K::NS..(l + 1) * K::NS].copy_from_slice(&st.s0[s..s + K::NS]);
        }
        if keep {
            Self::byp_store(&mut self.byp, l, &self.s1, 0, &st.s0[s..s + K::NS]);
        }
        self.noncon[l] = nc;
        self.convfail[l] = cf;
        self.lin_fail[l] = lf;
        Ok(())
    }

    /// T1 evaluation of the lane pair `(a, b)` with the F2 kernel: parameters `pk` (a pair
    /// packed for this load) or the planned pair's `p2[a / 2]`; outputs, flags, exact-skip
    /// records (`record`) and bypass records (`keep`) per lane.
    #[allow(clippy::too_many_arguments)]
    fn eval_pair(
        &mut self,
        kcx: &KCx,
        a: usize,
        b: usize,
        pk: Option<K::P<F2>>,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
        record: bool,
        keep: bool,
    ) -> Result<(), EvalError> {
        let sc = &mut self.s2;
        let (ia, ib) = (
            &self.flat[a * Self::FW..(a + 1) * Self::FW],
            &self.flat[b * Self::FW..(b + 1) * Self::FW],
        );
        for kk in 0..K::NN {
            sc.x[kk] = F2::new(x[ia[kk] as usize], x[ib[kk] as usize]);
        }
        let (sa, sb) = (ia[Self::FW - 1] as usize, ib[Self::FW - 1] as usize);
        // disjoint state ranges (distinct instances, always in practice): the kernel works in
        // place; overlapping ones go through a local copy of both lanes' states, written back
        // lane a then lane b (the order of the buffered commit)
        let disjoint = sa + K::NS <= sb || sb + K::NS <= sa;
        let mut buf: Option<[f64; 2 * MAX_NS]> = None;
        let (nc, cf, lf) = {
            let mut ks = if disjoint {
                KState::two(lanes_mut(&mut st.s0[..], sa, sb, K::NS), st.hist, [sa, sb])
            } else {
                let bf = buf.insert([0.0; 2 * MAX_NS]);
                bf[..K::NS].copy_from_slice(&st.s0[sa..sa + K::NS]);
                bf[MAX_NS..MAX_NS + K::NS].copy_from_slice(&st.s0[sb..sb + K::NS]);
                {
                    let (lo, hi) = bf.split_at_mut(MAX_NS);
                    KState::two([&mut lo[..K::NS], &mut hi[..K::NS]], st.hist, [sa, sb])
                }
            };
            let mut ko = KOut {
                cells: &mut sc.cells,
                cross: &mut sc.cross,
                ac: &mut sc.ac,
                fd: &mut sc.fd,
                byp: &mut sc.byp,
                lin_fail: <F2 as Real>::M::splat(false),
            };
            let (nc, cf) = K::eval(
                pk.as_ref().unwrap_or(&self.p2[a / 2]),
                [&self.p1[a], &self.p1[b]],
                kcx,
                &sc.x,
                &mut ks,
                &mut ko,
            );
            (nc, cf, ko.lin_fail)
        };
        if let Some(bf) = &buf {
            st.s0[sa..sa + K::NS].copy_from_slice(&bf[..K::NS]);
            st.s0[sb..sb + K::NS].copy_from_slice(&bf[MAX_NS..MAX_NS + K::NS]);
        }
        // each lane's states as the kernel left them
        let rs: [&[f64]; 2] = match &buf {
            Some(bf) => [&bf[..K::NS], &bf[MAX_NS..MAX_NS + K::NS]],
            None => [&st.s0[sa..sa + K::NS], &st.s0[sb..sb + K::NS]],
        };
        // finiteness of each lane's cells and states: `v - v` is +0 for a finite value and NaN
        // otherwise, so a lane's sum is NaN iff that lane has a non-finite cell or state (the
        // per-lane test of `check_finite`; the sum's order does not matter)
        // (the cells sliced to their constant count: a fixed trip count, fully unrolled)
        let ncell = nan_sum(&self.s2.cells[..K::NI]);
        let bad = [
            (ncell.get(0) + nan_sum_f64(&rs[0][..K::NS])).is_nan(),
            (ncell.get(1) + nan_sum_f64(&rs[1][..K::NS])).is_nan(),
        ];
        if !(bad[0] | bad[1]) {
            // both lanes finite (the common case): the commit below with constant lane
            // indices, lane a then lane b (the same writes in the same
            // order; `a < b` always, adjacent for a planned pair)
            let ia = &self.flat[a * Self::FW..(a + 1) * Self::FW];
            let ib = &self.flat[b * Self::FW..(b + 1) * Self::FW];
            if keep {
                // scatter + bypass record per lane in one pass, lane a then lane b
                let byp = &mut self.byp;
                let ka = Some((&mut *byp, a, &st.s0[sa..sa + K::NS]));
                Self::scatter_keep(ia, &self.s2, 0, out, dec, ka);
                let kb = Some((&mut *byp, b, &st.s0[sb..sb + K::NS]));
                Self::scatter_keep(ib, &self.s2, 1, out, dec, kb);
            } else {
                Self::scatter(ia, &self.s2, 0, out, dec);
                Self::scatter(ib, &self.s2, 1, out, dec);
            }
            if record {
                self.st_out[a * K::NS..(a + 1) * K::NS].copy_from_slice(rs[0]);
                self.st_out[b * K::NS..(b + 1) * K::NS].copy_from_slice(rs[1]);
            }
            self.noncon[a] = nc.get(0);
            self.convfail[a] = cf.get(0);
            self.lin_fail[a] = lf.get(0);
            self.noncon[b] = nc.get(1);
            self.convfail[b] = cf.get(1);
            self.lin_fail[b] = lf.get(1);
            return Ok(());
        }
        for (j, l) in [(0, a), (1, b)] {
            if bad[j] {
                // the lanes after this one were not evaluated: never reuse their records
                self.key_valid = false;
                return Err(EvalError {
                    inst: self.lanes[l].inst,
                    what: K::WHAT,
                });
            }
            let idx = &self.flat[l * Self::FW..(l + 1) * Self::FW];
            Self::scatter(idx, &self.s2, j, out, dec);
            if record {
                self.st_out[l * K::NS..(l + 1) * K::NS].copy_from_slice(rs[j]);
            }
            self.noncon[l] = nc.get(j);
            self.convfail[l] = cf.get(j);
            self.lin_fail[l] = lf.get(j);
            if keep {
                let s = self.flat[(l + 1) * Self::FW - 1] as usize;
                Self::byp_store(&mut self.byp, l, &self.s2, j, &st.s0[s..s + K::NS]);
            }
        }
        Ok(())
    }

    /// T1 load with bypass records kept: bypassed lanes take their records, the
    /// others are evaluated in pairs packed in lane order (a planned pair keeps `p2`; any
    /// pairing gives the same bits per lane, as `eval_single`).
    fn eval_fast_byp(
        &mut self,
        kcx: &KCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
    ) -> Result<(), EvalError> {
        let n = self.lanes.len();
        let mut todo = std::mem::take(&mut self.byp.todo);
        todo.clear();
        for l in 0..n {
            if self.byp.now[l] {
                self.byp_restore(kcx, l, x, st, out, dec, false);
            } else {
                todo.push(l);
            }
        }
        let mut res = Ok(());
        for pr in todo.chunks(2) {
            res = match *pr {
                [a] => self.eval_single(kcx, a, x, st, out, dec, false, true),
                [a, b] if a % 2 == 0 && b == a + 1 => {
                    self.eval_pair(kcx, a, b, None, x, st, out, dec, false, true)
                }
                [a, b] => {
                    let pk = K::pack(&self.p1[a], &self.p1[b]);
                    self.eval_pair(kcx, a, b, Some(pk), x, st, out, dec, false, true)
                }
                _ => Ok(()),
            };
            if res.is_err() {
                break;
            }
        }
        self.evald = (todo.len() as u32, n as u32);
        self.byp.todo = todo;
        res
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_fast(
        &mut self,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
        skip_ok: bool,
        keep: bool,
    ) -> Result<IterStatus, EvalError> {
        let kcx = self.kcx(cx);
        let n = self.lanes.len();
        if keep {
            self.eval_fast_byp(&kcx, x, st, out, dec)?;
            return Ok(self.status(&kcx));
        }
        // only a FLOAT evaluation is reusable: the PRED/TRAN path limits against the
        // predictor/history, so the same inputs give other outputs (as MOS1)
        let float = cx.mode.init == Init::Float;
        // pairs evaluated (an odd last pair counts its single lane)
        let mut ne = 0u32;
        for k in 0..self.p2.len() {
            let (a, b) = (2 * k, (2 * k + 1).min(n - 1));
            if skip_ok && self.have[a] && self.have[b] {
                if self.same(a, x, st) && self.same(b, x, st) {
                    // exact-skip hit: cells, decisions and flags hold the last evaluation; the
                    // states are restored to what it wrote
                    for l in [a, b] {
                        let s = self.lanes[l].st as usize;
                        st.s0[s..s + K::NS]
                            .copy_from_slice(&self.st_out[l * K::NS..(l + 1) * K::NS]);
                    }
                    self.skip[k] = SkipRun::default();
                    continue;
                }
                self.skip[k].miss();
            }
            // record this evaluation for a later hit unless the pair's records are resting
            let record = float && self.skip[k].take();
            if record {
                self.record(a, x, st);
                self.record(b, x, st);
            }
            self.have[a] = record;
            self.have[b] = record;
            ne += if a == b { 1 } else { 2 };
            if a == b {
                // the unpaired last lane (odd group size): one f64 evaluation instead of a pair
                // with a duplicated lane; the f64 kernel is bitwise the T1
                // lane's (the T0 path, checked T0 = T1 by check mode), so the bits are unchanged
                self.eval_single(&kcx, a, x, st, out, dec, record, false)?;
                continue;
            }
            self.eval_pair(&kcx, a, b, None, x, st, out, dec, record, false)?;
        }
        self.evald = (ne, n as u32);
        Ok(self.status(&kcx))
    }

    /// The load's flag counts over the lanes.
    fn status(&self, kcx: &KCx) -> IterStatus {
        let mut status = IterStatus::default();
        for l in 0..self.lanes.len() {
            status.noncon += self.noncon[l] as u32;
            status.convfail += self.convfail[l] as u32;
            status.lin_fail += (kcx.lin_check && self.lin_fail[l]) as u32;
        }
        status
    }
}

impl<K: Kernel> Group for LaneGroup<K> {
    /// The evaluation records are no memory: they only spare work.
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::States
    }
    fn lin_check(&self) -> bool {
        K::LIN_CHECK && self.run.s1_lanes >= K::S1_LEVEL
    }
    fn eval_lanes(&self) -> Option<(u32, u32)> {
        Some(self.evald)
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.phase = cx.phase;
        self.run = cx.run;
        self.key_valid = false;
        self.have.iter_mut().for_each(|h| *h = false);
        self.skip.iter_mut().for_each(|r| *r = SkipRun::default());
    }
    /// No heightened-gmin shunt estimate yet: G6 keeps the hard level cap.
    fn defcon_gmin_vmax(&self, _x: &[f64]) -> Option<f64> {
        None
    }
    /// G6 Def Con heightened gmin (LTspice probe
    /// tests/decks/g6/defcon_gmin_dev.net, BJT collector, JFET gate, MOS2/3 drain): the
    /// kernels' gmin (`KCx::gmin`, every gmin stamp; resolved limits such as BJT's `1/gmin`
    /// keep the run's gmin); records are dropped on a change, as at a phase start.
    fn defcon_gmin(&mut self, gmin: f64) {
        if gmin.to_bits() != self.run.gmin.to_bits() {
            self.run.gmin = gmin;
            self.key_valid = false;
            self.have.iter_mut().for_each(|h| *h = false);
            self.skip.iter_mut().for_each(|r| *r = SkipRun::default());
        }
    }

    fn eval_const(&self, out: &mut [f64]) {
        let mut v = vec![0.0; K::NC];
        for (l, li) in self.lanes.iter().enumerate() {
            K::eval_const(&self.p1[l], &mut v);
            for (c, x) in li.const_cells.iter().zip(&v) {
                out[*c as usize] = *x;
            }
        }
    }

    fn eval_iter(
        &mut self,
        tier: Tier,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        if self.lanes.is_empty() {
            return Ok(IterStatus::default());
        }
        // Where a DCOP load is (the re-evaluation test of `currents`)
        if self.phase == Phase::DcOp {
            for (l, v) in self.at_x.chunks_exact_mut(K::NN).enumerate() {
                for (d, &u) in v
                    .iter_mut()
                    .zip(&self.flat[l * Self::FW..l * Self::FW + K::NN])
                {
                    *d = x[u as usize];
                }
            }
            self.at_step = Some(*cx.step);
        }
        let keep = self.byp_begin(cx, x);
        if tier == Tier::Ref {
            // T0 never skips; T1 must not reuse records across a T0 evaluation
            self.key_valid = false;
            return self.eval_ref(cx, x, st, out, dec, keep);
        }
        let key = Self::step_key(cx, self.run.gmin);
        let skip_ok = !keep && cx.mode.init == Init::Float && self.key_valid && self.key == key;
        self.key = key;
        self.key_valid = true;
        self.eval_fast(cx, x, st, out, dec, skip_ok, keep)
    }

    /// The instances whose convergence test failed in the last evaluation (both tiers keep
    /// the per-lane flags; an exact-skip hit keeps its flag), in lane order (G7 waiver).
    fn convfail_insts(&self, sink: &mut dyn FnMut(InstId)) {
        for (li, &cf) in self.lanes.iter().zip(&self.convfail) {
            if cf {
                sink(li.inst);
            }
        }
    }

    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for li in &self.lanes {
            for (name, _) in &li.probes {
                sink(li.inst, name);
            }
        }
    }

    fn observe(&mut self, st: &States) {
        if let Some((slot, _, _)) = K::FLAG {
            for (f, li) in self.flagged.iter_mut().zip(&self.lanes) {
                *f |= st.s0[li.st as usize + slot] != 0.0;
            }
        }
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        let b = &self.byp;
        if let Some(l) = self.lanes.first().filter(|_| b.n_byp + b.n_eval > 0) {
            let (kb, ke) = K::BYPASS_KEYS;
            for (key, count, message) in [
                (kb, b.n_byp, "lane loads bypassed"),
                (
                    ke,
                    b.n_eval,
                    "lane evaluations while bypass records were kept",
                ),
            ] {
                sink(&Diagnostic {
                    inst: l.inst,
                    key,
                    count,
                    message,
                });
            }
        }
        if let Some((_, key, message)) = K::FLAG {
            for (_, li) in self.flagged.iter().zip(&self.lanes).filter(|(f, _)| **f) {
                sink(&Diagnostic {
                    inst: li.inst,
                    key,
                    count: 1,
                    message,
                });
            }
        }
    }

    /// The probes' states of the last load. A `.op`/`.dc` point (phase DCOP) reports them exact
    /// at the returned solution `x` instead (LTspice 17.2.4's `.op` device
    /// currents are evaluated at the final point, probe ce 1e-13 relative; its transient rows,
    /// also the t = 0 row, keep the last load's): a lane whose last load was at `x` (bitwise)
    /// reports its states; any other lane is evaluated once more at `x` with that load's step
    /// context in FLOAT (its states as the previous iterate, so no limiting at a converged
    /// point), on a scratch copy: no state is written.
    fn currents(&self, x: &[f64], st: &States, out: &mut [f64]) {
        let mut re = self.re.borrow_mut();
        let (sc, s_loc) = &mut *re;
        let mut k = 0;
        for (l, li) in self.lanes.iter().enumerate() {
            let s = li.st as usize;
            let idx = &self.flat[l * Self::FW..l * Self::FW + K::NN];
            let at = self.phase != Phase::DcOp
                || idx
                    .iter()
                    .zip(&self.at_x[l * K::NN..(l + 1) * K::NN])
                    .all(|(&u, v)| x[u as usize].to_bits() == v.to_bits());
            let src: &[f64] = match self.at_step.as_ref() {
                Some(step) if !at => {
                    for (d, &u) in sc.x.iter_mut().zip(idx) {
                        *d = x[u as usize];
                    }
                    s_loc.copy_from_slice(&st.s0[s..s + K::NS]);
                    let kcx = KCx {
                        step,
                        init: Init::Float,
                        phase: self.phase,
                        gmin: self.run.gmin,
                        reltol: self.run.reltol,
                        abstol: self.run.abstol,
                        uic: self.run.uic,
                        smsig: false,
                        lin_check: false,
                    };
                    let mut ks = KState::one(s_loc, st.hist, s);
                    let mut ko = KOut {
                        cells: &mut sc.cells,
                        cross: &mut sc.cross,
                        ac: &mut sc.ac,
                        fd: &mut sc.fd,
                        byp: &mut sc.byp,
                        lin_fail: false,
                    };
                    K::eval(
                        &self.p1[l],
                        [&self.p1[l], &self.p1[l]],
                        &kcx,
                        &sc.x,
                        &mut ks,
                        &mut ko,
                    );
                    if crate::lanes::all_finite(s_loc) {
                        s_loc
                    } else {
                        &st.s0[s..s + K::NS]
                    }
                }
                _ => &st.s0[s..s + K::NS],
            };
            for (_, p) in &li.probes {
                out[k] = src[*p];
                k += 1;
            }
        }
    }

    // ---- small signal

    fn ac_support(&self) -> AcSupport {
        if K::NAC == 0 || !self.p1.iter().all(K::ac_lane) {
            AcSupport::No
        } else if self.p1.iter().any(K::ac_freq_lane) {
            AcSupport::Frequency
        } else {
            AcSupport::Static
        }
    }

    /// Per instance, in lane order, the kernel's small-signal evaluation (`KCx::smsig`, scalar
    /// `f64` in both tiers, so T0 and T1 give the same bits) on a scratch copy of its OP states:
    /// its AC conductances replace the DC load's matrix cells in `ac.g`, its capacitances go to
    /// `ac.c`. The core's states are not written.
    fn ac_load(
        &mut self,
        cx: &AcCx,
        x: &[f64],
        st: &mut States,
        ac: &mut AcStamp,
    ) -> Result<(), EvalError> {
        if K::NAC == 0 {
            return Ok(());
        }
        let step = StepCx {
            run: cx.run,
            t: 0.0,
            h: 0.0,
            order: 1,
            method: fs_ir::Method::Trap,
            ag: [0.0; 7],
            delta_old: [0.0; 7],
            minbreak: 0.0,
            src_fact: 1.0,
            src_lt: false,
        };
        let kcx = KCx {
            step: &step,
            init: Init::Float,
            phase: Phase::DcOp,
            gmin: cx.run.gmin,
            reltol: cx.run.reltol,
            abstol: cx.run.abstol,
            uic: cx.run.uic,
            smsig: true,
            lin_check: false,
        };
        let mut sc = Scratch::<f64>::new::<K>();
        // the kernel's state writes go to a scratch copy: the operating point keeps its states
        let mut s_loc = vec![0.0; K::NS];
        let mut h_loc = vec![0.0; K::NS];
        for l in 0..self.lanes.len() {
            let li = &self.lanes[l];
            for (k, &u) in li.nodes.iter().enumerate() {
                sc.x[k] = x[u as usize];
            }
            let s = li.st as usize;
            s_loc.copy_from_slice(&st.s0[s..s + K::NS]);
            h_loc.copy_from_slice(&st.s0[s..s + K::NS]);
            sc.ac.iter_mut().for_each(|v| *v = 0.0);
            sc.fd.iter_mut().for_each(|v| *v = 0.0);
            {
                let mut ks = KState::one(&mut s_loc, [&h_loc, &h_loc, &h_loc], 0);
                let mut ko = KOut {
                    cells: &mut sc.cells,
                    cross: &mut sc.cross,
                    ac: &mut sc.ac,
                    fd: &mut sc.fd,
                    byp: &mut sc.byp,
                    lin_fail: false,
                };
                K::eval(
                    &self.p1[l],
                    [&self.p1[l], &self.p1[l]],
                    &kcx,
                    &sc.x,
                    &mut ks,
                    &mut ko,
                );
            }
            let finite = sc.cells[..K::NAC].iter().all(|v| v.is_finite())
                && sc.ac.iter().all(|v| v.is_finite())
                && sc.fd.iter().all(|v| v.is_finite());
            if !finite {
                return Err(EvalError {
                    inst: li.inst,
                    what: "small-signal stamp not finite",
                });
            }
            let g = ac.g(Class::Iter);
            for (c, v) in li.iter_cells[..K::NAC].iter().zip(&sc.cells) {
                g[*c as usize] = *v;
            }
            let cc = ac.c(Class::Iter);
            for (c, v) in li.iter_cells[..K::NAC].iter().zip(&sc.ac) {
                cc[*c as usize] = *v;
            }
            self.fd[l * K::NFD..(l + 1) * K::NFD].copy_from_slice(&sc.fd);
            if !K::NOISE.is_empty() {
                self.acg[l * K::NAC..(l + 1) * K::NAC].copy_from_slice(&sc.cells[..K::NAC]);
            }
            if !self.acrow.is_empty() {
                let r = &mut self.acrow[2 * l * K::NAC..2 * (l + 1) * K::NAC];
                r[..K::NAC].copy_from_slice(&sc.cells[..K::NAC]);
                r[K::NAC..].copy_from_slice(&sc.ac);
            }
        }
        Ok(())
    }

    fn noise_support(&self) -> bool {
        !K::NOISE.is_empty() && self.p1.iter().all(K::noise_lane)
    }
    fn noise_names(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for (l, li) in self.lanes.iter().enumerate() {
            if !K::noisy(&self.p1[l]) {
                continue;
            }
            for &c in K::NOISE {
                sink(li.inst, c);
            }
        }
    }
    /// Per instance, in lane order, [`Kernel::noise`] on the cells of the last small-signal
    /// load and the OP states (scalar, the same bits in every tier).
    fn ac_noise(
        &mut self,
        cx: &AcCx,
        _x: &[f64],
        st: &States,
        sink: &mut dyn FnMut(u32, UnknownId, UnknownId, Psd),
    ) {
        let nc = K::NOISE.len();
        let mut k = 0;
        for (l, li) in self.lanes.iter().enumerate() {
            if !K::noisy(&self.p1[l]) {
                continue;
            }
            let s = li.st as usize;
            let base = (k * nc) as u32;
            k += 1;
            K::noise(
                &self.p1[l],
                &self.acg[l * K::NAC..(l + 1) * K::NAC],
                &st.s0[s..s + K::NS],
                cx.run.temp,
                &mut |c, a, b, psd| sink(base + c as u32, li.nodes[a], li.nodes[b], psd),
            );
        }
    }

    fn noise_moving(&mut self, cx: &AcCx, x: &[f64], st: &States, sink: &mut dyn FnMut(Moving)) {
        let now: Vec<_> = (self.lanes.iter().zip(&self.p1))
            .filter(|(_, p)| K::noisy(p))
            .map(|(li, p)| {
                let s = li.st as usize;
                K::noise_moving(p, &st.s0[s..s + K::NS], cx.run.temp)
            })
            .collect();
        let nc = K::NOISE.len();
        self.ac_noise(cx, x, st, &mut |k, a, b, psd| {
            let mut m = Moving::new(k, a, b, psd);
            let (sign, channel) = now[k as usize / nc];
            m.sign = m.sign.or(sign);
            if let Some((c, psd)) = channel
                && c == k as usize % nc
            {
                (m.plain, m.psd) = (Some(m.psd), psd);
            }
            sink(m);
        });
    }

    fn ac_freq(&mut self, _cx: &AcCx, omega: f64, out: &mut AcFreq) {
        let (mut re, mut im) = (vec![0.0; K::NAC], vec![0.0; K::NAC]);
        let k = class_index(Class::Iter);
        for (l, li) in self.lanes.iter().enumerate() {
            if !K::ac_freq_lane(&self.p1[l]) {
                continue;
            }
            re.iter_mut().for_each(|v| *v = 0.0);
            im.iter_mut().for_each(|v| *v = 0.0);
            let fd = &self.fd[l * K::NFD..(l + 1) * K::NFD];
            K::ac_freq(&self.p1[l], fd, omega, &mut re, &mut im);
            for (j, c) in li.iter_cells[..K::NAC].iter().enumerate() {
                out.re[k][*c as usize] += re[j];
                out.im[k][*c as usize] += im[j];
            }
        }
    }

    fn ac_probe(&self, k: usize) -> AcProbe {
        if self.ac_rows.get(k).is_some_and(|r| r.1.is_some())
            || self.ac_stamp.get(k).is_some_and(|s| !s.is_empty())
        {
            return AcProbe::Row;
        }
        if self.ac_cells.get(k).is_some_and(|c| !c.is_empty()) {
            return AcProbe::Cells;
        }
        match self.ac_terms.get(k) {
            Some(&t) if t != usize::MAX => AcProbe::Terminal(t),
            _ => AcProbe::None,
        }
    }

    fn ac_probe_row(&self, k: usize, sink: &mut dyn FnMut(UnknownId, f64, f64)) {
        let Some(&(l, r)) = self.ac_rows.get(k) else {
            return;
        };
        let Some(r) = r else {
            // own-stamp entries
            let a = &self.acrow[2 * l * K::NAC..2 * (l + 1) * K::NAC];
            for &(j, u, sg) in &self.ac_stamp[k] {
                sink(u, sg * a[j], sg * a[K::NAC + j]);
            }
            return;
        };
        let nodes = &self.lanes[l].nodes;
        let nn = nodes.len();
        let a = &self.acrow[2 * l * K::NAC..2 * (l + 1) * K::NAC];
        for (c, &u) in nodes.iter().enumerate() {
            sink(u, a[r * nn + c], a[K::NAC + r * nn + c]);
        }
    }

    fn ac_probe_row_freq(&self, k: usize, omega: f64, sink: &mut dyn FnMut(UnknownId, f64, f64)) {
        let (Some(&(l, None)), Some(e)) = (self.ac_rows.get(k), self.ac_stamp.get(k)) else {
            return;
        };
        if e.is_empty() || !K::ac_freq_lane(&self.p1[l]) {
            return;
        }
        // the lane's frequency-dependent cells, as `ac_freq` adds them
        let (mut re, mut im) = (vec![0.0; K::NAC], vec![0.0; K::NAC]);
        let fd = &self.fd[l * K::NFD..(l + 1) * K::NFD];
        K::ac_freq(&self.p1[l], fd, omega, &mut re, &mut im);
        for &(j, u, sg) in e {
            sink(u, sg * re[j], sg * im[j]);
        }
    }

    fn probe_caps(&self, k: usize, sink: &mut dyn FnMut(u32, f64)) {
        for &(j, sg) in self.probe_caps.get(k).map_or(&[][..], |v| &v[..]) {
            sink(j, sg);
        }
    }

    fn ac_probe_cells(&self, k: usize, sink: &mut dyn FnMut(Class, CellId, f64)) {
        for &(c, cell, sg) in self.ac_cells.get(k).map_or(&[][..], |v| &v[..]) {
            sink(c, cell, sg);
        }
    }
}

/// `R::M` lanes as a count helper for tests.
pub fn mask_count<M: Mask>(m: M, w: usize) -> u32 {
    (0..w).filter(|&i| m.get(i)).count() as u32
}

/// [`LaneInfo::ac_stamp`] entries for the stamp rows `rows` of a kind
/// whose first small-signal cells are `cells` (`(row, column)` gathered-node indices, in stamp
/// order; `node` maps an index to its unknown): every cell on one of those rows, sign `sg`,
/// ground rows included.
pub fn own_stamp_rows(
    cells: &[(usize, usize)],
    node: impl Fn(usize) -> UnknownId,
    rows: &[usize],
    sg: f64,
) -> Vec<(usize, UnknownId, f64)> {
    cells
        .iter()
        .enumerate()
        .filter(|(_, (r, _))| rows.contains(r))
        .map(|(j, &(_, c))| (j, node(c), sg))
        .collect()
}

/// Whether terminal `t` of `terms` is on node 0 together with another terminal for which
/// `carries` holds (the core's KCL remainder at node 0 would then sum both currents).
pub fn ground_shared(terms: &[u32], t: usize, carries: impl Fn(usize) -> bool) -> bool {
    terms[t] == fs_ir::GROUND
        && (0..terms.len()).any(|o| o != t && terms[o] == fs_ir::GROUND && carries(o))
}

/// Declare a class cell or DISCARD (helper for the kinds' plans).
pub fn cell(
    cx: &mut dyn crate::api::PlanCx,
    inst: InstId,
    r: u32,
    c: Option<u32>,
    class: Class,
) -> CellId {
    match c {
        Some(c) => cx.matrix(inst, r, c, class),
        None => cx.rhs(inst, r, class),
    }
}

#[cfg(test)]
mod own_stamp_tests {
    use super::{ground_shared, own_stamp_rows};

    #[test]
    fn ground_shared_needs_two_current_carrying_terminals_on_node_0() {
        // J7 (d, 0, 0): G and S share node 0, D does not
        let t = [5, 0, 0];
        assert!(!ground_shared(&t, 0, |_| true));
        assert!(ground_shared(&t, 1, |_| true));
        assert!(ground_shared(&t, 2, |_| true));
        // the other grounded terminal carries no current: the KCL remainder is right
        assert!(!ground_shared(&t, 1, |o| o != 2));
        // one terminal on 0, two tied on a node: not this case
        assert!(!ground_shared(&[3, 3, 0], 2, |_| true));
    }

    #[test]
    fn own_stamp_rows_lists_every_cell_of_the_rows_with_its_column() {
        let cells = [(0, 1), (1, 0), (0, 0), (2, 2), (1, 1)];
        let nodes = [0u32, 7, 9];
        let e = own_stamp_rows(&cells, |c| nodes[c], &[0, 2], -1.0);
        assert_eq!(e, vec![(0, 7, -1.0), (2, 0, -1.0), (3, 9, -1.0)]);
    }
}
