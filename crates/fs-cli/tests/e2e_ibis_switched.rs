//! IBIS parts whose driver is switched on and off, bus holds and pulsed clamps
//! on files written by `fs_ibis::selfmade`. The buffers of [`linear`] are resistors that
//! are switched along straight lines, so the pad voltage is a formula.

mod common;
use common::{Run, interp, tmp_tag, try_run_text};
use fs_ibis::selfmade::{
    Contents, DT, Load, OdtForm, Order, Toy, bus_hold, component, dynamic_clamp, header, linear,
};
use fs_out::plot::Plot;
use fs_spec::{fmax, fmin};
use std::path::PathBuf;

fn real<'a>(p: &'a Plot, name: &str) -> &'a [f64] {
    common::real(p, &name.to_lowercase())
}

struct File(PathBuf);

impl File {
    fn new(text: &str) -> File {
        let d = std::env::temp_dir().join(format!("fs-e2e-ibissw-{}", tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("m.ibs"), text).unwrap();
        File(d)
    }

    /// Models and submodels of a file.
    fn of(blocks: &[String]) -> File {
        let head = header("m.ibs") + &component("CHIP", &["M"]);
        File::new(&(head + &blocks.concat() + "[End]\n"))
    }

    /// Runs `body`, whose parts sit at the node `pad`. The nodes of a voltage source are written as
    /// solved, all others are blended with the points before and after them, as in LTspice.
    fn try_run(&self, body: &str, args: &[&str]) -> Result<Run, String> {
        let deck = format!(
            "* ibis\n.ibis chip file=\"{}\"\nVraw pad raw 0\n{body}\n.options plotwinsize=0\n.end\n",
            self.0.join("m.ibs").display()
        );
        let base = ["--raw-double", "--no-ltspice-lib"];
        try_run_text("ibissw", &deck, &[&base, args].concat())
    }

    fn run(&self, body: &str) -> Run {
        self.try_run(body, &[]).unwrap_or_else(|e| panic!("{e}"))
    }

    fn refused(&self, body: &str) -> String {
        match self.try_run(body, &[]) {
            Ok(r) => panic!("runs: {body}\n{}", r.log),
            Err(e) => e,
        }
    }
}

impl Drop for File {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

const VDD: f64 = 1.2;
/// Resistance and duration of an edge of the linear driver.
const R: f64 = 40.0;
const SPAN: f64 = 1e-9;
const SUPPLY: &str = "Vdd vdd 0 1.2\n";

/// Straight line from 0 at 0 to 1 at 1, constant outside.
fn ramp(x: f64) -> f64 {
    fmax(0.0, fmin(1.0, x))
}

/// The switching of a resistor into `R_load` as the table made from `[Ramp]` has it, for `x` from 0
/// to 1: straight lines between 257 knots. The voltage of the wave is a straight line whose first
/// and last 32nd are rounded (the curve through the points of a waveform starts and ends flat).
/// With both sides `k` follows the voltage (`ratio` = 0). One side alone changes the conductance at
/// the pad: `ratio` = `R_load` over the resistor.
fn edge(x: f64, ratio: f64) -> f64 {
    let knot = |j: f64| {
        let u = j / 256.0;
        let round = |u: f64| (32.0 * u) * (32.0 * u) * (2.0 - 32.0 * u) / 32.0;
        let v = if u < 1.0 / 32.0 {
            round(u)
        } else if u > 31.0 / 32.0 {
            1.0 - round(1.0 - u)
        } else {
            u
        };
        v / (1.0 + ratio * (1.0 - v))
    };
    let j = 256.0 * ramp(x);
    let i = fmin(j.floor(), 255.0);
    knot(i) + (j - i) * (knot(i + 1.0) - knot(i))
}

/// [`edge`] of a driver or a bus hold with both sides that starts at 0.
fn both(t: f64) -> f64 {
    edge(t / SPAN, 0.0)
}

/// The same for the mode: it moves between the 2 % and 98 % points of the edge, which are found on
/// the 256 parts of the table made from `[Ramp]`.
fn mode_ramp(t: f64) -> f64 {
    ramp((t / SPAN - 6.0 / 256.0) / (244.0 / 256.0))
}

/// Voltage of conductances `(g, v)` that meet at a node.
fn node(parts: &[(f64, f64)]) -> f64 {
    let (i, g) = parts
        .iter()
        .fold((0.0, 0.0), |a, p| (a.0 + p.0 * p.1, a.1 + p.0));
    i / g
}

/// Largest distance of `V(pad)` from a formula, over the points of the run from `from` on.
fn against(p: &Plot, from: f64, f: impl Fn(f64) -> f64) -> f64 {
    let points = p.x().iter().zip(real(p, "V(pad)"));
    let mut worst = (0.0, 0.0, 0.0);
    for (t, v) in points.filter(|(t, _)| **t >= from) {
        let d = v - f(*t);
        if d.abs() > worst.0 {
            worst = (d.abs(), *t, d);
        }
    }
    println!(
        "largest distance {:.2e} V at {:.5e} s, {} points",
        worst.2,
        worst.1,
        p.x().len()
    );
    worst.0
}

/// A termination of `r` to half the supply that acts while the driver is off.
fn termination(r: f64) -> String {
    let mut s = String::from("[Submodel] TERM\nSubmodel_type Dynamic_clamp\n");
    for (k, sign) in [("GND", 1.0), ("POWER", -1.0)] {
        s += &format!("[{k} Clamp]\n");
        for v in [-VDD, 0.0, 2.0 * VDD] {
            s += &format!("{v:e} {:e} NA NA\n", sign * v / (2.0 * r));
        }
    }
    s
}

fn terminated() -> File {
    File::of(&[
        linear(
            "M",
            "I/O",
            VDD,
            R,
            SPAN,
            "[Add Submodel]\nTERM Non-Driving\n",
        ),
        termination(60.0),
    ])
}

/// Off and on again, also before the driver is quite off, for both levels: the pad follows the
/// formula with the switch that is on and the termination fading in and out.
#[test]
fn enable_follows_the_formula() {
    let f = terminated();
    for level in [1, 0] {
        for back in [3e-9, 1.4e-9] {
            let r = f.run(&format!(
                "{SUPPLY}Vin in 0 {level}\n\
                 Ven en 0 PWL(0 1 0.999n 1 1.001n 0 {:e} 0 {:e} 1)\nVt t 0 0.3\nR1 pad t 50\n\
                 X1 pad in en NC vdd 0 chip model=M\n.tran 0 6n",
                back - 1e-12,
                back + 1e-12
            ));
            let formula = |t: f64| {
                let (a, b) = (t - 1e-9, t - back);
                let k = ramp(1.0 - both(a) + both(b));
                let on = ramp(1.0 - mode_ramp(a) + mode_ramp(b));
                let rail = if level == 1 { VDD } else { 0.0 };
                node(&[(0.02, 0.3), (k / R, rail), ((1.0 - on) / 60.0, 0.5 * VDD)])
            };
            let d = against(&r.plots[0], 0.0, formula);
            println!(
                "{level} {back:e}: {d:.2e} V, {} points",
                r.plots[0].x().len()
            );
            // the switching may be missed by LATE_TOL of k in the step in which it happens
            assert!(d < 3e-4, "{level} {back:e}: {d}");
            // every use of the assumption is said
            assert!(r.log.contains("ibis:enable-timing"), "{}", r.log);
        }
    }
}

/// A run in which the enable input stands still says nothing about its timing.
#[test]
fn a_steady_enable_is_not_reported() {
    let r = terminated().run(&format!(
        "{SUPPLY}Vin in 0 PULSE(0 1 1n 10p 10p 2n 4n)\nVen en 0 1\nR1 pad 0 50\n\
         X1 pad in en NC vdd 0 chip model=M\n.tran 0 6n"
    ));
    assert!(!r.log.contains("ibis:enable-timing"), "{}", r.log);
}

/// The enable input switches in the middle of an edge, and the input while the driver is off:
/// transistor drivers as the reference. Nothing jumps, the load gets the right energy, and the
/// buffer never delivers energy that does not come from its supply.
#[test]
fn enable_in_the_middle_of_an_edge() {
    let orders = |list: &[(f64, u8, u8)]| -> Vec<Order> {
        let one = |&(t, high, on): &(f64, u8, u8)| Order {
            start: t * 1e-9,
            high: high == 1,
            on: on == 1,
        };
        list.iter().map(one).collect()
    };
    for (kind, t, limit) in [
        ("cmos", Toy::cmos(), 0.03),
        ("open drain", Toy::open_drain(), 0.03),
    ] {
        let f = File::new(&fs_ibis::selfmade::file("M", &t, &Contents::default()));
        for list in [
            // edges only, for comparison
            &[(1.0, 1, 1), (2.5, 0, 1)][..],
            // rises, off 60 ps later
            &[(1.0, 1, 1), (1.06, 1, 0), (2.5, 1, 1), (4.0, 0, 1)],
            // off, the input switches twice meanwhile, on with another level, off again
            &[
                (1.0, 0, 0),
                (1.5, 1, 0),
                (1.6, 0, 0),
                (1.8, 1, 0),
                (2.2, 1, 1),
                (2.3, 1, 0),
            ],
            // input and enable at the same time
            &[(1.0, 1, 0), (2.0, 0, 1), (2.1, 1, 1), (3.5, 0, 0)],
        ] {
            let o = orders(list);
            let wave = |level: &dyn Fn(&Order) -> bool, first: bool| {
                let (mut s, mut was) = (format!("PWL(0 {}", u8::from(first)), first);
                for o in &o {
                    if level(o) != was {
                        let (a, b) = (o.start - 1e-12, o.start + 1e-12);
                        s += &format!(" {a:e} {} {b:e} {}", u8::from(was), u8::from(!was));
                        was = !was;
                    }
                }
                s + ")"
            };
            let r = f.run(&format!(
                "{SUPPLY}Vin in 0 {}\nVen en 0 {}\nVt t 0 0.8\nR1 pad t 50\n\
                 X1 pad in en NC vdd 0 chip model=M\n.tran 0 5n",
                wave(&|o| o.high, false),
                wave(&|o| o.on, true)
            ));
            let p = &r.plots[0];
            let l = Load {
                r: 50.0,
                v: 0.8,
                c: 0.0,
            };
            let n = (5e-9 / DT) as usize;
            let truth = t.simulate_gates(&t.gates_by((false, true), &o, n), l);
            let (x, y) = (p.x(), real(p, "V(pad)"));
            let (mut worst, mut e, mut want) = (0.0, 0.0, 0.0);
            let power = |v: f64| (v - 0.8) * (v - 0.8) / 50.0;
            for (i, v) in truth.iter().enumerate() {
                let got = interp(x, y, i as f64 * DT);
                worst = fmax(worst, (got - v).abs());
                e += power(got) * DT;
                want += power(*v) * DT;
            }
            println!(
                "{kind} {list:?}: {:.2} % of the supply, energy {:.2} %, {} points",
                100.0 * worst / t.vdd,
                100.0 * (e / want - 1.0),
                x.len()
            );
            assert!(worst < limit * t.vdd, "{kind} {list:?}: {worst}");
            assert!(
                (e / want - 1.0).abs() < 0.02,
                "{kind} {list:?}: {e:e} {want:e}"
            );
            // the die capacitance and the fixture limit the slope: a jump would be steeper
            for k in 1..x.len() {
                let (dv, dt) = (y[k] - y[k - 1], x[k] - x[k - 1]);
                assert!(
                    dv.abs() <= 2e10 * dt + 1e-6,
                    "{kind}: jump {dv} at {:e}",
                    x[k]
                );
            }
            let is = real(p, "I(Vdd)");
            let (mut least, mut given, mut used) = ((0.0, 0.0), 0.0, 0.0);
            // what the resistive part takes: from the pad and the supply, less the die capacitance
            for k in 1..x.len() {
                let dt = x[k] - x[k - 1];
                let mid = |v: &[f64]| 0.5 * (v[k] + v[k - 1]);
                let c = t.c * (y[k] - y[k - 1]) / dt;
                let into_pad = (0.8 - mid(y)) / 50.0 - c;
                let taken = mid(y) * into_pad - VDD * mid(is);
                if taken < least.0 {
                    least = (taken, x[k]);
                }
                given += fmax(-taken, 0.0) * dt;
                used += fmax(taken, 0.0) * dt;
            }
            println!(
                "least power {:.2e} W at {:.4e} s, energy given {:.3} % of that used",
                least.0,
                least.1,
                100.0 * given / used
            );
            // `k` of an edge goes a little below 0, that of a driver that is off does not
            assert!(given < 0.02 * used, "{kind} {list:?}: {given:e} {used:e}");
        }
    }
}

/// An enable input that crosses its threshold inside a long step, and one that switches in the
/// first step of a start without operating point.
#[test]
fn slow_enable_and_uic() {
    let f = terminated();
    let level =
        |k: f64, on: f64| node(&[(0.02, 0.0), (k / R, VDD), ((1.0 - on) / 60.0, 0.5 * VDD)]);
    let r = f.run(&format!(
        "{SUPPLY}Vin in 0 1\nVen en 0 PWL(0 1 100.1n 0)\nR1 pad 0 50\n\
         X1 pad in en NC vdd 0 chip model=M\n.tran 0 80n"
    ));
    let p = &r.plots[0];
    let d = against(p, 0.0, |t| {
        let x = t - 50.05e-9;
        level(1.0 - both(x), 1.0 - mode_ramp(x))
    });
    println!("slow: {d:.2e}, {} points", p.x().len());
    assert!(d < 3e-4 && p.x().len() < 1500, "{d}");
    let r = f.run(&format!(
        "{SUPPLY}Vin in 0 1\nVen en 0 PWL(0 1 1f 1 3f 0)\nR1 pad 0 50\n\
         X1 pad in en NC vdd 0 chip model=M\n.tran 0 3n uic"
    ));
    let d = against(&r.plots[0], 1e-14, |t| {
        level(1.0 - both(t), 1.0 - mode_ramp(t))
    });
    assert!(d < 3e-4, "uic: {d}");
    assert!(r.log.contains("ibis:enable-timing"), "{}", r.log);
}

/// Bus hold with both sides: a source behind 1 kohm drags the pad up and down; the hold switches
/// when the pad crosses its levels and pulls from then on to the other side.
#[test]
fn bus_hold_follows_the_pad() {
    let f = File::of(&[
        linear("M", "Input", VDD, R, SPAN, "[Add Submodel]\nHOLD All\n"),
        bus_hold(
            "HOLD",
            VDD,
            (Some(4e3), Some(4e3)),
            SPAN,
            "V_trigger_r 0.8 NA NA\nV_trigger_f 0.3 NA NA\n",
        ),
    ]);
    let r = f.run(
        "Vdd vdd 0 1.2\nVs s 0 PWL(0 0 100n 1.2 200n 1.2 300n 0)\nRs s pad 1k\n\
         X1 pad NC NC NC vdd 0 chip model=M\n.tran 0 400n",
    );
    // low: v = 0.8 vs = 0.8 V at vs = 1 V; high: v = 0.8 vs + 0.24 = 0.3 V at vs = 0.075 V
    let (up, down) = (100e-9 / 1.2, 300e-9 - 0.075 / 1.2 * 100e-9);
    let source = |t: f64| 1.2 * ramp(fmin(t, 300e-9 - t) / 100e-9);
    let formula = |t: f64| {
        let ku = both(t - up) - both(t - down);
        node(&[(1e-3, source(t)), (ku / 4e3, VDD), ((1.0 - ku) / 4e3, 0.0)])
    };
    let d = against(&r.plots[0], 0.0, formula);
    println!("bus hold: {d:.2e}, {} points", r.plots[0].x().len());
    assert!(d < 3e-4, "{d}");
}

/// The state at the start (tables 5 and 7 of the format): below and above both levels, between
/// them, with the levels the other way round, and where both states would be possible.
#[test]
fn bus_hold_at_the_start() {
    for (rise, fall) in [(0.8, 0.3), (0.3, 0.8)] {
        let f = File::of(&[
            linear("M", "Input", VDD, R, SPAN, "[Add Submodel]\nHOLD All\n"),
            bus_hold(
                "HOLD",
                VDD,
                (Some(4e3), Some(4e3)),
                SPAN,
                &format!("V_trigger_r {rise} NA NA\nV_trigger_f {fall} NA NA\n"),
            ),
        ]);
        let base = "Vdd vdd 0 1.2\nX1 pad NC NC NC vdd 0 chip model=M\n";
        for (vs, high) in [
            (0.0, false),
            (0.2, false),
            // low gives 0.544 V, at most the mean 0.55 V; high would give 0.784 V, above it
            (0.68, false),
            (0.70, true),
            (1.2, true),
        ] {
            let deck = format!("{base}Vs s 0 {vs}\nRs s pad 1k\n");
            let want = 0.8 * vs + if high { 0.24 } else { 0.0 };
            let op = real(&f.run(&format!("{deck}.op")).plots[0], "V(pad)")[0];
            assert!((op - want).abs() < 1e-6, "{rise} {vs}: {op} {want}");
            let tr = f.run(&format!("{deck}.tran 0 10n"));
            for v in real(&tr.plots[0], "V(pad)") {
                assert!((v - op).abs() < 1e-9, "{rise} {vs}: {v} {op}");
            }
        }
        // nothing else at the pad: low
        let op = real(
            &f.run(&format!("{base}Rx pad 0 1g\n.op")).plots[0],
            "V(pad)",
        )[0];
        assert!(op.abs() < 1e-6, "{op}");
    }
}

/// `Off_delay`: one side alone is off at the start, on after its trigger, off again after the delay
/// or when the pad passes the other level before that.
#[test]
fn bus_hold_with_off_delay() {
    let spec = "V_trigger_r 0.7 NA NA\nV_trigger_f 0.5 NA NA\nOff_delay 5n NA NA\n";
    for up in [true, false] {
        let sides = if up {
            (Some(4e3), None)
        } else {
            (None, Some(4e3))
        };
        let f = File::of(&[
            linear("M", "Input", VDD, R, SPAN, "[Add Submodel]\nHOLD All\n"),
            bus_hold("HOLD", VDD, sides, SPAN, spec),
        ]);
        // the source passes both levels at each edge; the pull-down case is its mirror image
        let y = |v: f64| if up { v } else { 1.2 - v };
        let r = f.run(&format!(
            "Vdd vdd 0 1.2\nVs s 0 PWL(0 {a} 1n {a} 1.2n {b} 20n {b} 20.2n {a} 30n {a} 30.2n {b} \
             32n {b} 32.2n {a})\nRs s pad 1k\nX1 pad NC NC NC vdd 0 chip model=M\n.tran 0 40n",
            a = y(0.0),
            b = y(1.2)
        ));
        let p = &r.plots[0];
        let v = |t: f64| y(interp(p.x(), real(p, "V(pad)"), t));
        // while the source is at its high level the hold carries no current: its state is seen
        // after the falling edges. Off again (delay) long before the edge at 20 ns
        assert!(v(21e-9).abs() < 1e-6, "{up}: {}", v(21e-9));
        // on since 30.12 ns; the falling edge at 32 ns turns it off before the delay is over
        // while it pulls, the pad is at 0.8 of the source plus 0.24 V: 0.5 V at 0.325 V
        let off = 32e-9 + 0.2e-9 * (1.2 - 0.325) / 1.2;
        let want = |t: f64| {
            let g = edge(1.0 - (t - off) / SPAN, 500.0 / 4e3);
            node(&[(1e-3, 0.0), (g / 4e3, 1.2)])
        };
        for t in [32.3e-9, 32.6e-9, 33e-9, 34e-9] {
            assert!(
                (v(t) - want(t)).abs() < 1e-3,
                "{up} {t:e}: {} {}",
                v(t),
                want(t)
            );
        }
        assert!(want(32.3e-9) > 0.1);
    }
}

/// The delay itself, seen with a pad that stays between the levels after the trigger.
#[test]
fn off_delay_is_the_time_from_the_trigger() {
    let f = File::of(&[
        linear("M", "Input", VDD, R, SPAN, "[Add Submodel]\nHOLD All\n"),
        bus_hold(
            "HOLD",
            VDD,
            (Some(1e3), None),
            SPAN,
            "V_trigger_r 0.4 NA NA\nV_trigger_f -10 NA NA\nOff_delay 5n NA NA\n",
        ),
    ]);
    let r = f.run(
        "Vdd vdd 0 1.2\nVs s 0 PWL(0 0 10n 0 11n 0.6)\nRs s pad 1k\n\
         X1 pad NC NC NC vdd 0 chip model=M\n.tran 0 25n",
    );
    let on = 10e-9 + 1e-9 * 0.4 / 0.6;
    let d = against(&r.plots[0], 0.0, |t| {
        let one = |x: f64| edge(x / SPAN, 500.0 / 1e3);
        let k = one(t - on) - (1.0 - one(SPAN - (t - on - 5e-9)));
        node(&[(1e-3, 0.6 * ramp((t - 10e-9) / 1e-9)), (k * 1e-3, VDD)])
    });
    println!("off delay: {d:.2e}");
    assert!(d < 3e-4, "{d}");
}

/// A bus hold that acts only while the driver is off keeps the last level of the line; one with
/// the mode `Driving` lets go with the driver.
#[test]
fn bus_hold_and_enable() {
    for (mode, keeps) in [("Non-Driving", true), ("All", true), ("Driving", false)] {
        let f = File::of(&[
            linear(
                "M",
                "I/O",
                VDD,
                R,
                SPAN,
                &format!("[Add Submodel]\nHOLD {mode}\n"),
            ),
            bus_hold(
                "HOLD",
                VDD,
                (Some(4e3), Some(4e3)),
                SPAN,
                "V_trigger_r 0.8 NA NA\nV_trigger_f 0.3 NA NA\n",
            ),
        ]);
        for level in [0, 1] {
            let r = f.run(&format!(
                "{SUPPLY}Vin in 0 PWL(0 {0} 1n {0} 1.01n {level})\n\
                 Ven en 0 PWL(0 1 5n 1 5.01n 0)\nC1 pad 0 0.1p\nR1 pad t 40k\nVt t 0 0.6\n\
                 X1 pad in en NC vdd 0 chip model=M\n.tran 0 200n",
                1 - level
            ));
            let end = *real(&r.plots[0], "V(pad)").last().unwrap();
            let rail = f64::from(level) * VDD;
            let want = if keeps {
                node(&[(1.0 / 40e3, 0.6), (1.0 / 4e3, rail)])
            } else {
                0.6
            };
            assert!((end - want).abs() < 2e-3, "{mode} {level}: {end} {want}");
        }
    }
}

/// Pulsed clamps: the clamp's supply moves by the table after its trigger, the ground clamp after a
/// falling edge, the power clamp after a rising one; a trigger during a pulse is reported.
#[test]
fn pulsed_clamps() {
    let up = [
        (0.0, 0.0),
        (1e-9, 0.0),
        (2e-9, 0.5),
        (6e-9, 0.5),
        (7e-9, 0.0),
    ];
    let down = up.map(|(t, v)| (t, -v));
    let f = File::of(&[
        linear("M", "Input", VDD, R, SPAN, "[Add Submodel]\nPULSE All\n"),
        dynamic_clamp(
            "PULSE",
            VDD,
            100.0,
            "V_trigger_r 0.8 NA NA\nV_trigger_f 0.4 NA NA\n",
            &down,
            &up,
        ),
    ]);
    // between the levels of the source the clamps are off, at 0 V and 1.2 V they pull inwards
    let table = |t: f64| {
        let q = t * 1e9;
        0.5 * (ramp(q - 1.0) - ramp(q - 6.0))
    };
    let run = |more: &str| {
        f.run(&format!(
            "Vdd vdd 0 1.2\nVs s 0 PWL(0 0 10n 0 11n 1.2 30n 1.2 31n 0{more})\nRs s pad 100\n\
             X1 pad NC NC NC vdd 0 chip model=M\n.tran 0 50n"
        ))
    };
    let r = run("");
    let (rise, fall) = (10e-9 + 0.8 / 1.2 * 1e-9, 31e-9 - 0.4 / 1.2 * 1e-9);
    let formula = |t: f64| {
        let s = 1.2 * (ramp((t - 10e-9) / 1e-9) - ramp((t - 30e-9) / 1e-9));
        let (p, g) = (VDD - table(t - rise), table(t - fall));
        if s > p {
            0.5 * (s + p)
        } else if s < g {
            0.5 * (s + g)
        } else {
            s
        }
    };
    let d = against(&r.plots[0], 0.0, formula);
    println!("pulse: {d:.2e}, {} points", r.plots[0].x().len());
    assert!(d < 3e-4, "{d}");
    assert!(!r.log.contains("ibis:pulse-running"), "{}", r.log);
    // a second pair of edges 3 ns later: the pulse that runs goes on, no jump
    let again = run(" 33n 0 33.5n 1.2 34n 1.2 34.5n 0");
    assert!(again.log.contains("ibis:pulse-running"), "{}", again.log);
    let p = &again.plots[0];
    let late = interp(p.x(), real(p, "V(pad)"), 35.5e-9);
    assert!((late - 0.5 * table(35.5e-9 - fall)).abs() < 1e-3, "{late}");
}

/// The pad of an open-drain output dips below ground at the start of its edge, pulled by the gate.
/// No switch of the I/V table does that: taken as a negative `k` it is a negative conductance, and
/// at the weak load of this file the pad ran away to hundreds of volts, without an error.
#[test]
fn an_undershoot_does_not_run_away() {
    let rise = [
        (0.0, 0.0083),
        (1.0, 0.0083),
        (3.0, -0.05),
        (8.0, -0.05),
        (12.0, 0.02),
        (40.0, 0.98),
        (50.0, 1.0),
    ];
    let fall = [(0.0, 1.0), (1.0, 1.0), (5.0, 0.0083), (50.0, 0.0083)];
    let wave = |edge: &str, rows: &[(f64, f64)]| {
        let mut s = format!("[{edge} Waveform]\nV_fixture = 1\nR_fixture = 2000\n");
        for (t, v) in rows {
            s += &format!("{t}n {v} NA NA\n");
        }
        s
    };
    let f = File::of(&[format!(
        "[Model] M\nModel_type Open_drain\nC_comp 1.7p NA NA\n[Voltage Range] 1 NA NA\n\
         [Pulldown]\n-1 -0.06 NA NA\n0 0 NA NA\n2 0.12 NA NA\n\
         [Ramp]\ndV/dt_r 0.6/16n NA NA\ndV/dt_f 0.6/2n NA NA\nR_load = 2000\n{}{}",
        wave("Rising", &rise),
        wave("Falling", &fall)
    )]);
    let r = f.run(
        "Vdd vdd 0 1\nVin in 0 PWL(0 0 10n 0 10.001n 1)\nR1 pad vdd 2k\n\
         X1 pad in NC NC vdd 0 chip model=M\n.tran 0 80n",
    );
    let p = &r.plots[0];
    let (lo, hi) =
        (real(p, "V(pad)").iter()).fold((0.0, 0.0), |m, v| (fmin(m.0, *v), fmax(m.1, *v)));
    assert!(lo > -0.06 && hi < 1.001, "{lo} {hi}");
    let end = interp(p.x(), real(p, "V(pad)"), 79e-9);
    assert!((end - 1.0).abs() < 1e-3, "{end}");
}

/// What the format asks for and a file does not have is an error, not a guess.
#[test]
fn incomplete_submodels_are_refused() {
    let hold = |sides, spec: &str| bus_hold("S", VDD, sides, SPAN, spec);
    let both = (Some(4e3), Some(4e3));
    let pulse = |spec: &str, rows: &[(f64, f64)]| dynamic_clamp("S", VDD, 100.0, spec, &[], rows);
    let rows = [(0.0, 0.0), (1e-9, 0.5), (2e-9, 0.0)];
    let levels = "V_trigger_r 0.8 NA NA\nV_trigger_f 0.3 NA NA\n";
    for (sub, says) in [
        (
            hold(both, "V_trigger_r 0.8 NA NA\n"),
            "V_trigger_r and V_trigger_f",
        ),
        (
            hold(both, &format!("{levels}Off_delay 1n NA NA\n")),
            "Off_delay needs",
        ),
        (
            hold((None, Some(1e3)), &format!("{levels}Off_delay 0 NA NA\n")),
            "must be positive",
        ),
        (
            hold((None, None), levels),
            "without [Pullup] and [Pulldown]",
        ),
        (
            hold(both, levels).split("[Ramp]").next().unwrap().into(),
            "nor [Ramp]",
        ),
        (pulse("V_trigger_r 0.8 NA NA\n", &rows), "needs V_trigger_f"),
        (pulse(levels, &rows[..2]), "must end with the value"),
        (
            hold(both, levels).replace("Bus_hold", "Fall_back"),
            "fall-back",
        ),
    ] {
        let f = File::of(&[
            linear("M", "Input", VDD, R, SPAN, "[Add Submodel]\nS All\n"),
            sub,
        ]);
        let e = f.refused("Vdd vdd 0 1.2\nR1 pad 0 50\nX1 pad NC NC NC vdd 0 chip model=M\n.op");
        assert!(e.contains(says), "{says}: {e}");
    }
}

/// All tiers and the reference engine in lockstep, with everything switching at once.
#[test]
fn reference_and_fast_engine_agree() {
    let o = Contents {
        odt: Some((OdtForm::Submodel, 60.0)),
        isso: true,
        ..Contents::default()
    };
    let (up, down) = (
        [(0.0, 0.0), (0.2e-9, 0.4), (1e-9, 0.4), (1.2e-9, 0.0)],
        [(0.0, 0.0), (0.2e-9, -0.4), (1e-9, -0.4), (1.2e-9, 0.0)],
    );
    let levels = "V_trigger_r 0.7 NA NA\nV_trigger_f 0.5 NA NA\n";
    let model = fs_ibis::selfmade::model("M", &Toy::cmos(), &o).replace(
        "M_odt Non-Driving\n",
        "M_odt Non-Driving\nHOLD All\nPULSE Non-Driving\n",
    );
    assert!(model.contains("HOLD All"));
    let f = File::of(&[
        model,
        bus_hold("HOLD", VDD, (Some(4e3), Some(4e3)), 0.3e-9, levels),
        dynamic_clamp("PULSE", VDD, 100.0, levels, &down, &up),
    ]);
    let link = "Vs s 0 1.2\nLs s vdd 0.2n Rser=5m\nCs vdd 0 100p Rser=10m\n\
         Vin in 0 PULSE(0 1 0.5n 50p 50p 0.35n 0.8n)\nVa a 0 PWL(0 1 2.3n 1 2.35n 0 5n 0 5.05n 1)\n\
         Vb b 0 PWL(0 0 2.6n 0 2.65n 1 4.8n 1 4.85n 0)\nX1 pad in a NC vdd 0 chip pin=1\n\
         T1 pad 0 far 0 Td=0.4n Z0=50\nX2 far in b rx vdd 0 chip pin=1\nRl rx 0 1meg\n";
    std::thread::scope(|s| {
        for a in [".op", ".tran 0 7n", ".tran 0 7n uic", ".ac dec 5 1meg 10g"] {
            let f = &f;
            s.spawn(move || {
                f.try_run(&format!("{link}{a}"), &["--mode", "check"])
                    .unwrap_or_else(|e| panic!("{a}: {e}"));
            });
        }
    });
}

/// The example of the user guide: two controllers take turns on one line. Each side reads what the
/// other one drives, and all engine tiers agree.
#[test]
fn example_turnaround() {
    let deck = common::root().join("tests/decks/ibis/turnaround.net");
    if !deck.is_file() {
        return; // no tests/ tree in this workspace
    }
    let file = deck.with_file_name("link.ibs");
    let text = (std::fs::read_to_string(&deck).unwrap())
        .replace("\"link.ibs\"", &format!("\"{}\"", file.display()));
    let args = ["--mode", "check", "--raw-double", "--no-ltspice-lib"];
    let r = try_run_text("turnaround", &text, &args).unwrap_or_else(|e| panic!("{e}"));
    let p = &r.plots[0];
    let at = |n: &str, t: f64| interp(p.x(), real(p, n), t);
    // bits of 2 ns: 1 0 1 1 from the left until 9 ns, then 0 1 0 0 from the right
    for (k, bit) in [1.0, 0.0, 1.0, 1.0].into_iter().enumerate() {
        let t = 2.8e-9 + 2e-9 * k as f64;
        assert_eq!(at("V(rxb)", t).round(), bit, "write bit {k}");
    }
    for (k, bit) in [0.0, 1.0, 0.0, 0.0].into_iter().enumerate() {
        let t = 14.8e-9 + 2e-9 * k as f64;
        assert_eq!(at("V(rxa)", t).round(), bit, "read bit {k}");
    }
    assert!(r.log.contains("ibis:enable-timing"), "{}", r.log);
}
