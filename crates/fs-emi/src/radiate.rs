//! Estimate of the field a board radiates through ONE cable or a current loop, and of the voltage
//! a field puts into that cable or loop. An estimate, never a verdict: see [`notes`].
//!
//! # Cable
//! The board (a piece of wire of its length, behind the connector) and the cable are one thin
//! wire, driven at the connector. [`Cable::solve`] finds the current along that wire with the
//! method of moments (R. F. Harrington, Field Computation by Moment Methods, 1968: integral
//! equation of the thin wire in potentials, triangular current functions as test functions too,
//! reduced kernel, static part of the kernel in closed form), over a perfect ground plane by its
//! mirror image. The result is for 1 A at the connector; with the impedance [`Antenna::z`] it
//! serves any source: a voltage V behind Zs drives V / (z + Zs).
//!
//! * Emission, [`Antenna::field`]: the exact fields of the short dipoles the wire is made of, plus
//!   their mirror images; the largest value over the directions around the board, the height scan
//!   of the antenna and both polarisations.
//! * Immunity, [`Antenna::pickup`]: by reciprocity the voltage in series at the connector is the
//!   integral of E . I along the wire for 1 A at the connector. Its source impedance is `z`.
//!
//! The current that radiates is the COMMON-MODE current: the sum over all wires of the cable
//! ([`common_mode`]).
//!
//! # Loop
//! [`Loop`]: the field of a small magnetic dipole, twice for the ground plane, and mu0 A dH/dt the
//! other way, both with the current of a loop that is no longer short. Refused from a third of
//! the wavelength on.
//!
//! # A current without geometry
//! [`probe_field`]: only the current is known (C. R. Paul, Introduction to Electromagnetic
//! Compatibility; H. W. Ott, Electromagnetic Compatibility Engineering). Coarse, with its error
//! ([`probe_error`]).

use crate::standards::cispr16_2_3::ANTENNA_HEIGHT;
use fs_libm::{asinh, cos, exp2, log, log2, log10, sincos, sqrt};
use std::f64::consts::PI;
use std::ops::{Add, Mul, Sub};

/// Speed of light (m/s), exact by definition.
const C0: f64 = 299_792_458.0;
const MU0: f64 = 4e-7 * PI;
const EPS0: f64 = 1.0 / (MU0 * C0 * C0);
/// Impedance of free space (ohm).
const ETA: f64 = MU0 * C0;

/// The method is checked and used in this range (Hz): above it cable ends and connectors decide.
pub const F_MIN: f64 = 30e6;
pub const F_MAX: f64 = 1e9;
/// How far the result moves (dB) when the cable does not lie exactly as described: length 10 %
/// longer or shorter, or 0.3 m of its end hanging down (cables of 0.5 and 1.5 m, 30 MHz to 1 GHz:
/// -6.6 to +5.8 dB). The solution of the described wire itself is within 1 dB.
pub const GEOMETRY_ERROR_DB: f64 = 7.0;

/// The sentences every estimate carries.
pub fn notes() -> Vec<String> {
    vec![
        format!(
            "estimate, no verdict; geometry error about {GEOMETRY_ERROR_DB} dB when length, height and \
             board size are as given"
        ),
        "NOT included: common-mode paths that are not in the deck (stray capacitance of parts, \
         heat sinks, other cables), resonances of the board and of an enclosure"
            .into(),
    ]
}

type V3 = [f64; 3];

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
/// Mirror image in the ground plane z = 0.
fn mirror(a: V3) -> V3 {
    [a[0], a[1], -a[2]]
}

/// A complex number (peak phasor, e^(+jwt)).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Cplx {
    pub re: f64,
    pub im: f64,
}

fn c(re: f64, im: f64) -> Cplx {
    Cplx { re, im }
}

impl Cplx {
    pub fn abs(self) -> f64 {
        fs_libm::hypot(self.re, self.im)
    }
    fn scale(self, k: f64) -> Cplx {
        c(self.re * k, self.im * k)
    }
    fn inv(self) -> Cplx {
        let d = self.re * self.re + self.im * self.im;
        c(self.re / d, -self.im / d)
    }
}
impl Add for Cplx {
    type Output = Cplx;
    fn add(self, o: Cplx) -> Cplx {
        c(self.re + o.re, self.im + o.im)
    }
}
impl Sub for Cplx {
    type Output = Cplx;
    fn sub(self, o: Cplx) -> Cplx {
        c(self.re - o.re, self.im - o.im)
    }
}
impl Mul for Cplx {
    type Output = Cplx;
    fn mul(self, o: Cplx) -> Cplx {
        c(
            self.re * o.re - self.im * o.im,
            self.re * o.im + self.im * o.re,
        )
    }
}

