//! Coupling networks for pulses: they carry the output `p` of a generator (`gen_*`) onto the
//! wires of a port and keep it away from the supply / the other device.

use super::{Net, choke, push, wires};
use crate::pulses::num;
use fs_emi::standards::{
    iec61000_4_4 as std4, iec61000_4_5 as std5, iec61000_4_12 as std12, iec61000_4_18 as std18,
};
use fs_libm::{log, sqrt};

pub(super) fn nets(out: &mut Vec<Net>) {
    for n in 1..=5 {
        out.push(burst_cdn(n));
    }
    for n in [1, 2, 4] {
        out.push(burst_clamp(n));
    }
    for n in 2..=5 {
        out.push(surge_ll(n));
    }
    for n in 1..=5 {
        out.push(surge_ground(n, Onto::Power));
    }
    for n in [1, 2, 4] {
        out.push(surge_ground(n, Onto::Signal));
        out.push(surge_ground(n, Onto::Arrestor));
    }
    out.push(surge_telecom());
    out.push(ring_ll(2));
    for n in 1..=4 {
        out.push(ring_ground(n));
    }
    out.push(damped_ll(2));
    for n in 1..=4 {
        out.push(damped_all(n, false));
        out.push(damped_all(n, true));
    }
}

/// Like the catalogue's `burst_cdn_N`, for any number of lines; so are the others here.
pub(crate) fn burst_cdn(n: usize) -> Net {
    let mut b = String::new();
    push(
        &mut b,
        "* src: gen_burst_* from src to ref; the pulse goes onto all wires together",
    );
    push(
        &mut b,
        "* decoupling inductor: own value (the standard: more than 100 uH)",
    );
    for k in 1..=n {
        push(&mut b, &format!("C{k} src eut{k} {}", num(std4::CDN_C)));
        push(
            &mut b,
            &format!("L{k} ae{k} eut{k} {}", num(1.5 * std4::CDN_L_MIN)),
        );
    }
    let mut pins = wires(n);
    pins.extend(["ref", "src"].map(String::from));
    // no other part of this network reaches ref
    push(&mut b, "Rref src ref 1g");
    Net::new(
        &format!("burst_cdn_{n}"),
        pins,
        "",
        std4::STANDARD,
        &format!(
            "burst onto {n} supply wire{}: 33 nF per wire, decoupling 150 uH",
            if n == 1 { "" } else { "s" }
        ),
        &[],
        b,
    )
}

/// Vacuum permittivity times permeability (s^2/m^2) and the wave impedance of free space.
const MU0_EPS0: f64 = 1.112_650_056e-17;
const ETA0: f64 = 376.730_313;
/// Sections of the clamp's line model: 0.1 m = 0.33 ns each, against 5 ns of rise time.
const CLAMP_SECTIONS: usize = 10;

/// Capacitance per metre of a plate of width `w` at height `h` over a plane, in air: the usual
/// microstrip approximation for w/h >= 1 (Pozar, Microwave Engineering, section 3.8).
fn plate_c(w: f64, h: f64) -> f64 {
    let u = w / h;
    let z = ETA0 / (u + 1.393 + 0.667 * log(u + 1.444));
    sqrt(MU0_EPS0) / z
}

