//! Guard thresholds. Spec constants: changing one is a.

/// G2: initial envelope factor on max(1 V, max source amplitude, max |.ic|).
pub const G2_ENV_FACTOR: f64 = 10.0;
/// G2: extra factor for nodes driven only by behavioral elements.
pub const G2_BEHAVIORAL_FACTOR: f64 = 1e3;
/// G2: firings per node per analysis before it only logs.
pub const G2_MAX_FIRE: u32 = 8;
/// OP envelope check (fs-core op.rs `op_checked`): a direct
/// Newton OP voltage beyond this factor times the node's G2 envelope (i.e. 100 times the
/// source scale, 1e5 times on behavioral nodes) gets gmin stepping as a second opinion; a
/// second solution with that node inside the limit declines the OP (`core:op:envelope`).
pub const OP_ENV_FACTOR: f64 = 10.0;
/// G3: firings per charge state in any window of `G3_WINDOW` accepted points.
pub const G3_MAX_FIRE: u32 = 4;
pub const G3_WINDOW: u32 = 64;
/// G3: |Δn| must exceed this multiple of the LTE tolerance in charge units, `tol * h`
/// (`tol` is a flow, `|Δn|` a charge).
pub const G3_TOL_FACTOR: f64 = 10.0;
/// G3 band veto: a G3 hit vetoes a band candidate (G5) at
/// most this many times per accepted point; each veto is counted (`g3_vetoed`) and enters the
/// hit states' firing windows (`G3_MAX_FIRE` per `G3_WINDOW`) like a firing.
pub const G3_VETO_MAX: u32 = 3;
/// G3: non-decay threshold |Δn-1| >= this * |Δn-2|.
pub const G3_DECAY: f64 = 0.9;
/// G3: steps forced to order 1 after a firing.
pub const G3_BE_STEPS: u32 = 2;
/// G18 trap ghost current (G18): a
/// trapezoidal candidate whose flow of a charge state alternates in sign over three points while
/// the newest pair nearly cancels, `|i0 + i1| <= G18_NET * (|i0| + |i1|)` (a companion current no
/// charge supports), with `|i0| > G3_TOL_FACTOR * tol`, while a junction or ideal diode on a
/// non-ground node of the state's element crosses its knee in the same step.
pub const G18_NET: f64 = 0.1;
/// G18: rectifier decisions linked per charge state, at most (bounds the links of dense nodes).
pub const G18_RECT_MAX: usize = 16;
/// G18: firings per charge state in any window of `G18_WINDOW` accepted points.
pub const G18_MAX_FIRE: u32 = 4;
pub const G18_WINDOW: u32 = 64;
/// G18 junction link (`.options fs_ghostj`): the
/// junction charge state of a BJT in a complementary latch pair (NPN and PNP, each collector on
/// the other's base, non-ground) is self-linked (a ghost on it is a base current the junction carries at its bias,
/// which can flip a regenerative latch, with no knee crossing to show it). A self-only firing has
/// no knee-crossing or lock-step evidence behind it, so its ghost must exceed this multiple of
/// the knee-linked threshold (`G3_TOL_FACTOR * tol`). Measured margin (private key
/// an external deck and guards/g18_bjt_latch): X = 3, 10 and 30 all keep the latch; X = 1 moves
/// a public DIAC probe 1.1 % off LTspice, X = 10 fires 38 % less than X = 1.
pub const G18_SELF_TOL_X: f64 = 10.0;
/// G18 chatter filter (iteration 2): a linked knee crossing counts only if that decision's
/// previous flip lies more than `G18_QUIET` accepted points back and the G4 rate rule does not
/// hold it (a knee that chatters is not an isolated crossing a ghost can rectify).
/// `.options fs_ghostq=Q` (0..=`G18_QUIET_MAX`, 0 = no filter).
pub const G18_QUIET: u32 = 8;
pub const G18_QUIET_MAX: u32 = 64;
/// G18 lock-step link: a decision of any decision-bearing
/// element whose matrix stamps touch a non-ground terminal of the state's element (a
/// behavioural clamp, a switch, a diode) counts when it flips at the candidate and flipped at
/// each of the last `G18_SYNC` accepted points: it chatters in lock-step with the ringing,
/// i.e. it rectifies the ghost (`.options fs_ghostb=0` = off). At most `G18_RECT_MAX` such
/// links per state.
pub const G18_SYNC: u32 = 2;
/// G4: window, suspend above half, resume below a quarter.
pub const G4_WINDOW: u32 = 64;
/// G4 rate rule (G4): a decision whose previous
/// `G4_RATE_K` flips all lie within the last `G4_WINDOW - 1` accepted points neither restarts
/// nor counts as a G5 event (`.options fs_g4rate=K`, 0..=16, 0 = off). With probation
/// (`.options fs_g4probe`, default on) a decision with `G4_RATE_K` held flips in a row leaves
/// the rule for the rest of the run. Evidence: decision table:
/// Tier 1 geomean 3.85x -> 4.11x vs LTspice, slowest deck 1.14x -> 2.28x.
pub const G4_RATE_K: u32 = 4;
/// `.options fs_g4rate` upper bound (ring entries per decision).
pub const G4_RATE_K_MAX: u32 = 16;
/// G6 (LTspice "Heightened Def Con"): LTspice's minimum step. Measured: accepted
/// steps of exactly 1e-18 s before Def Con on two external decks; no smaller step
/// in any LTspice trace (a private Def Con deck: 9.76e-19 = 1e-18 at t ~ 5e-4 in its time format).
pub const G6_HMIN: f64 = 1e-18;
/// G6 guard (not measured): the minimum step is at least this times `t`, so that a step
/// always advances time (~4.5 ulps of t; LTspice's smallest measured step relative to t is
/// 2e-15, the same private deck at 0.5 ms).
pub const G6_HMIN_REL: f64 = 1e-15;
/// G6: the step of a Def Con raise ("Changing Tseed to 1e-09" in LTspice's log; every jump in
/// the measured Def Con intervals is 1e-9 s or the distance to the next breakpoint).
pub const G6_DEFCON_STEP: f64 = 1e-9;
/// G6: raises in one Def Con interval before "Timestep too small" (LTspice prints one '+' per
/// raise after the first and fails at 50: LTspice log of an external deck).
pub const G6_MAX_RAISES: u32 = 50;
/// G6 raise escalation (fastspice rule, not measured in LTspice):
/// raises 1..=AFTER of one Def Con interval use `G6_DEFCON_STEP` (LTspice's measured jump);
/// raise `n > AFTER` uses `G6_DEFCON_STEP * 2^(n - AFTER)` (still capped by maxstep, device and
/// source caps and the next breakpoint). Repeating the identical step sequence can only differ
/// by the heightened gmin (a Newton 2-cycle at the step floor that no 1e-9 s raise leaves,
/// G6).
pub const G6_ESCALATE_AFTER: u32 = 25;
/// G6 heightened-gmin cap (fastspice rule): raise `n` of
/// one Def Con interval uses the gmin level `min(n, G6_GMIN_MAX_LEVEL)`, i.e. at most
/// `gmin * 2^(G6_GMIN_MAX_LEVEL + 1)`; further raises only escalate the step
/// (`G6_ESCALATE_AFTER`) and still end at `G6_MAX_RAISES`. Uncapped, an interval of ~45 raises
/// put `2^46 gmin` = 70 S across every switch and junction: the accepted Def Con point solved a
/// circuit with its switches shorted (silent-wrong result). LTspice was measured at
/// levels 29-31 at gmin 1e-12 (q-dcsw, G6; ring6n_sw: 30). `.options fs_g6gminlevel=K` overrides it.
pub const G6_GMIN_MAX_LEVEL: u32 = 30;
/// G6 safety counter (stats only): accepted points solved with a heightened gmin boost
/// (above the run's gmin) larger than this, in S (`g6_gmin_hi_points`).
pub const G6_GMIN_HI_BOOST: f64 = 1e-6;
/// G6 law notice (result-neutral): an accepted point whose heightened-gmin shunt current
/// estimate `boost * |V|` (the largest voltage across a boosted gmin stamp,
/// `Group::defcon_gmin_vmax`) exceeds this many A is counted (`g6_law_points`) and named in a
/// NOTICE: the device laws there are off by about that current.
pub const G6_GMIN_LAW_I: f64 = 0.02;
/// G6 breakpoint sliver (fastspice rule, not measured in LTspice)
/// a raise is clamped to the next breakpoint (LTspice's measured jump) unless that
/// breakpoint is closer than this times the raise step. Such a breakpoint counts as reached at
/// `t` (the landing handling at `t`), and the raise steps across it: the
/// clamp would retry the very step that failed (a sliver left by the rounding of `t`, e.g.
/// 1.95e-17 s at t = 8.97e-4 s), every raise identical up to gmin, until "Timestep too small".
/// LTspice itself takes such sliver steps (fixtures meas/tr1, meas/modtrap_rows), so outside a
/// Def Con raise the breakpoint handling is unchanged.
pub const G6_BK_SLIVER_REL: f64 = 1e-6;
/// (The G6 bound on uncontrolled points per analysis, `max(1000, 1 %)`, was removed
/// every Def Con point takes a raise, so their number is bounded by
/// `G6_MAX_RAISES` per interval, and LTspice has no such bound; gen_98 needs ~2700.)
/// G6 safety net "Def Con stall" (not measured in LTspice):
/// the last `G6_STALL_WINDOW` Def Con points of an analysis (consecutive in the sequence of Def
/// Con points, normally accepted points between them do not count) advanced the simulated time by
/// less than `G6_STALL_FLOORS` floors of `G6_STALL_FLOOR_REL x maxstep` -> "Timestep too small"
/// (RescueBudget "Def Con stall"). It cannot fire before `G6_STALL_WINDOW` Def Con points.
/// Measured margins (tree): gen_98 completes with a minimum of 3.86e4
/// floors per 1000 Def Con points; the stuck decks gen_25/gen_62 advance 0.013 floors.
pub const G6_STALL_WINDOW: usize = 1000;
/// G6 "Def Con stall": minimum simulated-time advance over the window, in floors.
pub const G6_STALL_FLOORS: f64 = 10.0;
/// G6 "Def Con stall": the floor, relative to maxstep.
pub const G6_STALL_FLOOR_REL: f64 = 1e-5;
/// G6 safety net: Newton iterations of one transient
/// analysis (accepted and rejected attempts, the OP excluded) above `max(NW_MIN, NW_PER_POINT x
/// accepted points)` end the run ("Newton work per analysis"). The point bounds cap points, not
/// work: a deck failing Newton at every step could run for hours before them (18.7M loads
/// for 1025 points, ~19000 per point). Healthy corpus runs spend at most 10 iterations per point
/// over the whole run (461 external + failing decks, e2e at 9dca01bc/a2ca9187), but a switch
/// chattering in Def Con legitimately spends far more (LTspice finishes the same decks):
/// `tests/decks/g6` up to 1224 per point (dcsw_gear; ring1n5_sw 1099, ring6n_sw 808;
/// 200 stopped them). 5000 = `G6_MAX_RAISES` x the default Newton limit (100), the
/// work of one complete 50-raise interval per point: 4x above that chatter, ~4x below.
pub const G6_NW_MIN: u64 = 1_000_000;
pub const G6_NW_PER_POINT: f64 = 5000.0;
/// G6 safety net: the simulated time of one Def Con interval, in maxsteps.
pub const G6_MAX_SPAN_MAXSTEPS: f64 = 32.0;
/// G6 safety net: the simulated time accepted without error control (Def Con points) per
/// analysis, as a fraction of `tstop` (0.02 0.5, since
/// LTspice spends 8 % (ring6n_sw) and 35 % (ring1n5_sw) of tstop in Def Con on sliding-mode
/// chatter and finishes; above `G6_UNCONTROLLED_WARN` the run warns instead).
pub const G6_UNCONTROLLED_FRACTION: f64 = 0.5;
/// G6: above this fraction of tstop without error control, the run warns (log and stderr).
pub const G6_UNCONTROLLED_WARN: f64 = 0.02;
/// G6 Def Con notice (warn only, outputs unchanged):
/// a transient whose Def Con intervals are at least `G6_NOTICE_INTERVALS` and touch at least
/// `G6_NOTICE_MIN_BINS` of `G6_NOTICE_BINS` equal time bins of `[0, tstop]` ("recurrence", not
/// one startup cluster) warns, as does any `.tran .meas` decided inside a Def Con interval.
/// Not measured in LTspice (which prints only the intervals): the switching edges were
/// uncontrolled in both engines and their edge `.meas` differed silently.
pub const G6_NOTICE_INTERVALS: usize = 100;
/// G6 Def Con notice: time bins of `[0, tstop]`.
pub const G6_NOTICE_BINS: usize = 20;
/// G6 Def Con notice: touched bins for "recurrence".
pub const G6_NOTICE_MIN_BINS: usize = 10;
/// G6 Def Con notice: intervals kept per analysis (16 bytes each, 16 MiB at most; the log
/// lists them all; `g6_entries` counts all). A run with more says so in its log.
pub const G6_NOTICE_KEEP: usize = 1 << 20;
/// switch-peak notice (output only): switch state jumps kept per analysis (8 bytes each,
/// 8 MiB at most; only switches that close into a capacitance-free node group are logged).
pub const SW_JUMP_KEEP: usize = 1 << 20;
/// switch-peak notice: a MAX/MIN decided at most this many accepted points after such a
/// switch state jump is "decided by the jump".
pub const SWPEAK_POINTS: usize = 3;
/// switch-spike notice (output only; fs-out `meas::switch_spike`): a MAX/MIN/PP extremum
/// right after a hard S/W switch flip is a spike when, by the end of the flip's window, the
/// waveform has come back from it by at least this share of its excursion from the pre-flip
/// value (a jump that stays is no spike).
pub const SWSPIKE_DECAY: f64 = 0.5;
/// .. and when the extremum beats every sample outside the window by at least this
/// share of the measured interval's range (immaterial spikes stay silent).
pub const SWSPIKE_MATERIAL: f64 = 0.01;
/// G6 safety net (not measured): a *crawl* is more than `G6_CRAWL_POINTS` points
/// in a row accepted by the normal rule with a step below the old step floor `max(2 delmin,
/// 1e-5 maxstep)` (rb's rescue threshold; Def Con points neither count nor reset). Without the
/// floor as a step limit nothing else bounds an LTE-limited run at 1e-18..1e-14 s steps
/// (g7_island without G7, generated decks that LTspice finishes in < 0.1 s); LTspice-like runs
/// take a few such points per edge.
pub const G6_CRAWL_POINTS: u32 = 50_000;
/// G6 safety net, *Def Con crawl*: more than `G6_DC_CRAWL_POINTS`
/// accepted points below the crawl floor (normal points and Def Con points)
/// where the only points at or above the floor in between are the first normal point after a
/// Def Con point (it runs at the raise step and would reset the `G6_CRAWL_POINTS` count after
/// every raise). Warn only (decks
/// that finish, also in LTspice, crawl as long as those that never end, measured by fuzz
/// timing runs): reaching the bound prints the `WARNING: G6 crawl` line once
/// per run, the run goes on unchanged; `.options fs_dccrawl=0` silences it.
pub const G6_DC_CRAWL_POINTS: u32 = G6_CRAWL_POINTS;
/// G6 safety net, *noise crawl*: windows of `G6_CRAWL_POINTS` normally accepted
/// points; a window is *slow* when its mean step is below `G6_NOISE_MEAN_REL * maxstep` AND it
/// saw at least `G6_NOISE_REJECT_FRAC * G6_CRAWL_POINTS` LTE rejections (an erratic, LTE-limited
/// step). `G6_NOISE_WINDOWS` slow windows in a row end the run ("Timestep too small") only when
/// finishing at the last window's mean step would take more than `G6_NOISE_PROJ_POINTS` further
/// points (a work bound, not an LTspice rule). LTspice has no point
/// budget, and the window statistics do not separate a noise crawl from legitimate switching
/// activity: two external decks (LTspice ok in 17 s / 32 s) crawl
/// at ~3e-5 maxstep with 12-14 % LTE rejections for their last 2-4 % of tstop and complete in
/// ~1.1M / 1.0M points, exactly like generated deck gen_22 without Rpar (3.2e-5 maxstep, 14 %,
/// 27M points to tstop; LTspice fails "Time step too small" there by its own Def Con rule). The
/// old bound (8 windows, no projection) stopped all three. Smooth fine stepping has no
/// rejections (5 GHz sine, 12M points, 0 rejections in both simulators). Off with `.options
/// fs_crawl=0` (both crawl bounds).
pub const G6_NOISE_MEAN_REL: f64 = 1e-4;
pub const G6_NOISE_REJECT_FRAC: f64 = 0.05;
pub const G6_NOISE_WINDOWS: u32 = 8;
/// Projected further points (`(tstop - t) / mean step of the last slow window`) above which a
/// noise crawl ends the run: 1e8 points are >= ~100 s at the cheapest per-point cost we measure
/// (~1 us, tiny decks on M4/M5) and hours for LTspice (~3x our per-point cost), so the bound
/// fires only on runs no user waits for; a crawl that stops advancing (`mean step 0`) projects
/// to infinity and still ends at once.
pub const G6_NOISE_PROJ_POINTS: f64 = 1e8;
/// G7: first Newton iteration at which attainable precision is considered.
pub const G7_MIN_ITER: u32 = 8;
/// G9: first Newton iteration at which a 2-cycle triggers branch hold.
pub const G9_MIN_ITER: u32 = 6;
/// G9 budget per analysis: `max(MIN, FRACTION * accepted points)` holds, then log only.
pub const G9_MIN_BUDGET: u64 = 1000;
pub const G9_BUDGET_FRACTION: f64 = 0.01;
/// G13 creep (not measured): in an OP/DC Newton, a converged iteration is not
/// accepted while the tolerance-normalized step has shrunk by a ratio in
/// `[G13_RATIO_LO, G13_RATIO_HI]` for the last `G13_RUN` unlimited iterations in a row: linear
/// convergence at rate ~1/2 is Newton's signature of a singular Jacobian at the limit (a
/// tangent root, or a minimum of |f| that is no root: a device at its threshold), where a
/// small step says nothing about the residual. Newton continues (same limit).
/// Exempt: a run whose last step is largest at a `NoJacob` B source's unknown
/// (a fixed point that converges linearly by design; LTspice accepts it at the tolerance).
pub const G13_RATIO_LO: f64 = 0.4;
pub const G13_RATIO_HI: f64 = 0.6;
pub const G13_RUN: u32 = 4;
/// G13 non-root verification (`.options fs_g13n`): in an OP/DC Newton, a
/// converged unlimited FLOAT iteration k whose KCL residual at x_{k-1} is above roundoff
/// (`G13N_ROUND`) triggers when it is not superlinear: the last step ratio is at least
/// `G13_RATIO_LO` (creep), or the residual ratio `R_k / R_{k-1}` exceeds `G13N_JUMP` times the
/// step ratio `s_k / s_{k-1}` (the Jacobian jumped: a small step says nothing about the
/// residual; a kink). Triggered, the iterate is held and Newton continues: a later converged
/// iteration without a trigger is accepted (a root); an iteration that leaves the node
/// tolerance or limits a device ends the attempt (`NFail::NonRoot`); after `G13N_HOLD_MAX`
/// held iterations a converged iterate is accepted (an exact double root converges linearly).
pub const G13N_JUMP: f64 = 10.0;
pub const G13N_HOLD_MAX: u32 = 20;
/// G13n triggers only at iteration k >= 3 and where the residual ratio `R_k / R_{k-1}` is at least
/// `G13N_RMIN` (the residual did not converge superlinearly); the jump test also needs the
/// previous residual above `G13N_RFLOOR` (scans of the public decks: every false
/// trigger had a superlinear residual, k = 2, or both residuals at the device-evaluation noise floor).
pub const G13N_RMIN: f64 = 0.01;
/// Floor of the G13n jump test's previous residual (A): `R_{k-1} > max(abstol, G13N_RFLOOR)`. Device
/// currents carry evaluation roundoff that the row's own sum does not bound; a deck with abstol far
/// below 1 pA (decl4/vd_theta_dc 1e-18, devprobe/q_bv2 1e-15) stalls at R ~ 1e-14 (same scan).
pub const G13N_RFLOOR: f64 = 1e-12;
/// A node row's residual `|rhs - A x|` counts as zero below `G13N_ROUND * EPSILON * (|rhs| +
/// sum |a x|)` (the roundoff of the row's own sum).
pub const G13N_ROUND: f64 = 64.0;
/// G13 budget per analysis: `max(MIN, FRACTION * (points + rows))` holds, then log only.
pub const G13_MIN_BUDGET: u64 = 1000;
pub const G13_BUDGET_FRACTION: f64 = 0.01;
/// G15 device-test stall: in
/// an OP/DC Newton, an iterate is accepted after `G15_RUN` unlimited FLOAT iterations in a row
/// whose node test held, whose device convergence tests failed (not waived by G7) and whose
/// tolerance-normalized step stayed at or below `G15_SIGMA`: the iteration stagnates at
/// roundoff level below the node tolerance (devprobe q_dc1). Never when the node test fails.
/// Measured (2026-10-10, all public decks + private gates decks): stall runs that end in a
/// normal convergence are <= 16 iterations at sigma 1e-3 (m3_dc; 36 at 1e-2, 90 at 1e-1);
/// q_dc1's are 82 in its direct Newton and >= 20 in every attempt. R = 2 x 16.
pub const G15_RUN: u32 = 32;
pub const G15_SIGMA: f64 = 1e-3;
/// G15 budget per analysis: `max(MIN, FRACTION * (points + rows))` acceptances, then log only.
pub const G15_MIN_BUDGET: u64 = 100;
pub const G15_BUDGET_FRACTION: f64 = 0.01;
/// G7: unit roundoff used in the attainable-precision bound `|A^-1| eps (|A||x| + |b|)`.
pub const G7_EPS: f64 = f64::EPSILON;
/// G7 precondition: per unknown kind, the largest attainable-precision estimate
/// must not exceed this fraction of the largest unknown of the kind (3 significant digits),
/// else the estimate is void and G7 grants nothing.
pub const G7_E_REL: f64 = 1e-3;
/// G7 per-device waiver budget per analysis: `MIN + FRACTION * accepted points` (OP/DC: rows
/// written) waived Newton convergences, then log only. One waiver per accepted point on average (plus
/// MIN): a roundoff-limited deck can need one at most points (71 % on an external deck), while waived
/// attempts that keep being rejected exhaust it.
pub const G7_WAIVE_MIN: u64 = 1000;
pub const G7_WAIVE_FRACTION: f64 = 1.0;
/// G12 implausible value (warn + flag, never changes the integration): an
/// accepted node voltage above this factor times the node's initial G2 envelope (`10 *` the
/// source scale, `1e3 *` that on behavioral nodes), i.e. 1e7 times the largest source
/// amplitude / `.ic`. Not measured: a value this far outside every source's scale comes from a
/// round-off-dominated (ill-conditioned) step rather than from the circuit (probe sc_nodz:
/// 1.3e12 V on a 5 V / 15 kV-IC circuit, LTspice 903 V).
pub const G12_FACTOR: f64 = 1e6;
/// G12 stop: a G12 hit whose node jumped by more than its G12
/// limit within one accepted step of at most this factor times the G6 minimum step
/// `hmin(t) = max(G6_HMIN, G6_HMIN_REL * t)` (i.e. `<= max(1 fs, 1e-12 t)`) ends the run
/// (`SimError::Diverged`) instead of warning. At such a step every capacitor is a
/// `C/h >= 1e15 C` conductance: a jump of 1e7 times the source scale there is round-off
/// garbage, not circuit behaviour (an external deck: Def Con at 2.609e-4 s, then a 4.8e-16 s step
/// to 9.5e5 V that passed the LTE test because its tolerance scales with the bogus 2e14 A, then
/// 5e8 V at 1e-18 s; 96 % of the run above the G12 limit while LTspice stays at 6 V). Resolved
/// steps (an LC ring of 3e7 V, `g12_kick`) only warn as before. Off with `.options fs_g12stop=0`.
pub const G12_STOP_HMIN_FACTOR: f64 = 1e3;
/// G24 round-off step floor: armed only by a G23 reject (whose retry
/// runs at the floor step instead of a Def Con raise, once per accepted point) and disarmed by the
/// next normally accepted point; while armed the step-error tests (LTE, strict LTE,
/// G5 band, band voltage guard) do not cut a step below `G24_FLOOR_FACTOR` times the G12 stop
/// step (`G24_FLOOR_FACTOR * G12_STOP_HMIN_FACTOR * hmin(t)`, 1e-14 s for t <= 1 ms), and a
/// converged attempt at that floor which only a step-error test rejects is accepted. Above the
/// G12 stop step, so G23 does not check the floor points. `.options fs_g24=<factor>`, 0 off.
pub const G24_FLOOR_FACTOR: f64 = 10.0;
/// G24: the most floor points in a row accepted against a step-error test. An order-k charge
/// estimate spans k + 1 steps, so a kink inside one step contaminates the estimates of that
/// step and the next k (k <= 2); a longer run is not a kink and is controlled as before.
pub const G24_MAX_RUN: u32 = 3;
/// G24 crawl bound: no G24 floor retry once this many normally accepted
/// points in a row lie below the G6 crawl floor `max(2 delmin, 1e-5 maxstep)` (the `G6_CRAWL_POINTS`
/// count, also when `fs_crawl=0`); the G23 reject goes to the Def Con raise, as with `fs_g24=0`.
/// A floor that lifts the step out of the round-off range costs a few points per retry; one whose
/// points the step-error tests cut straight back to a round-off-scale step only cycles
/// (seen on one deck: 17-point cycles of 3.6e-13 s until the G6 crawl budget stopped the run after 2935
/// retries). A quarter of the budget, as fast mode's crawl fallback (`FastGuard` (e)), leaves the
/// Def Con path three quarters of it.
pub const G24_CRAWL_POINTS: u32 = G6_CRAWL_POINTS / 4;
/// G14 LU size budget: the default largest number of factor multiply-adds
/// (fma pairs, `fs_lu::ProgramInfo::pairs`) of one LU program. Program memory is ~40 bytes per
/// multiply-add at its build peak (the pair lists plus two T1 tapes), so this is ~4 GB.
/// A program above the budget is never allocated: the plan declines (static order) or the run
/// stops with an error (a reorder). `.options fs_lumaxfma=<n>` raises it up to
/// `G14_LU_FMA_CAP`. Measured (every program of every deck, run mode):
/// largest program 12,836,464 fma (pg_rc100, static, n = 10002); public tests/decks
/// 17,117 (bench_e1600_900001; the G14 test decks excepted), gates corpus 6,026, Tier 1 20,877;
/// the default is 7.8x the largest. Trips: ibmpg2t (static), c7552's singular recovery
/// (5.4e9 fma). The compiled complex LU of AC/noise counts its tape and lane
/// buffers (of `fs_lu::G14_AC_LANES` lanes on every platform) in
/// `G14_BYTES_PER_FMA` units on top of the program's multiply-adds; over the budget
/// the sweep runs the literal executor (same results) with a NOTICE in the log and on stderr.
pub const G14_LU_MAX_FMA: u64 = 100_000_000;
/// G14 hard caps of the 32-bit program and tape indices (not configurable): at most 2^30
/// multiply-adds and 2^27 L+U entries keep every index below 2^32 (the factor tape takes at
/// most `2 * fma + 10 * entries` words).
pub const G14_LU_FMA_CAP: u64 = 1 << 30;
/// G14 loop tier: a real-LU program over the pair budget (`fs_lumaxfma`) but within
/// `G14_LU_LOOP_FMA` multiply-adds (and `G14_LU_ENTRIES_CAP` entries) is built without pair
/// lists (memory O(L+U entries)) and factored by the left-looking column kernel, bitwise equal to
/// the pair program of the same pivots; it declines only above this time budget (~1e10
/// multiply-adds is ~10 s per factorization on one core, and bounds the ordering/layout work of
/// a decline). `.options fs_luloopfma=<n>` sets it (0 = no loop tier, at most
/// `G14_LU_LOOP_FMA_MAX`). Not used for circuits with .ac/.noise/.tf (the complex LU has no loop
/// tier).
pub const G14_LU_LOOP_FMA: u64 = 10_000_000_000;
pub const G14_LU_LOOP_FMA_MAX: u64 = 1_000_000_000_000;
pub const G14_LU_ENTRIES_CAP: u64 = 1 << 27;
/// G14 memory estimate for messages: bytes per multiply-add at the build peak (b2mem: pair
/// lists 8 B, two factor tapes ~17 B, scheduler items ~16 B transient).
pub const G14_BYTES_PER_FMA: u64 = 40;
/// G14b block LU budget (D4 2026-10-10): a program over the G14
/// budget takes the block path if its block program fits both limits, counted
/// before allocation: factor storage + indices at most `G14B_MAX_BYTES` (8 B per value incl.
/// padding, 4 B per row index, 32 B per supernode) and at most `G14B_MAX_FMA` multiply-adds per
/// factorisation (padding included; ~10 s at 5e9 multiply-adds per second). Measured with the
/// nested-dissection order (superlu M1a): ibmpg2t..6t need 0.39e9..1.87e10 multiply-adds and
/// 0.07..1.6 GB.
pub const G14B_MAX_BYTES: u64 = 4 << 30;
pub const G14B_MAX_FMA: u64 = 50_000_000_000;
/// G16 Newton jump notice (warn only, never changes the integration): an
/// accepted transient point whose Newton needed at least `G16_MIN_LOADS` loads and at which a
/// decision of a discrete-state element (B source, switch, A-device) differs from the
/// previous accepted point. Measured 2026-10-10 (loads of such points):
/// known basin hops 15-17 (tests/decks/guards/newton_jump_counter_nofault with step-stage
/// outputs before the bracketing fixes: 24 counts instead of 8; now
/// the public control is its behavioural-source chain, e2e_njump) and 21 (private b6b3,
/// without the bracketing); correct runs of the same decks
/// <= 14. Firing at 15: tests/decks 1 of 2243 decks (1 point), gates corpus 5 of 268 decks
/// (22 points); at 12: 3 / 8 decks; at 20: 0 / 3 decks but the public control is missed.
pub const G16_MIN_LOADS: u64 = 15;
/// G16: notice lines per analysis (the first hits); the total is always reported.
pub const G16_NOTICE_MAX: usize = 5;
/// G16 step cut (`.options fs_g16cut`, opt-in): the loads threshold
/// of `fs_g16cut=1`; how many cuts by 4 below the step that opened the window; the most accepted
/// points a bound hit holds the rule.
pub const G16CUT_LOADS: u64 = 8;
pub const G16CUT_LEVELS: u32 = 3;
pub const G16CUT_HOLD_MAX: u64 = 64;
/// The hold starts again at one point after this many opening steps without a firing.
pub const G16CUT_QUIET: f64 = 4.0;

