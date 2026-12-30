//! The frequencies a small-signal sweep asks the parts at: the list of the card, and the lowest one
//! above 0 Hz, which for `.ac ... hb` / `.noise ... hb` is that of a sideband.

use fs_ir::{Analysis, Circuit, Sweep};

use crate::api::Decline;

/// Products nearer to 0 Hz than this part of the highest tone stand at 0 Hz (fs-core `hb/set.rs`).
const ZERO: f64 = 1e-9;
/// Most index vectors of a frequency set (`.hb` has more time samples than that, and at most so many).
const MAX_PRODUCTS: f64 = (1u32 << 20) as f64;

fn bad(key: &str, msg: impl Into<String>) -> Decline {
    Decline::new(key, None, msg)
}

/// Swept values with the LTspice `.ac` end rule (docs of fs-core `ac.rs`), `start <= stop`.
fn sweep_to(start: f64, stop: f64, next: impl Fn(f64) -> f64) -> Result<Vec<f64>, Decline> {
    use fs_spec::sweep::{EndBand, SweepErr};
    fs_spec::sweep::sweep_to(start, stop, EndBand::AcForward, next).map_err(|e| match e {
        SweepErr::Stall => bad("lt:sweep:step", "sweep does not advance"),
        SweepErr::TooMany => bad("lt:sweep:too-many", "sweep has too many points"),
    })
}

/// The `.ac` frequency list (docs of fs-core `ac.rs`).
pub fn freq_list(
    sweep: Sweep,
    points: f64,
    f0: f64,
    f1: f64,
    list: &[f64],
) -> Result<Vec<f64>, Decline> {
    let finite = points.is_finite() && f0.is_finite() && f1.is_finite();
    match sweep {
        Sweep::List => {
            let mut v = list.to_vec();
            if v.is_empty() || v.iter().any(|f| !f.is_finite() || *f < 0.0) {
                return Err(bad(
                    "lt:ac:list",
                    ".ac list needs finite, non-negative frequencies",
                ));
            }
            v.sort_by(f64::total_cmp);
            v.dedup();
            Ok(v)
        }
        Sweep::Dec | Sweep::Oct => {
            if !finite || points < 1.0 || f0 <= 0.0 || f1 <= 0.0 {
                return Err(bad(
                    "lt:ac:range",
                    ".ac dec/oct needs points >= 1 and positive frequencies",
                ));
            }
            let base: f64 = if sweep == Sweep::Dec { 10.0 } else { 2.0 };
            let r = fs_libm::exp(fs_libm::log(base) / points);
            let (a, b) = if f0 <= f1 { (f0, f1) } else { (f1, f0) };
            sweep_to(a, b, |x| x * r)
        }
        Sweep::Lin => {
            if !finite || points < 1.0 || f0 < 0.0 || f1 < 0.0 {
                return Err(bad(
                    "lt:ac:range",
                    ".ac lin needs points >= 1 and non-negative frequencies",
                ));
            }
            let (a, b) = if f0 <= f1 { (f0, f1) } else { (f1, f0) };
            let n = points.floor();
            if n <= 1.0 || a == b {
                return Ok(vec![a]);
            }
            let d = (b - a) / (n - 1.0);
            sweep_to(a, b, |x| x + d)
        }
    }
}

/// The signed frequencies of the products of a `.hb` card, 0 Hz among them, and the width in which
/// two are one; `None`: more than `.hb` takes.
fn products(a: &Analysis) -> Option<(Vec<f64>, f64)> {
    let Analysis::Hb {
        tones, maxorder, ..
    } = a
    else {
        return None;
    };
    let order = a.hb_orders()?;
    let max = maxorder.or(order.iter().copied().max())?;
    let all: f64 = (order.iter()).map(|&o| 2.0 * f64::from(o) + 1.0).product();
    if !(all <= MAX_PRODUCTS) {
        return None;
    }
    // (frequency, number of tones, sum of the indices)
    let mut v = vec![(0.0, 0u32, 0u32)];
    for (&f, &o) in tones.iter().zip(&order) {
        let o = o as i32;
        v = (v.iter())
            .flat_map(|&(g, n, sum)| {
                (-o..=o).map(move |k| {
                    let n = n + u32::from(k != 0);
                    (g + f64::from(k) * f, n, sum + k.unsigned_abs())
                })
            })
            .filter(|&(_, n, sum)| n <= 1 || sum <= max)
            .collect();
    }
    let top = tones.iter().copied().fold(0.0, fs_spec::fmax);
    Some((v.into_iter().map(|p| p.0).collect(), ZERO * top))
}

