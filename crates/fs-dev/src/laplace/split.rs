//! H(s) as a sum of fractions of polynomials with a pure delay each:
//! `H(s) = sum_k N_k(s) / D_k(s) * exp(-s T_k)`, `T_k >= 0`. Exact: nothing is fitted. What has no
//! such form is refused with the reason and what to write instead.

use fs_ir::{HBin, HExpr, HFn};

/// Highest order of the poles at s = 0 that cancel (`((1-exp(-s*T))/(s*T))**4`).
pub const MOST_CANCELLED: usize = 4;

/// `num / den * exp(-s td)`, ascending powers of s.
#[derive(Clone, Debug, PartialEq)]
pub struct Term {
    pub num: Vec<f64>,
    pub den: Vec<f64>,
    pub td: f64,
}

/// Why H(s) does not run in `.tran`: the end of the decline key and the message.
#[derive(Clone, Debug, PartialEq)]
pub struct Refusal(pub &'static str, pub String);

type Res<T> = Result<T, Refusal>;

const KEY: &str = "lt:laplace:non-rational";

fn no_form(what: &str) -> Refusal {
    Refusal(
        KEY,
        format!(
            "{what} in a Laplace H(s) runs in .ac and the operating point only, not in .tran: \
             write H(s) as fractions of polynomials in s, each with a delay exp(-s*T) if needed"
        ),
    )
}

fn trim(p: &mut Vec<f64>) {
    while p.len() > 1 && p.last() == Some(&0.0) {
        p.pop();
    }
}

fn mul(a: &[f64], b: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0; a.len() + b.len() - 1];
    for (i, x) in a.iter().enumerate() {
        for (j, y) in b.iter().enumerate() {
            out[i + j] += x * y;
        }
    }
    trim(&mut out);
    out
}

fn add(a: &[f64], b: &[f64]) -> Vec<f64> {
    let at = |p: &[f64], i: usize| p.get(i).copied().unwrap_or(0.0);
    let mut out: Vec<f64> = (0..a.len().max(b.len()))
        .map(|i| at(a, i) + at(b, i))
        .collect();
    trim(&mut out);
    out
}

fn is_zero(p: &[f64]) -> bool {
    p.iter().all(|x| *x == 0.0)
}

impl Term {
    fn new(num: Vec<f64>, den: Vec<f64>, td: f64) -> Term {
        let (mut num, mut den) = (num, den);
        trim(&mut num);
        trim(&mut den);
        while num.len() > 1 && den.len() > 1 && num[0] == 0.0 && den[0] == 0.0 {
            num.remove(0);
            den.remove(0);
        }
        Term { num, den, td }
    }
    fn times(&self, o: &Term) -> Term {
        let (n, d) = (mul(&self.num, &o.num), mul(&self.den, &o.den));
        Term::new(n, d, self.td + o.td)
    }
}

/// Equal up to the rounding of the sums that made them (`T/3 + T/3 + T/3`).
fn same_delay(a: f64, b: f64) -> bool {
    (a - b).abs() <= 8.0 * f64::EPSILON * a.abs()
}

/// The sum: one term per delay and denominator, as far as the denominators are equal. Terms with
/// one delay and two denominators stay apart (their product would only add order).
fn sum(a: Vec<Term>, b: Vec<Term>) -> Vec<Term> {
    let mut out = a;
    for t in b {
        match (out.iter_mut()).find(|o| same_delay(o.td, t.td) && o.den == t.den) {
            Some(o) => *o = Term::new(add(&o.num, &t.num), t.den, o.td),
            None => out.push(t),
        }
    }
    out.retain(|t| !is_zero(&t.num));
    out
}

fn product(a: &[Term], b: &[Term]) -> Vec<Term> {
    let mut out = Vec::new();
    for x in a {
        for y in b {
            out = sum(out, vec![x.times(y)]);
        }
    }
    out
}

/// One term, over a common denominator (only for equal delays).
fn single(t: &[Term]) -> Option<Term> {
    let (first, rest) = t.split_first()?;
    let mut all = first.clone();
    for t in rest {
        if !same_delay(all.td, t.td) {
            return None;
        }
        let num = add(&mul(&all.num, &t.den), &mul(&t.num, &all.den));
        all = Term::new(num, mul(&all.den, &t.den), all.td);
    }
    Some(all)
}