/// Gauss-Legendre points and weights on 0..1, four points.
const GX: [f64; 4] = [
    0.069_431_844_202_973_71,
    0.330_009_478_207_571_87,
    0.669_990_521_792_428_1,
    0.930_568_155_797_026_3,
];
const GW: [f64; 4] = [
    0.173_927_422_568_726_93,
    0.326_072_577_431_273_07,
    0.326_072_577_431_273_07,
    0.173_927_422_568_726_93,
];

/// One straight piece of the wire: start, direction, length.
#[derive(Clone, Copy, Debug)]
struct Seg {
    p: V3,
    t: V3,
    len: f64,
}

impl Seg {
    fn at(&self, u: f64) -> V3 {
        let s = u * self.len;
        [
            self.p[0] + s * self.t[0],
            self.p[1] + s * self.t[1],
            self.p[2] + s * self.t[2],
        ]
    }
}

/// A thin wire through `nodes`; the current is linear between nodes and 0 at both ends, except at
/// a last node that stands on the plane.
struct Wire {
    segs: Vec<Seg>,
    a: f64,
    /// The last node is on the ground plane and carries current.
    grounded: bool,
}

impl Wire {
    fn new(nodes: &[V3], a: f64, grounded: bool) -> Wire {
        let segs = nodes
            .windows(2)
            .map(|w| {
                let d = sub(w[1], w[0]);
                let len = sqrt(dot(d, d));
                Seg {
                    p: w[0],
                    t: [d[0] / len, d[1] / len, d[2] / len],
                    len,
                }
            })
            .collect();
        Wire { segs, a, grounded }
    }

    /// Number of unknown node currents: node k is unknown k - 1.
    fn unknowns(&self) -> usize {
        self.segs.len() - 1 + usize::from(self.grounded)
    }

    /// The unknowns at the start and the end of segment s.
    fn ends(&self, s: usize) -> [Option<usize>; 2] {
        [s.checked_sub(1), (s < self.unknowns()).then_some(s)]
    }

    /// Integral of e^(-jkR) / R over the source segment `src` (as seen from the test segment
    /// `m`, averaged over it, times its length): the singular part in closed form.
    fn psi(&self, m: &Seg, src: &Seg, k: f64) -> Cplx {
        let mut sum = Cplx::default();
        for g in 0..4 {
            let r = sub(m.at(GX[g]), src.p);
            let u = dot(r, src.t);
            let d2 = dot(r, r) - u * u;
            let rho2 = (if d2 > 0.0 { d2 } else { 0.0 }) + self.a * self.a;
            let rho = sqrt(rho2);
            let mut v = c(asinh(u / rho) - asinh((u - src.len) / rho), 0.0);
            for h in 0..4 {
                let x = u - GX[h] * src.len;
                let rr = sqrt(x * x + rho2);
                let (s, co) = sincos(k * rr);
                let w = GW[h] * src.len / rr;
                v = v + c((co - 1.0) * w, -s * w);
            }
            sum = sum + v.scale(GW[g]);
        }
        sum.scale(m.len)
    }

    /// Currents of the nodes for 1 V at node `feed`, with `load` ohm in the last (grounded) node.
    fn solve(&self, f: f64, feed: usize, load: f64, plane: bool) -> Vec<Cplx> {
        let w = 2.0 * PI * f;
        let k = w / C0;
        let n = self.unknowns();
        let mut z = vec![Cplx::default(); n * n];
        let vector = w * MU0 / (4.0 * PI);
        let scalar = 1.0 / (w * EPS0 * 4.0 * PI);
        for (i, m) in self.segs.iter().enumerate() {
            for (j, s) in self.segs.iter().enumerate() {
                let p = self.psi(m, s, k);
                // vector part (mean of the two node currents) and charge part (their difference)
                let mut a = p.scale(vector * dot(m.t, s.t) * 0.25);
                let mut q = p.scale(scalar / (m.len * s.len));
                if plane {
                    let im = Seg {
                        p: mirror(s.p),
                        t: mirror(s.t),
                        len: s.len,
                    };
                    let p = self.psi(m, &im, k);
                    a = a - p.scale(vector * dot(m.t, im.t) * 0.25);
                    q = q - p.scale(scalar / (m.len * s.len));
                }
                // j (a -+ q): the signs of the charge part follow from the slope at each end
                let (same, other) = (a - q, a + q);
                for (ei, u) in self.ends(i).into_iter().enumerate() {
                    for (ej, v) in self.ends(j).into_iter().enumerate() {
                        if let (Some(u), Some(v)) = (u, v) {
                            let x = if ei == ej { same } else { other };
                            let e = &mut z[u * n + v];
                            *e = *e + c(-x.im, x.re);
                        }
                    }
                }
            }
        }
        if self.grounded {
            z[n * n - 1].re += load;
        }
        let mut b = vec![Cplx::default(); n];
        b[feed - 1] = c(1.0, 0.0);
        lu_solve(&mut z, &mut b);
        b
    }

