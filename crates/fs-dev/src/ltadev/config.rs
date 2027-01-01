//! Instance configuration: parameter resolution, pin roles and refusals.
//! Every refusal names a feature key `lt:adev:...`.

use fs_ir::{ExprId, ExprNode, ExprPool, InstId, Instance, Leaf, Op, UnknownId, Value};

use super::logic::{Ic, Kind, Logic, PWM_FULLDUTY, pin};
use crate::api::Decline;

/// Slewing-stage capacitance (spec 6.2, measured constant over T in [10 ns, 1 us]).
pub const CS: f64 = 1e-7;

/// Slewing-stage shunt (spec 6.2) where no Rhigh/Rlow/Rout gives one: a fixed 1e-12 S from the
/// pin to com, independent of `.options gmin` (LTspice probes: OP values are the
/// exact fixed points with it, e.g. a clamped pin into 0.5 Ω gives 0.1/(2 + 1e-12) V, a pin into
/// a capacitor-only node 2/(2 + 1e-12) V, bit-identical for gmin = 1e-9 and 1e-15). It also
/// keeps a clamped pin (a pure current source) from leaving its node without any conductance.
pub const SLEW_GSH: f64 = 1e-12;

/// PHASEDET pump output shunt (spec 4.6): a fixed 1e-10 S from the pump pin to com, whatever the
/// clamps, the enable, Cout and `.options gmin` (LTspice probes `front/opfloat`
/// a test current I into a pump node without other conductance gives V = I/1e-10 at the OP for
/// gmin = 1e-9, 1e-12 and 1e-15, and a 1 nA step into 1 pF settles with tau = 10 ms). Without
/// it a pump node whose other connections are capacitors and sense inputs (a PLL loop filter)
/// left the OP matrix singular, where LTspice converges.
pub const PUMP_GSH: f64 = 1e-10;
/// COUNTER n4/n5 current outputs (spec 4.5): the phase current, whatever `iout` says
/// (LT 17.2.4 probe q30: 1 V on 1k for iout = 2m, -1m, 0 and without it).
pub const COUNTER_IOUT: f64 = 1e-3;

/// Spec 5.4 "Implicit step stages": an implicit
/// (Td = 0) A-device with a step-stage output (PHASEDET: its pump) brackets its switching crossings to
/// `STEP_BRACKET_REL · tstop` when no tripdt is given (a given tripdt is the bracket;
/// was the smaller of the two). A step stage has no time
/// scale of its own, so the bracket comes from the analysis: tstop/65536 is 1/64 of the default
/// maximum step tstop/1024 (deliberate deviation; LTspice brackets nothing without tripdt).
/// A step stage with a pin capacitor (Tau/Cout) brackets to its R·C when shorter
/// (set in the plan).
pub const STEP_BRACKET_REL: f64 = 1.0 / 65536.0;

