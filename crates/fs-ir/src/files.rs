//! The cards that write a file of a name of their own: `.savebias`, `.wave`.

use serde::{Deserialize, Serialize};

use crate::SrcLoc;

/// `.savebias FILE [internal] [temp=] [time= [repeat]] [step=] [DC1=] [DC2=] [DC3=]`: the node
/// voltages of one point as a `.nodeset` card.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SaveBias {
    /// As written; relative to the deck's folder.
    pub file: String,
    pub loc: Option<SrcLoc>,
    /// The first time point of a `.tran` at or after this time; `None` or 0: the operating point.
    pub time: Option<f64>,
    /// Again at every multiple of `time`: the last one stays.
    pub repeat: bool,
    /// The `.step` point, counted from 0 (`None`: the last one).
    pub step: Option<u32>,
    /// °C.
    pub temp: Option<f64>,
    /// The values of the `.dc` levels (`None`: the first one).
    pub dc: [Option<f64>; 3],
    /// This `.step` point writes the file.
    pub now: bool,
}

/// `.wave FILE BITS RATE TRACE ...`: columns of a transient as a sound file, one channel each.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WaveOut {
    /// As written; relative to the deck's folder.
    pub file: String,
    pub loc: Option<SrcLoc>,
    /// 1 to 32.
    pub bits: u32,
    /// Samples per second.
    pub rate: u32,
    /// Names of columns in lower case.
    pub cols: Vec<String>,
    /// This `.step` point writes the file (the last one).
    pub now: bool,
}

/// What a card keeps of a run: the time of a `time=` point, and all unknowns.
#[derive(Clone, Debug, PartialEq)]
pub struct Bias {
    /// Index into `Circuit::savebias`.
    pub card: usize,
    pub time: Option<f64>,
    pub x: Vec<f64>,
}

/// The point of a sweep that `DC1=v` means: the nearest one (of two the first), `None` for a value
/// more than half a step outside (LTspice 17.2.4).
pub fn dc_index(values: &[f64], v: Option<f64>) -> Option<usize> {
    let Some(v) = v else {
        return (!values.is_empty()).then_some(0);
    };
    let mut best: Option<(usize, f64)> = None;
    for (i, x) in values.iter().enumerate() {
        let d = (x - v).abs();
        if best.is_none_or(|b| d < b.1) {
            best = Some((i, d));
        }
    }
    let (i, d) = best?;
    let gap = |j: usize| values.get(j).map_or(0.0, |x| (x - values[i]).abs());
    let gap = [gap(i + 1), if i > 0 { gap(i - 1) } else { 0.0 }];
    let half = 0.5 * if gap[0] > gap[1] { gap[0] } else { gap[1] };
    (d <= half || d <= 1e-9 * v.abs()).then_some(i)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LTspice 17.2.4: `.dc V1 0 5 1` with DC1=3.5 writes the point 3, with 3.7 the point 4, with
    /// 2.5 the point 2, with 10 and -1 no file.
    #[test]
    fn the_nearest_sweep_point() {
        let v = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0];
        for (at, want) in [
            (None, Some(0)),
            (Some(3.5), Some(3)),
            (Some(3.7), Some(4)),
            (Some(2.5), Some(2)),
            (Some(0.0), Some(0)),
            (Some(10.0), None),
            (Some(-1.0), None),
        ] {
            assert_eq!(dc_index(&v, at), want, "{at:?}");
        }
        assert_eq!(dc_index(&[5.0, 4.0, 3.0], Some(3.2)), Some(2));
        assert_eq!(dc_index(&[2.0], Some(2.0)), Some(0));
        assert_eq!(dc_index(&[2.0], Some(2.1)), None);
        assert_eq!(dc_index(&[], None), None);
    }
}