    /// The dipole moments: (point, direction, current x length) at the Gauss points of each
    /// segment.
    fn dipoles<'a>(&'a self, i: &'a [Cplx]) -> impl Iterator<Item = (V3, V3, Cplx)> + 'a {
        self.segs.iter().enumerate().flat_map(move |(s, seg)| {
            let [i0, i1] = self.ends(s).map(|u| u.map_or(Cplx::default(), |u| i[u]));
            (0..4).map(move |g| {
                let cur = i0.scale(1.0 - GX[g]) + i1.scale(GX[g]);
                (seg.at(GX[g]), seg.t, cur.scale(GW[g] * seg.len))
            })
        })
    }

    /// Electric field at `o` in free space.
    fn efield(&self, i: &[Cplx], f: f64, o: V3) -> [Cplx; 3] {
        let w = 2.0 * PI * f;
        let k = w / C0;
        let mut e = [Cplx::default(); 3];
        for (p, t, m) in self.dipoles(i) {
            let r = sub(o, p);
            let d = sqrt(dot(r, r));
            let n = [r[0] / d, r[1] / d, r[2] / d];
            let tn = dot(n, t);
            let (s, co) = sincos(k * d);
            // -j w mu / (4 pi) e^(-jkd) / d * m
            let g = c(-s, -co).scale(w * MU0 / (4.0 * PI * d)) * m;
            // q + q^2 with q = 1 / (j k d)
            let x = 1.0 / (k * d);
            let near = g * c(-x * x, -x);
            for a in 0..3 {
                e[a] = e[a] + g.scale(t[a] - n[a] * tn) + near.scale(t[a] - 3.0 * n[a] * tn);
            }
        }
        e
    }
}

/// Solves z x = b (row-major, in place) by elimination with row pivoting.
fn lu_solve(z: &mut [Cplx], b: &mut [Cplx]) {
    let n = b.len();
    let size = |x: Cplx| x.re * x.re + x.im * x.im;
    for k in 0..n {
        let mut p = k;
        for r in k + 1..n {
            if size(z[r * n + k]) > size(z[p * n + k]) {
                p = r;
            }
        }
        if p != k {
            for j in k..n {
                z.swap(k * n + j, p * n + j);
            }
            b.swap(k, p);
        }
        let inv = z[k * n + k].inv();
        let (top, rest) = z.split_at_mut((k + 1) * n);
        let pivot = &top[k * n + k + 1..];
        for (r, row) in rest.chunks_exact_mut(n).enumerate() {
            let l = row[k] * inv;
            for (x, y) in row[k + 1..].iter_mut().zip(pivot) {
                *x = *x - l * *y;
            }
            b[k + 1 + r] = b[k + 1 + r] - l * b[k];
        }
    }
    for k in (0..n).rev() {
        let mut s = b[k];
        for j in k + 1..n {
            s = s - z[k * n + j] * b[j];
        }
        b[k] = s * z[k * n + k].inv();
    }
}

/// What is at the far end of the cable.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FarEnd {
    /// Nothing, or something small that floats.
    Open,
    /// Connected to the ground plane through so many ohm (0: directly).
    Ground(f64),
}

/// Where the cable is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    /// Over a conducting floor (emission test site).
    GroundPlane,
    /// No reflection from the floor (absorber chamber).
    FreeSpace,
}

