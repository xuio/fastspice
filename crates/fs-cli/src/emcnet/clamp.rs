//! Clamps that put RF onto a whole cable (IEC 61000-4-6), as ideal couplings: calibrated in the
//! 150 ohm jig (150 ohm on both sides of the clamp), where the generator voltage U0 drives
//! U0 / 300 ohm. The side behind the clamp has to end in 150 ohm, as in the jig.

use super::{Net, cdn::CDN_C, push, wires};
use crate::pulses::num;
use fs_emi::standards::iec61000_4_6 as std6;

/// Wires a cable may have.
const WIRES: [usize; 7] = [1, 2, 3, 4, 5, 6, 9];

pub(super) fn nets(out: &mut Vec<Net>) {
    for n in WIRES {
        out.push(current(n));
    }
    for n in WIRES {
        out.push(em(n));
    }
}

/// Both sides of the jig, ohm.
const JIG: f64 = 2.0 * std6::CABLE_Z;

fn head(b: &mut String) {
    push(
        b,
        "* src = the generator's open-circuit voltage U0: a voltage source from src to ref. Calibrated: with",
    );
    push(
        b,
        "* 150 ohm to ref on both sides all wires together carry U0 / 300 ohm.",
    );
}

fn pins(n: usize) -> Vec<String> {
    let mut p = wires(n);
    p.extend(["ref", "src"].map(String::from));
    p
}

/// A transformer with the cable as its secondary: the same voltage in series with every wire,
/// behind the generator's 50 ohm divided by the square of the turns.
fn current(n: usize) -> Net {
    let mut b = String::new();
    head(&mut b);
    let zi = std6::SRC_R / (std6::ICLAMP_TURNS_OWN * std6::ICLAMP_TURNS_OWN);
    for k in 1..=n {
        push(&mut b, &format!("Rk{k} ae{k} a{k} 1m"));
        push(&mut b, &format!("Vk{k} a{k} b{k} 0"));
        push(&mut b, &format!("Ek{k} b{k} eut{k} cc ref 1"));
        push(&mut b, &format!("Fk{k} ref cc Vk{k} 1"));
    }
    push(&mut b, &format!("Rg cc g {}", num(zi)));
    push(
        &mut b,
        &format!("Eg ref g src ref {}", num((JIG + zi) / JIG)),
    );
    Net::new(
        &format!("iclamp_{n}"),
        pins(n),
        "",
        std6::STANDARD,
        &format!("current clamp on a cable of {n} wires, ideal, drives both directions"),
        &["ICLAMP_TURNS_OWN"],
        b,
    )
}

/// Voltage in series and current from the side in the ratio of 150 ohm: the two add up towards
/// the board and cancel towards the other device.
///
/// The current is that of the whole cable. It comes to the wires like in a coupling network, through
/// N x 150 ohm and a capacitor each: for all wires together that changes nothing, and a wire of
/// high resistance leaves the current to the others. With a source of its own it went up to many times
/// the generator's voltage.
fn em(n: usize) -> Net {
    let mut b = String::new();
    head(&mut b);
    push(
        &mut b,
        "* ideal directivity: nothing reaches the 150 ohm on the ae side",
    );
    let all = if n == 1 { "a1" } else { "all" };
    push(
        &mut b,
        &format!("Gall ref {all} src ref {}", num(1.0 / JIG)),
    );
    if n > 1 {
        push(&mut b, "Rall all ref 1g");
    }
    for k in 1..=n {
        push(&mut b, &format!("Rk{k} ae{k} a{k} 1m"));
        if n > 1 {
            let r = std6::CABLE_Z * n as f64;
            push(&mut b, &format!("Rs{k} all s{k} {}", num(r)));
            push(
                &mut b,
                &format!("Cs{k} s{k} a{k} {}", num(CDN_C / n as f64)),
            );
        }
        push(&mut b, &format!("Ek{k} eut{k} a{k} src ref 0.5"));
    }
    Net::new(
        &format!("emclamp_{n}"),
        pins(n),
        "",
        std6::STANDARD,
        &format!("EM clamp on a cable of {n} wires, ideal, drives only the board's side"),
        &[],
        b,
    )
}