/// Output stage of one instance (both pins use the same constants).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StageCfg {
    /// Spec 6.1/6.3: Thevenin target behind R (Rhigh/Rlow per state) and a pin capacitor
    /// `cpin` to com (0 = none): `Cout`, or `Tau·(1/Rhigh + 1/Rlow)/2` (probes o07, s4, t10).
    Step { r_hi: f64, r_lo: f64, cpin: f64 },
    /// Spec 6.2: internal Cs, one-sided clamped driver, shunt `1/Rhigh` while the target is high
    /// and `1/Rlow` while it is low (each defaults to an explicit Rout; 0 = none).
    Slew {
        g: f64,
        isrc: f64,
        isnk: f64,
        gsh_hi: f64,
        gsh_lo: f64,
        /// Both shunts given (Rhigh and Rlow, each directly or through Rout): only then does
        /// LTspice LTE-control the slew capacitor (spec 6.2.1); the default `SLEW_GSH` shunts
        /// do not count.
        lte: bool,
    },
    /// Spec 6.4: current-source stage (`Isrc`/`Isink`): per target state a Norton current
    /// (out of the pin) and conductance; with `clamp = Some((lo, hi))` a conductance `gclamp`
    /// (1/Rclamp, default [`ISRC_GCLAMP`]) above `hi` while the target is high, below `lo` while
    /// it is low; pin capacitor `cpin` (Cout).
    Norton {
        i_hi: f64,
        g_hi: f64,
        i_lo: f64,
        g_lo: f64,
        clamp: Option<(f64, f64)>,
        gclamp: f64,
        cpin: f64,
    },
    /// Spec 4.6: PHASEDET charge pump on n7: current `iout·(UP − DN)` while enabled, clamped
    /// through `gclamp = 1/Rclamp` to `[lo, hi]` when `clamp` is set, pin capacitor `cpin`.
    Pump {
        iout: f64,
        gclamp: f64,
        clamp: Option<(f64, f64)>,
        cpin: f64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cfg {
    pub inst: InstId,
    pub logic: Logic,
    /// Bits that are constantly 1 (DFLOP with D tied to com, measured o24).
    pub force: u8,
    /// Input pin unknowns n1..n5 (only pins in `logic.mask` are read).
    pub inp: [UnknownId; 5],
    /// SCHMITT: the negative input (n2, or com when n2 is tied to com).
    pub neg: UnknownId,
    pub com: UnknownId,
    /// Gates/flops: Ref. SCHMITT: upper trip point Vt+Vh.
    pub thr: f64,
    /// SCHMITT: lower trip point Vt-Vh. PWMLATCH: the comparator threshold Vt.
    pub thr_lo: f64,
    /// PWMLATCH: reset blanking after a set (`minon`, spec 15); 0 for other types.
    pub minon: f64,
    /// PWMLATCH: `minoff` (spec 15.2 item 5: no effect, the run-time detector of the warning
    /// `lt:adev:PWMLATCH:minoff_unverified`); 0 for other types.
    pub minoff: f64,
    pub td: f64,
    /// `tripdt` (0 = none): bound on the step across an input threshold (spec 5.4).
    pub tripdt: f64,
    /// `tripdt` is the implicit one of a slewing Td = 0 device (spec 5.4), not given.
    pub tripdt_implicit: bool,
    /// Spec 4.3: a slewing Td = 0 DFLOP whose D pin is the
    /// node of its own n6 reads D from n6 linearly extrapolated from the last two accepted
    /// points (the trajectory without its own reaction), not from the iterate.
    pub dpred: bool,
    /// Spec 15.10 item 4: a PWMLATCH with `nobreak cycles=N` whose set input is the
    /// output of an A-device outside the measured clock-set classes (TIMER/EXTOSC direct or
    /// through one AND gate, COUNTER direct from n7 or through one AND gate, SCHMITT Q n7):
    /// e.g. a COUNTER's n6 directly, an OR gate, an inverted output, deeper chains. It keeps the
    /// generic count (the (N+1)-th falling `S` resets); a skipped break logs the result-neutral
    /// notice `lt:adev:PWMLATCH:clock-unmeasured`. Set in [`clock_set_breaks`].
    pub clk_unm: bool,
    /// PWMLATCH `duty` (spec 15.2 item 6, 0 = not given): accepted only on a latch set directly
    /// from an EXTOSC n7 whose own `duty` is not larger, where the clock-set rule already ends
    /// every on-phase; checked in [`clock_set_breaks`]. 0 for other types.
    pub duty: f64,
    /// The given `tripdt` (0 = none, and for COUNTER): the step of the spec 5.4.1 band, which
    /// only the Q pin has when both Q and _Q are driven; 0 = the band (if any) steps by `tripdt`.
    pub band_dt: f64,
    /// Spec 5.4 "Implicit step stages": the plan bounds `tripdt` by `STEP_BRACKET_REL · tstop`
    /// (an implicit A-device with a step-stage output; PHASEDET: its pump).
    pub step_bracket: bool,
    /// `ic` (spec 7.1).
    pub ic: Ic,
    /// Spec 7.1: the value a delay line restarted from `ic` holds, `((ic > Ref) as 0/1) > Ref`
    /// with `ic` = 0 when not given.
    pub dl0: bool,
    pub vhigh: f64,
    pub vlow: f64,
    pub stage: StageCfg,
    /// Driven outputs: [n7 (Q), n6 (inverted)], `None` when tied to com.
    pub outs: [Option<UnknownId>; 2],
    /// PWMLATCH (spec 15.2 item 3): `cycles` above `PWM_N_MAX` saturated to it; the run
    /// declines (`lt:adev:PWMLATCH:cycles-cap`) once the latch skips that many breaks in a row.
    pub pwm_cap: bool,
    /// COUNTER current outputs [n4, n5] (spec 4.5), `None` when tied to com or another type.
    pub iouts: [Option<UnknownId>; 2],
    /// COUNTER `pseudo=P` (spec 4.5): `(P, Iout)`, n5 carries `Iout * u(j)` with the random
    /// number `u` of the draw `j = floor(rising edges / P)`; `None` without `pseudo`.
    pub pseudo: Option<(u32, f64)>,
    /// EXTOSC (spec 16): the analog part; `None` for other types.
    pub osc: Option<OscCfg>,
    /// TIMER (spec 17): the phase times and trip points; `None` for other types.
    pub timer: Option<TimerCfg>,
    /// COUNTER (spec 4.5): an `offset` that reads the circuit (`offset=V(x)`); `None`: the
    /// constant `logic.off`.
    pub off_prog: Option<OffProg>,
    /// COUNTER (spec 4.5): `cycles` that reads the circuit; `None`: the constant
    /// `logic.cycles`.
    pub cyc_prog: Option<CycProg>,
    /// PWMLATCH (spec 15.3): the comparator terms `slope` (added) and `verr` (subtracted);
    /// `None` when neither is given.
    pub cmp_prog: Option<CmpProg>,
    /// COUNTER (spec 4.5): `clkoffset`, the n5 shift `round(v) mod N` (constant or
    /// read from the circuit at every iterate); `None`: no shift.
    pub clk_prog: Option<OffProg>,
}

/// PWMLATCH reset-comparator terms (spec 15.3): `c = pins + slope - verr`.
#[derive(Clone, Debug, PartialEq)]
pub struct CmpProg {
    pub slope: Option<OffProg>,
    pub verr: Option<OffProg>,
}

impl CmpProg {
    /// `c` from the pin sum `pins` at iterate `x`.
    #[inline]
    pub fn apply(&self, pins: f64, x: &[f64]) -> f64 {
        let mut c = pins;
        if let Some(s) = &self.slope {
            c += s.eval(x);
        }
        if let Some(e) = &self.verr {
            c -= e.eval(x);
        }
        c
    }
}

/// COUNTER `offset` given as an expression of node voltages (spec 4.5, probes vo1-vo4):
/// LTspice evaluates it continuously, Phi2 = `(n - round(v)) mod N < w` with the value `v` at the
/// current iterate (a step mid-period moves Phi2 at once; the OP uses the OP value). The program
/// is the expression tree in postfix order, evaluated in the tree's own order (no reassociation).
#[derive(Clone, Debug, PartialEq)]
pub struct OffProg {
    pub ops: Vec<OffOp>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OffOp {
    Const(f64),
    /// A node voltage or branch current unknown.
    X(UnknownId),
    Neg,
    Add,
    Sub,
    Mul,
    Div,
    /// A plain run-time function or operator of `n` operands with the B-source run-time
    /// semantics (`fs_expr::prim::eval`); only in programs compiled with `rich` (PWMLATCH
    /// `verr`/`slope`, spec 15.3).
    F(Op, u8),
}

/// The plain operators and functions a `rich` [`OffProg`] accepts besides `+ - * /`: stateless,
/// fixed arity, no table (PWMLATCH `verr`/`slope` in the plain models use min, max, if,
/// comparisons and `**`).
fn rich_op(op: Op, n: usize) -> bool {
    use Op::*;
    let plain = matches!(
        op,
        Pow | Eq
            | Ne
            | Lt
            | Le
            | Gt
            | Ge
            | Not
            | And
            | Or
            | Xor
            | If
            | Abs
            | Sqrt
            | Exp
            | Ln
            | Log10
            | Min
            | Max
            | Limit
            | Pwr
            | Pwrs
            | Sgn
            | U
            | Uramp
            | Int
            | Floor
            | Ceil
            | Round
            | Buf
            | Inv
    );
    plain && fs_expr::prim::arity(op) == Some(n)
}

/// Bound on |offset| (static values beyond it decline with `lt:adev:value:offset`; a run-time
/// value beyond it, or NaN, is clamped: NaN -> 0, then to [-OFF_MAX, OFF_MAX]; not measured).
pub const OFF_MAX: f64 = 1e15;

/// Evaluation stack of an [`OffProg`].
const OFF_DEPTH: usize = 32;

impl OffProg {
    /// The postfix program of `id` when it uses only constants, node voltages, branch currents
    /// and `- + - * /`; `Err` names the first unsupported node.
    pub fn compile(pool: &ExprPool, id: ExprId) -> Result<OffProg, String> {
        Self::compile_with(pool, id, false)
    }

    /// As [`OffProg::compile`]; `rich` also accepts the plain functions of [`rich_op`].
    pub fn compile_with(pool: &ExprPool, id: ExprId, rich: bool) -> Result<OffProg, String> {
        fn go(pool: &ExprPool, id: ExprId, rich: bool, ops: &mut Vec<OffOp>) -> Result<(), String> {
            fs_spec::stack::check(0);
            match pool.get(id) {
                ExprNode::Const(c) => ops.push(OffOp::Const(*c)),
                ExprNode::Leaf(Leaf::V(u) | Leaf::Branch(u)) => ops.push(OffOp::X(*u)),
                ExprNode::Leaf(l) => return Err(format!("{l:?}")),
                ExprNode::Op(op, a) => {
                    let o = match (op, a.len()) {
                        (Op::Neg, 1) => OffOp::Neg,
                        (Op::Add, 2) => OffOp::Add,
                        (Op::Sub, 2) => OffOp::Sub,
                        (Op::Mul, 2) => OffOp::Mul,
                        (Op::Div, 2) => OffOp::Div,
                        (&op, n) if rich && rich_op(op, n) => OffOp::F(op, n as u8),
                        _ => return Err(format!("{op:?}/{}", a.len())),
                    };
                    for &x in a {
                        go(pool, x, rich, ops)?;
                    }
                    ops.push(o);
                }
            }
            Ok(())
        }
        let mut ops = Vec::new();
        go(pool, id, rich, &mut ops)?;
        // the evaluation stack depth (constants and unknowns push, an n-ary op pops n - 1)
        let (mut d, mut dmax) = (0usize, 0usize);
        for op in &ops {
            match op {
                OffOp::Const(_) | OffOp::X(_) => d += 1,
                OffOp::Neg => {}
                OffOp::F(_, n) => d -= usize::from(*n) - 1,
                _ => d -= 1,
            }
            dmax = dmax.max(d);
        }
        if dmax > OFF_DEPTH {
            return Err(format!("nesting deeper than {OFF_DEPTH}"));
        }
        Ok(OffProg { ops })
    }

    /// The value at iterate `x`.
    pub fn eval(&self, x: &[f64]) -> f64 {
        let mut st = [0.0f64; OFF_DEPTH];
        let mut n = 0usize;
        for op in &self.ops {
            match *op {
                OffOp::Const(c) => {
                    st[n] = c;
                    n += 1;
                }
                OffOp::X(u) => {
                    st[n] = x[u as usize];
                    n += 1;
                }
                OffOp::Neg => st[n - 1] = -st[n - 1],
                OffOp::F(op, m) => {
                    let m = usize::from(m);
                    let v = fs_expr::prim::eval(op, &st[n - m..n]);
                    n -= m - 1;
                    st[n - 1] = v;
                }
                op => {
                    let (a, b) = (st[n - 2], st[n - 1]);
                    n -= 1;
                    st[n - 1] = match op {
                        OffOp::Add => a + b,
                        OffOp::Sub => a - b,
                        OffOp::Mul => a * b,
                        _ => a / b,
                    };
                }
            }
        }
        st[0]
    }

    /// The Phi2 start `round(v) mod N` at iterate `x` (halves away from zero, as a constant
    /// offset; spec 4.5).
    pub fn off(&self, x: &[f64], cycles: u32) -> u32 {
        let v = self.eval(x);
        let v = if v.is_nan() {
            0.0
        } else {
            v.clamp(-OFF_MAX, OFF_MAX)
        };
        (v.round() as i64).rem_euclid(i64::from(cycles)) as u32
    }
}

/// Bound on COUNTER `cycles` (spec 4.5): `round(v)` must lie in [1, CYC_MAX] (2^30; larger
/// counts are not measured, and the count arithmetic stays inside u32).
pub const CYC_MAX: f64 = 1_073_741_824.0;

/// COUNTER `cycles` from its value: `round(v)` (halves away from zero), `None` when NaN or
/// outside [1, CYC_MAX] (spec 4.5; counter-cycles probes, literal 2.5 -> 3 o22).
pub fn cycles_of(v: f64) -> Option<u32> {
    let n = v.round();
    // NaN fails both comparisons
    (1.0..=CYC_MAX).contains(&n).then_some(n as u32)
}

/// COUNTER phases for `N` (spec 4.5): `(w, o)` = (`round(duty·N)` clamped to [0, N], or
/// `floor(N/2)`; `round(offset) mod N`, or `floor(N/2)`). `offset` is the constant one
/// (|offset| <= OFF_MAX, checked by the caller).
pub fn counter_phases(n: u32, duty: Option<f64>, offset: Option<f64>) -> (u32, u32) {
    let width = match duty {
        Some(d) => {
            let x = (d * f64::from(n)).round();
            if x <= 0.0 {
                0
            } else if x >= f64::from(n) {
                n
            } else {
                x as u32
            }
        }
        None => n / 2,
    };
    let off = match offset {
        Some(o) => (o.round() as i64).rem_euclid(i64::from(n)) as u32,
        None => n / 2,
    };
    (width, off)
}

/// COUNTER `cycles` given as an expression of node voltages (spec 4.5; vendor
/// subcircuits `cycles={V(x)}`, `cycles=3+V(a,b)`): evaluated at run time, `N = round(v)`
/// halves away from zero, with `duty`/`offset` applied to that N. N follows the iterate during
/// operating points and in the transient alike (the count wraps at the N current at each
/// clock and the outputs follow `n mod N`); an invalid value, or a count at or above 2N after a
/// downward step (`lt:adev:cycles-changed`: not measured), declines the run.
#[derive(Clone, Debug, PartialEq)]
pub struct CycProg {
    pub prog: OffProg,
    /// `duty` as given (`None`: `floor(N/2)`).
    pub duty: Option<f64>,
    /// The constant `offset` as given (`None`: `floor(N/2)`; a run-time offset program is
    /// [`Cfg::off_prog`]).
    pub offset: Option<f64>,
}

impl CycProg {
    /// `N` at iterate `x` ([`cycles_of`]).
    pub fn cycles(&self, x: &[f64]) -> Option<u32> {
        cycles_of(self.prog.eval(x))
    }
}

/// TIMER constants (spec 17).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimerCfg {
    /// n1 (connected): `Vtgo±Vhgo`; tied to com: go on.
    pub go: Option<(f64, f64)>,
    /// n4 (connected): `Vt±Vh` and `invburst`; tied to com: run on.
    pub run: Option<(f64, f64, bool)>,
    /// `maxon`; missing: infinite (no limit, chip U probe p3/m_res: none within 20 ms), with
    /// `maxon_unmeasured` set (an on-phase longer than [`TIMER_MAXON_PROBED`] declines the run).
    pub maxon: f64,
    pub maxon_unmeasured: bool,
    pub minoff: f64,
    /// `minon` (default 0): a go falling inside the first `minon` of an on-phase holds Q until
    /// `tset + minon` (spec 17.2; chip U probe mn2).
    pub minon: f64,
    /// n3 blanking after a set (spec 17.2): `minon` without `nobreak`, 0 with
    /// it (chip U, `nobreak`: no blanking; chip R without it: a trip inside `minon` holds Q).
    pub blank: f64,
    /// n2 connected: the wait is `minoff / V(n2)` (spec 17.2).
    pub n2: bool,
    /// n3 connected: the on-phase ends at `V(n3) >= TMR_TRIP_V` (spec 17.2).
    pub n3: bool,
}

/// TIMER without `maxon`: the longest on-phase measured without a limit (chip U probe p3/m_res)
/// a longer one declines the run with `lt:adev:TIMER:maxon_unmeasured`.
pub const TIMER_MAXON_PROBED: f64 = 20e-3;

/// TIMER keys with measured or inferred semantics (spec 17.3). `nobreak` is accepted without an
/// effect on the law of spec 17.2: a go falling inside an on-phase still ends it (chip T probe nb*)
/// `invburst` swaps the run trip points (spec 17.2, as EXTOSC 16.5).
const TIMER_KEYS: &[&str] = &[
    "maxon", "minoff", "vtgo", "vhgo", "vt", "vh", "tripdt", "trise", "tfall", "rout", "vhigh",
    "vlow", "nobreak", "invburst", "ic", "cout", "minon", "td",
];
/// TIMER keys seen in the plain models whose semantics are not measured (spec 17.3): refused with
/// `lt:adev:TIMER:<key>`.
const TIMER_UNMEASURED: &[&str] = &["burst", "freqmult", "ref", "tau", "rhigh", "rlow", "cycles"];

/// EXTOSC analog constants (spec 16). The ramp thresholds are `Cfg::thr` (`Vtcap+Vhcap`) and
/// `Cfg::thr_lo` (`Vtcap-Vhcap`).
#[derive(Clone, Debug, PartialEq)]
pub struct OscCfg {
    /// Net discharge current over the charge current, `duty/(1-duty)`.
    pub ratio: f64,
    /// `Icharge`: the charge current before the multiplier; `None`: the current out of n2.
    pub icharge: Option<f64>,
    /// n2 (connected without `Icharge`): the Thevenin source `Vextres` behind [`OSC_RT`].
    pub n2: Option<UnknownId>,
    pub vextres: f64,
    /// n3 (connected): the multiplier input; `table` empty: `m = max(0, V(n3))`.
    pub n3: Option<UnknownId>,
    /// Positional `tbl(x1,y1,...)`: `m` piecewise linear in `V(n3)`, clamped at the ends.
    pub table: Vec<(f64, f64)>,
    /// n4 (connected): its upper and lower trip points `Vt±Vh` and `invburst`.
    pub run: Option<(f64, f64, bool)>,
    /// n5 (connected): `Vtgo±Vhgo`.
    pub go: Option<(f64, f64)>,
}

/// EXTOSC (spec 16.2): the series resistance of the n2 Thevenin source (chip B and chip E
/// probes x4b, x6: V(n2) against the pin current, 100.0 and 99.3 ohm).
pub const OSC_RT: f64 = 100.0;
/// EXTOSC `Vextres` default (spec 16.2; chip E probes x6_on/x6_rt40: 1.690 V).
pub const OSC_VEXTRES: f64 = 1.69;
/// EXTOSC `Vtcap`, `Vhcap` and `duty` defaults (spec 16.6): trip points 1.7 /
/// 1.0 V and duty 0.9 [M LTspice 17.2.4 on three encrypted carriers without these keys
/// turns at 1.6999/0.9985, 1.6996/0.9988, 1.7000/0.9998 V; tc/(tc+td) 0.8996, 0.8996, 0.8999].
pub const OSC_VTCAP: f64 = 1.35;
pub const OSC_VHCAP: f64 = 0.35;
pub const OSC_DUTY: f64 = 0.9;
/// EXTOSC (spec 16.3, deliberate): a fixed shunt from n1 to com, as [`SLEW_GSH`]. LTspice's OP
/// leaves a capacitor-only ramp node at 0 V (chip A probes x2a/x2b) where the device injects
/// nothing; without a shunt that OP matrix is singular. Effect in the transient: below 1e-11 A.
pub const OSC_GSH: f64 = 1e-12;
/// EXTOSC (spec 16.3, deliberate): the ramp crossings of n1 are bracketed to this fraction of
/// the ramp time (the threshold span over the ramp slope at the accepted point), so a turn is
/// detected at most that late and the ramp overshoots by at most that much: each period comes
/// out at most about 4·OSC_BRACKET_REL of its ramp times longer than the closed form (e2e:
/// +0.023 % at duty .5; LTspice's own excess on the same constants, chip A: +0.25 %).
pub const OSC_BRACKET_REL: f64 = 1e-4;

/// EXTOSC keys with measured or inferred semantics (spec 16.6).
const EXTOSC_KEYS: &[&str] = &[
    "vtcap",
    "vhcap",
    "duty",
    "icharge",
    "vextres",
    "vt",
    "vh",
    "vtgo",
    "vhgo",
    "tripdt",
    "trise",
    "tfall",
    "rout",
    "vhigh",
    "vlow",
    "nobreak",
    "invburst",
    "table",
    "ic",
    "idischarge",
    "burst",
    "ref",
];
/// EXTOSC keys seen in the plain models whose semantics are not measured (spec 16.6): refused
/// with `lt:adev:EXTOSC:<key>`.
const EXTOSC_UNMEASURED: &[&str] = &["freqmult", "cout", "td", "tau", "rhigh", "rlow", "cycles"];

/// Circuit-level switches read from `.options` (`Options::other`), fastspice-specific.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Switches {
    /// `fs_ltevents=1`: LTspice event placement instead of exact breakpoints (D28).
    pub lt_events: bool,
    /// `fs_adev_experimental=1`: no effect since PHASEDET is measured (spec 4.6); still read so
    /// decks that set it keep working.
    pub experimental: bool,
    /// EXTOSC accepted (spec 16): on by default since its hold-out check; `fs_adev_extosc=0`
    /// declines it again.
    pub extosc: bool,
    /// TIMER accepted (spec 17): on by default since its hold-out check; `fs_adev_timer=0`
    /// declines it again.
    pub timer: bool,
    /// `fs_chainbr` (on by default;
    /// `fs_chainbr=0` opts out): a chained implicit slewing stage brackets its crossings and
    /// bounds its band by half its edge time.
    pub chainbr: bool,
}