/// G21 frozen trapezoidal history (G21): a run
/// whose G21 firings exceed this count gets a NOTICE (counter `g21` in stats.json always). A
/// firing is one order-1 retry (at most one per accepted point). Measured:
/// public decks fire 1-191 times per run (6 of 2206 transient decks; gen_30 191 in 215k
/// points), the crawl decks > 1e5 times (85859a7e (bfsweep path key)); 1000 separates them.
pub const G21_NOTICE_MIN: u64 = 1000;

/// G22 kink bracketing (C1, G22): a transient
/// FLOAT Newton whose decision bits returned to the pattern of two loads before on
/// `G22_MIN_BACK` flipping loads in a row (a bit 2-cycle: the iterates jump over the interior
/// of a kink, e.g. a 1 kS `limit()` clamp whose band is 0.1 uV wide) bisects between the last
/// two load points. Firing bound: at most `G22_MAX_SEARCHES` searches per Newton attempt and
/// `G22_MAX_LOADS` probe loads per search (2^-30 of the segment: far below any tolerance).
/// Per-run no-progress bound: after `G22_MAX_MISSES` searches in a row that found no
/// load point inside a kink, G22 is off for the rest of the transient run (a chattering switch
/// deck, tests/decks/g6/ring6n_sw.net, otherwise searched on every attempt without one find
/// and its stepping collapsed: 280x the points of the run without G22). 256 from data
/// (at b1abcd64b): the longest no-find runs of the firing Tier-L decks are 121, 4
/// and 1 (they stay as without the bound); ring6n_sw takes 2981 points (2613 without G22,
/// 2776 at 64, 4070 at 1024); C1 k7e077ca0 (no-find run 435) switches off at its 458th search
/// and still converges (1783719 points, 1783970 without the bound).
pub const G22_MIN_BACK: u32 = 2;
pub const G22_MAX_SEARCHES: u32 = 2;
pub const G22_MAX_LOADS: u32 = 30;
pub const G22_MAX_MISSES: u32 = 256;