/// A board with one cable: the board and the cable's level part in a line at `height`, then the
/// last `drop` metres straight down. All lengths in m.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cable {
    /// Length of the board behind the connector. It decides the result at low frequencies: twice
    /// as long is up to 8 dB more.
    pub board: f64,
    /// Whole length of the cable, with `drop`.
    pub length: f64,
    pub height: f64,
    pub drop: f64,
    /// Radius of the cable (the shield, or the bundle), at most 5 mm; it matters little (3 mm
    /// instead of 1 mm: up to 3 dB more), so 5 mm serves for thicker ones.
    pub radius: f64,
    pub end: FarEnd,
}

/// Longest cable the solver was compared for.
const MAX_LENGTH: f64 = 3.0;

impl Cable {
    /// Refuses what cannot be meant or was never checked, by name.
    pub fn check(&self, site: Site) -> Result<(), String> {
        for (name, v, lo, hi) in [
            ("board length", self.board, 0.02, 1.0),
            ("cable length", self.length, 0.1, MAX_LENGTH),
            ("cable height", self.height, 0.05, 3.0),
            ("cable radius", self.radius, 1e-4, 0.005),
        ] {
            if !(lo..=hi).contains(&v) {
                return Err(format!("{name} = {v} m is not in {lo} to {hi} m"));
            }
        }
        if !(self.drop >= 0.0 && self.drop <= self.length && self.drop <= self.height) {
            return Err(format!(
                "vertical part of the cable = {} m is longer than the cable or its height",
                self.drop
            ));
        }
        match self.end {
            FarEnd::Open if self.drop > 0.0 && self.height - self.drop < 0.01 => Err(
                "an open cable end must be at least 1 cm above the ground plane (or is it grounded?)"
                    .into(),
            ),
            FarEnd::Ground(_) if site == Site::FreeSpace => {
                Err("a grounded cable end needs a ground plane".into())
            }
            FarEnd::Ground(r) if !(r.is_finite() && r >= 0.0) => {
                Err(format!("load at the far end = {r} ohm"))
            }
            FarEnd::Ground(_) if self.drop != self.height => Err(
                "a grounded cable end must reach the plane: vertical part = height".into(),
            ),
            _ if self.board < 9.0 * self.radius => Err(format!(
                "board length = {} m is too short for a cable of {} m radius",
                self.board, self.radius
            )),
            _ => Ok(()),
        }
    }

    /// Capacitance (F) that the solver's board has against its surroundings while it is short
    /// against the wavelength: half of a short dipole, 2 pi eps0 b / (ln(b / a) - 1). A run that
    /// gives the voltage for [`Known::Voltage`] needs this one between board and ground plane, not
    /// that of another set-up: a stray capacitance drives the board against it.
    pub fn board_capacitance(&self) -> f64 {
        2.0 * PI * EPS0 * self.board / (log(self.board / self.radius) - 1.0)
    }

    /// The nodes of the wire for `f` and the node of the connector.
    fn nodes(&self, f: f64) -> (Vec<V3>, usize) {
        // 40 pieces per wavelength, at least 8 on each straight part: within 0.7 dB of a mesh of
        // 8 mm up to 1 GHz. But never shorter than three radii: the kernel takes the current to
        // the axis, and shorter pieces turn into nonsense (10 mm radius at 1 GHz: 8 dB too low).
        let thick = 3.0 * self.radius;
        let step = C0 / f / 40.0;
        let far = self.board + self.length - self.drop;
        let corners = [
            [0.0, 0.0, self.height],
            [self.board, 0.0, self.height],
            [far, 0.0, self.height],
            [far, 0.0, self.height - self.drop],
        ];
        let (mut nodes, mut feed) = (vec![corners[0]], 0);
        for w in corners.windows(2) {
            let d = sub(w[1], w[0]);
            let len = sqrt(dot(d, d));
            if len > 0.0 {
                let fine = (len / step).ceil();
                let fine = if fine > 8.0 { fine } else { 8.0 };
                let most = (len / thick).floor();
                let n = if fine < most { fine } else { most };
                let n = if n > 1.0 { n as usize } else { 1 };
                for i in 1..n {
                    let u = i as f64 / n as f64;
                    nodes.push([w[0][0] + u * d[0], 0.0, w[0][2] + u * d[2]]);
                }
                nodes.push(w[1]);
            }
            if feed == 0 {
                feed = nodes.len() - 1;
            }
        }
        (nodes, feed)
    }

