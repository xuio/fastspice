//! Embedding and cascading: puts networks in front of the ports of another one. The exact
//! counterpart of [`crate::deembed`], with the same fixtures.

use crate::deembed::{Blocks, Fixture, prepare};
use crate::dense::{NAN, ONE, ZERO, add, fma, matmul, neg, solve_right};
use crate::{C64, Error, NPort};

/// Connects `fixtures` to the ports of `net`: `S = Foo + Foi S (1 - Fii S)^-1 Fio` with the blocks
/// of [`crate::deembed`]. Ports without a fixture stay as they are. The result keeps the reference
/// resistances and port names of `net`, the fixtures are converted to them on both sides.
/// Frequencies must agree to 1e-9 relative. NaN where the connection has no solution. Noise data is
/// not carried over.
pub fn embed(net: &NPort, fixtures: &[Fixture]) -> Result<NPort, Error> {
    let n = net.n();
    let p = prepare(net, fixtures)?;
    let mut s = Vec::with_capacity(net.s().len());
    for k in 0..net.f().len() {
        let Blocks { oo, oi, io, ii } = p.blocks(fixtures, k);
        let d = net.at(k);
        // M = 1 - Fii S
        let mut m = vec![ZERO; n * n];
        for i in 0..n {
            for j in 0..n {
                let mut v = ZERO;
                for l in 0..n {
                    v = fma(ii[i * n + l], d[l * n + j], v);
                }
                m[i * n + j] = neg(v);
            }
            m[i * n + i] = add(ONE, m[i * n + i]);
        }
        match solve_right(n, d, &m) {
            Some(x) => {
                let y = matmul(n, &matmul(n, &oi, &x), &io);
                s.extend(y.iter().zip(&oo).map(|(a, b): (&C64, &C64)| add(*a, *b)));
            }
            None => s.extend(std::iter::repeat_n(NAN, n * n)),
        }
    }
    let out = net.rebuilt(net.z0().to_vec(), s, None)?;
    if net.names().is_empty() {
        Ok(out)
    } else {
        out.with_names(net.names().to_vec())
    }
}

/// Two two-ports in a chain: port 2 of `a` drives port 1 of `b`. The result has port 1 of `a` and
/// port 2 of `b` with their reference resistances; the resistances at the joint may differ. Noise
/// data is not carried over.
pub fn cascade(a: &NPort, b: &NPort) -> Result<NPort, Error> {
    for (x, which) in [(a, "first"), (b, "second")] {
        if x.n() != 2 {
            return Err(Error::new(format!(
                "a chain needs two-ports; the {which} network has {} port(s)",
                x.n()
            )));
        }
    }
    let r = [a.z0()[0], b.z0()[1]];
    let fixture = Fixture {
        ports: &[0],
        net: a,
        outer: &[0],
        inner: &[1],
    };
    let out = embed(&b.renormalize(&r)?, &[fixture])?;
    match (a.names(), b.names()) {
        ([p, _], [_, q]) => out.with_names(vec![p.clone(), q.clone()]),
        // names on one side only would be wrong for the other port
        _ => out.rebuilt(r.to_vec(), out.s().to_vec(), None),
    }
}
