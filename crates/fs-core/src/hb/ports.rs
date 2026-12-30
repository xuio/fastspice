//! Large-signal S-parameters, `.net V1 V2 ... hb` (PARITY C5): every port is driven alone at
//! its own level and frequency, one `.hb` solution per port.
//!
//! Port `i` is a source `E_i` (its `TONE`) behind its reference resistance `R_i` (`Rser=`). With the
//! power waves for a real reference (Kurokawa, "Power Waves and the Scattering Matrix", IEEE
//! Trans. MTT 13(2), 1965) `a = (V + R I) / (2 sqrt R)`, `b = (V - R I) / (2 sqrt R)`; the source in
//! front of `R_j` makes `a_j = E_j / (2 sqrt R_j)`, every other port, its tone off, has `a = 0`. So
//!
//! `S_ij = b_i(f_i) / a_j(f_j) = 2 V_i(f_i) / E_j sqrt(R_j / R_i) - (i == j)`,
//!
//! `V_i(f_i)` the peak phasor of the port voltage at the frequency of port `i`'s own tone while only
//! `j` is driven. The formula is that of the linear `.net` (`net.rs`); the numbers depend on the level
//! and are no matrix of a linear network. `E_j` is taken with the phase 0, the sources that are no
//! ports stay as they are written: the phase between two frequencies is defined by that.
//!
//! What the other sources put on `f_i` without any port (a leaking harmonic of the oscillator) is
//! no answer to `a_j`: one more solution with every port off finds it, and is the start of the others.
//! The solution is read by frequency only.

use fs_ir::output::{RowFlags, RowMeta, RowSink};
use fs_ir::{Circuit, InstKind, NetQty, NetSpec, UnknownKind};
use fs_lu::{C64, Scalar};

use super::chain::HbStart;
use super::source::{Drive, drive};
use super::{Solved, solve_only};
use crate::engine::Engine;
use crate::plan::Plan;
use crate::sim::{Diag, RunStats, SimError};

/// A change of an S-parameter that is worth a WARNING: this share of it, or of [`SMALL`].
const TRUNC: f64 = 5e-4;
const SMALL: f64 = 0.1;
/// The small-signal solve stands beside a line by this share of the lowest tone.
const STILL: f64 = 1e-6;

/// Which port's tone is on.
pub(super) struct Only<'n> {
    net: &'n NetSpec,
    port: Option<usize>,
}

impl<'n> Only<'n> {
    /// The driven port, for a file of solutions.
    pub fn name(&self) -> &'n str {
        self.port.map_or("none", |i| &self.net.ports[i].name)
    }

    /// The lines of source `d` in this run.
    pub fn apply(&self, d: &mut Drive) {
        let Some(i) = self.net.ports.iter().position(|p| p.elem == Some(d.inst)) else {
            return;
        };
        if self.port != Some(i) {
            d.tones.clear();
        }
        for (_, z) in &mut d.tones {
            *z = C64::new(fs_libm::hypot(z.re, z.im), 0.0);
        }
    }
}

/// A port voltage to follow in the check for more harmonics: nodes, frequency, and how far it moves.
pub(super) struct Watch {
    pub nodes: (u32, u32),
    pub f: f64,
    pub moved: f64,
}

/// What one solution says about the ports.
struct Seen {
    /// Per port: the voltage at its frequency, how far it moves with more harmonics, and what the
    /// solver left.
    v: Vec<C64>,
    moved: Vec<f64>,
    left: Vec<f64>,
    /// The rounding of the waveforms at its two nodes, bias and all other lines included.
    digits: Vec<f64>,
    /// The same at what the non-linear parts read, as a voltage at the port, and the unknown that
    /// brings most of it.
    inner: Vec<(f64, usize)>,
    /// How far each voltage is from that with every instant of switching where it is.
    edges: Vec<f64>,
}

/// A signal this far above the rounding of its waveform needs no look at where that goes.
const CLEAR: f64 = 1e6;

/// The rounding of the waveform of unknown `u`.
fn digits<E: Engine>(s: &Solved<'_, E>, u: usize) -> f64 {
    (s.point.full.iter())
        .map(|x| 16.0 * f64::EPSILON * fs_libm::hypot(x[u].re, x[u].im))
        .sum()
}

