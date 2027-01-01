//! LTspice's "OP point found by inspection": when
//! nothing in the circuit excites it at t = 0, LTspice 17.2.4 skips the OP solve, reports the
//! zero vector and starts the transient from it. The predicate, per analysis point (every
//! `.step` point is its own circuit), black-box probed (probe series q4: ~140 decks, q5: 39
//! decks):
//!
//! - (a) no `.ic` value and no instance `ic=` value other than 0 (`ic=0`, `.ic V(q)=0` keep
//!   it; probed on C and L);
//! - (b) no A-device (`LtADevice`, incl. OTA, and `LtMachine`), whatever its output;
//! - (c) every independent V and I source is 0 at t = 0, by the value the OP loads: `.op` the
//!   DC value if given, else the waveform at 0; transient OP the waveform at 0 (a PWL holds its
//!   first value back to 0; a `startup` ramp is 0, i.e. a top-level DC-only source), else the DC
//!   value (a DC-only source inside a subcircuit under `startup` too). AC, `Rser`, `.param`
//!   values do not matter;
//! - (d) K(e) = 0 for every behavioral V/I output expression (B `V=`/`I=`, E/G `value=`,
//!   `table`, `poly`) and every Laplace input (LTspice 17.2.4 solves `E LAPLACE {V(a)+1}`
//!   and `B V=V(a)+1 laplace=`; before, their transient started from 0), see [`k`].
//!
//! Every other element never matters (R, C, L, K, linear E/G/F/H, D, ideal D, BJT, JFET, MOS
//! levels 1/2/3/8, VDMOS, S, W, B `R=`, C `Q=`, L `Flux=`, T lines; probed).
//!
//! The effect (op.rs [`crate::op::inspection`]): x = 0 and all states 0 (switches OFF), no
//! Newton and no load; the reported currents follow from that vector (a switch with `Vser`
//! reports `-Vser*(1/Roff+gmin)`, everything else 0).

use fs_expr::prim;
use fs_ir::{Circuit, ExprId, ExprNode, InstKind, Leaf, Op, Value, WaveKind};
use fs_spec::wave::{Waveform, startup_ramps};

/// Does LTspice find the OP by inspection? `tran`: the transient OP (else `.op`).
pub(crate) fn holds(c: &Circuit, tran: bool) -> bool {
    let startup = tran
        && c.analyses
            .iter()
            .any(|a| matches!(a, fs_ir::Analysis::Tran { startup: true, .. }));
    if c.ic.iter().any(|&(_, v)| v != 0.0) {
        return false;
    }
    c.instances.iter().all(|i| match i.kind {
        // a Verilog-A module may contribute at x = 0 (its own sources)
        InstKind::LtADevice | InstKind::LtMachine | InstKind::Va | InstKind::Ibis => false,
        InstKind::SxLogic | InstKind::SxDigital => false,
        // an initial condition (C, L, also C `Q=` / L `Flux=`; other kinds' `ic=` unprobed)
        _ if param(i, "ic").is_some_and(|v| const_value(c, v) != Some(0.0)) => false,
        InstKind::Vsource | InstKind::Isource => source_t0(i, tran, startup) == Some(0.0),
        InstKind::BehavioralV | InstKind::BehavioralI => {
            let key = if i.kind == InstKind::BehavioralV {
                "v"
            } else {
                "i"
            };
            match param(i, key) {
                Some(Value::Expr(e)) => k(c, *e).is_some_and(|(v, _)| v == 0.0),
                Some(Value::Num(v)) => *v == 0.0,
                _ => false,
            }
        }
        InstKind::Laplace => {
            (i.laplace.as_ref()).is_some_and(|l| k(c, l.input).is_some_and(|(v, _)| v == 0.0))
        }
        _ => true,
    })
}

fn param<'a>(i: &'a fs_ir::Instance, key: &str) -> Option<&'a Value> {
    i.params
        .iter()
        .find(|p| p.key.eq_ignore_ascii_case(key))
        .map(|p| &p.value)
}

fn const_value(c: &Circuit, v: &Value) -> Option<f64> {
    match v {
        Value::Num(x) => Some(*x),
        Value::Expr(e) => match exact(c, *e)? {
            (x, false) => Some(x),
            _ => None,
        },
        _ => None,
    }
}

