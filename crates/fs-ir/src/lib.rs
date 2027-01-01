//! Circuit IR. Plain data, serde-serializable, independent of tiers.
//!
//! Changes are additive (new enum variants, new fields with defaults, new optional
//! sections).
//!
//! Numbering and order rules (normative):
//! - [`UnknownId`] 0 is ground. Then netlist nodes in order of first appearance in the flattened
//!   netlist (top level first, then subcircuit instances depth-first in instance order). Then the
//!   **branch** unknowns of voltage-defined elements (V, L, E, H, voltage-type behavioral,
//!   Laplace with voltage output, ...) in instance order, so `I(V1)` and `.save I(...)` resolve
//!   in the IR.
//! - Device-internal unknowns that depend on parameters (diode `rs`, MOS `rd`/`rs`, A-device
//!   slewing nodes, ...) are NOT in the IR: devices allocate them at S1 through the planner,
//!   appended after the IR unknowns, named `<instance>#<role>`.
//! - Instances are in canonical order = flattened netlist order. The spec's summation and
//!   tie-breaking rules refer to this order.
//!
//! Precise rules as implemented by fs-front (clarifications, no change of the above):
//! - Flattened netlist order: the elements of a scope in card order (X cards skipped), then the
//!   subcircuit instances of that scope in X-card order, each flattened recursively. Synthetic
//!   instances of parasitic expansion follow their element.
//! - Netlist nodes ([`UnknownKind::Node`]) are numbered by first appearance among the terminals
//!   of that instance list; nodes that only appear on an X line or in an expression are not
//!   unknowns (an expression-only node is a front-end error). Then the [`UnknownKind::Internal`]
//!   nodes of parasitic expansion (`<element>#n1`, ...) by first appearance, then the branch
//!   unknowns (named `i(<instance>)`) in instance order: Vsource, Inductor, FluxInductor, Vcvs,
//!   Ccvs, BehavioralV, CapRser, and Laplace with `output = "v"`.
//! - Names are lower case; subcircuit contents are prefixed with the instance path (`x1.x2.r5`,
//!   node `x1.n3`); ground is `0` (also written `gnd`); `.global` nodes (and `$G_` nodes in
//!   PSpice-dialect files) are not prefixed. Subcircuit-local models get the instance prefix.
//!
//! Parameter keywords emitted by fs-front (the element value is always `value`):
//! - Resistor/Capacitor/Inductor: `value`, plus given card parameters (`tc` as a
//!   [`Value::List`], `ic`, ...). Inductor `rser` is kept as a parameter (absent = the device's
//!   1 mOhm default; explicit 0 = none). BehavioralR `r`, ChargeCap `q`, FluxInductor `flux`
//!   (expressions in [`Leaf::X`]).
//! - BehavioralV `v`, BehavioralI `i` (always [`Value::Expr`]), plus B-source options
//!   (`ic`, `rpar`, `cpar`, `tripdv`, `tripdt`); `btrip` = 1 marks the forms under the LTspice
//!   trip step rule (B `V=`/`I=`, E/G `VALUE=`, E/G `TABLE {x} =`, E/G and F/H `POLY(n)`).
//! - Vcvs/Vccs/Cccs/Ccvs: `value` = gain. Mutual: `k`. Laplace: `output` = `"v"`/`"i"`.
//! - Diode, switches, semiconductors: positional area as `area`, `off`/`on` flags as 1.0, and
//!   the given `key=value` parameters. LtADevice: `type` (lower-case string) plus parameters.
//! - LtMachine (`.machine` blocks): `tripdt`, `state`, `rule`, `output` (see
//!   [`InstKind::LtMachine`]); named `<prefix>@machine<k>` (k-th block of its scope, from 1).
//! - Isource `load` = 1.0 when given. `m` and `temp` go to [`Instance::m`]/[`Instance::temp`].

pub mod expr;
pub mod files;
pub mod fx;
pub mod hash;
pub mod hbfile;
pub mod heat;
pub mod istr;
pub mod output;
pub mod pcm;
pub mod rnd;
pub mod transtate;

pub use expr::{ExprId, ExprNode, ExprPool, Leaf, Op};
pub use istr::IStr;

/// The product (release) version: in `.raw` headers, the `.log` program line and the files
/// of a saved `.tran` state, which only the same version reads. It is NOT this crate's
/// `CARGO_PKG_VERSION`: a release may bump only the user-facing crates (fs-cli, fs-py) and keep the
/// engine crates' versions, so the PGO profiles of the previous release still match (v1.0.3). Bump
/// it with fs-cli and fs-py: neither builds when they disagree.
pub const PRODUCT_VERSION: &str = "1.3.0";

use serde::{Deserialize, Serialize};

pub type UnknownId = u32;
pub type InstId = u32;
pub type ModelId = u32;
pub type FileId = u32;

