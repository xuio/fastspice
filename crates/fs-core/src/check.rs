//! Check mode: T0 and T1 in lockstep in one process. Every stage result is
//! compared bitwise; every Newton iteration additionally by a hash of
//! `(x, A, rhs, states, decision bits, h, order, mode, iteration)`. The first mismatch stops the
//! run with a [`DiffReport`] naming the first differing entry, its contributions and instances,
//! plus the IR.

use std::fmt;

use fs_dev::api::{IterCx, Phase, StepCx};
use fs_spec::breakpoints::BreakTable;

use crate::coeffs::LteStep;
use crate::engine::{AcSys, Engine, Fnv, IterOut, Rt};
use crate::plan::{Plan, Target};
use crate::t0::T0;
use crate::t1::T1;

/// Where and how T0 and T1 first differed.
#[derive(Clone, Debug)]
pub struct DiffReport {
    /// Stage: `s2`, `s3`, `iterate`, `accept`, `lte`, `output`, `lin_init`.
    pub stage: &'static str,
    pub t: f64,
    pub h: f64,
    pub order: u32,
    pub mode: String,
    pub iter: u32,
    /// Human-readable lines: first differing entries with both values and the contributions.
    pub detail: Vec<String>,
    /// The circuit (canonical JSON) for reproduction.
    pub ir_json: String,
}

impl fmt::Display for DiffReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "T0/T1 mismatch at stage {} t={:e} h={:e} order={} mode={} iter={}",
            self.stage, self.t, self.h, self.order, self.mode, self.iter
        )?;
        for l in &self.detail {
            writeln!(f, "  {l}")?;
        }
        Ok(())
    }
}

fn first_diff(a: &[f64], b: &[f64]) -> Option<usize> {
    a.iter()
        .zip(b)
        .position(|(x, y)| x.to_bits() != y.to_bits())
}

pub(crate) struct Lockstep<'p> {
    pub r0: Rt<'p, T0>,
    pub r1: Rt<'p, T1>,
    mismatch: Option<Box<DiffReport>>,
    out1: Vec<f64>,
    /// T1's breakpoint table (a copy of the controller's, reused: no allocation per point).
    bt1: BreakTable,
    ctx: (f64, f64, u32),
    /// Every Newton iteration's T0 hash (and a tag for iterations that did not converge to a
    /// solution vector), chained in order: the run's check-mode fingerprint
    /// (`Sim::check_trace`), compared across platforms by `xtask identity`.
    pub trace: Fnv,
    /// `trace` at the G13n hold's save (`g13n_save`): an undone hold leaves no iteration in the
    /// fingerprint (bit-identical to `fs_g13n=0`, C2)
    g13n_trace: Fnv,
    /// `trace` at each `point_save` slot's save
    pt_trace: [Fnv; 2],
    /// `trace` at `work_save`
    wk_trace: Fnv,
}

impl<'p> Lockstep<'p> {
    pub fn new(p: &'p Plan, dev: &fs_dev::api::DevCaches) -> Result<Self, String> {
        let mut r0 = Rt::<T0>::new(p, dev)?;
        let mut r1 = Rt::<T1>::new(p, dev)?;
        r0.hashing = true;
        r1.hashing = true;
        // the mismatch report lists every cell of a target: T1 writes the cells its fused
        // STEP fold skips too
        r1.f.keep_cells = true;
        Ok(Lockstep {
            r0,
            r1,
            mismatch: None,
            out1: vec![0.0; p.saves.len()],
            bt1: BreakTable::new(0.0, 0.0, 256 + 16 * p.groups.len()),
            ctx: (0.0, 0.0, 0),
            trace: Fnv::new(),
            g13n_trace: Fnv::new(),
            pt_trace: [Fnv::new(), Fnv::new()],
            wk_trace: Fnv::new(),
        })
    }

    fn report(&mut self, stage: &'static str, mode: String, iter: u32, detail: Vec<String>) {
        if self.mismatch.is_some() {
            return;
        }
        let p = self.r0.p;
        self.mismatch = Some(Box::new(DiffReport {
            stage,
            t: self.ctx.0,
            h: self.ctx.1,
            order: self.ctx.2,
            mode,
            iter,
            detail,
            ir_json: p.circuit.to_json(),
        }));
    }

    fn inst_name(p: &Plan, i: u32) -> &str {
        p.circuit
            .instances
            .get(i as usize)
            .map_or("<core>", |x| x.name.as_str())
    }

    /// Describe the contributions to a matrix slot or RHS row with both tiers' cell values.
    fn contributions(&self, slot: Option<usize>, row: Option<usize>) -> Vec<String> {
        let p = self.r0.p;
        let mut out = Vec::new();
        for c in &p.contribs {
            let hit = match c.target {
                Target::Mat(..) => slot == Some(c.index as usize),
                Target::Rhs(r) => row == Some(r as usize),
            };
            if !hit {
                continue;
            }
            let k = crate::plan::class_rank(c.class);
            let (v0, v1) = (
                self.r0.b.cells[k][c.cell as usize],
                self.r1.b.cells[k][c.cell as usize],
            );
            out.push(format!(
                "    {:?} cell {} of {} (seq {}): T0 {:e} ({:#x}) T1 {:e} ({:#x})",
                c.class,
                c.cell,
                Self::inst_name(p, c.inst),
                c.seq,
                v0,
                v0.to_bits(),
                v1,
                v1.to_bits()
            ));
        }
        out
    }

    fn diff_vectors(&self, names: &[(&str, &[f64], &[f64])]) -> Vec<String> {
        let p = self.r0.p;
        let mut d = Vec::new();
        for &(name, a, b) in names {
            if let Some(i) = first_diff(a, b) {
                let what = match name {
                    "A" | "A_step" | "A_const" => {
                        let (r, c) = p.slot_rc[i];
                        format!(
                            "{name}[slot {i}] = ({}, {})",
                            p.unk_name[r as usize], p.unk_name[c as usize]
                        )
                    }
                    "x" | "rhs" | "rhs_step" | "rhs_const" => {
                        format!("{name}[{}]", p.unk_name.get(i).map_or("?", |s| s.as_str()))
                    }
                    "cells_iter[1..]" => format!(
                        "ITER cell {} of {}",
                        i + 1,
                        Self::inst_name(p, p.cell_inst[2].get(i + 1).copied().unwrap_or(u32::MAX))
                    ),
                    _ => format!("{name}[{i}]"),
                };
                d.push(format!(
                    "first difference {what}: T0 {:e} ({:#x}) T1 {:e} ({:#x})",
                    a[i],
                    a[i].to_bits(),
                    b[i],
                    b[i].to_bits()
                ));
                match name {
                    "A" | "A_step" | "A_const" => d.extend(self.contributions(Some(i), None)),
                    "rhs" | "rhs_step" | "rhs_const" => d.extend(self.contributions(None, Some(i))),
                    _ => {}
                }
            }
        }
        d
    }
}

