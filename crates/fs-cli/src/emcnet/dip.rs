//! Dips, short interruptions and variations of a supply, AC and DC: one circuit in series with the
//! supply wire, whose parameters choose everything.

use super::{Net, push};
use crate::pulses::num;
use fs_emi::standards::iec61000_4_11 as std11;

/// Length of the two edges (0 to 100 %): 10-90 % in 2 us, inside the windows for AC and DC.
pub const EDGE: f64 = 2.5e-6;
/// Resistance of the open switch at the end of its edge (ohm), our own choice.
const OPEN: f64 = 1e6;

pub(super) fn nets(out: &mut Vec<Net>) {
    let mut b = String::new();
    for l in [
        "* In series with the supply wire (ae1 to eut1); ret = neutral or minus, which passes outside.",
        "* level = part of the voltage that is LOST in %: 0 = nothing happens, 30 = dip to 70 %, 100 =",
        "*   interruption, -20 = rise to 120 %.",
        "* t0 = earliest start (s), fall / hold / rise = the edge, the time at the level, the edge back (s);",
        "*   seconds for fall or rise make a variation (ramp).",
        "* freq = mains (Hz), 0 = DC. AC: starts at the first moment from t0 on where the mains sine is at",
        "*   the angle `phase` (degrees); ph0 = its angle at time 0 (the 6th number of SINE).",
        "* open = 0: the source keeps its low impedance, a capacitor on the board discharges into it.",
        "*   open = 1: the wire opens (1 megohm), for interruptions (level = 100). Edge as given into 100 ohm.",
        "* One event; the inrush current at its end is limited by the supply and the board only.",
        ".param k={min(level,100)/100} f1={max(freq,1u)}",
        // 1e-6 degree: an angle that is met at t0 itself but for rounding counts
        ".param x={phase-ph0-360*freq*t0+1u}",
        ".param ts={t0+if(freq>0,(x-360*floor(x/360)-1u)/(360*f1),0)}",
        "Vg g 0 PWL(0 0 {max(ts,1n)} 0 +{max(fall,1n)} {k} +{max(hold,1n)} {k} +{max(rise,1n)} 0)",
        "Rg g 0 1meg",
        "Vs ae1 a 0",
        "Rr ae1 ret 1g",
    ] {
        push(&mut b, l);
    }
    // open: the resistance r = R g / (1 - g) takes the voltage of a load R down in a straight line
    let load = std11::LOAD;
    push(
        &mut b,
        &format!(
            "Bs a eut1 V=if(open>0.5,I(Vs)*{}*max(V(g),0)/(1-V(g)+{}),V(ae1,ret)*V(g))",
            num(load),
            num(load / OPEN)
        ),
    );
    out.push(Net::new(
        "dip",
        ["eut1", "ae1", "ret"].map(String::from).to_vec(),
        &format!(
            "level=0 t0=0 hold=10m fall={e} rise={e} freq=0 phase=0 ph0=0 open=0",
            e = num(EDGE)
        ),
        std11::STANDARD,
        "dips, interruptions (low impedance or open), variations of a supply wire, AC or DC (also IEC 61000-4-29)",
        &[],
        b,
    ));
}
