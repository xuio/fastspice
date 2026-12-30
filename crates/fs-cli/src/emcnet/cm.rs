//! What a cable of a port sees for the common mode, and nothing for the differential mode: a
//! resistor between the mean voltage of its wires and the ground plane, and a common-mode choke
//! towards the other end. `fastspice emc` builds the current probe set-up, the CDNE, the absorbing
//! clamp and the radiating cable with it. Not in the list of `fastspice networks`.

use super::{Net, choke, push, wires};
use crate::pulses::num;

/// Pins `eut1..N ae1..N ref rx`; V(rx) = the common-mode voltage behind the capacitor `c`. `end`:
/// the cards between `rx` and `ref`.
pub(crate) fn load(
    n: usize,
    c: &str,
    end: &[String],
    standard: &'static str,
    unconfirmed: &'static [&'static str],
) -> Net {
    let mut b = String::new();
    push(
        &mut b,
        "* the common mode ends at rx, the voltages between the wires pass",
    );
    choke(&mut b, n, "5m", "ref");
    push(
        &mut b,
        "* ideal tap: V(t) = the mean voltage of the wires, its current comes from them in equal parts",
    );
    let part = num(1.0 / n as f64);
    let mut last = "ref".to_string();
    for k in 1..=n {
        push(&mut b, &format!("Et{k} m{k} {last} eut{k} ref {part}"));
        last = format!("m{k}");
    }
    push(&mut b, &format!("Vt {last} t 0"));
    for k in 1..=n {
        push(&mut b, &format!("Ft{k} eut{k} ref Vt {part}"));
    }
    push(&mut b, &format!("Ct t rx {c}"));
    for e in end {
        push(&mut b, e);
    }
    let mut pins = wires(n);
    pins.extend(["ref", "rx"].map(String::from));
    Net::new(
        &format!("cm_load_{n}"),
        pins,
        "",
        standard,
        "common-mode load of a cable",
        unconfirmed,
        b,
    )
}

/// [`load`] with a resistor.
pub(crate) fn resistor(
    n: usize,
    ohm: f64,
    standard: &'static str,
    unconfirmed: &'static [&'static str],
) -> Net {
    load(
        n,
        "4.7u",
        &[format!("Rcm rx ref {}", num(ohm))],
        standard,
        unconfirmed,
    )
}