/// G17 linear-solve accuracy: largest accepted normwise backward error
/// `max|b - A x| / max(|A||x| + |b|)` of a solve that Newton may accept (and the componentwise
/// probe's bound, see `G17_TAU`). Threshold pivoting at
/// `pivrel` 1e-3 bounds the growth per step only (factor 1e3); ibmpg1t's transient program grew
/// entries by 2.3e9 and solved with backward errors up to 2.8e-5 (maxerr 0.3 V, silent). A
/// sound LU solve stays near `eps`; see the `G17_OMEGA` measurements.
pub const G17_OMEGA: f64 = 1.0 / (1u64 << 30) as f64;
/// G17 componentwise probe: a checked solve whose
/// normwise error passes but whose componentwise error exceeds `G17_OMEGA` is refined on the
/// componentwise error, and G17 fires only if the refined iterate moved some unknown beyond the
/// tolerance of its kind (`reltol` times the largest unknown of that kind plus `vntol` or
/// `abstol`); the probe runs only while the factors use a pivot order from an earlier attempt
/// and a reorder is allowed, since under a fresh order such a failure is the conditioning of the
/// matrix. Watch mode, baseline and refinement stay normwise. A row is measured
/// componentwise, `|r_i| / (|A_i||x| + |b_i|)`, unless that denominator is at most `G17_TAU * n *
/// eps * (max_j |A_ij| ||x||_inf + |b_i|)` (Arioli, Demmel, Duff 1989: 1000), where roundoff of
/// other components dominates it and `max_j |A_ij| ||x||_inf` is added. Why: MNA rows differ in
/// scale by many decades (`C/h` rows near a tiny step, hold rows); a normwise error hid a stale
/// pivot (row of a 1e10 `C/h` node pivoting a clamp node's column through its 1 Meg coupling)
/// that solved the clamp node to 1e-2 V instead of 2e-9 V at omega 2e-10.
pub const G17_TAU: f64 = 1000.0;
/// G17 error-bound gate: a componentwise
/// refinement of a candidate whose probe is skipped (fresh order) or does not fire is applied
/// only when some unknown moved beyond its node-test tolerance AND by more than `G17_FERR_MARGIN`
/// times the forward-error bound of the refined iterate, `FERR = || |A^-1| (|r| + (m_i + 1) eps
/// (|A||x| + |b|)) ||_inf` (LAPACK dgerfs; `m_i` the entries of row i), estimated by Hager-Higham
/// (4 solves). Moving by more than `2 FERR` proves the unrefined iterate farther from the exact
/// solution of the linear system than the refined one; the margin covers the estimator, which
/// is a lower bound (in practice within a factor 3). Roundoff of an ill-conditioned matrix gives
/// moves within `FERR` (probes decl4/vd_theta_*: 1e-14 A branch currents), LU growth of a
/// well-conditioned one moves far beyond it (probe: 0.28-1.86 V).
pub const G17_FERR_MARGIN: f64 = 16.0;
/// G17 sticky error-bound mode: a provable
/// gate firing engages the analysis, and every Newton attempt then starts in exact-Newton mode
/// (every solve refined on both measures); the analysis disengages after this many consecutive
/// Newton iterations without a provable refinement (as `G19_QUIET`). Why: a grown pivot order
/// that a reorder reproduces (probe n=7, J=1e-6) makes the first converged iterate of
/// every time step provably wrong again; one continuation per step spent the per-analysis
/// budget (`G17_CONT_MIN` 1000) after 1000 of 1031 steps and left 0.28 V errors.
pub const G17_CW_QUIET: u32 = 64;
/// G17 refinement solves per Newton iteration before the run is declined
/// (`core:matrix:inaccurate`). ibmpg1t's worst solve needs 3.
pub const G17_MAX_REFINE: u32 = 4;
/// G17 stall rule: from this Newton iteration on, an iteration whose node
/// test failed with no device limited is a G17 candidate checked every time. A solve error
/// that changes between iterations by more than the node tolerance otherwise keeps the node
/// test failing with no candidate to check (4 private G18 decks crawled to the iteration limit
/// at every step and timed out; the rule ends 3 of them). Same threshold as G7 (`G7_MIN_ITER`).
pub const G17_STALL_ITER: u32 = 8;
/// G17 continuation budget per analysis: `max(MIN, FRACTION * (points + rows))` converged
/// iterates whose refined iterate lies outside the node tolerance may let Newton continue
/// from it; beyond the budget such an iterate is kept unrefined and counted as unresolved.
pub const G17_CONT_MIN: u64 = 1000;
pub const G17_CONT_FRACTION: f64 = 0.01;
/// G17 reorder: such a converged iterate under a pivot order not computed in
/// this Newton attempt first gets a fresh pivot order (the iteration is repeated); budget
/// `max(MIN, FRACTION * (points + rows))` reorders per analysis. One external deck: one reorder
/// ended 5683 firings (a stale early pivot order) and their 4793 rejections.
pub const G17_REORDER_MIN: u64 = 16;
pub const G17_REORDER_FRACTION: f64 = 0.001;
/// G19 sticky refinement (G19): an engaged transient analysis switches the
/// refinement off after this many consecutive transient solves whose correction passed the
/// node test against the unrefined iterate, a solve not refined (at or below `G19_OMEGA`) included (the
/// roundoff no longer matters).
pub const G19_QUIET: u32 = 64;
/// G19: a solve is refined (trial or engaged) only when its componentwise backward error
/// `max_i |r_i| / (|b_i| + sum_j |A_ij||x_j|)` exceeds this (2^-30, as `G17_OMEGA`). A
/// backward-stable solve stays within a small multiple of the unit roundoff times the row
/// length; there the residual is at its own roundoff floor and a correction is noise (fs-core
/// probes `g7_accepts_roundoff_limited_islands`: a large C/h history current, 45 Newton
/// rejections when such corrections were applied).
pub const G19_OMEGA: f64 = 1.0 / (1u64 << 30) as f64;
/// G17 check schedule: the backward error costs one pass over the matrix
/// (on decks accepting one solve per step ~18 % of the run: too much for every candidate). It
/// is computed for the first `G17_WARM` candidates after every LU reorder (a new pivot order:
/// where growth starts), for every `G17_EVERY`-th candidate, and for every candidate once any
/// computed backward error of the analysis exceeded `G17_WATCH` (a sound solve stays near
/// `eps`; 2^-40 is 2^10 below `G17_OMEGA`, an early warning of growth).
pub const G17_WARM: u32 = 32;
pub const G17_EVERY: u64 = 32;
pub const G17_WATCH: f64 = 1.0 / (1u64 << 40) as f64;
/// G17 pivot-move indicator: a candidate off the `G17_EVERY` schedule is
/// checked when some pivot of its factors differs by more than this factor (either way) from
/// the same pivot in the last factorization of the current order whose check passed (backward
/// error <= `G17_WATCH`). A stale order's growth comes from values that changed under it; the
/// pivots carry that change (synthetic shift test: pivot 1 -> d). Gates corpus (255 decks):
/// 0.1 % of off-schedule candidates move a pivot by > 16.
pub const G17_PIVMOVE: f64 = 16.0;