/// Option names this module reads; the core must treat them as understood.
pub const OPTIONS: &[&str] = &[
    "fs_ltevents",
    "fs_adev_experimental",
    "fs_adev_extosc",
    "fs_adev_timer",
    "fs_chainbr",
];

impl Switches {
    pub fn from_options(o: &fs_ir::Options) -> Switches {
        // last occurrence wins; a key that is absent (or not a number) keeps `default`
        let flag = |k: &str, default: bool| match o
            .other
            .iter()
            .rev()
            .find(|p| p.key == k)
            .map(|p| &p.value)
        {
            Some(Value::Num(v)) => *v != 0.0,
            _ => default,
        };
        let on = |k: &str| flag(k, false);
        Switches {
            lt_events: on("fs_ltevents"),
            experimental: on("fs_adev_experimental"),
            extosc: flag("fs_adev_extosc", true),
            timer: flag("fs_adev_timer", true),
            chainbr: flag("fs_chainbr", true),
        }
    }
}

const COMMON: &[&str] = &[
    "vhigh", "vlow", "ref", "td", "trise", "tfall", "rout", "rhigh", "rlow", "tau", "cout", "vt",
    "vh", "cycles", "tripdt", "ic",
];

/// PWMLATCH (spec 15): keys with measured semantics (Trise/Tfall/Rout: the shared output stage of
/// spec 6, measured on the carriers with Trise and Rout).
const PWMLATCH_KEYS: &[&str] = &[
    "vt", "minon", "tripdt", "trise", "tfall", "rout", "nobreak", "cycles", "fullduty", "forceon",
    "minoff", "ref", "vlow", "verr", "slope", "ic", "vh", "duty",
];
/// PWMLATCH `ref` values whose LT-ok carriers agree (spec 15.3; LT reference sweep).
const PWMLATCH_REF_MEASURED: &[f64] = &[0.1, 0.5, 0.75, 0.9];
/// PWMLATCH `vh` values measured to have no effect (spec 15.3, every
/// threshold shift of +-vh on Ref or Vt stays within 0.1 % of LT on both LT-ok carriers).
const PWMLATCH_VH_MEASURED: &[f64] = &[0.0, 1e-3];
/// PWMLATCH keys seen in the plain models whose semantics are not pinned down (spec 15.6): refused
/// with `lt:adev:PWMLATCH:<key>` (not observed on a runnable carrier).
const PWMLATCH_UNMEASURED: &[&str] = &["eaclk", "vhigh", "td", "tau", "cout", "rhigh", "rlow"];

fn decline(inst: InstId, key: impl Into<String>, msg: impl Into<String>) -> Decline {
    Decline::new(key, Some(inst), msg)
}

/// Rail clamp of the current-source stage (spec 6.4): 1 Ω unless `Rclamp` is given (probes
/// Probes p1-p4: slope change of exactly 1 S for Rout from 0.1 Ω to 1 TΩ; r04/r05:
/// 1/Rclamp).
pub const ISRC_GCLAMP: f64 = 1.0;

/// Spec 6.4 (LTspice 17.2.4 probes p1-p4): the current-source output stage that
/// `Isrc`/`Isink` select. `r` = (Rout, Rhigh, Rlow) as given (0 = not given); `shape` = (slewing,
/// Tau, Td), which are refused with it.
fn norton_stage(
    id: InstId,
    isrc: Option<f64>,
    isink: Option<f64>,
    r: (Option<f64>, Option<f64>, Option<f64>),
    get: &dyn Fn(&str) -> Option<f64>,
    cpin: f64,
    shape: (bool, f64, f64),
) -> Result<StageCfg, Decline> {
    let (rout, r_hi, r_lo) = r;
    let (slew, tau, td) = shape;
    let combo = |what: &str, msg: &str| {
        Err(decline(
            id,
            format!("lt:adev:combo:isrc-{what}"),
            format!("Isrc/Isink with {msg}: unmeasured"), // spec 6.4
        ))
    };
    if slew {
        return combo("trise", "Trise/Tfall");
    }
    if tau > 0.0 {
        return combo("tau", "Tau");
    }
    if td > 0.0 {
        return combo("td", "Td");
    }
    let (vhigh, vlow) = (get("vhigh"), get("vlow"));
    let (lh, ll) = (vhigh.unwrap_or(1.0), vlow.unwrap_or(0.0));
    // per state: (current out of the pin at v = 0, conductance, open-circuit voltage)
    let state = |cur: Option<f64>, r: Option<f64>, lvl: f64, key: &str| match (cur, r) {
        // Norton I with the given resistance (p1 b, e; r02/r03: Rhigh/Rlow, else Rout)
        (Some(i), Some(r)) => Ok((i, 1.0 / r, i * r)),
        // no resistance: R = V/I, G = 1/R, R = 0 gives G = 0 (p1 a, d, f; v07, v08); 0/0 is
        // NaN in LTspice (r07): refused
        (Some(i), None) => {
            let rr = lvl / i;
            if rr.is_nan() {
                return Err(decline(
                    id,
                    format!("lt:adev:value:{key}"),
                    "Isrc/Isink 0 with its level 0 and no resistance (LTspice: NaN)", // spec 6.4
                ));
            }
            let g = if rr == 0.0 { 0.0 } else { 1.0 / rr };
            // without conductance the state has no open-circuit voltage (a clamp at it refuses)
            Ok((i, g, if g == 0.0 { f64::NAN } else { lvl }))
        }
        // the state without its current: the step stage (6.1), R defaulting to Rout, then 1
        (None, r) => {
            let r = r.unwrap_or(1.0);
            Ok((lvl / r, 1.0 / r, lvl))
        }
    };
    let (rh, rl) = (r_hi.or(rout), r_lo.or(rout));
    let (i_hi, g_hi, voc_hi) = state(isrc, rh, lh, "isrc")?;
    let (i_lo, g_lo, voc_lo) = state(isink, rl, ll, "isink")?;
    // the clamps (v12 refutes "any resistance"): both states, at the given level, else at the
    // state's open-circuit voltage (v03: Isrc·Rout)
    let clamp = (isrc.is_some() && vhigh.is_some() && rh.is_some())
        || (isink.is_some() && vlow.is_some() && rl.is_some());
    let (ch, cl) = (vhigh.unwrap_or(voc_hi), vlow.unwrap_or(voc_lo));
    if clamp && !(ch.is_finite() && cl.is_finite()) {
        return Err(decline(
            id,
            "lt:adev:value:isrc",
            "Isrc/Isink clamp of a state without conductance and level: unmeasured", // spec 6.4
        ));
    }
    // Rclamp sets the clamp's resistance (probes r04, r05: slope 1/Rclamp beyond the level)
    let gclamp = match get("rclamp") {
        None => ISRC_GCLAMP,
        Some(r) if r > 0.0 && r.is_finite() => 1.0 / r,
        Some(_) => {
            return Err(decline(
                id,
                "lt:adev:value:rclamp",
                "Rclamp must be > 0", // spec 6.4
            ));
        }
    };
    Ok(StageCfg::Norton {
        i_hi,
        g_hi,
        i_lo,
        g_lo,
        clamp: clamp.then_some((cl, ch)),
        gclamp,
        cpin,
    })
}

/// Spec 6.4 (LTspice 17.2.4 probes r3i/r3j/r3k): the default input
/// threshold `(Lh + Ll)/2` of the current-source stage. A level written (`Vhigh`, `Vlow`) is
/// itself; a state whose current is given has `Ist·R` with its written resistance (Rhigh /
/// Rlow, else Rout), else `Ist·(Vdefault/Ist)` = the default level, except that a default
/// level 0 (Vlow) gives R = 0, i.e. no conductance (6.4), and `Ist·∞` = ±∞: an `Isink` stage
/// without Vlow, Rlow or Rout never leaves its low state (Isink > 0) whatever its input
/// (r3k A1-A4: inputs 1 V to 1e12 V), and with Isink < 0 never its high state (r3k A13);
/// `Ref` written (r3k A2) or Vlow written as 0 (r3j A3) switch at their usual level. A state
/// without its current keeps its level (default 1 / 0). Callers ensure `Ist ≠ 0` where the
/// level is 0 and no resistance is given (refused as NaN by [`norton_stage`]).
fn norton_mid(
    isrc: Option<f64>,
    isink: Option<f64>,
    r: (Option<f64>, Option<f64>, Option<f64>),
    vhigh: Option<f64>,
    vlow: Option<f64>,
) -> f64 {
    let (rout, r_hi, r_lo) = r;
    let level =
        |written: Option<f64>, cur: Option<f64>, r: Option<f64>, dflt: f64| match (written, cur, r)
        {
            (Some(v), _, _) => v,
            (None, Some(i), Some(r)) => i * r,
            (None, Some(i), None) if dflt == 0.0 => i * f64::INFINITY,
            (None, _, _) => dflt,
        };
    let lh = level(vhigh, isrc, r_hi.or(rout), 1.0);
    let ll = level(vlow, isink, r_lo.or(rout), 0.0);
    (lh + ll) / 2.0
}

