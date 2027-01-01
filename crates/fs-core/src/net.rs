//! Network parameters in `.ac`: S from port solves, Z, Y, H, input
//! impedances and stability factors from S (fs-sparam).
//!
//! The **reference system** of a network is the deck's small-signal matrix with every port
//! terminated in exactly its reference impedance `R_i` and all excitations off: the resistor of a
//! port (`Rser=` of a source, or the resistor itself) gets the conductance `1/R_i` in place of its
//! own, a source without one gets `R_i` in series (V) or in parallel (I, node pair). Driving port
//! `q` with 1 V behind `R_q`, the definition of the power waves (Kurokawa 1965; fs-sparam) gives
//!
//! `S_pq = 2 V_p sqrt(R_q / R_p) - (p == q)`,
//!
//! `V_p` the port voltage: one factorization per frequency and one solve per port, and no
//! division, so S exists whenever the terminated network has a solution. The deck's own columns
//! come from its own matrix and factorization ([`AcSys::Circuit`]), untouched.
//!
//! **Noise** (`noise=1`, two ports). One adjoint solve per port `p` on the same factors,
//! `Y^T z_p = e_p` with the port voltage's selector `e_p`: a unit current entering at unknown `a`
//! and leaving at `b` moves `V_p` by `z_p[a] - z_p[b]`. At a port that ends in its reference
//! resistance the outgoing wave is `b_p = V_p / sqrt(R_p)`, so with the sources of `.noise`
//! ([`crate::noise::list_sources`], uncorrelated, densities `s_k`) the noise waves have
//!
//! `C_pq = <b_p conj(b_q)> = sum_k (z_p[a] - z_p[b]) conj(z_q[a] - z_q[b]) s_k / sqrt(R_p R_q)`
//!
//! in W/Hz. Elements with correlated sources of their own (lossy lines, S-parameter blocks) add
//! their `z_p^T <e e^H> z_q^*` ([`crate::noise::correlated`]). The resistors that are the ports' own terminations are left out: they belong to the
//! source and the load. Noise figure and noise parameters follow from S and C
//! ([`fs_sparam::noise`]).

use fs_dev::api::noise::tri;
use fs_ir::output::{RowFlags, RowMeta, RowSink};
use fs_ir::{NetPortKind, NetQty, NetSpec};
use fs_lu::{C64, GcSys, MultiRhs, Scalar};
use fs_sparam::{convert, noise, twoport};

use crate::ac::fold_slots;
use crate::engine::{AcBufs, AcSys, Engine, IterOut};
use crate::noise::{Listed, correlated, list_sources};
use crate::plan::{Plan, Target, class_rank};
use crate::sim::SimError;

/// Matrix positions (0-based unknowns, ground left out) that `n`'s terminations need; the plan
/// adds them to the pattern.
pub(crate) fn pattern(c: &fs_ir::Circuit, out: &mut Vec<(u32, u32)>) {
    for p in c.nets.iter().flat_map(|n| &n.ports) {
        if p.kind == NetPortKind::Vsource && p.rser.is_none() {
            let br = p.elem.and_then(|e| c.instances[e as usize].branch);
            out.extend(br.map(|b| (b - 1, b - 1)));
        } else if p.kind != NetPortKind::Vsource {
            for (r, col, _) in conductance(p.plus, p.minus) {
                out.push((r - 1, col - 1));
            }
        }
    }
}

/// The matrix cells of a conductance between two unknowns, with their signs.
fn conductance(a: u32, b: u32) -> impl Iterator<Item = (u32, u32, f64)> {
    [(a, a, 1.0), (a, b, -1.0), (b, a, -1.0), (b, b, 1.0)]
        .into_iter()
        .filter(move |&(r, c, _)| r != 0 && c != 0 && a != b)
}

/// One network: its reference system and what to write.
struct Net {
    /// The element named in messages.
    inst: u32,
    gc: GcSys,
    /// Port nodes and reference impedances.
    nodes: Vec<(u32, u32)>,
    r: Vec<f64>,
    /// `sqrt(R_q / R_p)`, row p, column q.
    rho: Vec<f64>,
    /// The right-hand side per driven port (unknown u at index u - 1).
    rhs: Vec<Vec<C64>>,
    noise: Option<NetNoise>,
    cols: Vec<NetQty>,
    /// Frequencies without the matrix (or factor): Z, Y, H, input quantities, stability, noise.
    missing: [u64; 6],
}

