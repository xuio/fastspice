//! Fits a model to Touchstone files and prints the report:
//! `fit_file [dc=open|short|thru|v,v,..] [active=1] [allow=X] [hold_out=0] [every=N] [threads=N] <file>..`; `every=N`
//! keeps every N-th point.

use fs_sparam::model::{Dc, Options, fit};
use fs_sparam::{NPort, touchstone};

fn main() {
    let mut opt = Options {
        hold_out: true,
        ..Options::default()
    };
    let mut every = 1;
    for a in std::env::args().skip(1) {
        if let Some(v) = a.strip_prefix("dc=") {
            opt.dc = match v {
                "open" => Dc::Open,
                "short" => Dc::Short,
                "thru" => Dc::Thru,
                v => Dc::Values(v.split(',').map(|x| x.parse().expect("number")).collect()),
            };
        } else if a == "active=1" {
            opt.active = true;
        } else if let Some(v) = a.strip_prefix("allow=") {
            opt.allow = v.parse().expect("number");
        } else if a == "hold_out=0" {
            opt.hold_out = false;
        } else if let Some(v) = a.strip_prefix("threads=") {
            fs_sparam::linalg::limit_threads(v.parse().expect("number"));
        } else if let Some(v) = a.strip_prefix("every=") {
            every = v.parse().expect("number");
        } else {
            let bytes = std::fs::read(&a).expect("file");
            let net = touchstone::read(&bytes).expect("Touchstone file").net;
            let pp = net.n() * net.n();
            let pick = |k: &usize| k % every == 0;
            let f = (0..net.f().len())
                .filter(pick)
                .map(|k| net.f()[k])
                .collect();
            let s = net.s().chunks(pp).enumerate();
            let s = s.filter(|(k, _)| pick(k)).flat_map(|(_, m)| m.to_vec());
            let net = NPort::new(f, net.z0().to_vec(), s.collect()).expect("data");
            let t = std::time::Instant::now();
            let o = fit(&net, &opt).expect("request");
            let r = &o.report;
            println!(
                "{a}: {:?} order {:?} end {:?} starts {} tries {} noise {:.1e} data sigma {:.4} time {:.3} s",
                r.verdict(),
                r.order,
                r.end,
                r.starts,
                r.tries,
                r.noise,
                r.data_sigma,
                t.elapsed().as_secs_f64()
            );
            if let (Some(b), Some(e)) = (&r.before, &r.after) {
                println!(
                    "  fit: max {:.2e} weighted {:.2e}; after: max {:.2e} weighted {:.2e}; rounds {:?}",
                    b.max,
                    b.weighted,
                    e.max,
                    e.weighted,
                    r.passivity.as_ref().map(|p| p.correction.rounds)
                );
            }
            if let Some(m) = &o.model {
                let v = m.s.coef.iter().chain(&m.s.d);
                let bits = v.fold(0u64, |h, x| {
                    h.rotate_left(5).wrapping_mul(0x100000001b3) ^ x.to_bits()
                });
                println!("  bits of the model {bits:016x}");
            }
            for l in r.log() {
                println!("  {l}");
            }
            for f in &r.findings {
                println!("  {:?}: {}", f.verdict, f.text);
            }
        }
    }
}
