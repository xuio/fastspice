//! Thin adapter to fs-core. fs-core's API is not on `main` yet; the calls the CLI
//! needs are declared here against the in-progress API:
//!
//! ```text
//! fs_core::plan(&Circuit, &PlanOptions { spec }) -> Result<Plan, Decline { key, inst, message }>
//! fs_core::Sim::new(&plan)?.run_tran(ExecTier, &mut dyn RowSink) -> Result<RunStats, SimError>
//!                          .run_op  (ExecTier, &mut dyn RowSink) -> Result<RunStats, SimError>
//! RunStats { op_path: OpPath, guards: GuardStats { defcon_all: Vec<(f64, f64)>, .. }, .. }
//! ```
//!
//! The implementation is compiled with the `fs-core-api` feature (enable it, by default, when
//! fs-core lands); without it every run reports [`CoreError::Unavailable`].
//!
//! `FASTSPICE_LU=t1|t2|auto` (environment; default auto) selects the fast engine's LU tier
//! (`fs_core::LuTier`: T1 tape, T2 forced, or the cost model); results are bitwise the same, so
//! this is a benchmarking switch. `--stats` adds `lu_iterations`, `lu_t2_iterations` (iterations
//! with T2 kernels attached; not deterministic in auto mode: background compile),
//! `lu_jit_compiles` (also timing-dependent in auto mode) and `lu_jit_errors`;
//! `lu_step_reused` and `lu_step_cache_hits` are timing-dependent in auto mode too (attaching
//! the T2 kernels clears the step-factorization reuse); the stderr
//! summary shows `t2 N/M` only for a forced tier. (Added)
//!
//! `FASTSPICE_JIT_VERIFY=1|0` (environment) forces Cranelift's IR verifier on or off for the T2
//! LU compiles; unset, it runs in check mode and in debug builds and not in release-build runs
//! (`fs_core::Sim::set_jit_verifier`). It never changes the emitted code, so results are bitwise
//! the same; `scripts/ci.sh` sets it to 1.
//!
//! `FASTSPICE_FS2_ABLATION=<bits>` (environment; diagnostic, NOT a spec: results are neither
//! FSSPEC-1 nor FSSPEC-2) runs FSSPEC-2 without some of its levers (`Sim::set_fs2_ablation`:
//! 1 = no S1, 2 = no S2, 4 = no S3, 16 = no COOL, 32 = no G4, 64 = no G4 order-1 restart, 128 = no
//! G4 G5 event), to attribute a FSSPEC-2 difference to one lever.
//!
//! `FASTSPICE_FASTMODE_DIAG=<bits>` (environment; diagnostic, NOT a spec):
//! transient step control without LTspice-mimicking rules (`Sim::set_fast_diag`: 1 = LTE-only
//! acceptance, 2 = no source step rules, 4 = Newton failure cut h/2, 8 = the T-line wave
//! LTE, 16 = the Newton-crawl rescue also with `fs_ncrawl=0`), for the `xtask fsref` references
//! (bits 1 + 8 + 16). Unset: results unchanged.
//!
//! `FASTSPICE_LU_HYBRID=<k>` (environment; measurement switch) runs every deck
//! as if it ended with `.options fs_luhybrid=<k>` (hybrid S1 ordering, not a spec default; 0 =
//! the default order).
//!
//! All three variables stay in the release binary (`xtask fsref` computes its references with
//! `FASTSPICE_FASTMODE_DIAG=25` from the engine it measures; a separate diag build could drift
//! from it). Set to a non-zero value, each prints a WARNING on stderr and in the `.log`; an
//! empty value is unset; a value that is not a number in range (0..=255, `FASTSPICE_LU_HYBRID`
//! 0..=`S1Order::HYBRID_MAX_K`) is a usage error (exit 2), never silently 0 ([`diag_env`]).
//!
//! `FASTSPICE_LU_BLOCK=off|auto|force` (environment; diagnostic override of the real LU backend
//! `fs_core::LuBlock`). Unset, empty or `auto` = the
//! spec (item 1): the block (supernodal) LU for an eligible circuit whose sparse S1
//! program is over the pair budget `fs_lumaxfma` (a loop program, or over G14); `off` = sparse
//! programs only; `force` = the block LU for every eligible circuit (A/B tests). Eligibility is
//! decided once per plan (conductance-type elements only, no `.ac`/`.noise`/`.tf`); a circuit the
//! block path cannot take runs the sparse LU. Never silent: whenever the block LU is used (or a
//! forced one declines) a `NOTICE:` line goes to the log and stderr and `--stats` gets
//! `lu_block` (1 = block LU used); `off`/`force` also print a WARNING (diag_env) at the start of
//! every job. Any other value is a usage error (exit 2).

use fs_ir::Circuit;
use fs_ir::output::{RowSink, Waveforms};
use fs_spec::SpecVersion;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// `file:line` of instance `i` of `c` (the front end's `file:line` form of a finding), when it
/// has a source location.
pub fn inst_loc(c: &Circuit, i: fs_ir::InstId) -> Option<String> {
    let l = c.instances.get(i as usize)?.loc?;
    let file = c
        .files
        .get(l.file as usize)
        .cloned()
        .unwrap_or_else(|| format!("file#{}", l.file));
    Some(format!("{file}:{}", l.line))
}

/// The result-changing diagnostic variables (module docs) and what they change. Kept in the
/// release binary on purpose: `xtask fsref` computes its references with
/// `FASTSPICE_FASTMODE_DIAG=25` from the shipped engine. A user who sets one gets a WARNING on
/// stderr and in the `.log` ([`diag_env`]).
pub const DIAG_ENV: [(&str, &str); 2] = [
    (
        "FASTSPICE_FS2_ABLATION",
        "FSSPEC-2 without some of its levers",
    ),
    (
        "FASTSPICE_FASTMODE_DIAG",
        "diagnostic transient step control (fast-mode feasibility: LTE-only acceptance, no \
         source step rules or h/2 Newton cuts)",
    ),
];

/// The bits of a diagnostic variable: 0 when unset or empty, an error when not a number in
/// 0..=255 (never silently 0).
/// `FASTSPICE_PHASES` is set: per-point phase walls on stderr (diagnostic, timing only).
pub fn phases_on() -> bool {
    std::env::var_os("FASTSPICE_PHASES").is_some()
}

/// `FASTSPICE_G17_CW=1` (environment; diagnostic, result-neutral): run the report-only
/// G17 componentwise counters (`g17_cw_*` in `--stats`; `Sim::set_g17_cw_stats`), which cost
/// extra residual passes and refinement solves. Only `xtask gates` sets it; timing runs
/// (Tier-1/Tier-L, floor, idspeed) and plain `--stats` runs do none of that work. An env var
/// rather than a flag, so gates can still drive older binaries (an unknown flag is refused).
pub const G17_CW_ENV: &str = "FASTSPICE_G17_CW";

/// [`G17_CW_ENV`] is set to anything but empty or `0`.
pub fn g17_cw_on() -> bool {
    std::env::var_os(G17_CW_ENV).is_some_and(|v| !v.is_empty() && v != "0")
}

/// `FASTSPICE_OP_LAST_RESORT=0` (environment; diagnostic): skip the OP last resort
/// (`Sim::set_op_last_resort`), e.g. to compare a fallback's statistics with the run without it.
pub const OP_LAST_RESORT_ENV: &str = "FASTSPICE_OP_LAST_RESORT";

/// `false` when [`OP_LAST_RESORT_ENV`] is `0`.
pub fn op_last_resort_on() -> bool {
    std::env::var_os(OP_LAST_RESORT_ENV).is_none_or(|v| v != "0")
}

pub fn env_bits(name: &str) -> Result<u8, String> {
    match std::env::var(name) {
        Err(std::env::VarError::NotPresent) => Ok(0),
        Err(std::env::VarError::NotUnicode(v)) => Err(format!("{name}={v:?}: not a number")),
        Ok(v) if v.trim().is_empty() => Ok(0),
        Ok(v) => v
            .trim()
            .parse()
            .map_err(|_| format!("{name}={v:?}: not a number in 0..=255")),
    }
}

/// One line on stderr in one write: the workers of `.step` points share it with their parent, and
/// `eprintln!` writes a line in pieces, between which another process can write.
pub fn phase_line(line: std::fmt::Arguments<'_>) {
    use std::io::Write;
    let line = format!("{line}\n");
    // a closed stderr is no reason to end the run
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}

/// `FASTSPICE_PHASES=1` (benchmark switch; not result-changing: stderr only):
/// one line per run phase, `fastspice: phase <name> <seconds> s [hwm <MiB> MiB]`, the wall
/// time since `t0` and (Linux) the process's peak RSS so far. The scaling benches
/// (infra `bench/scalebench.py`) read these lines.
pub fn phase(name: &str, t0: std::time::Instant) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("FASTSPICE_PHASES").is_some()) {
        return;
    }
    let hwm = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
        })
        .map_or(String::new(), |kb| format!(" hwm {} MiB", kb / 1024));
    phase_line(format_args!(
        "fastspice: phase {name} {:.6} s{hwm}",
        t0.elapsed().as_secs_f64()
    ));
}

/// The diagnostic variables in effect: one WARNING line per non-zero variable (stderr and the
/// `.log`), or the error of a bad value (a usage error: the run does not start).
pub fn diag_env() -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for (name, what) in DIAG_ENV {
        let b = env_bits(name)?;
        if b != 0 {
            out.push(format!(
                "WARNING: {name}={b} is set: {what}; the results are neither FSSPEC-1 nor \
                 FSSPEC-2 (a diagnostic, not for production use)"
            ));
        }
    }
    let k = lu_hybrid_env()?;
    if k != 0 {
        out.push(format!(
            "WARNING: {LU_HYBRID_ENV}={k} is set: every deck runs as if it ended with `.options \
             fs_luhybrid={k}` (hybrid S1 ordering, not a spec default: results differ from the \
             default order at round-off level; a measurement switch, not for production use)"
        ));
    }
    let lb = lu_block_env()?;
    match lb {
        fs_core::LuBlock::Auto => {}
        fs_core::LuBlock::Off => out.push(format!(
            "WARNING: {LU_BLOCK_ENV}=off is set: the sparse LU runs where the spec takes the block \
             (supernodal) LU (results differ at round-off level; a \
             diagnostic, not for production use)"
        )),
        fs_core::LuBlock::Force => out.push(format!(
            "WARNING: {LU_BLOCK_ENV}=force is set: the block (supernodal) LU replaces the sparse LU \
             wherever eligible (results differ at round-off level; a \
             diagnostic, not for production use)"
        )),
    }
    Ok(out)
}

/// The diagnostic selector `FASTSPICE_LU_BLOCK` (module docs).
pub const LU_BLOCK_ENV: &str = "FASTSPICE_LU_BLOCK";

/// `FASTSPICE_LU_BLOCK=off|auto|force`: auto (the spec) when unset or empty; anything else is
/// an error (never silently ignored).
pub fn lu_block_env() -> Result<fs_core::LuBlock, String> {
    match std::env::var(LU_BLOCK_ENV) {
        Err(std::env::VarError::NotPresent) => Ok(fs_core::LuBlock::Auto),
        Err(std::env::VarError::NotUnicode(v)) => {
            Err(format!("{LU_BLOCK_ENV}={v:?}: expected off, auto or force"))
        }
        Ok(v) => match v.trim() {
            "off" => Ok(fs_core::LuBlock::Off),
            "" | "auto" => Ok(fs_core::LuBlock::Auto),
            "force" => Ok(fs_core::LuBlock::Force),
            _ => Err(format!("{LU_BLOCK_ENV}={v:?}: expected off, auto or force")),
        },
    }
}

/// The measurement switch `FASTSPICE_LU_HYBRID` (module docs).
pub const LU_HYBRID_ENV: &str = "FASTSPICE_LU_HYBRID";

/// `FASTSPICE_LU_HYBRID=<k>`: 0 when unset or empty, else `k` in
/// `0..=S1Order::HYBRID_MAX_K`; anything else is an error (never silently 0). Earlier, a
/// bad value reached the option as NaN (a decline, but an empty value declined too) and a set
/// value printed nothing.
pub fn lu_hybrid_env() -> Result<u32, String> {
    let max = fs_core::S1Order::HYBRID_MAX_K;
    match std::env::var(LU_HYBRID_ENV) {
        Err(std::env::VarError::NotPresent) => Ok(0),
        Err(std::env::VarError::NotUnicode(v)) => {
            Err(format!("{LU_HYBRID_ENV}={v:?}: not a number"))
        }
        Ok(v) if v.trim().is_empty() => Ok(0),
        Ok(v) => match v.trim().parse::<u32>() {
            Ok(k) if k <= max => Ok(k),
            _ => Err(format!(
                "{LU_HYBRID_ENV}={v:?}: not an integer in 0..={max}"
            )),
        },
    }
}

/// `--mode`: run = T1, ref = T0, check = T0 and T1 in lockstep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Run,
    Ref,
    Check,
}

/// A `.hb` solution (fs-core).
#[cfg(feature = "fs-core-api")]
pub use fs_core::HbStart;
#[cfg(not(feature = "fs-core-api"))]
pub type HbStart = ();

/// A `.dc temp` solution (fs-core `OpStart`).
pub type OpStart = (Vec<f64>, std::collections::HashMap<(String, u32), f64>);

/// A point's solution, from which the next point of a sweep starts: of `.dc temp` points
/// and of stepped `.hb` runs.
#[derive(Clone, Debug)]
pub enum Warm {
    Op(OpStart),
    Hb(Box<HbStart>),
}