/// Ground.
pub const GROUND: UnknownId = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UnknownKind {
    Ground,
    /// A netlist node (voltage unknown; vntol in the convergence test).
    Node,
    /// A synthetic node from parasitic expansion (voltage unknown).
    Internal,
    /// A branch current (abstol in the convergence test).
    Branch,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Unknown {
    /// LTspice-style flattened name, lower case (`x1.n3`; branches `i(v1)`-style names are
    /// derived by the output layer from the owning instance).
    pub name: IStr,
    pub kind: UnknownKind,
}

/// Device kinds. New kinds are appended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InstKind {
    Resistor,
    Capacitor,
    /// `C ... Q=f(x)`: charge-defined capacitor; `x` is the branch voltage (Leaf::X).
    ChargeCap,
    Inductor,
    /// `L ... Flux=f(x)`; `x` is the branch current.
    FluxInductor,
    /// K: params `k`, coupled inductors in `controls`.
    Mutual,
    Vsource,
    Isource,
    Vcvs,
    Vccs,
    /// F: controlling source in `controls[0]`.
    Cccs,
    /// H: controlling source in `controls[0]`.
    Ccvs,
    /// B `V=` and E `VALUE=`/`TABLE=`/`POLY` (voltage output, has a branch): param `v` = Expr.
    BehavioralV,
    /// B `I=` and G `VALUE=`/`TABLE=`/`POLY`: param `i` = Expr.
    BehavioralI,
    /// B `R=` / R with a run-time expression: param `r` = Expr.
    BehavioralR,
    /// E/G `LAPLACE=`; see [`Instance::laplace`].
    Laplace,
    Diode,
    IdealDiode,
    /// LTspice SW (voltage-controlled).
    LtSwitch,
    /// LTspice CSW (current-controlled; controlling source in `controls[0]`).
    LtCSwitch,
    /// PSpice VSWITCH.
    PSwitch,
    /// PSpice ISWITCH.
    PCSwitch,
    Vdmos,
    Mos1,
    Mos2,
    Mos3,
    Bsim3,
    /// BSIM4 4.6.1 (LTspice LEVEL=14/54).
    Bsim4,
    Bjt,
    Jfet,
    /// LTspice `Z` with a NIGBT / PIGBT model: collector, gate, emitter.
    Igbt,
    TLine,
    /// LTspice A-device: 8 terminals (in1..in5, inverted out, out, common), param `type` = Str.
    LtADevice,
    /// A logic part with analog pins (SIMPLIS `!D`). Terminals:
    /// outputs, reference, inputs. Params: `type` = Str (`and`, `clkdff`, ...), `outputs`, `th`,
    /// `hystwd`, `vol`, `voh`, `rout`, `ic`, `delay`, and when they hold `neg` (negative logic),
    /// `low` (clock falls, enable is low), `diff` (comparator: one input between two nodes).
    SxLogic,
    /// LTspice `.machine` state machine. Terminals:
    /// one `(n+, n-)` pair per `.output` in card order (`n-` = ground for a single node). Params
    /// in card order: `tripdt` (Num, only when given); one `state` = `List[Str(name),
    /// Num(value)]` per `.state` (the first is the initial state); one `rule` =
    /// `List[Num(from), Num(to), Expr(condition)]` per `.rule` (state indices, `from` = -1 for
    /// `*`); one `output` = `Expr` per `.output`. In these expressions [`Leaf::X`] is the
    /// machine's state value.
    LtMachine,
    /// A Verilog-A module instance (`N`/`X` element whose `.model` type names a module of a
    /// `.hdl` file). Terminals = module ports in header order; `model` is
    /// the `.model` card (its type name = module name); params are instance overrides.
    Va,
    /// A linear capacitor with series resistance as one branch (default; `.options fs_crser=0` opts out)
    /// terminals (a, b), a branch unknown `i(<name>)` (current a -> b), params
    /// `value` (C), `rser` (nonzero) and the capacitor's own (`ic`, `tc`, `temp`, ...). Rpar and
    /// Cpar stay synthetic siblings; with Lser the R/L/C chain is kept.
    CapRser,
    /// `W` with `N=`: lossy coupled line from R, L, G, C per metre. Terminals a1..aN aref
    /// b1..bN bref; params `l` (m) and, when given, `causal` = Str("rg"). `model` (type `w`) has
    /// `n` and either the constants `lo co ro go rs gd` (lower triangles, row by row) or a table:
    /// `f` (Hz) and `r l g c`, the lower triangles of all rows one after the other.
    LossyLine,
    /// `X` whose name is a `.snp` card: an S-parameter file as an N-port. Terminals: always
    /// N pairs `p1+ p1- p2+ p2- ..`, whatever form the card has (N nodes: every `-` is ground;
    /// N+1: every `-` is the last node). Param `snp` = Num(index into [`Circuit::snps`]).
    SParam,
    /// `X` with the name of an `.ibis` card: one buffer of an IBIS file. Terminals pad (at
    /// the die), in, en, rx, supply, ground; an unused pin is ground. `model` (type `ibis`) has
    /// `data` = [`Value::Table`], the numbers of `fs_ibis::element::Element::encode`; params
    /// `vlogic` (V, `in` and `en` switch at half of it, `rx` gives 0 or `vlogic`) and `rx` = 1.0
    /// when that pin is used. The package is made of synthetic R, L, C.
    Ibis,
    /// LTspice's `O`: the lossy line of a `.model .. LTRA`, the same element as
    /// [`InstKind::LossyLine`] with N = 1. Terminals p1 n1 p2 n2; param `l` (m) from the model;
    /// `model` (type `ltra`) has `n` = 1 and `lo co ro go` (`lo` = 0: RC or RG line). Noiseless and
    /// with the current names of the `T` line, as in LTspice.
    Ltra,
    /// A digital part of a SIMetrix file with numbered pins.
    /// Terminals: reference (ground without one), outputs, inputs. Params `type` = Str (`d_and`,
    /// ..), `outs` (how many outputs), `ref` (1: it has a reference pin) and those of its model.
    SxDigital,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Value {
    /// Folded exactly in binary64 with LTspice semantics and fs-libm.
    Num(f64),
    Str(String),
    /// Run-time expression (depends on unknowns, time, ...).
    Expr(ExprId),
    /// Comma lists such as `tc=a,b`.
    List(Vec<Value>),
    /// Many numbers, shared by all circuits of a run that use them.
    Table(Table),
}

/// The numbers of a [`Value::Table`].
#[derive(Clone, Debug, PartialEq)]
pub struct Table(pub std::sync::Arc<[f64]>);

impl Serialize for Table {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0[..].serialize(s)
    }
}

