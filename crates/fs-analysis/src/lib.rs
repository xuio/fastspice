//! fs-analysis: post-processing analyses of finished runs (`fastspice analyze <kind>`), written
//! once in Rust and used by the CLI, fs-py (through the CLI's `run`) and the browser (the wasm
//! engine runs the same CLI code in its worker), like the EMI receiver (fs-emi, `fastspice
//! emi`, `Fastspice.emi`). Pure post-processing: no I/O, no raw parsing, never simulates and
//! never touches engine numerics. No netlist dot commands (LTspice portability): settings come
//! from the CLI / API / web, results are JSON plus `.meas`-style text lines.
//!
//! # Design (v1)
//!
//! ## Layout: one module per analysis
//!
//! * [`input`]: the common input, a [`RunSet`] (one [`Run`] per `.step` run: time axis plus the
//!   selected [`Signal`]s, already real) built by the caller from a raw.
//! * [`json`]: the deterministic JSON writer every analysis uses (shortest round-trip floats,
//!   NaN / inf written `null`).
//! * [`cycles`]: period estimate (given fundamental or rising crossings with hysteresis),
//!   cycle boundaries, exact per-cycle metrics of the piecewise-linear signal, and the
//!   whole-cycle window API ([`Cycles::window`]) that FFT / EMC / RMS / power code calls.
//! * [`criteria`]: pass criteria of an EMC immunity run (time outside a window, recovery, shift,
//!   peak, energy), read from a waveform and judged later.
//! * [`settle`]: the settled-state criterion and the `settle` analysis.
//! * [`eye`], [`eye_mask`]: the eye diagram of a two-level data signal (numbers, density grid)
//!   and the user's pass / fail mask; clock edges, UI fit and settle start from [`jitter`].
//!   [`equalizer`]: the CTLE and DFE with the user's settings in front of it.
//! * [`stft`]: the short-time FFT (spectrogram) grid, frames from fs-dsp `spectrum`.
//! * [`tol`]: the arithmetic of a tolerance study (draws of boards, error budget, yield
//!   interval, worst-case search).
//! * [`draw`], [`sha256`]: reproducible random numbers of studies, a pure function of a name.
//! * [`opt`]: the search code of the optimizer (`fastspice opt`), without files or threads.
//! * [`flicker`]: the flicker meter on the envelope of the mains voltage and the voltage changes
//!   dc, dmax, d(t), for `fastspice emc`.
//! * [`noisepath`]: which source and which parts make a line of an emission spectrum, for
//!   `fastspice emc --explain`; [`noisewhen`]: which edge or ringing in time.
//! * [`emifilter`]: an EMI filter worked out from one switching run, for `fastspice emc --filter`.
//! * Later lanes, one module each: distortion (THD, THD+N, SINAD, SNR, SFDR, ENOB, IMD), noise
//!   (Welch PSD, band noise), power (P/Q/S/PF, IEC 61000-3-2 harmonics), loop (GM / PM /
//!   crossover / -3 dB / Q from AC or FRA plots), stats (`.step` / MC histogram, yield, Cpk,
//!   worst case, sensitivity), stft, jitter (TIE). FFT plans / windows / resampling come from
//!   the shared crate `fs-dsp`; this crate has no FFT code of its own.
//!   Transcendentals come from fs-libm, so results are the same bits on every platform.
//!
//! Each analysis is `fn analyze(&RunSet, &XOptions) -> XReport`; the report writes its JSON
//! object and its `.meas`-style lines. [`KINDS`] lists the analyses the CLI dispatches.
//!
//! `fastspice emi` stays as it is (own subcommand, JSON `fastspice-emi-1`, exit codes 7 / 8):
//! fs-emi is complete and released. A later lane may give it `--cycles auto` (its window from
//! [`Cycles::window`] after the settle time) and an alias `fastspice analyze emi`.
//!
//! ## CLI (fs-cli `analyze`)
//!
//! `fastspice analyze <kind> <run.raw | deck> [--signal S]... [--from T] [--to T]
//! [--steps I,J] [--json] [kind options] [--fail]`. A `.raw` (fastspice or LTspice) is read; any
//! other path is a deck, simulated first with the default options of `fastspice -b DECK` (in one
//! process and thread, so the same waveforms; the same notices on stderr, the same exit code when
//! it fails; the `.raw` next to the deck is overwritten). Text
//! output by default; `--json` prints the document. Notices ("not settled", "irregular
//! period", ...) also go to stderr whatever the format. Exit codes: 0 ok, 2 usage, 4 I/O (raw
//! missing / unreadable / no transient), the simulation's own code when a deck source fails
//! (1, 3, 5, ...), 9 a negative result (e.g. not settled) with `--fail` (without `--fail` a
//! negative result never changes the exit code). 7 and 8 are reserved (`fastspice emi`
//! `--fail-on-limit`); later kinds reuse 9 for their negative result.
//!
//! ## JSON conventions (every kind)
//!
//! `{"format":"fastspice-analysis-1","kind":K,"source":PATH,"options":{..as applied..},
//! "runs":[{"step":1,"label":"x=1"|null,"status":"ok"|"failed","error":..,"signals":[..],
//! "notices":[..]}],"summary":{..worst case over runs..}}`. SI base units (s, Hz, V, A, W);
//! each signal carries `unit` from the raw variable type. A quantity that could not be computed
//! is `null` AND a notice says why (never a silent 0). Verdicts are booleans. One entry per
//! `.step` run (1-based `step`, label from the `.log` when the counts match); a failed run
//! does not hide the others. `format` changes only on an incompatible change; new keys are
//! additive. `.meas`-style lines: `settle_time(V(out))=1.234e-03` (or `... not settled`), per
//! run under a `.step` header as LTspice prints stepped `.meas`.
//!
//! ## fs-py
//!
//! `fastspice.analyze(kind, source, signals=[..], **options) -> dict`: the native
//! `_native._analyze(argv) -> (exit_code, stdout, stderr)` runs `fs_cli::analyze::run`, so
//! Python sees exactly the CLI's JSON; keyword options map to flags (`period_from=` ->
//! `--period-from`); a usage / I/O error raises `AnalysisError(message, exit_code)`.
//!
//! ## wasm / browser
//!
//! The engine package (web/packages/fastspice `src/analyze.ts`) builds the argv `["analyze",
//! kind, "/work/run.raw", .., "--json"]` and runs it through `runCore` in a worker, exactly as
//! `Fastspice.emi`: the worker message stays the existing `WorkerRequest { module, input }` /
//! reply `{ out }`. API: `analyzeArgs`, `analyzeInput`, `analyzeReport`, `analyzeInThread`, and
//! `Fastspice.analyze(kind, raw, opts, signal)`. Web views call it once per result and trace
//! and render the JSON (FFT / EMC views: "window starts before the settle time" hint, later a
//! "snap to whole cycles" action); nothing is recomputed in TypeScript.
//!
//! ## Verification rules
//!
//! Where LTspice 17.2.4 has the feature (`.four`, `.meas` AVG / RMS over a window, `.noise`,
//! AC gain / phase): compare with LTspice references of public decks, the tolerance stated in
//! the test. Where it has not (settle detection, whole-cycle windows, SINAD / ENOB / SFDR,
//! Welch, Cpk, jitter): reference vectors from synthetic signals with a closed-form answer
//! (stated tolerance, e.g. the RC settle time tau * ln(swing / (tol * scale))), plus the public
//! example decks. Every kind tests its failure paths (too short, no crossings, NaN, empty
//! window): a loud notice and `null`, never a plausible number.
//!
//! ## Settled state (FEATURE #2), see [`settle`] and [`cycles`]
//!
//! Period from `--freq` (boundaries anchored at the record end) or from rising crossings of a
//! chosen signal (level = midpoint of its range over the last half, hysteresis 5 % of that
//! range by default; boundaries are the crossing times, so the cycles follow a drifting
//! period; fewer than 3 crossings, e.g. a DC or monotone signal, is a failed run with a "no
//! period" notice, never a guessed period; crossing intervals that spread more than 5 % over
//! the last half fail the run the same way with an "irregular period" notice; with `--freq` a
//! DC signal is judged normally and is settled from the first cycle). Per cycle: mean, RMS,
//! max, min. Settled from cycle j when for every later cycle k both the cycle-to-cycle change
//! |M_k - M_k-1| and the distance to the final cycle |M_k - M_L| are <= tol * s (s = max |y| of
//! the final cycle, plus abstol) for every metric, over at least N cycles; the band rule catches
//! a slow monotone drift that each single step hides. Otherwise "not settled", loudly. For
//! reproducibility the JSON `options` record tol, abstol, N, the judged metrics and the scale
//! rule (`"scale":"max_abs_final_cycle"`); each signal reports the scale s it used.