/// The source's value at t = 0 as the OP loads it (fs-dev source.rs `value`); None where the
/// waveform is invalid (the source declines later anyway).
fn source_t0(i: &fs_ir::Instance, tran: bool, startup: bool) -> Option<f64> {
    let s = i.source.as_ref();
    let dc = s.and_then(|s| s.dc);
    let wave = match s.and_then(|s| s.wave.as_ref()) {
        None => None,
        Some(w) => Some(match w.kind {
            WaveKind::Pulse => Waveform::pulse(&w.args, w.ncycles).ok()?,
            WaveKind::Sin => Waveform::sin(&w.args, w.ncycles).ok()?,
            // the time scale only matters after the first breakpoint
            WaveKind::Exp => Waveform::exp(&w.args, 1.0).ok()?,
            WaveKind::Pwl => Waveform::pwl(&w.pwl).ok()?,
            WaveKind::Sffm => Waveform::sffm(&w.args).ok()?,
            WaveKind::Fra => Waveform::fra(&w.args).ok()?,
            WaveKind::Tones => Waveform::tones(&w.args).ok()?,
            WaveKind::File => Waveform::file(w).ok()?,
        }),
    };
    Some(match (wave, tran) {
        (Some(w), true) => w.value(0.0),
        // `startup` ramps a top-level DC-only source from 0 (q5 `startup`); a source inside a
        // subcircuit keeps its DC value (the same rule as the source kind, src_startup_subcap)
        (None, true) if startup && startup_ramps(&i.name, false) => 0.0,
        (_, false) if dc.is_some() => dc.unwrap_or(0.0),
        (Some(w), false) => w.value(0.0),
        (None, _) => dc.unwrap_or(0.0),
    })
}

/// LTspice's inspection value K(e) and whether `e` depends on a node voltage, or None where
/// the rule is unknown (then the OP is solved). Constant folding has already run (fs-front
/// `Pool::op`, run-time rewrites `x*0 -> 0`, `x/x -> 1`). Leaves: `V(node)` = 0 (node
/// dependent); `time` = 0, `I(...)` = 0 and `temp` are non-node constants (q5 `b_ir`, `b_iv`,
/// `b_temp`, `b_vtemp`; q4 `exp(I(R1))`). Then:
/// - `a ± b` = K(a) ± K(b), `-a` = -K(a);
/// - `a*b` = K(a)*K(b) when one factor is node-free, else 0 (`(V+1)*(V+1)` gives 0);
/// - exact class: `/`, cos, cosh, acos, ln, log10, ceil, floor, int, round, sgn, buf, inv,
///   max, if, table, u, stp, uplim, dnlim, comparisons and logic: the exact value of the
///   whole subtree at the zero vector (`ln(exp(V)+1)` = ln 2);
/// - `limit(x, a, b)`: limit of the exact argument values, a non-constant compound argument
///   (a V, I, `time` or `temp` leaf inside) counting as 0 (`limit(time+1,-2,2)` = 0);
/// - a one-point `table(x, x1, y1)` is the constant `y1` in all of these rules;
/// - zero class: exp, sin, tan, sinh, tanh, asin, acosh, asinh, atan, atan2, atanh, sqrt,
///   abs, `**`/pow, pwr, pwrs, hypot, min, uramp and the stateful ddt, delay: 0 when an
///   argument depends on a node (`min(V+1,0.5)` = 0, `delay(V+1,1u)` = 0), else exact;
/// - `sdt`/`idt(x, ic, rst)` = K(ic), its OP value (0 without `ic`), whatever `x` and `rst`.
pub(crate) fn k(c: &Circuit, e: ExprId) -> Option<(f64, bool)> {
    fs_spec::stack::check(0);
    match &c.exprs.nodes[e as usize] {
        ExprNode::Const(_) | ExprNode::Leaf(_) => exact(c, e),
        ExprNode::Op(op, a) => {
            let op = *op;
            match op {
                Op::Neg => k(c, a[0]).map(|(v, d)| (-v, d)),
                Op::Add | Op::Sub => {
                    let (x, dx) = k(c, a[0])?;
                    let (y, dy) = k(c, a[1])?;
                    Some((if op == Op::Add { x + y } else { x - y }, dx || dy))
                }
                Op::Mul if zero_factor(c, a) => Some((0.0, false)),
                Op::Mul => {
                    let (x, dx) = k(c, a[0])?;
                    let (y, dy) = k(c, a[1])?;
                    Some((if dx && dy { 0.0 } else { x * y }, dx || dy))
                }
                // `sdt`/`idt(x[, ic[, rst]])`: its OP value `ic` (0 without), whatever `x` and
                // `rst` are (`idt(V(a),0.1)` with V(a) = 0 at t = 0 is solved by Newton
                // in LTspice, fixtures fe2/expr ar_idt2/ar_idt3/ar_sdt3; `idt(1)`, `idt(1e6)`
                // and `1e3*idt(V(a))` are found by inspection, fe2/sdt idt_one, lag_big,
                // idt_step). A node-dependent `ic` is unprobed: its K like any subexpression.
                Op::Sdt => match a.get(1) {
                    Some(&ic) => k(c, ic),
                    None => Some((0.0, false)),
                },
                // `limit(x, a, b)`: the run-time limit of its arguments where every compound
                // argument that is not a constant counts as 0, also a node-free one; a
                // constant or a bare leaf keeps its value (`temp` its temperature). So
                // `limit(time+1,-2,2)`, `limit(1,-85,time+5)`, `limit(-1,time-5,85)` and
                // `limit(cos(time)+3,-85,2)` are 0 (found by inspection), while
                // `limit(1,time-5,85)`, `limit(time+1,0.5,2)`, `limit(1+0*time,..)`,
                // `limit(temp,..)` and `limit(1,-85,temp)` are not (solved). gen_67;
                // LTspice 17.2.4 probe series 1-5.
                Op::Limit if a.len() == 3 => {
                    let mut v = [0.0; 3];
                    let mut dep = false;
                    for (j, &x) in a.iter().enumerate() {
                        dep |= depends(c, x)?;
                        let bare = matches!(
                            c.exprs.nodes[x as usize],
                            ExprNode::Const(_) | ExprNode::Leaf(_)
                        );
                        if bare || constant(c, x)? {
                            v[j] = exact(c, x)?.0;
                        }
                    }
                    Some((prim::fold(op, &v)?, dep))
                }
                _ if zero_class(op) => {
                    let mut dep = false;
                    for &x in a {
                        dep |= depends(c, x)?;
                    }
                    if dep { Some((0.0, true)) } else { exact(c, e) }
                }
                _ => exact(c, e),
            }
        }
    }
}