fn inverse(t: &[Term]) -> Res<Term> {
    if t.is_empty() {
        return Err(Refusal(
            "lt:laplace:value",
            "a division by zero in a Laplace H(s)".into(),
        ));
    }
    let one = single(t).ok_or_else(|| {
        Refusal(
            "lt:laplace:delay-in-denominator",
            "a delay exp(-s*T) in the denominator of a Laplace H(s) runs in .ac and the \
             operating point only, not in .tran: close the loop in the circuit instead, for \
             1/(1+k*exp(-s*T)) with `E1 y 0 VALUE={V(u)-k*V(x)}` and `E2 x 0 y 0 \
             Laplace=exp(-s*T)`"
                .into(),
        )
    })?;
    if is_zero(&one.num) {
        return Err(Refusal(
            "lt:laplace:value",
            "a division by zero in a Laplace H(s)".into(),
        ));
    }
    Ok(Term::new(one.den, one.num, -one.td))
}

/// `exp(a0 + a1 s)` = `exp(a0)` with the delay `-a1`.
fn exp(arg: &HExpr) -> Res<Vec<Term>> {
    let other = || {
        Refusal(
            KEY,
            "exp() of s in another form than the pure delay exp(-s*T) runs in .ac and the \
             operating point only, not in .tran"
                .into(),
        )
    };
    let arg = terms(arg)?;
    let (a0, a1) = match single(&arg) {
        None if arg.is_empty() => (0.0, 0.0),
        Some(t) if t.td == 0.0 && t.den.len() == 1 && t.num.len() <= 2 => {
            let at = |i: usize| t.num.get(i).copied().unwrap_or(0.0) / t.den[0];
            (at(0), at(1))
        }
        _ => return Err(other()),
    };
    // (`0.0 -` and not `-`: no negative zero)
    Ok(vec![Term::new(vec![fs_libm::exp(a0)], vec![1.0], 0.0 - a1)])
}

fn power(base: &HExpr, e: &HExpr) -> Res<Vec<Term>> {
    let e = match e {
        HExpr::K(e) => *e,
        HExpr::Neg(x) => match **x {
            HExpr::K(e) => -e,
            _ => return Err(no_form("s in an exponent")),
        },
        _ => return Err(no_form("s in an exponent")),
    };
    if e != e.trunc() || e.abs() > 64.0 {
        return Err(no_form("a power that is no whole number"));
    }
    let b = terms(base)?;
    let b = if e < 0.0 { vec![inverse(&b)?] } else { b };
    let mut out = vec![Term::new(vec![1.0], vec![1.0], 0.0)];
    for _ in 0..e.abs() as usize {
        out = product(&out, &b);
    }
    Ok(out)
}

fn terms(h: &HExpr) -> Res<Vec<Term>> {
    let konst = |k: f64| {
        let t = vec![Term::new(vec![k], vec![1.0], 0.0)];
        if k == 0.0 { vec![] } else { t }
    };
    Ok(match h {
        HExpr::K(k) => konst(*k),
        HExpr::S => vec![Term::new(vec![0.0, 1.0], vec![1.0], 0.0)],
        HExpr::Table(_) => return Err(no_form("a FREQ table")),
        HExpr::Neg(a) => product(&konst(-1.0), &terms(a)?),
        HExpr::Bin(HBin::Add, a, b) => sum(terms(a)?, terms(b)?),
        HExpr::Bin(HBin::Sub, a, b) => sum(terms(a)?, product(&konst(-1.0), &terms(b)?)),
        HExpr::Bin(HBin::Mul, a, b) => product(&terms(a)?, &terms(b)?),
        HExpr::Bin(HBin::Div, a, b) => product(&terms(a)?, &[inverse(&terms(b)?)?]),
        HExpr::Bin(HBin::Pow, a, b) => power(a, b)?,
        HExpr::Fn(HFn::Exp, a) => exp(a)?,
        HExpr::Fn(f, _) => {
            return Err(no_form(match f {
                HFn::Sqrt => "sqrt() of s",
                HFn::Ln => "ln() of s",
                HFn::Log10 => "log10() of s",
                HFn::Sin => "sin() of s",
                HFn::Cos => "cos() of s",
                HFn::Sinh => "sinh() of s",
                HFn::Cosh => "cosh() of s",
                HFn::Tanh => "tanh() of s",
                HFn::Exp => "exp() of s",
            }));
        }
    })
}