impl<'de> Deserialize<'de> for Table {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Table, D::Error> {
        Ok(Table(Vec::<f64>::deserialize(d)?.into()))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Param {
    /// Canonical lower-case keyword.
    pub key: IStr,
    pub value: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SrcLoc {
    pub file: FileId,
    pub line: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Instance {
    /// Flattened LTspice-style name, lower case (`x1.r5`).
    pub name: IStr,
    pub kind: InstKind,
    /// Terminals in the element's netlist order.
    pub terminals: Vec<UnknownId>,
    /// Branch unknown for voltage-defined elements.
    pub branch: Option<UnknownId>,
    pub model: Option<ModelId>,
    /// GIVEN parameters in card order, after `.param` evaluation; devices resolve them by keyword
    /// with their own defaults. The element value (R, C, L, gain, ...) has key
    /// `value`.
    pub params: Vec<Param>,
    /// Other instances this one reads: controlling V source of F/H/W, coupled inductors of K.
    pub controls: Vec<InstId>,
    /// Independent source waveform (V, I).
    pub source: Option<Source>,
    pub laplace: Option<Laplace>,
    /// Multiplier `m` (default 1).
    pub m: f64,
    /// Instance temperature if given (`temp=`), else the circuit temperature applies.
    pub temp: Option<f64>,
    pub flags: InstFlags,
    pub loc: Option<SrcLoc>,
}

/// Whether a flattened name is of something inside a subcircuit (`x1.r5`): it starts with the path
/// of an X line. The dot of `r_a.b` is a letter of the name.
pub fn inside(name: &str) -> bool {
    name.starts_with(['x', 'X']) && name.contains('.')
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstFlags {
    /// Created by parasitic expansion (`<element>#<role>`).
    pub synthetic: bool,
    /// Its branch current is read by F/H/W, an `I()` in an expression, or a K (G8 rule).
    pub sensed_i: bool,
    /// SIMPLIS `IDLE_IN_POP=YES`: this source holds its value of t = 0 in a `.pop` and in the
    /// `.ac` around it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub idle_in_pop: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Model {
    pub name: String,
    /// Lower-case model type as written (`d`, `sw`, `csw`, `vswitch`, `nmos`, `pmos`, `vdmos`,
    /// `npn`, `res`, ...), after AKO resolution.
    pub type_name: String,
    /// GIVEN model parameters in card order (after AKO inheritance and binning).
    pub params: Vec<Param>,
    pub loc: Option<SrcLoc>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Source {
    /// DC value (`DC v` or a bare value).
    pub dc: Option<f64>,
    /// AC magnitude and phase (degrees).
    pub ac: Option<(f64, f64)>,
    pub wave: Option<Wave>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WaveKind {
    Pulse,
    Sin,
    Exp,
    Sffm,
    Pwl,
    /// The stimulus of an LTspice `@` FRA device: `args` is the encoded segment schedule
    /// (fs-spec `fra::Schedule::encode`).
    Fra,
    /// The `TONE(...)` words of a source, a sum of sines from t = 0: `args` is the mean value, then
    /// peak value, frequency (Hz) and phase (degrees) of each.
    Tones,
    /// `wavefile=`: the samples of a sound file, `Wave::samples`. `args`: samples per second,
    /// their number, the channel (from 0) and a checksum of the file in two parts.
    File,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wave {
    pub kind: WaveKind,
    /// Coefficients as written, count = given count, NOT padded (defaults that depend on
    /// tstep/tstop are applied by fs-spec::wave). For PWL: empty (see `pwl`).
    pub args: Vec<f64>,
    /// LTspice Ncycles for PULSE/SIN.
    pub ncycles: Option<f64>,
    /// PWL points with absolute times (relative `+t` resolved by the front end). `Tones`: per tone
    /// the carrier and the distance from it (0: the carrier itself), which their sum in `args`
    /// loses beside a large carrier.
    pub pwl: Vec<(f64, f64)>,
    pub pwl_repeat: Option<PwlRepeat>,
    /// Of `File`; not in the JSON (`args` stands for it).
    #[serde(skip)]
    pub samples: Option<pcm::Samples>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum PwlRepeat {
    Forever,
    Times(u32),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Laplace {
    /// Input expression.
    pub input: ExprId,
    /// H(s) = num(s)/den(s), ascending powers of s (empty when `h` is set).
    pub num: Vec<f64>,
    pub den: Vec<f64>,
    /// A non-rational H(s) (`sqrt(s)`, `exp(-s*T)`, ...), evaluated directly at s = jω in
    /// `.ac` and at s = 0 for the operating point; declined in `.tran`. `None` for rational H.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h: Option<HExpr>,
}

/// A transfer function of `s` with constant (parameter-folded) coefficients.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum HExpr {
    K(f64),
    S,
    Neg(Box<HExpr>),
    Bin(HBin, Box<HExpr>, Box<HExpr>),
    Fn(HFn, Box<HExpr>),
    /// A `FREQ` table: rows of frequency (Hz, rising), size (dB) and phase (degrees).
    Table(Vec<[f64; 3]>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HBin {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
}

/// Functions of a complex argument (principal branches).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HFn {
    Sqrt,
    Exp,
    /// natural logarithm (`ln`, `log`)
    Ln,
    Log10,
    Sin,
    Cos,
    Sinh,
    Cosh,
    Tanh,
}

impl HExpr {
    /// Every constant, mutably (structure hashing zeroes them).
    pub fn consts_mut(&mut self, f: &mut dyn FnMut(&mut f64)) {
        match self {
            HExpr::K(x) => f(x),
            HExpr::S => {}
            HExpr::Table(rows) => rows.iter_mut().flatten().for_each(f),
            HExpr::Neg(a) | HExpr::Fn(_, a) => a.consts_mut(f),
            HExpr::Bin(_, a, b) => {
                a.consts_mut(f);
                b.consts_mut(f);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Method {
    /// LTspice default: trap stepping + output smoothing.
    ModTrap,
    Trap,
    Gear,
}

/// `.tran ... steady`: end the run at its steady state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SteadyStop {
    #[default]
    Off,
    /// `steady wait`: keep only the last periods (as a `tstart` found by the run).
    Window,
    /// `steady nodiscard`: keep every row.
    All,
    /// `steady jump`: as `Window`, the settled state computed where that is possible.
    Jump,
}

impl SteadyStop {
    /// `steady` without a further word.
    pub const PLAIN: SteadyStop = SteadyStop::Jump;

    pub fn is_off(&self) -> bool {
        *self == SteadyStop::Off
    }
}

/// `.pop`: the settled state of a switching circuit, from trigger to trigger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pop {
    /// The trigger: the voltage of this node passes `level`, upwards or downwards.
    pub node: String,
    pub level: f64,
    pub rise: bool,
    /// The longest time from one trigger to the next, s.
    pub maxperiod: f64,
    /// A state changes by at most this part of itself over a period.
    pub tol: f64,
    /// Corrections at most.
    pub passes: u32,
    /// Periods to write; 0: the deck has a `.tran`.
    pub cycles: u32,
    /// The start of the search is that of `.tran ... uic`.
    pub uic: bool,
    /// Without a settled state: 0 stop, -1 run 100 `maxperiod`, else run for this time.
    pub onfail: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Analysis {
    Tran {
        tstep: f64,
        tstop: f64,
        tstart: f64,
        tmax: Option<f64>,
        uic: bool,
        startup: bool,
        #[serde(default, skip_serializing_if = "SteadyStop::is_off")]
        steady: SteadyStop,
    },
    Op,
    Ac {
        sweep: Sweep,
        points: f64,
        fstart: f64,
        fstop: f64,
        /// `.ac list f1 f2 ...` frequencies as written (`sweep == List`). Additive.
        #[serde(default)]
        list: Vec<f64>,
        /// `.ac ... hb`: on the solution of the deck's `.hb` card, which then follows in
        /// [`Circuit::analyses`], instead of the operating point.
        #[serde(default, skip_serializing_if = "is_false")]
        hb: bool,
    },
    Dc {
        /// Nested sweeps, outermost first.
        sweeps: Vec<DcSweep>,
    },
    Noise {
        output: String,
        input: String,
        sweep: Sweep,
        points: f64,
        fstart: f64,
        fstop: f64,
        /// `.noise ... list f1 f2 ...` frequencies as written (`sweep == List`). Additive.
        #[serde(default)]
        list: Vec<f64>,
        /// `.noise ... hb [k]`: on the solution of the deck's `.hb` card, as `.ac ... hb`;
        /// the sideband of the input source (empty: 0).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hb: Option<Vec<i32>>,
    },
    Tf {
        output: String,
        input: String,
    },
    /// `.hb f1 [f2 ...] [order=n[,n..]] [maxorder=n] [oversample=n[,n..]] [wave[=time]]`
    /// harmonic balance; the lists are as given (empty: defaults).
    Hb {
        tones: Vec<f64>,
        order: Vec<u32>,
        maxorder: Option<u32>,
        oversample: Vec<u32>,
        /// Also the settled waveform over this time (0: one common period of the tones).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wave: Option<f64>,
        /// `osc=V(a[,b])`: an oscillator. The tone is where the search for its frequency begins,
        /// the voltage is the one whose fundamental has phase 0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        osc: Option<String>,
    },
}

/// Most points of a `.hb ... wave` waveform.
const HB_WAVE_POINTS: f64 = 200_000.0;

/// The slowest tone's period times the least number up to 1000 that makes every tone whole.
fn common_period(tones: &[f64]) -> Option<f64> {
    let low = (tones.iter().copied()).fold(f64::INFINITY, |a, b| if a < b { a } else { b });
    // (rounding only, the rule of the set of lines: tones that are two there are two here)
    let whole = |x: f64| (x - x.round()).abs() <= 16.0 * f64::EPSILON * x;
    let n = (1..=1000).find(|&n| tones.iter().all(|f| whole(f / low * f64::from(n))))?;
    Some(f64::from(n) / low)
}

impl Analysis {
    /// `.hb`: the order of every tone, defaults filled in (one tone 15, several 7); a list of
    /// one value holds for every tone, a list of another length is an error (`None`).
    pub fn hb_orders(&self) -> Option<Vec<u32>> {
        let Analysis::Hb { tones, order, .. } = self else {
            return None;
        };
        match (order.len(), tones.len()) {
            (0, n) => Some(vec![if n == 1 { 15 } else { 7 }; n]),
            (1, n) => Some(vec![order[0]; n]),
            (l, n) if l == n => Some(order.clone()),
            _ => None,
        }
    }

    /// `.hb ... wave`: the time and the number of steps of the waveform, at least 8 per period
    /// of the highest line and 256; `None` without `wave`.
    pub fn hb_wave(&self) -> Option<Result<(f64, usize), String>> {
        let Analysis::Hb { tones, wave, .. } = self else {
            return None;
        };
        let given = (*wave)?;
        let time = if given > 0.0 && given.is_finite() {
            given
        } else {
            match common_period(tones) {
                Some(t) => t,
                None => {
                    return Some(Err(
                        "the tones have no common period within 1000 of the lowest one; give the \
                         time of the waveform: wave=<time>"
                            .into(),
                    ));
                }
            }
        };
        let steps = (8.0 * time * self.hb_range()?.1).ceil();
        if steps > HB_WAVE_POINTS {
            return Some(Err(format!(
                "a waveform over {time:e} s needs {steps:.0} points, more than {HB_WAVE_POINTS}; \
                 give a shorter one: wave=<time>"
            )));
        }
        Some(Ok((time, (steps as usize).max(256))))
    }

    /// `.hb`: the common period of the tones, `None` if it is longer than 1000 of the lowest one.
    pub fn hb_period(&self) -> Option<f64> {
        match self {
            Analysis::Hb { tones, .. } => common_period(tones),
            _ => None,
        }
    }

    /// `.hb ... osc=`: this card with the frequency that was found; any other card as it is.
    pub fn hb_found(&self, f: Option<f64>) -> Analysis {
        let mut a = self.clone();
        if let (
            Analysis::Hb {
                tones,
                osc: Some(_),
                ..
            },
            Some(f),
        ) = (&mut a, f)
        {
            *tones = vec![f];
        }
        a
    }

    /// `.hb`: the lowest tone and a bound of the highest product (Hz).
    pub fn hb_range(&self) -> Option<(f64, f64)> {
        let Analysis::Hb {
            tones, maxorder, ..
        } = self
        else {
            return None;
        };
        let orders = self.hb_orders()?;
        let big = |a: f64, b: f64| if a > b { a } else { b };
        let single = (tones.iter().zip(&orders)).map(|(f, &o)| f * f64::from(o));
        let single = single.fold(0.0, big);
        let top = tones.iter().copied().fold(0.0, big);
        let mixed = match maxorder.or(orders.iter().copied().max()) {
            Some(m) if tones.len() > 1 => top * f64::from(m),
            _ => 0.0,
        };
        let low = (tones.iter().copied()).fold(f64::INFINITY, |a, b| if a < b { a } else { b });
        Some((low, big(single, mixed)))
    }
}

fn is_false(v: &bool) -> bool {
    !v
}

impl Analysis {
    /// `.ac ... hb`, `.noise ... hb`: a small signal on the solution of the deck's `.hb` card.
    pub fn on_hb(&self) -> bool {
        matches!(
            self,
            Analysis::Ac { hb: true, .. } | Analysis::Noise { hb: Some(_), .. }
        )
    }
}

/// `.ac ... hb`, `.noise ... hb`: the largest frequency the sidebands lie above the swept one
/// (0 without `hb`).
pub fn sideband_shift(analyses: &[Analysis]) -> f64 {
    if !analyses.iter().any(Analysis::on_hb) {
        return 0.0;
    }
    (analyses.iter().find_map(Analysis::hb_range)).map_or(0.0, |r| r.1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sweep {
    Lin,
    Oct,
    Dec,
    List,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DcSweep {
    /// Lower-case source name, or `temp` for a temperature sweep.
    pub source: String,
    pub start: f64,
    pub stop: f64,
    /// Increment (`lin`), or points per decade/octave (`dec`/`oct`).
    pub step: f64,
    /// Sweep type (`.dc [lin|oct|dec] ...`). Additive.
    #[serde(default)]
    pub kind: DcKind,
    /// The values of a `list` level (`kind == List`; `start`/`stop` are its first and last
    /// value, `step` is 0). Additive.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub list: Vec<f64>,
}

/// `.dc` sweep type. Additive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DcKind {
    /// No type word (linear; the raw file has no `linear` flag).
    #[default]
    Plain,
    /// `lin` given (linear; raw flag `linear`).
    Lin,
    Oct,
    Dec,
    /// `list v1 v2 ...` (values in `DcSweep::list`, strictly ascending; raw flag `linear`)
    /// Additive.
    List,
}

/// Options the spec reads; `None` = not given (defaults: fs_spec::defaults).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Options {
    pub reltol: Option<f64>,
    pub abstol: Option<f64>,
    pub vntol: Option<f64>,
    pub chgtol: Option<f64>,
    pub trtol: Option<f64>,
    pub gmin: Option<f64>,
    pub gshunt: Option<f64>,
    pub cshunt: Option<f64>,
    pub pivrel: Option<f64>,
    pub pivtol: Option<f64>,
    pub itl1: Option<u32>,
    pub itl4: Option<u32>,
    pub maxstep: Option<f64>,
    pub method: Option<Method>,
    pub maxord: Option<u32>,
    pub plotwinsize: Option<u32>,
    pub noopiter: bool,
    pub gminsteps: Option<i32>,
    pub srcsteps: Option<i32>,
    pub tnom: Option<f64>,
    /// Everything else, verbatim (lower-case name). A non-default value of an option the engine
    /// does not understand is a decline.
    pub other: Vec<Param>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SaveItem {
    V(UnknownId),
    /// Current through an instance (branch or device current).
    I(InstId),
    /// Current into a subcircuit instance through one of its ports, `Ix(U1:p)`: index into
    /// [`Circuit::ports`].
    Port(u32),
    /// One terminal current of a multi-terminal device, `.save Id(M1)`: the instance and
    /// LTspice's probe name (`"Id"`, `"Ig"`, `"Ib"`, `"Is"`, `"Ic"`, `"Ie"`, `"Ia"`)
    Term(InstId, String),
    /// `.print V(*)`: every top-level node voltage LTspice writes by default (no subcircuit
    /// internals; a deck whose top-level devices have internal nodes is declined, plan; probes devprobe/print_w_vstar,
    /// _m_vstar).
    AllV,
    /// `.print I(*)`: every current of a top-level element (all terminal currents of a
    /// multi-terminal device, `Is(Q1)` included) and every port current of a top-level
    /// subcircuit instance (probe devprobe/print_w_istar)
    AllI,
    /// `.save V(q*)`: the internal nodes of top-level devices whose name (`q1#base`) matches the lower-case
    /// pattern; the nodes that match are [`SaveItem::V`].
    LikeV(String),
}

/// `name` matches the lowercase glob `pat` (`*` = any run of characters, the rest literal).
pub fn glob_match(pat: &str, name: &str) -> bool {
    let (p, n) = (pat.as_bytes(), name.as_bytes());
    let (mut i, mut j) = (0, 0);
    let mut back: Option<(usize, usize)> = None;
    while j < n.len() {
        if i < p.len() && p[i] == b'*' {
            back = Some((i, j));
            i += 1;
        } else if i < p.len() && p[i] == n[j] {
            i += 1;
            j += 1;
        } else if let Some((bi, bj)) = back {
            back = Some((bi, bj + 1));
            i = bi + 1;
            j = bj + 1;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == b'*')
}

/// Whether [`glob_match`] can hold for a name that starts with `start`.
pub fn glob_may(pat: &str, start: &str) -> bool {
    let head = pat.split('*').next().unwrap_or("");
    head.starts_with(start) || start.starts_with(head)
}

/// LTspice's terminal currents of a multi-terminal device kind, in its column order
/// (probes devprobe/of3_*): what `.save I(M1)` saves and which `.save Id(M1)`-style kinds name a
/// column. Empty for two-terminal elements (their one current is `I(..)`).
pub fn term_currents(kind: InstKind) -> &'static [&'static str] {
    match kind {
        InstKind::Mos1 | InstKind::Mos2 | InstKind::Mos3 | InstKind::Bsim3 | InstKind::Bsim4 => {
            &["Id", "Ig", "Ib", "Is"]
        }
        InstKind::Vdmos | InstKind::Jfet => &["Id", "Ig", "Is"],
        InstKind::Igbt => &["Ic", "Ig", "Ie"],
        InstKind::Bjt => &["Ic", "Ib", "Is", "Ie"],
        InstKind::TLine | InstKind::Ltra => &["Ia", "Ib", "Ic", "Id"],
        // the A-device com current, then n7 and n6 (each written by LTspice only when the pin
        // is not on com; probes devprobe/adp_*)
        InstKind::LtADevice => &["I8", "I7", "I6"],
        // the current into the k-th node (the two reference nodes have no column)
        InstKind::LossyLine => line_currents(),
        // the current into the k-th port (terminal 2 k - 2)
        InstKind::SParam => line_currents(),
        // into pad, rx, supply and ground by position; `in` and `en` carry no current
        InstKind::Ibis => &["I1", "I4", "I5", "I6"],
        _ => &[],
    }
}

/// Most names of [`line_currents`], and so most ports of a file. A Touchstone file with more would have
/// more than 5 GB (four points of 10,000 x 10,000 values).
pub const MOST_CURRENTS: usize = 10_000;

/// Current names `I1`, `I2`, .. of [`InstKind::LossyLine`] by terminal position and of
/// [`InstKind::SParam`] by port.
pub fn line_currents() -> &'static [&'static str] {
    static NAMES: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
        let name = |k: usize| &*Box::leak(format!("I{k}").into_boxed_str());
        (1..=MOST_CURRENTS).map(name).collect()
    });
    &NAMES
}

/// One port of a subcircuit (X) instance (`Ix`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubcktPort {
    /// Lower-case instance path as the flattened names' prefix without the dot (`xu1`,
    /// `xu1.x2`).
    pub inst: String,
    /// Lower-case formal port name of the subcircuit definition (`out`).
    pub port: String,
    /// The node the port connects to (the outer net); `None` when that net is no unknown
    /// (nothing but X lines connect to it), 0 for ground.
    pub node: Option<UnknownId>,
    /// The (instance, terminal position) pairs written as this port inside the instance,
    /// nested instances included: the terminals whose current is the port's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terms: Vec<(InstId, u32)>,
}

/// `.meas` card, carried as text; fs-out parses and evaluates it (port of meas.py).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeasCard {
    pub text: String,
    pub loc: Option<SrcLoc>,
}

/// `.four <freq> [Nharmonics] [Nperiods] <trace> ...` (LTspice: Fourier analysis of the end of
/// the transient run, printed into the log; fs-out computes and formats it). Additive.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FourCard {
    /// Fundamental frequency (Hz), > 0.
    pub freq: f64,
    /// Harmonics printed, the fundamental included (LTspice default 9; a given 0 means 9).
    pub nharm: u32,
    /// Periods analysed as given: >= 1, 0 (= 1) or negative (= the whole run).
    pub nperiods: i64,
    /// LTspice prints nothing for this card (a non-integer `Nperiods` such as `2.5` or `1.0`),
    /// only the card's blank line.
    pub ignored: bool,
    pub traces: Vec<FourTrace>,
    pub loc: Option<SrcLoc>,
}

/// One `.four` trace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FourTrace {
    /// LTspice's spelling: `V`/`I` upper case, the argument lower case (`V(out,b)`,
    /// `I(vswitch)`); text after the closing parenthesis is dropped like LTspice does.
    pub text: String,
    /// `I(<independent V source with a SIN waveform>)`: the SIN phase argument in degrees
    /// (0 when not given). LTspice then prints a power factor.
    pub sin_phase: Option<f64>,
}

/// The `.step` point this circuit belongs to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StepPoint {
    /// Index in the step set (0 when there is no `.step`).
    pub index: u32,
    /// Swept names and values for this point, outermost first (`temp` for `.step temp`).
    pub values: Vec<(String, f64)>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Circuit {
    pub title: String,
    pub files: Vec<String>,
    pub unknowns: Vec<Unknown>,
    pub instances: Vec<Instance>,
    pub models: Vec<Model>,
    /// `.hdl` Verilog-A source files (resolved paths, card order).
    #[serde(default)]
    pub hdl: Vec<String>,
    pub exprs: ExprPool,
    /// From the front end: at most one, the analysis LTspice runs (`.op` next to another
    /// analysis is dropped; two others are an error).
    pub analyses: Vec<Analysis>,
    pub options: Options,
    /// `.ic`: unknown (node voltage or branch current) and value.
    pub ic: Vec<(UnknownId, f64)>,
    pub nodeset: Vec<(UnknownId, f64)>,
    /// Circuit temperature (`.temp`), default 27.
    pub temp: f64,
    /// Resolved `.save` set; empty = save everything.
    pub saves: Vec<SaveItem>,
    pub meas: Vec<MeasCard>,
    pub step: StepPoint,
    /// Top-level `.param` values at this step point (parameter semantics, exact doubles), in
    /// card order, for `.meas` PARAM and `{}` substitution (fs-out). Parameters that do not
    /// evaluate to a number are omitted. Additive.
    #[serde(default)]
    pub params: Vec<(String, f64)>,
    /// Top-level `.func` definitions, in card order, for `.meas`. Additive.
    #[serde(default)]
    pub funcs: Vec<FuncDef>,
    /// `.four` cards in card order (fs-out). Additive (`.four`).
    #[serde(default)]
    pub fours: Vec<FourCard>,
    /// `.print hb` cards: the items of each table of lines in the log (not serialized when
    /// empty, so the IR hashes of other circuits are unchanged).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hb_tables: Vec<Vec<String>>,
    /// `.print parts`: the elements of the table of mean values (names in lower case, `*` and `?`
    /// stand for any characters); their columns are written even where `.save` leaves them out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
    /// `.hb ... save`: write the settled spectrum ([`hbfile`]).
    #[serde(default, skip_serializing_if = "is_false")]
    pub hb_save: bool,
    /// `.hb ... start=<file>`: the spectra it starts from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hb_start: Option<std::sync::Arc<hbfile::HbFile>>,
    /// `.tran ... start=`: the saved state it goes on from, shared by all variants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tran_start: Option<std::sync::Arc<transtate::TranState>>,
    /// `.pop`: the transient (and the `.ac`) starts from the settled state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pop: Option<Pop>,
    /// `.tran ... save`: the states it keeps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tran_save: Option<transtate::TranSave>,
    /// `.savebias` cards (all of the deck at every `.step` point).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub savebias: Vec<files::SaveBias>,
    /// `.wave` cards (all of the deck at every `.step` point); their columns are written even
    /// where `.save` leaves them out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waves: Vec<files::WaveOut>,
    /// `.dc`: the first point of the sweep is solved but not written (no row: neither in the
    /// raw file nor for `.meas`). Set by the front end on the outer points of a nested `.dc`
    /// after the first, under LTspice's plotwinsize rule (fs-front `nested_dc_drop`).
    /// Additive.
    #[serde(default)]
    pub dc_drop_first: bool,
    /// Every subcircuit instance's ports in flattening order (instances depth-first in X-card
    /// order, ports in definition order), for `Ix(U1:p)` (not
    /// serialized when empty, so the IR hashes of circuits without X instances are unchanged).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<SubcktPort>,
    /// Pads and ground pins of IBIS parts whose package or termination has elements at the same
    /// pin: `inst` the part, `port` its current (`I1`, `I6`), `terms` everything at that pin, the
    /// part itself included. `I1(X1)` is the sum of their currents. Not serialized when
    /// empty, so the IR hashes of other circuits are unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<SubcktPort>,
    /// The instances in LTspice's netlist order (subcircuit contents in place of their X line),
    /// for the output column order; empty when it equals the instance order
    /// (not serialized when empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub out_order: Vec<InstId>,
    /// LTspice `@` FRA devices of a `.fra` analysis, in card order (not serialized when
    /// empty, so the IR hashes of other circuits are unchanged).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fras: Vec<FraDev>,
    /// `.loopgain` probes of an `.ac` analysis, in card order (not serialized when
    /// empty, so the IR hashes of other circuits are unchanged).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loopgains: Vec<LoopGain>,
    /// `.tran ... uic` start values implied by `.ic`: the internal nodes of a
    /// capacitor's Rser/Lser chain take the `.ic` value of the capacitor's first terminal, so
    /// the capacitor starts at its `.ic` voltage as in LTspice 17.2.4. Applied before `ic`
    /// (an explicit `.ic` wins); unused without `uic`. Not serialized when empty, so the IR
    /// hashes of other circuits are unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ic_implied: Vec<(UnknownId, f64)>,
    /// Network-parameter requests of the `.ac` run, in card order. Not serialized when
    /// empty, so the IR hashes of other circuits are unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nets: Vec<NetSpec>,
    /// Network-parameter columns named on `.save` (lower case). Empty: all of them without a
    /// `.save` card, none with one ([`Circuit::saves`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub net_saves: Vec<String>,
    /// The `.snp` cards that elements of this circuit use ([`InstKind::SParam`]), in the order of
    /// their first use. Not serialized when empty, so the IR hashes of other circuits are unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snps: Vec<SnpBlock>,
    /// `.heat` cards. Not serialized when empty, so the IR hashes of other circuits are unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub heats: Vec<heat::Heat>,
}

/// One `.snp <name> <file> [dc=..] [active=0|1] [maxerr=..]` card: the data of an [`InstKind::SParam`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnpBlock {
    /// Name of the card, lower case.
    pub name: String,
    /// File name as written, for messages.
    pub file: String,
    /// Shared by all cards, step points and workers that use the file: one address = one content.
    pub data: std::sync::Arc<SnpData>,
    pub dc: SnpDc,
    /// The part may have gain: `active=` of the card, else [`SnpCheck::active`]. `false`: singular
    /// values above 1 are errors of the data.
    pub active: bool,
    /// `maxerr=`: the `.tran` model may miss the data by this much. Not serialized without it, so
    /// the IR hashes of other decks are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_error: Option<f64>,
    /// `active=` stands on the card.
    #[serde(default)]
    pub active_given: bool,
}

/// The content of a Touchstone file as S parameters (fs-sparam's reader; every value is finite).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SnpData {
    /// Frequencies, Hz, rising, the first may be 0.
    pub f: Vec<f64>,
    /// Reference resistance per port, ohm; its length is the number of ports.
    pub z0: Vec<f64>,
    /// `(re, im)` of S, `[(k * n + row) * n + column]`.
    pub s: Vec<(f64, f64)>,
    /// The noise block of a two-port; empty when the file has none.
    pub noise: Vec<SnpNoise>,
    /// What the reader had to assume or ignored, for the log.
    pub notices: Vec<String>,
    /// What may be wrong in the file, for the log and the terminal. Not serialized when empty, as `model`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub check: SnpCheck,
    /// The bytes of a model file (`.fsmodel`, `fs_sparam::stored`): then `f` and `s` are samples of it.
    /// Not serialized when empty, so the IR hashes of other circuits are unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model: Vec<u8>,
    /// Why [`SnpCheck::active`] is what it is; empty for data without gain.
    #[serde(default)]
    pub gain: String,
    /// Models made from the data; not part of its value.
    #[serde(skip)]
    pub fits: SnpFits,
}

/// A store for what a device kind computes from a file (opaque here), so that everyone who shares
/// the data shares the result. It never counts as content: not serialized, equal to every other
/// one, empty in a copy.
#[derive(Default)]
pub struct SnpFits(std::sync::Mutex<Vec<(Vec<u64>, FitSlot)>>);

type FitSlot = std::sync::Arc<std::sync::OnceLock<std::sync::Arc<dyn std::any::Any + Send + Sync>>>;

impl SnpFits {
    /// The result for `key`; the first caller computes it, others wait. `make` must be a function of
    /// the data and of `key`, and one key belongs to one type.
    pub fn get<T: Send + Sync + 'static>(
        &self,
        key: Vec<u64>,
        make: impl FnOnce() -> T,
    ) -> std::sync::Arc<T> {
        let r = self
            .slot(key)
            .get_or_init(|| std::sync::Arc::new(make()))
            .clone();
        r.downcast().expect("one type per key")
    }

    fn slot(&self, key: Vec<u64>) -> FitSlot {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match all.iter().find(|(k, _)| *k == key) {
            Some((_, s)) => s.clone(),
            None => {
                all.push((key, FitSlot::default()));
                all[all.len() - 1].1.clone()
            }
        }
    }

    /// A store that shares the result for [`SnpFits::PREPARED`] with this one, now or later, and
    /// nothing else: for another deck with the same data, which makes its own models.
    pub fn prepared(&self) -> SnpFits {
        let key = SnpFits::PREPARED.to_vec();
        let slot = self.slot(key.clone());
        SnpFits(std::sync::Mutex::new(vec![(key, slot)]))
    }

    /// The key of what the cards of a file share in all analyses.
    pub const PREPARED: [u64; 1] = [1];
}

impl Clone for SnpFits {
    fn clone(&self) -> Self {
        SnpFits::default()
    }
}
impl PartialEq for SnpFits {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl std::fmt::Debug for SnpFits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SnpFits")
    }
}

/// Properties of the data that every use of the file needs, computed once when it is read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SnpCheck {
    /// Largest singular value of S over all frequencies, and where.
    pub sigma: f64,
    pub sigma_f: f64,
    /// Measurement noise: deviation of the real and of the imaginary part.
    pub noise: f64,
    /// Estimated largest error of the interpolation between the points, and where.
    pub coarse: f64,
    pub coarse_f: f64,
    /// The data is that of an active part (`fs_sparam::block::class`).
    #[serde(default)]
    pub active: bool,
}

/// One row of a noise block; port 1 is the source.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnpNoise {
    pub f: f64,
    /// Minimum noise figure, dB.
    pub nfmin_db: f64,
    /// `(re, im)` of the best source reflection, for the reference resistance of port 1.
    pub gopt: (f64, f64),
    /// Noise resistance, ohm.
    pub rn: f64,
}

/// S at 0 Hz (`dc=`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SnpDc {
    /// Not given: the row at 0 Hz, else the low end of the data when it is flat.
    Data,
    Open,
    Short,
    Thru,
    /// Real S values, row by row, for the references of the file.
    Values(Vec<f64>),
}

impl Circuit {
    /// Whether the run computes noise: `.noise`, or a network with its noise parameters.
    pub fn wants_noise(&self) -> bool {
        (self.analyses.iter()).any(|a| matches!(a, Analysis::Noise { .. }))
            || self.nets.iter().any(|n| n.noise)
    }
}

/// One network whose S, Z, Y (and H) parameters the `.ac` run computes, whatever the deck's
/// syntax for it (`.net`, `.lin` with port elements, `.sp` with RF ports).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NetSpec {
    /// Name in the vectors, `S21(<source>)`: the element of port 1, lower case.
    pub source: String,
    /// Port `i + 1` is `ports[i]`; at least one.
    pub ports: Vec<NetPort>,
    /// Also the noise figure and the noise parameters (two ports only).
    pub noise: bool,
    /// Also the stability factors and the maximum gain (two ports only).
    pub stab: bool,
    /// `.net ... hb`: large-signal S-parameters on `.hb` solutions, every port driven
    /// alone by its own `TONE`; such a circuit's `.hb` run gives them instead of the spectrum.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hb: bool,
    pub loc: Option<SrcLoc>,
}