/// The noise of a network: what its adjoint solves and the sum over the sources need.
struct NetNoise {
    /// The right-hand side per port: the selector of its voltage.
    adj: Vec<Vec<C64>>,
    /// Indices into the listed sources, the ports' own terminations left out.
    src: Vec<usize>,
}

/// Whether a column needs the noise waves.
fn is_noise(c: &NetQty) -> bool {
    use NetQty::*;
    matches!(c, Nf | NfMin | Rn | Gopt)
}

impl NetNoise {
    fn new(p: &Plan, spec: &NetSpec, listed: &[Listed]) -> NetNoise {
        let own: Vec<u32> = (spec.ports.iter())
            .filter_map(|q| match q.kind {
                NetPortKind::Resistor => q.elem,
                _ => q.rser,
            })
            .collect();
        let inst = |s: &Listed| p.groups[s.gi].noise_names.get(s.k).map(|n| n.0);
        NetNoise {
            adj: (spec.ports.iter())
                .map(|q| {
                    let mut e = vec![C64::ZERO; p.n];
                    for (u, v) in [(q.plus, 1.0), (q.minus, -1.0)] {
                        if u != 0 {
                            e[u as usize - 1].re += v;
                        }
                    }
                    e
                })
                .collect(),
            src: (0..listed.len())
                .filter(|&i| !inst(&listed[i]).is_some_and(|n| own.contains(&n)))
                .collect(),
        }
    }

    /// The correlation matrix of the noise waves at `f` (row by row, W/Hz) from the adjoint
    /// solutions `z(p)`. The sums run in the order of the source list, then over the correlated
    /// sources of the frequency-dependent groups (`fdep`: there are such groups, at `f` now).
    fn waves<'z, E: Engine>(
        &self,
        (plan, e, fdep): (&Plan, &mut E, bool),
        listed: &[Listed],
        z: impl Fn(usize) -> &'z [C64],
        r: &[f64],
        f: f64,
    ) -> Result<Vec<C64>, SimError> {
        let n = r.len();
        let zs: Vec<&[C64]> = (0..n).map(z).collect();
        let mut c = vec![C64::ZERO; n * n];
        let mut d = vec![C64::ZERO; n];
        for s in self.src.iter().map(|&i| &listed[i]) {
            let psd = s.psd.at(f);
            if !s.ok || psd.is_nan() || psd < 0.0 {
                return Err(s.invalid(f));
            }
            for (d, z) in d.iter_mut().zip(&zs) {
                let at = |u: usize| if u == 0 { C64::ZERO } else { z[u - 1] };
                *d = at(s.a).sub(at(s.b));
            }
            for p in 0..n {
                for q in 0..=p {
                    let (x, y, c) = (d[p], d[q], &mut c[p * n + q]);
                    c.re += (x.re * y.re + x.im * y.im) * psd;
                    c.im += (x.im * y.re - x.re * y.im) * psd;
                }
            }
        }
        if fdep {
            let by_unknown: Vec<Vec<C64>> = (zs.iter())
                .map(|z| {
                    std::iter::once(C64::ZERO)
                        .chain(z.iter().copied())
                        .collect()
                })
                .collect();
            let by_unknown: Vec<&[C64]> = by_unknown.iter().map(Vec::as_slice).collect();
            let bad = correlated(plan, e, &by_unknown, f, |_, _, add| {
                for p in 0..n {
                    for q in 0..=p {
                        let (v, c) = (add[tri(p, q)], &mut c[p * n + q]);
                        c.re += v.re;
                        c.im += v.im;
                    }
                }
            });
            if let Some(err) = bad {
                return Err(err);
            }
        }
        for p in 0..n {
            for q in 0..=p {
                let k = if p == q { r[p] } else { (r[p] * r[q]).sqrt() };
                let v = C64::new(c[p * n + q].re / k, c[p * n + q].im / k);
                if !(v.re.is_finite() && v.im.is_finite()) {
                    return Err(SimError::OpFailed {
                        reason: format!("non-finite noise density of a network at {f:e} Hz (G1)"),
                    });
                }
                c[p * n + q] = v;
                if p != q {
                    c[q * n + p] = C64::new(v.re, -v.im);
                }
            }
        }
        Ok(c)
    }
}