/// D35 fast mode fallback guards: each evaluates a sliding window of
/// `FAST_WINDOW` events; a firing switches the analysis to the LT-compat acceptance rules (the
/// 0.5h/0.9h windows and G5) for the rest of the run, at fast mode's `trtol` 1 (never looser),
/// and is counted and logged. Not measured yet (F2 skeleton; the bounds are set from the F3/F4
/// reference-gate data).
pub const FAST_WINDOW: u32 = 64;
/// D35 fast mode step rule: the next step is `min(2h, FAST_SAFETY * est)`
/// (also after the order-2 re-estimate).
pub const FAST_SAFETY: f64 = 0.9;
/// D35 fast mode: the LTE `trtol` (a deck's `trtol` is reported and ignored).
pub const FAST_TRTOL: f64 = 1.0;
/// D35 fast mode: a point is accepted iff `est >= FAST_ACCEPT * h`.
pub const FAST_ACCEPT: f64 = 1.0;
/// D35 fast mode: the largest step growth factor per accepted point.
pub const FAST_GROW: f64 = 2.0;
/// D35 fast mode: the node-voltage LTE's tolerance multiplier (0 = off).
pub const FAST_VTOL: f64 = 0.0;
/// D35 fast mode: the node-voltage LTE's part in acceptance (0 = it steers the
/// next step only, 1 = it also rejects once per point, 2 = it rejects whenever it fails).
pub const FAST_VMODE: u8 = 2;
/// D35 fast mode: the step after a breakpoint, as a fraction of
/// `min(saveDelta, span)` (LT-compat 0.1).
pub const FAST_BK_RESTART: f64 = 0.1;
/// (e, in `tran.rs`): a G6 crawl past a quarter of `G6_CRAWL_POINTS` / `G6_NOISE_WINDOWS`.
/// (a) Rescue fraction: more than this fraction of the accepted points were G6 Def Con points
/// (accepted without the LTE test), after at least `FAST_WINDOW` points.
pub const FAST_RESCUE_FRACTION: f64 = 0.05;
/// (b) LTE oscillation: fewer than this fraction of the last `FAST_WINDOW` LTE decisions were
/// acceptances (the estimate does not predict the next step's error).
pub const FAST_MIN_ACCEPT_RATIO: f64 = 0.5;
/// D35 fast mode, Newton-limited crawl: this many Newton failures
/// at steps below the G6 floor within one crawl (no accepted point at or above the floor in
/// between) start a G6 Def Con raise, as a Newton failure at the minimum step does. Tier 1
/// A benchmark deck under fast mode: Newton converged at `hmin` and `2 hmin` and failed at `4 hmin`
/// (a diode's current test, 100 iterations) on every cycle, so the raise (which needs a failure
/// AT `hmin`) never came and 50,000 points crawled at 1e-18 s into the crawl bound; fallback
/// guard (e) switches only the acceptance rule and so cannot leave it. One window's worth of
/// failures: an event approach below the floor takes a few. Since the
/// LT-compat path applies it too (`.options fs_ncrawl=0` restores fast mode only): two private
/// vendor-regulator decks crawled into the bound at 97 us where LTspice 17.2.4 finishes. Since
/// a failure above the floor counts too while a crawl is in progress:
/// private key 856f709d accepted h/8..h/2 below the floor, failed at h just above it, counted 0
/// and ran 50,001 points into the bound.
pub const FAST_CRAWL_NEWTON_FAILS: u32 = FAST_WINDOW;
/// (d) Newton trouble: more than this fraction of the last `FAST_WINDOW` attempts failed to
/// converge (the steps the LTE allows are too large for Newton).
pub const FAST_MAX_NEWTON_FAIL_RATIO: f64 = 0.5;
/// D35 fast mode, T-line wave LTE: floor of the wave estimate as a fraction of the
/// line's delay `Td` (counted per line as `tline:fast-lte-floor`). At `Td/1024` the delayed
/// history is resolved far below the `Td/2` step limit; below it the wave estimate stops
/// shrinking the step and the core's own guards (G6, fast-mode fallback) take over.
pub const FAST_TLINE_FLOOR: f64 = 1.0 / 1024.0;
/// D35 fast mode, T-line delayed corners: a line posts no delayed-corner
/// breakpoint closer than this fraction of `Td` after its previous one (counted per line as
/// `tline:fast-corner-gap`). Bounds the posted breakpoints per line to `16*tstop/Td` (8x the
/// `Td/2` step bound) when corners pile up (chains of lines, dense source corners); a skipped
/// corner is interpolated as in LT-compat mode.
pub const FAST_TLINE_BK_GAP: f64 = 1.0 / 16.0;