/// Same bits of every right-hand side in the solved lanes of a multi right-hand-side call of
/// `m` lanes (`Engine::ac_multi_lanes`: vector `q * m + l` is lane l).
fn multi_same(
    m: usize,
    r: &Result<(), (usize, IterOut)>,
    u: &[&mut [fs_lu::C64]],
    v: &[Vec<fs_lu::C64>],
) -> bool {
    let done = match r {
        Ok(()) => m,
        Err((l, _)) => *l,
    };
    u.iter().zip(v).enumerate().all(|(i, (x, y))| {
        i % m >= done
            || x.iter()
                .zip(y)
                .all(|(p, q)| p.re.to_bits() == q.re.to_bits() && p.im.to_bits() == q.im.to_bits())
    })
}

impl<'p> Engine for Lockstep<'p> {
    fn nonfinite_where(&self) -> String {
        // both tiers agreed on the S3 result (else `Mismatch`): T0's buffers
        crate::engine::nonfinite_where(self.r0.p, &self.r0.b)
    }

    fn plan(&self) -> &Plan {
        self.r0.p
    }

    fn interrupt(&self) -> Option<&dyn Fn()> {
        self.r0.interrupt
    }

    fn s2(&mut self, phase: Phase) -> Result<(), String> {
        self.r0.s2(phase)?;
        self.r1.s2(phase)?;
        let d = self.diff_vectors(&[
            ("A_const", &self.r0.b.a_const, &self.r1.b.a_const),
            ("rhs_const", &self.r0.b.rhs_const, &self.r1.b.rhs_const),
        ]);
        if !d.is_empty() {
            self.report("s2", String::new(), 0, d);
        }
        Ok(())
    }

    fn s3(&mut self, sc: &StepCx, gmin: f64) -> Result<(), IterOut> {
        self.ctx = (sc.t, sc.h, sc.order);
        let a = self.r0.s3(sc, gmin);
        let b = self.r1.s3(sc, gmin);
        let mut d = Vec::new();
        if a != b {
            d.push(format!("s3 result T0 {a:?} T1 {b:?}"));
        }
        if a.is_ok() {
            d.extend(self.diff_vectors(&[
                ("A_step", &self.r0.b.a_step, &self.r1.b.a_step),
                ("rhs_step", &self.r0.b.rhs_step, &self.r1.b.rhs_step),
            ]));
        }
        if !d.is_empty() {
            self.report("s3", String::new(), 0, d);
            return Err(IterOut::Mismatch);
        }
        a
    }

    fn load(&mut self, ic: &IterCx) -> Result<(u32, u32, u32), IterOut> {
        self.ctx = (ic.step.t, ic.step.h, ic.step.order);
        let a = self.r0.load(ic);
        let b = self.r1.load(ic);
        let mut d = Vec::new();
        if a != b {
            d.push(format!("load result T0 {a:?} T1 {b:?}"));
        }
        if a.is_ok() {
            d.extend(self.diff_vectors(&[
                // device ITER cells (cell 0 is the discard cell)
                (
                    "cells_iter[1..]",
                    &self.r0.b.cells[2][1..],
                    &self.r1.b.cells[2][1..],
                ),
                ("s0", &self.r0.b.st[0], &self.r1.b.st[0]),
            ]));
            if self.r0.b.dec_bits != self.r1.b.dec_bits {
                d.push("decision bits differ".into());
            }
            // `fs_bloc` steps by these crossing values
            let (c0, c1) = (&self.r0.b.dec_cross, &self.r1.b.dec_cross);
            if let Some(&k) = (self.r0.p.dec_loc.iter()).find(|&&k| {
                let (a, b) = (c0[k as usize], c1[k as usize]);
                a.to_bits() != b.to_bits() && !(a.is_nan() && b.is_nan())
            }) {
                d.push(format!("crossing value of decision {k} differs"));
            }
        }
        if !d.is_empty() {
            d.insert(
                0,
                "first difference cells_iter (device ITER cells after the load)".into(),
            );
            self.report("load", format!("{:?}", ic.mode), ic.iter, d);
            return Err(IterOut::Mismatch);
        }
        if a.is_err() {
            self.trace.word(0x6e6f_745f_6f6b); // not ok: the outcome alone
        }
        a
    }