impl Net {
    fn new(
        p: &Plan,
        a: &AcBufs,
        spec: &NetSpec,
        cols: Vec<NetQty>,
        listed: &[Listed],
    ) -> Result<Net, SimError> {
        let internal = |what: &str| SimError::Internal(format!("{what} of a network port"));
        let c = &p.circuit;
        let mut cells = a.g.clone();
        // conductances the deck does not have: (row, column, value), added to the folded slots
        let mut add: Vec<(u32, u32, f64)> = Vec::new();
        let mut rhs = Vec::with_capacity(spec.ports.len());
        for port in &spec.ports {
            let g = 1.0 / port.z0;
            let resistor = match port.kind {
                NetPortKind::Resistor => port.elem,
                _ => port.rser,
            };
            let mut b = vec![C64::ZERO; p.n];
            let mut inject = |u: u32, v: f64| {
                if u != 0 {
                    b[u as usize - 1].re = v;
                }
            };
            let branch = || {
                let e = port.elem.ok_or_else(|| internal("no source"))?;
                c.instances[e as usize]
                    .branch
                    .ok_or_else(|| internal("no branch"))
            };
            if port.kind == NetPortKind::Vsource {
                inject(branch()?, 1.0);
            } else {
                inject(port.plus, g);
                inject(port.minus, -g);
            }
            rhs.push(b);
            let Some(res) = resistor else {
                if port.kind == NetPortKind::Vsource {
                    // V(A) - V(B) - R i = E, i from A through the source to B
                    let br = branch()?;
                    add.push((br, br, -port.z0));
                } else {
                    add.extend(conductance(port.plus, port.minus).map(|(r, c, s)| (r, c, s * g)));
                }
                continue;
            };
            // the resistor's own cells: its conductance pattern once, anything else 0
            let t = &c.instances[res as usize].terminals;
            let mut want: Vec<(u32, u32, f64)> = conductance(t[0], t[1]).collect();
            for ct in p.contribs.iter().filter(|ct| ct.inst == res) {
                if let Target::Mat(r, col) = ct.target {
                    let v = &mut cells[class_rank(ct.class)][ct.cell as usize];
                    let k = want.iter().position(|w| (w.0, w.1) == (r, col));
                    *v = k.map_or(0.0, |k| want.swap_remove(k).2 * g);
                }
            }
            add.extend(want.into_iter().map(|(r, c, s)| (r, c, s * g)));
        }
        let n_slots = p.sym.n_slots();
        let (mut g, mut cc) = (vec![0.0; n_slots], vec![0.0; n_slots]);
        fold_slots(p, [&cells[0], &cells[1], &cells[2]], &mut g);
        fold_slots(p, [&a.c[0], &a.c[1], &a.c[2]], &mut cc);
        for (r, col, v) in add {
            let s = p.sym.slot(r - 1, col - 1);
            g[s.ok_or_else(|| internal("no matrix cell"))? as usize] += v;
        }
        if !g.iter().all(|v| v.is_finite()) {
            return Err(SimError::OpFailed {
                reason: "non-finite network-parameter matrix (G1)".into(),
            });
        }
        let r: Vec<f64> = spec.ports.iter().map(|q| q.z0).collect();
        let rho = (r.iter())
            .flat_map(|&rp| r.iter().map(move |&rq| (rq / rp).sqrt()))
            .collect();
        Ok(Net {
            inst: (spec.ports.iter().find_map(|q| q.elem)).unwrap_or(0),
            gc: GcSys::new(g, cc),
            nodes: spec.ports.iter().map(|q| (q.plus, q.minus)).collect(),
            r,
            rho,
            rhs,
            noise: (cols.iter().any(is_noise)).then(|| NetNoise::new(p, spec, listed)),
            cols,
            missing: [0; 6],
        })
    }