/// A literal 0 factor makes a product a node-free 0 (`exp(0*V(s))` is solved, q4 `b2_exp0`,
/// as `exp(0)`; fs-front folds `x*0` itself, not `0*x`).
fn zero_factor(c: &Circuit, a: &[ExprId]) -> bool {
    a.iter()
        .any(|&x| matches!(c.exprs.nodes[x as usize], ExprNode::Const(v) if v == 0.0))
}

/// `table(x, x1, y1)` with ONE point is the constant `y1` whatever `x` is: LTspice 17.2.4
/// keeps a node- or time-dependent `x` out of the inspection rules (g6_crawl_fin:
/// `limit(sqrt(abs(table(sin(2*pi*time/820u),-4,-1.1)<=pi)+400m),-55,55)` is solved with
/// sqrt(1.4); `sqrt(table(V(s),-4,1.1))` = sqrt(1.1), `(table(V(s),0,1)+1)*(V(s)+1)` = 2,
/// while `table(time,0,1,1,1)` with two equal points counts as time dependent; probe series
/// f1080fix1 p1-p3).
fn one_pair(a: &[ExprId]) -> bool {
    a.len() == 3
}

fn zero_class(op: Op) -> bool {
    matches!(
        op,
        Op::Exp
            | Op::Sin
            | Op::Tan
            | Op::Sinh
            | Op::Tanh
            | Op::Asin
            | Op::Acosh
            | Op::Asinh
            | Op::Atan
            | Op::Atan2
            | Op::Atanh
            | Op::Sqrt
            | Op::Abs
            | Op::Pow
            | Op::Pwr
            | Op::Pwrs
            | Op::Hypot
            | Op::Min
            | Op::Uramp
            | Op::Ddt
            | Op::Delay
            | Op::Hold
    )
}