impl Warm {
    /// Two `.hb` solutions of one point: are they the same one?
    pub fn same_hb(&self, other: &Warm) -> bool {
        match (self, other) {
            #[cfg(feature = "fs-core-api")]
            (Warm::Hb(a), Warm::Hb(b)) => a.same(b),
            _ => true,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct CoreRun {
    /// What the next point starts from, when the caller asked for it ([`Warm`]).
    pub end: Option<Warm>,
    /// Why a point of a `.hb` sweep has no solution (its rows are NaN).
    pub hb_failed: Option<String>,
    /// `RunStats::hb_lines`: the log line that names the rows of a `.hb` result.
    pub hb_lines: Option<String>,
    /// `.hb ... save`: this point's part of the file (`fs_ir::hbfile`).
    pub hb_saved: String,
    /// `RunStats::bias`.
    pub bias: Vec<fs_ir::files::Bias>,
    /// LTspice-style OP status line (`Direct Newton iteration for .op point succeeded.`).
    pub op_message: Option<String>,
    /// The OP status lines of the `.dc` points after the first that the continuation Newton did
    /// not solve, in sweep order (LTspice logs one per such point after the OP's line).
    pub point_messages: Vec<String>,
    /// Every Def Con interval (up to `G6_NOTICE_KEEP`; `Heightened Def Con from t1 to t2` in the
    /// log) and the count of all (`g6_entries`).
    pub defcon_all: Vec<(f64, f64)>,
    pub defcon_count: u64,
    /// (output only): the accepted times of switch state jumps into a capacitance-free
    /// node group (up to `SW_JUMP_KEEP`) and those groups' nodes (name, anchor component).
    pub sw_jumps: Vec<f64>,
    pub sw_free: Vec<(String, u32)>,
    /// (output only): the hard S/W switch flips `[t_p, t_f, h_ref]` (up to
    /// `SW_JUMP_KEEP`) and the `fs_swloc` jump step (0: not in force; the switch-spike notice).
    pub sw_flips: Vec<[f64; 3]>,
    pub sw_hj: f64,
    /// (output only): `fs_swloc=0` flips of hard switches whose closure is a capacitive
    /// spike (the run-level notice).
    pub sw_capflips: u64,
    /// The analysis' final time (the Def Con notice, G6; 0 without a transient).
    pub final_time: f64,
    /// `.tran ... steady`: start of the kept rows and the log lines.
    pub steady: Option<(Option<f64>, Vec<String>)>,
    /// Per signal, how far it will still move after a `.tran ... steady` that did not stop by
    /// itself (`fs_core::SteadyReport::ahead`).
    pub ahead: Vec<(String, fs_spec::steady::Ahead)>,
    /// `Circuit::tran_save`: the state kept, and the period of a settled run.
    pub state: Option<Arc<fs_ir::transtate::TranState>>,
    pub period: Option<f64>,
    /// One-line statistics for `--stats`.
    pub summary: String,
    /// Named counters for `<deck>.stats.json` (`--stats`; read by `xtask bench` and `xtask e2e`).
    pub counters: Counters,
    /// LTspice's netlist warnings of the plan ("WARNING: Node Y is floating.").
    pub warnings: Vec<String>,
    /// G12: the warning line of an implausible node voltage, if one fired.
    pub implausible: Option<String>,
    /// G17: the warning line of unresolved inaccurate linear solves, if any.
    pub inaccurate: Option<String>,
    /// G2 exhaustion notice (G2): the warning line when an accepted point
    /// carried a jump G2 would have rejected on a node whose firing bound was spent.
    pub unguarded: Option<String>,
    /// Round-off jump notice (G12): the warning line when an accepted point
    /// at a round-off-scale step carried a node jump beyond its initial G2 envelope.
    pub roundoff_jump: Option<String>,
    /// OP last resort: the NOTICE line when an OP was found only with
    /// A-device output decisions held fixed.
    pub op_freeze: Option<String>,
    /// G6: the warning line when more than `G6_UNCONTROLLED_WARN` of the
    /// simulated time was accepted without error control (Def Con points).
    pub uncontrolled: Option<String>,
    /// G6: the NOTICE line of a persistent LTE-limited fine-step ring that the crawl
    /// bound lets finish (its projection stays below `G6_NOISE_PROJ_POINTS`).
    pub ring: Option<String>,
    /// G13: the log line when OP/DC convergences were not accepted during a
    /// step-halving run, a WARNING when one was accepted after the budget was spent.
    pub creep: Option<String>,
    /// G14: the notice when the compiled complex LU did not fit the budget.
    pub tape_over: Option<String>,
    /// G15: the NOTICE line when OP/DC iterates were accepted at a device-test
    /// stall (key `core:op:stall-accept`, count), a WARNING when stalls were left unaccepted
    /// because the budget was spent.
    pub stall: Option<String>,
    /// The WARNING when points were accepted although a
    /// nonlinear source disagrees with its own function there (key `core:fn-unmet`).
    pub fn_unmet: Option<String>,
    /// (op.rs `op_loose`): the WARNING when an operating point was accepted with a node
    /// voltage known only to its attainable precision (key `core:op:uncertain-node`).
    pub op_loose: Option<String>,
    /// (op.rs `beyond`): the WARNING about an operating point with a node voltage no
    /// circuit has (key `core:op:beyond`).
    pub op_beyond: Option<String>,
    /// (op.rs 10.): the NOTICE line when the pseudo transient with node
    /// pseudo-capacitance found an OP (key `core:op:ptran-pcap`, count).
    pub op_pcap: Option<String>,
    /// The stderr WARNING when the transient OP was skipped after every OP method failed
    /// (`OpPath::Skipped`); the log already carries LTspice's own skip line.
    pub op_skipped: Option<String>,
    /// G6 breakpoint sliver (G6): the NOTICE line when a Def Con raise counted
    /// breakpoints a sliver ahead of `t` as reached and stepped across them.
    pub bk_sliver: Option<String>,
    /// G6 crawl (warn only): the log line of the crawl WARNING; stderr already had it
    /// live (`Sim::set_notice`), so the job layer writes this one to the log only.
    pub crawl: Option<String>,
    /// Device diagnostics with a non-zero count (`Group::diagnostics`: chatter, holds, device
    /// guard firings), in collection order; the job layer writes them to the log.
    pub device: Vec<fs_dev::api::Diagnostic>,
    /// L+U entries and multiply-add pairs of the largest LU program of the run (a reorder can
    /// grow it beyond S1's; the `--jobs` memory estimate of the next points learns from it).
    pub lu_peak: (u64, u64),
    /// G16 (warn only): the static held-state NOTICE lines (B sources quantising
    /// their own node voltage, `Plan::held_state_notices`), then the NOTICE lines of the first
    /// long Newton paths across a discrete-state change and their total (transient only).
    pub jump: Vec<String>,
    /// `FASTSPICE_LU_BLOCK` (block path): the planner's selection notice (block LU
    /// used, or declined with the reason); in the log and on stderr.
    pub lu_notice: Option<String>,
    /// G-OPPIN: the engaged one-sided clamps at the transient OP
    /// (instance index, current in A); the job layer names them in a NOTICE line.
    pub oppin: Vec<(u32, f64)>,
}

/// Named engine counters of one run (`RunStats` and its guard counters).
pub type Counters = Vec<(&'static str, u64)>;

/// The `--stats` counters whose values depend on when Auto's background T2 compile attaches
/// stats.json keeps them as performance telemetry, and every
/// deterministic output, stderr included, leaves them out.
pub const TIMING_COUNTERS: [&str; 4] = [
    "lu_t2_iterations",
    "lu_jit_compiles",
    "lu_step_reused",
    "lu_step_cache_hits",
];

/// What a failed run got done (`fs_core::Sim::last_stats`; the partial `<deck>.stats.json`):
/// the counters up to the failure and the time of the last accepted point (0 for an OP
/// failure). Empty when the run failed before it started. `notes`: the warn-only notices the
/// run had raised up to the failure (G16), printed on stderr before the failure message.
/// `log`: the failing point's `.log` lines (boxed: `JobError` stays small).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Partial {
    pub counters: Counters,
    pub time: f64,
    pub notes: Vec<String>,
    pub log: Box<PartialLog>,
}

/// The `.log` lines a failed point got so far (OP status, `.dc` point status, the closed Def
/// Con intervals) and its `Fatal Error:` line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PartialLog {
    pub lines: Vec<String>,
    pub fatal: String,
}

#[derive(Clone, Debug)]
#[allow(dead_code)] // without fs-core only `Unavailable` is built; with it, never `Unavailable`
pub enum CoreError {
    /// The plan declines a construct: feature key, message and, when the decline names an
    /// instance with a source location, its `file:line` (the planner's declines lost the
    /// location the front end's declines carry).
    Decline {
        key: String,
        message: String,
        loc: Option<String>,
    },
    /// The analysis failed (OP, timestep too small, rescue budget, G12 stop): a stable label
    /// (`op failed`, `timestep too small`, `rescue budget`, `diverged`, `fp environment`, `no
    /// analysis`, `engine internal`, `failed`), the message, and the counters up to the failure
    Failed(&'static str, String, Partial),
    /// Check mode: T0 and the fast tier differ.
    Mismatch(String),
    /// The engine is not built in (fs-core API not available).
    Unavailable(String),
}

/// Code caches shared by the Sims of one job or batch run (its `.step` points): fs-core's
/// `JitCaches` and the structure cache `StepCache` (S1 analysis, reorder programs
/// and tapes, all keyed by input equality, bitwise neutral) (owned by the caller,
/// no process-wide state). Empty without the engine.
/// `FS_STEPCACHE=0` turns the structure cache off (A/B); `FS_STEPCACHE_VERIFY=1` recomputes
/// every structure cache hit and panics on a difference (the guard of the bitwise claim).
#[derive(Clone, Debug)]
pub struct Caches {
    #[cfg(feature = "fs-core-api")]
    pub(crate) inner: fs_core::JitCaches,
    #[cfg(feature = "fs-core-api")]
    pub(crate) step: Option<fs_core::StepCache>,
    /// The next `.ac` is one of many that differ in the same parts.
    pub(crate) short: Option<Arc<Short>>,
}

/// The short way through the runs of a study ([`fs_core::Kept`]).
pub struct Short {
    #[cfg(feature = "fs-core-api")]
    kept: fs_core::Kept,
    /// The whole circuit is solved too, and its result is the one that counts.
    pub(crate) both: AtomicBool,
    /// Then the short way was off by more than [`NEAR`].
    pub(crate) off: AtomicBool,
}

impl std::fmt::Debug for Short {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Short")
    }
}

/// `.options fs_acshort=0`: studies solve every circuit whole. `-1`: after a check that failed.
pub const AC_SHORT: &str = "fs_acshort";

/// How far the short way may be from the whole circuit: this part of the value itself. A value
/// below a millionth of the largest one of its output over the sweep is near a zero, where the
/// digits cancel: there it is this part of that largest value.
const NEAR: f64 = 1e-9;

/// The rows of two `.ac` runs agree within [`NEAR`].
fn near(a: &Waveforms, b: &Waveforms) -> bool {
    let size = |v: &[f64]| fs_libm::hypot(v[0], v[1]);
    a.scale == b.scale
        && a.data.len() == b.data.len()
        && a.data.iter().zip(&b.data).all(|(a, b)| {
            let most = (a.chunks_exact(2)).fold(0.0, |m, v| fs_spec::fmax(m, size(v)));
            a.chunks_exact(2).zip(b.chunks_exact(2)).all(|(a, b)| {
                let v = size(a);
                let of = if v < 1e-6 * most { most } else { v };
                (v.is_nan() && size(b).is_nan()) || size(&[a[0] - b[0], a[1] - b[1]]) <= NEAR * of
            })
        })
}

impl Default for Caches {
    fn default() -> Self {
        Caches {
            #[cfg(feature = "fs-core-api")]
            inner: fs_core::JitCaches::default(),
            #[cfg(feature = "fs-core-api")]
            step: (std::env::var_os("FS_STEPCACHE").is_none_or(|v| v != "0")).then(|| {
                fs_core::StepCache::new(
                    std::env::var_os("FS_STEPCACHE_VERIFY").is_some_and(|v| v == "1"),
                )
            }),
            short: None,
        }
    }
}

/// `FASTSPICE_JITSTATS=1` (diagnostic): print the LU code cache counters (entries,
/// approximate bytes, compiles, in-flight joins, ...) and the process's peak RSS (Linux) to
/// stderr when the guard drops, i.e. at the end of a job or `.step` worker. Output only.
pub struct JitStatsOnDrop<'a>(pub &'a Caches);

impl Drop for JitStatsOnDrop<'_> {
    fn drop(&mut self) {
        if std::env::var_os("FASTSPICE_JITSTATS").is_none_or(|v| v != "1") {
            return;
        }
        #[cfg(feature = "fs-core-api")]
        {
            let s = self.0.inner.lu.stats_full();
            let hwm = std::fs::read_to_string("/proc/self/status")
                .ok()
                .and_then(|t| {
                    t.lines()
                        .find(|l| l.starts_with("VmHWM:"))
                        .map(|l| l["VmHWM:".len()..].trim().to_string())
                })
                .unwrap_or_else(|| "n/a".into());
            eprintln!(
                "fastspice: jitstats lu entries={} bytes={} hits={} misses={} compiles={} \
                 joined={} dup_inserts={} evicted={} vmhwm={}",
                s.entries,
                s.bytes,
                s.hits,
                s.misses,
                s.compiles,
                s.joined,
                s.dup_inserts,
                s.evicted,
                hwm
            );
        }
    }
}

#[cfg(not(feature = "fs-core-api"))]
mod imp {
    use super::*;

    fn unavailable() -> CoreError {
        CoreError::Unavailable(
            "fs-core is not available in this build (build with --features fs-core-api)".into(),
        )
    }
    pub fn run_tran(
        _: &Arc<Circuit>,
        _: Mode,
        _: SpecVersion,
        _: bool,
        _: &mut dyn RowSink,
        _: Option<&dyn Fn()>,
        _: &Caches,
    ) -> Result<CoreRun, CoreError> {
        Err(unavailable())
    }
    pub fn run_op(
        _: &Arc<Circuit>,
        _: Mode,
        _: SpecVersion,
        _: &mut dyn RowSink,
        _: Option<&dyn Fn()>,
        _: &Caches,
        _: (Option<super::OpStart>, bool),
    ) -> Result<CoreRun, CoreError> {
        Err(unavailable())
    }
    pub fn check_plan(_: &Arc<Circuit>, _: SpecVersion) -> Result<(), CoreError> {
        Err(unavailable())
    }
    pub fn short(_: &Arc<Circuit>, _: &[String], _: SpecVersion, _: &Caches) -> Option<Arc<Short>> {
        None
    }
    pub fn noise_names(_: &Arc<Circuit>, _: SpecVersion) -> Result<Vec<String>, CoreError> {
        Err(unavailable())
    }
    pub fn floating(_: &Arc<Circuit>, _: SpecVersion) -> Result<Vec<String>, CoreError> {
        Err(unavailable())
    }
    pub fn work_bytes(_: &Arc<Circuit>, _: SpecVersion, _: &Caches) -> WorkEst {
        WorkEst::default()
    }
    #[allow(clippy::too_many_arguments)]
    pub fn run_small(
        _: &Arc<Circuit>,
        _: Small,
        _: Mode,
        _: SpecVersion,
        _: &mut dyn RowSink,
        _: Option<&dyn Fn()>,
        _: &Caches,
        _: Option<Option<HbStart>>,
    ) -> Result<CoreRun, CoreError> {
        Err(unavailable())
    }
}