    /// The current along the cable at frequency `f` (Hz) for 1 A at the connector.
    pub fn solve(&self, f: f64, site: Site) -> Result<Antenna, String> {
        self.check(site)?;
        in_range(f)?;
        let (nodes, feed) = self.nodes(f);
        let load = match self.end {
            FarEnd::Open => None,
            FarEnd::Ground(r) => Some(r),
        };
        let wire = Wire::new(&nodes, self.radius, load.is_some());
        Antenna::new(wire, f, feed, load.unwrap_or(0.0), site)
    }
}

fn in_range(f: f64) -> Result<(), String> {
    if (F_MIN..=F_MAX).contains(&f) {
        Ok(())
    } else {
        Err(format!(
            "no radiated estimate at {}: only from 30 MHz to 1 GHz",
            crate::analyze::eng_fmt(f, "Hz")
        ))
    }
}

/// A plane wave of 1 V/m that travels horizontally.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wave {
    /// Direction it comes from, degrees from the direction of the cable.
    pub azimuth: f64,
    /// Electric field vertical (else horizontal).
    pub vertical: bool,
}

/// The solved wire at one frequency.
pub struct Antenna {
    pub f: f64,
    /// Impedance between board and cable at the connector (ohm).
    pub z: Cplx,
    wire: Wire,
    /// Node currents for 1 A at the connector.
    i: Vec<Cplx>,
    site: Site,
}

impl Antenna {
    fn new(wire: Wire, f: f64, feed: usize, load: f64, site: Site) -> Result<Antenna, String> {
        let mut i = wire.solve(f, feed, load, site == Site::GroundPlane);
        let z = i[feed - 1].inv();
        for x in &mut i {
            *x = *x * z;
        }
        if !(z.re.is_finite() && z.im.is_finite() && z.re > 0.0) {
            // a passive wire cannot give energy: the equations did not solve
            return Err(format!(
                "the cable could not be solved at {f:e} Hz (impedance {} {:+}j ohm)",
                z.re, z.im
            ));
        }
        Ok(Antenna {
            f,
            z,
            wire,
            i,
            site,
        })
    }

    /// Current at the connector (A) for 1 V behind `zs` ohm.
    pub fn current_per_volt(&self, zs: Cplx) -> f64 {
        1.0 / (self.z + zs).abs()
    }

    /// The largest current along the wire (A) for 1 A at the connector.
    pub fn largest_current(&self) -> f64 {
        let mut m = 0.0;
        for x in &self.i {
            if x.abs() > m {
                m = x.abs();
            }
        }
        m
    }

    /// Electric field (V/m, peak phasors) at a point, for 1 A at the connector; without the
    /// reflection of a ground plane.
    #[cfg(test)]
    pub(crate) fn efield_at(&self, o: V3) -> [Cplx; 3] {
        self.wire.efield(&self.i, self.f, o)
    }

    /// The antenna goes around board and cable, not around the board alone: a long cable would come
    /// up to it. Place of the middle along the cable and radius of the circle that is
    /// `distance` outside the one around the set-up.
    pub(crate) fn circle(&self, distance: f64) -> (f64, f64) {
        let mut far = 0.0;
        for s in &self.wire.segs {
            for x in [s.p[0], s.p[0] + s.t[0] * s.len] {
                far = if x > far { x } else { far };
            }
        }
        (0.5 * far, distance + 0.5 * far)
    }

    /// Largest field (V/m) for 1 A at the connector, `distance` m from the edge of the set-up
    /// ([`Antenna::circle`]): over the directions, both polarisations and, over a ground plane, the
    /// height scan of the antenna.
    pub fn field(&self, distance: f64) -> f64 {
        let on = self.circle(distance);
        // steps of 7.5 degrees and (1 to 4 m) 25 cm, then closer around the best point of each
        // polarisation: narrow lobes of long cables near 1 GHz lie between the steps
        let (turns, lifts) = (24.0, 12.0);
        let mut best = [(0.0, 0.0, 0.0); 2];
        for t in 0..=24 {
            for l in 0..=12 {
                let at = (t as f64 / turns, l as f64 / lifts);
                for (b, v) in best.iter_mut().zip(self.field_on(on, at)) {
                    if v > b.0 {
                        *b = (v, at.0, at.1);
                    }
                }
            }
        }
        for (pol, b) in best.iter_mut().enumerate() {
            let (mut dt, mut dl) = (1.0 / turns, 1.0 / lifts);
            for _ in 0..3 {
                (dt, dl) = (0.5 * dt, 0.5 * dl);
                let (_, t, l) = *b;
                for (x, y) in [-1.0, 0.0, 1.0]
                    .into_iter()
                    .flat_map(|x| [-1.0, 0.0, 1.0].map(|y| (t + x * dt, l + y * dl)))
                {
                    if (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) {
                        let v = self.field_on(on, (x, y))[pol];
                        if v > b.0 {
                            *b = (v, x, y);
                        }
                    }
                }
            }
        }
        if best[0].0 > best[1].0 {
            best[0].0
        } else {
            best[1].0
        }
    }