pub mod criteria;
pub mod cycles;
pub mod distortion;
pub mod draw;
pub mod emifilter;
pub mod equalizer;
pub mod eye;
pub mod eye_mask;
pub mod fit;
pub mod flicker;
pub mod iec61000_3_2;
pub mod input;
pub mod jitter;
pub mod json;
pub mod noise;
pub mod noisepath;
pub mod noisewhen;
pub mod opt;
pub mod power;
pub mod settle;
pub use fs_spec::sha256;
mod spectral;
pub mod stability;
pub mod stats;
pub mod stft;
pub mod tol;

pub use cycles::{CycleMetrics, Cycles, PeriodOptions, PeriodSource, Window};
pub use eye::{EyeOptions, EyeReport};
pub use input::{Run, RunSet, Signal};
pub use settle::{SettleOptions, SettleReport, SignalSettle};
pub use stft::{StftOptions, StftReport};

/// Relative floor of a fundamental's RMS against its trace's RMS (DC included), shared by
/// `power` (THD, phi1, DPF, IEC Class C relative limits) and `distortion` (fundamental /
/// two-tone presence): at or below it a ratio to the fundamental is not computed (null with a
/// notice or an error). 1 ppm is far below any distortion measurement worth reporting and far
/// above the DFT's rounding / resampling noise of a pure DC trace (~1e-12 relative), so a DC
/// or off-period trace is caught without hiding real ratios.
pub const FUNDAMENTAL_FLOOR: f64 = 1e-6;