/// The clamp as two coupled lines over the plane (plate, cable). The cable's wires share it: with
/// n wires the model is n equal slices side by side, wire k in slice k.
pub(crate) fn burst_clamp(n: usize) -> Net {
    let len = std4::CLAMP_LENGTH;
    let cg = plate_c(std4::CLAMP_WIDTH, std4::CLAMP_HEIGHT) * len;
    let s = CLAMP_SECTIONS as f64;
    let mut b = String::new();
    push(
        &mut b,
        "* src: gen_burst_* from src to ref, at the EUT end of the plate. cc = capacitance clamp to cable",
    );
    push(
        &mut b,
        "* (all wires together, whole length; depends on the cable: 50p to 200p for thin ones).",
    );
    push(
        &mut b,
        "* rend = load at the far end of the plate (calibration only). Air between the conductors.",
    );
    push(&mut b, &format!(".param cg={} cw=1p", num(cg)));
    push(&mut b, &format!(".param sc={}", num(MU0_EPS0 * len * len)));
    push(&mut b, ".param dd={(cg+cc)*(cc+cw)-cc*cc}");
    push(
        &mut b,
        &format!(
            ".param lp={{{}*sc*(cc+cw)/dd}} lw={{{}*sc*(cg+cc)/dd}}",
            num(n as f64 / s),
            num(n as f64 / s)
        ),
    );
    push(&mut b, ".param kk={cc/sqrt((cg+cc)*(cc+cw))}");
    for k in 1..=n {
        let p = |i: usize| {
            if i == 0 {
                "src".to_string()
            } else {
                format!("p{k}_{i}")
            }
        };
        let w = |i: usize| match i {
            0 => format!("eut{k}"),
            i if i == CLAMP_SECTIONS => format!("ae{k}"),
            i => format!("w{k}_{i}"),
        };
        for i in 0..=CLAMP_SECTIONS {
            // half a section's capacitance at the two ends
            let share = if i == 0 || i == CLAMP_SECTIONS {
                0.5
            } else {
                1.0
            } / s
                / n as f64;
            let share = num(share);
            push(&mut b, &format!("Cg{k}_{i} {} ref {{{share}*cg}}", p(i)));
            push(
                &mut b,
                &format!("Cc{k}_{i} {} {} {{{share}*cc}}", p(i), w(i)),
            );
            push(&mut b, &format!("Cw{k}_{i} {} ref {{{share}*cw}}", w(i)));
            if i < CLAMP_SECTIONS {
                push(&mut b, &format!("Lp{k}_{i} {} {} {{lp}}", p(i), p(i + 1)));
                push(&mut b, &format!("Lw{k}_{i} {} {} {{lw}}", w(i), w(i + 1)));
                push(&mut b, &format!("K{k}_{i} Lp{k}_{i} Lw{k}_{i} {{kk}}"));
            }
        }
        push(
            &mut b,
            &format!("Rend{k} {} ref {{{n}*rend}}", p(CLAMP_SECTIONS)),
        );
    }
    let mut pins = wires(n);
    pins.extend(["ref", "src"].map(String::from));
    Net::new(
        &format!("burst_clamp_{n}"),
        pins,
        &format!("cc={} rend=1g", num(std4::CLAMP_C_OWN)),
        std4::STANDARD,
        &format!(
            "burst through the capacitive clamp onto a cable of {n} wire{} (coupled lines, 1 m); no decoupling: the other device sees the pulse too",
            if n == 1 { "" } else { "s" }
        ),
        &["CLAMP_C_OWN"],
        b,
    )
}