    /// [`Antenna::field_on`] a circle around the end of the board, as the stored results of the
    /// separate program have it.
    #[cfg(test)]
    pub(crate) fn field_at(&self, distance: f64, at: (f64, f64)) -> [f64; 2] {
        self.field_on((0.0, distance), at)
    }

    /// Vertical and horizontal field on a circle (place of its middle along the cable, radius):
    /// `at` = part of the half circle and part of the height scan, both 0..1.
    pub(crate) fn field_on(&self, (x, r): (f64, f64), at: (f64, f64)) -> [f64; 2] {
        let (lo, hi) = ANTENNA_HEIGHT;
        let (s, co) = sincos(PI * at.0);
        let h = match self.site {
            Site::GroundPlane => lo + (hi - lo) * at.1,
            // no plane, no scan: at the height of the board
            Site::FreeSpace => self.wire.segs[0].p[2],
        };
        let o = [x + r * co, r * s, h];
        let mut e = self.wire.efield(&self.i, self.f, o);
        if self.site == Site::GroundPlane {
            let m = self.wire.efield(&self.i, self.f, mirror(o));
            e = [e[0] - m[0], e[1] - m[1], e[2] + m[2]];
        }
        [e[2].abs(), (e[1].scale(co) - e[0].scale(s)).abs()]
    }

    /// Voltage in series at the connector (V) for a wave of 1 V/m, with source impedance `z`. A
    /// ground plane reflects the wave, which comes along it: twice the vertical field, and no
    /// horizontal one, as [`Antenna::field_on`] has it the other way round.
    pub fn pickup(&self, w: Wave) -> Cplx {
        let k = 2.0 * PI * self.f / C0;
        let (s, co) = sincos(w.azimuth * PI / 180.0);
        let e = if w.vertical {
            [0.0, 0.0, 1.0]
        } else {
            [-s, co, 0.0]
        };
        let mut sum = Cplx::default();
        for (p, t, m) in self.wire.dipoles(&self.i) {
            // it comes from (cos, sin): the phase leads on that side
            let (ps, pc) = sincos(k * (p[0] * co + p[1] * s));
            sum = sum + m * c(pc, ps).scale(dot(e, t));
        }
        match (self.site, w.vertical) {
            (Site::FreeSpace, _) => sum,
            (Site::GroundPlane, true) => sum.scale(2.0),
            (Site::GroundPlane, false) => Cplx::default(),
        }
    }

    /// The largest [`Antenna::pickup`] over the directions (steps of 2.5 degrees over the half
    /// circle, the other half is the same by symmetry) and both polarisations.
    pub fn worst_pickup(&self) -> (f64, Wave) {
        let mut best = (
            0.0,
            Wave {
                azimuth: 0.0,
                vertical: true,
            },
        );
        for azimuth in (0..=72).map(|k| 2.5 * k as f64) {
            for vertical in [true, false] {
                let w = Wave { azimuth, vertical };
                let v = self.pickup(w).abs();
                if v > best.0 {
                    best = (v, w);
                }
            }
        }
        best
    }
}

/// A factor over frequency in dB, linear in between over the logarithm of the frequency.
#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    pub f: Vec<f64>,
    pub db: Vec<f64>,
}

impl Curve {
    /// `factor(f)` on a grid of `lo..hi` with steps of at most `ratio` (e.g. 1.02).
    pub fn sample(
        lo: f64,
        hi: f64,
        ratio: f64,
        mut factor: impl FnMut(f64) -> Result<f64, String>,
    ) -> Result<Curve, String> {
        if !(lo > 0.0 && hi > lo && ratio > 1.0) {
            return Err(format!("frequency range {lo:e} to {hi:e} Hz"));
        }
        let octaves = log2(hi / lo);
        let n = (octaves / log2(ratio)).ceil() as usize;
        let n = if n > 1 { n } else { 1 };
        let (mut f, mut db) = (vec![], vec![]);
        for i in 0..=n {
            let x = match i {
                0 => lo,
                i if i == n => hi,
                i => lo * exp2(octaves * (i as f64 / n as f64)),
            };
            f.push(x);
            db.push(20.0 * log10(factor(x)?));
        }
        Ok(Curve { f, db })
    }

