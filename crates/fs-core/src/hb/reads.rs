//! What the devices on the time grid read (and its class: an unknown that a device reads
//! but `.hb` does not follow stays at its operating point, and the result is silently wrong).
//!
//! Three layers. (1) [`declared`]: per kind the unknowns an instance reads; those become
//! nonlinear unknowns even without a matrix cell (a hard switch only compares its control).
//! (2) [`Hb::frozen`]: before every run all other unknowns are moved, up, down and to NaN; a
//! device whose stamps notice is refused by name. (3) In every load they are NaN, or 1e6 V and
//! more where a transistor's series resistance needs the node for its terminal current
//! ([`Hb::nowhere`]), never the operating point: a read that depends on the state of a device
//! ends as a run that does not converge.

use super::{AG_Q, FLOAT, Hb, step_cx};
use crate::engine::{Engine, IterOut};
use crate::plan::{Plan, Target, class_rank};
use fs_dev::api::{Class, IterCx};
use fs_ir::{Circuit, ExprId, ExprNode, InstKind, Leaf, UnknownId, Value};

/// The unknowns that instance `inst` reads, beside those its matrix cells show. No kind is
/// left to a default: a new one has to be put here before `.hb` can take it.
pub(super) fn declared(c: &Circuit, inst: u32) -> Vec<UnknownId> {
    use InstKind::*;
    #[cfg(test)]
    if tests::BLIND.get() {
        return Vec::new();
    }
    let i = &c.instances[inst as usize];
    let mut out = Vec::new();
    // an expression as the value of any parameter
    for p in &i.params {
        if let Value::Expr(e) = p.value {
            leaves(c, e, &mut out);
        }
    }
    if let Some(l) = &i.laplace {
        leaves(c, l.input, &mut out);
    }
    match i.kind {
        // smooth laws: a matrix cell for every voltage they read (`Hb::frozen` checks it)
        Diode | Vdmos | Mos1 | Mos2 | Mos3 | Bsim3 | Bsim4 | Bjt | Jfet | Igbt => {}
        // piecewise laws only compare: every terminal, and the controlling currents
        IdealDiode | LtSwitch | LtCSwitch | PSwitch | PCSwitch | LtADevice => {
            out.extend(&i.terminals);
            out.extend((i.controls.iter()).filter_map(|&k| c.instances[k as usize].branch));
        }
        // (their outputs are no inputs)
        BehavioralV | BehavioralI | Laplace => {}
        // constant cells; if one has a nonlinear law after all, everything it can see
        _ => {
            out.extend(&i.terminals);
            out.extend(i.branch);
            out.extend((i.controls.iter()).filter_map(|&k| c.instances[k as usize].branch));
        }
    }
    out.retain(|&u| u != 0);
    out
}

/// Loads until the devices are at rest at the operating point.
const SETTLE: usize = 100;

/// Kinds whose law is smooth and has a matrix cell for every voltage it reads.
pub(super) fn smooth(k: InstKind) -> bool {
    use InstKind::*;
    matches!(
        k,
        Diode | Vdmos | Mos1 | Mos2 | Mos3 | Bsim3 | Bsim4 | Bjt | Jfet | Igbt
    )
}

/// A value no circuit has, another one for every unknown.
fn far(u: usize) -> f64 {
    1e6 * (1 + u) as f64
}

/// The voltages and branch currents in an expression.
fn leaves(c: &Circuit, e: ExprId, out: &mut Vec<UnknownId>) {
    let mut todo = vec![e];
    let mut seen = vec![false; e as usize + 1];
    while let Some(e) = todo.pop() {
        if std::mem::replace(&mut seen[e as usize], true) {
            continue;
        }
        match c.exprs.get(e) {
            ExprNode::Leaf(Leaf::V(u) | Leaf::Branch(u)) => out.push(*u),
            ExprNode::Op(_, a) => todo.extend(a),
            _ => {}
        }
    }
}