/// One output quantity of a network, ports counted from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetQty {
    S(usize, usize),
    Z(usize, usize),
    Y(usize, usize),
    H(usize, usize),
    /// Impedance / admittance at a port, the other ports terminated in their z0.
    Zin(usize),
    Yin(usize),
    /// Rollett's factor, the two mu factors, the maximum (available or stable) gain in dB.
    K,
    Mu1,
    Mu2,
    Gmax,
    /// Noise figure with port 1's z0 as the source and its minimum (dB), the noise resistance
    /// (ohm) and the source reflection coefficient of the minimum.
    Nf,
    NfMin,
    Rn,
    Gopt,
}

impl Circuit {
    /// The network of a `.net ... hb` card.
    pub fn hb_net(&self) -> Option<&NetSpec> {
        self.nets.iter().find(|n| n.hb)
    }

    /// Port `i` of `n` (a [`Circuit::hb_net`]): peak value and frequency of its `TONE`.
    pub fn hb_port(&self, n: &NetSpec, i: usize) -> Option<(f64, f64)> {
        let e = n.ports.get(i)?.elem?;
        let w = (self.instances.get(e as usize)?.source.as_ref()?.wave).as_ref()?;
        match w.args[..] {
            [_, a, f, _] if w.kind == WaveKind::Tones => Some((a.abs(), f)),
            _ => None,
        }
    }
}