    /// The factor in dB at `f`; `None` outside the sampled range.
    pub fn at(&self, f: f64) -> Option<f64> {
        let n = self.f.len();
        if !(f >= self.f[0] && f <= self.f[n - 1]) {
            return None;
        }
        let i = self.f.partition_point(|&x| x <= f).clamp(1, n - 1);
        let u = log2(f / self.f[i - 1]) / log2(self.f[i] / self.f[i - 1]);
        Some(self.db[i - 1] + u * (self.db[i] - self.db[i - 1]))
    }

    /// [`Curve::at`], but `None` between two points more than [`HOLE`] apart, too.
    pub fn near(&self, f: f64) -> Option<f64> {
        // 0.03 GHz of a file may not be 30 MHz to the last bit
        let end = |x: f64| ((f - x).abs() < 1e-9 * x).then_some(x);
        let f = (end(self.f[0]).or(end(self.f[self.f.len() - 1]))).unwrap_or(f);
        let i = (self.f.partition_point(|&x| x <= f)).clamp(1, self.f.len() - 1);
        (self.f[i] <= HOLE * self.f[i - 1]).then(|| self.at(f))?
    }

    /// Where [`Curve::near`] has no value from `lo` to `hi`.
    pub fn holes(&self, lo: f64, hi: f64) -> Vec<(f64, f64)> {
        let inside = (self.f.windows(2).map(|w| (w[0], w[1]))).filter(|w| w.1 > HOLE * w.0);
        ([(lo, self.f[0])].into_iter().chain(inside))
            .chain([(self.f[self.f.len() - 1], hi)])
            .map(|(a, b)| (if a > lo { a } else { lo }, if b < hi { b } else { hi }))
            .filter(|(a, b)| *a < b * (1.0 - 1e-9))
            .collect()
    }
}

/// Points of a curve further apart than this are not joined: across a resonance of quality 5 a
/// straight line is then at most 0.9 dB off, with 1.2 it would be 2.6 dB.
const HOLE: f64 = 1.1;

/// Which quantity of the run at the connector is known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Known {
    /// The open voltage between board and cable, with the board's impedance behind it: the
    /// cable's own impedance is then taken from the solution. The better choice.
    Voltage { zs: Cplx },
    /// The common-mode current itself. Right only when the run already had the cable's impedance
    /// at the connector.
    Current,
}

/// Emission of a cable: dB from the known quantity at the connector (V or A) to the field (V/m)
/// at `distance` m, over `lo..hi` Hz. A receiver reading in dBuV (dBuA) plus this is dBuV/m.
pub fn emission_curve(
    cable: &Cable,
    known: Known,
    distance: f64,
    lo: f64,
    hi: f64,
) -> Result<Curve, String> {
    if !(1.0..=30.0).contains(&distance) {
        return Err(format!("distance = {distance} m is not in 1 to 30 m"));
    }
    Curve::sample(lo, hi, GRID, |f| {
        let a = cable.solve(f, Site::GroundPlane)?;
        let current = match known {
            Known::Voltage { zs } => a.current_per_volt(zs),
            Known::Current => 1.0,
        };
        Ok(current * a.field(distance))
    })
}

/// Step of the frequency grid of a curve: interpolating between its points costs less than
/// 0.3 dB, also at the resonances of the cable.
const GRID: f64 = 1.02;

/// The sum of the wire currents of a cable: the common-mode current (A). `Err` when there is
/// none: a deck without a path from the board to the ground plane has nothing to radiate, and
/// that is a gap in the deck, not a field of zero.
pub fn common_mode(wires: &[&[f64]]) -> Result<Vec<f64>, String> {
    let n = wires.first().map_or(0, |w| w.len());
    if n == 0 || wires.iter().any(|w| w.len() != n) {
        return Err("the cable has no wires or their currents differ in length".into());
    }
    if wires.iter().any(|w| w.iter().any(|v| !v.is_finite())) {
        return Err("a current of the cable's wires is not finite".into());
    }
    let sum: Vec<f64> = (0..n).map(|i| wires.iter().map(|w| w[i]).sum()).collect();
    let largest = |x: &[f64], m: f64| {
        x.iter()
            .fold(m, |m, v| if v.abs() > m { v.abs() } else { m })
    };
    let one = wires.iter().fold(0.0, |m, w| largest(w, m));
    // what rounding leaves of currents that cancel
    if largest(&sum, 0.0) <= 1e-12 * one {
        return Err(
            "no common-mode path: the currents of the cable's wires add up to zero (tie the board \
             to the ground plane, [board] plane)"
                .into(),
        );
    }
    Ok(sum)
}

