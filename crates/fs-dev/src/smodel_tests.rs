use fs_ir::Method;
use fs_sparam::C64;
use fs_sparam::rational::Rational;

use super::*;
use crate::api::{Class, Group, States};
use crate::devtest::{Rng, circuit, step_cx};
use crate::nport::{NPortGroup, Port, Source};
use crate::poles::linear_input;
use crate::testkit::{MockPlan, Target, default_run};

struct FromModel(Model);

impl Source for FromModel {
    fn rows(&mut self, omega: f64, rows: &mut Rows) {
        rows.from_s(&self.0.s.eval(omega), &self.0.z0);
    }
}

fn exact(z0: &[f64], poles: Vec<C64>, coef: Vec<f64>, d: Vec<f64>) -> Model {
    let s = Rational { poles, coef, d };
    let s0 = s.at_zero();
    Model {
        z0: z0.to_vec(),
        s,
        s0,
        reciprocal: true,
    }
}

/// A capacitor from the joined ports 1 and 2 to ground.
fn shunt_c(c: f64, r1: f64, r2: f64) -> Model {
    // y = 1/r1 + 1/r2 + s C; S_kj = 2 / (sqrt(r_k r_j) y) - delta
    let p = -(1.0 / r1 + 1.0 / r2) / c;
    let e = |a: f64, b: f64| 2.0 / ((a * b).sqrt() * c);
    exact(
        &[r1, r2],
        vec![C64::new(p, 0.0)],
        vec![e(r1, r1), e(r1, r2), e(r2, r1), e(r2, r2)],
        vec![-1.0, 0.0, 0.0, -1.0],
    )
}

/// R, L and C in series from port 1 to ground (underdamped with the reference).
fn series_rlc(r: f64, l: f64, c: f64, z: f64) -> Model {
    // S = 1 - (2 z / L) s / (s^2 + s (r + z)/L + 1/(L C))
    let (a, w2) = (0.5 * (r + z) / l, 1.0 / (l * c));
    assert!(w2 > a * a, "overdamped");
    let im = (w2 - a * a).sqrt();
    // residue -(2 z / L) p / (2 j Im p)
    let k = -2.0 * z / l / (2.0 * im);
    exact(&[z], vec![C64::new(-a, im)], vec![k * im, k * a], vec![1.0])
}

/// Dense solution of the planned cells plus conductances to ground and currents into nodes.
struct Net {
    plan: MockPlan,
    group: NPortGroup,
    st: [Vec<f64>; 4],
}

impl Net {
    fn new(nodes: u32, parts: Vec<(Model, Vec<u32>)>) -> Net {
        Net::with(nodes, parts, PoleBank::exact)
    }

    fn with(nodes: u32, parts: Vec<(Model, Vec<u32>)>, rule: fn(&[C64]) -> PoleBank) -> Net {
        let mut plan = MockPlan::new(circuit(nodes, 0), default_run());
        let mut group = NPortGroup::default();
        for (k, (m, at)) in parts.into_iter().enumerate() {
            let ports = at
                .iter()
                .map(|&p| Port {
                    p,
                    n: 0,
                    probe: None,
                    back: None,
                })
                .collect();
            let t = Box::new(ModelTran::with(&m, 1.0, rule(&m.s.poles)));
            group.add_transient(&mut plan, k as u32, ports, Box::new(FromModel(m)), t, None);
        }
        let n = plan.n_states as usize;
        Net {
            plan,
            group,
            st: std::array::from_fn(|_| vec![0.0; n]),
        }
    }