    /// The columns' values from the port solutions `x(q)` and the correlation matrix of the noise
    /// waves; false: a value is not finite.
    fn values<'x>(
        &mut self,
        x: impl Fn(usize) -> &'x [C64],
        waves: Option<&[C64]>,
        out: &mut Vec<f64>,
    ) -> bool {
        let n = self.r.len();
        let mut s = vec![C64::ZERO; n * n];
        let mut fin = true;
        for q in 0..n {
            let x = x(q);
            fin &= x.iter().all(|v| v.re.is_finite() & v.im.is_finite());
            let v = |u: u32| match u {
                0 => C64::ZERO,
                u => x[u as usize - 1],
            };
            for (p, &(plus, minus)) in self.nodes.iter().enumerate() {
                let d = v(plus).sub(v(minus));
                let k = self.rho[p * n + q];
                let delta = if p == q { 1.0 } else { 0.0 };
                s[p * n + q] = C64::new(2.0 * (d.re * k) - delta, 2.0 * (d.im * k));
            }
        }
        let any = |f: fn(&NetQty) -> bool| self.cols.iter().any(f);
        let z = any(|c| matches!(c, NetQty::Z(..))).then(|| convert::s_to_z(&s, &self.r));
        let y = any(|c| matches!(c, NetQty::Y(..))).then(|| convert::s_to_y(&s, &self.r));
        let h = any(|c| matches!(c, NetQty::H(..))).then(|| convert::s_to_h(&s, &self.r));
        let st = any(|c| matches!(c, NetQty::K | NetQty::Mu1 | NetQty::Mu2 | NetQty::Gmax))
            .then(|| twoport::stability(&s));
        let ns = waves.map(|c| noise::noise(&s, c, self.r[0]));
        let ns = || ns.as_ref().expect("computed");
        let mut nan = [false; 6];
        for c in &self.cols {
            let real = |f: fn(&twoport::Stability) -> f64| {
                C64::new(st.as_ref().map_or(fs_spec::NAN, f), 0.0)
            };
            let (kind, v) = match *c {
                NetQty::S(i, j) => (None, s[i * n + j]),
                NetQty::Z(i, j) => (Some(0), z.as_ref().expect("computed")[i * n + j]),
                NetQty::Y(i, j) => (Some(1), y.as_ref().expect("computed")[i * n + j]),
                NetQty::H(i, j) => (Some(2), h.as_ref().expect("computed")[i * n + j]),
                NetQty::Zin(i) => (Some(3), convert::z_in(s[i * n + i], self.r[i])),
                NetQty::Yin(i) => (Some(3), convert::y_in(s[i * n + i], self.r[i])),
                NetQty::K => (Some(4), real(|t| t.k)),
                NetQty::Mu1 => (Some(4), real(|t| t.mu1)),
                NetQty::Mu2 => (Some(4), real(|t| t.mu2)),
                NetQty::Gmax => (Some(4), real(|t| 10.0 * fs_libm::log10(t.gmax))),
                NetQty::Nf => (None, C64::new(noise::db10(ns().f), 0.0)),
                NetQty::NfMin => (None, C64::new(noise::db10(ns().fmin), 0.0)),
                NetQty::Rn => (None, C64::new(ns().rn, 0.0)),
                NetQty::Gopt => (None, ns().gopt),
            };
            if is_noise(c) {
                nan[5] = ns().fmin.is_nan();
            }
            if let Some(k) = kind {
                nan[k] |= v.re.is_nan() || v.im.is_nan();
            }
            out.extend([v.re, v.im]);
        }
        for (m, nan) in self.missing.iter_mut().zip(nan) {
            *m += u64::from(nan);
        }
        fin
    }
}

/// The networks of an `.ac` run and the sink that adds their columns to the deck's rows, after
/// the node voltages. Without networks it only passes everything on.
pub(crate) struct NetRun<'a> {
    inner: &'a mut dyn RowSink,
    nets: Vec<Net>,
    /// The circuit's noise sources; empty if no network wants noise.
    listed: Vec<Listed>,
    names: Vec<String>,
    /// First column behind the voltages.
    at: usize,
    /// Values of the solved frequencies not written yet, (re, im) per column.
    vals: Vec<f64>,
    next: usize,
    row: Vec<f64>,
}

