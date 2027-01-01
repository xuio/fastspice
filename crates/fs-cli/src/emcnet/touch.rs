//! The measuring networks for touch current: `eut1` is the part that is touched, `ae1` the earth of the
//! supply or a second part, `V(rx,ae1)` / 500 ohm the current.

use super::{Net, push};
use crate::pulses::num;
use fs_emi::standards::iec60990 as std;

pub(super) fn nets(out: &mut Vec<Net>) {
    let net = |name, summary, weighting: &[String]| {
        let mut b = String::new();
        push(
            &mut b,
            "* the 500 ohm are inside: V(rx,ae1) / 500 is the current",
        );
        // without a weighting the reading is the voltage at the 500 ohm themselves
        let top = if weighting.is_empty() { "rx" } else { "u1" };
        push(&mut b, &format!("Rs eut1 {top} {}", num(std::BODY_RS)));
        push(&mut b, &format!("Cs eut1 {top} {}", num(std::BODY_CS)));
        push(&mut b, &format!("Rb {top} ae1 {}", num(std::BODY_RB)));
        weighting.iter().for_each(|l| push(&mut b, l));
        let pins = ["eut1", "ae1", "rx"].map(String::from).to_vec();
        Net::new(name, pins, "", std::STANDARD, summary, &[], b)
    };
    let low_pass = |(r, c): (f64, f64)| {
        vec![
            format!("R1 u1 rx {}", num(r)),
            format!("C1 rx ae1 {}", num(c)),
        ]
    };
    out.push(net(
        "touch_unweighted",
        "touch current without weighting (electric burn, DC)",
        &[],
    ));
    out.push(net(
        "touch_perception",
        "touch current weighted for perception and startle",
        &low_pass(std::PERCEPTION),
    ));
    let mut l = low_pass(std::LET_GO);
    l.push(format!("R3 rx m {}", num(std::LET_GO_FOOT.0)));
    l.push(format!("C2 m ae1 {}", num(std::LET_GO_FOOT.1)));
    out.push(net("touch_letgo", "touch current weighted for let-go", &l));
}