/// `work_bytes` weights (bytes): fixed per simulation, per LU multiply-add pair (pair lists and
/// the T1/T2 tapes, G14), per L+U entry (real and complex values, pattern), per
/// unknown (solution, history and predictor vectors), per device cell, matrix slot and state.
/// Calibrated (2026-10-10, M4 macOS) on 11 decks from 83 to 520k items and up to 12.8M
/// pairs: measured per-point working set = (peak RSS of `--jobs 4` - peak RSS of the same deck
/// run one point at a time) / 3, with 4 `.step` points. The binding decks are pg_rc100 (pairs:
/// ~58 B per pair measured) and iscas_c6288_b3 / sram_bsim3 (items: ~220-380 B per item); the
/// weights are set so the estimate is >= 1.2x the measured working set on every deck
/// (`tests::work_estimate_covers_measured` holds the table). A larger overestimate only lowers
/// the parallelism under `--jobs-mem`; an underestimate could exceed it.
pub const WORK_BASE: u64 = 16 << 20;
pub const WORK_PER_PAIR: u64 = 64;
pub const WORK_PER_ENTRY: u64 = 256;
pub const WORK_PER_UNKNOWN: u64 = 1024;
pub const WORK_PER_ITEM: u64 = 400;

/// One simulation's working-memory estimate (`work_bytes`): the plan's counts. `bytes()` is the
/// estimate (0 when the planner declined); `grown(peak)` is the estimate with the LU counts
/// raised to a run's largest program (`CoreRun::lu_peak`). The S1 program is all the plan can
/// know: a reorder (fallback) can install a much larger program at run time
/// (c7552 9.0M vs 95k entries), so the batch raises the estimate of the points that
/// start after one that grew.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkEst {
    pub pairs: u64,
    pub entries: u64,
    pub unknowns: u64,
    pub items: u64,
}

impl WorkEst {
    pub fn bytes(&self) -> u64 {
        if *self == WorkEst::default() {
            return 0;
        }
        work_estimate(self.pairs, self.entries, self.unknowns, self.items)
    }
    /// The estimate with the LU program of `peak` (entries, pairs) when it is larger.
    pub fn grown(&self, peak: (u64, u64)) -> u64 {
        if *self == WorkEst::default() {
            return 0;
        }
        work_estimate(
            self.pairs.max(peak.1),
            self.entries.max(peak.0),
            self.unknowns,
            self.items,
        )
    }
}

/// The `work_bytes` estimate from plan counts (weights `WORK_*`).
pub fn work_estimate(pairs: u64, entries: u64, unknowns: u64, items: u64) -> u64 {
    WORK_BASE
        + WORK_PER_PAIR * pairs
        + WORK_PER_ENTRY * entries
        + WORK_PER_UNKNOWN * unknowns
        + WORK_PER_ITEM * items
}

#[cfg(test)]
mod tests {
    /// Calibration table: plan counts (LU pairs, L+U entries,
    /// unknowns, cells + slots + states) and the measured per-point working set in KiB.
    const MEASURED: [(&str, u64, u64, u64, u64, u64); 11] = [
        ("adders_l1", 27_673, 18_667, 2_323, 202_514, 44_128),
        ("iscas_c6288_b3", 428_867, 72_535, 5_123, 513_885, 215_205),
        ("pdn_mesh", 656_397, 77_673, 8_651, 138_003, 68_587),
        ("pg_rc100", 12_836_464, 400_525, 10_003, 520_616, 728_315),
        ("pg_rc70", 3_993_365, 170_617, 4_903, 229_306, 213_013),
        ("rlc_ladder", 12_000, 22_006, 6_004, 64_017, 12_427),
        ("ro_bsim3_x10", 9_120, 7_128, 1_025, 94_837, 16_773),
        ("sram_bsim3", 32_864, 23_691, 2_311, 281_303, 59_419),
        ("step_ro16", 9_120, 7_128, 1_025, 94_837, 19_893),
        ("step_filter", 8, 29, 11, 83, 59),
        ("bsim3_cv01", 0, 360, 145, 1_539, 672),
    ];

    /// A run's larger LU program raises the estimate; a smaller one never lowers it;
    /// a declined plan stays 0.
    #[test]
    fn work_estimate_grows_with_the_peak_program() {
        let e = super::WorkEst {
            pairs: 1000,
            entries: 500,
            unknowns: 10,
            items: 100,
        };
        assert_eq!(e.grown((0, 0)), e.bytes());
        assert_eq!(e.grown((400, 900)), e.bytes());
        assert_eq!(
            e.grown((9_000_000, 12_000_000)),
            super::work_estimate(12_000_000, 9_000_000, 10, 100)
        );
        assert_eq!(super::WorkEst::default().grown((1 << 20, 1 << 20)), 0);
    }

    /// The estimate is the same with the caches of a run, empty and with its analysis.
    #[cfg(feature = "fs-core-api")]
    #[test]
    fn work_estimate_does_not_depend_on_the_caches() {
        let decks = fs_spec::manifest_dir!().join("../../tests/decks/core");
        let (mut n, caches) = (0, super::Caches::default());
        let without = super::Caches {
            step: None,
            ..super::Caches::default()
        };
        for e in std::fs::read_dir(decks).unwrap() {
            let Ok(d) = crate::job::load(&e.unwrap().path(), &[], None) else {
                continue;
            };
            let est = |k| super::work_bytes(&d.circuits[0], fs_spec::SpecVersion::LATEST, k);
            let e = est(&without);
            assert_eq!([est(&caches), est(&caches)], [e; 2]);
            n += usize::from(e.pairs > 0);
        }
        assert!(n > 20, "{n}");
    }

    #[test]
    fn work_estimate_covers_measured() {
        for (name, pairs, entries, unknowns, items, kib) in MEASURED {
            let est = super::work_estimate(pairs, entries, unknowns, items);
            // estimate >= 1.2x measured: 10 * est >= 12 * measured
            assert!(
                10 * est >= 12 * (kib << 10),
                "{name}: estimate {est} B < 1.2 x {kib} KiB"
            );
        }
    }
}

#[cfg(feature = "fs-core-api")]
mod imp {
    use super::*;
    use fs_core::{
        ExecTier, LuBlock, LuJitReport, LuTier, OpPath, PlanOptions, RunStats, Sim, SimError,
    };

    /// `FASTSPICE_LU` (see the module docs).
    fn lu_tier() -> LuTier {
        match std::env::var("FASTSPICE_LU").as_deref() {
            Ok("t1") => LuTier::T1,
            Ok("t2") => LuTier::T2,
            _ => LuTier::Auto,
        }
    }

    /// `FASTSPICE_JIT_VERIFY` (see the module docs).
    fn jit_verifier() -> Option<bool> {
        match std::env::var("FASTSPICE_JIT_VERIFY").as_deref() {
            Ok("1") => Some(true),
            Ok("0") => Some(false),
            _ => None,
        }
    }

    /// `FASTSPICE_FS2_ABLATION` (see the module docs; 0 when unset; a bad value is refused by
    /// [`diag_env`] before any run, `job::simulate_point_as`).
    fn fs2_ablation() -> u8 {
        env_bits(DIAG_ENV[0].0).unwrap_or(0)
    }

