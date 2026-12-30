//! DAC5: a digitally selected resistance between n7 and n8.
//!
//! Bits `b_k = (V(n_k) - V(n8) >= Ref)` for the connected inputs n1 (LSB) .. n5 (MSB); a pin
//! tied to com reads 0. Word `w = sum b_k 2^(k-1)`; resistance `table[min(w, len-1)]`
//! (`table(...)`/`tbl(...)`, at least one value, negative values allowed; without a table
//! LTspice's built-in 32-entry table [`DEFAULT_TABLE`]). Ref defaults to
//! `(Vhigh+Vlow)/2` (Vhigh 1, Vlow 0); `Vt` is accepted and has no effect. Switching is
//! implicit in Newton (the word at the iterate), memoryless, also at the OP.

use fs_ir::{InstId, UnknownId};

use super::common::{FlipGuard, HoldCounters, Params, Pins, is_type, quad};
use crate::api::{
    CellId, Class, DecisionId, Decisions, Decline, DeviceKind, Diagnostic, EvalError, Group,
    IterCx, IterStatus, Phase, PlanCx, States, Tier,
};

const KNOWN: &[&str] = &["table", "ref", "vhigh", "vlow", "vt"];

/// LTspice 17.2.4's resistances of a DAC5 without `table` (ohm, words 0..31; probes
/// dac5_nt, _nt5v, _ntvh, _nt1x: the same per word at 1.5 V and 5 V across,
/// with Vhigh 5, and in a second deck; `160000/(24 - w)` for words 0-15 and `320000/(35 - w)` for
/// 16-31, rounded to 0.01 ohm as LTspice stores them (rel. 1e-16 vs the probe, the unrounded
/// ratios are up to 5e-7 off)); previously declined as `lt:adev:DAC5:table`.
const DEFAULT_TABLE: [f64; 32] = [
    6666.67, 6956.52, 7272.73, 7619.05, 8000.0, 8421.05, 8888.89, 9411.76, 10000.0, 10666.67,
    11428.57, 12307.69, 13333.33, 14545.45, 16000.0, 17777.78, 16842.11, 17777.78, 18823.53,
    20000.0, 21333.33, 22857.14, 24615.38, 26666.67, 29090.91, 32000.0, 35555.56, 40000.0,
    45714.29, 53333.33, 64000.0, 80000.0,
];

#[derive(Clone, Debug, PartialEq)]
pub struct DaCfg {
    pub rf: f64,
    /// Conductances 1/R per table entry.
    pub g: Vec<f64>,
}

impl DaCfg {
    /// Conductance for input word `w` (entries beyond the table repeat the last, probe
    /// da_pins A4-A7).
    #[inline]
    pub fn conductance(&self, w: u32) -> f64 {
        let k = (w as usize).min(self.g.len() - 1);
        self.g[k]
    }
}

/// Resolve one DAC5 instance (spec 14.5).
pub fn resolve(ir: &fs_ir::Circuit, id: InstId) -> Result<(DaCfg, Pins), Decline> {
    let inst = &ir.instances[id as usize];
    let p = Params::read(id, inst, "DAC5", KNOWN)?;
    let pins = Pins::of(inst);
    if pins.conn(6).is_some() {
        return Err(p.refuse("pin6", "DAC5 n6 is not measured"));
    }
    let t = p.table().unwrap_or(&DEFAULT_TABLE);
    if t.is_empty() {
        return Err(p.refuse("table", "empty DAC5 table"));
    }
    if t.contains(&0.0) {
        return Err(p.bad_value("table", "zero resistance"));
    }
    let (vhigh, vlow) = (p.get("vhigh").unwrap_or(1.0), p.get("vlow").unwrap_or(0.0));
    Ok((
        DaCfg {
            rf: p.get("ref").unwrap_or((vhigh + vlow) / 2.0),
            g: t.iter().map(|r| 1.0 / r).collect(),
        },
        pins,
    ))
}

pub struct Dac5;

struct Lane {
    inst: InstId,
    cfg: DaCfg,
    bits: [Option<UnknownId>; 5],
    c: UnknownId,
    m: [CellId; 4],
    dec: [Option<DecisionId>; 5],
    guard: FlipGuard,
}