    fn solve(
        &mut self,
        ic: &IterCx,
        gmin: f64,
        reorder: bool,
        test: bool,
        g7: bool,
        g17c: crate::engine::G17Cx,
        noncon: u32,
        convfail: u32,
    ) -> IterOut {
        let a = self
            .r0
            .solve(ic, gmin, reorder, test, g7, g17c, noncon, convfail);
        let b = self
            .r1
            .solve(ic, gmin, reorder, test, g7, g17c, noncon, convfail);
        let hashes_differ = matches!(a, IterOut::Ok { .. }) && self.r0.hash != self.r1.hash;
        if a != b || hashes_differ {
            let mut d = vec![format!("iteration result T0 {a:?} T1 {b:?}")];
            d.extend(self.diff_vectors(&[
                ("A", &self.r0.b.a, &self.r1.b.a),
                ("rhs", &self.r0.b.rhs, &self.r1.b.rhs),
                ("x", &self.r0.b.x_new, &self.r1.b.x_new),
                ("s0", &self.r0.b.st[0], &self.r1.b.st[0]),
            ]));
            if self.r0.b.dec_bits != self.r1.b.dec_bits {
                d.push("decision bits differ".into());
            }
            self.report("iterate", format!("{:?}", ic.mode), ic.iter, d);
            return IterOut::Mismatch;
        }
        match a {
            IterOut::Ok {
                noncon,
                convfail,
                conv,
                g7,
                waived,
                g7_void,
                g17_fired,
                g17_kept,
                g17_cont,
                g17_refines,
                g17_omega,
                g17_cand,
                g17_checked,
                g17_grown,
                g17_watch,
                g17_cw_skipped,
                g17_cw_hidden,
                g17_cw_sig,
                g17_ferr,
                g17_cw_prov,
                g19,
                g17_stall,
                res_passes: _,
                res_saved: _,
            } => {
                self.trace.word(self.r0.hash);
                self.trace.word(
                    u64::from(noncon)
                        ^ (u64::from(convfail) << 32)
                        ^ g17_omega.rotate_left(17)
                        ^ (u64::from(g17_refines) << 48)
                        ^ (u64::from(g17_kept) << 55)
                        ^ (u64::from(g17_cont) << 57)
                        ^ (u64::from(g17_fired) << 56)
                        ^ (u64::from(g17_cand) << 52)
                        ^ (u64::from(g17_checked) << 53)
                        ^ (u64::from(g17_watch) << 54)
                        ^ (u64::from(g17_grown) << 58)
                        ^ (u64::from(g17_cw_skipped) << 59)
                        // report-only counters (bits 45..46, clear of G19's at 40)
                        ^ (u64::from(g17_cw_hidden) << 45)
                        ^ (u64::from(g17_cw_sig) << 46)
                        // error-bound gate (bits 47, 50)
                        ^ (u64::from(g17_ferr) << 47)
                        ^ (u64::from(g17_cw_prov) << 50)
                        // G19: only the bits that change the iterate (a restored trial
                        // leaves it bitwise unchanged)
                        ^ (u64::from(
                            g19 & (crate::engine::G19_ENGAGE | crate::engine::G19_REFINED),
                        ) << 40)
                        ^ (u64::from(g7_void) << 60)
                        ^ (u64::from(waived) << 61)
                        ^ (u64::from(conv) << 62)
                        ^ (u64::from(g7) << 63)
                        // stall candidate: bit 44 (59 is g17_cw_skipped; 40..42 G19)
                        ^ (u64::from(g17_stall) << 44),
                );
            }
            _ => self.trace.word(0x6e6f_745f_6f6b), // not ok: the outcome alone
        }
        a
    }

    fn commit(&mut self) {
        self.r0.commit();
        self.r1.commit();
    }

    fn fn_failed(&self) -> (u32, Option<fs_ir::InstId>) {
        self.r0.fn_failed()
    }

    fn kcl_resid(&self) -> f64 {
        self.r0.kcl_resid()
    }

    fn g9_hold(&mut self, flagged: &[bool]) -> u32 {
        let n = self.r0.g9_hold(flagged);
        let n1 = self.r1.g9_hold(flagged);
        debug_assert_eq!(n, n1, "both tiers plan the same groups");
        n
    }

    fn g9_release(&mut self) {
        self.r0.g9_release();
        self.r1.g9_release();
    }

    fn noncon_split(&self) -> (u32, u32) {
        self.r0.noncon_split
    }
    fn x(&self) -> &[f64] {
        self.r0.x()
    }

    fn state(&self, k: usize) -> &[f64] {
        self.r0.state(k)
    }

    fn decisions(&self) -> &[bool] {
        self.r0.decisions()
    }

    fn dec_cross(&self) -> &[f64] {
        self.r0.dec_cross()
    }

    fn start_decisions(&self) -> (Vec<bool>, Vec<f64>) {
        // the shared T0 code in both
        self.r0.start_decisions()
    }

    fn zero(&mut self) {
        self.r0.zero();
        self.r1.zero();
    }

    fn forget_loads(&mut self) {
        self.r0.forget_loads();
        self.r1.forget_loads();
    }

    fn set_x(&mut self, x: &[f64]) {
        self.r0.set_x(x);
        self.r1.set_x(x);
    }

    fn set_x_with(&mut self, f: &mut dyn FnMut(&mut [f64])) {
        self.r0.set_x_with(f);
        self.r1.set_x_with(f);
    }

    fn snapshot(&mut self) {
        self.r0.snapshot();
        self.r1.snapshot();
    }

    fn restore(&mut self) {
        self.r0.restore();
        self.r1.restore();
    }

    fn g13n_save(&mut self) {
        self.r0.g13n_save();
        self.r1.g13n_save();
        self.g13n_trace = self.trace;
    }

    fn point_save(&mut self, slot: usize) {
        self.r0.point_save(slot);
        self.r1.point_save(slot);
        self.pt_trace[slot] = self.trace;
    }

    fn point_restore(&mut self, slot: usize) {
        self.r0.point_restore(slot);
        self.r1.point_restore(slot);
        self.trace = self.pt_trace[slot];
    }

    fn g13n_pre(&mut self) {
        self.r0.g13n_pre();
        self.r1.g13n_pre();
    }

    fn g13n_restore(&mut self, ic: &IterCx) {
        self.r0.g13n_restore(ic);
        self.r1.g13n_restore(ic);
        self.trace = self.g13n_trace;
    }

    fn lin_init(&mut self, uic: bool) {
        self.r0.lin_init(uic);
        self.r1.lin_init(uic);
        let d = self.diff_vectors(&[("s0", &self.r0.b.st[0], &self.r1.b.st[0])]);
        if !d.is_empty() {
            self.report("lin_init", String::new(), 0, d);
        }
    }

    fn accept(&mut self, sc: &StepCx) {
        self.r0.accept(sc);
        self.r1.accept(sc);
        let d = self.diff_vectors(&[
            ("x", &self.r0.b.x, &self.r1.b.x),
            ("s0", &self.r0.b.st[0], &self.r1.b.st[0]),
        ]);
        if !d.is_empty() {
            self.report("accept", String::new(), 0, d);
        }
    }

    fn commit_point(&mut self, sc: &StepCx) {
        self.r0.commit_point(sc);
        self.r1.commit_point(sc);
    }

    fn xpred_step(&mut self, sc: &StepCx) -> f64 {
        let a = self.r0.xpred_step(sc);
        let b = self.r1.xpred_step(sc);
        if a.to_bits() != b.to_bits() {
            self.report(
                "xpred_step",
                String::new(),
                0,
                vec![format!("device xpred_step T0 {a:e} T1 {b:e}")],
            );
        }
        a
    }

    fn longest_delay(&mut self) -> f64 {
        self.r0.longest_delay()
    }

    fn max_step(&mut self, sc: &StepCx) -> f64 {
        let a = self.r0.max_step(sc);
        let b = self.r1.max_step(sc);
        if a.to_bits() != b.to_bits() {
            self.report(
                "max_step",
                String::new(),
                0,
                vec![format!("device max_step T0 {a:e} T1 {b:e}")],
            );
        }
        a
    }

