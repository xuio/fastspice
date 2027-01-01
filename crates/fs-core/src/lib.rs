//! Planner and runtime.
//!
//! - [`plan`]: capability check and S1 compile into an immutable [`Plan`] (shareable across
//!   `.step` points with the same structure hash).
//! - [`Sim`]: S2..S6 state for one job; tiers T0 (`mod t0`, `#![forbid(unsafe_code)]`) and T1
//!   with T2 LU kernels from fs-jit (`mod jit`, [`LuTier`]); check mode runs T0 and the fast
//!   engine in lockstep with per-iteration hashes ([`ExecTier::Check`]).
//! - The step controller, Newton control, OP sequence and guard decisions are shared code
//!   fed by each tier.
//!
//! See `README.md` for the API and the invariants.

mod ac;
mod acfix;
mod bias;
mod bpprobe;
mod check;
mod coeffs;
mod engine;
mod g16cut;
mod guards;
mod hb;
mod heat;
mod heatround;
mod hooks;
mod inspect;
mod jit;
mod lublk;
mod mt;
mod mtpool;
mod ndiag;
mod net;
mod newton;
mod noise;
mod op;
mod oppin;
mod options;
mod parts;
mod plan;
pub mod pop;
mod sim;
mod spot;
mod steady;
mod steadycheck;
mod steadyjump;
mod stepcache;
mod steprules;
mod sweep;
pub mod swpeak;
mod t0;
mod t1;
mod tran;
mod transtate;

/// The LU backend: fs-lu. Until it landed this was a stand-in module
/// with the same API, so the switch was this one line.
use fs_lu as lu;

pub use acfix::Kept;
#[doc(hidden)]
pub use bpprobe::BypassProbe;
pub use check::DiffReport;
pub use fs_dev::api::{Decline, DevCaches};
pub use fs_jit::JitCache;
pub use hb::{HbStart, PowerTerms, power_terms};
pub use hooks::{COOL_POINTS, ELTE_RATIO};
pub use jit::{JitCaches, LuJitReport, LuTier};
/// S1 ordering rules (`.options fs_luhybrid`; fs-cli checks `FASTSPICE_LU_HYBRID` against
/// [`S1Order::HYBRID_MAX_K`]).
pub use lu::S1Order;
pub use lublk::LuBlock;
pub use mt::{plan_threads, requested_threads, set_max_threads};
#[doc(hidden)]
pub use ndiag::NewtonDiag;
pub use noise::noise_names;
pub use oppin::G_OPPIN_I;
pub use options::{FAST_MODE_REMOVED, FsMode, fsmode, meas_smooth};
pub use parts::parts;
pub use plan::{Plan, PlanOptions, PlanStats, plan, plan_shared, plan_shared_cached, plan_with};
pub use plan::{node_names, terminal_currents};
pub use sim::{
    EdgeHits, ExecTier, G1Cuts, G12Hit, G16Hit, G17Hit, GuardStats, OpPath, OpStart, RunStats, Sim,
    SimError, Unchecked, fp_env_check,
};
pub use steady::SteadyReport;
pub use stepcache::{StepCache, StepCacheStats};
pub use transtate::{INJECT, before_injection};
