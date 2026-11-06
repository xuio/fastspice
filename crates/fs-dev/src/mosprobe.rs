//! Terminal current probes of the four-terminal MOS kinds (MOS1, MOS2/3, BSIM3)
//! LTspice reports `Id`, `Ig`, `Ib`, `Is` (the currents into the terminals, in
//! this order) by default and on `.save` (devprobe `of3_def_*`, `of3_order_op`). The values
//! include the core-owned linear overlap capacitances (devprobe `m1_tran`): the kinds list
//! them through `Group::probe_caps` ([`overlap_caps`]).

use crate::api::AcProbe;

/// The probe prefixes in LTspice's order.
pub const NAMES: [&str; 4] = ["Id", "Ig", "Ib", "Is"];
/// The stamp row (d', g, s', b) of each probe, and its terminal (d, g, s, b).
pub const ROW: [usize; 4] = [0, 1, 3, 2];

/// The overlap capacitors of probe `k` (0..4, [`NAMES`] order): `declared` says which of
/// (g-s', g-d', g-b), each declared with the gate as its first node, the kind declared, in
/// that order (a capacitor of value 0 is not declared).
pub fn overlap_caps(declared: [bool; 3], k: usize, sink: &mut dyn FnMut(u32, f64)) {
    let mut ord = [None; 3];
    let mut n = 0;
    for (o, &d) in ord.iter_mut().zip(&declared) {
        if d {
            *o = Some(n);
            n += 1;
        }
    }
    let [gs, gd, gb] = ord;
    let list = match k {
        0 => [(gd, -1.0), (None, 0.0), (None, 0.0)],
        1 => [(gs, 1.0), (gd, 1.0), (gb, 1.0)],
        2 => [(gb, -1.0), (None, 0.0), (None, 0.0)],
        _ => [(gs, -1.0), (None, 0.0), (None, 0.0)],
    };
    for (o, sg) in list {
        if let Some(j) = o {
            sink(j, sg);
        }
    }
}

/// AC form of the four probes ([`NAMES`] order) for terminal nodes `ext` (d, g, s, b): the
/// core's row sum at a terminal node no other terminal of the instance uses
/// ([`AcProbe::Terminal`]; at ground KCL over the others), else the device's own row
/// ([`AcProbe::Row`], [`ac_row`]), which separates tied and grounded terminals.
pub fn ac_forms(ext: [u32; 4]) -> [AcProbe; 4] {
    std::array::from_fn(|k| {
        let t = ROW[k];
        if (0..4).any(|o| o != t && ext[o] == ext[t]) {
            AcProbe::Row
        } else {
            AcProbe::Terminal(t)
        }
    })
}

/// The small-signal row of probe `k` from the device's stamp `g`, `c` over the nodes `u`
/// (d', g, s', b): the current into the device at its node for that terminal, which behind
/// RD/RS is the current through them (KCL at the internal node; the core adds the overlap
/// capacitors there).
pub fn ac_row(
    u: [u32; 4],
    g: &[[f64; 4]; 4],
    c: &[[f64; 4]; 4],
    k: usize,
    sink: &mut dyn FnMut(u32, f64, f64),
) {
    let r = ROW[k];
    for col in 0..4 {
        sink(u[col], g[r][col], c[r][col]);
    }
}