    /// `FASTSPICE_FASTMODE_DIAG=<bits>` (environment; diagnostic, NOT a spec)
    /// `Sim::set_fast_diag` (1 = LTE-only acceptance, 2 = no source step rules,
    /// 4 = Newton failure cut h/2, 8 = T-line wave LTE, 16 = Newton-crawl rescue). 0 when unset; a bad value is refused by [`diag_env`].
    /// `FASTSPICE_PHASES=1` (diagnostic, timing only, outputs unchanged): one
    /// stderr line per point with the wall seconds of its phases: `plan` (plan_shared), `new`
    /// (Sim::new), `op` (to the first accepted row: the operating point and the first point of
    /// the sweep) and `run` (the rest of the analysis).
    struct PhaseSink<'a> {
        inner: &'a mut dyn RowSink,
        first: Option<std::time::Instant>,
    }

    impl RowSink for PhaseSink<'_> {
        fn begin(&mut self, analysis: &str, columns: &[String]) {
            self.inner.begin(analysis, columns);
        }
        fn meta(&mut self, meta: &fs_ir::output::RowMeta) {
            self.inner.meta(meta);
        }
        fn row(&mut self, scale: f64, values: &[f64]) {
            self.first.get_or_insert_with(std::time::Instant::now);
            self.inner.row(scale, values);
        }
        fn row_flags(&mut self, scale: f64, values: &[f64], flags: fs_ir::output::RowFlags) {
            self.first.get_or_insert_with(std::time::Instant::now);
            self.inner.row_flags(scale, values, flags);
        }
        fn restart(&mut self) {
            self.inner.restart();
        }
        fn end(&mut self) {
            self.inner.end();
        }
    }

    /// The `FASTSPICE_PHASES` line of one point; `t`: start, after plan, after Sim::new, the
    /// first row (None: no row), end.
    fn phases_line(c: &Circuit, t: [std::time::Instant; 3], first: Option<std::time::Instant>) {
        let end = std::time::Instant::now();
        let first = first.unwrap_or(end);
        let s = |a: std::time::Instant, b: std::time::Instant| b.duration_since(a).as_secs_f64();
        super::phase_line(format_args!(
            "fastspice: phases step {}: plan {:.6} new {:.6} op {:.6} run {:.6}",
            c.step.index,
            s(t[0], t[1]),
            s(t[1], t[2]),
            s(t[2], first),
            s(first, end)
        ));
    }

    fn fast_diag() -> u8 {
        env_bits(DIAG_ENV[1].0).unwrap_or(0)
    }

    /// `FASTSPICE_STEPTRACE=<file>`: diagnostics only; appends one line per
    /// accepted point of each transient run: `t h lim ord rej_newton rej_lte iters est_ratio`
    /// (`StepRec`).
    /// Result-neutral (it used to switch G4 off as ablation bit 32).
    fn write_steptrace(sim: &Sim) {
        let Some(path) = std::env::var_os("FASTSPICE_STEPTRACE") else {
            return;
        };
        let Some(st) = sim.last_stats() else { return };
        let mut out = String::with_capacity(st.step_trace.len() * 48);
        for r in &st.step_trace {
            out.push_str(&format!(
                "{:e} {:e} {} {} {} {} {} {:.4}\n",
                r.t, r.h, r.lim, r.ord, r.rej_newton, r.rej_lte, r.iters, r.est_ratio
            ));
        }
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = f.write_all(out.as_bytes());
        }
    }

    /// `FASTSPICE_LTETRACE=<file>`: diagnostics only; appends one line per
    /// `fs_core::LteRec`: `kind t h est ord who` with `who` the limiting LTE state's instance
    /// (`C:`/`L:`/`Q:` name), a device group (`G:`), `strict`, or the flipped decision's
    /// instance (kind 2).
    fn write_ltetrace(sim: &Sim, p: &fs_core::Plan) {
        let Some(path) = std::env::var_os("FASTSPICE_LTETRACE") else {
            return;
        };
        let Some(st) = sim.last_stats() else { return };
        let (ln, gn, dn) = (p.lte_names(), p.group_names(), p.decision_names());
        let mut out = String::with_capacity(st.lte_trace.len() * 64);
        for r in &st.lte_trace {
            let w = r.who as usize;
            let who = if r.kind == 2 {
                dn.get(w).map_or("-", |s| s.as_str())
            } else if r.who == u32::MAX - 1 {
                "strict"
            } else if r.who == u32::MAX {
                "-"
            } else if r.who & (1 << 31) != 0 {
                gn.get(w & 0x7fff_ffff).map_or("-", |s| s.as_str())
            } else {
                ln.get(w).map_or("-", |s| s.as_str())
            };
            out.push_str(&format!(
                "{} {:e} {:e} {:e} {} {}\n",
                r.kind, r.t, r.h, r.est, r.ord, who
            ));
        }
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = f.write_all(out.as_bytes());
        }
    }

    /// `FASTSPICE_S1OFF=<file>`: diagnostics only; appends one line with the
    /// nonlinear groups that have no FSSPEC-2 S1 rule (`-` if S1 stayed on), then one
    /// `S1FAIL` line per group that failed S1 tests (`NewtonDiag::s1_fail_lines`).
    fn write_s1off(sim: &Sim) {
        let Some(path) = std::env::var_os("FASTSPICE_S1OFF") else {
            return;
        };
        let Some(d) = sim.newton_diag() else { return };
        let out = format!("S1OFF {}\n{}", d.s1_off_line(), d.s1_fail_lines());
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = f.write_all(out.as_bytes());
        }
    }

    /// `FASTSPICE_ITERTRACE=<file>`: diagnostics only; appends the Newton
    /// diagnostics report and one line per transient attempt (`fs_core::ndiag::ItTrace`).
    fn write_itertrace(sim: &Sim, p: &fs_core::Plan) {
        // `FASTSPICE_BPPROBE=<file>`: the bypass upper-bound probe
        if let (Some(path), Some(bp)) = (
            std::env::var_os("FASTSPICE_BPPROBE"),
            sim.newton_diag()
                .and_then(|d| d.bp.as_ref().map(|b| (b, &d.grp_name))),
        ) {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = f.write_all(bp.0.report(bp.1).as_bytes());
            }
        }
        let Some(path) = std::env::var_os("FASTSPICE_ITERTRACE") else {
            return;
        };
        let Some(d) = sim.newton_diag() else { return };
        let mut out = d.report(p.unknown_names());
        if let Some(it) = &d.it {
            out.push_str(&it.lines);
        }
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = f.write_all(out.as_bytes());
        }
    }

    fn tier(m: Mode) -> ExecTier {
        match m {
            Mode::Run => ExecTier::T1,
            Mode::Ref => ExecTier::T0,
            Mode::Check => ExecTier::Check,
        }
    }
    fn err(e: SimError) -> CoreError {
        err_partial(e, Partial::default())
    }
    /// The `.log` line of a failed analysis: LTspice 17's wording where it has one
    /// (`Fatal Error: Analysis:  Time step too small; time = <t>, timestep = <h>`, fixture
    /// gen/gen_37.log; `initial timepoint` at t = 0, gen_71.log; fastspice cannot name LTspice's
    /// `trouble with node` and leaves it out), else `Fatal Error: ` and fastspice's message.
    pub fn fatal_line(e: &SimError) -> String {
        use fs_out::fmt::g6;
        let tts = "Fatal Error: Analysis:  Time step too small";
        match e {
            SimError::TimestepTooSmall { t, .. } if *t == 0.0 => {
                format!("{tts}; initial timepoint")
            }
            SimError::TimestepTooSmall { t, h, .. } => {
                format!("{tts}; time = {}, timestep = {}", g6(*t), g6(*h))
            }
            SimError::RescueBudget { t, bound, .. } => {
                format!("{tts}; time = {} (G6 rescue budget: {bound})", g6(*t))
            }
            e => format!("Fatal Error: {e}"),
        }
    }
    fn err_partial(e: SimError, mut partial: Partial) -> CoreError {
        partial.log.fatal = fatal_line(&e);
        let label = match &e {
            SimError::Mismatch(d) => return CoreError::Mismatch(d.to_string()),
            SimError::OpDeclined { key, .. } | SimError::RunDeclined { key, .. } => {
                return CoreError::Decline {
                    key: (*key).to_string(),
                    message: e.to_string(),
                    loc: None,
                };
            }
            SimError::OpFailed { .. } => "op failed",
            SimError::TimestepTooSmall { .. } => "timestep too small",
            SimError::RescueBudget { .. } => "rescue budget",
            SimError::Diverged { .. } => "diverged",
            SimError::FpEnv(_) => "fp environment",
            SimError::NoAnalysis(_) => "no analysis",
            SimError::Internal(_) => "engine internal",
            #[allow(unreachable_patterns)] // variants added later
            _ => "failed",
        };
        CoreError::Failed(label, e.to_string(), partial)
    }
    /// Unchecked-step counters (stats.json; reporting
    /// only). Names are stable (read by `xtask tier1`, `e2e`, `gates`); a name ending in `_max`
    /// merges over `.step` points by maximum, every other counter adds up:
    /// - `unchecked_points`, `unchecked_ps`: points accepted although their LTE estimate fails
    ///   the accept rule (step floor clamp, G6 rescue) and the sum of their steps in ps;
    /// - `unchecked_step_ps_max`: the largest such step in ps;
    /// - `unchecked_frac_ppm_max`: `unchecked_ps` over the `.tran` stop time, ppm;
    /// - `unchecked_step_rel_ppm_max`: the largest unchecked step over the maximum step, ppm;
    /// - `node_abs_mv_max`: the largest `|v|` of a node unknown at an accepted point, mV;
    /// - `node_rel_milli_max`: that over the source scale (largest independent voltage source
    ///   amplitude or `.ic` value, at least 1 V), times 1000;
    /// - `src_scale_mv_max`: the source scale in mV.
    ///
    /// Values are rounded to integers (saturating; NaN as `u64::MAX`).
    fn unchecked_counters(u: &fs_core::Unchecked) -> Counters {
        let q = |x: f64| {
            if x.is_nan() {
                u64::MAX
            } else {
                x.round() as u64
            }
        };
        let ratio = |a: f64, b: f64| if b > 0.0 { a / b } else { 0.0 };
        vec![
            ("unchecked_points", u.points),
            ("unchecked_ps", q(u.time * 1e12)),
            ("unchecked_step_ps_max", q(u.step_max * 1e12)),
            ("unchecked_frac_ppm_max", q(ratio(u.time, u.tstop) * 1e6)),
            (
                "unchecked_step_rel_ppm_max",
                q(ratio(u.step_max, u.maxstep) * 1e6),
            ),
            ("node_abs_mv_max", q(u.node_abs_max * 1e3)),
            (
                "node_rel_milli_max",
                q(ratio(u.node_abs_max, u.src_scale) * 1e3),
            ),
            ("src_scale_mv_max", q(u.src_scale * 1e3)),
        ]
    }

    fn done(s: RunStats, lu: &LuJitReport) -> CoreRun {
        let op_line = |p: OpPath| match p {
            OpPath::Direct => Some("Direct Newton iteration for .op point succeeded.".to_string()),
            OpPath::Gmin => {
                Some("Gmin stepping succeeded in finding the operating point.".to_string())
            }
            OpPath::Source => {
                Some("Source stepping succeeded in finding the operating point.".to_string())
            }
            OpPath::Uic => Some(
                "Per .tran options, skipping operating point for transient analysis.".to_string(),
            ),
            OpPath::Inspection => Some(".OP point found by inspection.".to_string()),
            OpPath::Skipped => Some(
                "Trouble finding operating point....skipping operating point for Transient \
                 analysis."
                    .to_string(),
            ),
            OpPath::PseudoTran => Some(format!(
                "Pseudo Transient succeeded in finding the operating point at {}.",
                lt_time(s.ptran_time)
            )),
            OpPath::None => None,
        };
        let op_message = op_line(s.op_path);
        // LTspice logs the OP method of every `.dc` point its continuation did not solve
        // (probe tests/decks/core/itl2/t3_5, one line per such point)
        let mut point_messages: Vec<String> = s
            .dc_point_paths
            .iter()
            .filter_map(|&p| op_line(p))
            .collect();
        let g = &s.guards;
        let mut counters = vec![
            ("points", s.points),
            ("rows", s.rows),
            ("rejected", s.rejected),
            ("rejected_newton", s.rejected_newton),
            ("rejected_lte", s.rejected_lte),
            ("iterations", s.iterations),
            ("op_iterations", s.op_iterations),
            ("gmin_step_bound", s.gmin_step_bound),
            ("loads", s.loads),
            ("solves", s.solves),
            ("reorders", s.reorders),
            ("pivot_failures", s.pivot_failures),
            ("lu_fallbacks", s.lu_fallbacks),
            ("lu_branch_moved", s.lu_branch_moved),
            ("lu_branch_risk", s.lu_branch_risk),
            ("newton_failures", s.newton_failures),
            ("iter1_tests", s.iter1_tests),
            ("iter1_passes", s.iter1_passes),
            ("consistency_failures", s.consistency_failures),
            ("elte_aborts", s.elte_aborts),
            ("predictions", s.predictions),
            ("cool_periods", s.cool_periods),
            ("cool_skips", s.cool_skips),
            ("lda_off", s.lda_off as u64),
            ("elte_false", s.elte_false),
            ("elte_cool_skips", s.elte_cool_skips),
            ("g1", g.g1),
            ("g2_fired", g.g2_fired),
            ("g2_confirmed", g.g2_confirmed),
            ("g2_saturated", g.g2_saturated),
            ("g2_floor", g.g2_floor),
            ("g2_floor_nf", g.g2_floor_nf),
            ("g2_floor_dc", g.g2_floor_dc),
            ("g2_unguarded", g.g2_unguarded),
            ("g12_jump", g.g12_jump),
            ("valt_points", g.valt_points),
            ("valt_sustained", g.valt_sustained),
            ("valt_run_max", g.valt_run_max),
            ("g3_fired", g.g3_fired),
            ("g3_saturated", g.g3_saturated),
            ("g3_vetoed", g.g3_vetoed),
            ("g3_flux_held", g.g3_flux_held),
            ("g3_floor_held", g.g3_floor_held),
            ("g18_fired", g.g18_fired),
            ("g18_saturated", g.g18_saturated),
            ("g18_sync", g.g18_sync),
            ("g18_junction", g.g18_junction),
            ("g18_jpairs", g.g18_jpairs),
            ("lte_unresolved", g.lte_unresolved),
            ("g21", g.g21),
            ("g4_flips", g.g4_flips),
            ("g4_restarts", g.g4_restarts),
            ("g4_suspensions", g.g4_suspensions),
            ("g4_rate_held", g.g4_rate_held),
            ("g4_rate_physical", g.g4_rate_physical),
            ("g4_knee_held", g.g4_knee_held),
            ("ncut", g.ncut),
            ("itl_cuts", g.itl_cuts),
            ("itl_backstop", g.itl_backstop),
            ("itl_probes", g.itl_probes),
            ("nfcap_points", g.nfcap_points),
            ("g5_blocked", g.g5_blocked),
            ("g5_itl", g.g5_itl),
            ("band_vrej", g.band_vrej),
            ("limcuts", g.limcuts),
            ("xcuts", g.xcuts),
            ("xdcuts", g.xdcuts),
            ("btrips", g.btrips),
            ("xhcuts", g.xhcuts),
            ("xhunlatch", g.xhunlatch),
            ("xhlatched", g.xhlatched),
            ("xhbe", g.xhbe),
            ("swlocs", g.swlocs),
            ("swloc_jumps", g.swloc_jumps),
            ("swloc_held", g.swloc_held),
            ("swloc_ltex", g.swloc_ltex),
            ("swloc_rejumps", g.swloc_rejumps),
            ("swloc_relocs", g.swloc_relocs),
            ("swloc_yields", g.swloc_yields),
            ("vgrows", g.vgrows),
            ("g6_entries", g.g6_entries),
            ("g6_points", g.g6_points),
            ("g6_raises", g.g6_raises),
            ("g6_bk_cross", g.g6_bk_cross),
            ("g6_slow_windows", g.g6_slow_windows),
            ("g6_slow_windows_med", g.g6_slow_windows_med),
            ("g6_med_proj_points", g.g6_med_proj_points),
            ("g6_uncontrolled", g.g6_uncontrolled),
            // simulated time without error control, in ps (counters are integers)
            (
                "g6_uncontrolled_ps",
                (g.g6_uncontrolled_time * 1e12).round() as u64,
            ),
            // G6 detector: Def Con points the LTE test would have rejected, and the largest
            // h/est among them in percent
            ("g6_lte_fail", g.g6_lte_fail),
            ("g6_lte_worst_pct", (g.g6_lte_worst * 100.0).round() as u64),
            // highest Def Con heightened-gmin level (gmin * 2^(level+1) on switches)
            ("g6_gmin_level", g.g6_gmin_level as u64),
            ("g6_gmin_capped", g.g6_gmin_capped),
            ("g6_gmin_hi_points", g.g6_gmin_hi_points),
            ("g6_law_points", g.g6_law_points),
            ("g6_law_rejects", g.g6_law_rejects),
            ("g23_checks", g.g23_checks),
            ("g23_rejects", g.g23_rejects),
            ("g24_accepts", g.g24_accepts),
            ("g24_floors", g.g24_floors),
            ("g24_retries", g.g24_retries),
            // LTE-exempt floor-step time, in fs (counters are integers)
            ("g24_time_fs", (g.g24_time * 1e15).round() as u64),
            ("g7", g.g7),
            ("g7_waived", g.g7_waived),
            ("g7_void", g.g7_void),
            ("g17", g.g17),
            ("g17_kept", g.g17_kept),
            ("g17_continued", g.g17_continued),
            ("g17_saturated", g.g17_saturated),
            ("g17_unresolved", g.g17_unresolved),
            // Accepted points carrying an unresolved inaccurate solve; the worst backward
            // error among them in multiples of the G17 limit (saturating; u64::MAX if NaN/inf)
            ("g17_acc_points", g.g17_acc_points),
            (
                "g17_acc_worst_x",
                (g.g17_acc_worst / fs_spec::guards::G17_OMEGA).ceil() as u64,
            ),
            ("g17_refines", g.g17_refines),
            ("g17_cands", g.g17_cands),
            ("g17_checks", g.g17_checks),
            ("g17_watch", g.g17_watch),
            ("g17_grown", g.g17_grown),
            ("g17_cw_skipped", g.g17_cw_skipped),
            ("g17_stall", g.g17_stall),
            ("res_passes", g.res_passes),
            ("res_saved", g.res_saved),
            // (report-only, only with FASTSPICE_G17_CW): checked candidates whose normwise
            // backward error passed G17 and the componentwise one (the probe's) failed, and those
            // whose componentwise refinement leaves the node-test tolerance
            ("g17_cw_hidden", g.g17_cw_hidden),
            ("g17_cw_sig", g.g17_cw_sig),
            // G17 error-bound gate: bounds estimated, gate firings
            ("g17_ferr", g.g17_ferr),
            ("g17_cw_prov", g.g17_cw_prov),
            ("g17_cw_reord", g.g17_cw_reord),
            ("g17_cw_engaged", g.g17_cw_engaged),
            ("g17_cw_disengaged", g.g17_cw_disengaged),
            ("g17_repivots", g.g17_repivots),
            ("g17_reorders", g.g17_reorders),
            ("g19_trials", g.g19_trials),
            ("g19_engaged", g.g19_engaged),
            ("g19_refines", g.g19_refines),
            ("g19_disengaged", g.g19_disengaged),
            ("g7_waive_saturated", g.g7_waive_saturated),
            ("g8_excluded", g.g8_excluded),
            ("g9_holds", g.g9_holds),
            ("g9_consistent", g.g9_consistent),
            ("g9_inconsistent", g.g9_inconsistent),
            ("g9_saturated", g.g9_saturated),
            ("kink_searches", g.kink_searches),
            ("kink_found", g.kink_found),
            ("kink_loads", g.kink_loads),
            ("kink_miss_max", g.kink_miss_max),
            ("kink_off", g.kink_off),
            ("kink_off_at", g.kink_off_at),
            ("g13_singular", g.g13_singular),
            ("g13_holds", g.g13_holds),
            ("g13_saturated", g.g13_saturated),
            ("g13_nojacob", g.g13_nojacob),
            ("g15", g.g15),
            ("fn_unmet", g.fn_unmet),
            ("g15_saturated", g.g15_saturated),
            ("op_env", g.op_env),
            ("g12_points", g.g12_points),
            ("g16_points", g.g16_points),
            ("g16_cuts", g.g16_cuts),
            ("g16_cut_bound", g.g16_cut_bound),
            ("mos_region_points", g.mos_region_points),
            ("mos_region_lte_blind", g.mos_region_lte_blind),
            ("lu_iterations", lu.iterations),
            ("lu_t2_iterations", lu.t2_iterations),
            ("lu_jit_compiles", lu.compiles),
            ("lu_jit_errors", lu.errors),
            // the fast engine's LU program at the end of the run: factor fma pairs, L+U
            // entries (0 without a program)
            ("lu_pairs", lu.program.map_or(0, |i| i.pairs)),
            ("lu_entries", lu.program.map_or(0, |i| i.entries as u64)),
            // step-factorization reuse (one-entry reuse + multi-entry cache)
            ("lu_step_factors", lu.step_reuse.0),
            ("lu_step_reused", lu.step_reuse.1),
            ("lu_step_cache_hits", lu.step_reuse.2),
        ];
        counters.extend(unchecked_counters(&s.unchecked));
        // OP last resort: only where it counted (non-firing decks keep their stats.json)
        for (k, v) in [
            ("op_freeze_rounds", g.op_freeze_rounds),
            ("op_freeze_held", g.op_freeze_held),
            ("op_freeze_drift", g.op_freeze_drift),
        ] {
            if v > 0 {
                counters.push((k, v));
            }
        }
        // only where the transient OP was skipped (never silently a normal OP)
        if s.op_skipped > 0 {
            counters.push(("op_skipped", s.op_skipped));
        }
        // only where G-OPPIN found an engaged one-sided clamp at the transient OP:
        // the count and the smallest |I| in pA (hits are finite and nonzero: oppin::detect)
        if !s.oppin.is_empty() {
            let i_min = s
                .oppin
                .iter()
                .map(|h| h.1.abs())
                .fold(f64::INFINITY, |m, a| if a < m { a } else { m });
            counters.extend([
                ("oppin_hits", s.oppin.len() as u64),
                ("oppin_i_min_pa", (i_min * 1e12).round() as u64),
            ]);
        }
        // only where fs_vgrow's delay() replay rule took nodes out of the check
        if s.guards.vgrow_dlnodes > 0 {
            counters.push(("vgrow_dlnodes", s.guards.vgrow_dlnodes));
        }
        // only where the G13 non-root verification triggered (other runs unchanged)
        {
            let g = &s.guards;
            if g.g13n_creep + g.g13n_jump > 0 {
                counters.extend([
                    ("g13n_creep", g.g13n_creep),
                    ("g13n_jump", g.g13n_jump),
                    ("g13n_root", g.g13n_root),
                    ("g13n_nonroot", g.g13n_nonroot),
                    ("g13n_capped", g.g13n_capped),
                    ("g13n_undone", g.g13n_undone),
                    ("g13n_inexact", g.g13n_inexact),
                ]);
            }
        }
        // only where the pseudo-transient OP ran (the counters of every other run unchanged)
        if s.ptran_runs > 0 {
            counters.extend([
                ("ptran_runs", s.ptran_runs),
                ("ptran_steps", s.ptran_steps),
                ("ptran_bound", s.ptran_bound),
                ("ptran_stall", s.ptran_stall),
                // pseudo time of the OP found, in ps (counters are integers)
                ("ptran_time_ps", (s.ptran_time * 1e12).round() as u64),
            ]);
        }
        // only where a post-ptran OP Newton was repeated with a fresh LU order
        if s.ptran_reorder_retry > 0 {
            counters.push(("ptran_reorder_retry", s.ptran_reorder_retry));
        }
        // only where the step bound ended a seeded source-stepping ramp (op.rs 3.)
        if s.src_bound > 0 {
            counters.push(("src_bound", s.src_bound));
        }
        // only where the source stepping from x = 0 ran (op.rs 7.)
        if s.src0_runs > 0 {
            counters.extend([
                ("src0_runs", s.src0_runs),
                ("src0_steps", s.src0_steps),
                ("src0_bound", s.src0_bound),
            ]);
        }
        // only where LTspice's source-step schedule ran (op.rs 8.)
        if s.srclt_runs > 0 {
            counters.extend([
                ("srclt_runs", s.srclt_runs),
                ("srclt_steps", s.srclt_steps),
                ("srclt_bound", s.srclt_bound),
            ]);
        }
        // `.options fs_bloc`: only where it located a jump or held one
        if s.guards.blocs + s.guards.bloc_held > 0 {
            counters.push(("blocs", s.guards.blocs));
            counters.push(("bloc_held", s.guards.bloc_held));
        }
        // Only where a source jumped an edge
        if !s.guards.edges.is_empty() {
            let n = s.guards.edges.iter().map(|g| g.count).sum();
            counters.push(("edges_jumped", n));
        }
        // only where a G6 Newton-limited crawl was rescued
        if s.guards.g6_ncrawl_raises > 0 {
            counters.push(("g6_ncrawl_raises", s.guards.g6_ncrawl_raises));
        }
        // G24 crawl bound: only where G24 retried or the bound fired
        if s.guards.g24_retries > 0 {
            counters.push(("g24_crawl_max", s.guards.g24_crawl_max));
        }
        if s.guards.g24_crawl_stops > 0 {
            counters.push(("g24_crawl_stops", s.guards.g24_crawl_stops));
        }
        // The run is a replay with G24 off from this time on (in ps)
        if let Some(t) = s.guards.g24_replay {
            counters.push(("g24_replays", 1));
            counters.push(("g24_replay_ps", (t * 1e12).round() as u64));
        }
        // only where a below-floor count carried across a Def Con raise or the crawl WARNING
        // fired
        if s.guards.g6_crawl_dc_bridged > 0 || s.guards.g6_crawl_dc_t.is_some() {
            counters.push(("g6_crawl_dc_bridged", s.guards.g6_crawl_dc_bridged));
            counters.push(("g6_crawl_dc_max", s.guards.g6_crawl_dc_max));
            if let Some(t) = s.guards.g6_crawl_dc_t {
                // the crawl WARNING: the time the count first reached the bound, in ps
                counters.push(("g6_crawl_dc_ps", (t * 1e12).round() as u64));
            }
        }
        // only where a `.dc` point fell back to the full `.op` search (sweep.rs)
        if s.dc_op_fallbacks > 0 {
            counters.push(("dc_op_fallbacks", s.dc_op_fallbacks));
        }
        // only where LTspice's source scaling solved an OP (op.rs 9.)
        if s.src_lt_ops > 0 {
            counters.push(("src_lt_ops", s.src_lt_ops));
        }
        // only where op.rs 10. (pseudo transient with node pseudo-capacitance) found an OP
        if s.ptran_pcap_ops > 0 {
            counters.push(("ptran_pcap_ops", s.ptran_pcap_ops));
        }
        // statistics-only device diagnostics (G-A), only where they fired
        for (key, name) in fs_dev::api::STAT_ONLY {
            let n = s
                .diagnostics
                .iter()
                .filter(|d| d.key == key)
                .fold(0u64, |a, d| a.saturating_add(d.count));
            if n > 0 {
                counters.push((name, n));
            }
        }

        // what `.heat` found belongs to its `.step` point
        let (told, notes) = (s.notes.iter().cloned()).partition(|n| n.starts_with(".heat"));
        point_messages.extend::<Vec<String>>(told);
        CoreRun {
            counters,
            end: None,
            hb_failed: s.hb_failed.clone(),
            hb_lines: s.hb_lines.clone(),
            hb_saved: s.hb_saved.iter().map(|h| h.text()).collect(),
            bias: s.bias.clone(),
            lu_peak: lu.program_peak,
            warnings: notes,
            lu_notice: None,
            oppin: s.oppin.clone(),
            op_message,
            point_messages,
            defcon_all: s.guards.defcon_all.clone(),
            defcon_count: s.guards.g6_entries,
            sw_jumps: s.guards.sw_jumps.clone(),
            sw_free: s.guards.sw_free.clone(),
            sw_flips: s.guards.sw_flips.clone(),
            sw_hj: s.guards.sw_hj,
            sw_capflips: s.guards.sw_capflip_count,
            final_time: s.final_time,
            steady: s.steady.as_ref().map(|r| (r.from, r.lines())),
            ahead: s.steady.as_ref().map_or_else(Vec::new, |r| r.ahead.clone()),
            state: None,
            period: s.steady.as_ref().and_then(|r| r.period),
            implausible: s.guards.g12_first.map(|h| {
                format!(
                    "WARNING: implausible node voltage {:.6e} V on unknown #{} at t = {:.6e} s \
                     (step {:.3e} s; G12 limit {:.3e} V; {} such points): the result is likely \
                     corrupted by round-off",
                    h.value, h.unknown, h.t, h.h, h.limit, s.guards.g12_points
                )
            }),
            inaccurate: s.guards.g17_first.map(|h| {
                format!(
                    "WARNING: inaccurate linear solve at {} accepted Newton iterates (first at t = \
                     {:.6e} s, backward error {:.2e}, worst {:.2e}, limit {:.2e}); iterative \
                     refinement did not give an iterate within the Newton tolerance: the result \
                     may be wrong by more than the tolerance there",
                    s.guards.g17_unresolved,
                    h.t,
                    h.omega,
                    h.worst,
                    fs_spec::guards::G17_OMEGA
                )
            }),
            unguarded: s.guards.g2_unguarded_first.map(|h| {
                format!(
                    "WARNING: unguarded voltage jump to {:.6e} V on unknown #{} at t = {:.6e} s \
                     (step {:.3e} s; G2 envelope {:.3e} V; {} such points): the G2 jump guard \
                     had spent its {} firings on this node, so the jump was accepted without \
                     a retry; the result may contain non-physical spikes there",
                    h.value,
                    h.unknown,
                    h.t,
                    h.h,
                    h.limit,
                    s.guards.g2_unguarded,
                    fs_spec::guards::G2_MAX_FIRE
                )
            }),
            op_freeze: (s.guards.op_freeze_rounds > 0).then(|| {
                format!(
                    "NOTICE: operating point found only by the OP last resort: every \
                     OP method failed; with {} A-device output decision(s) held fixed through \
                     Newton it converged consistently ({} round(s)); LTspice may settle these \
                     decisions differently",
                    s.guards.op_freeze_held, s.guards.op_freeze_rounds
                )
            }),
            roundoff_jump: s.guards.g12_jump_first.map(|h| {
                format!(
                    "WARNING: voltage jump to {:.6e} V on unknown #{} at t = {:.6e} s within one \
                     round-off-scale step of {:.3e} s and back within a few points (limit {:.3e} V = \
                     the node's initial G2 envelope; {} such spikes): no node with capacitance \
                     moves that far in such a step, so the result likely contains a \
                     non-physical spike there",
                    h.value,
                    h.unknown,
                    h.t,
                    h.h,
                    h.limit,
                    s.guards.g12_jump
                )
            }),
            uncontrolled: uncontrolled_warning(
                s.final_time,
                s.guards.g6_uncontrolled_time,
                s.guards.g6_uncontrolled,
            ),
            ring: ring_notice(
                s.guards.g6_med_t,
                s.guards.g6_slow_windows_med,
                s.guards.g6_med_proj_points,
            ),
            tape_over: s.ac_tape_over.map(|o| {
                format!(
                    "NOTICE: the compiled complex LU ({} multiply-adds + ~{} bytes of tape and \
                     lanes) exceeds the G14 budget of {} multiply-adds (raise with .options \
                     fs_lumaxfma=<n>): {} program(s) solved with the literal executor (same \
                     results, slower)",
                    o.fma, o.tape_bytes, o.budget, o.programs
                )
            }),
            creep: (s.guards.g13_singular + s.guards.g13_saturated > 0).then(|| {
                let g = &s.guards;
                let mut w = format!(
                    "G13: {} OP/DC Newton convergence(s) at a singular limit (linear \
                     convergence; a device at a region boundary), {} following attempt(s) \
                     iterated on to a superlinear convergence",
                    g.g13_singular, g.g13_holds
                );
                if g.g13_saturated > 0 {
                    w = format!(
                        "WARNING: {w}; {} attempt(s) after the G13 budget was spent were \
                         accepted unconfirmed: such a point may be a device threshold rather \
                         than a solution",
                        g.g13_saturated
                    );
                }
                w
            }),
            op_pcap: (s.ptran_pcap_ops > 0).then(|| {
                format!(
                    "NOTICE: core:op:ptran-pcap: {} operating point(s) found by the pseudo \
                     transient with node pseudo-capacitance ({:e} F per node in the pseudo-time \
                     steps only), after every other OP method failed; the OP is the plain DC \
                     Newton from its settled point",
                    s.ptran_pcap_ops,
                    fs_spec::op::PTRAN_PCAP
                )
            }),
            fn_unmet: s.guards.fn_unmet_first.as_ref().map(|(t, name)| {
                format!(
                    "WARNING: core:fn-unmet: {} point(s) accepted at which a nonlinear source \
                     does not agree with its own function (first: {name} at t = {t:.6e} s): the \
                     node voltages settled within reltol but the source's value there jumps by \
                     more than its tolerance, and no solution method found a point where both \
                     agree; the source's output and what it drives may be wrong",
                    s.guards.fn_unmet
                )
            }),
            op_beyond: beyond_warning(&s),
            op_loose: s.guards.op_loose_worst.as_ref().map(|(e, name)| {
                format!(
                    "WARNING: core:op:uncertain-node: {} or more operating point(s) with a node voltage \
                     that rounding decides, the largest: V({name}) is known only to +-{e:.1e} V. \
                     Only leakage holds such a node, next to a very small resistance; every \
                     current is settled",
                    s.guards.op_loose
                )
            }),
            stall: (s.guards.g15 + s.guards.g15_saturated > 0).then(|| {
                let g = &s.guards;
                let mut w = format!(
                    "NOTICE: core:op:stall-accept: {} OP/DC Newton iterate(s) accepted at a \
                     device-test stall (G15: the node test held with steps below {:e} of its \
                     tolerance for {} iterations in a row while device convergence tests kept \
                     failing at roundoff level)",
                    g.g15,
                    fs_spec::guards::G15_SIGMA,
                    fs_spec::guards::G15_RUN
                );
                if g.g15_saturated > 0 {
                    w = format!(
                        "WARNING: {w}; {} stall(s) after the G15 budget was spent were not \
                         accepted",
                        g.g15_saturated
                    );
                }
                w
            }),
            crawl: s
                .guards
                .g6_crawl_dc_t
                .filter(|_| s.guards.g6_crawl_dc_warned)
                .map(|t| {
                    format!(
                        "WARNING: G6 crawl: {} consecutive accepted points below the step floor \
                         at t = {:.6e} s (largest count {}); the run may not finish in \
                         reasonable time",
                        fs_spec::guards::G6_DC_CRAWL_POINTS,
                        t,
                        s.guards.g6_crawl_dc_max
                    )
                }),
            bk_sliver: s.guards.g6_bk_cross_first.map(|t| {
                format!(
                    "NOTICE: G6 Def Con raise across a breakpoint: {} breakpoint(s) passed (first \
                     from t = {:.15e} s), either closer than {:e} of the raise step or the end \
                     of a raise that did not converge; the raise stepped across instead of \
                     retrying the failed step",
                    s.guards.g6_bk_cross,
                    t,
                    fs_spec::guards::G6_BK_SLIVER_REL
                )
            }),
            device: s
                .diagnostics
                .iter()
                .filter(|d| d.count > 0 && fs_dev::api::stat_counter(d.key).is_none())
                .cloned()
                .collect(),
            jump: Vec::new(),
            op_skipped: op_skip_warning(&s),
            summary: format!(
                "spec {} tier {} points {} rejected {} iterations {} (op {}) g6 {} lu {}{}{}",
                s.spec,
                s.tier,
                s.points,
                s.rejected,
                s.iterations,
                s.op_iterations,
                s.guards.g6_entries,
                lu.tier.name(),
                lu_t2_field(lu),
                if s.libm_shim { " libm=std-shim" } else { "" }
            ),
        }
    }
    /// The ` t2 N/M` field of the stderr summary (T2 iterations of all LU iterations), only for
    /// a forced tier: in Auto the background compile attaches whenever it finishes, so `N`
    /// depends on wall-clock timing and stays out of the deterministic stderr
    /// (`lu_t2_iterations` in stats.json keeps it as performance telemetry).
    fn lu_t2_field(lu: &fs_core::LuJitReport) -> String {
        match lu.tier {
            fs_core::LuTier::Auto => String::new(),
            _ => format!(" t2 {}/{}", lu.t2_iterations, lu.iterations),
        }
    }
    /// G12's warning names the unknown (`#k` -> `V(node)`).
    fn name_g12(run: &mut CoreRun, sim: &Sim, p: &fs_core::Plan) {
        let hit = sim.last_stats().and_then(|s| s.guards.g12_first);
        if let (Some(line), Some(h)) = (run.implausible.as_mut(), hit) {
            if let Some(n) = p.unknown_names().get(h.unknown as usize) {
                *line = line.replace(&format!("unknown #{}", h.unknown), &format!("V({n})"));
            }
        }
        // the G2 exhaustion and round-off jump notices likewise
        let hit = sim.last_stats().and_then(|s| s.guards.g12_jump_first);
        if let (Some(line), Some(h)) = (run.roundoff_jump.as_mut(), hit) {
            if let Some(n) = p.unknown_names().get(h.unknown as usize) {
                *line = line.replace(&format!("unknown #{}", h.unknown), &format!("V({n})"));
            }
        }
        let hit = sim.last_stats().and_then(|s| s.guards.g2_unguarded_first);
        if let (Some(line), Some(h)) = (run.unguarded.as_mut(), hit) {
            if let Some(n) = p.unknown_names().get(h.unknown as usize) {
                *line = line.replace(&format!("unknown #{}", h.unknown), &format!("V({n})"));
            }
        }
    }
    /// `Sim::set_notice`: a warn-only guard's line on stderr at the moment it fires.
    fn live_notice(w: &str) {
        crate::notices::eprint(w);
    }
    /// G16's notice lines (instance names from the plan): the first `G16_NOTICE_MAX` hits,
    /// then the total.
    /// Also on a failed run (the partial stats of `Sim::last_stats`).
    fn g16_lines(sim: &Sim, p: &fs_core::Plan) -> Vec<String> {
        let mut out = Vec::new();
        let Some(g) = sim.last_stats().map(|s| &s.guards) else {
            return out;
        };
        if g.g16_points == 0 {
            return out;
        }
        let inst = &p.circuit().instances;
        for h in &g.g16_hits {
            let name = inst.get(h.inst as usize).map_or("?", |x| x.name.as_str());
            out.push(format!(
                "NOTICE: G16 long Newton path across a discrete-state change at t = {:.6e} s \
                 (step {:.3e} s, {} Newton iterations, {} decision(s) changed, first of {}): \
                 multi-stable state (counters, latches) may have converged to another \
                 solution; compare with a smaller maxstep",
                h.t, h.h, h.loads, h.changed, name
            ));
        }
        out.push(format!(
            "G16: {} accepted point(s) with a long Newton path (>= {} iterations) across a \
             discrete-state change ({} listed)",
            g.g16_points,
            fs_spec::guards::G16_MIN_LOADS,
            g.g16_hits.len()
        ));
        out
    }
    /// The G16 step cut's lines (`.options fs_g16cut`): the cuts, and a WARNING when steps
    /// were accepted at the cut's bound. Also on a failed run (the partial stats of
    /// `Sim::last_stats`).
    fn g16_cut_lines(sim: &Sim) -> Vec<String> {
        let mut out = Vec::new();
        let Some(g) = sim.last_stats().map(|s| &s.guards) else {
            return out;
        };
        if g.g16_cuts > 0 {
            out.push(format!(
                "NOTICE: G16 step cut: {} step(s) across a discrete-state change retried at a \
                 quarter of the step (.options fs_g16cut)",
                g.g16_cuts
            ));
        }
        if let Some(t) = g.g16_cut_bound_t {
            out.push(format!(
                "WARNING: G16 step cut: {} step(s) accepted at the cut's bound, first at \
                 t = {t:.6e} s: the state change there still needed a long Newton path and may \
                 be wrong; compare with a smaller maxstep",
                g.g16_cut_bound
            ));
        }
        out
    }
    /// The sources that jumped many edges inside long time steps, one WARNING each: with
    /// `.options fs_bedge=0`, or where the bounds of the search held it.
    fn edge_lines(sim: &Sim, p: &fs_core::Plan) -> Vec<String> {
        use fs_spec::guards::{EDGE_WARN, EDGE_WARN_TIME};
        let Some(s) = sim.last_stats() else {
            return Vec::new();
        };
        let part = |g: &fs_core::EdgeHits| g.steps / s.final_time;
        let way = if p.edges_located() {
            "They follow each other too closely to be searched for:"
        } else {
            "Leave out .options fs_bedge=0 (the default finds them), or write the comparison with \
             if(), or"
        };
        (s.guards.edges.iter())
            .filter(|g| g.count >= EDGE_WARN && part(g) >= EDGE_WARN_TIME)
            .map(|g| {
                format!(
                    "WARNING: jumped edges: {} went about {} times from one level to another inside one \
                     time step ({:.2} % of the run), first before t = {:.6e} s; the instants of \
                     these edges are off by up to a step. {way} set maxstep below {:.1e} s",
                    p.circuit().instances[g.inst as usize].name,
                    g.count,
                    100.0 * part(g),
                    g.t,
                    g.width
                )
            })
            .collect()
    }
    /// Never silent: a transient started without its OP is named on stderr, on a
    /// completed run and on one that fails later (`Partial::notes`).
    fn op_skip_warning(s: &RunStats) -> Option<String> {
        (s.op_skipped > 0).then(|| {
            format!(
                "WARNING: core:op:skipped: every OP method failed ({}); the transient ran \
                 without its operating point, from the uic start without the .ic node values \
                 ({} skipped)",
                s.op_skip_reason.as_deref().unwrap_or("no reason recorded"),
                s.op_skipped
            )
        })
    }
    /// Also on a failed run, whose cause it often is. The job says it once per run
    /// (`notices::one_beyond`).
    fn beyond_warning(s: &RunStats) -> Option<String> {
        s.guards.op_beyond.as_ref().map(|(v, name)| {
            format!(
                "WARNING: core:op:beyond: V({name}) = {v:.3e} V in the operating point: this \
                 point cannot be trusted, nor what starts from it. Usual causes: a source or a \
                 gain without a limit, a node without a load"
            )
        })
    }
    /// G21's notice: more than `G21_NOTICE_MIN` order-1 retries in this run.
    /// Also on a failed run (the partial stats of `Sim::last_stats`).
    fn g21_lines(sim: &Sim) -> Vec<String> {
        let n = sim.last_stats().map_or(0, |s| s.guards.g21);
        if n <= fs_spec::guards::G21_NOTICE_MIN {
            return Vec::new();
        }
        vec![format!(
            "NOTICE: G21: {n} trapezoidal steps retried at order 1 (backward Euler) because the \
             limiting charge state had a frozen history (trapezoidal current-error mode); \
             the waveform near those points carries backward Euler's damping"
        )]
    }
    /// The G6 law notice (result-neutral; also on a failed run).
    fn g6_law_lines(sim: &Sim) -> Vec<String> {
        let Some(g) = sim.last_stats().map(|s| &s.guards) else {
            return Vec::new();
        };
        let mut v = Vec::new();
        if g.g6_law_rejects > 0 {
            v.push(format!(
                "NOTICE: G6 heightened gmin: {} Def Con point(s) above the gmin level cap \
                 (fs_g6gminlevel) were rejected because the gmin shunt would carry more than {:.3e} A across a \
                 switch or diode (the device laws would not hold there)",
                g.g6_law_rejects,
                fs_spec::guards::G6_GMIN_LAW_I
            ));
        }
        if g.g6_law_points == 0 {
            return v;
        }
        v.push(format!(
            "NOTICE: G6 heightened gmin: {} accepted point(s) (first at t = {:.6e} s) were solved \
             with a Def Con gmin shunt carrying up to {:.3e} A (limit {:.3e} A) across a switch: \
             the device laws there are off by about that current; compare with a smaller \
             maxstep or a smoother switch model",
            g.g6_law_points,
            g.g6_law_first_t,
            g.g6_law_worst,
            fs_spec::guards::G6_GMIN_LAW_I
        ));
        v
    }
    /// G23: round-off-scale points the double-precision solve did not resolve.
    fn g23_lines(sim: &Sim) -> Vec<String> {
        let n = sim.last_stats().map_or(0, |s| s.guards.g23_rejects);
        if n == 0 {
            return Vec::new();
        }
        vec![format!(
            "NOTICE: G23: {n} point(s) at a round-off-scale step were not resolved by the \
             double-precision solve (one extended-precision refinement step moved them beyond \
             the node tolerance; an ill-conditioned circuit at that step) and were replaced by a \
             Def Con raise"
        )]
    }
    /// G24: floor-step points accepted against a step-error test.
    fn g24_lines(sim: &Sim) -> Vec<String> {
        let Some(g) = sim.last_stats().map(|s| &s.guards) else {
            return Vec::new();
        };
        let mut v = Vec::new();
        if g.g24_accepts > 0 {
            v.push(format!(
                "NOTICE: G24: after {} G23 reject(s) at round-off-scale steps, {} point(s) at the \
                 round-off floor step were accepted although a step-error test rejected them \
                 ({:.3e} s in total; a current kink inside the step whose estimate does not fall \
                 with the step; `.options fs_g24=0` turns the floor off)",
                g.g24_retries, g.g24_accepts, g.g24_time
            ));
        }
        // The crawl bound fired (once per run)
        if g.g24_crawl_stops > 0 {
            v.push(format!(
                "NOTICE: G24: {} G23 reject(s) went to a Def Con raise instead of the round-off \
                 floor step: {} or more accepted points in a row were below the step floor (the \
                 floor points did not lift the step out of the round-off range)",
                g.g24_crawl_stops,
                fs_spec::guards::G24_CRAWL_POINTS
            ));
        }
        // At most one replay
        if let Some(t) = g.g24_replay {
            v.push(format!(
                "NOTICE: G24: the time step collapsed right after the round-off floor step at t = \
                 {t:.6e} s; the run was repeated with the floor off from there on (as with \
                 `.options fs_g24=0`)"
            ));
        }
        v
    }
    /// A failed run keeps its notices (`Partial::notes`, after the OP-skip warning).
    fn with_notes(e: CoreError, notes: Vec<String>) -> CoreError {
        match e {
            CoreError::Failed(l, m, mut part) => {
                part.notes.extend(notes);
                CoreError::Failed(l, m, part)
            }
            e => e,
        }
    }
    /// `done`, plus the check-mode fingerprint as the counter `check_trace` (stats.json; read by
    /// `xtask identity`).
    fn traced(r: Result<RunStats, SimError>, m: Mode, sim: &Sim) -> Result<CoreRun, CoreError> {
        let mut run = match r {
            Ok(s) => done(s, sim.lu_jit_report()),
            Err(e) => {
                // a failed run: keep what it got done for the partial stats.json
                let partial = sim.last_stats().map_or_else(Partial::default, |s| {
                    let run = done(s.clone(), sim.lu_jit_report());
                    // the failing point's log lines so far, in the order of a finished one
                    let mut log: Vec<String> = run
                        .op_message
                        .into_iter()
                        .chain(run.point_messages)
                        .collect();
                    log.extend(
                        run.defcon_all
                            .iter()
                            .map(|&(a, b)| fs_out::log::defcon_line(a, b)),
                    );
                    let notes = [op_skip_warning(s), run.op_beyond];
                    Partial {
                        counters: run.counters,
                        time: s.final_time,
                        notes: notes.into_iter().flatten().collect(),
                        log: Box::new(PartialLog {
                            lines: log,
                            fatal: String::new(),
                        }),
                    }
                });
                return Err(err_partial(e, partial));
            }
        };
        if m == Mode::Check {
            run.counters.push(("check_trace", sim.check_trace()));
        }
        Ok(run)
    }
    /// `FASTSPICE_LU_BLOCK` (see the module docs).
    fn lu_block() -> Result<LuBlock, CoreError> {
        // checked by `diag_env` before any job; `check_plan` callers get the error as a decline
        super::lu_block_env().map_err(|message| CoreError::Decline {
            key: "fs:env:lu_block".into(),
            message,
            loc: None,
        })
    }
    /// The block-path notice and counter of a run (only when a notice exists).
    fn lu_annotate(run: &mut CoreRun, p: &fs_core::Plan) {
        if let Some(n) = p.lu_notice() {
            run.lu_notice = Some(n.to_string());
            run.counters.push(("lu_block", u64::from(p.lu_block())));
        }
    }
    fn plan(
        c: &Arc<Circuit>,
        spec: SpecVersion,
        cache: Option<&fs_core::StepCache>,
    ) -> Result<fs_core::Plan, CoreError> {
        // `FASTSPICE_LU_HYBRID=<k>`: as if the deck ended with `.options fs_luhybrid=<k>`
        // (checked by `diag_env` before any job; `check_plan` callers get the error as a decline)
        let forced;
        let c = match super::lu_hybrid_env() {
            Ok(0) => c,
            Ok(k) => {
                let mut cc = Circuit::clone(c);
                cc.options.other.push(fs_ir::Param {
                    key: "fs_luhybrid".into(),
                    value: fs_ir::Value::Num(f64::from(k)),
                });
                forced = Arc::new(cc);
                &forced
            }
            Err(message) => {
                return Err(CoreError::Decline {
                    key: "fs:env:lu_hybrid".into(),
                    message,
                    loc: None,
                });
            }
        };
        let lu_block = lu_block()?;
        let o = PlanOptions { spec, lu_block };
        match cache {
            Some(k) => fs_core::plan_shared_cached(c, &o, k),
            None => fs_core::plan_shared(c, &o),
        }
        .map_err(|d| CoreError::Decline {
            loc: d.inst.and_then(|i| super::inst_loc(c, i)),
            key: d.key,
            message: d.message,
        })
    }
    /// Working-memory estimate of one simulation of `c` from its S1 plan (the `--jobs` memory
    /// budget); empty (0 bytes) when the planner declines (the run
    /// then stops at that point anyway). The LU counts come from S1's layout: the static
    /// program is not built (it is made only when needed). Per-item weights: see `WORK_*`. With the
    /// caches of the run its analysis of the matrix, most of a large deck's plan, is not made
    /// twice.
    pub fn work_bytes(c: &Arc<Circuit>, spec: SpecVersion, caches: &Caches) -> WorkEst {
        let Ok(p) = plan(c, spec, caches.step.as_ref()) else {
            return WorkEst::default();
        };
        if let Some(k) = &caches.step {
            k.no_simulation();
        }
        let s = p.stats();
        let (entries, pairs) = p.lu_counts();
        let items = s.cells.iter().sum::<usize>() + s.slots + s.states;
        WorkEst {
            pairs,
            entries,
            unknowns: s.unknowns as u64,
            items: items as u64,
        }
    }
    /// Per node group that only capacitors, current outputs and sense inputs hold, the node that gets
    /// the shunt.
    pub fn floating(c: &Arc<Circuit>, spec: SpecVersion) -> Result<Vec<String>, CoreError> {
        let p = plan(c, spec, None)?;
        Ok(p.floating_nodes().iter().map(|n| n.to_string()).collect())
    }
    /// S1 only (`fastspice.plan()` in fs-py): the planner's decline, if any.
    pub fn check_plan(c: &Arc<Circuit>, spec: SpecVersion) -> Result<(), CoreError> {
        plan(c, spec, None).map(|_| ())
    }
    /// The device columns of a `.noise` run of this circuit.
    pub fn noise_names(c: &Arc<Circuit>, spec: SpecVersion) -> Result<Vec<String>, CoreError> {
        Ok(fs_core::noise_names(&plan(c, spec, None)?))
    }
    /// Exit code of [`defer_to_threads`]: this deck is for the build with threads.
    #[cfg(all(target_family = "wasm", not(target_feature = "atomics")))]
    const MT_DEFER_EXIT: i32 = 76;

    /// WebAssembly without threads, with `FASTSPICE_MT_DEFER=1` (set by the npm package next to
    /// `FASTSPICE_MT_THREADS=<n>`): when MT-1's gate would run this plan on more than one thread,
    /// the process ends here with [`MT_DEFER_EXIT`] and the package runs the deck again on the
    /// build with threads. Asked once, at the first analysis of the process (`ask`: a transient or
    /// a sweep), when no result was written yet; an answer costs the parse and the plan only.
    #[cfg(all(target_family = "wasm", not(target_feature = "atomics")))]
    fn defer_to_threads(p: &fs_core::Plan, ask: bool) {
        use std::sync::atomic::{AtomicBool, Ordering};
        static ASKED: AtomicBool = AtomicBool::new(false);
        if !ASKED.swap(true, Ordering::Relaxed)
            && ask
            && std::env::var_os("FASTSPICE_MT_DEFER").is_some_and(|v| v == "1")
            && fs_core::plan_threads(p) > 1
        {
            std::process::exit(MT_DEFER_EXIT);
        }
    }

    /// Rows on a time axis that starts at the trigger of `.pop`.
    struct FromTrigger<'a>(&'a mut dyn RowSink, f64);

    impl RowSink for FromTrigger<'_> {
        fn begin(&mut self, analysis: &str, columns: &[String]) {
            self.0.begin(analysis, columns);
        }
        fn meta(&mut self, meta: &fs_ir::output::RowMeta) {
            self.0.meta(meta);
        }
        fn row(&mut self, t: f64, values: &[f64]) {
            self.0.row(t - self.1, values);
        }
        fn row_flags(&mut self, t: f64, values: &[f64], flags: fs_ir::output::RowFlags) {
            self.0.row_flags(t - self.1, values, flags);
        }
        fn restart(&mut self) {
            self.0.restart();
        }
        fn end(&mut self) {
            self.0.end();
        }
    }

    fn no_pop(d: fs_core::Decline) -> CoreError {
        CoreError::Decline {
            key: d.key,
            message: d.message,
            loc: None,
        }
    }

    type PopArgs<'a> = (Mode, SpecVersion, Option<&'a dyn Fn()>, &'a Caches);

    fn pop_sim<'p>(
        p: &'p fs_core::Plan,
        (_, _, stop, caches): PopArgs<'p>,
    ) -> Result<Sim<'p>, CoreError> {
        let mut sim = Sim::new(p).map_err(err)?;
        sim.set_jit_caches(&caches.inner);
        sim.set_lu_tier(lu_tier());
        if let Some(stop) = stop {
            sim.set_interrupt(stop);
        }
        Ok(sim)
    }

    /// The settled state of `.pop`, the circuit it was found with, its lines in the log.
    fn settle(
        c: &Arc<Circuit>,
        pop: &fs_ir::Pop,
        a: PopArgs<'_>,
    ) -> Result<(fs_core::pop::Settled, Circuit, Vec<String>), CoreError> {
        // (a `.tran` first: only for one are sources held)
        let mut run = Circuit::clone(c);
        if !matches!(run.analyses.first(), Some(fs_ir::Analysis::Tran { .. })) {
            run.analyses = vec![fs_ir::Analysis::Tran {
                tstep: 0.0,
                tstop: pop.maxperiod,
                tstart: 0.0,
                tmax: None,
                uic: pop.uic,
                startup: false,
                steady: fs_ir::SteadyStop::Off,
            }];
        }
        let mut held = fs_core::pop::circuit(&run, None).map_err(no_pop)?;
        let p = plan(&Arc::new(held.clone()), a.1, None)?;
        let s = pop_sim(&p, a)?.find_pop(tier(a.0)).map_err(err)?;
        let what = format!(
            "{} periods run, {} corrections ({} taken back), period {:.9e} s, largest change of a \
             state over it {:.1e} ({}){}",
            s.periods,
            s.passes,
            s.taken_back,
            s.period,
            s.change,
            s.worst,
            match &s.left {
                Some((x, whose)) => format!(", left to the settled state {x:.1e} ({whose})"),
                None => ", a latch, switch or comparator is not the same after it".into(),
            }
        );
        let line = if !s.settled {
            if pop.onfail == 0.0 || !matches!(c.analyses[0], fs_ir::Analysis::Tran { .. }) {
                let text = format!(".pop: no settled state found: {what}");
                return Err(CoreError::Failed("failed", text, Partial::default()));
            }
            format!("WARNING: .pop: no settled state found, the run is an ordinary one: {what}")
        } else if s.change > pop.tol {
            format!(
                "NOTICE: settled state found: {what}, above tol = {:.1e}: the noise of the time \
                 steps",
                pop.tol
            )
        } else {
            format!("pop: settled state found: {what}")
        };
        let mut lines = vec![line];
        if !s.slow.is_empty() {
            for i in &mut run.instances {
                i.flags.idle_in_pop |= s.slow.iter().any(|o| *o.0 == *i.name);
            }
            held = fs_core::pop::circuit(&run, None).map_err(no_pop)?;
            let each: Vec<&str> = s.slow.iter().map(|o| &*o.1).collect();
            lines.push(format!(
                "NOTICE: .pop: sources that do not move during the search are held, for an .ac too: {}",
                each.join(", ")
            ));
        }
        if s.grows > 1.0 + fs_core::pop::GROWS {
            lines.push(format!(
                "WARNING: .pop: this periodic state is unstable: a small change of it is {:.4} times as \
                 large one period later, and a real circuit does not stay in it",
                s.grows
            ));
        }
        Ok((s, held, lines))
    }

    /// `.pop`: the settled state first, then the run from there.
    fn run_pop(
        c: &Arc<Circuit>,
        pop: &fs_ir::Pop,
        a: PopArgs<'_>,
        stats: bool,
        sink: &mut dyn RowSink,
    ) -> Result<CoreRun, CoreError> {
        let (s, _, lines) = settle(c, pop, a)?;
        let span = match (s.settled, pop.onfail < 0.0) {
            (true, _) => s.period * f64::from(pop.cycles),
            (false, true) => 100.0 * pop.maxperiod,
            (false, false) => pop.onfail,
        };
        let mut on = fs_core::pop::circuit(c, Some(&s)).map_err(no_pop)?;
        let most = s.period / 500.0;
        if let Some(fs_ir::Analysis::Tran { tstop, tmax, .. }) = on.analyses.first_mut() {
            if pop.cycles > 0 || !s.settled {
                *tstop = span;
            }
            *tmax = Some(tmax.filter(|t| *t > 0.0 && *t < most).unwrap_or(most));
        }
        let t0 = s.state.time;
        let mut sink = FromTrigger(sink, t0);
        let mut r = run_tran(&Arc::new(on), a.0, a.1, stats, &mut sink, a.2, a.3)?;
        r.warnings
            .retain(|w| !w.starts_with("NOTICE: goes on from a saved state"));
        r.warnings.splice(0..0, lines);
        r.final_time -= t0;
        Ok(r)
    }

    /// `.ac` with `.pop`: the answer of the settled circuit to small tones.
    fn run_pop_ac(
        c: &Arc<Circuit>,
        pop: &fs_ir::Pop,
        a: PopArgs<'_>,
        sink: &mut dyn RowSink,
    ) -> Result<CoreRun, CoreError> {
        let (s, held, mut warnings) = settle(c, pop, a)?;
        let mut pass = |c: &Arc<Circuit>, s: &_, moved: &[_], freqs: &[f64], steps| {
            let p = plan(c, a.1, None)?;
            pop_sim(&p, a)?
                .pop_period(tier(a.0), s, moved, freqs, steps)
                .map_err(err)
        };
        let (r, like) = fs_core::pop::response(c, &held, &s, &mut pass, &no_pop)?;
        sink.begin("ac", &like.columns);
        sink.meta(&fs_ir::output::RowMeta {
            axis_log: r.log,
            tstart: 0.0,
            ..like.meta.clone()
        });
        for (f, row) in r.freqs.iter().zip(&r.rows) {
            let v: Vec<f64> = row.iter().flat_map(|v| [v.re, v.im]).collect();
            sink.row_flags(*f, &v, fs_ir::output::RowFlags::default());
        }
        sink.end();
        for (k, name) in like.columns.iter().enumerate() {
            let at: Vec<_> = r.off.iter().filter(|o| o.0 == k).collect();
            if let (Some(a), Some(z)) = (at.first(), at.last()) {
                let (n, all, from, to) = (at.len(), r.freqs.len(), a.1, z.1);
                let by = 100.0 * at.iter().fold(0.0, |m, o| fs_spec::fmax(m, o.2));
                warnings.push(format!(
                    "WARNING: .ac with .pop: {name} is not settled at {n} of {all} frequencies \
                     ({from:.4e} to {to:.4e} Hz), two sizes of the tone give answers up to {by:.1} % \
                     apart. Do not read a crossover or a margin from it there"
                ));
            }
        }
        warnings.push(format!("pop: {} periods run for the .ac", r.periods));
        Ok(CoreRun {
            warnings,
            ..CoreRun::default()
        })
    }

    pub fn run_tran(
        c: &Arc<Circuit>,
        m: Mode,
        spec: SpecVersion,
        stats: bool,
        sink: &mut dyn RowSink,
        stop: Option<&dyn Fn()>,
        caches: &Caches,
    ) -> Result<CoreRun, CoreError> {
        // (with a start state it is the run from the settled one)
        if let (Some(pop), None) = (&c.pop, &c.tran_start) {
            return run_pop(c, pop, (m, spec, stop, caches), stats, sink);
        }
        let t0 = std::time::Instant::now();
        let p = plan(c, spec, caches.step.as_ref())?;
        let t1 = std::time::Instant::now();
        super::phase("plan", t0);
        #[cfg(all(target_family = "wasm", not(target_feature = "atomics")))]
        defer_to_threads(&p, true);
        let mut sim = Sim::new(&p).map_err(err)?;
        let t2 = std::time::Instant::now();
        super::phase("sim_new", t0);
        sim.set_jit_caches(&caches.inner);
        sim.set_g17_cw_stats(super::g17_cw_on());
        sim.set_op_last_resort(super::op_last_resort_on());
        // The stats-only counters cost work at every point; only `--stats` reads them
        sim.set_stats_counters(stats);
        sim.set_lu_tier(lu_tier());
        sim.set_jit_verifier(jit_verifier());
        sim.set_fs2_ablation(fs2_ablation());
        sim.set_step_trace(std::env::var_os("FASTSPICE_STEPTRACE").is_some());
        sim.set_lte_trace(std::env::var_os("FASTSPICE_LTETRACE").is_some());
        // `FASTSPICE_G4EXTRA=<bits>` (diagnostic, NOT a spec): `Sim::set_g4_extra`
        sim.set_g4_extra(
            std::env::var("FASTSPICE_G4EXTRA")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
        );
        sim.set_fast_diag(fast_diag());
        if std::env::var_os("FASTSPICE_ITERTRACE").is_some() {
            sim.set_iter_trace(true);
        }
        if std::env::var_os("FASTSPICE_BPPROBE").is_some() {
            sim.set_bypass_probe(true);
        }
        if std::env::var_os("FASTSPICE_S1OFF").is_some() {
            sim.set_newton_diag(true);
        }
        if let Some(stop) = stop {
            sim.set_interrupt(stop);
        }
        // G6 crawl WARNING: live, a crawl may be killed before the end-of-run notes
        sim.set_notice(&live_notice);
        let r = if phases_on() {
            let mut ps = PhaseSink {
                inner: sink,
                first: None,
            };
            let r = sim.run_tran(tier(m), &mut ps);
            phases_line(c, [t0, t1, t2], ps.first);
            r
        } else {
            sim.run_tran(tier(m), sink)
        };
        super::phase("tran", t0);
        write_steptrace(&sim);
        write_ltetrace(&sim, &p);
        write_itertrace(&sim, &p);
        write_s1off(&sim);
        // the static held-state notices first, then G16's and G21's (also on a failed run)
        let notes = || {
            [
                p.held_state_notices().to_vec(),
                g16_lines(&sim, &p),
                g16_cut_lines(&sim),
                edge_lines(&sim, &p),
                g21_lines(&sim),
                g6_law_lines(&sim),
                g23_lines(&sim),
                g24_lines(&sim),
            ]
            .concat()
        };
        let mut run = traced(r, m, &sim).map_err(|e| with_notes(e, notes()))?;
        // (its own: where a run from a saved state goes on)
        let own = std::mem::replace(&mut run.warnings, p.floating_warnings().to_vec());
        run.warnings.extend_from_slice(p.line_notices());
        run.warnings.extend(own);
        name_g12(&mut run, &sim, &p);
        run.jump = notes();
        lu_annotate(&mut run, &p);
        run.state = sim.take_state();
        Ok(run)
    }
    /// `.op`; `warm`: the start vector of a warm start (fs-core `Sim::set_op_start`) and
    /// whether the run's solution goes to `CoreRun::end` (`.dc temp` points).
    pub fn run_op(
        c: &Arc<Circuit>,
        m: Mode,
        spec: SpecVersion,
        sink: &mut dyn RowSink,
        stop: Option<&dyn Fn()>,
        caches: &Caches,
        warm: (Option<super::OpStart>, bool),
    ) -> Result<CoreRun, CoreError> {
        let p = plan(c, spec, caches.step.as_ref())?;
        #[cfg(all(target_family = "wasm", not(target_feature = "atomics")))]
        defer_to_threads(&p, false);
        let mut sim = Sim::new(&p).map_err(err)?;
        sim.set_jit_caches(&caches.inner);
        sim.set_g17_cw_stats(super::g17_cw_on());
        sim.set_op_last_resort(super::op_last_resort_on());
        sim.set_lu_tier(lu_tier());
        sim.set_jit_verifier(jit_verifier());
        sim.set_fs2_ablation(fs2_ablation());
        sim.set_fast_diag(fast_diag());
        if let Some(stop) = stop {
            sim.set_interrupt(stop);
        }
        if let Some(x) = warm.0 {
            sim.set_op_start(x);
        }
        if warm.1 {
            sim.keep_op_solution();
        }
        let r = sim.run_op(tier(m), sink);
        let mut run = traced(r, m, &sim)?;
        if warm.1 {
            run.end = Some(Warm::Op(sim.op_solution().clone()));
        }
        (run.warnings).splice(0..0, p.floating_warnings().iter().cloned());
        run.warnings.extend_from_slice(p.line_notices());
        lu_annotate(&mut run, &p);
        Ok(run)
    }
    /// The rows go to both.
    struct Tee<'a>(&'a mut dyn RowSink, &'a mut Waveforms);

    impl RowSink for Tee<'_> {
        fn begin(&mut self, analysis: &str, columns: &[String]) {
            self.0.begin(analysis, columns);
            self.1.begin(analysis, columns);
        }
        fn meta(&mut self, meta: &fs_ir::output::RowMeta) {
            self.0.meta(meta);
        }
        fn row(&mut self, scale: f64, values: &[f64]) {
            self.0.row(scale, values);
            self.1.row(scale, values);
        }
        fn row_flags(&mut self, scale: f64, values: &[f64], flags: fs_ir::output::RowFlags) {
            self.0.row_flags(scale, values, flags);
            self.1.row(scale, values);
        }
        fn end(&mut self) {
            self.0.end();
        }
    }

    /// The short way for circuits that differ from `c` in the elements `names` only; `None`: there
    /// is none.
    pub fn short(
        c: &Arc<Circuit>,
        names: &[String],
        spec: SpecVersion,
        caches: &Caches,
    ) -> Option<Arc<Short>> {
        let p = Arc::new(plan(c, spec, caches.step.as_ref()).ok()?);
        let kept = Sim::new(&p).ok()?.keep_ac(&p, names)?;
        Some(Arc::new(Short {
            kept,
            both: AtomicBool::new(false),
            off: AtomicBool::new(false),
        }))
    }

    /// `.ac`, `.dc`, `.tf`; `hb`: a point of a `.hb` sweep and its start
    /// (fs-core `Sim::run_hb_point`).
    #[allow(clippy::too_many_arguments)]
    pub fn run_small(
        c: &Arc<Circuit>,
        what: Small,
        m: Mode,
        spec: SpecVersion,
        sink: &mut dyn RowSink,
        stop: Option<&dyn Fn()>,
        caches: &Caches,
        mut hb: Option<Option<HbStart>>,
    ) -> Result<CoreRun, CoreError> {
        if let (Some(pop), Small::Ac) = (&c.pop, what) {
            return run_pop_ac(c, pop, (m, spec, stop, caches), sink);
        }
        let t0 = std::time::Instant::now();
        let p = plan(c, spec, caches.step.as_ref())?;
        #[cfg(all(target_family = "wasm", not(target_feature = "atomics")))]
        defer_to_threads(&p, what == Small::Dc);
        let t1 = std::time::Instant::now();
        let mut sim = Sim::new(&p).map_err(err)?;
        let t2 = std::time::Instant::now();
        sim.set_jit_caches(&caches.inner);
        sim.set_g17_cw_stats(super::g17_cw_on());
        sim.set_op_last_resort(super::op_last_resort_on());
        sim.set_lu_tier(lu_tier());
        sim.set_jit_verifier(jit_verifier());
        sim.set_fs2_ablation(fs2_ablation());
        sim.set_fast_diag(fast_diag());
        if let Some(stop) = stop {
            sim.set_interrupt(stop);
        }
        // what is found here stands next to the whole run below, or is the result itself
        let short = (caches.short.as_deref()).filter(|_| what == Small::Ac && m == Mode::Run);
        let (mut found, mut own) = (None, None);
        if let Some(s) = short {
            let mut rows = Waveforms::default();
            if s.both.load(Ordering::Relaxed) {
                own = matches!(sim.run_ac_kept(&s.kept, &mut rows), Ok(Some(_))).then_some(rows);
            } else {
                found = sim.run_ac_kept(&s.kept, sink).transpose();
            }
        }
        let mut seen = Waveforms::default();
        let mut end = None;
        let mut go = |sink: &mut dyn RowSink| match what {
            Small::Ac if found.is_some() => found.take().expect("asked"),
            Small::Ac if own.is_some() => sim.run_ac(tier(m), &mut Tee(sink, &mut seen)),
            Small::Ac => sim.run_ac(tier(m), sink),
            Small::Dc => sim.run_dc(tier(m), sink),
            Small::Tf => sim.run_tf(tier(m), sink),
            Small::Noise => sim.run_noise(tier(m), sink),
            Small::Hb => match hb.take() {
                Some(start) => (sim.run_hb_point(tier(m), sink, start)).map(|(st, e)| {
                    end = e.map(|e| Warm::Hb(Box::new(e)));
                    st
                }),
                None => sim.run_hb(tier(m), sink),
            },
        };
        let r = if phases_on() {
            let mut ps = PhaseSink {
                inner: sink,
                first: None,
            };
            let r = go(&mut ps);
            phases_line(c, [t0, t1, t2], ps.first);
            r
        } else {
            go(sink)
        };
        if let (Some(s), Some(own)) = (short, &own) {
            s.off
                .fetch_or(r.is_ok() && !near(&seen, own), Ordering::Relaxed);
        }
        let mut run = traced(r, m, &sim)?;
        run.end = end;
        // the node and model warnings first, as in `.op` and `.tran`
        (run.warnings).splice(0..0, p.floating_warnings().iter().cloned());
        run.warnings.extend_from_slice(p.line_notices());
        sweep_points(&mut run.counters);
        lu_annotate(&mut run, &p);
        Ok(run)
    }
    /// D4: `points` counts accepted transient points (`RunStats::points`), so a `.ac`, `.dc`,
    /// `.noise` or `.tf` run reported 0 (and a stepped one summed to 0). For these analyses the
    /// stats counter is their sweep points: the rows written, the count LTspice's raw header
    /// (`No. Points`) gives (Tier-1 points ratio, cycles per point). Report only: the engine's
    /// own `RunStats::points` (guard budgets) is unchanged.
    fn sweep_points(counters: &mut [(&'static str, u64)]) {
        let rows = counters.iter().find(|(k, _)| *k == "rows").map(|&(_, v)| v);
        if let (Some(rows), Some(pts)) = (rows, counters.iter_mut().find(|(k, _)| *k == "points")) {
            pts.1 = rows;
        }
    }
}

/// The small-signal and sweep analyses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Small {
    Ac,
    Dc,
    Tf,
    /// `.noise`.
    Noise,
    /// `.hb`.
    Hb,
}

