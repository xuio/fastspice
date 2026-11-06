//! Static-order pass rate (the first LU number).
//!
//!   cargo run --release -p fs-lu --example lu_pass_rate [seeds]
//!
//! Part 1 (needs `$FASTSPICE_REF`; private data, numbers only, nothing written): the captured
//! captured benchmark matrices. Part 2: seeded random MNA-like families.
#![allow(clippy::disallowed_methods, clippy::type_complexity)]

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Instant;

use fs_lu::mnagen::{self, Mna, MnaOpts};
use fs_lu::{Numeric, Pattern, PivotParams, ReorderOptions, Symbolic, Tier, matfile};

const PRM: PivotParams = PivotParams::DEFAULT;

fn asym_partition(n: usize, e: &[(u32, u32, f64)]) -> (Vec<bool>, Vec<bool>) {
    let set: BTreeSet<(u32, u32)> = e.iter().map(|&(r, c, _)| (r, c)).collect();
    let (mut nr, mut nc) = (vec![false; n], vec![false; n]);
    for &(r, c) in &set {
        if r != c && !set.contains(&(c, r)) {
            nr[r as usize] = true;
            nc[c as usize] = true;
        }
    }
    (nr, nc)
}

fn captured(name: &str, dir: &std::path::Path) {
    let Ok(cap) = matfile::read(&dir.join(name)) else {
        println!("{name}: not readable");
        return;
    };
    let nz = cap.nonzero();
    let diag: BTreeSet<u32> = nz.iter().filter(|e| e.0 == e.1).map(|e| e.0).collect();
    let (ar, ac) = asym_partition(cap.n, &nz);
    let variants: Vec<(&str, Vec<(u32, u32, f64)>, Vec<bool>, Vec<bool>)> = vec![
        ("nonzero, all-L", nz.clone(), vec![], vec![]),
        ("nonzero, asym=N", nz.clone(), ar.clone(), ac.clone()),
        (
            "Sparse dump incl. fill, all-L",
            cap.entries.clone(),
            vec![],
            vec![],
        ),
    ];
    println!(
        "\n## {name}: n {}, dump elements {}, nonzero {}, zero-diagonal rows {}, asym N rows {} cols {}",
        cap.n,
        cap.entries.len(),
        nz.len(),
        cap.n - diag.len(),
        ar.iter().filter(|&&x| x).count(),
        ac.iter().filter(|&&x| x).count()
    );
    println!(
        "| pattern | p (L units) | static entries | static | first fail (step: row,col, |v|/cmax, active row/col count) | rel. fails if kept | pass w/ singleton-row exemption (first fail) | hybrid entries | Markowitz-from-0 entries | max|x-x_ng|/max|x| hybrid / M0 | analyze ms | reorder ms |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|");
    for (label, ent, nr, nc) in variants {
        let pat = Pattern {
            n: cap.n,
            entries: ent.iter().map(|&(r, c, _)| (r, c)).collect(),
            nonlinear_row: nr,
            nonlinear_col: nc,
        };
        let t = Instant::now();
        let sym = match Symbolic::analyze(&pat) {
            Ok(s) => s,
            Err(e) => {
                println!("| {label} | analyze failed: {e:?} |");
                continue;
            }
        };
        let ta = t.elapsed().as_secs_f64() * 1e3;
        let mut v = vec![0.0; sym.n_slots()];
        for &(r, c, x) in &ent {
            v[sym.slot(r, c).unwrap() as usize] = x;
        }
        let info = sym.info();
        let probe = sym.probe_static(&v, PRM).unwrap();
        let mut num = Numeric::new(&sym, Tier::Tape);
        let t = Instant::now();
        let r = num.reorder(&v, PRM);
        let tr = t.elapsed().as_secs_f64() * 1e3;
        let ri = num.last_reorder();
        let fail = match num.last_static_failure() {
            None => "-".to_string(),
            Some(f) => {
                let kind = |u: u32| if diag.contains(&u) { "n" } else { "b" };
                format!(
                    "{}/{}: ({}{},{}{}) {:.2e}, {}/{}",
                    f.step,
                    cap.n,
                    kind(f.row),
                    f.row,
                    kind(f.col),
                    f.col,
                    f.value.abs() / f.cmax,
                    f.row_count,
                    f.col_count
                )
            }
        };
        let accu = |num: &mut Numeric, r: &Result<(), fs_lu::LuError>| {
            if r.is_ok() {
                let mut b = cap.rhs.clone();
                num.solve(&mut b);
                let xm = cap.sol.iter().fold(0.0f64, |m, &x| m.max(x.abs()));
                let d = b
                    .iter()
                    .zip(&cap.sol)
                    .fold(0.0f64, |m, (a, s)| m.max((a - s).abs()));
                format!("{:.2e}", d / xm)
            } else {
                format!("{r:?}")
            }
        };
        let acc = accu(&mut num, &r);
        let mut m0 = Numeric::new(&sym, Tier::Tape);
        let r0 = m0.reorder_with(
            &v,
            PRM,
            ReorderOptions {
                force_fail_at: Some(0),
                ..Default::default()
            },
        );
        let acc0 = accu(&mut m0, &r0);
        let se = sym.probe_static_with(&v, PRM, true).unwrap();
        let mv = |f: Option<u32>, se: bool, nd: bool| match sym.probe_markowitz(&v, PRM, f, se, nd)
        {
            Ok(m) => format!("{}", m.entries),
            Err(e) => format!("{e:?}"),
        };
        println!(
            "  [{label}] Markowitz-from-0 entries: spec {} | no diag pref {} | singleton exempt {} | both {}; hybrid+both {}",
            mv(Some(0), false, false),
            mv(Some(0), false, true),
            mv(Some(0), true, false),
            mv(Some(0), true, true),
            mv(None, true, true)
        );
        let sing = if se.static_steps as usize == cap.n {
            "PASS".to_string()
        } else {
            format!("fail ({})", se.static_steps)
        };
        println!(
            "| {label} | {} | {} | {} | {fail} | {} | {sing} | {} | {} | {acc} / {acc0} | {ta:.1} | {tr:.1} |",
            info.p,
            info.entries,
            if ri.static_passed() { "PASS" } else { "fail" },
            probe.relative_fails,
            if ri.static_passed() {
                "-".into()
            } else {
                ri.entries.to_string()
            },
            m0.last_reorder().entries
        );
    }
}