/// D35 fast mode device bypass (`fs_dev::api::RunCx::bypass`): a FLOAT load
/// may reuse a device's last model evaluation when each input moved by at most
/// `FAST_BYPASS_KAPPA * (reltol * max(|v|, |v_last|) + vntol)` (a hundredth of the node
/// convergence tolerance) and the bound on its DC current change passes the device tolerance.
/// The probe found 81-86 % of BSIM3 evaluations on the large-transistor test
/// decks within 1e-3 of the node tolerance, 84-88 % within 1e-2.
pub const FAST_BYPASS_KAPPA: f64 = 0.01;

/// LT-compat BSIM3 device bypass
/// (`fs_dev::api::RunCx::bypass_bsim3`): BSIM3 groups bypass with this `kappa` in LT-compat
/// runs unless `.options fs_bypass` sets a value for every kind. Measured on the large-transistor
/// decks (sram_bsim3, ro_bsim3_x10, iscas_c6288_b3): instructions -28..-47 %, waveform
/// change <= 1.1e-4 of range and <= 0.01 ps of edge timing, the fastspice-vs-LTspice error
/// unchanged to 3 digits. MOS1 stays off in LT-compat (its gates band moves are not yet
/// shown to be noise).
pub const LTC_BSIM3_BYPASS_KAPPA: f64 = 0.01;