    fn diagnostics(&self, out: &mut Vec<fs_dev::api::Diagnostic>) {
        self.r0.diagnostics(out);
    }

    fn tf_undefined(&self, out: &mut Vec<fs_ir::UnknownId>) {
        // shared scalar code (T0) in both engines: the same rows
        self.r0.tf_undefined(out);
    }

    fn lte(&mut self, sc: &StepCx, l: &LteStep) -> Option<f64> {
        let a = self.r0.lte(sc, l);
        let b = self.r1.lte(sc, l);
        if a.map(f64::to_bits) != b.map(f64::to_bits) {
            self.report(
                "lte",
                String::new(),
                0,
                vec![format!("LTE estimate T0 {a:?} T1 {b:?}")],
            );
        }
        a
    }

    fn lte_unresolved(&self) -> bool {
        // the LTE scans of both engines ran on the same states: the same flag
        let (a, b) = (self.r0.lte_unresolved(), self.r1.lte_unresolved());
        debug_assert_eq!(a, b, "lte_unresolved differs between T0 and T1");
        a
    }

    fn lte_who(&mut self, sc: &StepCx, l: &LteStep) -> u32 {
        // G21 decides on it: both engines must name the same limiting state
        let a = self.r0.lte_who(sc, l);
        let b = self.r1.lte_who(sc, l);
        if a != b {
            self.report(
                "lte_who",
                String::new(),
                0,
                vec![format!("limiting LTE state T0 {a} T1 {b}")],
            );
        }
        a
    }

    fn lte_strict(&mut self, sc: &StepCx) -> Option<f64> {
        let a = self.r0.lte_strict(sc);
        let b = self.r1.lte_strict(sc);
        if a.map(f64::to_bits) != b.map(f64::to_bits) {
            self.report(
                "lte_strict",
                String::new(),
                0,
                vec![format!("strict device estimate T0 {a:?} T1 {b:?}")],
            );
        }
        a
    }

    fn g5_event(&mut self, sc: &StepCx) -> bool {
        let a = self.r0.g5_event(sc);
        let b = self.r1.g5_event(sc);
        if a != b {
            self.report(
                "g5_event",
                String::new(),
                0,
                vec![format!("device G5 event T0 {a} T1 {b}")],
            );
        }
        a
    }

    fn xcut_event(&mut self, sc: &StepCx) -> bool {
        let a = self.r0.xcut_event(sc);
        let b = self.r1.xcut_event(sc);
        if a != b {
            self.report(
                "xcut_event",
                String::new(),
                0,
                vec![format!("device crossing cut T0 {a} T1 {b}")],
            );
        }
        a
    }

    fn xcut_possible(&self) -> bool {
        // fixed per run from the netlist (both tiers share it); OR keeps every possible cut
        // query, whose answers xcut_event compares
        self.r0.xcut_possible() || self.r1.xcut_possible()
    }

    fn xpred_possible(&self) -> bool {
        // fixed per run from the netlist; OR keeps every prediction, whose values xpred_step
        // compares
        self.r0.xpred_possible() || self.r1.xpred_possible()
    }

    fn btrip_event(&mut self, sc: &StepCx) -> bool {
        let a = self.r0.btrip_event(sc);
        let b = self.r1.btrip_event(sc);
        if a != b {
            self.report(
                "btrip_event",
                String::new(),
                0,
                vec![format!("B-source trip cut T0 {a} T1 {b}")],
            );
        }
        a
    }

    fn edge_arm(&mut self) -> bool {
        self.r0.edge_arm() | self.r1.edge_arm()
    }

    fn edges(&mut self, h: f64, out: &mut Vec<fs_dev::api::JumpedEdge>) {
        let mut b = Vec::new();
        self.r1.edges(h, &mut b);
        self.r0.edges(h, out);
        if *out != b {
            self.report(
                "edges",
                String::new(),
                0,
                vec![format!("jumped edges T0 {out:?} T1 {b:?}")],
            );
        }
    }

    fn btrip_mindt(&self) -> f64 {
        // fixed per run from the netlist (both tiers share it); the smaller keeps every
        // possible cut query, whose answers btrip_event compares
        fs_spec::fmin(self.r0.btrip_mindt(), self.r1.btrip_mindt())
    }

    fn xdrv_event(&mut self, sc: &StepCx) -> bool {
        let a = self.r0.xdrv_event(sc);
        let b = self.r1.xdrv_event(sc);
        if a != b {
            self.report(
                "xdrv_event",
                String::new(),
                0,
                vec![format!("driven-switch cut T0 {a} T1 {b}")],
            );
        }
        a
    }

    fn xdrv_possible(&self) -> bool {
        // fixed per run from the netlist (both tiers share it)
        self.r0.xdrv_possible() || self.r1.xdrv_possible()
    }

    fn xhard_possible(&mut self) -> bool {
        // both tiers mark their groups (no short-circuit); fixed per run from the netlist
        let a = self.r0.xhard_possible();
        let b = self.r1.xhard_possible();
        a || b
    }

    fn xhard_event(&mut self) -> bool {
        let a = self.r0.xhard_event();
        let b = self.r1.xhard_event();
        if a != b {
            self.report(
                "xhard_event",
                String::new(),
                0,
                vec![format!("free hard-switch cut T0 {a} T1 {b}")],
            );
        }
        a
    }

    fn xhard_states(&mut self) -> Vec<u32> {
        // fixed per run from the netlist; both tiers share the state layout
        let a = self.r0.xhard_states();
        let b = self.r1.xhard_states();
        if a != b {
            self.report(
                "xhard_states",
                String::new(),
                0,
                vec![format!("free hard-switch states T0 {a:?} T1 {b:?}")],
            );
        }
        a
    }

    fn xhard_opened(&mut self, sts: &[u32]) -> bool {
        let a = self.r0.xhard_opened(sts);
        let b = self.r1.xhard_opened(sts);
        if a != b {
            self.report(
                "xhard_opened",
                String::new(),
                0,
                vec![format!("free hard-switch opening T0 {a} T1 {b}")],
            );
        }
        a
    }

    fn xhard_unlatch(&mut self) -> bool {
        let a = self.r0.xhard_unlatch();
        let b = self.r1.xhard_unlatch();
        if a != b {
            self.report(
                "xhard_unlatch",
                String::new(),
                0,
                vec![format!("free hard-switch unlatch T0 {a} T1 {b}")],
            );
        }
        a
    }

