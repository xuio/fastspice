//! Coupling / decoupling networks for conducted RF (IEC 61000-4-6): 150 ohm common mode at the
//! EUT port = 100 ohm spread over the wires + the generator's 50 ohm (inside). Capacitors and
//! chokes are our own values: with them the impedance stays within 2 % from 150 kHz to 230 MHz (ideal parts).

use super::{Net, choke, push, taps, wires};
use crate::pulses::num;
use fs_emi::standards::iec61000_4_6 as std6;

/// Coupling capacitor of all wires together: like the 100 ohm it is split over n wires.
pub(crate) const CDN_C: f64 = 47e-9;

/// How the RF gets onto the wires.
#[derive(Clone, Copy)]
enum Path {
    /// n x 100 ohm + a capacitor to every wire (supply lines, unscreened unbalanced lines)
    PerWire,
    /// the first wire is the screen
    Screen,
    /// balanced pairs, by an ideal centre tap each: the signal between the wires is not loaded
    Balanced,
}

pub(super) fn nets(out: &mut Vec<Net>) {
    for (name, n, path, what) in [
        ("cdn_m1", 1, Path::PerWire, "one supply wire"),
        ("cdn_m2", 2, Path::PerWire, "two supply wires"),
        ("cdn_m3", 3, Path::PerWire, "three supply wires"),
        (
            "cdn_af2",
            2,
            Path::PerWire,
            "two unscreened, unbalanced signal wires (loads the signal: 400 ohm + 11.75 nF between them)",
        ),
        (
            "cdn_s1",
            2,
            Path::Screen,
            "a screened cable, wire 1 = screen, one inner wire",
        ),
        (
            "cdn_s2",
            3,
            Path::Screen,
            "a screened cable, wire 1 = screen, two inner wires",
        ),
        (
            "cdn_s4",
            5,
            Path::Screen,
            "a screened cable, wire 1 = screen, four inner wires",
        ),
        ("cdn_t2", 2, Path::Balanced, "one balanced pair"),
        ("cdn_t4", 4, Path::Balanced, "two balanced pairs"),
        ("cdn_t8", 8, Path::Balanced, "four balanced pairs"),
    ] {
        out.push(cdn(name, n, path, what));
    }
}

fn cdn(name: &str, n: usize, path: Path, what: &str) -> Net {
    let r = std6::CDN_R;
    let mut b = String::new();
    push(
        &mut b,
        "* src = the generator's open-circuit voltage: a voltage source from src to ref, its 50 ohm are",
    );
    push(&mut b, "* inside. Network not in use: tie src to ref.");
    choke(&mut b, n, "560u", "ref");
    push(&mut b, &format!("Rsrc src s {}", num(std6::SRC_R)));
    match path {
        Path::PerWire => {
            for k in 1..=n {
                push(&mut b, &format!("R{k} s r{k} {}", num(r * n as f64)));
                push(
                    &mut b,
                    &format!("C{k} r{k} eut{k} {}", num(CDN_C / n as f64)),
                );
            }
        }
        Path::Screen => {
            push(&mut b, &format!("R1 s r1 {}", num(r)));
            push(&mut b, &format!("C1 r1 eut1 {}", num(CDN_C)));
        }
        Path::Balanced => {
            let pairs = n / 2;
            taps(&mut b, pairs, "ref");
            for p in 1..=pairs {
                push(&mut b, &format!("R{p} s r{p} {}", num(r * pairs as f64)));
                push(
                    &mut b,
                    &format!("C{p} r{p} t{p} {}", num(CDN_C / pairs as f64)),
                );
            }
        }
    }
    let mut pins = wires(n);
    pins.extend(["ref", "src"].map(String::from));
    Net::new(
        name,
        pins,
        "",
        std6::STANDARD,
        &format!("coupling / decoupling network 150 ohm for {what}"),
        &[],
        b,
    )
}