/// Between the wires 1 and 2; more wires are only decoupled.
pub(crate) fn surge_ll(n: usize) -> Net {
    let mut b = String::new();
    push(
        &mut b,
        "* gen_surge between src and ret (floating), onto wire 1 against wire 2",
    );
    push(&mut b, &format!("Cc src eut1 {}", num(std5::LL_C)));
    push(&mut b, "Vr ret eut2 0");
    for k in 1..=n {
        push(
            &mut b,
            &format!("L{k} ae{k} eut{k} {}", num(std5::POWER_LDEC)),
        );
    }
    let mut pins = wires(n);
    pins.extend(["src", "ret"].map(String::from));
    let (name, of) = match n {
        2 => ("surge_cdn_ll".to_string(), String::new()),
        n => (format!("surge_cdn_ll_{n}"), format!(" of {n} wires")),
    };
    Net::new(
        &name,
        pins,
        "",
        std5::STANDARD,
        &format!("surge line to line on a supply port{of}: 18 uF, decoupling 1.5 mH per wire"),
        &[],
        b,
    )
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Onto {
    Power,
    Signal,
    Arrestor,
}

/// Line to ground: wire 1 gets the surge, the others are only decoupled.
pub(crate) fn surge_ground(n: usize, onto: Onto) -> Net {
    let kind = match onto {
        Onto::Power => "lg",
        Onto::Signal => "signal",
        Onto::Arrestor => "arrestor",
    };
    let mut b = String::new();
    push(
        &mut b,
        "* gen_surge from src to ref, onto wire 1; the other wires are only decoupled",
    );
    push(&mut b, "Rref src ref 1g");
    let (r, l) = match onto {
        Onto::Power => (std5::LG_R, std5::POWER_LDEC),
        _ => (std5::SIGNAL_R, std5::SIGNAL_LDEC_OWN),
    };
    push(&mut b, &format!("Rc src c {}", num(r)));
    match onto {
        Onto::Power => push(&mut b, &format!("Cc c eut1 {}", num(std5::LG_C))),
        Onto::Signal => push(&mut b, &format!("Cc c eut1 {}", num(std5::SIGNAL_C))),
        Onto::Arrestor => arrestor(&mut b, 1, "c", "eut1"),
    }
    for k in 1..=n {
        push(&mut b, &format!("L{k} ae{k} eut{k} {}", num(l)));
    }
    let mut pins = wires(n);
    pins.extend(["ref", "src"].map(String::from));
    let (what, unconfirmed): (_, &'static [&'static str]) = match onto {
        Onto::Power => ("supply port: 10 ohm + 9 uF, decoupling 1.5 mH", &[]),
        Onto::Signal => (
            "signal port: 40 ohm + 0.5 uF, decoupling 20 mH",
            &["SIGNAL_LDEC_OWN"],
        ),
        Onto::Arrestor => (
            "signal port: 40 ohm + gas arrestor (90 V), decoupling 20 mH",
            &["SIGNAL_LDEC_OWN"],
        ),
    };
    Net::new(
        &format!("surge_cdn_{kind}_{n}"),
        pins,
        "",
        std5::STANDARD,
        &format!("surge wire 1 to ground, {n} wire(s), {what}"),
        unconfirmed,
        b,
    )
}

fn surge_telecom() -> Net {
    let mut b = String::new();
    push(
        &mut b,
        "* gen_telecom_line from src to ref; 25 ohm + arrestor per wire (A.3.1)",
    );
    push(&mut b, "Rref src ref 1g");
    for k in 1..=2 {
        push(&mut b, &format!("R{k} src c{k} {}", num(std5::TELECOM_R)));
        arrestor(&mut b, k, &format!("c{k}"), &format!("eut{k}"));
        push(
            &mut b,
            &format!("L{k} ae{k} eut{k} {}", num(std5::TELECOM_L)),
        );
    }
    let mut pins = wires(2);
    pins.extend(["ref", "src"].map(String::from));
    Net::new(
        "surge_cdn_telecom",
        pins,
        "",
        std5::STANDARD,
        "surge 10/700 us onto a balanced pair: 25 ohm + gas arrestor (90 V) per wire, decoupling 20 mH",
        &[],
        b,
    )
}

/// The pulse between wire 1 (through `c`) and wire 2, an inductor `l` in each of the `n` wires.
fn pair(b: &mut String, n: usize, c: f64, l: f64) -> Vec<String> {
    push(
        b,
        "* generator between src and ret (floating), onto wire 1 against wire 2",
    );
    push(b, &format!("Cc src eut1 {}", num(c)));
    push(b, "Vr ret eut2 0");
    for k in 1..=n {
        push(b, &format!("L{k} ae{k} eut{k} {}", num(l)));
    }
    let mut pins = wires(n);
    pins.extend(["src", "ret"].map(String::from));
    pins
}

fn numbered(stem: &str, n: usize) -> String {
    match n {
        2 => stem.into(),
        n => format!("{stem}_{n}"),
    }
}