/// How far the rounding of the waveforms that the non-linear parts read moves each port's voltage at
/// its frequency (a signal below the last digit of a bias, with gain behind it).
///
/// The transposed small-signal solve has the port's answer `z` to a current into every row, at
/// every sideband. With the slopes `g`, `c` of the parts a small `e(t)` at what they read moves the
/// port by the mean over the period of `e(t) h(t)`, `h = sum_rows (g z + c dz/dt)`: at most the
/// largest `e` times the mean of `|h|`, two-sided, so twice that as a peak value.
fn lost<E: Engine>(
    net: &NetSpec,
    f: &[f64],
    s: &mut Solved<'_, E>,
) -> Result<Vec<(f64, usize)>, SimError> {
    let none = vec![(0.0, 0); net.ports.len()];
    let round: Vec<f64> = s.hb.nl.iter().map(|&u| digits(s, u)).collect();
    let lines: Vec<usize> = f.iter().filter_map(|&f| s.hb.sp.set.find(f)).collect();
    let clear = (s.hb.nl.iter().zip(&round)).all(|(&u, &r)| {
        let size = |&l: &usize| fs_libm::hypot(s.point.full[l][u].re, s.point.full[l][u].im);
        r == 0.0 || lines.iter().map(size).fold(0.0, fs_spec::fmax) > CLEAR * r
    });
    if clear {
        return Ok(none);
    }
    let (hb, point) = (&mut s.hb, &s.point);
    let mut small = point.small(hb)?;
    let (nn, ns) = (hb.nl.len(), hb.sp.set.samples());
    hb.e.ac_sweep(net.ports.len() * small.sides.len());
    let low = (hb.sp.set.tones.iter()).fold(f64::INFINITY, |a, &f| fs_spec::fmin(a, f));
    let mut out = none;
    for (i, port) in net.ports.iter().enumerate() {
        let mut unit = vec![C64::ZERO; hb.p.n];
        for (u, v) in [(port.plus, 1.0), (port.minus, -1.0)] {
            if u != 0 {
                unit[u as usize - 1].re += v;
            }
        }
        // (beside the line itself, where a sideband would stand at 0 Hz)
        let at = f[i] + STILL * low;
        let z = small.transposed(hb, at, &unit, &[0])?;
        let mut h = vec![vec![C64::ZERO; ns]; nn];
        for (slopes, charge) in [(&point.g, false), (&point.c, true)] {
            let waves: Vec<Vec<C64>> = (hb.rows.iter())
                .map(|&u| {
                    let mut x = vec![C64::ZERO; ns];
                    for (side, z) in small.sides.iter().zip(&z) {
                        let z = z[u - 1];
                        x[side.opposite] = if charge {
                            let w = super::small::w_of(at + side.shift);
                            C64::new(-w * z.im, w * z.re)
                        } else {
                            z
                        };
                    }
                    hb.sp.ft.inverse(&mut x);
                    x
                })
                .collect();
            for (e, y) in hb.entries.iter().zip(slopes) {
                for ((h, y), z) in h[e.n].iter_mut().zip(y).zip(&waves[e.r]) {
                    *h = C64::new(h.re + y * z.re, h.im + y * z.im);
                }
            }
        }
        let mut most = 0.0;
        for ((h, r), &u) in h.iter().zip(&round).zip(&hb.nl) {
            let mean = h.iter().map(|z| fs_libm::hypot(z.re, z.im)).sum::<f64>() / ns as f64;
            let v = 2.0 * mean * r;
            out[i].0 += v;
            if v > most {
                (most, out[i].1) = (v, u);
            }
        }
    }
    Ok(out)
}

/// The voltage of every port at its frequency.
fn volts_at(net: &NetSpec, f: &[f64], set: &super::FreqSet, full: &[Vec<C64>]) -> Vec<C64> {
    (net.ports.iter().zip(f))
        .map(|(p, &f)| {
            set.find(f).map_or(C64::ZERO, |l| {
                full[l][p.plus as usize].sub(full[l][p.minus as usize])
            })
        })
        .collect()
}