impl NetSpec {
    /// The output columns: name and quantity, in LTspice's order for one and two ports (its
    /// matrices run down the columns, S11 S21 S12 S22); more ports: S, Z, Y the same way, then
    /// Zin1..ZinN. From 10 ports on the indices are separated, `S10_2(v1)`.
    pub fn columns(&self) -> Vec<(String, NetQty)> {
        let n = self.ports.len();
        let mut v: Vec<(String, NetQty)> = Vec::new();
        let mut add = |name: String, q| v.push((format!("{name}({})", self.source), q));
        let sep = if n < 10 { "" } else { "_" };
        let mut matrix = |c: char, q: fn(usize, usize) -> NetQty| {
            for j in 0..n {
                for i in 0..n {
                    add(format!("{c}{}{sep}{}", i + 1, j + 1), q(i, j));
                }
            }
        };
        matrix('S', NetQty::S);
        if self.hb {
            // not a linear network: no other matrix follows from S
            match n {
                1 => add("Zin".into(), NetQty::Zin(0)),
                2 => {
                    add("Zout".into(), NetQty::Zin(1));
                    add("Zin".into(), NetQty::Zin(0));
                }
                _ => (0..n).for_each(|i| add(format!("Zin{}", i + 1), NetQty::Zin(i))),
            }
            return v;
        }
        if n > 1 {
            matrix('Z', NetQty::Z);
            matrix('Y', NetQty::Y);
        }
        if n == 2 {
            matrix('H', NetQty::H);
            add("Zout".into(), NetQty::Zin(1));
            add("Yout".into(), NetQty::Yin(1));
        }
        if n <= 2 {
            add("Zin".into(), NetQty::Zin(0));
            add("Yin".into(), NetQty::Yin(0));
        } else {
            for i in 0..n {
                add(format!("Zin{}", i + 1), NetQty::Zin(i));
            }
        }
        if self.stab {
            add("K".into(), NetQty::K);
            add("mu1".into(), NetQty::Mu1);
            add("mu2".into(), NetQty::Mu2);
            add("Gmax".into(), NetQty::Gmax);
        }
        if self.noise {
            add("NF".into(), NetQty::Nf);
            add("NFmin".into(), NetQty::NfMin);
            add("Rn".into(), NetQty::Rn);
            add("Gopt".into(), NetQty::Gopt);
        }
        v
    }
}

