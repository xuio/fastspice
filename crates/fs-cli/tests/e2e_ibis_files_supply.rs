//! Supply currents and package models of IBIS files from outside the repository in the engine. Each
//! `[Composite Current]` is compared with the current of the supply pin in the fixture of its
//! waveform; pins of a component with a package model run together. Prints totals and kinds of
//! refusals only, no names. Run with `FS_IBIS_FILES=<list of paths> cargo test --release -p fs-cli
//! --test e2e_ibis_files_supply -- --ignored --nocapture`.

mod common;
use common::{interp, try_run_text};
use fs_ibis::select::{PackageFrom, Request};
use fs_ibis::{Corner, Ibis, PartOptions, PinKind};
use fs_spec::fmax;
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Models of one file and pins of one component that are simulated, evenly spread.
const MODELS: usize = 8;
const PINS: usize = 8;

fn files() -> Vec<(String, Ibis)> {
    let list =
        std::env::var("FS_IBIS_FILES").expect("FS_IBIS_FILES: a file with one path per line");
    let list = std::fs::read_to_string(list).unwrap();
    let all = list.lines().filter(|l| !l.is_empty());
    all.filter_map(|p| Some((p.into(), Ibis::read(std::fs::read(p).ok()?).ok()?)))
        .collect()
}

fn spread(what: &str, v: &mut [f64]) {
    v.sort_by(f64::total_cmp);
    let at = |p: usize| v.get(v.len().max(1) * p / 101).copied().unwrap_or(0.0);
    println!(
        "{what}: {} values, median {:.2} %, 95 % {:.2} %, largest {:.2} %",
        v.len(),
        100.0 * at(50),
        100.0 * at(95),
        100.0 * at(100)
    );
}