/// A current loop on the board.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loop {
    /// m^2; over a plane: length x height of the trace.
    pub area: f64,
    /// Length once around (m). `None`: that of a circle of this area, the shortest possible.
    pub around: Option<f64>,
}

impl Loop {
    /// The largest current in the loop for 1 A at its source: the loop is a line that is shorted
    /// half way round, so the current grows as 1 / cos(pi around / lambda). Without this the
    /// result is 2 dB too low at a fifth of the wavelength and 7 dB at a third; with it the solver
    /// is met within 1 dB up to a third, and beyond that there is no estimate.
    fn swell(&self, f: f64) -> Result<f64, String> {
        in_range(f)?;
        let circle = 2.0 * sqrt(PI * self.area);
        let around = self.around.unwrap_or(circle);
        if !(self.area > 0.0 && self.area.is_finite() && around.is_finite()) {
            return Err(format!("loop area = {} m2", self.area));
        }
        if around < circle * (1.0 - 1e-9) {
            return Err(format!(
                "a loop of {} m2 is at least {circle:.3} m around, not {around} m",
                self.area
            ));
        }
        let turns = around * f / C0;
        if turns > 1.0 / 3.0 {
            return Err(format!(
                "the loop is {around:.3} m around, more than a third of the wavelength at {}: \
                 no estimate there",
                crate::analyze::eng_fmt(f, "Hz")
            ));
        }
        Ok(1.0 / cos(PI * turns))
    }

    /// Field (V/m) at `distance` m for 1 A at the source of the loop, in the worst direction and
    /// with the reflection of the ground plane in phase (factor 2).
    pub fn field(&self, f: f64, distance: f64) -> Result<f64, String> {
        let swell = self.swell(f)?;
        if !(1.0..=30.0).contains(&distance) {
            return Err(format!("distance = {distance} m is not in 1 to 30 m"));
        }
        let kd = 2.0 * PI * f / C0 * distance;
        // near field of the magnetic dipole
        let near = sqrt(1.0 + 1.0 / (kd * kd));
        Ok(2.0 * loop_far_field(f, self.area, distance) * near * swell)
    }

    /// Voltage (V) in series with the source of the loop for a wave of 1 V/m in the worst
    /// direction (reciprocal to [`Loop::field`], so with the same factor).
    pub fn pickup(&self, f: f64) -> Result<f64, String> {
        Ok(2.0 * PI * f / C0 * self.area * self.swell(f)?)
    }
}

/// Far field (V/m) of 1 A in a small loop of `area` m^2 in free space: eta k^2 A / (4 pi d),
/// the 1.316e-14 f^2 A / d of the textbooks.
pub fn loop_far_field(f: f64, area: f64, distance: f64) -> f64 {
    let k = 2.0 * PI * f / C0;
    ETA * k * k * area / (4.0 * PI * distance)
}

/// Field (V/m) at `distance` m over a ground plane from the largest common-mode current (1 A)
/// on a cable of `length` m of unknown position: a short dipole of constant current, at most a
/// half-wave dipole, twice for the ground plane.
pub fn probe_field(f: f64, length: f64, distance: f64) -> Result<f64, String> {
    in_range(f)?;
    if !(length > 0.0 && length.is_finite() && distance > 0.0 && distance.is_finite()) {
        return Err(format!("cable length {length} m, distance {distance} m"));
    }
    let short = ETA * length * f / (2.0 * C0 * distance);
    let half_wave = 60.0 / distance;
    Ok(2.0 * if short < half_wave { short } else { half_wave })
}

/// How far [`probe_field`] is from the solver (dB, lowest and highest; open cables of 0.5 to 2 m
/// at 3 and 10 m, 2.5 % frequency steps): mostly too high below 300 MHz, but not always.
pub fn probe_error(f: f64) -> (f64, f64) {
    if f <= 300e6 {
        (-3.0, 23.0)
    } else {
        (-9.0, 3.5)
    }
}