/// One port. The port voltage is `V(plus) - V(minus)`, its current flows into the network at
/// `plus`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NetPort {
    /// The element (`v1`) or the voltage (`v(out)`), lower case, for messages.
    pub name: String,
    pub kind: NetPortKind,
    pub plus: UnknownId,
    pub minus: UnknownId,
    /// The source or resistor; `None` for `Nodes`.
    pub elem: Option<InstId>,
    /// `Vsource`: its series resistor, if it has one.
    pub rser: Option<InstId>,
    /// Reference impedance (ohm), finite and > 0.
    pub z0: f64,
}

/// What stands at a port of the circuit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetPortKind {
    /// Independent voltage source, in series with `rser` if given.
    Vsource,
    /// Independent current source.
    Isource,
    /// A resistor that is the termination, not a part of the network.
    Resistor,
    /// Two nodes without an element.
    Nodes,
}

/// One `.loopgain` card: the loop gain at the V source(s) in the loop, one more `.ac`
/// output column.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoopGain {
    pub mode: LoopGainMode,
    /// One V source, or the two of a pair.
    pub sources: Vec<InstId>,
    /// The output column: `loopgain(vp)`, `loopgain(v1,v2,dm)`.
    pub column: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoopGainMode {
    Single,
    /// Two sources driven in opposition: the differential-mode loop.
    Dm,
    /// Two sources driven together: the common-mode loop.
    Cm,
}