/// Resolve one A-device instance (spec 1-3, 6, 11 "Refuse").
pub fn resolve(
    id: InstId,
    inst: &Instance,
    sw: Switches,
    exprs: &ExprPool,
) -> Result<Cfg, Decline> {
    let ty = match crate::params::get(&inst.params, "type") {
        Some(Value::Str(s)) => s.to_ascii_lowercase(),
        _ => return Err(decline(id, "lt:adev:notype", "A-device without a TYPE")),
    };
    let kind = match ty.as_str() {
        "buf" => Kind::Buf,
        "and" => Kind::And,
        "or" => Kind::Or,
        "xor" => Kind::Xor,
        "schmitt" => Kind::Schmitt,
        "dflop" => Kind::DFlop,
        "srflop" => Kind::SrFlop,
        "counter" => Kind::Counter,
        "phasedet" => Kind::PhaseDet,
        "pwmlatch" => Kind::PwmLatch,
        // spec 16: on by default; `.options fs_adev_extosc=0` declines it
        "extosc" if sw.extosc => Kind::ExtOsc,
        "extosc" => {
            return Err(decline(
                id,
                "lt:adev:EXTOSC",
                "EXTOSC: turned off by .options fs_adev_extosc=0", // spec 16
            ));
        }
        // spec 17: on by default; `.options fs_adev_timer=0` declines it
        "timer" if sw.timer => Kind::Timer,
        "timer" => {
            return Err(decline(
                id,
                "lt:adev:TIMER",
                "TIMER: turned off by .options fs_adev_timer=0", // spec 17
            ));
        }
        "inv" => {
            return Err(decline(
                id,
                "lt:adev:INV",
                "LTspice rejects the INV keyword (\"Unknown special function name\")", // probe o26
            ));
        }
        "samplehold" | "varistor" | "modulator" | "modulate" | "modulate2" | "ota" | "ota2" => {
            return Err(decline(
                id,
                format!("lt:adev:{}", ty.to_ascii_uppercase()),
                "analog special-function A-device: not implemented", // spec 1, open item 10
            ));
        }
        _ => {
            return Err(decline(
                id,
                format!("lt:adev:{}", ty.to_ascii_uppercase()),
                "unknown A-device type",
            ));
        }
    };
    if inst.terminals.len() != 8 {
        return Err(decline(id, "lt:adev:nodes", "A-device needs 8 nodes"));
    }

    // ---- parameters: numeric, known, finite
    let mut given: Vec<(&str, f64)> = Vec::new();
    let mut table: Option<Vec<f64>> = None;
    let mut off_prog: Option<OffProg> = None;
    let mut clk_prog: Option<OffProg> = None;
    let mut cyc_expr: Option<OffProg> = None;
    let (mut slope_prog, mut verr_prog): (Option<OffProg>, Option<OffProg>) = (None, None);
    for p in &inst.params {
        let mut k = p.key.as_str();
        if k == "type" {
            continue;
        }
        // `isource`: another name of `isrc` (probe ltcards/ad_flags)
        if k == "isource" && !matches!(kind, Kind::PwmLatch | Kind::ExtOsc | Kind::Timer) {
            k = "isrc";
        }
        // no effect in LTspice (probes ltcards/ad_flags, ad_linear: the same edges and
        // voltages with and without the key)
        if matches!(
            (kind, k),
            (Kind::SrFlop, "forceon")
                | (Kind::PhaseDet, "linear")
                | (Kind::Buf | Kind::And | Kind::Or | Kind::Xor, "burst")
        ) {
            continue;
        }
        // per-type parameters (probes adev2 co_*, ar_*); elsewhere: unknown to us
        let typed = match kind {
            // iout: no effect on the n4/n5 current (q30, spec 4.5)
            // clkoffset: the n5 shift (spec 4.5, probes c_*)
            Kind::Counter => {
                matches!(
                    k,
                    "duty" | "offset" | "iout" | "clkoffset" | "pseudo" | "div1clk"
                )
            }
            // areset: accepted, no effect in any probed case (adev2 ar_*); Isrc/Isink: the
            // current-source stage of spec 6.4 (probe p3: identical on every gate and flop)
            // Rclamp: the clamp of that stage; no effect on the other stages (probes r01-r10)
            // minon/minoff/verr/slope (the PWM latch's timing and error-amplifier keys): no
            // effect on gates and flops in LTspice 17.2.4 (probes g_*: every
            // q/qb edge within 2 ns of the twin without the key)
            Kind::DFlop | Kind::SrFlop => matches!(
                k,
                "areset" | "isrc" | "isink" | "rclamp" | "minon" | "minoff" | "verr" | "slope"
            ),
            Kind::Buf | Kind::And | Kind::Or | Kind::Xor | Kind::Schmitt => matches!(
                k,
                "isrc" | "isink" | "rclamp" | "minon" | "minoff" | "verr" | "slope"
            ),
            // the charge pump (spec 4.6, probes adev2 pd_*)
            Kind::PhaseDet => matches!(k, "iout" | "rclamp"),
            Kind::PwmLatch => PWMLATCH_KEYS.contains(&k),
            Kind::ExtOsc => EXTOSC_KEYS.contains(&k),
            Kind::Timer => TIMER_KEYS.contains(&k),
        };
        // TIMER `burst=<its own name>` (spec 17.3): accepted without an effect; a burst naming
        // another device (or a bare `burst`) stays refused below
        if kind == Kind::Timer
            && k == "burst"
            && matches!(&p.value, Value::Str(s) if s.as_str() == inst.name.as_str())
        {
            continue;
        }
        // TIMER (spec 17.3): the measured parameters; the rest is refused with its own key
        if kind == Kind::Timer && !TIMER_KEYS.contains(&k) {
            return Err(if TIMER_UNMEASURED.contains(&k) {
                decline(
                    id,
                    format!("lt:adev:TIMER:{k}"),
                    "parameter of the timer: semantics not measured", // spec 17.3
                )
            } else {
                decline(
                    id,
                    format!("lt:adev:param:{k}"),
                    "unknown parameter of the timer", // spec 17.3
                )
            });
        }
        // EXTOSC (spec 16.6): the measured parameters; the rest is refused with its own key
        if kind == Kind::ExtOsc && !EXTOSC_KEYS.contains(&k) {
            return Err(if EXTOSC_UNMEASURED.contains(&k) {
                decline(
                    id,
                    format!("lt:adev:EXTOSC:{k}"),
                    "parameter of the oscillator: semantics not measured", // spec 16.6
                )
            } else {
                decline(
                    id,
                    format!("lt:adev:param:{k}"),
                    "unknown parameter of the oscillator", // spec 16.6
                )
            });
        }
        // the positional multiplier table (spec 16.2)
        if kind == Kind::ExtOsc && k == "table" {
            let Value::List(l) = &p.value else {
                return Err(decline(
                    id,
                    "lt:adev:value:table",
                    "EXTOSC table must be a list",
                ));
            };
            let mut v = Vec::with_capacity(l.len());
            for x in l {
                match x {
                    Value::Num(x) if x.is_finite() => v.push(*x),
                    _ => {
                        return Err(decline(
                            id,
                            "lt:adev:value:table",
                            "EXTOSC table entries must fold to finite numbers",
                        ));
                    }
                }
            }
            table = Some(v);
            continue;
        }
        // PWMLATCH `ic=0` is the operating-point rule of spec 15.5 (q = 0 at the OP; LTspice
        // runs on the chip K/chip L/chip M carriers agree with it): accepted without
        // effect; `ic=1` has no effect at an OP either (`Ic::OscIc1` below:
        // on the 3 LT-ok carriers); any other value is an initial state we
        // have not measured and is refused
        if kind == Kind::PwmLatch && k == "ic" {
            if matches!(p.value, Value::Num(x) if x == 0.0) {
                continue;
            }
            if !matches!(p.value, Value::Num(x) if x == 1.0) {
                return Err(decline(
                    id,
                    "lt:adev:PWMLATCH:ic",
                    "ic other than 0 or 1 on the PWM latch: initial state not measured", // spec 15.5
                ));
            }
        }
        // PWMLATCH `slope`/`verr` (spec 15.3): terms of the reset comparator,
        // c = V(n2) - V(n3) + V(n4) - V(n5) + slope - verr, evaluated at every iterate (the plain
        // models give constants or expressions of node voltages; the last one given wins)
        // PWMLATCH `ref` (spec 15.3): the set-input threshold; only the values whose LT-ok
        // carriers agree run (0.1, 0.5, 0.75, 0.9); others (0.763: one carrier 24 % off, 50m:
        // fullduty or time-out) are refused with lt:adev:PWMLATCH:ref
        if kind == Kind::PwmLatch
            && k == "ref"
            && !matches!(p.value, Value::Num(x) if PWMLATCH_REF_MEASURED.contains(&x))
        {
            return Err(decline(
                id,
                "lt:adev:PWMLATCH:ref",
                "PWMLATCH ref: value not measured (measured: 0.1, 0.5, 0.75, 0.9)", // spec 15.3
            ));
        }
        // PWMLATCH `vh` (spec 15.3): 1m has no effect (a comparator hysteresis that small is not
        // observable on the LT-ok carriers); other values are refused unmeasured
        if kind == Kind::PwmLatch
            && k == "vh"
            && !matches!(p.value, Value::Num(x) if PWMLATCH_VH_MEASURED.contains(&x))
        {
            return Err(decline(
                id,
                "lt:adev:PWMLATCH:vh",
                "PWMLATCH vh: value not measured (measured: 0 and 1m, no effect)", // spec 15.3
            ));
        }
        // PWMLATCH `verr` (spec 15.3): 4 LT-ok carriers agree with the comparator term below,
        // 3 do not (1.6-6.3 %): refused until measured (accept-candidates)
        if kind == Kind::PwmLatch && k == "verr" {
            return Err(decline(
                id,
                "lt:adev:PWMLATCH:verr",
                "PWMLATCH verr: comparator term not confirmed on all LT carriers", // spec 15.3
            ));
        }
        if kind == Kind::PwmLatch && matches!(k, "verr" | "slope") {
            let prog = match p.value {
                Value::Num(v) if v.is_finite() => OffProg {
                    ops: vec![OffOp::Const(v)],
                },
                Value::Expr(e) => OffProg::compile_with(exprs, e, true).map_err(|what| {
                    decline(
                        id,
                        format!("lt:adev:value:{k}"),
                        format!("PWMLATCH {k} expression: unsupported node {what}"), // spec 15.3
                    )
                })?,
                _ => {
                    return Err(decline(
                        id,
                        format!("lt:adev:value:{k}"),
                        "PWMLATCH verr/slope must be a finite number or an expression of node \
                         voltages",
                    ));
                }
            };
            if k == "verr" {
                verr_prog = Some(prog);
            } else {
                slope_prog = Some(prog);
            }
            continue;
        }
        // PWMLATCH `EAclk=<instance name>` (spec 15.3): no effect, as on the OTA (spec
        // 13.7); other value forms stay refused below with lt:adev:PWMLATCH:eaclk
        if kind == Kind::PwmLatch && k == "eaclk" && matches!(&p.value, Value::Str(_)) {
            continue;
        }
        // PWMLATCH (spec 15): the measured parameters; the rest is refused with its own key
        if kind == Kind::PwmLatch && !PWMLATCH_KEYS.contains(&k) {
            return Err(if PWMLATCH_UNMEASURED.contains(&k) {
                decline(
                    id,
                    format!("lt:adev:PWMLATCH:{k}"),
                    "parameter of the PWM latch: semantics not measured", // spec 15.6
                )
            } else {
                decline(
                    id,
                    format!("lt:adev:param:{k}"),
                    "unknown parameter of the PWM latch", // spec 15.6
                )
            });
        }
        // PHASEDET: only the measured parameters (spec 4.6)
        if kind == Kind::PhaseDet
            && matches!(
                k,
                "td" | "trise" | "tfall" | "tau" | "rout" | "rhigh" | "rlow" | "vt" | "vh"
            )
        {
            return Err(decline(
                id,
                format!("lt:adev:PHASEDET:{k}"),
                "parameter of the PHASEDET charge pump: unmeasured",
            ));
        }
        // `burst=<A-device name>` on SCHMITT/OR/AND/SRFLOP (the corpus forms): no
        // effect in any LTspice 17.2.4 probe (b01-b11, b2, b3: twins with and without it,
        // incl. a driven OTA and the corpus OTA form), so it is accepted and ignored with any
        // value; on EXTOSC likewise (spec 16.6, no effect on the encrypted carriers); on the
        // other types it stays refused below
        if k == "burst"
            && matches!(
                kind,
                Kind::Schmitt | Kind::Or | Kind::And | Kind::SrFlop | Kind::ExtOsc
            )
        {
            continue;
        }
        if !COMMON.contains(&k) && !typed {
            let why = match k {
                "isrc" | "isink" => "current-source stage on this type: not measured", // spec 6.4
                _ => "unknown A-device parameter (LTspice: fatal \"Unknown parameter\")", // probe o09
            };
            return Err(decline(id, format!("lt:adev:param:{k}"), why));
        }
        // spec 4.5: COUNTER clkoffset shifts n5; a constant or an expression of
        // the circuit (evaluated at run time, like offset); the last one given wins
        if kind == Kind::Counter && k == "clkoffset" {
            clk_prog = Some(match p.value {
                Value::Expr(e) => OffProg::compile(exprs, e).map_err(|what| {
                    decline(
                        id,
                        "lt:adev:value:clkoffset",
                        format!(
                            "COUNTER clkoffset expression: only constants, V(), I() and + - * / \
                             (found {what})"
                        ),
                    )
                })?,
                Value::Num(x) if x.is_finite() && x.abs() <= OFF_MAX => OffProg {
                    ops: vec![OffOp::Const(x)],
                },
                _ => {
                    return Err(decline(
                        id,
                        "lt:adev:value:clkoffset",
                        "COUNTER clkoffset: not a finite number within 1e15",
                    ));
                }
            });
            continue;
        }
        // spec 4.5: a COUNTER offset that reads the circuit is evaluated at run time (the last
        // offset given wins, as for constants)
        if kind == Kind::Counter && k == "offset" {
            if let Value::Expr(e) = p.value {
                let prog = OffProg::compile(exprs, e).map_err(|what| {
                    decline(
                        id,
                        "lt:adev:value:offset",
                        format!(
                            "COUNTER offset expression: only constants, V(), I() and + - * / \
                             (found {what})"
                        ),
                    )
                })?;
                given.retain(|(n, _)| *n != "offset");
                off_prog = Some(prog);
                continue;
            }
            off_prog = None;
        }
        // spec 4.5: a COUNTER cycles that reads the circuit is evaluated at run time
        // (the last cycles given wins, constant or expression)
        if kind == Kind::Counter && k == "cycles" {
            if let Value::Expr(e) = p.value {
                let prog = OffProg::compile(exprs, e).map_err(|what| {
                    decline(
                        id,
                        "lt:adev:value:cycles",
                        format!(
                            "COUNTER cycles expression: only constants, V(), I() and + - * / \
                             (found {what})"
                        ),
                    )
                })?;
                given.retain(|(n, _)| *n != "cycles");
                cyc_expr = Some(prog);
                continue;
            }
            cyc_expr = None;
        }
        match p.value {
            Value::Num(v) if v.is_finite() => given.push((k, v)),
            Value::Num(_) => {
                return Err(decline(
                    id,
                    format!("lt:adev:value:{k}"),
                    "non-finite parameter value",
                ));
            }
            _ => {
                return Err(decline(
                    id,
                    format!("lt:adev:value:{k}"),
                    "A-device parameters must fold to numbers at netlist time",
                ));
            }
        }
    }
    let get = |k: &str| given.iter().rev().find(|(n, _)| *n == k).map(|&(_, v)| v);
    // 0 means "not given" for resistances (g1 A137/A138, o12)
    let res = |k: &str| -> Result<Option<f64>, Decline> {
        match get(k) {
            Some(v) if v < 0.0 => Err(decline(
                id,
                format!("lt:adev:value:{k}"),
                "negative resistance",
            )),
            Some(0.0) => Ok(None),
            v => Ok(v),
        }
    };
    let nonneg = |k: &str| -> Result<Option<f64>, Decline> {
        match get(k) {
            Some(v) if v < 0.0 => Err(decline(
                id,
                format!("lt:adev:value:{k}"),
                "negative value (LTspice fails on Td < 0)", // probe o11
            )),
            v => Ok(v),
        }
    };

    let vhigh = get("vhigh").unwrap_or(1.0);
    let vlow = get("vlow").unwrap_or(0.0);
    let mid = (vhigh + vlow) / 2.0;
    let td = nonneg("td")?.unwrap_or(0.0);
    let tripdt = nonneg("tripdt")?.unwrap_or(0.0);
    let rout = res("rout")?;
    let r_hi = res("rhigh")?;
    let r_lo = res("rlow")?;
    let tau = nonneg("tau")?.unwrap_or(0.0);
    let cout = nonneg("cout")?.unwrap_or(0.0);
    let (trise, tfall) = match (nonneg("trise")?, nonneg("tfall")?) {
        (None, None) => (0.0, 0.0),
        (Some(r), None) => (r, r),
        // Tfall alone: Trise = Tfall (probe o05: static level and rise time of T = Tfall)
        (None, Some(f)) => (f, f),
        (Some(r), Some(f)) => (r, f),
    };
    let slew = trise > 0.0 || tfall > 0.0;
    if slew && (trise == 0.0 || tfall == 0.0) {
        return Err(decline(
            id,
            "lt:adev:combo:trise-tfall0",
            "Trise or Tfall explicitly 0 with the other > 0: unmeasured stage", // probe o06, open item 3
        ));
    }
    if slew && tau > 0.0 {
        return Err(decline(
            id,
            "lt:adev:combo:tau-trise",
            "Tau with Trise/Tfall (LTspice: fatal)", // probe o01
        ));
    }
    if tau > 0.0 && cout > 0.0 {
        return Err(decline(
            id,
            "lt:adev:combo:tau-cout",
            "Tau with Cout (LTspice: fatal \"specify only one of Cout and Tau\")", // probe o18
        ));
    }
    // Cout with Trise/Tfall: no effect at all, the waveforms are bitwise those without it
    // (probes adev2 cs_open, cs_1k: Cout = 10p .. 1u); Rhigh/Rlow with Trise/Tfall: the shunt of
    // the slewing stage per target state (adev2 sr_*, o03, o04; spec 6.2)
    if slew && vhigh <= vlow {
        return Err(decline(
            id,
            "lt:adev:value:vhigh",
            "slewing stage needs Vhigh > Vlow", // clamp formulas, spec 6.2
        ));
    }

    // spec 6.4: Isrc/Isink select the current-source stage (only the gates and flops reach here)
    let (isrc, isink) = (get("isrc"), get("isink"));
    // Rclamp outside the current-source stage: no effect on the step and Tau stages (probes
    // r01-r03, r06-r10); with the slewing stage not probed
    if kind != Kind::PhaseDet
        && isrc.is_none()
        && isink.is_none()
        && slew
        && get("rclamp").is_some()
    {
        return Err(decline(
            id,
            "lt:adev:combo:rclamp-trise",
            "Rclamp with Trise/Tfall: unmeasured", // spec 6.4
        ));
    }
    let stage = if isrc.is_some() || isink.is_some() {
        norton_stage(
            id,
            isrc,
            isink,
            (rout, r_hi, r_lo),
            &get,
            cout,
            (slew, tau, td),
        )?
    } else if kind == Kind::PhaseDet {
        // spec 4.6 (probes adev2 pd_iout, pd_clamp, pd_clampdn, pd_lim): Iout default 100u,
        // Rclamp default 10 Ω; clamps only when Vhigh or Vlow is given, a missing Vhigh is 2,
        // a missing Vlow 0
        let iout = nonneg("iout")?.unwrap_or(100e-6);
        let rclamp = match get("rclamp") {
            None => 10.0,
            Some(r) if r > 0.0 => r,
            Some(_) => {
                return Err(decline(id, "lt:adev:value:rclamp", "Rclamp must be > 0"));
            }
        };
        let clamp = match (get("vlow"), get("vhigh")) {
            (None, None) => None,
            (lo, hi) => {
                let (lo, hi) = (lo.unwrap_or(0.0), hi.unwrap_or(2.0));
                if hi <= lo {
                    return Err(decline(
                        id,
                        "lt:adev:value:vhigh",
                        "PHASEDET clamp with Vhigh <= Vlow: unmeasured",
                    ));
                }
                Some((lo, hi))
            }
        };
        StageCfg::Pump {
            iout,
            gclamp: 1.0 / rclamp,
            clamp,
            cpin: cout,
        }
    } else if slew {
        let swing = vhigh - vlow;
        StageCfg::Slew {
            g: 10.0 * CS * (1.0 / trise + 1.0 / tfall),
            isrc: CS * swing / trise,
            isnk: CS * swing / tfall,
            gsh_hi: r_hi.or(rout).map_or(SLEW_GSH, |r| 1.0 / r),
            gsh_lo: r_lo.or(rout).map_or(SLEW_GSH, |r| 1.0 / r),
            lte: r_hi.or(rout).is_some() && r_lo.or(rout).is_some(),
        }
    } else {
        let r = rout.unwrap_or(1.0);
        let (r_hi, r_lo) = (r_hi.unwrap_or(r), r_lo.unwrap_or(r));
        // Tau is a pin capacitor sized so that Tau = R·C for Rhigh = Rlow (spec 6.3)
        let cpin = if tau > 0.0 {
            tau * (1.0 / r_hi + 1.0 / r_lo) / 2.0
        } else {
            cout
        };
        StageCfg::Step { r_hi, r_lo, cpin }
    };

    // ---- pins (spec 1: a pin tied to its own n8 is not part of the device)
    let t = &inst.terminals;
    let com = t[7];
    let conn = |k: usize| t[k] != com;
    let mut inp = [com; 5];
    inp.copy_from_slice(&t[..5]);
    let unused = |pins: &[usize], what: &str| -> Result<(), Decline> {
        match pins.iter().find(|&&k| conn(k)) {
            Some(k) => Err(decline(
                id,
                format!("lt:adev:{}:pin{}", ty.to_ascii_uppercase(), k + 1),
                what, // open item 7
            )),
            None => Ok(()),
        }
    };
    let mask_of = |pins: &[usize]| {
        pins.iter()
            .filter(|&&k| conn(k))
            .fold(0u8, |m, &k| m | (1 << k))
    };
    let mut force = 0u8;
    let mut cycles = 0u32;
    let mut pwm_cap = false;
    let mut cyc_prog: Option<CycProg> = None;
    let (mut width, mut off) = (0u32, 0u32);
    let mut td_used = td;
    let mut neg = com;
    let mut minon = 0.0;
    let mut minoff = 0.0;
    let mut duty = 0.0;
    let mut osc = None;
    let mut timer = None;
    // the current-source stage's default threshold (spec 6.4)
    let mid = if isrc.is_some() || isink.is_some() {
        norton_mid(isrc, isink, (rout, r_hi, r_lo), get("vhigh"), get("vlow"))
    } else {
        mid
    };
    // PHASEDET's inputs and enable switch at 0.5 whatever Vhigh/Vlow (probe adev2 pd_ref)
    // EXTOSC (spec 16.6): `Ref` is accepted and ignored (its thresholds are Vt/Vtgo and the
    // ramp trip points; the run declines below where a threshold would read a default)
    let reference = match kind {
        Kind::ExtOsc => mid,
        _ => get("ref").unwrap_or(if kind == Kind::PhaseDet { 0.5 } else { mid }),
    };
    let (mut thr, mut thr_lo) = (reference, 0.0);
    let mask = match kind {
        Kind::Buf | Kind::And | Kind::Or | Kind::Xor => mask_of(&[0, 1, 2, 3, 4]),
        Kind::Schmitt => {
            if conn(1) {
                neg = t[1];
            }
            // centre: Vt if given, else Ref if given, else (Vhigh+Vlow)/2 (probe adev2 sch_ref:
            // `Ref=3 Vh=0.2` trips at 3.2/2.8, `Ref=3 Vt=1` at 1.2/0.8; vendor models
            // set their UVLO/OVLO thresholds with `ref=` only)
            let vt = get("vt").unwrap_or(reference);
            // a negative Vh works as its magnitude (probe ltcards/ad_vhneg)
            let vh = get("vh").unwrap_or(0.0).abs();
            thr = vt + vh;
            thr_lo = vt - vh;
            pin::SCH_HI | pin::SCH_LO
        }
        Kind::DFlop => {
            if !conn(0) {
                force = pin::D; // D tied to com reads as 1 (probe o24)
            }
            mask_of(&[0, 2, 3, 4]) | force
        }
        Kind::SrFlop => {
            unused(&[2, 3, 4], "SRFLOP pins n3..n5 are unmeasured")?;
            mask_of(&[0, 1])
        }
        Kind::Counter => {
            // n2: asynchronous level reset (logic.rs `pin::COUNT_RST`, spec 4.5); n3: no effect
            // as an input and not an output; n4/n5: current outputs (`Cfg::iouts`)
            // (probes k09-k15)
            // cycles: N = round(cycles) halves away from zero (literal 2.5 ->
            // 3 as o22, {V()} 2.4 -> 2, 3.5 -> 4); an expression is evaluated at run time
            // (CycProg); the provisional N = 1 is replaced at the first load
            let n = match (&cyc_expr, get("cycles")) {
                (Some(_), _) => 1.0,
                (None, Some(n)) => n,
                (None, None) => {
                    return Err(decline(
                        id,
                        "lt:adev:COUNTER:cycles",
                        "COUNTER needs cycles (LTspice: fatal \"Missing value of cycles\")",
                    ));
                }
            };
            cycles = cycles_of(n).ok_or_else(|| {
                decline(
                    id,
                    "lt:adev:value:cycles",
                    "COUNTER cycles must round to an integer in [1, 2^30] (round(cycles) < 1: \
                     unmeasured)",
                )
            })?;
            // duty: width round(duty·N) (half away from zero), clamped to [0, N]; offset: the
            // start of Phi2, round(offset) mod N (probes adev2 co_duty, co_offset)
            if let Some(o) = get("offset") {
                if o.abs() > OFF_MAX {
                    return Err(decline(
                        id,
                        "lt:adev:value:offset",
                        "COUNTER offset beyond 1e15",
                    ));
                }
            }
            (width, off) = counter_phases(cycles, get("duty"), get("offset"));
            cyc_prog = cyc_expr.take().map(|prog| CycProg {
                prog,
                duty: get("duty"),
                offset: get("offset"),
            });
            // COUNTER ignores Td (probe s3: Td = 30n leaves every edge in place)
            td_used = 0.0;
            mask_of(&[0, 1])
        }
        Kind::PwmLatch => {
            // n1: the set input (threshold Ref); n2..n5 feed the reset comparator
            // V(n2) - V(n3) + V(n4) - V(n5) >= Vt (spec 15)
            // spec 15.3: an absent Vt is 0, the comparator's differential zero (LT
            // carriers match Vt = 0, not the level midpoint (Vhigh+Vlow)/2)
            let vt = get("vt").unwrap_or(0.0);
            thr_lo = vt;
            minon = nonneg("minon")?.unwrap_or(0.0);
            // minoff (spec 15.2 item 5): no effect on the latch; a set input rising inside a
            // window after a reset logs the warning lt:adev:PWMLATCH:minoff_unverified
            minoff = nonneg("minoff")?.unwrap_or(0.0);
            // duty (spec 15.2 item 6): the source check is in clock_set_breaks
            if let Some(d) = get("duty") {
                if !(d > 0.0 && d <= 1.0) {
                    return Err(decline(
                        id,
                        "lt:adev:PWMLATCH:duty",
                        "PWMLATCH duty outside (0, 1]: not measured", // spec 15.2 item 6
                    ));
                }
                duty = d;
            }
            // cycles (with or without nobreak, measured on chip H and 9 corpus carriers, LT)
            // at most that many breaks skipped in a row; nobreak without cycles has no
            // effect (spec 15.2 item 3: LTspice breaks at every falling set input from every
            // measured source class)
            width = u32::from(get("cycles").is_some());
            // forceon (spec 15.2 item 1): a rising set input sets the latch
            // also while the comparator trips
            if get("forceon").is_some() {
                off = super::logic::PWM_FORCEON;
            }
            // fullduty (spec 15.2 item 4): a falling set input never resets (100 % duty), with or
            // without nobreak; with cycles it is unmeasured (chip V/LTC78xx carriers) and refused
            if get("fullduty").is_some() {
                if get("cycles").is_some() {
                    return Err(decline(
                        id,
                        "lt:adev:PWMLATCH:fullduty",
                        "PWMLATCH fullduty with cycles: not measured", // spec 15.2
                    ));
                }
                width = PWM_FULLDUTY;
            }
            if let Some(n) = get("cycles") {
                // an integer above PWM_N_MAX (vendor `cycles=1G`) saturates: the latch behaves
                // the same until it has skipped PWM_N_MAX breaks in a row, where the run
                // declines (pwm_cap); above 2^31 - 1 LTspice is not measured
                if n < 1.0 || n != n.trunc() || n > f64::from(i32::MAX) {
                    return Err(decline(
                        id,
                        "lt:adev:value:cycles",
                        "PWMLATCH cycles must be an integer in [1, 2^31 - 1]",
                    ));
                }
                pwm_cap = n > f64::from(super::logic::PWM_N_MAX);
                cycles = if pwm_cap {
                    super::logic::PWM_N_MAX
                } else {
                    n as u32
                };
            }
            mask_of(&[0]) | pin::PWM_CMP
        }
        Kind::ExtOsc => {
            let (m, o, f, hi, lo) = extosc_cfg(id, t, &get, table.take(), mid)?;
            osc = Some(o);
            force = f;
            (thr, thr_lo) = (hi, lo);
            m
        }
        Kind::Timer => {
            // spec 17.1: n1 go, n2 the wait divisor, n3 the on-phase trip, n4 run; n5
            // unmeasured; tied n1/n4 read as on
            unused(&[4], "TIMER pin n5 is unmeasured")?;
            let (m, tc, f) = timer_cfg(id, t, &get, mid)?;
            timer = Some(tc);
            force = f;
            m
        }
        Kind::PhaseDet => {
            // n3 = enable (tied to com: enabled; probes adev2 pd_iout, pd_en, pd_en2)
            unused(&[3, 4], "PHASEDET pins n4, n5 are unmeasured")?;
            unused(&[5], "PHASEDET n6: unmeasured")?; // spec 4.6
            mask_of(&[0, 1, 2])
        }
    };
    // tripdt (spec 5.4): bounds the step across an input crossing that switches the output
    // (gates, SCHMITT, DFLOP, SRFLOP, PHASEDET; probes ltadev t06/t14, adev2 tf_*); COUNTER
    // accepts it without any effect on the steps (tf_counter)
    // spec 5.4 "Implicit slewing outputs": without tripdt, an
    // implicit (Td = 0) device with a slewing output brackets its switching crossings to
    // min(Trise, Tfall). A step across such a crossing flips the output inside Newton, and the
    // clamped driver drives the pin by up to Isrc·h/Cs (1e5 V on a 0.5 ms step) through every
    // downstream logic state; with multi-stable analog state behind it (a round()-quantised
    // counter, chip W) Newton can converge to another basin, which no LTE test sees.
    // spec 5.4.2: its band bound (5.4.1) follows the edge in progress
    // (Trise or Tfall) and holds only while the output is in transition (group.rs).
    // same section: also with a given tripdt the bracket is
    // min(tripdt, Trise, Tfall); before, tripdt = 1 switched the bracketing off and the counter
    // of tests/decks/guards/newton_jump_counter counted 1 (LTspice 8, whose steps at the edges
    // do not depend on tripdt >= the slew time: probes p1). The edge rule stays
    // with the implicit tripdt (`tripdt_implicit`: none given).
    // same section: COUNTER too. LTspice ignores its tripdt (so do
    // we), but a slewing COUNTER brackets its rising CLK crossings to min(Trise, Tfall) like the
    // other types: unbracketed, its edges came one step late (2 us at tstop 8 ms; LTspice 7 us,
    // 0.2 us-maxstep references 0.17 us; probes q1/q3).
    let tripdt_implicit = kind != Kind::Counter && tripdt == 0.0 && td_used == 0.0 && slew;
    // spec 5.4.1: the band of a slewing output steps by the given
    // tripdt, not by the bracket below (min(tripdt, Trise, Tfall), Td); probes slowprof/tbprobe.py
    // l/m: Tfall 20 us, tripdt 1 us -> LTspice 1 us band steps, the bracket gave 10 ns (1600
    // points per edge). COUNTER (LTspice ignores its tripdt) keeps the bracket.
    let band_dt = if kind != Kind::Counter { tripdt } else { 0.0 };
    let tripdt = match kind {
        Kind::Counter if !slew => 0.0,
        Kind::Counter => fs_spec::fmin(trise, tfall),
        _ if td_used == 0.0 && slew => {
            let s = fs_spec::fmin(trise, tfall);
            if tripdt == 0.0 {
                s
            } else {
                fs_spec::fmin(tripdt, s)
            }
        }
        _ => tripdt,
    };
    // spec 5.4 "Implicit step stages": the same for a step-stage
    // output (no Trise/Tfall), whose flip inside Newton moves the pin at once whatever the step;
    // with no time scale of its own the bracket is STEP_BRACKET_REL · tstop (set in the plan,
    // which knows tstop). tests/decks/guards/newton_jump_counter with step stages counted 24
    // (LTspice 8, tiny-step references of both engines 8; probes p1-p3).
    // same section: every type, also COUNTER (rising CLK),
    // PWMLATCH (set and comparator crossings) and PHASEDET (the crossings that change the pump
    // direction; its current output switches at once inside Newton like a step stage). Without
    // it their events came one step late: COUNTER/PWMLATCH 1.5-2 us at tstop 8 ms (references
    // 0.05-0.19 us), and a PHASEDET pump charged 19 % too little at 10 kHz (LTspice 5.6 %;
    // probes q1/q3).
    let step_bracket = td_used == 0.0 && !slew;
    // ic (spec 7.1, probes adev2 ic_*): the value reads as a bit `ic > Ref` (strict; Ref as
    // given or (Vhigh+Vlow)/2, also for SCHMITT, whose trip points use Ref
    // only as the default of Vt). Gates then compare
    // that bit, as the number 1 or 0, with Ref once more (ic_gates: ic = 5 with Vhigh = 5 gives
    // a low OP output, ic = -2 with Ref = -1 a high one).
    let icv = get("ic");
    let dl0 = (if icv.unwrap_or(0.0) > reference {
        1.0
    } else {
        0.0
    }) > reference;
    let ic = match icv {
        None => Ic::None,
        Some(v) => {
            let b = v > reference;
            match kind {
                Kind::Buf | Kind::And | Kind::Or | Kind::Xor => {
                    Ic::Out((if b { 1.0 } else { 0.0 }) > reference)
                }
                Kind::Schmitt => Ic::Out(b),
                Kind::DFlop | Kind::SrFlop => Ic::State(b),
                // TIMER (spec 17.4): ic=0 is the OP rule, ic=1 starts with the minoff wait
                // (chip P/chip Q probes p1/b*); other values are unmeasured
                Kind::Timer if v == 0.0 => Ic::None,
                Kind::Timer if v == 1.0 => Ic::TimerWait,
                // EXTOSC (spec 16.6): ic=0 is the OP rule of 16.4
                Kind::ExtOsc if v == 0.0 => Ic::None,
                // ic=1: no effect at an OP, with the oscillator disabled there (LT
                // 17.2.4 startup carriers) or enabled
                // without an OP (uic) the run declines (group diagnostics,
                // `lt:adev:EXTOSC:ic`)
                Kind::ExtOsc if v == 1.0 => Ic::OscIc1,
                // PWMLATCH (spec 15.5): ic=1 has no effect at an OP
                // (the 3 LT-ok carriers PASS, with and without nobreak); without an OP
                // (uic) it is unmeasured and the run declines (`lt:adev:PWMLATCH:ic`)
                Kind::PwmLatch if v == 1.0 => Ic::OscIc1,
                Kind::Counter | Kind::PhaseDet | Kind::PwmLatch | Kind::ExtOsc | Kind::Timer => {
                    return Err(decline(
                        id,
                        format!("lt:adev:{}:ic", ty.to_ascii_uppercase()),
                        "ic on this type: unmeasured",
                    ));
                }
            }
        }
    };
    // spec 4.3 toggle: a DFLOP whose D pin is the node of its own n6, with Td = 0 and the step
    // stage, samples D as the pre-edge state (probes b2diag L1/L10 vs L6: node identity, not the
    // voltage; with Td > 0 the voltage and the rule agree, L12/L13); D is then not read
    let toggle_shape = kind == Kind::DFlop && conn(0) && conn(5) && t[0] == t[5] && td_used == 0.0;
    if toggle_shape && matches!(stage, StageCfg::Norton { .. }) {
        return Err(decline(
            id,
            "lt:adev:combo:isrc-toggle",
            "DFLOP toggle (D on its own n6) with Isrc/Isink: unmeasured", // spec 4.3, 6.4
        ));
    }
    let toggle = toggle_shape && matches!(stage, StageCfg::Step { .. });
    let mask = if toggle { mask & !pin::D } else { mask };
    // COUNTER `div1clk` (spec 4.5): while N = 1, n7 follows the CLK level (it is low without the
    // key); no effect for another N (probe ltcards/ad_div1clk). The other pins are not measured.
    let div1clk = kind == Kind::Counter
        && get("div1clk").is_some_and(|v| v != 0.0)
        && (cycles == 1 || cyc_prog.is_some());
    if div1clk && (conn(1) || conn(3) || conn(4) || conn(5) || get("duty").is_some()) {
        return Err(decline(
            id,
            "lt:adev:param:div1clk",
            "COUNTER div1clk with cycles = 1 (or a run-time cycles) and duty or a pin other than \
             n1 and n7: not measured", // spec 4.5
        ));
    }
    // spec 4.3: the same node identity with the slewing
    // stage reads D from n6's reaction-free trajectory (probes p3/p5/p8)
    let dpred = kind == Kind::DFlop
        && conn(0)
        && conn(5)
        && t[0] == t[5]
        && td_used == 0.0
        && matches!(stage, StageCfg::Slew { .. });
    let outs = [conn(6).then_some(t[6]), conn(5).then_some(t[5])];
    // COUNTER `pseudo=P` (spec 4.5): only n5 differs, and it does not depend on N; the state then
    // counts the clock edges (N = 2^30), so the other outputs must be unused
    let pseudo = match get("pseudo") {
        Some(p) if kind == Kind::Counter => {
            let p = p.round();
            if !(1.0..=CYC_MAX).contains(&p) {
                return Err(decline(
                    id,
                    "lt:adev:value:pseudo",
                    "COUNTER pseudo must round to an integer in [1, 2^30]",
                ));
            }
            if conn(3) || conn(5) || conn(6) || cyc_prog.is_some() || clk_prog.is_some() {
                return Err(decline(
                    id,
                    "lt:adev:param:pseudo",
                    "COUNTER pseudo with another connected output than n5, or with a run-time \
                     cycles or clkoffset", // spec 4.5
                ));
            }
            cycles = CYC_MAX as u32;
            (width, off) = counter_phases(cycles, None, None);
            // without Iout the n5 current is 0 (LTspice 17.2.4)
            Some((p as u32, get("iout").unwrap_or(0.0)))
        }
        _ => None,
    };
    let iouts = if kind == Kind::Counter {
        [conn(3).then_some(t[3]), conn(4).then_some(t[4])]
    } else {
        [None, None]
    };
    Ok(Cfg {
        inst: id,
        logic: Logic {
            kind,
            mask,
            cycles,
            width,
            off,
            toggle: toggle || div1clk,
        },
        force,
        inp,
        neg,
        com,
        thr,
        thr_lo,
        minon,
        minoff,
        td: td_used,
        tripdt,
        tripdt_implicit,
        dpred,
        clk_unm: false,
        duty,
        band_dt,
        step_bracket,
        ic,
        dl0,
        vhigh,
        vlow,
        stage,
        outs,
        pwm_cap,
        iouts,
        pseudo,
        osc,
        timer,
        off_prog,
        cyc_prog,
        cmp_prog: (slope_prog.is_some() || verr_prog.is_some()).then_some(CmpProg {
            slope: slope_prog,
            verr: verr_prog,
        }),
        clk_prog,
    })
}

