//! Circuits shared by the fs-core test binaries.
#![allow(dead_code)]

use fs_ir::{Circuit, Method};

use super::{B, TWave};

pub fn rc_uic() -> Circuit {
    let mut b = B::new();
    b.r("r1", "n1", "0", 1e3);
    b.cap("c1", "n1", "0", 1e-6);
    b.ic_node("n1", 1.0);
    b.tran(0.0, 5e-3, Some(5e-3), true);
    b.build()
}

pub fn rl_uic() -> Circuit {
    let mut b = B::new();
    b.r("r1", "n1", "0", 10.0);
    let l = b.ind("l1", "n1", "0", 10e-3);
    b.tran(0.0, 5e-3, Some(5e-3), true);
    let mut c = b.build();
    B::ic_branch(&mut c, l, 0.1);
    c
}

pub fn rlc_uic() -> Circuit {
    rlc_uic_tol(None)
}

pub fn rlc_uic_tol(reltol: Option<f64>) -> Circuit {
    let mut b = B::new();
    b.c.options.reltol = reltol;
    b.cap("c1", "n1", "0", 1e-6);
    b.r("r1", "n1", "n2", 10.0);
    b.ind("l1", "n2", "0", 1e-3);
    b.ic_node("n1", 1.0);
    b.tran(0.0, 1e-3, Some(1e-3), true);
    b.build()
}

pub fn rc_pulse() -> Circuit {
    let mut b = B::new();
    b.v(
        "v1",
        "in",
        "0",
        TWave::Pulse([0.0, 1.0, 1e-4, 1e-6, 1e-6, 1.0, f64::INFINITY]),
    );
    b.r("r1", "in", "out", 1e3);
    b.cap("c1", "out", "0", 1e-6);
    b.tran(0.0, 3e-3, Some(3e-3), false);
    b.build()
}

pub fn rectifier(cj: f64) -> Circuit {
    let mut b = B::new();
    b.v("v1", "in", "0", TWave::Sin(0.0, 10.0, 1e3));
    b.diode("d1", "in", "out", 1e-14, 1.0, cj);
    b.r("rl", "out", "0", 1e3);
    b.cap("cl", "out", "0", 10e-6);
    b.tran(0.0, 10e-3, None, false);
    b.build()
}

pub fn transformer() -> Circuit {
    let mut b = B::new();
    b.v("v1", "in", "0", TWave::Sin(0.0, 5.0, 10e3));
    b.r("rs", "in", "p", 1.0);
    let l1 = b.ind("l1", "p", "0", 1e-3);
    let l2 = b.ind("l2", "s", "0", 4e-3);
    b.k("k1", l1, l2, 0.95);
    b.r("rl", "s", "0", 100.0);
    b.tran(0.0, 3e-4, None, false);
    b.build()
}

pub fn isource_rc() -> Circuit {
    let mut b = B::new();
    b.i(
        "i1",
        "0",
        "n1",
        TWave::Pulse([0.0, 1e-3, 1e-5, 1e-7, 1e-7, 2e-5, 5e-5]),
    );
    b.r("r1", "n1", "0", 1e3);
    b.cap("c1", "n1", "n2", 1e-9);
    b.r("r2", "n2", "0", 2e3);
    b.cap("c2", "n2", "0", 2e-9);
    b.tran(0.0, 2e-4, None, false);
    b.build()
}

pub fn rlc_gear() -> Circuit {
    let mut c = rlc_uic();
    c.options.method = Some(Method::Gear);
    c
}

pub fn rlc_trap_ord1() -> Circuit {
    let mut c = rlc_uic();
    c.options.method = Some(Method::Trap);
    c.options.maxord = Some(1);
    c
}

/// Clamp: a pulse into a diode clamp with junction charge (nonlinear LTE states, decisions).
pub fn clamp() -> Circuit {
    let mut b = B::new();
    b.v(
        "v1",
        "in",
        "0",
        TWave::Pulse([-5.0, 5.0, 1e-6, 1e-8, 1e-8, 5e-6, 1e-5]),
    );
    b.r("r1", "in", "a", 100.0);
    b.diode("d1", "a", "0", 1e-12, 1.5, 5e-12);
    b.cap("c1", "a", "0", 10e-12);
    b.tran(0.0, 4e-5, None, false);
    b.build()
}

pub fn diode_op() -> Circuit {
    let mut b = B::new();
    b.v("v1", "in", "0", TWave::Dc(5.0));
    b.r("r1", "in", "a", 1e3);
    b.diode("d1", "a", "0", 1e-14, 1.0, 0.0);
    b.op();
    b.build()
}

/// Every transient test circuit, by name.
pub fn all_tran() -> Vec<(&'static str, Circuit)> {
    vec![
        ("rc_uic", rc_uic()),
        ("rl_uic", rl_uic()),
        ("rlc_uic", rlc_uic()),
        ("rlc_tight", rlc_uic_tol(Some(1e-5))),
        ("rlc_gear", rlc_gear()),
        ("rlc_trap_ord1", rlc_trap_ord1()),
        ("rc_pulse", rc_pulse()),
        ("rectifier", rectifier(0.0)),
        ("rectifier_cj", rectifier(20e-12)),
        ("transformer", transformer()),
        ("isource_rc", isource_rc()),
        ("clamp", clamp()),
    ]
}
