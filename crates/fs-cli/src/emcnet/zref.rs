//! The reference impedance of the supply for voltage changes and flicker (`fs_analysis::flicker`).

use super::{Net, push, wires};
use crate::pulses::num;
use fs_emi::standards::iec61000_3_3 as std33;
use std::f64::consts::PI;

pub(super) fn nets(out: &mut Vec<Net>) {
    out.push(zref(2));
    out.push(zref(4));
}

/// The last wire is the neutral.
fn zref(n: usize) -> Net {
    let mut b = String::new();
    push(
        &mut b,
        "* R + L per wire (reactances at 50 Hz); the last wire is the neutral. Supply: ideal source at ae",
    );
    for k in 1..=n {
        let (r, x) = if k == n {
            std33::ZREF_NEUTRAL
        } else {
            std33::ZREF_PHASE
        };
        push(&mut b, &format!("R{k} ae{k} m{k} {}", num(r)));
        push(
            &mut b,
            &format!("L{k} m{k} eut{k} {} Rser=0", num(x / (2.0 * PI * 50.0))),
        );
    }
    let what = if n == 2 {
        "phase, neutral"
    } else {
        "3 phases, neutral"
    };
    Net::new(
        &format!("zref_{n}"),
        wires(n),
        "",
        std33::STANDARD,
        &format!("flicker reference impedance of the 230 V / 50 Hz mains, {n} wires ({what})"),
        &[],
        b,
    )
}
