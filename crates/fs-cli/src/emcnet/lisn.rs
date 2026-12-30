//! Networks for conducted emission: V-networks (LISN) 50 uH and 5 uH, the delta network and the
//! asymmetric artificial network (AAN). Part values that are not the standard's are our own
//! choice, made so that the impedance at the EUT port meets the standard's curve with the supply
//! connected (tests: `e2e_networks`).

use super::{Net, choke, push, taps, wires};
use crate::pulses::num;
use fs_emi::standards::cispr16_1_2 as std16;
use fs_libm::{exp, log};

const V_STD: &str = std16::STANDARD;

pub(super) fn nets(out: &mut Vec<Net>) {
    for n in 1..=4 {
        out.push(v_network(n, V::Uh50));
    }
    for n in 1..=2 {
        out.push(v_network(n, V::Uh5));
        out.push(v_network(n, V::Uh5R1));
    }
    out.push(delta());
    for n in [2, 4, 8] {
        for (cat, lcl) in std16::AAN_LCL_DB {
            out.push(aan(n, cat, lcl));
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum V {
    Uh50,
    Uh5,
    Uh5R1,
}

/// One V-network per wire. The receiver's 50 ohm are inside: `V(rx)` is the reading, without a
/// correction factor (the coupling capacitor is large enough: below 0.03 dB from 9 kHz on).
fn v_network(n: usize, v: V) -> Net {
    let (stem, summary, unconfirmed): (_, _, &'static [&'static str]) = match v {
        V::Uh50 => (
            "lisn_50u",
            "mains V-network 50 ohm // 50 uH + 5 ohm, 9 kHz to 30 MHz",
            &[],
        ),
        V::Uh5 => (
            "lisn_5u",
            "V-network 50 ohm // 5 uH for low-voltage supply lines",
            &[],
        ),
        V::Uh5R1 => ("lisn_5u_1r", "V-network 50 ohm // 5 uH + 1 ohm", &[]),
    };
    let mut pins = wires(n);
    pins.push("ref".into());
    for k in 1..=n {
        pins.push(if n == 1 {
            "rx".into()
        } else {
            format!("rx{k}")
        });
    }
    let mut b = String::new();
    push(
        &mut b,
        "* the 50 ohm of the receiver are inside: read V(rx), connect no further load",
    );
    let l = if v == V::Uh50 {
        std16::V50U_L
    } else {
        std16::V5U_L
    };
    for k in 1..=n {
        let rx = &pins[2 * n + k];
        match v {
            V::Uh50 | V::Uh5R1 => {
                // the foot (R + large C) and the feed inductor behind it: own values
                let (r, lf, cg) = if v == V::Uh50 {
                    (std16::V50U_R, "1m", "47u")
                } else {
                    (std16::V5U_R1, "100u", "47u")
                };
                push(&mut b, &format!("L{k} eut{k} g{k} {}", num(l)));
                push(&mut b, &format!("Lf{k} g{k} ae{k} {lf}"));
                push(&mut b, &format!("Rg{k} g{k} c{k} {}", num(r)));
                push(&mut b, &format!("Cg{k} c{k} ref {cg}"));
            }
            V::Uh5 => {
                push(&mut b, &format!("L{k} eut{k} ae{k} {}", num(l)));
                push(
                    &mut b,
                    &format!("Cs{k} ae{k} ref {}", num(std16::V5U_CSUPPLY)),
                );
            }
        }
        push(&mut b, &format!("Cm{k} eut{k} {rx} 4.7u"));
        push(&mut b, &format!("Rm{k} {rx} ref {}", num(std16::RX_R)));
    }
    Net::new(
        &format!("{stem}_{n}"),
        pins,
        "",
        V_STD,
        summary,
        unconfirmed,
        b,
    )
}

/// Delta network for a two-wire DC port: 2 x Zcm from each line to the plane and the resistor
/// between the lines that makes Zdm with them.
fn delta() -> Net {
    let (zcm, zdm) = (std16::DELTA_ZCM, std16::DELTA_ZDM);
    let mut b = String::new();
    push(
        &mut b,
        "* V(cm) = mean voltage of the two lines against ref, V(dm) = voltage between them",
    );
    push(
        &mut b,
        "* feed choke, own values: 1 mH differential, 3 mH common mode",
    );
    push(&mut b, "L1 ae1 eut1 3.25m");
    push(&mut b, "L2 ae2 eut2 3.25m");
    push(&mut b, "K1 L1 L2 0.846154");
    for k in 1..=2 {
        push(&mut b, &format!("Cb{k} eut{k} x{k} 4.7u"));
        push(&mut b, &format!("Ra{k} x{k} ref {}", num(2.0 * zcm)));
    }
    push(
        &mut b,
        &format!("Rb x1 x2 {}", num(1.0 / (1.0 / zdm - 1.0 / (4.0 * zcm)))),
    );
    push(&mut b, "Ec1 cm y x1 ref 0.5");
    push(&mut b, "Ec2 y ref x2 ref 0.5");
    push(&mut b, "Ed dm ref x1 x2 1");
    let mut pins = wires(2);
    pins.extend(["ref", "cm", "dm"].map(String::from));
    Net::new(
        "lisn_delta",
        pins,
        "",
        V_STD,
        "delta network for DC ports: 150 ohm common mode, 150 ohm differential mode",
        &[],
        b,
    )
}

/// The admittance from one wire of a pair to the plane that gives the longitudinal conversion
/// loss `lcl_db`: test circuit = source E behind 50 ohm to each wire, 100 ohm between the wires
/// at the far end, common-mode load `zcm`. E drives zcm / (zcm + 25) onto the wire, half of the
/// current through Y is differential and flows into 50 ohm (100 // 100): V / E = that * Y * 25.
fn unbalance_y(lcl_db: f64, zcm: f64) -> f64 {
    exp(-lcl_db / 20.0 * log(10.0)) * (zcm + 25.0) / (zcm * 25.0)
}

fn aan(n: usize, cat: u8, lcl_db: f64) -> Net {
    let zcm = std16::AAN_ZCM;
    let y = unbalance_y(lcl_db, zcm);
    let w = 2.0 * std::f64::consts::PI * std16::AAN_LCL_CORNER;
    let mut b = String::new();
    push(
        &mut b,
        "* V(rx) = the common-mode voltage itself at the EUT port (across the 150 ohm), no factor to add",
    );
    choke(&mut b, n, "5m", "ref");
    taps(&mut b, n / 2, "ref");
    for p in 1..=n / 2 {
        push(&mut b, &format!("Rt{p} t{p} t 10m"));
    }
    push(&mut b, "Cb t rx 4.7u");
    push(&mut b, &format!("Rcm rx ref {}", num(zcm)));
    push(
        &mut b,
        "* unbalance of each pair: |Y| grows as sqrt(1 + (f / corner)^2), a resistor and a capacitor",
    );
    for p in 1..=n / 2 {
        let a = 2 * p - 1;
        push(&mut b, &format!("Cu{p} eut{a} u{p} 100n"));
        push(&mut b, &format!("Ru{p} u{p} ref {}", num(1.0 / y)));
        push(&mut b, &format!("Cx{p} u{p} ref {}", num(y / w)));
    }
    let mut pins = wires(n);
    pins.extend(["ref", "rx"].map(String::from));
    Net::new(
        &format!("aan_{n}_cat{cat}"),
        pins,
        "",
        V_STD,
        &format!(
            "asymmetric artificial network for {} balanced pair{}: 150 ohm common mode, unbalance {lcl_db} dB (category {cat}), 150 kHz to 30 MHz",
            n / 2,
            if n == 2 { "" } else { "s" }
        ),
        &[],
        b,
    )
}