pub use imp::{check_plan, floating, noise_names, run_op, run_small, run_tran, short, work_bytes};

/// G6: the warning (log and stderr) when more than `G6_UNCONTROLLED_WARN` (2 %) of
/// the simulated time `final_time` was accepted without error control (`time` in `points` Def
/// Con points); the run itself goes on up to the 50 % bound.
#[cfg_attr(not(feature = "fs-core-api"), allow(dead_code))]
fn uncontrolled_warning(final_time: f64, time: f64, points: u64) -> Option<String> {
    (final_time > 0.0 && time > fs_spec::guards::G6_UNCONTROLLED_WARN * final_time).then(|| {
        format!(
            "WARNING: {:.1} % of the simulated time ({:.6e} s in {} Def Con points) \
             was accepted without error control",
            100.0 * time / final_time,
            time,
            points
        )
    })
}

/// G6: the NOTICE (log only) when from `t0` at least `G6_NOISE_WINDOWS`
/// windows of `G6_CRAWL_POINTS` points in a row were slow by the median rule (at least half of
/// the steps below `G6_NOISE_MEAN_REL` maxstep, frequent LTE rejections) and the run still
/// finished: progress was slow (at most `proj` further points projected to tstop), not wrong
/// by itself; a fast undamped ring (e.g. trapezoidal ringing of a stiff node) does this.
#[cfg_attr(not(feature = "fs-core-api"), allow(dead_code))]
fn ring_notice(t0: Option<f64>, windows: u64, proj: u64) -> Option<String> {
    use fs_spec::guards as gc;
    let t0 = t0?;
    (windows >= u64::from(gc::G6_NOISE_WINDOWS)).then(|| {
        format!(
            "NOTICE: from t = {t0:.6e} s the step stayed LTE-limited: {windows} windows of {} \
             points in a row with most steps below {:e} maxstep and frequent LTE rejections \
             (up to {proj} further points projected to tstop): slow progress, as from a fast \
             undamped ring such as trapezoidal ringing of a stiff node",
            gc::G6_CRAWL_POINTS,
            gc::G6_NOISE_MEAN_REL
        )
    })
}