/// TIMER (spec 17): the read mask (forced bits included), the constants and the forced bits.
/// Spec 15.2.3 (clock-set latch): a PWMLATCH with `nobreak cycles=N` whose set input n1 is the Q
/// output (n7) of a TIMER or an EXTOSC ignores `nobreak` and `cycles`: a falling S resets it at
/// every clock (LTspice: six TIMER-fed models end the on-phase at the TIMER's `maxon` every cycle,
/// also with the reset comparator held off; the EXTOSC-fed chip X and chip Y break at every
/// falling clock with the comparator held off). `nobreak` without `cycles` has no effect for any
/// source (decided in `resolve`; the COUNTER-fed chip Z breaks at every falling clock). The same
/// through one AND gate with such a clock operand (ADP2302). Static, so decided at plan
/// time; latches with `cycles` set from any other source keep them. A COUNTER-fed latch with
/// `cycles = N` keeps `nobreak` but breaks at every N-th falling S instead of the (N+1)-th
/// (LTspice: chip AA in dropout, `cycles = 10`, one off-pulse every 10 clocks; N = 1 is the plain
/// clock-set rule); through one AND gate a COUNTER clock acts the same (LTspice: the chip AB
/// topology in dropout, `cycles = 10`, one off-pulse every 10 clocks), from either
/// COUNTER output: the chip AC topology gates one channel from n7 and the other from the
/// inverted n6, and both break every 10 clocks.
/// `fullduty` overrides the rule (spec 15.2 item 4; LTspice: the EXTOSC-fed chip J in dropout
/// holds its gate on for every clock): an EXTOSC-fed `fullduty` latch never breaks; a TIMER- or
/// COUNTER-fed one is unmeasured and refused with `lt:adev:PWMLATCH:fullduty`. `fullduty` looks at
/// the direct clock source only (a gated clock with `fullduty` keeps the plain `fullduty`
/// behaviour). Returns the number of latches changed.
/// Spec 15.3: a PWMLATCH `EAclk=<word>` (accepted by [`resolve`]) has no effect only
/// in the measured form: the word names an EXTOSC instance of the latch's own scope (fs-front
/// stores the word as `<prefix><word>`, so it equals that instance's name, ASCII
/// case-insensitive) whose output n7 is the latch's set input n1. Every other target is refused
/// with `lt:adev:PWMLATCH:eaclk`. `cfgs[k]` belongs to `insts[cfgs[k].inst]`.
pub fn eaclk_sources(cfgs: &[Cfg], insts: &[Instance]) -> Result<(), Decline> {
    for c in cfgs.iter().filter(|c| c.logic.kind == Kind::PwmLatch) {
        let me = &insts[c.inst as usize];
        let Some(word) = me.params.iter().find_map(|p| match &p.value {
            Value::Str(s) if p.key.as_str() == "eaclk" => Some(s.as_str()),
            _ => None,
        }) else {
            continue;
        };
        let ok = cfgs.iter().any(|o| {
            o.logic.kind == Kind::ExtOsc
                && o.outs[0] == Some(c.inp[0])
                && insts[o.inst as usize].name.eq_ignore_ascii_case(word)
        });
        if !ok {
            return Err(decline(
                c.inst,
                "lt:adev:PWMLATCH:eaclk",
                "PWMLATCH EAclk names no EXTOSC whose output is the set input n1: not measured", // spec 15.3
            ));
        }
    }
    Ok(())
}