#[test]
#[ignore = "needs FS_IBIS_FILES"]
fn supply_currents_of_the_files() {
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    // largest distance, distance of the charge, both without the extra current, settled part
    let mut v: [Vec<f64>; 5] = Default::default();
    for (path, f) in files() {
        let with = f.models.iter().filter(|n| {
            let m = f.model(&n.name);
            m.is_ok_and(|m| m.waveforms.iter().any(|w| w.composite.is_some()))
        });
        let with: Vec<_> = with.collect();
        for k in 0..with.len().min(MODELS) {
            let name = &with[k * with.len() / with.len().min(MODELS)].name;
            for c in Corner::ALL {
                let mut count = |k| *kinds.entry(k).or_insert(0) += 1;
                let Ok(p) = f.part(name, c, &PartOptions::default()) else {
                    count("model unusable");
                    continue;
                };
                let Ok(e) = p.element(None) else {
                    count("model refused");
                    continue;
                };
                let Some(s) = &e.supply else {
                    count("no supply current made");
                    continue;
                };
                let d = p.drive.as_ref().unwrap();
                let used = p.composite.iter().filter_map(|q| {
                    let w = p.waves.iter().find(|w| w.line == q.wave)?;
                    (d.table(w.rising).lines.contains(&w.line) && !w.reactive).then_some((q, w))
                });
                let used: Vec<_> = used.collect();
                let mut t = format!("* f\n.ibis m file=\"{path}\" corner={}\n", c.name());
                let on = if e.enable == Some(true) { 0 } else { 1 };
                let _ = writeln!(t, "Ven en 0 {on}");
                let mut end = 0.0;
                for (k, (_, w)) in used.iter().enumerate() {
                    end = fmax(end, w.t[w.t.len() - 1]);
                    let (a, b) = if w.rising != e.inverting {
                        (0, 1)
                    } else {
                        (1, 0)
                    };
                    let en = if e.enable.is_some() { "en" } else { "NC" };
                    let _ = writeln!(
                        t,
                        "V{k} i{k} 0 PWL(0 {a} 0.999n {a} 1.001n {b})\nVf{k} f{k} 0 {:e}\n\
                         R{k} p{k} f{k} {:e}\nC{k} p{k} 0 {:e}\n\
                         X{k} p{k} i{k} {en} NC NC NC m model=\"{name}\" supply=file",
                        w.vf, w.r, w.cf
                    );
                }
                let _ = writeln!(t, ".options plotwinsize=0\n.tran 0 {:e}\n.end", 1e-9 + end);
                let Ok(r) = try_run_text("ibissup", &t, &["--raw-double", "--no-ltspice-lib"])
                else {
                    count("run failed");
                    continue;
                };
                count("ok");
                let q = &r.plots[0];
                for (k, (i, w)) in used.iter().enumerate() {
                    let y = common::real(q, &format!("i5(x{k})"));
                    let top = i.i.iter().fold(0.0, |m, i| fmax(m, i.abs()));
                    let n = i.t.len();
                    let all: f64 = (1..n)
                        .map(|j| 0.5 * (i.i[j].abs() + i.i[j - 1].abs()) * (i.t[j] - i.t[j - 1]))
                        .sum();
                    let off = |extra: bool| {
                        let (mut worst, mut charge, mut most, mut last) = (0.0, 0.0f64, 0.0, 0.0);
                        for j in 0..n {
                            let edge = [fs_ibis::edges::Edge {
                                start: 0.0,
                                rising: w.rising,
                            }];
                            let less = if extra {
                                0.0
                            } else {
                                s.at(!w.rising, &edge, i.t[j])
                            };
                            let e = interp(q.x(), y, 1e-9 + i.t[j]) - less - i.i[j];
                            worst = fmax(worst, e.abs());
                            if j > 0 {
                                charge += 0.5 * (e + last) * (i.t[j] - i.t[j - 1]);
                                most = fmax(most, charge.abs());
                            }
                            last = e;
                        }
                        (worst / top, most / all)
                    };
                    let (a, b) = (off(true), off(false));
                    if std::env::var_os("FS_IBIS_VERBOSE").is_some() {
                        // local logs only: names of the files
                        let e = |j: usize| interp(q.x(), y, 1e-9 + i.t[j]) - i.i[j];
                        println!(
                            "supply {name} {} rising={} vf={} r={} cf={:e} peak={top:.3e} \
                             off={:.3} charge={:.3} without={:.3} start={:.3} end={:.3} \
                             c_up={:.2e} file={path}",
                            c.name(),
                            w.rising,
                            w.vf,
                            w.r,
                            w.cf,
                            a.0,
                            a.1,
                            b.1,
                            e(0) / top,
                            e(n - 1) / top,
                            s.c_up,
                        );
                    }
                    for (v, x) in v.iter_mut().zip([a.0, a.1, b.0, b.1]) {
                        v.push(x);
                    }
                    v[4].push(s.settled(w.rising).abs() / top);
                }
            }
        }
    }
    println!("models with supply current x corners: {kinds:?}");
    for (what, v) in [
        "largest distance from the file, part of the peak",
        "largest distance of the charge, part of all",
        "the same without the extra current: distance",
        "the same without the extra current: charge",
        "settled extra current, part of the peak",
    ]
    .into_iter()
    .zip(&mut v)
    {
        spread(what, v);
    }
}