/// LT-compat BJT device bypass
/// (`fs_dev::api::RunCx::bypass_bjt`): the `kappa` of BJT groups in LT-compat runs unless
/// `.options fs_bypass` sets a value for every kind (`fs_bypass=0` turns it off). Records are
/// attempt-local (one step key). Measured on the bipolar adder slice (x86 instructions
/// -8.7 %, kernel evaluations -42 %); the deviation from the unbypassed run lies inside the
/// reltol x0.98..x1.02 envelope on the adder, MC1648 and LT1056 slices.
pub const LTC_BJT_BYPASS_KAPPA: f64 = 0.01;

/// LT-compat MOS1 device bypass
/// (`fs_dev::api::RunCx::bypass_mos1`): the `kappa` of MOS1 groups in LT-compat runs unless
/// `.options fs_bypass` sets a value for every kind (`fs_bypass=0` turns it off); only groups
/// of at least `BYPASS_MIN_LANES` lanes, transient FLOAT loads from iteration 2 of an attempt
/// (records of the attempt), under the SPICE3 criteria of `mos1::kernel::bypass_ok`.
pub const LTC_MOS1_BYPASS_KAPPA: f64 = 0.01;

/// Device bypass only in groups of at least this many lanes (the
/// BJT's devlanes groups, the diode's): the bypass pays where the device evaluations dominate
/// a load, while in small circuits it saves little and its tolerance-level change of the
/// Newton iterates moves sensitive trajectories (M4, BJT bypass on: bipolar adder slice, 180
/// BJTs, cycles x1.078; MC1648 slice, 10 BJTs, x0.899 with 52 % more rejections).
pub const BYPASS_MIN_LANES: usize = 16;

