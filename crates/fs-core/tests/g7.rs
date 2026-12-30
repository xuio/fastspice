//! G7 per-device waiver: a device whose own convergence test fails
//! although its inputs no longer move gets the waiver once its inputs are within their
//! attainable precision; a group that does not report its failing instances never does. All
//! runs in check mode (T0 == T1).

mod common;

use common::*;
use fs_core::{ExecTier, PlanOptions, RunStats, Sim, SimError, plan_with};
use fs_dev::api::{
    Class, Decisions, Decline, DeviceKind, EvalError, Group, Init, IterCx, IterStatus, PlanCx,
    States, Tier,
};
use fs_ir::output::Waveforms;
use fs_ir::{Circuit, InstId, InstKind};

/// A 1 mS conductance to ground (marker kind Jfet) whose convergence test fails in every
/// FLOAT iteration (a test that can never be satisfied, like one limited by roundoff).
struct Picky {
    report: bool,
}
struct PickyGroup {
    cells: Vec<u32>,
    insts: Vec<InstId>,
    report: bool,
    failing: bool,
}
impl DeviceKind for Picky {
    fn key(&self) -> &'static str {
        "test:picky"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Jfet
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut cells = Vec::new();
        for &i in insts {
            let a = cx.circuit().instances[i as usize].terminals[0];
            cells.push(cx.matrix(i, a, a, Class::Iter));
        }
        Ok(Some(Box::new(PickyGroup {
            cells,
            insts: insts.to_vec(),
            report: self.report,
            failing: false,
        })))
    }
}
impl Group for PickyGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn eval_iter(
        &mut self,
        _tier: Tier,
        cx: &IterCx,
        _x: &[f64],
        _st: &mut States,
        out: &mut [f64],
        _dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        for &c in &self.cells {
            out[c as usize] = 1e-3;
        }
        self.failing = cx.mode.init == Init::Float && cx.mode.phase == fs_dev::api::Phase::Tran;
        Ok(IterStatus {
            noncon: 0,
            convfail: if self.failing {
                self.cells.len() as u32
            } else {
                0
            },
            ..IterStatus::default()
        })
    }
    fn convfail_insts(&self, sink: &mut dyn FnMut(InstId)) {
        if self.report && self.failing {
            for &i in &self.insts {
                sink(i);
            }
        }
    }
}

static PICKY: Picky = Picky { report: true };
static SILENT: Picky = Picky { report: false };
static REG_PICKY: &[&dyn DeviceKind] = &[&fs_dev::resistor::Resistor, &TVsrc, &TCap, &PICKY];
static REG_SILENT: &[&dyn DeviceKind] = &[&fs_dev::resistor::Resistor, &TVsrc, &TCap, &SILENT];

fn circuit() -> Circuit {
    let mut b = B::new();
    b.v("v1", "in", "0", TWave::Sin(0.0, 1.0, 1e3));
    b.r("r1", "in", "a", 1e3);
    b.cap("c1", "a", "0", 1e-7);
    b.r("r2", "a", "0", 1e3);
    b.tran(0.0, 2e-3, None, false);
    let mut c = b.build();
    let mut m = c.instances[3].clone();
    m.name = "x1".into();
    m.kind = InstKind::Jfet;
    m.params.clear();
    c.instances.push(m);
    c
}

fn run(reg: &[&'static dyn DeviceKind], g7: bool) -> Result<(Waveforms, RunStats), SimError> {
    let c = circuit();
    let p = plan_with(&c, &PlanOptions::default(), reg).unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p)?;
    sim.set_g7(g7);
    let mut w = Waveforms::default();
    let st = sim.run_tran(ExecTier::Check, &mut w)?;
    Ok((w, st))
}

#[test]
fn waiver_when_the_failing_device_does_not_move() {
    let (w, st) = run(REG_PICKY, true).unwrap_or_else(|e| panic!("{e}"));
    let g = &st.guards;
    println!("{g:?}; points {} iterations {}", st.points, st.iterations);
    assert_eq!(*w.scale.last().unwrap(), 2e-3);
    assert!(g.g7_waived > 0 && g.g7_waived <= st.points + st.rejected);
    assert_eq!(g.g7_waive_saturated, 0);
    // waived at the first G7 iteration of every attempt: the RC is linear, so the inputs of the
    // device stop moving (bitwise) after the second iteration
    assert!(st.iterations >= 8 * st.points);
}

#[test]
fn no_waiver_without_g7_or_without_the_instance_report() {
    for (reg, g7) in [(REG_PICKY, false), (REG_SILENT, true)] {
        match run(reg, g7) {
            Err(SimError::TimestepTooSmall { .. }) | Err(SimError::RescueBudget { .. }) => {}
            other => panic!("expected a failed run, got {:?}", other.map(|r| r.1.guards)),
        }
    }
}