    fn xhard_cross(&mut self, xn: &[f64], prev: Option<(&[f64], f64)>) -> Option<f64> {
        let a = self.r0.xhard_cross(xn, prev);
        let b = self.r1.xhard_cross(xn, prev);
        if a.map(f64::to_bits) != b.map(f64::to_bits) {
            self.report(
                "xhard_cross",
                String::new(),
                0,
                vec![format!("switch-crossing location T0 {a:?} T1 {b:?}")],
            );
        }
        a
    }

    fn lte_now(&mut self, sc: &StepCx, l: &LteStep) -> Option<f64> {
        let a = self.r0.lte_now(sc, l);
        let b = self.r1.lte_now(sc, l);
        if a.map(f64::to_bits) != b.map(f64::to_bits) {
            self.report(
                "lte_now",
                String::new(),
                0,
                vec![format!("LTE estimate T0 {a:?} T1 {b:?}")],
            );
        }
        a
    }

    fn consistency(&mut self, ic: &IterCx) -> Option<bool> {
        let a = self.r0.consistency(ic);
        let b = self.r1.consistency(ic);
        if a != b {
            self.report(
                "consistency",
                format!("{:?}", ic.mode),
                ic.iter,
                vec![format!("consistency T0 {a:?} T1 {b:?}")],
            );
        }
        a
    }

    fn work(&self) -> (u64, u64, u64) {
        self.r0.work()
    }
    fn lu_branch(&self) -> (u64, u64) {
        self.r0.lu_branch()
    }

    fn rotate(&mut self) {
        self.r0.rotate();
        self.r1.rotate();
    }

    fn copy_state(&mut self, from: usize, to: usize) {
        self.r0.copy_state(from, to);
        self.r1.copy_state(from, to);
    }

    fn latch_retry(&mut self) {
        self.r0.latch_retry();
        self.r1.latch_retry();
    }

    fn latch_set(&mut self, v: &[f64]) {
        self.r0.latch_set(v);
        self.r1.latch_set(v);
    }

    fn defcon_gmin(&mut self, gmin: f64) {
        self.r0.defcon_gmin(gmin);
        self.r1.defcon_gmin(gmin);
    }

    fn drop_damping(&mut self) {
        self.r0.drop_damping();
        self.r1.drop_damping();
    }

    fn defcon_gmin_vmax(&self) -> (f64, bool) {
        self.r0.defcon_gmin_vmax()
    }

    fn g7_loose(&mut self, on: bool) {
        self.r0.g7_loose(on);
        self.r1.g7_loose(on);
    }

    fn g7_beyond(&mut self) -> Option<(usize, f64)> {
        self.r1.g7_beyond();
        self.r0.g7_beyond()
    }

    fn solve_unresolved(&mut self) -> bool {
        let a = self.r0.solve_unresolved();
        let b = self.r1.solve_unresolved();
        assert_eq!(a, b, "lockstep: G23 verdict T0 vs T1");
        a
    }

    fn op_freeze(&mut self, cmd: fs_dev::api::FreezeCmd) -> fs_dev::api::FreezeTally {
        let a = self.r0.op_freeze(cmd);
        let b = self.r1.op_freeze(cmd);
        assert_eq!(a, b, "lockstep: OP last-resort tallies T0 vs T1");
        a
    }

    fn diag_save(&mut self) {
        self.r0.diag_save();
        self.r1.diag_save();
    }

    fn diag_restore(&mut self) {
        self.r0.diag_restore();
        self.r1.diag_restore();
    }

    fn work_save(&mut self) {
        self.r0.work_save();
        self.r1.work_save();
        self.wk_trace = self.trace;
    }

    fn work_restore(&mut self) {
        self.r0.work_restore();
        self.r1.work_restore();
        self.trace = self.wk_trace;
    }

    fn op_last_resort(&self) -> bool {
        self.r0.op_lr
    }

    fn op_by_inspection(&mut self) {
        self.r0.op_by_inspection();
        self.r1.op_by_inspection();
    }

    fn hold_sources(&mut self, phase: Option<Phase>) {
        self.r0.hold_sources(phase);
        self.r1.hold_sources(phase);
    }

    fn pseudo_caps(&mut self, g: f64, x: &[f64]) {
        self.r0.pseudo_caps(g, x);
        self.r1.pseudo_caps(g, x);
    }

    fn breakpoints(&mut self, sc: &StepCx, bt: &mut BreakTable, on_bk: bool) {
        // Both tiers post into separate tables; they must agree.
        self.bt1.copy_from(bt);
        self.r0.breakpoints(sc, bt, on_bk);
        self.r1.breakpoints(sc, &mut self.bt1, on_bk);
        if bt.as_slice() != self.bt1.as_slice() {
            self.report(
                "breakpoints",
                String::new(),
                0,
                vec!["breakpoint tables differ".into()],
            );
        }
    }

    fn output_uic_row(&mut self, out: &mut [f64]) {
        self.r0.output_uic_row(out);
        let mut o1 = std::mem::take(&mut self.out1);
        self.r1.output_uic_row(&mut o1);
        if first_diff(out, &o1).is_some() {
            self.report(
                "output",
                String::new(),
                0,
                vec!["uic t = 0 rows differ".into()],
            );
        }
        self.out1 = o1;
    }

    fn output(&mut self, out: &mut [f64]) {
        self.r0.output(out);
        let mut o1 = std::mem::take(&mut self.out1);
        self.r1.output(&mut o1);
        if first_diff(out, &o1).is_some() {
            self.report(
                "output",
                String::new(),
                0,
                vec!["output rows differ".into()],
            );
        }
        self.out1 = o1;
    }

    fn take_mismatch(&mut self) -> Option<Box<DiffReport>> {
        self.mismatch.take()
    }

    fn ndiag(&mut self) -> Option<&mut crate::ndiag::NewtonDiag> {
        self.r1.ndiag()
    }

    fn ac_load(&mut self, ic: &IterCx) -> Result<(), IterOut> {
        let r0 = self.r0.ac_load(ic);
        let r1 = self.r1.ac_load(ic);
        if r0 != r1 {
            self.report(
                "ac_load",
                String::new(),
                0,
                vec![format!("T0 {r0:?}, T1 {r1:?}")],
            );
            return Err(IterOut::Mismatch);
        }
        r0?;
        self.ac_compare("ac_load")
    }

    fn ac_freq(&mut self, omega: f64) {
        self.r0.ac_freq(omega);
        self.r1.ac_freq(omega);
        let _ = self.ac_compare("ac_freq");
    }