impl<'a> NetRun<'a> {
    /// After `ac_load`: the reference systems of the networks with a saved column.
    pub fn new<E: Engine>(
        p: &Plan,
        e: &mut E,
        inner: &'a mut dyn RowSink,
    ) -> Result<NetRun<'a>, SimError> {
        let c = &p.circuit;
        let all = c.saves.is_empty() && c.net_saves.is_empty();
        let mut nets = Vec::new();
        let mut names = Vec::new();
        let listed = if c.nets.iter().any(|n| n.noise) {
            list_sources(p, e)
        } else {
            Vec::new()
        };
        let a = e.ac_bufs();
        for spec in &c.nets {
            let (n, cols): (Vec<String>, Vec<NetQty>) = (spec.columns().into_iter())
                .filter(|(n, _)| all || c.net_saves.contains(&n.to_ascii_lowercase()))
                .unzip();
            if !cols.is_empty() {
                names.extend(n);
                nets.push(Net::new(p, a, spec, cols, &listed)?);
            }
        }
        let voltage = |n: &String| n.get(..2).is_some_and(|s| s.eq_ignore_ascii_case("v("));
        let at = p.columns.iter().position(|n| !voltage(n));
        Ok(NetRun {
            inner,
            nets,
            listed,
            names,
            at: at.unwrap_or(p.columns.len()),
            vals: Vec::new(),
            next: 0,
            row: Vec::new(),
        })
    }

    /// Whether there is a network to solve.
    pub fn any(&self) -> bool {
        !self.nets.is_empty()
    }

    /// Whether one wants noise: its sources are those of the last `Engine::ac_freq`.
    pub fn noise(&self) -> bool {
        self.nets.iter().any(|n| n.noise.is_some())
    }

    /// Solve every network at the frequencies of one chunk, before its rows are written.
    /// `fdep`: the frequency-dependent part (re, im) of the matrix per frequency; with
    /// [`NetRun::noise`] one frequency per call, the one of the last `ac_freq`.
    /// Err: the first frequency that failed (the rows before it are valid) and the error.
    pub fn solve<E: Engine>(
        &mut self,
        p: &Plan,
        e: &mut E,
        freqs: &[f64],
        fdep: Option<&[(Vec<f64>, Vec<f64>)]>,
    ) -> Result<(), (usize, SimError)> {
        self.vals.clear();
        self.next = 0;
        if self.nets.is_empty() || freqs.is_empty() {
            return Ok(());
        }
        let m = freqs.len();
        let ws: Vec<f64> = (freqs.iter())
            .map(|f| 2.0 * std::f64::consts::PI * f)
            .collect();
        let mut fail: Result<(), (usize, SimError)> = Ok(());
        let mut parts: Vec<(Vec<f64>, usize)> = Vec::with_capacity(self.nets.len());
        for net in &mut self.nets {
            let fwd: Vec<&[C64]> = net.rhs.iter().map(Vec::as_slice).collect();
            let adj: Vec<&[C64]> = (net.noise.iter())
                .flat_map(|q| q.adj.iter().map(Vec::as_slice))
                .collect();
            let rhs = MultiRhs {
                fwd: &fwd,
                adj: &adj,
            };
            let n = fwd.first().map_or(0, |b| b.len());
            let mut x = vec![vec![C64::ZERO; n]; fwd.len() * m];
            let mut z = vec![vec![C64::ZERO; n]; adj.len() * m];
            let mut xs: Vec<&mut [C64]> = x.iter_mut().map(Vec::as_mut_slice).collect();
            let mut zs: Vec<&mut [C64]> = z.iter_mut().map(Vec::as_mut_slice).collect();
            let r = match fdep {
                None => e.ac_multi_gc_lanes(AcSys::Reference, &net.gc, &ws, &rhs, &mut xs, &mut zs),
                Some(fs) => {
                    let (g, c) = (net.gc.g(), net.gc.c());
                    let ys: Vec<Vec<C64>> = (ws.iter().zip(fs))
                        .map(|(w, (fre, fim))| {
                            (0..g.len())
                                .map(|s| C64::new(g[s] + fre[s], w * c[s] + fim[s]))
                                .collect()
                        })
                        .collect();
                    let yr: Vec<&[C64]> = ys.iter().map(Vec::as_slice).collect();
                    e.ac_multi_lanes(AcSys::Reference, &yr, &rhs, &mut xs, &mut zs)
                }
            };
            let done = r.as_ref().err().map_or(m, |(l, _)| *l);
            if let Err((l, err)) = r {
                let err = match err {
                    IterOut::Mismatch => SimError::Internal("check mismatch".into()),
                    IterOut::TooLarge(sz) => SimError::LuTooLarge(sz),
                    _ => SimError::OpFailed {
                        reason: format!("singular network-parameter matrix at {:e} Hz", freqs[l]),
                    },
                };
                first(&mut fail, l, err);
            }
            let mut out = Vec::with_capacity(2 * net.cols.len() * m);
            for l in 0..done {
                let waves = (net.noise.as_ref())
                    .map(|q| {
                        let at = (p, &mut *e, fdep.is_some());
                        q.waves(at, &self.listed, |p| &z[p * m + l], &net.r, freqs[l])
                    })
                    .transpose();
                let waves = match waves {
                    Ok(c) => c,
                    Err(err) => {
                        first(&mut fail, l, err);
                        break;
                    }
                };
                if !net.values(|q| &x[q * m + l], waves.as_deref(), &mut out) {
                    let reason = format!(
                        "non-finite network-parameter solution at {:e} Hz (G1)",
                        freqs[l]
                    );
                    first(&mut fail, l, SimError::OpFailed { reason });
                    break;
                }
            }
            out.resize(2 * net.cols.len() * m, 0.0);
            parts.push((out, 2 * net.cols.len()));
        }
        // one record per frequency, network after network
        for l in 0..m {
            for (v, w) in &parts {
                self.vals.extend_from_slice(&v[l * w..(l + 1) * w]);
            }
        }
        fail
    }

    /// Notices for quantities that do not exist at some frequencies (written as NaN).
    pub fn diagnostics(&self, out: &mut Vec<fs_dev::api::Diagnostic>) {
        const WHAT: [(&str, &str); 6] = [
            (
                "core:net:z_nan",
                "Z parameters do not exist at some frequencies (1 - S is singular, as for a \
                 lone series element), written as NaN",
            ),
            (
                "core:net:y_nan",
                "Y parameters do not exist at some frequencies (1 + S is singular, as for a \
                 lone shunt element), written as NaN",
            ),
            (
                "core:net:h_nan",
                "H parameters do not exist at some frequencies, written as NaN",
            ),
            (
                "core:net:zin_nan",
                "an input impedance or admittance of a network is infinite at some \
                 frequencies, written as NaN",
            ),
            (
                "core:net:stab_nan",
                "stability factors of a network are not defined at some frequencies, written \
                 as NaN",
            ),
            (
                "core:net:noise_nan",
                "a network does not transmit from port 1 to port 2 at some frequencies: its noise \
                 figure is infinite and its noise parameters do not exist, written as NaN",
            ),
        ];
        for net in &self.nets {
            for (&count, (key, message)) in net.missing.iter().zip(WHAT) {
                if count > 0 {
                    out.push(fs_dev::api::Diagnostic {
                        inst: net.inst,
                        key,
                        count,
                        message,
                    });
                }
            }
        }
    }
}