/// True when a fundamental of RMS `x1` is resolved against the trace RMS `rms` (see
/// [`FUNDAMENTAL_FLOOR`]); false for NaN and for a zero trace.
pub fn fundamental_resolved(x1: f64, rms: f64) -> bool {
    x1 > FUNDAMENTAL_FLOOR * rms && x1 > 0.0
}

/// The analyses `fastspice analyze` dispatches: (name, one-line summary).
pub const KINDS: &[(&str, &str)] = &[
    (
        "settle",
        "settled-state detection: period, per-cycle metrics, settle time, whole-cycle window",
    ),
    (
        "stats",
        ".step / Monte Carlo statistics of .meas results and trace metrics: mean, sigma, \
         percentiles, histogram, yield, Cpk, worst case, sensitivity",
    ),
    (
        "jitter",
        "edge timing: period / cycle-to-cycle jitter, TIE (+ histogram), DCD",
    ),
    (
        "eye",
        "eye diagram of an NRZ data signal: levels, height, width, crossing, jitter, Q, opening, \
         density grid; pass / fail mask",
    ),
    (
        "stability",
        "loop / AC stability: crossover, PM, -180 deg freq, GM, -3 dB bw, peaking, Q",
    ),
    (
        "stft",
        "short-time FFT (spectrogram): dB grid per frame x frequency bin, per-frame peak",
    ),
    (
        "distortion",
        "THD, THD+N, SINAD, SNR, SFDR, ENOB of a sine; two-tone IMD",
    ),
    (
        "noise",
        "Welch PSD and band noise (RMS) of a transient; band integration of a .noise spectrum",
    ),
    (
        "power",
        "power of V/I pairs: P, RMS, S, PF, DPF, Q1, efficiency; IEC 61000-3-2 harmonics",
    ),
    (
        "sparam",
        "S-parameters (crate fs-sparam): return loss, VSWR, delay, stability, gains, noise, checks, \
         de-embedding, mixed mode",
    ),
    (
        "impedance",
        "supply impedance (PDN) against a target over frequency (crate fs-sparam): margin, bands \
         above it, resonance peaks, parts in two-port files",
    ),
];

/// Format tag of the JSON document (changes only on an incompatible change).
pub const FORMAT: &str = "fastspice-analysis-1";

#[cfg(test)]
mod fit_tests;
#[cfg(test)]
mod power_tests;
#[cfg(test)]
mod tests;