/// The terms of `h`, delays rising. A negative delay is refused at the end only: `exp(s*T)` may
/// cancel (`exp(s*1u)*exp(-s*2u)`).
pub fn split(h: &HExpr) -> Res<Vec<Term>> {
    let mut all = terms(h)?;
    all.sort_by(|a, b| a.td.total_cmp(&b.td));
    for t in &all {
        if t.td < 0.0 {
            return Err(Refusal(
                "lt:laplace:negative-delay",
                format!(
                    "Laplace H(s) holds exp(+s*T) with T = {}, an output before its input, which \
                     .tran cannot run: a delay is exp(-s*T) with T >= 0",
                    -t.td
                ),
            ));
        }
        if !t.td.is_finite() || !t.num.iter().chain(&t.den).all(|x| x.is_finite()) {
            return Err(Refusal(
                "lt:laplace:value",
                "a coefficient or delay of a Laplace H(s) is not finite".into(),
            ));
        }
        if t.num.len() > t.den.len() {
            return Err(Refusal(
                "lt:laplace:improper",
                "improper Laplace transfer function (more zeros than poles)".into(),
            ));
        }
    }
    Ok(all)
}

/// `sum_k sum_j n_kj s^(j-m) exp(-s T_k)`, `j < m`, whose pole at s = 0 cancels: the mean of the
/// input over a window (`m = 1`, zero-order hold), or a smooth weight over it (`m > 1`).
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub m: usize,
    /// `T_k`, `n_k0..`, the longest delay first.
    pub taps: Vec<(f64, [f64; MOST_CANCELLED])>,
    /// Response to a constant and to a ramp `u = t` at t = 0.
    pub dc: f64,
    pub ramp: f64,
    /// Narrow beside the delay before it: integrals from an origin before that delay would lose the
    /// digits, so they start anew at every step.
    pub narrow: bool,
}

impl Window {
    pub fn longest(&self) -> f64 {
        self.taps.iter().fold(0.0, |m, t| fs_spec::fmax(m, t.0))
    }
}

/// `num / den` (no pole at s = 0) on the input `sum_i c_i u(t - T_i)` + window.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub num: Vec<f64>,
    pub den: Vec<f64>,
    pub taps: Vec<(f64, f64)>,
    pub window: Option<Window>,
}

const FACT: [f64; 6] = [1.0, 1.0, 2.0, 6.0, 24.0, 120.0];

/// Coefficient `i` of the series of `sum_k sum_{j<m} n_kj s^j exp(-s (T_k - D))`, and what it may be
/// off by. `D` is the shortest delay: powers of the whole delays lose the digits of a window that is
/// narrow beside them.
fn series(m: usize, taps: &[(f64, [f64; MOST_CANCELLED])], i: usize) -> (f64, f64) {
    let first = taps
        .iter()
        .fold(f64::INFINITY, |a, t| fs_spec::fmin(a, t.0));
    let (mut v, mut off) = (0.0, 0.0);
    for (t, n) in taps {
        let (d, round) = (t - first, 8.0 * f64::EPSILON * t);
        for (j, n) in n.iter().enumerate().take(m.min(i + 1)) {
            let (mut x, mut more) = (n / FACT[i - j], n.abs() / FACT[i - j]);
            for _ in 0..i - j {
                x *= -d;
                more *= d + round;
            }
            v += x;
            off += 1e-12 * x.abs() + (more - x.abs());
        }
    }
    (v, off)
}