/// A time as LTspice's log writes it ("268.441 ms", "81.2739 µs", "20005.1 s", "2e+06 s"):
/// 6 significant digits, trailing zeros dropped and the unit `s`; below 1 s an engineering
/// prefix, from 1 s on C's `%g` (no prefix, exponent form from 1e6 on; LTspice 17.2.4 probes:
/// ptrantau sweeps settled at "2003.62 s", "200004 s", "2e+06 s", "2e+08 s").
/// 0 and non-finite values print as Rust's `{}`.
#[cfg_attr(not(feature = "fs-core-api"), allow(dead_code))]
fn lt_time(t: f64) -> String {
    const PRE: [(f64, &str); 5] = [
        (1.0, ""),
        (1e-3, "m"),
        (1e-6, "µ"),
        (1e-9, "n"),
        (1e-12, "p"),
    ];
    let trim = |m: f64| {
        let digits = if m.abs() >= 100.0 {
            3
        } else if m.abs() >= 10.0 {
            4
        } else {
            5
        };
        let s = format!("{m:.digits$}");
        let s = s.trim_end_matches('0').trim_end_matches('.');
        s.to_string()
    };
    if t == 0.0 || !t.is_finite() {
        return format!("{t} s");
    }
    let a = t.abs();
    // `%g` from 1 s on (the exponent of the value rounded to 6 significant digits decides)
    let e5 = format!("{t:.5e}");
    let (mant, exp) = e5.split_once('e').unwrap_or((&e5, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if exp >= 6 {
        let mant = mant.trim_end_matches('0').trim_end_matches('.');
        return format!("{mant}e+{exp:02} s");
    }
    if exp >= 0 {
        let prec = (5 - exp) as usize;
        let f = format!("{t:.prec$}");
        let f = if prec > 0 {
            f.trim_end_matches('0').trim_end_matches('.')
        } else {
            &f
        };
        return format!("{f} s");
    }
    let (scale, pre) = PRE
        .iter()
        .copied()
        .find(|&(f, _)| a >= f)
        .unwrap_or((1e-15, "f"));
    let m = trim(t / scale);
    // rounding up to 1000 moves to the next prefix ("999.9996 µs" -> "1 ms")
    if m.trim_start_matches('-').starts_with("1000") {
        if let Some(&(f, p)) = PRE.iter().rev().find(|&&(f, _)| f > scale) {
            return format!("{} {p}s", trim(t / f));
        }
    }
    format!("{m} {pre}s")
}

#[cfg(test)]
mod lt_time_tests {
    use super::lt_time;

    /// LTspice's own log lines ("... operating point at 268.441 ms.", "... at 81.2739 µs.").
    #[test]
    fn ltspice_style_times() {
        assert_eq!(lt_time(0.268441), "268.441 ms");
        assert_eq!(lt_time(81.2739e-6), "81.2739 µs");
        assert_eq!(lt_time(1.0), "1 s");
        assert_eq!(lt_time(1.31e7), "1.31e+07 s");
        assert_eq!(lt_time(2003.62), "2003.62 s");
        assert_eq!(lt_time(20005.1), "20005.1 s");
        assert_eq!(lt_time(200004.4), "200004 s");
        assert_eq!(lt_time(2000004.0), "2e+06 s");
        assert_eq!(lt_time(999999.7), "1e+06 s");
        assert_eq!(lt_time(0.9999996), "1 s");
        assert_eq!(lt_time(2.5e-15), "2.5 fs");
        assert_eq!(lt_time(999.9996e-6), "1 ms");
        assert_eq!(lt_time(0.0), "0 s");
    }
}

#[cfg(test)]
mod uncontrolled_tests {
    use super::uncontrolled_warning;

    /// G6's 2 % warning bound: strictly above 2 % of the simulated time.
    #[test]
    fn warns_above_two_percent_only() {
        assert_eq!(uncontrolled_warning(1.0, 0.02, 7), None);
        assert_eq!(uncontrolled_warning(1.0, 0.019, 7), None);
        assert_eq!(
            uncontrolled_warning(0.0, 0.5, 7),
            None,
            "no simulated time, no warning"
        );
        let w = uncontrolled_warning(1e-3, 2.1e-5, 21).expect("2.1 % warns");
        assert!(w.starts_with("WARNING: 2.1 % of the simulated time"), "{w}");
        assert!(w.contains("in 21 Def Con points"), "{w}");
    }

    /// The ring NOTICE needs a recorded onset and `G6_NOISE_WINDOWS` windows in a row.
    #[test]
    fn ring_notice_from_eight_windows() {
        use super::ring_notice;
        assert_eq!(ring_notice(None, 104, 5_000_000), None);
        assert_eq!(ring_notice(Some(1e-3), 7, 5_000_000), None);
        let w = ring_notice(Some(1.7722e-2), 104, 5_180_000).expect("notice");
        assert!(w.starts_with("NOTICE: from t = 1.772200e-2 s"), "{w}");
        assert!(w.contains("104 windows of 50000 points"), "{w}");
        assert!(w.contains("up to 5180000 further points"), "{w}");
    }
}

#[cfg(all(test, feature = "fs-core-api"))]
mod fatal_line_tests {
    use super::imp::fatal_line;
    use fs_core::SimError;

    /// LTspice 17.2.4's wording (fixtures gen/gen_37.log, gen/gen_71.log), `%g` values.
    #[test]
    fn lt_wording_of_a_failed_analysis() {
        let t = SimError::TimestepTooSmall {
            t: 0.00705963123,
            h: 1.26097e-18,
            g1: None,
        };
        assert_eq!(
            fatal_line(&t),
            "Fatal Error: Analysis:  Time step too small; time = 0.00705963, timestep = 1.26097e-18"
        );
        let t0 = SimError::TimestepTooSmall {
            t: 0.0,
            h: 1e-20,
            g1: None,
        };
        assert_eq!(
            fatal_line(&t0),
            "Fatal Error: Analysis:  Time step too small; initial timepoint"
        );
        let op = SimError::OpFailed { reason: "x".into() };
        assert_eq!(fatal_line(&op), "Fatal Error: operating point failed: x");
    }
}