/// LT-compat diode device bypass
/// (`fs_dev::api::RunCx::bypass_diode`): the `kappa` of diode groups in LT-compat runs unless
/// `.options fs_bypass` sets a value for every kind (`fs_bypass=0` turns it off); only groups
/// of at least `BYPASS_MIN_LANES` lanes. Measured on the bipolar adder slice (x86 instructions
/// -2.4 % on top of the BJT bypass); the deviation lies inside the reltol x0.98..x1.02
/// envelope.
pub const LTC_DIODE_BYPASS_KAPPA: f64 = 0.01;

/// BSIM3 latent lanes (LAT-1; `fs_dev::api::RunCx::latent_bsim3`,
/// `.options fs_latent=<k>`): the default wake factor `k_lat` (0 = off). A latent lane wakes
/// when an input moves by more than `k_lat*(reltol*max(|v|,|v_rec|)+vntol)` from its record or
/// the record's DC current-change bound `2*max|dv|*sum|g| <= reltol*sum|i|+abstol` fails.
/// (LAT-1): on by default with `k_lat = 1` (fast mode and LT-compat;
/// only where BSIM3 bypasses). Measured on sram_bsim3, ro_bsim3_x10, iscas_c6288_b3:
/// instructions -11..-16 %, M4 wall x1.16-1.23, waveform change vs off <= 2.3e-7 V, points
/// unchanged.
pub const LTC_BSIM3_LATENT_K: f64 = 1.0;