    fn dc_set(&mut self, inst: u32, value: f64) -> bool {
        let h0 = self.r0.dc_set(inst, value);
        let h1 = self.r1.dc_set(inst, value);
        h0 && h1
    }

    fn hb_begin(&mut self, sel: &[bool]) -> Result<(), String> {
        self.r0.hb_begin(sel)?;
        self.r1.hb_begin(sel)
    }

    fn hb_sample(&mut self, sel: &[bool], ic: &IterCx, probes: bool) -> Result<u32, IterOut> {
        let r0 = self.r0.hb_sample(sel, ic, probes);
        let r1 = self.r1.hb_sample(sel, ic, probes);
        // the cells of the selected groups, the states and the probes: the same bits
        let p = self.r0.plan();
        let mut what = (r0 != r1).then(|| "verdict".to_string());
        let (c0, c1) = (self.r0.hb_cells(), self.r1.hb_cells());
        // cell 0 is the discard cell; the core's STEP cells are not written here
        let step = 1..p.n_dev_cells[1];
        if let Some(i) = first_diff(&c0[1][step.clone()], &c1[1][step]) {
            what = Some(format!("STEP cell {}", i + 1));
        }
        for (g, r) in p.groups.iter().enumerate().filter(|g| sel[g.0]) {
            let own = r.span[0].0 as usize..r.span[0].1 as usize;
            if let Some(i) = first_diff(&c0[2][own.clone()], &c1[2][own.clone()]) {
                what = Some(format!("group {g} ITER cell {}", own.start + i));
            }
        }
        if let Some(i) = first_diff(self.r0.state(0), self.r1.state(0)) {
            what = Some(format!("state {i}"));
        }
        if probes {
            if let Some(i) = first_diff(self.r0.hb_probes(), self.r1.hb_probes()) {
                what = Some(format!("probe {i}"));
            }
        }
        if let Some(w) = what {
            self.report(
                "hb_sample",
                String::new(),
                0,
                vec![format!("{w}: T0 and T1 differ")],
            );
            return Err(IterOut::Mismatch);
        }
        r1
    }

    fn hb_cells(&self) -> &[Vec<f64>; 3] {
        self.r1.hb_cells()
    }

    fn hb_probes(&self) -> &[f64] {
        self.r1.hb_probes()
    }

    fn tran_state(&self, t: f64, step: f64) -> Result<fs_ir::transtate::TranState, String> {
        let (a, b) = (self.r0.tran_state(t, step)?, self.r1.tran_state(t, step)?);
        // `==` would take two NaN for different
        if format!("{a:?}") != format!("{b:?}") {
            return Err("the saved states of the two tiers differ".into());
        }
        Ok(b)
    }

    fn tran_between(
        &self,
        t: f64,
        step: f64,
        back: &[f64],
        f: f64,
    ) -> Result<crate::transtate::Loaded, String> {
        let a = self.r0.tran_between(t, step, back, f)?;
        let b = self.r1.tran_between(t, step, back, f)?;
        if format!("{a:?}") != format!("{b:?}") {
            return Err("the states of the two tiers differ".into());
        }
        Ok(b)
    }

    fn tran_load(&mut self, st: &crate::transtate::Loaded) -> Result<(), String> {
        self.r0.tran_load(st)?;
        self.r1.tran_load(st)
    }

    fn tran_loaded(&mut self, st: &crate::transtate::Loaded) {
        self.r0.tran_loaded(st);
        self.r1.tran_loaded(st);
    }

    fn hb_put_state(&mut self, s0: &[f64]) {
        self.r0.hb_put_state(s0);
        self.r1.hb_put_state(s0);
    }

    fn dc_mode(&mut self, on: bool) {
        self.r0.dc_mode(on);
        self.r1.dc_mode(on);
    }

    fn dc_memory(&mut self, kept: &[(usize, f64)]) {
        self.r0.dc_memory(kept);
        self.r1.dc_memory(kept);
    }

    fn dc_point(&mut self, sc: &StepCx, first: bool, last: bool) {
        self.r0.dc_point(sc, first, last);
        self.r1.dc_point(sc, first, last);
    }

    fn ac_bufs(&self) -> &crate::engine::AcBufs {
        self.r0.ac_bufs()
    }

    fn ac_sweep(&mut self, points: usize) {
        self.r0.ac_sweep(points);
        self.r1.ac_sweep(points);
    }

    fn ac_tape_over(&self) -> Option<fs_lu::TapeOver> {
        // both tiers run the same budget test
        self.r1.ac_tape_over()
    }

    fn ac_solve(&mut self, y: &[fs_lu::C64], b: &mut [fs_lu::C64]) -> Result<(), IterOut> {
        let mut b1 = b.to_vec();
        let r0 = self.r0.ac_solve(y, b);
        let r1 = self.r1.ac_solve(y, &mut b1);
        let same = r0 == r1
            && b.iter()
                .zip(&b1)
                .all(|(x, y)| x.re.to_bits() == y.re.to_bits() && x.im.to_bits() == y.im.to_bits());
        if !same {
            self.report(
                "ac_solve",
                String::new(),
                0,
                vec!["complex solutions differ".into()],
            );
            return Err(IterOut::Mismatch);
        }
        r0
    }

    fn ac_solve_lanes(
        &mut self,
        ys: &[&[fs_lu::C64]],
        bs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        // T0 one lane at a time against the T1 lanes: same verdict, same bits in every lane
        let mut b1: Vec<Vec<fs_lu::C64>> = bs.iter().map(|b| b.to_vec()).collect();
        let r0 = self.r0.ac_solve_lanes(ys, bs);
        let mut br1: Vec<&mut [fs_lu::C64]> = b1.iter_mut().map(|b| b.as_mut_slice()).collect();
        let r1 = self.r1.ac_solve_lanes(ys, &mut br1);
        let same = r0 == r1
            && bs.iter().zip(&b1).all(|(b, c)| {
                b.iter().zip(c).all(|(x, y)| {
                    x.re.to_bits() == y.re.to_bits() && x.im.to_bits() == y.im.to_bits()
                })
            });
        if !same {
            self.report(
                "ac_solve",
                String::new(),
                0,
                vec!["complex solutions differ (lanes)".into()],
            );
            return Err((0, IterOut::Mismatch));
        }
        r0
    }