impl<E: Engine> Hb<'_, E> {
    /// What the unknowns that no device may read have in a load: NaN. A smooth law's own
    /// terminals (behind a series resistance) only enter its terminal current, which must stay
    /// finite; `Hb::outer` brings their waveforms before a current is used.
    pub(super) fn nowhere(&self) -> Vec<f64> {
        let mut x = vec![fs_spec::NAN; self.x_op.len()];
        let own = (self.p.circuit.instances.iter()).filter(|i| smooth(i.kind));
        for &u in own.flat_map(|i| &i.terminals) {
            x[u as usize] = far(u as usize);
        }
        x[0] = 0.0;
        x
    }

    /// The first instance whose stamps change when unknowns outside N change.
    pub(super) fn frozen(&mut self) -> Option<u32> {
        let p = self.p;
        let mut follows = vec![false; p.n_unk];
        follows[0] = true;
        self.nl.iter().for_each(|&u| follows[u] = true);
        if follows.iter().all(|f| *f) {
            return None;
        }
        let nowhere = self.nowhere();
        let moved = |f: &dyn Fn(usize) -> f64| -> Vec<f64> {
            (self.x_op.iter().enumerate())
                .map(|(u, &v)| if follows[u] { v } else { f(u) })
                .collect()
        };
        // (in opposite orders, so that a comparison of two of them changes too)
        let tries = [moved(&far), moved(&|u| -far(u)), moved(&|u| nowhere[u])];
        let owner = Self::iter_cells(p);
        // the devices at rest first: a voltage limit has a memory of its own
        let at = self.x_op.clone();
        let mut st = vec![0.0; p.n_states];
        let mut here = self.stamps(&at, &mut st);
        for _ in 0..SETTLE {
            let again = self.stamps(&at, &mut st);
            let same = matches!((&here, &again), (Ok(a), Ok(b)) if a == b);
            here = again;
            if same {
                break;
            }
        }
        // reference and trials from the same states
        let here = here.and(self.stamps(&at, &mut st.clone()));
        for x in tries {
            match (&here, self.stamps(&x, &mut st.clone())) {
                (Ok(a), Ok(b)) => {
                    if let Some(k) = (0..a.len()).find(|&k| a[k] != b[k]) {
                        return Some(owner[k % owner.len()].1);
                    }
                }
                (Ok(_), Err(IterOut::Eval(inst))) => return Some(inst),
                (Ok(_), Err(_)) => return owner.first().map(|o| o.1),
                // no reference: the first load of the solution fails with the reason
                (Err(_), _) => return None,
            }
        }
        None
    }

    /// The ITER cells of the time-domain groups and their owners.
    fn iter_cells(p: &Plan) -> Vec<(usize, u32)> {
        (p.contribs.iter())
            .filter(|k| k.class == Class::Iter && (k.inst as usize) < p.circuit.instances.len())
            .filter(|k| matches!(k.target, Target::Mat(..) | Target::Rhs(_)))
            .map(|k| (k.cell as usize, k.inst))
            .collect()
    }

    /// Bits of those cells at `x`, charges, then currents; from the states `st`, which move on.
    fn stamps(&mut self, x: &[f64], st: &mut [f64]) -> Result<Vec<u64>, IterOut> {
        let cells = Self::iter_cells(self.p);
        let mut out = Vec::with_capacity(2 * cells.len());
        self.e.set_x(x);
        for ag0 in [AG_Q, 0.0] {
            self.e.hb_put_state(st);
            let sc = step_cx(self.p, ag0, 0.0);
            let ic = IterCx {
                step: &sc,
                mode: FLOAT,
                iter: 2,
                lin_check: false,
            };
            self.e.hb_sample(&self.grid_groups, &ic, false)?;
            let of = &self.e.hb_cells()[class_rank(Class::Iter)];
            out.extend(cells.iter().map(|&(k, _)| of[k].to_bits()));
        }
        st.copy_from_slice(self.e.state(0));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use crate::{ExecTier, PlanOptions, Sim};

    thread_local! {
        /// [`super::declared`] forgets everything: the runtime check has to notice.
        pub(super) static BLIND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    fn run(text: &str) -> Result<f64, String> {
        let f = crate::hb::deck_file();
        std::fs::write(&f, text).unwrap();
        let d = fs_front::load(&f, &fs_front::FrontOptions::default()).expect("deck loads");
        std::fs::remove_file(&f).unwrap();
        assert!(!d.has_errors(), "{}", d.render_diagnostics());
        let c = d.circuits.into_iter().next().unwrap();
        let p = crate::plan(&c, &PlanOptions::default()).unwrap();
        let mut w = fs_ir::output::Waveforms::default();
        Sim::new(&p)
            .unwrap()
            .run_hb(ExecTier::Check, &mut w)
            .map_err(|e| e.to_string())?;
        let k = (w.columns.iter()).position(|c| c.eq_ignore_ascii_case("V(o)"));
        Ok(w.data[k.unwrap()][0])
    }

    /// A read that nobody declared is refused by name; declared, the switch switches.
    #[test]
    fn hb_an_undeclared_read_is_refused() {
        // mean = 1.5 V times the share of the period in which it is on
        for (inst, mean, element) in [
            (
                "S1",
                0.67,
                "S1 a o g 0 SX\n.model SX SW(Ron=1k Roff=1Meg Vt=0.4)",
            ),
            (
                "S1",
                0.83,
                "S1 a o 0 g SX\n.model SX SW(Ron=1k Roff=1Meg Vt=-0.4)",
            ),
            (
                "S1",
                0.67,
                "S1 a o g 0 SX\n.model SX VSWITCH(Ron=1k Roff=1Meg Von=0.4 Voff=0.4)",
            ),
            (
                "W1",
                0.67,
                "RS g s 1k\nVS s 0 0\nW1 a o VS SX\n.model SX CSW(Ron=1k Roff=1Meg It=0.4m)",
            ),
        ] {
            let deck = format!(
                "* t\nVC g 0 SINE(0.3 0.6 1Meg)\nV1 a 0 3\nR1 o 0 1k\n{element}\n.hb 1Meg order=31\n.end\n"
            );
            BLIND.set(true);
            let e = run(&deck).expect_err(inst);
            BLIND.set(false);
            assert!(
                e.to_lowercase()
                    .contains(&format!("cannot take {}: it reads", inst.to_lowercase())),
                "{e}"
            );
            let v = run(&deck).unwrap();
            assert!((v - mean).abs() < 0.02, "{inst}: {v}");
        }
    }
}