    fn solve(&mut self, cx: &StepCx, g: &[(usize, f64)], i: &[(usize, f64)]) -> Vec<f64> {
        let mut cells = [Class::Const, Class::Step].map(|c| vec![f64::NAN; self.plan.n_cells(c)]);
        self.group.eval_const(&mut cells[0]);
        let [s0, s1, s2, s3] = &mut self.st;
        let mut st = States {
            s0,
            hist: [s1, s2, s3],
        };
        self.group.eval_step(cx, &mut st, &mut cells[1]);
        let n = self.plan.n_unknowns() - 1;
        let mut a = vec![vec![0.0; n + 1]; n];
        for c in &self.plan.cells {
            let v = cells[usize::from(c.class == Class::Step)][c.id as usize];
            match c.target {
                Target::Matrix(r, q) => a[r as usize - 1][q as usize - 1] += v,
                Target::Rhs(r) => a[r as usize - 1][n] += v,
            }
        }
        for &(k, g) in g {
            a[k - 1][k - 1] += g;
        }
        for &(k, i) in i {
            a[k - 1][n] += i;
        }
        for k in 0..n {
            let p = (k..n)
                .max_by(|&x, &y| a[x][k].abs().total_cmp(&a[y][k].abs()))
                .unwrap();
            a.swap(k, p);
            let top = a[k].clone();
            for (r, row) in a.iter_mut().enumerate().filter(|(r, _)| *r != k) {
                assert!(r != k && top[k] != 0.0);
                let f = row[k] / top[k];
                for (v, t) in row.iter_mut().zip(&top) {
                    *v -= f * t;
                }
            }
        }
        let mut x = vec![0.0];
        x.extend((0..n).map(|k| a[k][n] / a[k][k]));
        self.group.accept(cx, &x, &mut st);
        x
    }

    fn rotate(&mut self) {
        self.st.rotate_right(1);
    }
}

/// `ag` of the core (`fs_core::coeffs::coefficients`) for a step after a step `h1`.
fn cx(method: Method, order: u32, t: f64, h: f64, h1: f64) -> StepCx {
    let mut s = step_cx(t, h);
    (s.method, s.order, s.ag) = (method, order, [0.0; 7]);
    s.delta_old[1] = h1;
    if order == 1 {
        (s.ag[0], s.ag[1]) = (1.0 / h, -1.0 / h);
    } else if method == Method::Gear {
        let q = h + h1;
        s.ag[0] = (2.0 * h + h1) / (h * q);
        s.ag[1] = -(q / (h * h1));
        s.ag[2] = h / (h1 * q);
    } else {
        (s.ag[0], s.ag[1]) = (2.0 / h, 1.0);
    }
    s
}

fn dc() -> StepCx {
    let mut s = step_cx(0.0, 0.0);
    (s.order, s.ag) = (1, [0.0; 7]);
    s
}

/// A native energy store of the comparison circuit: `q' = flow`.
#[derive(Clone, Copy, Default)]
struct Store {
    q: [f64; 2],
    flow: f64,
}

impl Store {
    fn known(&self, c: &StepCx) -> f64 {
        match (c.method, c.order) {
            (Method::Gear, 2) => c.ag[1] * self.q[0] + c.ag[2] * self.q[1],
            (_, 1) => c.ag[1] * self.q[0],
            _ => -c.ag[0] * self.q[0] - c.ag[1] * self.flow,
        }
    }
    fn push(&mut self, c: &StepCx, q: f64) {
        self.flow = c.ag[0] * q + self.known(c);
        self.q = [q, self.q[0]];
    }
}