pub fn clock_set_breaks(cfgs: &mut [Cfg]) -> Result<usize, Decline> {
    let qs = |kind: Kind| -> Vec<UnknownId> {
        cfgs.iter()
            .filter(|c| c.logic.kind == kind)
            .filter_map(|c| c.outs[0])
            .collect()
    };
    let (timer, osc, counter) = (qs(Kind::Timer), qs(Kind::ExtOsc), qs(Kind::Counter));
    // spec 15.10 item 4: the SCHMITT-fed class (chip H) is measured with the generic
    // count; any other A-device output as the set source is not
    let schmitt = qs(Kind::Schmitt);
    let adev_out: Vec<UnknownId> = cfgs
        .iter()
        .flat_map(|c| c.outs.iter().flatten().copied())
        .collect();
    // Either COUNTER output (Q n7 or the inverted n6) as an AND operand: the chip AC topology
    // gates one channel's set from n7 and the other's from n6, and LTspice breaks both every
    // `cycles` clocks. A latch set directly from n6 is not covered (unmeasured).
    let counter_any: Vec<UnknownId> = cfgs
        .iter()
        .filter(|c| c.logic.kind == Kind::Counter)
        .flat_map(|c| c.outs.iter().flatten().copied())
        .collect();
    // An AND gate's Q (n7) with a clock among its operands passes the clock on (ADP2302: the
    // EXTOSC clock ANDed with the skip comparator breaks at every falling clock in LTspice).
    // One gate level only, and only AND: the measured case. A gate with a TIMER or EXTOSC operand
    // counts as an always-breaking clock, else one with a COUNTER operand as a COUNTER clock.
    let (mut gated_always, mut gated_counter) = (vec![], vec![]);
    for c in cfgs.iter().filter(|c| c.logic.kind == Kind::And) {
        let Some(q) = c.outs[0] else { continue };
        let ops: Vec<_> = (0..5)
            .filter(|&i| c.logic.mask & (1 << i) != 0)
            .map(|i| c.inp[i])
            .collect();
        if ops.iter().any(|x| timer.contains(x) || osc.contains(x)) {
            gated_always.push(q);
        } else if ops.iter().any(|x| counter_any.contains(x)) {
            gated_counter.push(q);
        }
    }
    // spec 15.2 item 6: EXTOSC clocks with their discharge ratio `duty/(1-duty)`
    let osc_ratio: Vec<(UnknownId, f64)> = cfgs
        .iter()
        .filter(|c| c.logic.kind == Kind::ExtOsc)
        .filter_map(|c| Some((c.outs[0]?, c.osc.as_ref()?.ratio)))
        .collect();
    let mut n = 0;
    for c in cfgs.iter_mut() {
        if c.logic.kind != Kind::PwmLatch {
            continue;
        }
        let set = c.inp[0];
        // `duty` (spec 15.2 item 6): measured only where the clock-set rule ends every on-phase
        // at the clock's own duty end, no later than the `duty` instant (no effect there); any
        // other latch with `duty` stays refused
        if c.duty > 0.0 {
            let r = c.duty / (1.0 - c.duty);
            let covered = c.logic.width != PWM_FULLDUTY
                && osc_ratio.iter().any(|&(q, ratio)| q == set && r >= ratio);
            if !covered {
                return Err(decline(
                    c.inst,
                    "lt:adev:PWMLATCH:duty",
                    "PWMLATCH duty: measured only on a latch set directly from an EXTOSC n7 \
                     whose own duty is not larger", // spec 15.2 item 6
                ));
            }
        }
        if c.logic.width == 0 {
            continue;
        }
        if c.logic.width == PWM_FULLDUTY {
            if timer.contains(&set) || counter.contains(&set) {
                return Err(decline(
                    c.inst,
                    "lt:adev:PWMLATCH:fullduty",
                    "PWMLATCH fullduty set from a TIMER or COUNTER: not measured", // spec 15.2
                ));
            }
            continue;
        }
        if timer.contains(&set)
            || osc.contains(&set)
            || gated_always.contains(&set)
            || (c.logic.cycles <= 1 && counter.contains(&set))
            || (c.logic.cycles <= 1 && gated_counter.contains(&set))
        {
            c.logic.width = 0;
            c.logic.cycles = 0;
            n += 1;
        } else if counter.contains(&set) || gated_counter.contains(&set) {
            // COUNTER-fed with `cycles = N` (N >= 2), directly or through one AND gate: the N-th
            // falling S resets, i.e. N - 1 skips (chip AA dropout probe: a break every 10 clocks
            // at `cycles = 10`, where the SCHMITT-fed chip H breaks every 11; the AND-gated
            // Chip AB topology also every 10; `cycles = 1` above breaks every clock).
            c.logic.cycles -= 1;
            n += 1;
        } else if c.logic.cycles > 0 && adev_out.contains(&set) && !schmitt.contains(&set) {
            // spec 15.10 item 4: unmeasured clock source, the generic count stays and
            // every skipped break is reported (result-neutral notice)
            c.clk_unm = true;
        }
    }
    Ok(n)
}