/// Keep the error of the lowest frequency (the first network on a tie).
fn first(fail: &mut Result<(), (usize, SimError)>, l: usize, err: SimError) {
    if !matches!(fail, Err((k, _)) if *k <= l) {
        *fail = Err((l, err));
    }
}

impl RowSink for NetRun<'_> {
    fn begin(&mut self, analysis: &str, columns: &[String]) {
        if self.names.is_empty() {
            return self.inner.begin(analysis, columns);
        }
        let mut c = columns.to_vec();
        c.splice(self.at..self.at, self.names.iter().cloned());
        self.inner.begin(analysis, &c);
    }
    fn meta(&mut self, meta: &RowMeta) {
        if self.names.is_empty() {
            return self.inner.meta(meta);
        }
        let mut m = meta.clone();
        let at = self.at.min(m.plain_columns.len());
        (m.plain_columns).splice(at..at, self.names.iter().map(|_| false));
        self.inner.meta(&m);
    }
    fn row(&mut self, scale: f64, values: &[f64]) {
        self.row_flags(scale, values, RowFlags::default());
    }
    fn row_flags(&mut self, scale: f64, values: &[f64], flags: RowFlags) {
        if self.names.is_empty() {
            return self.inner.row_flags(scale, values, flags);
        }
        let w = 2 * self.names.len();
        let (a, b) = values.split_at(2 * self.at);
        self.row.clear();
        self.row.extend_from_slice(a);
        self.row
            .extend_from_slice(&self.vals[self.next * w..(self.next + 1) * w]);
        self.row.extend_from_slice(b);
        self.next += 1;
        self.inner.row_flags(scale, &self.row, flags);
    }
    fn end(&mut self) {
        self.inner.end();
    }
}