/// With the run's own rule (the poles of lossy lines) the exact model of an RLC network gives the
/// network's own values at every step, with random steps, a switched load and all three rules.
#[test]
fn an_exact_model_is_the_network() {
    let (c, rs) = (3e-12, 20.0);
    let (r, l, c2) = (2.0, 5e-9, 1e-12);
    for method in [Method::Trap, Method::Gear] {
        let mut net = Net::with(
            2,
            vec![
                (shunt_c(c, 50.0, 75.0), vec![1, 2]),
                (series_rlc(r, l, c2, 50.0), vec![2]),
            ],
            PoleBank::new,
        );
        let load = |k: usize| if (k / 40) % 2 == 0 { 1e-3 } else { 0.2 };
        let drive = |k: usize| if (k / 100) % 2 == 0 { 1.0 } else { -2.0 };
        let x = net.solve(&dc(), &[(1, 1.0 / rs), (2, load(0))], &[(1, drive(0) / rs)]);
        let v = drive(0) / rs / (1.0 / rs + load(0));
        assert!((x[1] - v).abs() < 1e-12 && (x[2] - v).abs() < 1e-12);
        let (mut qv, mut qi, mut qc) = (Store::default(), Store::default(), Store::default());
        (qv.q, qc.q) = ([v; 2], [v; 2]);
        let s = net.st[0].clone();
        net.st = [s.clone(), s.clone(), s.clone(), s];
        let mut rng = Rng(0x1234_5678_9abc_def1);
        let (mut t, mut h1, mut worst, mut top) = (0.0, 1e-12, 0.0f64, 0.0f64);
        for k in 0..2000 {
            net.rotate();
            let h = 2e-12 * fs_libm::exp(2.3 * (rng.next() - 0.5) * 2.0);
            t += h;
            let order = if k % 20 == 0 { 1 } else { 2 };
            let mut cx = cx(method, order, t, h, h1);
            // the switched load rings under trap, and so does the reference: no damping steps
            cx.run.reltol = 1e9;
            let x = net.solve(&cx, &[(1, 1.0 / rs), (2, load(k))], &[(1, drive(k) / rs)]);
            // (e - v)/rs = load v + C v' + i,  v = r i + L i' + vc,  C2 vc' = i
            let a = cx.ag[0];
            let (kv, ki, kc) = (qv.known(&cx), qi.known(&cx), qc.known(&cx));
            let y = 1.0 / rs + load(k) + a * c;
            let z = r + a * l + 1.0 / (a * c2);
            let e = l * ki - kc / a;
            let i = ((drive(k) / rs - c * kv) / y - e) / (z + 1.0 / y);
            let v = z * i + e;
            qv.push(&cx, v);
            qi.push(&cx, i);
            qc.push(&cx, (i / c2 - kc) / a);
            assert!(x.iter().all(|v| v.is_finite()));
            for (got, want) in [(x[1], v), (x[2], v), (50.0 * x[5], 50.0 * i)] {
                worst = fmax(worst, (got - want).abs());
                top = fmax(top, want.abs());
            }
            h1 = h;
        }
        assert!(
            top > 1.0 && worst < 1e-9 * top,
            "{method:?}: {worst:e} of {top}"
        );
    }
}

/// A series R, L, C behind a source of its reference resistance: the time integral of the current
/// after a step of 1 V, and that current.
struct Ringing {
    a: f64,
    w: f64,
    l: f64,
}

impl Ringing {
    fn step(&self, t: f64) -> f64 {
        fs_libm::sin(self.w * t) * fs_libm::exp(-self.a * t) / (self.w * self.l)
    }
    fn integral(&self, t: f64) -> f64 {
        let (a, w) = (self.a, self.w);
        let (s, c) = fs_libm::sincos(w * t);
        (1.0 - fs_libm::exp(-a * t) * (c + a / w * s)) / (self.l * (a * a + w * w))
    }
}

/// The exact rule: behind a source with the reference resistance the wave into a model is
/// the source itself, so a source of straight lines leaves no error at all. A ringing R, L, C
/// against its closed form after a ramp, with steps from a hundredth of a radian to several turns.
#[test]
fn straight_lines_leave_no_error() {
    let (r, l, c, z) = (2.0, 5e-9, 1e-12, 50.0);
    let top = 1e-10;
    let (a, w0) = (0.5 * (r + z) / l, 1.0 / (l * c));
    let w = f64::sqrt(w0 - a * a);
    let k = Ringing { a, w, l };
    // a ramp of slope 1 / top, less the same from `top` on
    let current = |t: f64| (k.integral(t) - k.integral(fmax(t - top, 0.0))) / top;
    for method in [Method::Trap, Method::Gear] {
        let mut net = Net::new(1, vec![(series_rlc(r, l, c, z), vec![1])]);
        net.solve(&dc(), &[(1, 1.0 / z)], &[(1, 0.0)]);
        let s = net.st[0].clone();
        net.st = [s.clone(), s.clone(), s.clone(), s];
        let mut rng = Rng(0x1234_5678_9abc_def1);
        let (mut t, mut h1, mut size) = (0.0, 1e-12, 0.0f64);
        for _ in 0..200 {
            net.rotate();
            let mut h = 1e-11 * fs_libm::exp(9.0 * (rng.next() - 0.75));
            if t < top && t + h > 0.999 * top {
                h = top - t;
            }
            t = if h == top - t { top } else { t + h };
            let cx = cx(method, 2, t, h, h1);
            let e = fmin(t / top, 1.0);
            let v = net.solve(&cx, &[(1, 1.0 / z)], &[(1, e / z)])[1];
            let (got, want) = ((e - v) / z, current(t));
            assert!(
                (got - want).abs() < 1e-14,
                "{method:?} {t:e}: {got:e} {want:e}"
            );
            size = fmax(size, want.abs());
            h1 = h;
        }
        assert!(size > 1e-3 && t > 5.0 / a, "{size:e} {t:e}");
    }
}