/// The lowest frequency above 0 Hz at which a frequency sweep or `.hb` asks the parts of the deck;
/// `None` without one. 0 Hz itself has messages of its own.
pub fn lowest(c: &Circuit) -> Option<f64> {
    let hb = c.analyses.iter().find(|a| a.hb_range().is_some());
    let mut low: Option<f64> = None;
    let mut see = |f: f64| low = Some(low.map_or(f, |l| fs_spec::fmin(l, f)));
    let shifts = match hb.map(products) {
        // too many to look at (the run ends with an error): near 0 Hz
        Some(None) => return Some(0.0),
        Some(Some((v, zero))) => {
            v.iter().filter(|f| **f > zero).for_each(|f| see(*f));
            Some((v, zero))
        }
        None => None,
    };
    for a in &c.analyses {
        let (Analysis::Ac {
            sweep,
            points,
            fstart,
            fstop,
            list,
            ..
        }
        | Analysis::Noise {
            sweep,
            points,
            fstart,
            fstop,
            list,
            ..
        }) = a
        else {
            continue;
        };
        let Some((shifts, zero)) = shifts.as_ref().filter(|_| a.on_hb()) else {
            let all = [*fstart, *fstop];
            let all = if list.is_empty() { &all[..] } else { list };
            all.iter().filter(|f| **f > 0.0).for_each(|f| see(*f));
            continue;
        };
        // a sweep that is refused has no point
        let points = freq_list(*sweep, *points, *fstart, *fstop, list).unwrap_or_default();
        for s in shifts {
            // the first point on the other side of -s, and its neighbours
            let i = points.partition_point(|f| f + s < 0.0);
            let near = &points[i.saturating_sub(2)..(i + 2).min(points.len())];
            (near.iter().map(|f| (f + s).abs()))
                .filter(|f| f > zero)
                .for_each(&mut see);
        }
    }
    low
}

#[cfg(test)]
mod tests {
    use super::*;

    fn low(analyses: Vec<Analysis>) -> f64 {
        let c = Circuit {
            analyses,
            ..Circuit::default()
        };
        lowest(&c).unwrap()
    }

    fn hb(tones: &[f64], order: &[u32], maxorder: Option<u32>) -> Analysis {
        Analysis::Hb {
            tones: tones.to_vec(),
            order: order.to_vec(),
            maxorder,
            oversample: Vec::new(),
            wave: None,
            osc: None,
        }
    }

    fn ac(sweep: Sweep, points: f64, (fstart, fstop): (f64, f64), hb: bool) -> Analysis {
        Analysis::Ac {
            sweep,
            points,
            fstart,
            fstop,
            list: Vec::new(),
            hb,
        }
    }

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() <= 1e-9 * b, "{a:e} {b:e}");
    }

    #[test]
    fn the_lowest_product_counts() {
        close(low(vec![hb(&[1e8], &[31], None)]), 1e8);
        close(low(vec![hb(&[1e8, 1.1e8], &[7], None)]), 1e7);
        // 3 f1 - 2 f2 = 10 needs order 5
        close(low(vec![hb(&[50.0, 70.0], &[3], None)]), 20.0);
        close(low(vec![hb(&[50.0, 70.0], &[3], Some(5))]), 10.0);
        // 2 f1 - f2 = 0 Hz is not a frequency above it
        close(low(vec![hb(&[1e8, 2e8], &[5], None)]), 1e8);
        assert!(low(vec![hb(&[1e8, 2e8, 3e8], &[4096], None)]) == 0.0);
    }

    #[test]
    fn the_lowest_sideband_counts() {
        let tone = || hb(&[1e8], &[31], None);
        let sweep = |on| vec![ac(Sweep::Lin, 11.0, (1.01e8, 1.21e8), on), tone()];
        close(low(sweep(true)), 1e6);
        close(low(sweep(false)), 1e8);
        // the point on the tone stands at 0 Hz, the next one counts
        close(
            low(vec![ac(Sweep::Lin, 5.0, (9e7, 1.1e8), true), tone()]),
            5e6,
        );
        // below the tone, over the second harmonic, against every point
        close(
            low(vec![ac(Sweep::Lin, 1.0, (1.93e8, 1.93e8), true), tone()]),
            7e6,
        );
        for (a, b) in [(1e3, 1e9), (3.1e7, 4.7e8)] {
            let f = freq_list(Sweep::Dec, 7.0, a, b, &[]).unwrap();
            let want = (f.iter())
                .flat_map(|f| (-31..=31).map(move |k| (f + f64::from(k) * 1e8).abs()))
                .filter(|f| *f > 0.1)
                .fold(1e8, fs_spec::fmin);
            close(low(vec![ac(Sweep::Dec, 7.0, (a, b), true), tone()]), want);
        }
    }
}