    fn ac_solve_gc_lanes(
        &mut self,
        gc: &fs_lu::GcSys,
        ws: &[f64],
        b: &[fs_lu::C64],
        xs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        // T0 one lane at a time (built matrices) against the T1 lanes built inside the
        // factorization: same verdict, same bits in every solved lane
        let mut x1: Vec<Vec<fs_lu::C64>> = xs.iter().map(|x| x.to_vec()).collect();
        let r0 = self.r0.ac_solve_gc_lanes(gc, ws, b, xs);
        let mut xr1: Vec<&mut [fs_lu::C64]> = x1.iter_mut().map(|x| x.as_mut_slice()).collect();
        let r1 = self.r1.ac_solve_gc_lanes(gc, ws, b, &mut xr1);
        let done = match &r0 {
            Ok(()) => xs.len(),
            Err((l, _)) => *l,
        };
        let same = r0 == r1
            && xs.iter().zip(&x1).take(done).all(|(x, y)| {
                x.iter().zip(y).all(|(p, q)| {
                    p.re.to_bits() == q.re.to_bits() && p.im.to_bits() == q.im.to_bits()
                })
            });
        if !same {
            self.report(
                "ac_solve",
                String::new(),
                0,
                vec!["complex solutions differ (gc lanes)".into()],
            );
            return Err((0, IterOut::Mismatch));
        }
        r0
    }

    fn ac_solve_t(&mut self, c: &mut [fs_lu::C64]) -> Result<(), IterOut> {
        let mut c1 = c.to_vec();
        let r0 = self.r0.ac_solve_t(c);
        let r1 = self.r1.ac_solve_t(&mut c1);
        let same = r0 == r1
            && c.iter()
                .zip(&c1)
                .all(|(x, y)| x.re.to_bits() == y.re.to_bits() && x.im.to_bits() == y.im.to_bits());
        if !same {
            self.report(
                "ac_solve_t",
                String::new(),
                0,
                vec!["adjoint solutions differ".into()],
            );
            return Err(IterOut::Mismatch);
        }
        r0
    }

    fn ac_noise_lanes(
        &mut self,
        ys: &[&[fs_lu::C64]],
        bs: &mut [&mut [fs_lu::C64]],
        cs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        // T0 one lane at a time against the T1 lanes: same verdict, same bits in every lane
        let mut b1: Vec<Vec<fs_lu::C64>> = bs.iter().map(|b| b.to_vec()).collect();
        let mut c1: Vec<Vec<fs_lu::C64>> = cs.iter().map(|c| c.to_vec()).collect();
        let r0 = self.r0.ac_noise_lanes(ys, bs, cs);
        let r1 = {
            let mut br1: Vec<&mut [fs_lu::C64]> = b1.iter_mut().map(|b| b.as_mut_slice()).collect();
            let mut cr1: Vec<&mut [fs_lu::C64]> = c1.iter_mut().map(|c| c.as_mut_slice()).collect();
            self.r1.ac_noise_lanes(ys, &mut br1, &mut cr1)
        };
        let bits = |u: &[&mut [fs_lu::C64]], v: &[Vec<fs_lu::C64>]| {
            u.iter().zip(v).all(|(b, c)| {
                b.iter().zip(c).all(|(x, y)| {
                    x.re.to_bits() == y.re.to_bits() && x.im.to_bits() == y.im.to_bits()
                })
            })
        };
        if !(r0 == r1 && bits(bs, &b1) && bits(cs, &c1)) {
            self.report(
                "ac_solve_t",
                String::new(),
                0,
                vec!["complex or adjoint solutions differ (noise lanes)".into()],
            );
            return Err((0, IterOut::Mismatch));
        }
        r0
    }

    fn ac_noise_gc_lanes(
        &mut self,
        gc: &fs_lu::GcSys,
        ws: &[f64],
        b: &[fs_lu::C64],
        cv: &[fs_lu::C64],
        bs: &mut [&mut [fs_lu::C64]],
        cs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        // T0 one lane at a time (built matrices) against the T1 lanes built inside the
        // factorization: same verdict, same bits in every solved lane
        let mut b1: Vec<Vec<fs_lu::C64>> = bs.iter().map(|x| x.to_vec()).collect();
        let mut c1: Vec<Vec<fs_lu::C64>> = cs.iter().map(|x| x.to_vec()).collect();
        let r0 = self.r0.ac_noise_gc_lanes(gc, ws, b, cv, bs, cs);
        let r1 = {
            let mut br1: Vec<&mut [fs_lu::C64]> = b1.iter_mut().map(|x| x.as_mut_slice()).collect();
            let mut cr1: Vec<&mut [fs_lu::C64]> = c1.iter_mut().map(|x| x.as_mut_slice()).collect();
            self.r1.ac_noise_gc_lanes(gc, ws, b, cv, &mut br1, &mut cr1)
        };
        let done = match &r0 {
            Ok(()) => ws.len(),
            Err((l, _)) => *l,
        };
        let bits = |u: &[&mut [fs_lu::C64]], v: &[Vec<fs_lu::C64>]| {
            u.iter().zip(v).take(done).all(|(x, y)| {
                x.iter().zip(y).all(|(p, q)| {
                    p.re.to_bits() == q.re.to_bits() && p.im.to_bits() == q.im.to_bits()
                })
            })
        };
        if !(r0 == r1 && bits(bs, &b1) && bits(cs, &c1)) {
            self.report(
                "ac_solve_t",
                String::new(),
                0,
                vec!["complex or adjoint solutions differ (noise gc lanes)".into()],
            );
            return Err((0, IterOut::Mismatch));
        }
        r0
    }

    fn ac_multi_lanes(
        &mut self,
        sys: AcSys,
        ys: &[&[fs_lu::C64]],
        rhs: &fs_lu::MultiRhs,
        xs: &mut [&mut [fs_lu::C64]],
        zs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        // T0 one lane at a time against the T1 lanes: same verdict, same bits of every
        // right-hand side in every solved lane
        let mut x1: Vec<Vec<fs_lu::C64>> = xs.iter().map(|x| x.to_vec()).collect();
        let mut z1: Vec<Vec<fs_lu::C64>> = zs.iter().map(|z| z.to_vec()).collect();
        let r0 = self.r0.ac_multi_lanes(sys, ys, rhs, xs, zs);
        let r1 = {
            let mut xr1: Vec<&mut [fs_lu::C64]> = x1.iter_mut().map(|x| x.as_mut_slice()).collect();
            let mut zr1: Vec<&mut [fs_lu::C64]> = z1.iter_mut().map(|z| z.as_mut_slice()).collect();
            self.r1.ac_multi_lanes(sys, ys, rhs, &mut xr1, &mut zr1)
        };
        if !(r0 == r1 && multi_same(ys.len(), &r0, xs, &x1) && multi_same(ys.len(), &r0, zs, &z1)) {
            self.report(
                "ac_multi",
                String::new(),
                0,
                vec!["complex or adjoint solutions differ (several right-hand sides)".into()],
            );
            return Err((0, IterOut::Mismatch));
        }
        r0
    }