fn timer_cfg(
    id: InstId,
    t: &[UnknownId],
    get: &dyn Fn(&str) -> Option<f64>,
    vt_default: f64,
) -> Result<(u8, TimerCfg, u8), Decline> {
    let com = t[7];
    let bad = |k: &str, msg: &str| decline(id, format!("lt:adev:TIMER:{k}"), msg.to_string());
    let pos = |k: &str| match get(k) {
        Some(v) if v > 0.0 => Ok(v),
        Some(_) => Err(bad(k, "TIMER phase time <= 0: unmeasured")),
        None => Err(bad(
            k,
            "TIMER without this phase time: default not measured", // spec 17.3
        )),
    };
    let minoff = pos("minoff")?;
    let minon = match get("minon") {
        Some(v) if v < 0.0 => return Err(bad("minon", "TIMER minon < 0: unmeasured")),
        v => v.unwrap_or(0.0),
    };
    // spec 17.3: a missing maxon is no limit (measured to 20 ms); the n6 ramp needs one
    let (maxon, maxon_unmeasured) = match get("maxon") {
        None if t[5] == com => (f64::INFINITY, true),
        None => {
            return Err(bad(
                "maxon",
                "TIMER n6 ramp without maxon: unmeasured", // spec 17.3
            ));
        }
        Some(_) => (pos("maxon")?, false),
    };
    // spec 17.2: the n6 ramp (-1 .. +1) is measured with the default levels only
    for k in ["vhigh", "vlow"] {
        if t[5] != com && get(k).is_some() {
            return Err(bad(
                k,
                "TIMER n6 ramp with non-default output levels: unmeasured", // spec 17.2
            ));
        }
    }
    let band = |vt: f64, vh: Option<f64>, k: &str| match vh {
        Some(h) if h < 0.0 => Err(bad(k, "TIMER hysteresis < 0: unmeasured")),
        h => {
            let h = h.unwrap_or(0.0);
            Ok((vt + h, vt - h))
        }
    };
    let go = if t[0] != com {
        // spec 17.3: an absent Vtgo / Vt is the input threshold default (Vhigh+Vlow)/2
        let vt = get("vtgo").unwrap_or(vt_default);
        Some(band(vt, get("vhgo"), "vhgo")?)
    } else {
        None
    };
    let run = if t[3] != com {
        let vt = get("vt").unwrap_or(vt_default);
        let (hi, lo) = band(vt, get("vh"), "vh")?;
        Some((hi, lo, get("invburst").is_some()))
    } else if get("invburst").is_some() {
        return Err(bad(
            "invburst",
            "TIMER invburst with n4 tied to com: unmeasured", // spec 17.3
        ));
    } else {
        None
    };
    let (mut mask, mut force) = (0u8, 0u8);
    if go.is_some() {
        mask |= pin::TMR_GO_ON | pin::TMR_GO_OFF;
    } else {
        force |= pin::TMR_GO_ON;
    }
    if run.is_some() {
        mask |= pin::TMR_RUN_ON | pin::TMR_RUN_OFF;
    } else {
        force |= pin::TMR_RUN_ON;
    }
    let (n2, n3) = (t[1] != com, t[2] != com);
    // spec 17.3: Td delays Q (inertial, 5.2); measured with n2 and n6 tied to com only
    if get("td").is_some_and(|v| v > 0.0) {
        if n2 {
            return Err(bad(
                "td-n2",
                "TIMER Td with the n2 wait divisor: unmeasured", // spec 17.3
            ));
        }
        if t[5] != com {
            return Err(bad(
                "td-n6",
                "TIMER Td with the n6 ramp: unmeasured", // spec 17.3
            ));
        }
    }
    if n3 {
        mask |= pin::TMR_TRIP;
    }
    let tc = TimerCfg {
        go,
        run,
        maxon,
        maxon_unmeasured,
        minoff,
        minon,
        blank: if get("nobreak").is_some() { 0.0 } else { minon },
        n2,
        n3,
    };
    Ok((mask | force, tc, force))
}

