//! A pole-residue model ([`Model`]) as a SPICE subcircuit of ordinary parts: R, C, E and G with plain
//! numbers. It is the same linear system, state for state, so it gives the results of the model in
//! every program, up to that program's own solver tolerances.
//!
//! **Ports.** Waves in volts: with the reference `r_k` and the current `i_k` into port k,
//! `u_k = v_k + r_k i_k` and `y_k = v_k - r_k i_k`; `y = S' u`, `S'_kj = sqrt(r_k / r_j) S_kj`. So a port
//! is `r_k` in series with a source `y_k`, and `u_k = 2 v_k - y_k`. Only these two parts are at the
//! nodes of the port; everything else is between ground and internal nodes and only senses the port
//! voltage, so ports with different reference nodes stay isolated from each other.
//!
//! **States.** `S(s) = S(0) + sum_k [q_k s / (s - p_k) (+ conjugate)]` with `q_k = R_k / p_k`, because
//! `R / (s - p) = -R/p + (R/p) s / (s - p)`. For each input `u` and pole `p` the state `z` obeys
//! `z' = p (z - u)`: at DC `z = u`, and `z - u = -s / (s - p) u`. Hence
//!
//! ```text
//! y = S'(0) u - sum over real poles q (z - u) - sum over pairs 2 Re[q (z - u)]
//! ```
//!
//! At DC every term but the first is 0, so the network has S(0) of the model itself and not a sum of
//! numbers that nearly cancel: an open port stays open. Real pole: `z` is an RC low-pass at `u`,
//! `R = 1`, `C = 1/|p|`. Pair `p = -a + j b`, `w = |p|`, `z = x + j t`:
//!
//! ```text
//! (1/w) x' = -(a/w) (x - u) - (b/w) t       x: C = 1/w to ground, R = w/a to u, one G
//! (1/w) t' =  (b/w) (x - u) - (a/w) t       t: C = 1/w and R = w/a to ground, one G
//! ```
//!
//! **Sizes.** Node voltages are waves (volts), a state is at most the wave times the quality factor of
//! its pole, impedances are 1 ohm: far from the absolute tolerances of any program. Every internal node
//! has a DC path through resistors or voltage sources.
//!
//! **Not covered: noise.** The resistors are parts of a computing network; their thermal noise is not
//! that of the S-parameters.
//!
//! Source: partial fractions and the state equations above; the wave source form of a port is that
//! of the definition of the waves (crate docs, Kurokawa 1965).

use std::fmt::Write as _;

use crate::model::Model;

/// A finished subcircuit file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spice {
    pub text: String,
    /// Number of parts of one instance.
    pub parts: usize,
}

/// `name` as a subcircuit name that every program reads: ASCII letters, digits and `_`, a letter first.
pub fn safe_name(name: &str) -> String {
    let s: String = (name.chars())
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    match s.chars().next() {
        Some(c) if c.is_ascii_alphabetic() => s,
        _ => format!("SNP_{s}"),
    }
}

/// `text` as comment lines of at most about 100 characters.
fn comment(out: &mut String, text: &str) {
    let mut line = String::from("*");
    for w in text.split_whitespace() {
        if line.len() > 1 && line.len() + w.len() > 99 {
            let _ = writeln!(out, "{line}");
            line = String::from("*  ");
        }
        line.push(' ');
        // the file is ASCII whatever a message holds
        line.extend(
            w.chars()
                .map(|c| if c.is_ascii_graphic() { c } else { '?' }),
        );
    }
    let _ = writeln!(out, "{line}");
}

/// The nodes `p1 p2 ..`, continued on `+` lines.
fn nodes(n: usize, each: impl Fn(usize) -> String) -> String {
    let mut s = String::new();
    for k in 1..=n {
        s += if k > 1 && k % 8 == 1 { "\n+ " } else { " " };
        s += &each(k);
    }
    s
}