#[test]
#[ignore = "needs FS_IBIS_FILES"]
fn package_models_of_the_files() {
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    let (mut strongest, mut crosstalk, mut active) = (vec![], vec![], 0);
    for (path, f) in files() {
        for c in &f.components {
            let Ok(c) = f.component(&c.name) else {
                continue;
            };
            let mut count = |k: String| *kinds.entry(k).or_insert(0) += 1;
            let Some((name, _)) = &c.package_model else {
                count("component without package model".into());
                continue;
            };
            let m = match f.package_model(name) {
                Ok(m) => m,
                Err(_) => {
                    count("package model not in the file".into());
                    continue;
                }
            };
            let all: Vec<usize> = (0..m.pins.len()).collect();
            count(match m.network(&all) {
                Ok(_) => "whole matrix passive".into(),
                Err(e) => format!("whole matrix: {}", e.msg.split(": ").last().unwrap_or("")),
            });
            let coupled = (0..m.pins.len()).filter(|&k| m.couples(k)).count();
            println!(
                "{} pins in a package model, {coupled} coupled",
                m.pins.len()
            );
            // neighbours in the matrix, so that they couple
            let mut deck = format!("* p\n.ibis m file=\"{path}\" component=\"{}\"\n", c.name);
            deck += "Vlo lo 0 0\nVs s 0 PULSE(0 1 0.2n 20p 20p 1n 2n)\n";
            let mut group = vec![];
            for k in 0..m.pins.len() {
                let Some(p) = c.pin(&m.pins[k]).filter(|p| p.kind == PinKind::Signal) else {
                    continue;
                };
                let mut q = Request {
                    component: Some(c.name.clone()),
                    pin: Some(p.name.clone()),
                    package: PackageFrom::Model,
                    ..Request::default()
                };
                if let Ok(s) = f.selector(&p.model) {
                    // the first entry that drives, not a termination
                    let drives = |m: &str| {
                        let m = f.model(m).ok();
                        m.is_some_and(|m| m.model_type.is_some_and(|t| t.drives()))
                    };
                    let k = s.choices.iter().position(|c| drives(&c.model));
                    q.select = Some(s.choices[k.unwrap_or(0)].model.clone());
                }
                let made = f.choose(&q, Corner::Typ, &[]);
                let Ok(x) = made else { continue };
                let part = f.part(&x.model, Corner::Typ, &PartOptions::default());
                let Some(e) = part.ok().and_then(|p| p.element(None).ok()) else {
                    continue;
                };
                let n = group.len();
                if n == 0 && e.drive.is_none() {
                    continue;
                }
                let input = match (e.drive.is_some(), n) {
                    (false, _) => "NC",
                    (_, 0) => "s",
                    _ => "lo",
                };
                let en = match e.enable {
                    None => "NC",
                    Some(low) => ["on", "lo"][usize::from(low)],
                };
                let select = q
                    .select
                    .map_or(String::new(), |s| format!("select=\"{s}\""));
                let _ = writeln!(
                    deck,
                    "X{n} p{n} {input} {en} NC NC NC m pin=\"{}\" {select} supply=file\n\
                     R{n} p{n} 0 50",
                    p.name
                );
                group.push(k);
                if group.len() == PINS {
                    break;
                }
            }
            if group.is_empty() {
                count("no pin that can run".into());
                continue;
            }
            if let Ok(n) = m.network(&group) {
                strongest.push(n.k.iter().fold(0.0, |a, k| fmax(a, k.2.abs())));
            }
            deck += "Von on 0 1\n.options plotwinsize=0\n.tran 0 3n\n.end\n";
            match try_run_text("ibispkg", &deck, &["--raw-double", "--no-ltspice-lib"]) {
                Ok(r) => {
                    count(format!("{} pins ran together", group.len()));
                    // crosstalk on the quiet pins, part of the active one
                    let q = &r.plots[0];
                    let swing = |k: usize| {
                        let v = common::real(q, &format!("v(p{k})"));
                        v.iter().fold(0.0, |m, x| fmax(m, (x - v[0]).abs()))
                    };
                    let quiet = (1..group.len()).fold(0.0, |m, k| fmax(m, swing(k)));
                    active += usize::from(swing(0) > 0.05);
                    crosstalk.push(quiet / swing(0));
                }
                Err(e) => {
                    let e = e.lines().find(|l| l.to_lowercase().contains("error"));
                    println!("run refused: {}", e.unwrap_or("?"));
                    count("run refused".into());
                }
            }
        }
    }
    println!("components: {kinds:?}");
    println!("groups with a switching pin: {active}");
    spread("largest coupling factor of a group", &mut strongest);
    spread("quiet pin against switching pin", &mut crosstalk);
}