/// Does `e` depend on a node voltage? None for leaves without a rule (`S`, `X`).
fn depends(c: &Circuit, e: ExprId) -> Option<bool> {
    fs_spec::stack::check(0);
    match &c.exprs.nodes[e as usize] {
        ExprNode::Const(_) => Some(false),
        ExprNode::Leaf(Leaf::V(_)) => Some(true),
        ExprNode::Leaf(Leaf::Time | Leaf::Temp | Leaf::Branch(_) | Leaf::DeviceCurrent(_)) => {
            Some(false)
        }
        ExprNode::Leaf(Leaf::S | Leaf::X) => None,
        ExprNode::Op(Op::Mul, a) if zero_factor(c, a) => Some(false),
        ExprNode::Op(Op::Table, a) if one_pair(a) => depends(c, a[2]),
        ExprNode::Op(_, a) => {
            let mut d = false;
            for &x in a {
                d |= depends(c, x)?;
            }
            Some(d)
        }
    }
}

/// Is `e` a constant (no node, `time`, `I(...)` or `temp` leaf, a literal 0 factor making a
/// product constant)? None for leaves without a rule (`S`, `X`).
fn constant(c: &Circuit, e: ExprId) -> Option<bool> {
    fs_spec::stack::check(0);
    match &c.exprs.nodes[e as usize] {
        ExprNode::Const(_) => Some(true),
        ExprNode::Leaf(Leaf::S | Leaf::X) => None,
        ExprNode::Leaf(_) => Some(false),
        ExprNode::Op(Op::Mul, a) if zero_factor(c, a) => Some(true),
        ExprNode::Op(Op::Table, a) if one_pair(a) => constant(c, a[2]),
        ExprNode::Op(_, a) => {
            let mut k = true;
            for &x in a {
                k &= constant(c, x)?;
            }
            Some(k)
        }
    }
}

