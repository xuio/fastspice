use super::*;
use fs_libm::exp;

const NS: f64 = 1e-9;
const ONE: Phasor = Phasor { re: 1.0, im: 0.0 };

/// Two periods of 1 us: up from 100 ns in `up`, down from 500 ns in `down` (ns), with `more`(ns after an edge).
fn curve(up: f64, down: f64, more: &dyn Fn(f64, bool) -> f64) -> Curve {
    let y = |t: f64| match t {
        t if t < 100.0 => more(t + 500.0 - down, false),
        t if t < 100.0 + up => 10.0 * (t - 100.0) / up,
        t if t < 500.0 => 10.0 + more(t - 100.0 - up, true),
        t if t < 500.0 + down => 10.0 * (1.0 - (t - 500.0) / down),
        t => more(t - 500.0 - down, false),
    };
    (0..=8000)
        .map(|k| 0.25 * f64::from(k))
        .map(|t| (t * NS, y(t % 1000.0)))
        .collect()
}

/// `a` V of 50 MHz that is down to 1/e in 40 ns.
fn rings(a: f64, t: f64) -> f64 {
    a * exp(-t / 40.0) * sin(2.0 * PI * t / 20.0)
}

fn line(drives: &[Drive], f: f64) -> Phasor {
    let of = |d: &Drive| d.1.times(part(&d.0, 1e-6, f)).scaled(0.5);
    drives.iter().fold(Phasor::default(), |s, d| s.plus(of(d)))
}

fn asked(drives: &[Drive], f: f64) -> Option<Reason> {
    reason(drives, Phasor::default(), line(drives, f), 1e-6, f)
}

fn is(drives: &[Drive], f: f64) -> Option<Is> {
    asked(drives, f).map(|r| r.is)
}

#[test]
fn a_ringing_is_cut_out() {
    let with = |a: f64, b: f64| {
        [(
            curve(4.0, 4.0, &|t, up| rings(if up { a } else { b }, t)),
            ONE,
        )]
    };
    let one = with(5.0, 0.0);
    let r = asked(&one, 51e6).unwrap();
    let (freq, decay) = r.event.ring.unwrap();
    assert!(
        (freq / 50e6 - 1.0).abs() < 0.02 && (decay / 40e-9 - 1.0).abs() < 0.1,
        "{r:?}"
    );
    assert!(r.is == Is::Ringing && r.event.rises, "{r:?}");
    assert!((r.event.at / NS - 102.0).abs() < 1.0, "{r:?}");
    let want = db(line(&with(0.0, 0.0), 51e6).size(), line(&one, 51e6).size());
    assert!((r.size - want).abs() < 0.5, "{} {want}", r.size);
    // two sources that nearly cancel; the second rings on a slow swing too large for an edge
    let slow = |t: f64| 300.0 * sin(2e6 * PI * t);
    let other = one[0].0.iter().map(|x| (x.0, x.1 + slow(x.0))).collect();
    let two = [(one[0].0.clone(), ONE), (other, ONE.scaled(-0.9))];
    let r = asked(&two, 50e6);
    assert!(matches!(&r, Some(r) if r.is == Is::Ringing), "{r:?}");
    // the same after both edges: neither of them
    assert_eq!(is(&with(5.0, 5.0), 51e6), None);
    // three half waves are no ringing
    let short = curve(4.0, 4.0, &|t, up| {
        rings(if up && t < 30.0 { 5.0 } else { 0.0 }, t)
    });
    assert_ne!(is(&[(short, ONE)], 50e6), Some(Is::Ringing));
}

#[test]
fn an_edge_and_the_switching_itself() {
    let c = [(curve(4.0, 45.0, &|_, _| 0.0), ONE)];
    assert_eq!(is(&c, 1e6), Some(Is::Switching));
    let r = asked(&c, 21e6).unwrap();
    assert!(r.is == Is::Edge && r.event.rises && r.size > 0.8, "{r:?}");
    assert!((r.event.long / NS - 3.2).abs() < 0.05, "{r:?}");
    // two edges alike, slower than a step
    assert_eq!(is(&[(curve(20.0, 20.0, &|_, _| 0.0), ONE)], 19e6), None);
    // nothing moves fast
    let sine = (0..=200)
        .map(|k| f64::from(k) * 10.0 * NS)
        .map(|t| (t, sin(2e6 * PI * t)));
    assert_eq!(is(&[(sine.collect(), ONE)], 1e6), None);
}

#[test]
fn several_sources_count_together() {
    let slow = curve(4.0, 45.0, &|_, _| 0.0);
    // a current with a slope between its edges, in the same time
    let ramp: Curve = slow
        .iter()
        .map(|x| (x.0, -x.1 * (1.0 + (x.0 % 1e-6) * 1e6)))
        .collect();
    let edges: Vec<bool> = events(&ramp, 1e-6).iter().map(|e| e.rises).collect();
    assert_eq!(edges, [false, true]);
    let two = [(slow.clone(), ONE), (ramp, ONE.scaled(0.3))];
    let r = asked(&two, 21e6).unwrap();
    assert!(r.is == Is::Edge && r.drive == 0 && r.size > 0.8, "{r:?}");
    // an edge of another source at another time is as large
    let later = slow.iter().cycle().skip(1000);
    let other = slow.iter().zip(later).map(|(a, b)| (a.0, b.1)).collect();
    assert_ne!(is(&[(slow, ONE), (other, ONE)], 21e6), Some(Is::Edge));
    // two periods unlike the ones before
    let before = line(&two, 21e6).scaled(1.3);
    assert!(reason(&two, Phasor::default(), before, 1e-6, 21e6).is_none());
}