/// A wave that jumps in a first step of order 1, as after an ideal switch or a vertical edge: the
/// new value alone counts. The line from the old value would leave `h / 2` of the jump in every
/// state, 1e-5 A here.
#[test]
fn a_jump_counts_in_full() {
    let (r, l, c, z) = (2.0, 5e-9, 1e-12, 50.0);
    let a = 0.5 * (r + z) / l;
    let w = f64::sqrt(1.0 / (l * c) - a * a);
    let k = Ringing { a, w, l };
    for method in [Method::Trap, Method::Gear] {
        let mut net = Net::new(1, vec![(series_rlc(r, l, c, z), vec![1])]);
        net.solve(&dc(), &[(1, 1.0 / z)], &[(1, 0.0)]);
        let s = net.st[0].clone();
        net.st = [s.clone(), s.clone(), s.clone(), s];
        let (mut t, mut h1, mut worst) = (0.0, 1e-13, 0.0);
        for (n, h) in [1e-13, 1e-12, 2e-12, 4e-12, 1e-11, 3e-11, 5e-11, 1e-10]
            .into_iter()
            .enumerate()
        {
            net.rotate();
            t += h;
            let cx = cx(method, 1 + u32::from(n > 0), t, h, h1);
            let v = net.solve(&cx, &[(1, 1.0 / z)], &[(1, 1.0 / z)])[1];
            worst = fmax(worst, ((1.0 - v) / z - k.step(t)).abs());
            h1 = h;
        }
        assert!(worst < 1e-7, "{method:?}: {worst:e} A");
    }
}

/// Lumped parts are short whatever their size, a line is long: 2 turns per `1 / td`.
#[test]
fn turns_of_the_way() {
    for m in [
        shunt_c(1e-12, 50.0, 50.0),
        shunt_c(1e-5, 50.0, 50.0),
        series_rlc(3e-3, 1e-7, 1e-5, 0.05),
        series_rlc(2.0, 5e-9, 1e-12, 50.0),
    ] {
        assert!(turns(&m.s) < 1.1, "{}", turns(&m.s));
    }
    // an all-pass function with n equally spaced pairs makes n turns
    let pairs = |n: usize| {
        let p: Vec<C64> = (0..n)
            .map(|k| C64::new(-1e9, (k as f64 + 0.5) * 4e9))
            .collect();
        // residues of prod (s + p*) (s + p) / ((s - p)(s - p*))
        let mut coef = Vec::new();
        for (k, q) in p.iter().enumerate() {
            let mul =
                |a: C64, b: C64| C64::new(a.re * b.re - a.im * b.im, a.re * b.im + a.im * b.re);
            let mut v = C64::new(2.0 * q.re, 0.0);
            let div = |a: C64, b: C64| {
                let n = b.re * b.re + b.im * b.im;
                C64::new(
                    (a.re * b.re + a.im * b.im) / n,
                    (a.im * b.re - a.re * b.im) / n,
                )
            };
            for (j, r) in p.iter().enumerate() {
                let lower = C64::new(q.re - r.re, q.im + r.im);
                v = div(mul(v, C64::new(q.re + r.re, q.im + r.im)), lower);
                if j != k {
                    let up = C64::new(q.re + r.re, q.im - r.im);
                    v = div(mul(v, up), C64::new(q.re - r.re, q.im - r.im));
                }
            }
            coef.extend([v.re, v.im]);
        }
        exact(&[50.0], p, coef, vec![1.0])
    };
    let one = pairs(1);
    let size = one.s.eval(3e9)[0];
    assert!((size.re * size.re + size.im * size.im - 1.0).abs() < 1e-9);
    assert!(turns(&one.s) < 1.0 && turns(&pairs(6).s) > LONG);
}