    fn ac_multi_gc_lanes(
        &mut self,
        sys: AcSys,
        gc: &fs_lu::GcSys,
        ws: &[f64],
        rhs: &fs_lu::MultiRhs,
        xs: &mut [&mut [fs_lu::C64]],
        zs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        // T0 one lane at a time against the T1 lanes: same verdict, same bits of every
        // right-hand side in every solved lane
        let mut x1: Vec<Vec<fs_lu::C64>> = xs.iter().map(|x| x.to_vec()).collect();
        let mut z1: Vec<Vec<fs_lu::C64>> = zs.iter().map(|z| z.to_vec()).collect();
        let r0 = self.r0.ac_multi_gc_lanes(sys, gc, ws, rhs, xs, zs);
        let r1 = {
            let mut xr1: Vec<&mut [fs_lu::C64]> = x1.iter_mut().map(|x| x.as_mut_slice()).collect();
            let mut zr1: Vec<&mut [fs_lu::C64]> = z1.iter_mut().map(|z| z.as_mut_slice()).collect();
            self.r1
                .ac_multi_gc_lanes(sys, gc, ws, rhs, &mut xr1, &mut zr1)
        };
        if !(r0 == r1 && multi_same(ws.len(), &r0, xs, &x1) && multi_same(ws.len(), &r0, zs, &z1)) {
            self.report(
                "ac_multi",
                String::new(),
                0,
                vec!["complex or adjoint solutions differ (several right-hand sides)".into()],
            );
            return Err((0, IterOut::Mismatch));
        }
        r0
    }

    fn ac_noise(&mut self, sink: &mut dyn FnMut(usize, u32, u32, u32, fs_dev::api::noise::Psd)) {
        // both tiers list their sources; any difference (count, order, bits) is a mismatch
        let mut l0: Vec<(usize, u32, u32, u32, fs_dev::api::noise::Psd)> = Vec::new();
        let mut l1: Vec<(usize, u32, u32, u32, fs_dev::api::noise::Psd)> = Vec::new();
        self.r0
            .ac_noise(&mut |g, k, a, b, p| l0.push((g, k, a, b, p)));
        self.r1
            .ac_noise(&mut |g, k, a, b, p| l1.push((g, k, a, b, p)));
        let same = l0.len() == l1.len()
            && l0
                .iter()
                .zip(&l1)
                .all(|(x, y)| (x.0, x.1, x.2, x.3) == (y.0, y.1, y.2, y.3) && x.4.same_bits(y.4));
        if !same {
            let i = l0
                .iter()
                .zip(&l1)
                .position(|(x, y)| !x.4.same_bits(y.4) || x.1 != y.1)
                .unwrap_or(l0.len().min(l1.len()));
            self.report(
                "ac_noise",
                String::new(),
                0,
                vec![format!(
                    "noise sources differ at entry {i}: T0 {:?} T1 {:?}",
                    l0.get(i),
                    l1.get(i)
                )],
            );
        }
        for (g, k, a, b, p) in l0 {
            sink(g, k, a, b, p);
        }
    }

    fn noise_moving(&mut self, sink: &mut dyn FnMut(usize, fs_dev::api::noise::Moving)) {
        let (mut l0, mut l1) = (Vec::new(), Vec::new());
        self.r0.noise_moving(&mut |g, m| l0.push((g, m)));
        self.r1.noise_moving(&mut |g, m| l1.push((g, m)));
        // no NaN and no signed zero matters here: equal values are the same sources
        if l0 != l1 {
            let at = l0.iter().zip(&l1).position(|(x, y)| x != y);
            let i = at.unwrap_or(l0.len().min(l1.len()));
            let what = format!(
                "noise sources differ at entry {i}: T0 {:?} T1 {:?}",
                l0.get(i),
                l1.get(i)
            );
            self.report("noise_moving", String::new(), 0, vec![what]);
        }
        l0.into_iter().for_each(|(g, m)| sink(g, m));
    }

    fn ac_noise_freq(
        &mut self,
        z: &[&[fs_lu::C64]],
        sink: &mut dyn FnMut(usize, u32, &[fs_lu::C64]),
    ) {
        let (mut l0, mut l1) = (Vec::new(), Vec::new());
        self.r0
            .ac_noise_freq(z, &mut |g, k, c| l0.push((g, k, c.to_vec())));
        self.r1
            .ac_noise_freq(z, &mut |g, k, c| l1.push((g, k, c.to_vec())));
        let bits = |c: &[fs_lu::C64]| -> Vec<(u64, u64)> {
            c.iter().map(|v| (v.re.to_bits(), v.im.to_bits())).collect()
        };
        let same = l0.len() == l1.len()
            && l0
                .iter()
                .zip(&l1)
                .all(|(x, y)| (x.0, x.1) == (y.0, y.1) && bits(&x.2) == bits(&y.2));
        if !same {
            self.report(
                "ac_noise_freq",
                String::new(),
                0,
                vec![format!("noise densities differ: T0 {l0:?} T1 {l1:?}")],
            );
        }
        for (g, k, c) in l0 {
            sink(g, k, &c);
        }
    }
}

impl Lockstep<'_> {
    fn ac_compare(&mut self, stage: &'static str) -> Result<(), IterOut> {
        const NAMES: [&str; 6] = ["g", "c", "src_re", "src_im", "freq_re", "freq_im"];
        let (a0, a1) = (self.r0.ac_bufs().arrays(), self.r1.ac_bufs().arrays());
        for k in 0..a0.len() {
            // cell 0 of every class is the discard cell (devices may write anything there)
            if let Some(i) = first_diff(&a0[k][1..], &a1[k][1..]).map(|i| i + 1) {
                let detail = vec![format!(
                    "{} class {} cell {i}: T0 {:e} T1 {:e}",
                    NAMES[k / 3],
                    k % 3,
                    a0[k][i],
                    a1[k][i]
                )];
                self.report(stage, String::new(), 0, detail);
                return Err(IterOut::Mismatch);
            }
        }
        Ok(())
    }
}