/// LAT-1 masked guard: latent loads re-evaluated by the shadow check (true
/// terminal currents against the latent linearization): every one of the first
/// `LAT_SHADOW_WARM` latent loads of a group, then every `LAT_SHADOW_EVERY`-th.
pub const LAT_SHADOW_WARM: u64 = 4096;
pub const LAT_SHADOW_EVERY: u64 = 256;
/// The group switches latent lanes off for the rest of the run once at least
/// `LAT_TRIP_MIN_MASKED` shadow checks failed and they are more than `1/LAT_TRIP_FRAC_INV` of
/// the checks (`fs:latent:BSIM3:tripped`).
pub const LAT_TRIP_MIN_MASKED: u64 = 32;
pub const LAT_TRIP_FRAC_INV: u64 = 256;
/// Blend alternation counters (stats.json only, outputs
/// unchanged): a smoothed column's row `k` holds an *alternation* the modified-trap blend
/// cancels when its chord deviation `d_k = y_k - (y_{k-1} + (y_{k+1} - y_{k-1}) w_k)` (the
/// original values) and `d_{k-1}` have opposite signs and both exceed the column tolerance
/// `BLEND_ALT_REL * max(|y_{k-1}|, |y_k|, |y_{k+1}|)` plus `BLEND_ALT_VFLOOR` (V columns) or
/// `BLEND_ALT_IFLOOR` (other columns): LTspice's default reltol / vntol / abstol, i.e. an
/// alternation the solution tolerance would resolve. Breakpoint rows are not blended and
/// neither count nor break a run.
pub const BLEND_ALT_REL: f64 = 1e-3;
pub const BLEND_ALT_VFLOOR: f64 = 1e-6;
pub const BLEND_ALT_IFLOOR: f64 = 1e-12;
/// Blend alternation counters: consecutive alternating rows of one column that make the
/// alternation *sustained* (`blend_alt_sustained`).
pub const BLEND_ALT_RUN: u32 = 200;
/// Round-off jump notice (G12; warn + stats only, never
/// changes the step control, Newton or the outputs): an accepted transient point whose step is
/// at round-off scale (`h <= G12_STOP_HMIN_FACTOR * max(G6_HMIN, G6_HMIN_REL * t)`, the G12
/// stop's bound) and on which a voltage unknown moved by more than `G12_JUMP_FACTOR` times its
/// initial G2 envelope within that one step. At such a step every capacitor is a `C/h >= 1e15 C`
/// conductance, so a jump beyond the deck's source scale is not circuit behaviour; G2's retry
/// confirms such a value when backward Euler repeats it (private f556: 2.5e5 V at h = 1e-18 s on
/// a 24 V deck, below the G12 limit). Firing sweep: public decks at most 0.11
/// (or already G12/G2-notice/failed runs), private sample at most 0.23, the f556 family 17-1300;
/// with the return clause it fires on 2/2278 public runs (the spike test deck and a
/// failing run) and on 9/265 private runs, all of the f556 family.
pub const G12_JUMP_FACTOR: f64 = 1.0;
/// Round-off jump notice: accepted points after the jump within which the node must return
/// within its limit of the value before the jump for the jump to count as a spike (`g12_jump`).
pub const G12_JUMP_RETURN: u32 = 4;
/// Solver-side alternation counters (stats
/// only, result-neutral): a voltage unknown *alternates* at an accepted point when its increment
/// `d_n = v_n - v_{n-1}` and `d_{n-1}` have opposite signs and both exceed twice the solution
/// tolerance `reltol * max(|v_n|, |v_{n-1}|) + vntol` (an alternation amplitude the tolerance
/// would resolve); `VALT_RUN` consecutive alternating points of one unknown make it *sustained*.
/// No WARNING: the sweep found the same signature on decision chatter (logic-level nodes
/// flipping every step) and on ordinary trap ringing (device-internal nodes at 2-5x tolerance).
pub const VALT_RUN: u32 = 200;