/// The two forms of the exact rule's numbers meet at their border.
#[test]
fn small_and_large_steps_agree() {
    for (re, im) in [(-0.5, 0.0), (0.0, 0.5), (-0.3, 0.4), (-0.3, -0.4)] {
        let at = |f: f64| linear_input(C64::new(re * f, im * f));
        let (a, b) = (at(1.0 - 1e-15), at(1.0 + 1e-15));
        for (a, b) in a.iter().zip(&b) {
            assert!((a.re - b.re).abs() < 4e-15 && (a.im - b.im).abs() < 4e-15);
        }
    }
}

/// From its steady state the element stays there, and the error test asks for nothing.
#[test]
fn a_steady_state_stays() {
    let mut net = Net::new(1, vec![(series_rlc(3.0, 5e-9, 2e-12, 50.0), vec![1])]);
    let x0 = net.solve(&dc(), &[(1, 0.02)], &[(1, 0.1)]);
    let s = net.st[0].clone();
    net.st = [s.clone(), s.clone(), s.clone(), s];
    let (mut drift, mut asked) = (0.0f64, f64::INFINITY);
    for k in 0..50 {
        net.rotate();
        let cx = cx(Method::Trap, 1 + u32::from(k > 0), 0.0, 1e-12, 1e-12);
        let x = net.solve(&cx, &[(1, 0.02)], &[(1, 0.1)]);
        assert!(x.iter().all(|v| v.is_finite()));
        drift = fmax(drift, (x[1] - x0[1]).abs());
        let [s0, a, b, c] = &mut net.st;
        let st = States {
            s0,
            hist: [a, b, c],
        };
        let h = net.group.trunc(&cx, &x, &st);
        assert!(!h.is_nan());
        asked = fmin(asked, h);
    }
    assert!(
        drift < 1e-12 && asked > 1e-9,
        "drift {drift:e} V, step {asked:e} s"
    );
}

/// The divided differences: exact for the first power they see, 0 for the ones below.
#[test]
fn differences() {
    for ord in [1u32, 2] {
        let mut cx = step_cx(0.0, 1.0);
        cx.order = ord;
        cx.delta_old[..3].copy_from_slice(&[1.0, 0.5, 3.0]);
        let l = Lte::new(&cx);
        let t = [0.0, -1.0, -1.5, -4.5];
        for n in 0..=ord as i32 + 1 {
            // factor and tolerance: step = trtol tol / h / (factor e), or its root
            let b = PoleBank::new(&[C64::new(-1e-30, 0.0)]);
            let x = t.map(|t: f64| [(0..n).fold(7.0, |v, _| v * t)]);
            let mut e = [0.0];
            b.errors(&l, [&x[0], &x[1], &x[2], &x[3]], &mut e);
            let want = if n == ord as i32 + 1 { 7.0 } else { 0.0 };
            assert!((e[0] - want).abs() < 1e-12, "order {ord}, power {n}: {e:?}");
        }
    }
}

/// The swing of a mode is its amplitude without the steady part `-u / p`.
#[test]
fn swings_have_no_steady_part() {
    let (re, im, u) = (-1e8, 1e9, 2.0);
    let b = PoleBank::new(&[C64::new(-3e7, 0.0), C64::new(re, im)]);
    let q = re * re + im * im;
    let steady = [u / 3e7, -u * re / q, u * im / q];
    let mut out = [0.0; 2];
    b.swings(&steady, u, &mut out);
    assert!(
        out[0] < 1e-15 * steady[0] && out[1] < 1e-15 * steady[2],
        "{out:?}"
    );
    for k in 0..8 {
        let a = 0.7 * f64::from(k);
        let x = [
            steady[0] - 4e-9,
            steady[1] + 5e-9 * fs_libm::cos(a),
            steady[2] + 5e-9 * fs_libm::sin(a),
        ];
        b.swings(&x, u, &mut out);
        assert!((out[0] - 4e-9).abs() < 1e-20 && (out[1] - 5e-9).abs() < 1e-20);
    }
}