fn window(m: usize, taps: Vec<(f64, [f64; MOST_CANCELLED])>) -> Res<Window> {
    for i in 0..m {
        let (v, off) = series(m, &taps, i);
        if v.abs() > off {
            return Err(Refusal(
                "lt:laplace:singular-dc",
                "Laplace H(s) singular at DC (a pole at s = 0 that does not cancel)".into(),
            ));
        }
    }
    let mut taps = taps;
    taps.sort_by(|a, b| b.0.total_cmp(&a.0));
    let dc = series(m, &taps, m).0;
    let first = taps[taps.len() - 1].0;
    let mut w = Window {
        m,
        narrow: false,
        dc,
        ramp: series(m, &taps, m + 1).0 - first * dc,
        taps,
    };
    // the terms with the origin up to 4 delays back against their sum
    let far = 4.0 * w.longest();
    let mut size = 0.0;
    for (_, n) in &w.taps {
        for (j, n) in n.iter().enumerate().take(m) {
            let mut x = n.abs() / FACT[m - j];
            for _ in 0..m - j {
                x *= far;
            }
            size += x;
        }
    }
    let gain = fs_spec::fmax(w.dc.abs(), w.ramp.abs() / w.longest());
    w.narrow = !(size * f64::EPSILON <= 1e-10 * gain);
    Ok(w)
}

/// `a = c b` for one `c`, up to rounding.
fn ratio(a: &[f64], b: &[f64]) -> Option<f64> {
    if a.len() != b.len() {
        return None;
    }
    let c = a[a.len() - 1] / b[b.len() - 1];
    let near = |(a, b): (&f64, &f64)| (a - c * b).abs() <= 4.0 * f64::EPSILON * a.abs();
    (c.is_finite() && a.iter().zip(b).all(near)).then_some(c)
}

/// Adds `num / den` on `u(t - td)` to the parts.
fn put(out: &mut Vec<Part>, num: Vec<f64>, den: &[f64], td: f64) {
    if is_zero(&num) {
        return;
    }
    // a constant: one part for all
    let (num, den) = if den.len() == 1 {
        (vec![num[0] / den[0]], vec![1.0])
    } else {
        (num, den.to_vec())
    };
    for p in out.iter_mut().filter(|p| p.den == den) {
        if let Some(c) = ratio(&num, &p.num) {
            match p.taps.iter_mut().find(|t| t.0 == td) {
                Some(t) => t.1 += c,
                None => p.taps.push((td, c)),
            }
            return;
        }
    }
    out.push(Part {
        num,
        den,
        taps: vec![(td, 1.0)],
        window: None,
    });
}

/// Order of the pole at s = 0.
fn order(t: &Term) -> usize {
    t.den.iter().take_while(|d| **d == 0.0).count()
}

/// Adds terms whose poles at s = 0 cancel in their sum, over one denominator `s^m D(s)`.
fn cancel(terms: &[&Term], out: &mut Vec<Part>) -> Res<()> {
    let m = terms.iter().map(|t| order(t)).max().unwrap_or(0);
    if m > MOST_CANCELLED {
        return Err(Refusal(
            "lt:laplace:window",
            format!(
                "Laplace H(s) has a pole of order {m} at s = 0; .tran takes up to \
                 {MOST_CANCELLED} that cancel"
            ),
        ));
    }
    let mut dens: Vec<&[f64]> = Vec::new();
    for t in terms {
        let d = &t.den[order(t)..];
        if !dens.contains(&d) {
            dens.push(d);
        }
    }
    let den = dens.iter().fold(vec![1.0], |a, b| mul(&a, b));
    let mut taps: Vec<(f64, [f64; MOST_CANCELLED])> = Vec::new();
    let mut high = Vec::new();
    for t in terms {
        let own = &t.den[order(t)..];
        let mut num = t.num.clone();
        for d in dens.iter().filter(|d| **d != own) {
            num = mul(&num, d);
        }
        let mut n = vec![0.0; m - order(t)];
        n.extend(num);
        let mut low = [0.0; MOST_CANCELLED];
        for (l, n) in low.iter_mut().zip(&n).take(m) {
            *l = *n;
        }
        match taps.iter_mut().find(|w| w.0 == t.td) {
            Some(w) => w.1.iter_mut().zip(low).for_each(|(a, b)| *a += b),
            None => taps.push((t.td, low)),
        }
        if n.len() > m {
            high.push((n[m..].to_vec(), t.td));
        }
    }
    taps.retain(|t| !is_zero(&t.1));
    let mut behind = None;
    if !taps.is_empty() {
        // the window in the size of the input, for the error test of the states behind it (`(s*T)**n`
        // leaves T^n in the denominator); a power of two, so nothing is rounded
        let size = f64::from_bits(den[0].abs().to_bits() & (0x7ff << 52));
        let den: Vec<f64> = den.iter().map(|d| d / size).collect();
        for n in taps.iter_mut().flat_map(|t| &mut t.1) {
            *n /= size;
        }
        behind = Some((window(m, taps)?, den));
    }
    // (only now: a pole that stays leaves `out` as it was, [`parts`] tries again with more terms)
    for (num, td) in high {
        put(out, num, &den, td);
    }
    if let Some((w, den)) = behind {
        let w = Some(w);
        let fits = |p: &&mut Part| p.den == den && p.num == [1.0] && p.window.is_none();
        match out.iter_mut().find(fits) {
            Some(p) => p.window = w,
            None => out.push(Part {
                num: vec![1.0],
                den,
                taps: vec![],
                window: w,
            }),
        }
    }
    Ok(())
}