/// How far the ports' voltages `v` are from those with every instant of switching where it is
/// (`moved.rs`): a level that moves an instant by less than a time sample has no answer in the
/// samples. `None`: those instants were not found.
fn edges<E: Engine>(
    net: &NetSpec,
    f: &[f64],
    v: &[C64],
    s: &mut Solved<'_, E>,
) -> Option<Vec<f64>> {
    // (the states are a start of the next solution)
    let states = s.hb.sp.states.clone();
    let new = s.hb.exact(&s.point.v, false);
    s.hb.sp.states = states;
    let Some(new) = new.ok()? else {
        return Some(vec![0.0; v.len()]);
    };
    let new = volts_at(net, f, &s.hb.sp.set, &new.full);
    let off = |(a, b): (&C64, &C64)| fs_libm::hypot(a.re - b.re, a.im - b.im);
    Some(v.iter().zip(&new).map(off).collect())
}

fn see<E: Engine>(net: &NetSpec, f: &[f64], s: &Solved<'_, E>) -> Seen {
    let set = &s.hb.sp.set;
    let n = 0..net.ports.len();
    let line = |i: usize| set.find(f[i]);
    let volts = |u: usize| {
        matches!(
            s.hb.p.unk_kind[u],
            UnknownKind::Node | UnknownKind::Internal
        )
    };
    Seen {
        v: volts_at(net, f, set, &s.point.full),
        moved: s.hb.watch.iter().map(|w| w.moved).collect(),
        digits: (n.clone())
            .map(|i| {
                let p = &net.ports[i];
                digits(s, p.plus as usize) + digits(s, p.minus as usize)
            })
            .collect(),
        inner: Vec::new(),
        edges: Vec::new(),
        // the solution put into the circuit once more: what still moves on the port's own line
        left: n
            .map(|i| {
                (s.hb.nl.iter().zip(&s.point.v))
                    .map(|(&u, v)| {
                        let d = line(i).map_or(C64::ZERO, |l| s.point.full[l][u].sub(v[l]));
                        (if volts(u) { 1.0 } else { net.ports[i].z0 }) * fs_libm::hypot(d.re, d.im)
                    })
                    .fold(0.0, fs_spec::fmax)
            })
            .collect(),
    }
}

/// Is a source that is no port a tone? (What cannot be read is refused by the run itself.)
fn pumped(p: &Plan, net: &NetSpec) -> bool {
    let Some(spec) = &p.ss.hb else { return false };
    let c = &p.circuit;
    (0..c.instances.len() as u32)
        .filter(|&k| {
            let kind = c.instances[k as usize].kind;
            matches!(kind, InstKind::Vsource | InstKind::Isource)
                && !net.ports.iter().any(|p| p.elem == Some(k))
        })
        .any(|k| drive(c, &spec.set, k).is_ok_and(|d| !d.tones.is_empty()))
}

/// The columns that are written.
fn columns(c: &Circuit, net: &NetSpec) -> Vec<(String, NetQty)> {
    (net.columns().into_iter())
        .filter(|(n, _)| c.net_saves.is_empty() || c.net_saves.contains(&n.to_lowercase()))
        .collect()
}

fn write(
    p: &Plan,
    net: &NetSpec,
    f: f64,
    value: impl Fn(NetQty) -> C64,
    sink: &mut dyn RowSink,
    stats: &mut RunStats,
) {
    let (names, qty): (Vec<String>, Vec<NetQty>) = columns(&p.circuit, net).into_iter().unzip();
    sink.begin("hb", &names);
    sink.meta(&RowMeta {
        plain_columns: vec![false; names.len()],
        ..p.meta.clone()
    });
    let row: Vec<f64> = (qty.into_iter().map(value))
        .flat_map(|z| [z.re, z.im])
        .collect();
    sink.row_flags(f, &row, RowFlags::default());
    stats.rows += 1;
    sink.end();
}

/// The row of a point without a solution.
pub(super) fn failed(p: &Plan, net: &NetSpec, sink: &mut dyn RowSink, stats: &mut RunStats) {
    let f = p.circuit.hb_port(net, 0).map_or(0.0, |t| t.1);
    let nan = C64::new(fs_spec::NAN, fs_spec::NAN);
    write(p, net, f, |_| nan, sink, stats);
}