/// The file with the subcircuits `name` (one node per port against ground), `name_REF` (a common
/// reference node last) and `name_PAIRS` (two nodes per port, the network itself). `head`: comment
/// paragraphs for the top, the first one is the first line. `name` as [`safe_name`] returns it.
pub fn subcircuit(m: &Model, name: &str, head: &[String]) -> Spice {
    let p = m.ports();
    let mut o = String::new();
    for h in head {
        comment(&mut o, h);
    }
    let single = nodes(p, |k| format!("p{k}"));
    let pairs = nodes(p, |k| format!("p{k} n{k}"));
    let ground = nodes(p, |k| format!("p{k} 0"));
    let common = nodes(p, |k| format!("p{k} ref"));
    let _ = write!(
        o,
        "\n.subckt {name}{single}\nX1{ground} {name}_PAIRS\n.ends {name}\n\
         \n.subckt {name}_REF{single} ref\nX1{common} {name}_PAIRS\n.ends {name}_REF\n\
         \n.subckt {name}_PAIRS{pairs}\n"
    );
    let mut parts = 0;
    let mut part = |line: std::fmt::Arguments| {
        let _ = o.write_fmt(line);
        o.push('\n');
        parts += 1;
    };
    // ports: r and the source y; the wave u = 2 v - y
    for (k, r) in (1..=p).zip(&m.z0) {
        part(format_args!("Rp{k} p{k} a{k} {r:e}"));
        part(format_args!("Ea{k} a{k} n{k} y{k} 0 1"));
        part(format_args!("Ry{k} y{k} 0 1"));
        part(format_args!("Eu{k} u{k} m{k} p{k} n{k} 2"));
        part(format_args!("Em{k} m{k} 0 0 y{k} 1"));
    }
    // states; `x<port>_<row>` with the row of the coefficients
    for j in 1..=p {
        let mut row = 0;
        for q in &m.s.poles {
            let w = (q.re * q.re + q.im * q.im).sqrt();
            let c = 1.0 / w;
            let x = format!("{j}_{}", row + 1);
            part(format_args!("Cx{x} x{x} 0 {c:e}"));
            if q.im == 0.0 {
                part(format_args!("Rx{x} x{x} u{j} 1"));
                row += 1;
                continue;
            }
            let t = format!("{j}_{}", row + 2);
            let (r, b) = (w / -q.re, q.im / w);
            part(format_args!("Rx{x} x{x} u{j} {r:e}"));
            part(format_args!("Gx{x} x{x} 0 x{t} 0 {b:e}"));
            part(format_args!("Cx{t} x{t} 0 {c:e}"));
            part(format_args!("Rx{t} x{t} 0 {r:e}"));
            part(format_args!("Gx{t} 0 x{t} x{x} u{j} {b:e}"));
            row += 2;
        }
    }
    // y = S'(0) u - sum 2 Re[q (z - u)], as currents into 1 ohm
    let pp = p * p;
    for k in 1..=p {
        for j in 1..=p {
            let e = (k - 1) * p + j - 1;
            let scale = (m.z0[k - 1] / m.z0[j - 1]).sqrt();
            let s0 = scale * m.s0[e];
            if s0 != 0.0 {
                part(format_args!("Gd{k}_{j} 0 y{k} u{j} 0 {s0:e}"));
            }
            let mut row = 0;
            for q in &m.s.poles {
                let x = format!("{j}_{}", row + 1);
                let re = scale * m.s.coef[row * pp + e];
                if q.im == 0.0 {
                    let g = -re / q.re;
                    if g != 0.0 {
                        part(format_args!("Gy{k}_{x} 0 y{k} x{x} u{j} {g:e}"));
                    }
                    row += 1;
                    continue;
                }
                let im = scale * m.s.coef[(row + 1) * pp + e];
                let t = format!("{j}_{}", row + 2);
                // R / p
                let d = q.re * q.re + q.im * q.im;
                let g = -2.0 * ((re * q.re + im * q.im) / d);
                let h = 2.0 * ((im * q.re - re * q.im) / d);
                if g != 0.0 {
                    part(format_args!("Gy{k}_{x} 0 y{k} x{x} u{j} {g:e}"));
                }
                if h != 0.0 {
                    part(format_args!("Gy{k}_{t} 0 y{k} x{t} 0 {h:e}"));
                }
                row += 2;
            }
        }
    }
    let _ = writeln!(o, ".ends {name}_PAIRS");
    Spice { text: o, parts }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::C64;
    use crate::rational::Rational;

    #[test]
    fn names() {
        for (a, b) in [
            ("conn", "conn"),
            ("4-port v2", "SNP_4_port_v2"),
            ("GRM_x.y", "GRM_x_y"),
            ("\u{e4}b", "SNP__b"),
            ("", "SNP_"),
        ] {
            assert_eq!(safe_name(a), b);
        }
    }

    #[test]
    fn comments_stay_comments() {
        let mut s = String::new();
        comment(&mut s, &format!("a\n.end\n{}", "word ".repeat(60)));
        assert!(s.lines().count() > 2);
        assert!(s.lines().all(|l| l.starts_with("* ") && l.len() <= 101));
    }

    /// `(name, nodes, value)` of the parts of the network itself.
    fn parts(text: &str) -> Vec<(char, Vec<String>, f64)> {
        let body = text.split("_PAIRS p1 n1").nth(1).unwrap();
        let lines = body.lines().filter(|l| l.starts_with(['R', 'C', 'E', 'G']));
        lines
            .map(|l| {
                let t: Vec<&str> = l.split(' ').collect();
                let n = t[1..t.len() - 1].iter().map(|s| s.to_string()).collect();
                let kind = t[0].chars().next().unwrap();
                (kind, n, t[t.len() - 1].parse().unwrap())
            })
            .collect()
    }

    /// S of the netlist at `w`, from its text alone: nodal equations, port j driven with the wave
    /// `u_j = 1` through its reference resistance.
    fn solve(text: &str, z0: &[f64], w: f64) -> Vec<C64> {
        let list = parts(text);
        let mut names: Vec<String> = Vec::new();
        let mut at = |n: &str| -> Option<usize> {
            if n == "0" || n.starts_with('n') {
                return None;
            }
            Some(names.iter().position(|x| x == n).unwrap_or_else(|| {
                names.push(n.to_string());
                names.len() - 1
            }))
        };
        let ids: Vec<Vec<Option<usize>>> = (list.iter())
            .map(|(_, n, _)| n.iter().map(|n| at(n)).collect())
            .collect();
        let port: Vec<usize> = (1..=z0.len())
            .map(|k| at(&format!("p{k}")).unwrap())
            .collect();
        let n = names.len() + list.iter().filter(|x| x.0 == 'E').count();
        let p = z0.len();
        let zero = C64::new(0.0, 0.0);
        let mut a = vec![vec![zero; n + p]; n];
        let mut branch = names.len();
        for ((kind, _, v), t) in list.iter().zip(&ids) {
            let mut add = |r: Option<usize>, c: Option<usize>, x: C64| {
                if let (Some(r), Some(c)) = (r, c) {
                    a[r][c] = C64::new(a[r][c].re + x.re, a[r][c].im + x.im);
                }
            };
            let one = C64::new(1.0, 0.0);
            let minus = |x: C64| C64::new(-x.re, -x.im);
            match kind {
                'R' | 'C' => {
                    let y = match kind {
                        'R' => C64::new(1.0 / v, 0.0),
                        _ => C64::new(0.0, w * v),
                    };
                    for (i, j) in [(0, 1), (1, 0)] {
                        add(t[i], t[i], y);
                        add(t[i], t[j], minus(y));
                    }
                }
                'G' => {
                    for (r, s) in [(0, *v), (1, -*v)] {
                        add(t[r], t[2], C64::new(s, 0.0));
                        add(t[r], t[3], C64::new(-s, 0.0));
                    }
                }
                _ => {
                    let b = Some(branch);
                    branch += 1;
                    add(t[0], b, one);
                    add(t[1], b, minus(one));
                    add(b, t[0], one);
                    add(b, t[1], minus(one));
                    add(b, t[2], C64::new(-v, 0.0));
                    add(b, t[3], C64::new(*v, 0.0));
                }
            }
        }
        for (k, (i, r)) in port.iter().zip(z0).enumerate() {
            a[*i][*i].re += 1.0 / r;
            a[*i][n + k].re += 1.0 / r;
        }
        let mul = |x: C64, y: C64| C64::new(x.re * y.re - x.im * y.im, x.re * y.im + x.im * y.re);
        for c in 0..n {
            let size = |r: &Vec<C64>| r[c].re.abs() + r[c].im.abs();
            let best = (c..n).fold(c, |b, r| if size(&a[r]) > size(&a[b]) { r } else { b });
            a.swap(c, best);
            let q = a[c][c];
            let d = q.re * q.re + q.im * q.im;
            assert!(d > 0.0, "singular");
            let inv = C64::new(q.re / d, -q.im / d);
            let top: Vec<C64> = a[c].iter().map(|x| mul(*x, inv)).collect();
            for (r, row) in a.iter_mut().enumerate() {
                let f = row[c];
                if r != c && (f.re != 0.0 || f.im != 0.0) {
                    for (x, t) in row.iter_mut().zip(&top).skip(c) {
                        let y = mul(f, *t);
                        *x = C64::new(x.re - y.re, x.im - y.im);
                    }
                }
            }
            a[c] = top;
        }
        // y_k = 2 v_k - u_k, as power waves
        let mut s = Vec::new();
        for (k, i) in port.iter().enumerate() {
            for j in 0..p {
                let v = a[*i][n + j];
                let own = if k == j { 1.0 } else { 0.0 };
                let t = (z0[j] / z0[k]).sqrt();
                s.push(C64::new((2.0 * v.re - own) * t, 2.0 * v.im * t));
            }
        }
        s
    }

    /// Two ports, 50 and 7 ohm, not reciprocal, a real pole and two pairs, one of them narrow; open at
    /// 0 Hz between port 1 and ground.
    fn model() -> Model {
        let poles = vec![
            C64::new(-3e8, 0.0),
            C64::new(-2e8, 5e9),
            C64::new(-3e4, 2e10),
        ];
        let coef = vec![
            1e8, 2e7, -4e7, 3e7, // real pole
            3e8, -1e8, 2e8, 5e7, 1e8, 6e7, 0.0, -2e8, // pair
            1e4, 2e3, 0.0, 1e3, -2e3, 5e3, 1e3, 0.0, // narrow pair
        ];
        let s0 = vec![1.0, 0.0, 0.25, -0.5];
        Model {
            z0: vec![50.0, 7.0],
            s: Rational::with_value_at_zero(poles, coef, &s0),
            s0,
            reciprocal: false,
        }
    }

    #[test]
    fn the_netlist_is_the_model() {
        let m = model();
        let s = subcircuit(&m, "T", &["* x".into()]);
        assert_eq!(s.parts, parts(&s.text).len());
        for w in [0.0, 1e3, 3e8, 5e9, 2e10 - 3e4, 2e10, 1e13] {
            let got = solve(&s.text, &m.z0, w);
            for (a, b) in got.iter().zip(m.s.eval(w)) {
                let d = (a.re - b.re).abs() + (a.im - b.im).abs();
                // rounding times the quality factor of the narrow pair (3e5) at its peak
                let limit = if w == 2e10 || w == 2e10 - 3e4 {
                    2e-10
                } else {
                    1e-12
                };
                assert!(d < limit, "{w:e}: {a:?} {b:?}");
            }
        }
        // exact at 0 Hz, not a sum that nearly cancels
        for (a, b) in solve(&s.text, &m.z0, 0.0).iter().zip(&m.s0) {
            assert!((a.re - b).abs() < 1e-15 && a.im == 0.0, "{a:?} {b}");
        }
    }

    #[test]
    fn only_ordinary_parts() {
        let s = subcircuit(&model(), "T", &["fastspice snp".into()]).text;
        assert!(s.is_ascii());
        for l in s.lines().filter(|l| !l.is_empty()) {
            assert!(l.starts_with(['*', '.', 'R', 'C', 'E', 'G', 'X']), "{l}");
        }
        assert_eq!(s.matches(".subckt ").count(), 3);
        assert_eq!(s.matches(".ends ").count(), 3);
    }
}