/// The state spaces that [`split`]'s terms need, each on one input.
pub fn parts(terms: &[Term]) -> Res<Vec<Part>> {
    let mut out: Vec<Part> = Vec::new();
    let mut poles: Vec<&Term> = Vec::new();
    for t in terms {
        if order(t) == 0 {
            put(&mut out, t.num.clone(), &t.den, t.td);
        } else {
            poles.push(t);
        }
    }
    // the terms of one denominator mostly cancel among themselves (each hold of a sum); the rest
    // only together
    let mut rest: Vec<&Term> = Vec::new();
    while let Some(first) = poles.first().copied() {
        let (own, other) = poles.iter().partition(|t| t.den == first.den);
        poles = other;
        match cancel(&own, &mut out) {
            Err(Refusal("lt:laplace:singular-dc", _)) => rest.extend(own),
            done => done?,
        }
    }
    if !rest.is_empty() {
        cancel(&rest, &mut out)?;
    }
    Ok(out)
}

/// H(0) where the expression itself gives 0/0 there (a zero-order hold, also inside a loop
/// `1/(1+k*hold)`), else `None`.
pub fn limit_at_dc(h: &HExpr) -> Option<f64> {
    if let Ok(p) = split(h).and_then(|t| parts(&t)) {
        let g = p.iter().fold(0.0, |g, p| {
            let c = p.taps.iter().fold(0.0, |c, t| c + t.1);
            let w = p.window.as_ref().map_or(0.0, |w| w.dc);
            g + (c + w) * p.num[0] / p.den[0]
        });
        return g.is_finite().then_some(g);
    }
    // the limits of its pieces, if each has one
    let at = |x: &HExpr| Some(Box::new(HExpr::K(limit_at_dc(x)?)));
    let h = match h {
        HExpr::S => return Some(0.0),
        HExpr::K(_) | HExpr::Table(_) => return None,
        HExpr::Neg(a) => HExpr::Neg(at(a)?),
        HExpr::Fn(f, a) => HExpr::Fn(*f, at(a)?),
        HExpr::Bin(o, a, b) => HExpr::Bin(*o, at(a)?, at(b)?),
    };
    let (g, im) = super::hexpr::eval(&h, (0.0, 0.0));
    if let HExpr::Bin(HBin::Add | HBin::Sub, a, _) = &h {
        // a difference that vanishes is rounding: what divides by it cannot be told
        let size = super::hexpr::eval(a, (0.0, 0.0)).0.abs();
        if g.abs() <= 1e-9 * size {
            return None;
        }
    }
    (g.is_finite() && im == 0.0).then_some(g)
}

/// The longest delay of an H(s) that runs in `.tran` (0: none).
pub fn longest_delay(h: &HExpr) -> f64 {
    split(h).map_or(0.0, |t| t.iter().fold(0.0, |m, t| fs_spec::fmax(m, t.td)))
}