/// One `@` FRA device: its stimulus source and what fs-out analyses.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FraDev {
    /// Device name without the `@` (`1` for `@1`): the output names `fra_<n>`, `gain_<n>`.
    pub name: String,
    /// Node names as the transient columns spell them (`V(<node>)`; `0` = ground).
    pub out: String,
    pub inp: String,
    pub intnode: Option<String>,
    pub refnode: Option<String>,
    /// Impedance mode: a current stimulus, output `impedance_<n>`.
    pub zm: bool,
    /// `enabled=0`: no stimulus, an empty FRA raw.
    pub enabled: bool,
    /// The encoded schedule (fs-spec `fra::Schedule::encode`).
    pub schedule: Vec<f64>,
}

/// A `.func name(args) body` definition as text (lower-case name and arguments).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FuncDef {
    pub name: String,
    pub args: Vec<String>,
    pub body: String,
}

impl Circuit {
    /// Structural validation (indices in range, topological expression order, unknown 0 is
    /// ground). Always run before planning.
    pub fn validate(&self) -> Result<(), String> {
        if self.unknowns.first().map(|u| u.kind) != Some(UnknownKind::Ground) {
            return Err("unknown 0 must be ground".into());
        }
        let nu = self.unknowns.len() as u32;
        let ni = self.instances.len() as u32;
        for (i, inst) in self.instances.iter().enumerate() {
            let bad = inst
                .terminals
                .iter()
                .chain(inst.branch.iter())
                .any(|&u| u >= nu)
                || inst.controls.iter().any(|&c| c >= ni)
                || inst.model.is_some_and(|m| m as usize >= self.models.len());
            if bad {
                return Err(format!(
                    "instance {i} ({}) has an index out of range",
                    inst.name
                ));
            }
        }
        for p in self.nets.iter().flat_map(|n| &n.ports) {
            if p.plus >= nu
                || p.minus >= nu
                || p.elem.iter().chain(&p.rser).any(|&i| i >= ni)
                || !(p.z0.is_finite() && p.z0 > 0.0)
            {
                return Err(format!("network port {} is out of range", p.name));
            }
        }
        self.exprs.validate(nu, ni)
    }

    /// Canonical JSON (for tests and bug reports).
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("IR serializes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_roundtrip_is_bit_exact() {
        let mut c = Circuit::default();
        c.unknowns.push(Unknown {
            name: "0".into(),
            kind: UnknownKind::Ground,
        });
        // 2*pi*20000: the default (non-roundtrip) serde_json float parser loses 1 ulp here
        let v = 2.0 * std::f64::consts::PI * 20000.0;
        c.exprs.push(ExprNode::Const(v));
        c.exprs.push(ExprNode::Const(5.0 * 1e-6));
        let back: Circuit = serde_json::from_str(&c.to_json()).unwrap();
        assert_eq!(back, c);
        c.validate().unwrap();
    }
}