/// The exact value of `e` at the zero vector, t = 0, with the run-time function rules, and its
/// node dependence. None for stateful ops (outside the zero class) and leaves without a rule.
fn exact(c: &Circuit, e: ExprId) -> Option<(f64, bool)> {
    fs_spec::stack::check(0);
    match &c.exprs.nodes[e as usize] {
        ExprNode::Const(v) => Some((*v, false)),
        ExprNode::Leaf(l) => match l {
            Leaf::V(_) => Some((0.0, true)),
            Leaf::Time | Leaf::Branch(_) | Leaf::DeviceCurrent(_) => Some((0.0, false)),
            Leaf::Temp => Some((c.temp, false)),
            Leaf::S | Leaf::X => None,
        },
        ExprNode::Op(Op::Mul, a) if zero_factor(c, a) => Some((0.0, false)),
        ExprNode::Op(Op::Table, a) if one_pair(a) => exact(c, a[2]),
        ExprNode::Op(op, a) => {
            let mut v = Vec::with_capacity(a.len());
            let mut dep = false;
            for &x in a {
                let (y, d) = exact(c, x)?;
                v.push(y);
                dep |= d;
            }
            Some((prim::fold(*op, &v)?, dep))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::holds;

    /// `holds` on the elaborated deck `body` (+ `analysis`); the verdicts are LTspice 17.2.4's
    /// (probe series q4/q5: ".OP point found by inspection." or a Newton OP in its log).
    fn insp(body: &str, analysis: &str) -> bool {
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("fs-insp-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("d.net");
        let text = format!(
            "* insp\nV1 s 0 PULSE(0 1 1u 1u 1u 5u 10u)\nR1 s a 100\nR2 a 0 1k\n{body}\n{analysis}\n.end\n"
        );
        std::fs::write(&p, text).unwrap();
        let d = fs_front::load(&p, &fs_front::FrontOptions::default()).expect("deck loads");
        std::fs::remove_dir_all(&dir).ok();
        assert!(!d.has_errors(), "{body}: {}", d.render_diagnostics());
        let c = &d.circuits[0];
        holds(c, analysis.starts_with(".tran"))
    }

    const TRAN: &str = ".tran 0 20u 0 0.1u";

    #[test]
    fn behavioral_k_table_matches_ltspice() {
        let insp_cases = [
            "exp(V(s))",
            "2*exp(V(s))",
            "exp(-V(s))",
            "exp(V(s)+0)",
            "sin(V(s))",
            "sin(V(s)+1)",
            "sqrt(V(s)+1)",
            "tanh(V(s)+1)",
            "V(s)*2",
            "cos(V(s))-1",
            "(1+V(s))*(1+V(s))",
            "cos(V(s))*cos(V(s))",
            "cos(V(s))*exp(V(s))",
            "exp(cos(V(s)))",
            "min(V(s)+1,0.5)",
            "abs(V(s)-1)",
            "pwr(V(s)+2,1)",
            "(V(s)+1)**2",
            "hypot(V(s),1)",
            "uramp(V(s)+1)",
            "atan2(V(s)+1,1)",
            "exp(1)*V(s)+exp(V(s))",
            "I(R1)",
            "V(s)*temp",
            "V(s)>0.5",
            "uplim(V(s),1,0.1)",
            "ddt(V(s))",
            "sdt(V(s))",
            "delay(V(s)+1,1u)",
            "idt(1)",
            "1e3*idt(V(s))",
            // gen_67: limit() zeroes its non-constant compound arguments (probe series 1-5)
            "limit(time+1,-2,2)",
            "limit(cos(time),-2,2)",
            "limit(inv(time),-85,85)",
            "limit(cos(V(s)),-2,2)",
            "limit(1,-85,time+5)",
            "limit(1,-85,V(s)+5)",
            "limit(1,-85,temp+5)",
            "limit(-1,time-5,85)",
            "limit(1,time+5,-85)",
            "limit(-2,time+1,2)",
            "limit(cos(time)+3,-85,2)",
            "limit(time+3,time-5,85)",
            "limit(temp+1,-85,85)",
            "limit(-1,temp-100,85)",
            "limit(limit(time,-2,2)+1,-85,85)",
            "limit(abs(time)+1,-85,85)",
            // Only a ONE-point table() is a constant (probe series p1-p3)
            "limit(table(time,0,1,1,2)*2,-55,55)",
            "limit(table(time+0.5,0,1,1,2),-55,55)",
            "limit(table(time,0,1,1,1),-55,55)",
            "limit(table(time,-4,-1.1)+time+2,-55,55)",
            "limit(table(time,-4,-1.1)+V(s)+2,-55,55)",
            "limit(table(V(s),-4,-1.1)*V(s)+2,-55,55)",
            "limit(table(1,-4,-1.1)+time+2,-55,55)",
            "sqrt(table(V(s),0,1,1,2))",
        ];
        let newton_cases = [
            "V(s)+1",
            "cos(V(s))",
            "cosh(V(s))",
            "exp(0*V(s))",
            "exp(V(s))-0.5",
            "exp(time)",
            "time+1",
            "if(V(s)>0.5,0,1)",
            "log(V(s)+2)",
            "1+0*V(s)",
            "table(V(s),0,1,1,2)",
            "u(-V(s)+0.5)",
            "acos(V(s))",
            "ln(exp(V(s))+1)",
            "cos(exp(V(s)))",
            "(V(s)+1)/2",
            "1/(V(s)+1)",
            "max(V(s),1)",
            "(V(s)+1)*2",
            "V(s)*V(s)+1",
            "V(s)**2+V(s)*0+cos(V(s))",
            "(V(s)+1)/(V(s)+1)",
            "exp(V(s))+cos(V(s))",
            "exp(I(R1))",
            "I(V1)*2+1",
            "temp",
            "V(s)<0.5",
            "stp(V(s)+1)",
            "dnlim(V(s)+2,1,0.1)",
            "ddt(V(s))+1",
            // (fe2/expr ar_idt2, ar_idt3, ar_sdt3): the OP value of idt is its ic
            "idt(V(s),0.1)",
            "idt(V(s),0.1,V(s)>0.5)",
            "sdt(V(s),0.1,V(s)>0.5)",
            // gen_67: constant or bare-leaf limit() arguments keep their values
            "limit(1,-85,85)",
            "limit(1+0*time,-85,85)",
            "limit(1,cos(time)-5,85)",
            "limit(1,V(s)-5,85)",
            "limit(temp,-85,85)",
            "limit(temp*1,-85,85)",
            "limit(1,-85,temp)",
            "limit(1,85,time-5)",
            "limit(time+1,0.5,2)",
            "limit(V(s)+1,0.5,2)",
            "limit(time-3,-85,-2)",
            "limit(exp(0*V(s)),-2,2)",
            "limit(inv(0*V(s)),-85,85)",
            "limit(limit(1,-2,2),-85,85)",
            // g6_crawl_fin B2: a one-point table() is the constant y1 (probe series p1-p3)
            "limit(sqrt(abs(table(sin(2*pi*time/820u),-4,-1.1)<=pi)+400m),-55,55)",
            "limit(table(time,-4,-1.1)+2,-55,55)",
            "limit(table(V(s),-4,-1.1),-55,55)",
            "limit(table(I(R1),-4,-1.1)+2,-55,55)",
            "limit(cos(table(time,-4,-1.1)),-55,55)",
            "limit(limit(table(time,-4,-1.1),-2,2)+2,-55,55)",
            "limit(-1,table(time,-4,-1.1)+1.5,85)",
            "limit(1,-85,table(time,-4,-1.1)+1.5)",
            "limit(table(time,0,1)+table(V(s),0,2),-55,55)",
            "sqrt(table(V(s),-4,1.1))",
            "exp(table(V(s),0,1))",
            "(table(V(s),0,1)+1)*(V(s)+1)",
            "min(table(V(s),0,2),5)",
            "delay(table(V(s),0,1),1u)",
            "sin(table(V(s),0,1))+0",
        ];
        let mut bad = vec![];
        for (cases, want) in [(&insp_cases[..], true), (&newton_cases[..], false)] {
            for e in cases {
                if insp(&format!("B9 q 0 V={e}\nR9 q 0 1k"), TRAN) != want {
                    bad.push(format!("{e}: LTspice inspection = {want}"));
                }
            }
        }
        // E value= and G value= (current output) follow the same rule
        if !insp("E9 q 0 value={exp(V(s))}\nR9 q 0 1k", TRAN) {
            bad.push("E value=exp".into());
        }
        if !insp("E9 q 0 value={limit(time+1,-2,2)}\nR9 q 0 1k", TRAN) {
            bad.push("E value=limit(time+1,..)".into());
        }
        if insp("B9 0 q I=1m*(V(s)+1)\nR9 q 0 1k", TRAN) {
            bad.push("B I=1m*(V+1)".into());
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn elements_and_sources_match_ltspice() {
        let cases: [(&str, &str, bool); 16] = [
            ("C9 q 0 1n\nR9 q s 1k", TRAN, true),
            ("C9 q 0 1n ic=0\nR9 q s 1k", TRAN, true),
            ("C9 q 0 1n ic=0.5\nR9 q s 1k", TRAN, false),
            ("C9 q 0 1n ic=0.5\nR9 q s 1k", ".op", false),
            ("C9 q 0 1n\nR9 q s 1k\n.ic V(q)=0", TRAN, true),
            ("C9 q 0 1n\nR9 q s 1k\n.ic V(q)=0.5", TRAN, false),
            ("V9 q 0 PWL(0 0 1u 1)\nR9 q 0 1k", TRAN, true),
            ("V9 q 0 PWL(1u 0 2u 1)\nR9 q 0 1k", TRAN, true),
            ("V9 q 0 PWL(1u 1 2u 0)\nR9 q 0 1k", TRAN, false),
            ("V9 q 0 1\nR9 q 0 1k", TRAN, false),
            ("V9 q 0 1\nR9 q 0 1k", ".tran 0 20u 0 0.1u startup", true),
            ("V9 q 0 1\nR9 q 0 1k", ".op", false),
            ("I9 0 q 0 AC 1\nR9 q 0 1k", TRAN, true),
            ("A1 a 0 0 0 0 0 q 0 BUF\nR9 q 0 1k", TRAN, false),
            (
                "L1 a1 0 1m\nL2 b1 0 1m\nK1 L1 L2 0.9\nR8 a1 s 1k\nR9 b1 0 1k",
                TRAN,
                true,
            ),
            ("D9 q 0 DX\nR9 q s 1k\n.model DX D(Is=1e-3)", ".op", true),
        ];
        let bad: Vec<String> = cases
            .iter()
            .filter(|(b, a, want)| insp(b, a) != *want)
            .map(|(b, a, want)| format!("{b:?} {a}: LTspice inspection = {want}"))
            .collect();
        assert!(bad.is_empty(), "{}", bad.join("\n"));
        // the pulse source V1 alone (0 at t = 0, also as the `.op` DC value)
        assert!(insp("", ".op"));
    }
}