pub struct DaGroup {
    lanes: Vec<Lane>,
    /// Current columns I8/I7/I6 (`common::TermProbes`).
    probes: super::common::TermProbes,
    /// `RunCx::s1_lanes` (`.options fs_s1lanes=1`): the FSSPEC-2 S1 rule is on.
    s1: bool,
    counters: HoldCounters,
}

impl Lane {
    /// The word at `x` (writes the bit decisions when given).
    #[inline]
    fn word(&self, x: &[f64], mut dec: Option<&mut Decisions>) -> u32 {
        let vc = x[self.c as usize];
        let mut w = 0;
        for (k, n) in self.bits.iter().enumerate() {
            let Some(n) = n else { continue };
            let c = x[*n as usize] - vc - self.cfg.rf;
            if c >= 0.0 {
                w |= 1 << k;
            }
            if let (Some(d), Some(id)) = (dec.as_deref_mut(), self.dec[k]) {
                d.bits[id as usize] = c >= 0.0;
                d.cross[id as usize] = c;
            }
        }
        w
    }
}

impl Group for DaGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::Nothing
    }
    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        self.probes.names(sink);
    }
    fn probes_from_cells(&self) -> bool {
        true
    }
    fn ac_probe(&self, k: usize) -> crate::api::AcProbe {
        self.probes.ac(k)
    }
    fn eval_iter(
        &mut self,
        _tier: Tier,
        cx: &IterCx,
        x: &[f64],
        _st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let mut status = IterStatus::default();
        for l in &mut self.lanes {
            let raw = l.word(x, Some(dec));
            let (w, nc) = l.guard.step(cx.iter, raw, &mut self.counters);
            status.noncon += u32::from(nc);
            if cx.lin_check && self.s1 {
                // FSSPEC-2 S1: the stamp is a constant conductance per word, so
                // the load at x1 is exact iff the word used is the raw word at x1 (no branch
                // hold; a word change against the previous load reports NONCON); outside the
                // transient: fail
                let pass = cx.mode.phase == Phase::Tran && w == raw;
                status.lin_fail += u32::from(!pass);
            }
            let g = l.cfg.conductance(w);
            if !g.is_finite() {
                return Err(EvalError {
                    inst: l.inst,
                    what: "DAC5 conductance not finite",
                });
            }
            quad(out, &l.m, g);
        }
        Ok(status)
    }

    /// FSSPEC-2 S1 inside the load, with `fs_s1lanes=1` (else no rule): see
    /// `eval_iter`.
    fn lin_check(&self) -> bool {
        self.s1
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        if let Some(l) = self.lanes.first() {
            if self.counters.holds > 0 {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "lt:adev:hold",
                    count: self.counters.holds,
                    message: "DAC5 word branch holds engaged (group total)",
                });
            }
            if self.counters.releases > 0 {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "lt:adev:hold-release",
                    count: self.counters.releases,
                    message: "DAC5 branch holds released as inconsistent (group total)",
                });
            }
        }
    }
}

impl DeviceKind for Dac5 {
    fn key(&self) -> &'static str {
        "lt:adev:DAC5"
    }

    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        is_type(ir, inst, "dac5")
    }

    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut lanes = Vec::with_capacity(insts.len());
        let mut probes = super::common::TermProbes::default();
        for &i in insts {
            let (cfg, pins) = resolve(cx.circuit(), i)?;
            probes.add(i, pins.conn(7).is_some());
            // n7 tied to com: no resistance (an unused pin)
            let Some(o) = pins.conn(7) else { continue };
            let c = pins.com();
            let m = [
                cx.matrix(i, o, o, Class::Iter),
                cx.matrix(i, o, c, Class::Iter),
                cx.matrix(i, c, o, Class::Iter),
                cx.matrix(i, c, c, Class::Iter),
            ];
            let mut bits = [None; 5];
            let mut dec = [None; 5];
            for k in 0..5 {
                bits[k] = pins.conn(k + 1);
                // a bit flip changes the resistance: an ordinary decision (G4)
                dec[k] = bits[k].map(|_| cx.decision(i));
            }
            lanes.push(Lane {
                inst: i,
                cfg,
                bits,
                c,
                m,
                dec,
                guard: FlipGuard::default(),
            });
        }
        Ok(Some(Box::new(DaGroup {
            lanes,
            probes,
            s1: cx.run().s1_lanes >= 1,
            counters: HoldCounters::default(),
        })))
    }
}