/// EXTOSC (spec 16): the analog constants, the read mask, the forced bits and the ramp trip
/// points `(Vtcap+Vhcap, Vtcap-Vhcap)`. Pins: n1 the ramp node, n2 the charge-current input, n3
/// the multiplier, n4 run, n5 go; a pin tied to com is not part of the device (n3: `m = 1`; n4,
/// n5: on). Every combination the probes do not cover is refused with its own key.
#[allow(clippy::type_complexity)]
fn extosc_cfg(
    id: InstId,
    t: &[UnknownId],
    get: &dyn Fn(&str) -> Option<f64>,
    table: Option<Vec<f64>>,
    vt_default: f64,
) -> Result<(u8, OscCfg, u8, f64, f64), Decline> {
    let com = t[7];
    let conn = |k: usize| t[k] != com;
    let need = |k: &str| {
        get(k).ok_or_else(|| {
            decline(
                id,
                format!("lt:adev:EXTOSC:{k}"),
                format!("EXTOSC without {k}: default not measured"), // spec 16.6
            )
        })
    };
    let bad = |k: &str, msg: &str| decline(id, format!("lt:adev:EXTOSC:{k}"), msg.to_string());
    if !conn(0) {
        return Err(bad("pin1", "EXTOSC with its ramp node n1 tied to com"));
    }
    // distinct analog pins (a shared node between n1, n2, n3 is unmeasured)
    for (a, b) in [(0, 1), (0, 2), (1, 2)] {
        if conn(a) && conn(b) && t[a] == t[b] {
            return Err(bad(
                "pins",
                "EXTOSC with two of n1, n2, n3 on one node: unmeasured",
            ));
        }
    }
    // defaults measured with both keys absent (spec 16.6); only one of them given is unmeasured
    let (vtcap, vhcap) = match (get("vtcap"), get("vhcap")) {
        (None, None) => (OSC_VTCAP, OSC_VHCAP),
        _ => (need("vtcap")?, need("vhcap")?),
    };
    if !(vhcap > 0.0) {
        return Err(bad("vhcap", "EXTOSC needs Vhcap > 0"));
    }
    let duty = get("duty").unwrap_or(OSC_DUTY);
    if !(duty > 0.0 && duty < 1.0) {
        return Err(bad("duty", "EXTOSC duty outside (0, 1): unmeasured"));
    }
    // Idischarge alone (spec 16.6): the net discharge current; the charge current is the
    // one that gives it under the duty law of 16.2, `Ic = Idischarge·(1-duty)/duty`
    let (icharge, ikey) = match (get("icharge"), get("idischarge")) {
        (i, None) => (i, "icharge"),
        (None, Some(d)) => (Some(d * (1.0 - duty) / duty), "idischarge"),
        (Some(_), Some(_)) => {
            return Err(bad(
                "idischarge-icharge",
                "EXTOSC with Icharge and Idischarge: unmeasured",
            ));
        }
    };
    let (n2, vextres) = match (icharge, conn(1)) {
        (Some(i), false) => {
            if !(i >= 0.0) {
                return Err(bad(ikey, "EXTOSC charge current < 0: unmeasured"));
            }
            (None, 0.0)
        }
        (Some(_), true) => {
            return Err(bad(
                &format!("{ikey}-n2"),
                "EXTOSC with Icharge/Idischarge and n2 connected: unmeasured",
            ));
        }
        (None, true) => (Some(t[1]), get("vextres").unwrap_or(OSC_VEXTRES)),
        (None, false) => {
            return Err(bad(
                "n2",
                "EXTOSC without Icharge and with n2 tied to com: unmeasured",
            ));
        }
    };
    let n3 = conn(2).then_some(t[2]);
    let table = match table {
        // a table with n3 tied is ignored, m = 1 (spec 16.6: the encrypted carriers agree
        // with LTspice with m = 1 and not with m = table(0))
        None => Vec::new(),
        Some(_) if n3.is_none() => Vec::new(),
        Some(v) => {
            if v.len() < 2 || v.len() % 2 != 0 {
                return Err(bad("table", "EXTOSC table needs (x, y) pairs"));
            }
            let pts: Vec<(f64, f64)> = v.chunks(2).map(|c| (c[0], c[1])).collect();
            if pts.windows(2).any(|w| !(w[1].0 > w[0].0)) {
                return Err(bad("table", "EXTOSC table x values must increase"));
            }
            pts
        }
    };
    let inv = get("invburst").is_some();
    // spec 16.6: `Ref` has no effect where every connected threshold input (n4 run: Vt,
    // n5 go: Vtgo) has its own value [M carriers]; whether LTspice reads `Ref` as the default of
    // an absent Vt/Vtgo is unmeasured: refused
    if get("ref").is_some()
        && ((conn(3) && get("vt").is_none()) || (conn(4) && get("vtgo").is_none()))
    {
        return Err(bad(
            "ref-default",
            "EXTOSC Ref with n4 or n5 connected and its Vt/Vtgo absent: unmeasured", // spec 16.6
        ));
    }
    let run = if conn(3) {
        // spec 16.4: an absent Vt / Vtgo is the input threshold default (Vhigh+Vlow)/2
        let vt = get("vt").unwrap_or(vt_default);
        let vh = get("vh").unwrap_or(0.0);
        if vh < 0.0 {
            return Err(bad("vh", "EXTOSC Vh < 0: unmeasured"));
        }
        Some((vt + vh, vt - vh, inv))
    } else {
        None
    };
    let go = if conn(4) {
        let vt = get("vtgo").unwrap_or(vt_default);
        let vh = get("vhgo").unwrap_or(0.0);
        if vh < 0.0 {
            return Err(bad("vhgo", "EXTOSC Vhgo < 0: unmeasured"));
        }
        Some((vt + vh, vt - vh))
    } else {
        None
    };
    let mut mask = pin::OSC_HI | pin::OSC_LO;
    let mut force = 0;
    if run.is_some() {
        mask |= pin::OSC_RUN_ON | pin::OSC_RUN_OFF;
    } else {
        force |= pin::OSC_RUN_ON;
    }
    if go.is_some() {
        mask |= pin::OSC_GO_ON | pin::OSC_GO_OFF;
    } else {
        force |= pin::OSC_GO_ON;
    }
    let o = OscCfg {
        ratio: duty / (1.0 - duty),
        icharge,
        n2,
        vextres,
        n3,
        table,
        run,
        go,
    };
    Ok((mask | force, o, force, vtcap + vhcap, vtcap - vhcap))
}

#[cfg(test)]
mod extosc_tests {
    use super::extosc_cfg;

    /// n1 = 1, n6 = 2, the rest tied to com = 0; `n2`/`n3` connect node 3/4.
    fn cfg(
        keys: &[(&str, f64)],
        n2: bool,
        n3: bool,
        table: Option<Vec<f64>>,
    ) -> Result<super::OscCfg, String> {
        let t = [
            1,
            if n2 { 3 } else { 0 },
            if n3 { 4 } else { 0 },
            0,
            0,
            2,
            0,
            0,
        ];
        let get = |k: &str| keys.iter().find(|x| x.0 == k).map(|x| x.1);
        // the production threshold default (Vhigh+Vlow)/2
        let mid = (get("vhigh").unwrap_or(1.0) + get("vlow").unwrap_or(0.0)) / 2.0;
        extosc_cfg(7, &t, &get, table, mid)
            .map(|r| r.1)
            .map_err(|d| d.key)
    }

    /// (spec 16.6): Idischarge alone sets `Ic = Idischarge·(1-duty)/duty`.
    #[test]
    fn idischarge_sets_the_charge_current() {
        for duty in [0.5, 0.8, 0.93] {
            let c = cfg(&[("duty", duty), ("idischarge", 28e-6)], false, false, None).unwrap();
            assert_eq!(c.icharge, Some(28e-6 * (1.0 - duty) / duty), "duty {duty}");
        }
        let key = |k: &[(&str, f64)], n2| cfg(k, n2, false, None).unwrap_err();
        assert_eq!(
            key(&[("icharge", 1e-6), ("idischarge", 1e-6)], false),
            "lt:adev:EXTOSC:idischarge-icharge"
        );
        assert_eq!(
            key(&[("idischarge", 1e-6)], true),
            "lt:adev:EXTOSC:idischarge-n2"
        );
        assert_eq!(
            key(&[("idischarge", -1e-6)], false),
            "lt:adev:EXTOSC:idischarge"
        );
        assert_eq!(key(&[("icharge", 1e-6)], true), "lt:adev:EXTOSC:icharge-n2");
    }

    /// (spec 16.6): a table with n3 tied is ignored (m = 1); with n3 connected it is kept.
    #[test]
    fn table_with_n3_tied_is_ignored() {
        let ich = [("icharge", 1e-6)];
        let tbl = || Some(vec![0.0, 2.0, 1.0, 3.0]);
        assert!(cfg(&ich, false, false, tbl()).unwrap().table.is_empty());
        assert_eq!(
            cfg(&ich, false, true, tbl()).unwrap().table,
            vec![(0.0, 2.0), (1.0, 3.0)]
        );
    }
}

#[cfg(test)]
mod off_prog_tests {
    use super::{OFF_MAX, OffOp, OffProg, counter_phases, cycles_of};

    /// (spec 4.5): N = round(cycles) halves away from zero, in [1, 2^30]; phases of N.
    #[test]
    fn cycles_round_halves_away_and_bound() {
        for (v, want) in [
            (1.0, Some(1)),
            (2.4, Some(2)),
            (2.5, Some(3)),
            (2.6, Some(3)),
            (3.5, Some(4)),
            (0.5, Some(1)),
            (0.49, None),
            (0.0, None),
            (-1.0, None),
            (f64::NAN, None),
            (f64::INFINITY, None),
            (1_073_741_824.0, Some(1 << 30)),
            (1_073_741_825.0, None),
        ] {
            assert_eq!(cycles_of(v), want, "v={v}");
        }
        assert_eq!(counter_phases(4, None, None), (2, 2));
        assert_eq!(counter_phases(3, None, None), (1, 1));
        assert_eq!(counter_phases(5, Some(0.5), Some(-1.5)), (3, 3));
        assert_eq!(counter_phases(4, Some(1.5), Some(0.5)), (4, 1));
        assert_eq!(counter_phases(4, Some(-1.0), None), (0, 2));
    }

    fn prog(ops: &[OffOp]) -> OffProg {
        OffProg { ops: ops.to_vec() }
    }

    /// round(v) mod N, halves away from zero (as a constant offset; spec 4.5).
    #[test]
    fn off_rounds_halves_away_from_zero_and_wraps() {
        let p = prog(&[OffOp::X(0)]);
        for (v, n, want) in [
            (0.0, 4, 0),
            (0.4, 4, 0),
            (0.5, 4, 1),
            (1.5, 4, 2),
            (2.5, 4, 3),
            (2.6, 4, 3),
            (4.0, 4, 0),
            (5.0, 4, 1),
            (-0.4, 4, 0),
            (-0.5, 4, 3),
            (-1.0, 4, 3),
            (-1.5, 4, 2),
            (7.0, 1, 0),
            (13.0, 5, 3),
        ] {
            assert_eq!(p.off(&[v], n), want, "v={v} N={n}");
        }
    }

    /// The tree order of the operands is kept (a - b, a / b), negation applies in place.
    #[test]
    fn eval_keeps_operand_order() {
        let x = [2.0, 3.0];
        let sub = prog(&[OffOp::Const(5.0), OffOp::X(0), OffOp::Sub]);
        assert_eq!(sub.eval(&x), 3.0);
        let div = prog(&[OffOp::X(1), OffOp::X(0), OffOp::Div]);
        assert_eq!(div.eval(&x), 1.5);
        let e = prog(&[
            OffOp::X(0),
            OffOp::Neg,
            OffOp::X(1),
            OffOp::Const(4.0),
            OffOp::Mul,
            OffOp::Add,
        ]);
        assert_eq!(e.eval(&x), 10.0);
    }

    /// NaN reads as 0; +-inf and huge values clamp to +-OFF_MAX (1e15 = 2^15 5^15).
    #[test]
    fn off_clamps_nan_and_huge_values() {
        let p = prog(&[OffOp::X(0)]);
        assert_eq!(p.off(&[f64::NAN], 4), 0);
        assert_eq!(p.off(&[f64::INFINITY], 4), 0);
        assert_eq!(p.off(&[1e300], 7), 6);
        assert_eq!(p.off(&[f64::NEG_INFINITY], 3), 2);
        assert_eq!(p.off(&[-1e300], 3), 2);
        let div0 = prog(&[OffOp::Const(1.0), OffOp::X(0), OffOp::Div]);
        assert_eq!(div0.off(&[0.0], 7), (OFF_MAX as i64).rem_euclid(7) as u32);
        let nan = prog(&[OffOp::X(0), OffOp::X(0), OffOp::Div]);
        assert_eq!(nan.off(&[0.0], 5), 0);
    }
}