/// Ring wave between the wires 1 and 2.
pub(crate) fn ring_ll(n: usize) -> Net {
    let mut b = String::new();
    let pins = pair(&mut b, n, std12::COUPLING, std12::LDEC);
    Net::new(
        &numbered("ring_cdn_ll", n),
        pins,
        "",
        std12::STANDARD,
        "ring wave line to line on a supply port: 3 uF, decoupling 1.5 mH per wire",
        &[],
        b,
    )
}

/// Ring wave, wire 1 to ground.
pub(crate) fn ring_ground(n: usize) -> Net {
    let mut b = String::new();
    push(
        &mut b,
        "* gen_ring_* from src to ref, onto wire 1; the other wires are only decoupled",
    );
    push(&mut b, "Rref src ref 1g");
    push(&mut b, &format!("Cc src eut1 {}", num(std12::COUPLING)));
    for k in 1..=n {
        push(&mut b, &format!("L{k} ae{k} eut{k} {}", num(std12::LDEC)));
    }
    let mut pins = wires(n);
    pins.extend(["ref", "src"].map(String::from));
    Net::new(
        &format!("ring_cdn_lg_{n}"),
        pins,
        "",
        std12::STANDARD,
        &format!("ring wave wire 1 to ground, {n} supply wire(s): 3 uF, decoupling 1.5 mH"),
        &[],
        b,
    )
}

/// Slow damped wave between the wires 1 and 2.
pub(crate) fn damped_ll(n: usize) -> Net {
    let mut b = String::new();
    let pins = pair(&mut b, n, std18::COUPLING.0, std18::LDEC);
    Net::new(
        &numbered("dosc_cdn_ll", n),
        pins,
        "",
        std18::STANDARD,
        "slow damped wave line to line on a supply port: 0.5 uF, decoupling 1.5 mH per wire",
        &[],
        b,
    )
}

/// Damped wave onto all wires together. The decoupling is one choke for all of them: inductors
/// of their own would be `n` in parallel for the wave.
pub(crate) fn damped_all(n: usize, fast: bool) -> Net {
    let (slow_c, fast_c) = std18::COUPLING;
    let (c, kind, text) = match fast {
        false => (slow_c, "slow", "0.5 uF per wire, choke 1.5 mH"),
        true => (fast_c, "fast", "33 nF per wire, choke 1.5 mH"),
    };
    let mut b = String::new();
    push(
        &mut b,
        "* src: gen_dosc_* from src to ref; the wave goes onto all wires together",
    );
    push(&mut b, "Rref src ref 1g");
    for k in 1..=n {
        push(&mut b, &format!("C{k} src eut{k} {}", num(c)));
    }
    choke(&mut b, n, &num(std18::LDEC), "ref");
    let mut pins = wires(n);
    pins.extend(["ref", "src"].map(String::from));
    Net::new(
        &format!("dosc_cdn_{kind}_{n}"),
        pins,
        "",
        std18::STANDARD,
        &format!("{kind} damped wave onto {n} supply wire(s) together: {text}"),
        &[],
        b,
    )
}

/// A gas arrestor between `a` and `b`, own simple model: fires about 10 ns after |v| passes 90 V,
/// then 50 mohm, and goes out 2.3 ms after the current has fallen below 0.1 A. q holds the largest
/// recent |v| + 100 ohm |i| (at most 100): fast up (10 ns), slowly down (1 ms); on above 90, off
/// below 10. Without that memory an open line would switch it on and off without end.
fn arrestor(s: &mut String, k: usize, a: &str, b: &str) {
    push(s, &format!("Va{k} {a} g{k} 0"));
    push(s, &format!("Sa{k} g{k} {b} q{k} 0 ARR"));
    push(
        s,
        &format!("Ba{k} 0 q{k} I=0.1*max(min(abs(V({a},{b}))+100*abs(I(Va{k})),100)-V(q{k}),0)"),
    );
    push(s, &format!("Cq{k} q{k} 0 1n"));
    push(s, &format!("Rq{k} q{k} 0 1meg"));
    if k == 1 {
        push(s, ".model ARR SW(Ron=50m Roff=1g Vt=50 Vh=40)");
    }
}