/// All ports in turn; `start`: the solutions of a neighbour in the same order. The result is
/// theirs for the next point.
pub(super) fn run<E: Engine>(
    p: &Plan,
    net: &NetSpec,
    e: &mut E,
    start: Option<HbStart>,
    sink: &mut dyn RowSink,
    stats: &mut RunStats,
    diag: Diag,
) -> Result<Option<HbStart>, SimError> {
    let n = net.ports.len();
    let tones: Vec<(f64, f64)> = (0..n)
        .map(|i| p.circuit.hb_port(net, i))
        .collect::<Option<_>>()
        .ok_or_else(|| SimError::Internal("a port of .net ... hb without its tone".into()))?;
    let f: Vec<f64> = tones.iter().map(|t| t.1).collect();
    let pumped = pumped(p, net);
    let mut near = start.map_or(Vec::new(), HbStart::split).into_iter();
    let mut ends: Vec<HbStart> = Vec::new();
    let mut seen: Vec<Seen> = Vec::new();
    let mut notes: Vec<(String, Vec<usize>)> = Vec::new();
    let runs: Vec<Option<usize>> = (pumped.then_some(None).into_iter())
        .chain((0..n).map(Some))
        .collect();
    let before = std::mem::take(&mut stats.notes);
    for (k, &port) in runs.iter().enumerate() {
        let from = near.next().or_else(|| {
            // the state without any port is close to all others
            ends.first().filter(|_| pumped).cloned()
        });
        let only = Only { net, port };
        let watch = (net.ports.iter().zip(&f))
            .map(|(p, &f)| Watch {
                nodes: (p.plus, p.minus),
                f,
                moved: 0.0,
            })
            .collect();
        // every port from the same beginning, whatever the one before it left in the engine
        e.set_x(&vec![0.0; p.n_unk]);
        e.hb_put_state(&vec![0.0; p.n_states]);
        let mut s = solve_only(p, e, from, Some((only, watch)), stats, diag).map_err(|x| {
            let at = match port {
                Some(i) => format!("with port {} driven", net.ports[i].name),
                None => "with no port driven".into(),
            };
            match x {
                SimError::OpFailed { reason } => SimError::OpFailed {
                    reason: format!("{at}: {reason}"),
                },
                x => x,
            }
        })?;
        let mut now = see(net, &f, &s);
        now.inner = lost(net, &f, &mut s).unwrap_or_else(|why| {
            stats.notes.push(format!(
                "NOTICE: .net hb: not checked whether the levels are lost in the rounding of a voltage \
                 inside the circuit ({why}); a run at a higher level shows it"
            ));
            vec![(0.0, 0); n]
        });
        now.edges = edges(net, &f, &now.v, &mut s).unwrap_or_else(|| {
            stats.notes.push(
                "NOTICE: .net hb: not checked what the instants of switching between two time samples \
                 change; a higher order= or oversample= of the .hb card shows it"
                    .into(),
            );
            vec![0.0; n]
        });
        seen.push(now);
        ends.push(HbStart::of(s));
        for t in stats.notes.drain(..) {
            match notes.iter_mut().find(|x| x.0 == t) {
                Some(x) => x.1.push(k),
                None => notes.push((t, vec![k])),
            }
        }
    }
    stats.notes = before;
    for (t, at) in notes {
        let who: Vec<&str> = (at.iter())
            .map(|&k| runs[k].map_or("none", |i| net.ports[i].name.as_str()))
            .collect();
        stats.notes.push(if at.len() == runs.len() {
            t
        } else {
            format!("{t} (.net hb, driven port: {})", who.join(", "))
        });
    }

    let idle = pumped.then(|| seen.remove(0));
    let mut s = vec![C64::ZERO; n * n];
    let name = |i: usize, j: usize| {
        let sep = if n < 10 { "" } else { "_" };
        format!("S{}{sep}{}", i + 1, j + 1)
    };
    // the worst of each kind: size, limit, S-parameter
    let mut worst = [(0.0f64, 0usize, 0usize); 6];
    for (j, o) in seen.iter().enumerate() {
        for i in 0..n {
            let k = 2.0 * (net.ports[j].z0 / net.ports[i].z0).sqrt() / tones[j].0;
            let own = if i == j { 1.0 } else { 0.0 };
            let z = C64::new(k * o.v[i].re - own, k * o.v[i].im);
            if !(z.re.is_finite() && z.im.is_finite()) {
                return Err(super::fail(format!("non-finite {} (G1)", name(i, j))));
            }
            s[i * n + j] = z;
            let limit = TRUNC * fs_spec::fmax(fs_libm::hypot(z.re, z.im), SMALL);
            let leak = (idle.as_ref()).map_or(0.0, |d| fs_libm::hypot(d.v[i].re, d.v[i].im));
            let all = [
                o.moved[i],
                o.left[i],
                leak,
                o.digits[i],
                o.inner[i].0,
                o.edges[i],
            ];
            for (w, x) in worst.iter_mut().zip(all) {
                let share = k * x / limit;
                if share > w.0 || share.is_nan() {
                    *w = (share, i, j);
                }
            }
        }
    }
    let size = |(share, i, j): (f64, usize, usize)| {
        let z = s[i * n + j];
        share * TRUNC * fs_spec::fmax(fs_libm::hypot(z.re, z.im), SMALL)
    };
    let over = |w: (f64, usize, usize)| w.0 > 1.0 || w.0.is_nan();
    let [moved, left, leak, digits, inner, edges] = worst;
    if over(moved) {
        stats.notes.push(format!(
            "WARNING: .net hb: too few harmonics or time samples: {} would change by about {:.1e} with \
             twice as many (order=, oversample= of the .hb card)",
            name(moved.1, moved.2),
            size(moved)
        ));
    }
    if over(edges) {
        stats.notes.push(format!(
            "WARNING: .net hb: {} would change by about {:.1e} with the instants of switching where they \
             are, between two time samples: a higher order= or oversample= makes that smaller; a level \
             at port {} too low to move an instant by a sample needs a higher one, or .ac ... hb",
            name(edges.1, edges.2),
            size(edges),
            net.ports[edges.2].name
        ));
    }
    if over(left) {
        stats.notes.push(format!(
            "WARNING: .net hb: {} is only known to about {:.1e}: port {} is driven with too low a level \
             beside the other signals at port {}; raise the level or lower reltol and vntol",
            name(left.1, left.2),
            size(left),
            net.ports[left.2].name,
            net.ports[left.1].name
        ));
    }
    if over(digits) {
        stats.notes.push(format!(
            "WARNING: .net hb: {} is only known to about {:.1e}: the wave at port {} is lost in the \
             rounding of the voltages of its nodes (bias, oscillator, common voltage); raise the level \
             of port {}",
            name(digits.1, digits.2),
            size(digits),
            net.ports[digits.1].name,
            net.ports[digits.2].name
        ));
    }
    if over(inner) && !over(digits) {
        stats.notes.push(format!(
            "WARNING: .net hb: {} is only known to about {:.1e}: the level of port {} is lost in the \
             rounding of the voltage of node {} (bias, oscillator); raise it",
            name(inner.1, inner.2),
            size(inner),
            net.ports[inner.2].name,
            p.unknown_names()[seen[inner.2].inner[inner.1].1]
        ));
    }
    if over(leak) {
        let (i, j) = (leak.1, leak.2);
        stats.notes.push(format!(
            "WARNING: .net hb: the sources that are no ports put a line on {:e} Hz at port {} without \
             any port driven: {:.1e} of {} is not the answer to port {}",
            f[i],
            net.ports[i].name,
            size(leak),
            name(i, j),
            net.ports[j].name
        ));
    }
    let value = |q: NetQty| match q {
        NetQty::S(i, j) => s[i * n + j],
        NetQty::Zin(i) => fs_sparam::convert::z_in(s[i * n + i], net.ports[i].z0),
        _ => C64::new(fs_spec::NAN, fs_spec::NAN),
    };
    write(p, net, f[0], value, sink, stats);
    Ok(HbStart::join(ends))
}