struct Family {
    name: &'static str,
    opts: fn(usize) -> MnaOpts,
}

fn rv(n: usize) -> MnaOpts {
    MnaOpts {
        inductors: 0,
        vcvs: 0,
        vccs: 0,
        diodes: 0,
        bcur: 0,
        bvolt: 0,
        gmin_ctrl: 0,
        ..MnaOpts::mixed(n)
    }
}
fn mohm(n: usize) -> MnaOpts {
    MnaOpts {
        g_lo: 1e-6,
        g_hi: 1e4,
        r_lo: 1e-4,
        r_hi: 1e-2,
        vsrc_rser: 0.5,
        ..MnaOpts::mixed(n)
    }
}
fn gminc(n: usize) -> MnaOpts {
    MnaOpts {
        gmin_ctrl: n / 5,
        vccs: n / 5,
        bcur: n / 5,
        ..MnaOpts::mixed(n)
    }
}
fn narrow(n: usize) -> MnaOpts {
    MnaOpts {
        g_lo: 1e-3,
        g_hi: 1e-1,
        r_lo: 1.0,
        r_hi: 10.0,
        ..MnaOpts::mixed(n)
    }
}

fn main() {
    let seeds: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(200);
    println!(
        "# static-order pass rate (pivtol {:e}, pivrel {:e})",
        PRM.pivtol, PRM.pivrel
    );
    if let Ok(r) = std::env::var("FASTSPICE_REF") {
        let dir = PathBuf::from(r).join("proto/newcore/kernel/data");
        for m in matfile::list(&dir).iter().map(String::as_str) {
            captured(m, &dir);
        }
    } else {
        println!("(FASTSPICE_REF unset: captured matrices skipped)");
    }
    let fams = [
        Family {
            name: "R+V (1 uS..1 kS)",
            opts: rv,
        },
        Family {
            name: "mixed MNA",
            opts: MnaOpts::mixed,
        },
        Family {
            name: "mOhm next to MOhm",
            opts: mohm,
        },
        Family {
            name: "gmin-only control nodes",
            opts: gminc,
        },
        Family {
            name: "narrow values (1 mS..0.1 S)",
            opts: narrow,
        },
    ];
    println!("\n## random MNA families ({seeds} seeds per row)");
    println!(
        "| family | nodes | n (avg) | struct. singular | pass (partition) | pass (all-L) | pass @pivrel 1e-6 | pass w/ singleton exemption | first fail step/n (median) | off-diag / singleton-row first fails | Markowitz singular (spec / singleton-exempt) | rel. fails if kept (avg) | order reuse after perturbation | entries static / hybrid / M0 (avg) |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|");
    for f in &fams {
        for nodes in [20usize, 100, 400] {
            let (mut cases, mut sing, mut pass, mut pass_l, mut pass6, mut offd, mut msing) =
                (0, 0, 0, 0, 0, 0, 0);
            let (mut pass_se, mut sgl, mut reuse_ok, mut reuse_n, mut msing_se) = (0, 0, 0, 0, 0);
            let (mut e_st, mut e_hy, mut e_m0) = (0usize, 0usize, 0usize);
            let mut nsum = 0usize;
            let mut fr: Vec<f64> = Vec::new();
            let mut relf = 0u64;
            for seed in 0..seeds {
                let m: Mna = mnagen::mna(&(f.opts)(nodes), seed * 7 + nodes as u64);
                let Ok(sym) = Symbolic::analyze(&m.pattern()) else {
                    sing += 1;
                    continue;
                };
                cases += 1;
                nsum += m.n;
                let v = m.values(&sym);
                let probe = sym.probe_static(&v, PRM);
                let mut num = Numeric::new(&sym, Tier::Ref);
                e_st += sym.info().entries as usize;
                match num.reorder(&v, PRM) {
                    Ok(()) => {
                        e_hy += num.last_reorder().entries as usize;
                        // order reuse: perturb the nonlinear entries by 10^U(-2,2), check the
                        // current order first
                        let mut rng = mnagen::Rng(seed + 99);
                        let mut v2 = v.clone();
                        for &(r, c, x) in &m.entries {
                            if m.nonlinear_row[r as usize] && m.nonlinear_col[c as usize] {
                                v2[sym.slot(r, c).unwrap() as usize] =
                                    x * 10f64.powf(4.0 * rng.f() - 2.0);
                            }
                        }
                        let o = ReorderOptions {
                            reuse_current: true,
                            ..Default::default()
                        };
                        if num.reorder_with(&v2, PRM, o).is_ok() {
                            reuse_n += 1;
                            reuse_ok += num.last_reorder().static_passed() as usize;
                        }
                    }
                    Err(_) => msing += 1,
                }
                let mut m0 = Numeric::new(&sym, Tier::Ref);
                if m0
                    .reorder_with(
                        &v,
                        PRM,
                        ReorderOptions {
                            force_fail_at: Some(0),
                            ..Default::default()
                        },
                    )
                    .is_ok()
                {
                    e_m0 += m0.last_reorder().entries as usize;
                }
                if sym
                    .probe_static_with(&v, PRM, true)
                    .is_ok_and(|p| p.static_steps as usize == m.n)
                {
                    pass_se += 1;
                }
                if sym.probe_markowitz(&v, PRM, None, true, false).is_err() {
                    msing_se += 1;
                }
                if let Ok(pr) = probe {
                    relf += pr.relative_fails as u64;
                    if pr.static_steps as usize == m.n {
                        pass += 1;
                    } else {
                        fr.push(pr.static_steps as f64 / m.n as f64);
                        if let Some(fl) = pr.first {
                            offd += (fl.row != fl.col) as usize;
                            sgl += (fl.row_count == 1) as usize;
                        }
                    }
                }
                let syml = Symbolic::analyze(&m.pattern_all_l()).unwrap();
                let vl = m.values(&syml);
                if syml
                    .probe_static(&vl, PRM)
                    .is_ok_and(|p| p.static_steps as usize == m.n)
                {
                    pass_l += 1;
                }
                let p6 = PivotParams {
                    pivtol: PRM.pivtol,
                    pivrel: 1e-6,
                };
                if sym
                    .probe_static(&v, p6)
                    .is_ok_and(|p| p.static_steps as usize == m.n)
                {
                    pass6 += 1;
                }
            }
            fr.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let med = if fr.is_empty() {
                "-".to_string()
            } else {
                format!("{:.2}", fr[fr.len() / 2])
            };
            let pct = |x: usize| {
                if cases == 0 {
                    0.0
                } else {
                    100.0 * x as f64 / cases as f64
                }
            };
            let c1 = cases.max(1);
            println!(
                "| {} | {nodes} | {} | {sing} | {:.1} % | {:.1} % | {:.1} % | {:.1} % | {med} | {offd} / {sgl} of {} | {msing} / {msing_se} | {:.2} | {reuse_ok}/{reuse_n} | {} / {} / {} |",
                f.name,
                nsum / c1,
                pct(pass),
                pct(pass_l),
                pct(pass6),
                pct(pass_se),
                fr.len(),
                relf as f64 / c1 as f64,
                e_st / c1,
                e_hy / c1,
                e_m0 / c1
            );
        }
    }
}
