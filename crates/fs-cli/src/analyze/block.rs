//! `analyze sparam LIB --part NAME --port P ...`: a block of a library as an S-parameter file.
//! The options make an ordinary deck, which then goes the way of every deck of `analyze sparam`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fs_front::Block;
use fs_ir::InstKind::*;
use fs_ir::{Circuit, Leaf};
use fs_sparam::NPort;
use fs_sparam::block::{Block as Reader, class, dc_value, quality};
use fs_sparam::model::Dc;

use super::sparam::Fail;
use super::{num, usage};
use crate::emc::{hold::leaves, network::linear};

/// What helps where [`ties`] cannot.
pub(super) const HANGS: &str =
    "A part of the block hangs on nothing: use ports with one pin, or --pin NAME=0 at that part\n";

/// Points per decade without `--points`.
const POINTS: f64 = 100.0;

/// An error of S between the points above this is said.
const BETWEEN: f64 = 1e-3;

/// Where S is compared, in 32nds of a step on the log axis: at a sharp resonance the reader can be wrong
/// in a tenth of one step and exact elsewhere. Of 487 resonances read wrong by more than [`BETWEEN`]
/// these places miss 4, the worst with an error of 0.004; five places miss 57, the worst with 0.5.
const PLACES: [f64; 17] = [
    1.0, 2.0, 4.0, 6.0, 8.0, 10.0, 12.0, 14.0, 16.0, 18.0, 20.0, 22.0, 24.0, 26.0, 28.0, 30.0, 31.0,
];

/// The options of a block, as given.
#[derive(Debug, Default)]
pub(super) struct Args {
    part: Option<String>,
    ports: Vec<String>,
    pins: Vec<(String, String)>,
    params: Vec<(String, String)>,
    points: Option<f64>,
}

/// The deck of a block in a folder of its own, which goes away with it.
pub(super) struct Made {
    dir: PathBuf,
    pub deck: PathBuf,
    /// Names of the ports in the file.
    names: Vec<String>,
    /// The deck, for the comment lines of the file.
    pub comments: Vec<String>,
    /// The pins with a voltage, for messages.
    bias: String,
}

impl Drop for Made {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

impl Made {
    /// The largest error of S read from `net` between its points, as `.snp` reads the file, against the
    /// block itself: the error, its frequency, and the entry of S.
    fn error(&self, net: &NPort, lib: bool) -> Result<(f64, f64, usize), String> {
        let mut worst = (0.0, 0.0, 0);
        let steps = net.f().windows(2).filter(|w| w[0] > 0.0);
        let f: Vec<f64> = steps
            .flat_map(|w| PLACES.map(|t| w[0] * fs_libm::pow(w[1] / w[0], t / 32.0)))
            .collect();
        if f.is_empty() {
            return Ok(worst);
        }
        let real = crate::snp::s_at(&self.deck, &super::deck_opts(lib), &f)?;
        let bad = |e: fs_sparam::Error| e.to_string();
        let q = quality(net).map_err(bad)?;
        let dc = dc_value(net, &Dc::Data, &q, class(net, &q).active).map_err(bad)?;
        let file = Reader::new(Arc::new(net.clone()), &dc).map_err(bad)?;
        let mut s = net.at(0).to_vec();
        for (&f, real) in f.iter().zip(real.chunks(s.len())) {
            file.s(f, &mut s);
            for (e, (a, b)) in s.iter().zip(real).enumerate() {
                let d = fs_libm::hypot(a.re - b.re, a.im - b.im);
                worst = if d > worst.0 { (d, f, e) } else { worst };
            }
        }
        Ok(worst)
    }
}

impl Args {
    /// Takes the option `o` with its value `v`.
    pub fn take(&mut self, o: &str, v: &str) -> Result<(), Fail> {
        let pair = || match v.split_once('=') {
            Some((n, x)) if !n.trim().is_empty() && !x.trim().is_empty() => {
                Ok((n.trim().to_lowercase(), x.trim().to_lowercase()))
            }
            _ => Err(usage(format!("{o} {v}: need NAME=VALUE"))),
        };
        match o {
            "--part" => self.part = Some(v.to_string()),
            "--port" => self.ports.push(v.to_lowercase()),
            "--pin" => self.pins.push(pair()?),
            "--param" => self.params.push(pair()?),
            _ => self.points = Some(num(v, o)?),
        }
        Ok(())
    }

    pub fn used(&self) -> bool {
        self.part.is_some()
            || self.points.is_some()
            || !(self.ports.is_empty() && self.pins.is_empty() && self.params.is_empty())
    }

    /// The deck of the block of `lib`; `None`: without a port the pins are listed on `out`.
    pub fn make(
        &self,
        lib: &str,
        z0: Option<&[f64]>,
        (from, to): (f64, f64),
        ltspice_lib: bool,
        out: &mut String,
    ) -> Result<Option<Made>, Fail> {
        let io = |e: std::io::Error| (4, format!("{lib}: {e}"));
        let path = std::path::absolute(lib).map_err(io)?;
        std::fs::metadata(&path).map_err(io)?;
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let k = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // (the web build has neither a folder for such files nor process numbers)
        let (tmp, id) = match cfg!(target_family = "wasm") {
            true => (PathBuf::from("."), 0),
            false => (std::env::temp_dir(), std::process::id()),
        };
        let dir = tmp.join(format!("fs-block-{id}-{k}"));
        std::fs::create_dir(&dir).map_err(io)?;
        let mut made = Made {
            deck: dir.join("block.net"),
            dir,
            names: Vec::new(),
            comments: Vec::new(),
            bias: String::new(),
        };
        let head = |p: &Path| format!(".lib \"{}\"", p.display());
        std::fs::write(&made.deck, format!("* block\n{}\n.end\n", head(&path))).map_err(io)?;
        let source = crate::job::open_source(&made.deck, &super::deck_opts(ltspice_lib));
        let blocks = source.map_err(|e| (e.exit_code(), e.message()))?.blocks();
        let b = self.find(lib, &blocks)?;
        if self.ports.is_empty() && self.pins.is_empty() {
            list(lib, b, out);
            return Ok(None);
        }
        let mut lines = self.wire(b, z0, &mut made)?;
        let points = self.points.unwrap_or(POINTS);
        if !(from > 0.0 && to.is_finite() && points >= 1.0) {
            return Err(usage(
                "--part needs --from above 0 Hz (the row at 0 Hz comes by itself), --to, and at least 1 of \
                 --points per decade",
            ));
        }
        lines.push(format!(".ac dec {points} {from:?} {to:?}"));
        lines.push(".end".into());
        lines.splice(0..0, [format!("* block {}", b.name), head(&path)]);
        std::fs::write(&made.deck, lines.join("\n") + "\n").map_err(io)?;
        // (a deck with an error: its run says it)
        if let Ok(d) = crate::job::load_run(&made.deck, &super::deck_opts(ltspice_lib)) {
            lines.splice(3..3, ties(&d.circuits[0], b.pins.len()));
            std::fs::write(&made.deck, lines.join("\n") + "\n").map_err(io)?;
        }
        // (the file goes to others: no folder of this machine in it)
        lines[1] = head(Path::new(path.file_name().unwrap_or_default()));
        made.comments = lines;
        Ok(Some(made))
    }

    fn find<'a>(&self, lib: &str, blocks: &'a [Block]) -> Result<&'a Block, Fail> {
        let part = self.part.as_deref().unwrap_or_default();
        (blocks.iter())
            .find(|b| b.name.eq_ignore_ascii_case(part))
            .ok_or_else(|| {
                let names: Vec<&str> = blocks.iter().map(|b| b.name.as_str()).collect();
                usage(format!(
                    "--part {part}: {lib} has the blocks {}",
                    names.join(", ")
                ))
            })
    }

    /// The lines of the block, its ports and its supplies.
    fn wire(&self, b: &Block, z0: Option<&[f64]>, made: &mut Made) -> Result<Vec<String>, Fail> {
        let all = || format!("{} has the pins {}", b.name, b.pins.join(", "));
        let mut used = vec![false; b.pins.len()];
        // its node; every pin has one place
        let mut node = |p: &str| -> Result<String, Fail> {
            let k = (b.pins.iter().position(|q| q.eq_ignore_ascii_case(p)))
                .ok_or_else(|| usage(format!("no pin {p}: {}", all())))?;
            if std::mem::replace(&mut used[k], true) {
                return Err(usage(format!("pin {p} is named twice: {}", all())));
            }
            Ok(format!("pin{}", k + 1))
        };
        let mut lines = Vec::new();
        let z = match z0 {
            None => 50.0,
            Some([z]) => *z,
            Some(_) => {
                return Err(usage(
                    "--part: one --z0 for all ports; others with --renorm",
                ));
            }
        };
        if self.ports.is_empty() {
            return Err(usage(format!("--part: at least one --port; {}", all())));
        }
        for (k, p) in self.ports.iter().enumerate() {
            let (n, m) = match p.split_once(',') {
                Some((p, m)) => (node(p.trim())?, node(m.trim())?),
                None => (node(p.trim())?, "0".into()),
            };
            let ac = if k == 0 { "AC 1 " } else { "" };
            lines.push(format!("Vp{} {n} {m} {ac}Rser={z:?}", k + 1));
            made.names.push(p.replace(',', "_").replace(' ', ""));
        }
        let mut rest = false;
        for (k, (p, v)) in self.pins.iter().enumerate() {
            match (p.as_str(), v.as_str()) {
                ("rest", "open") => rest = true,
                (p, "open") => drop(node(p)?),
                (p, v) => {
                    let (n, v) = (node(p)?, num(v, &format!("--pin {p}="))?);
                    lines.push(format!("Vb{} {n} 0 {v:?}", k + 1));
                    let _ = write!(made.bias, "{p} = {v} V, ");
                }
            }
        }
        let left: Vec<&str> = (b.pins.iter().zip(&used))
            .filter(|(_, u)| !**u)
            .map(|(p, _)| p.as_str())
            .collect();
        if !(rest || left.is_empty()) {
            return Err(usage(format!(
                "say what is at pin {}: --port, --pin NAME=VOLTS or --pin NAME=open (--pin rest=open: all \
                 others); {}",
                left.join(", "),
                all()
            )));
        }
        let nodes: String = (1..=b.pins.len()).map(|k| format!(" pin{k}")).collect();
        let mut x = format!("X1{nodes} {}", b.name);
        for (n, v) in &self.params {
            if !b.params.contains(n) {
                let has = b.params.join(", ");
                return Err(usage(format!("no parameter {n}: {} has [{has}]", b.name)));
            }
            let _ = write!(x, " {n}={:?}", num(v, &format!("--param {n}="))?);
        }
        lines.insert(0, x);
        let list: Vec<String> = (1..=self.ports.len()).map(|k| format!("Vp{k}")).collect();
        lines.push(format!(".net {}", list.join(" ")));
        Ok(lines)
    }

    /// What is to be said about the result, and the names of its ports.
    pub fn finish(
        &self,
        made: &Made,
        net: NPort,
        ltspice_lib: bool,
        err: &mut String,
    ) -> Result<NPort, Fail> {
        if !made.bias.contains("= 0 V") && self.ports.iter().any(|p| !p.contains(',')) {
            *err +=
                "NOTICE: no pin of the block is at 0 V: the ports are measured against ground\n";
        }
        let d = crate::job::load_run(&made.deck, &super::deck_opts(ltspice_lib));
        let d = d.map_err(|e| (e.exit_code(), e.message()))?;
        if (d.circuits.iter().flat_map(|c| &c.instances))
            .any(|i| i.kind == BehavioralV || !(i.kind == Isource || linear(i.kind)))
        {
            *err += &format!(
                "NOTICE: the block has nonlinear parts (transistors, diodes, switches, formulas): the file \
                 holds for small signals at this operating point only: {}every port closed with its reference \
                 impedance\n",
                made.bias
            );
        }
        match made.error(&net, ltspice_lib) {
            Err(why) => *err += &format!("WARNING: not checked between the points: {why}\n"),
            Ok((e, f, at)) if e > BETWEEN => {
                let (f, n) = (fs_sparam::model::hz(f), self.points.unwrap_or(POINTS));
                let (to, from) = (&made.names[at / net.n()], &made.names[at % net.n()]);
                *err += &format!(
                    "WARNING: the points are too far apart near {f}: S from port {from} to port {to}, read \
                     between them, is wrong by {e:.1e}; try --points {} (now {n} per decade)\n",
                    2.0 * n
                );
            }
            Ok(_) => {}
        }
        net.with_names(made.names.clone())
            .map_err(|e| (2, e.to_string()))
    }
}

/// A source of 0 V to ground at one pin of every part of the circuit that hangs on nothing, like a winding
/// of its own. No current flows in it: what leaves such a part adds up to 0. Capacitors connect. A part whose
/// voltage to elsewhere is read counts as connected: S would depend on the place of the source.
fn ties(c: &Circuit, pins: usize) -> Vec<String> {
    fn root(up: &mut [usize], mut k: usize) -> usize {
        while up[k] != k {
            up[k] = up[up[k]];
            k = up[k];
        }
        k
    }
    let mut up: Vec<usize> = (0..c.unknowns.len()).collect();
    for x in &c.instances {
        let together = match x.kind {
            Mutual => 1,
            // output and input, or one pair for each port
            Vcvs | Vccs | LtSwitch | PSwitch | TLine | Ltra | SParam => 2,
            _ => x.terminals.len().max(1),
        };
        let mut groups: Vec<_> = x.terminals.chunks(together).map(<[u32]>::to_vec).collect();
        groups.extend(leaves(c, x).iter().filter_map(|l| match l {
            Leaf::V(u) => Some(vec![0, *u]),
            _ => None,
        }));
        for w in groups.iter().flat_map(|g| g.windows(2)) {
            let (a, b) = (root(&mut up, w[0] as usize), root(&mut up, w[1] as usize));
            up[a.max(b)] = a.min(b);
        }
    }
    let mut out = Vec::new();
    for k in 1..=pins {
        let u = c
            .unknowns
            .iter()
            .position(|u| u.name == format!("pin{k}").as_str());
        let r = u.map_or(0, |u| root(&mut up, u));
        if r > 0 {
            up[r] = 0;
            out.push(format!("Vt{k} pin{k} 0 0"));
        }
    }
    out
}

fn list(lib: &str, b: &Block, out: &mut String) {
    let ports: Vec<String> = b.pins.iter().map(|p| format!(" --port {p}")).collect();
    let _ = writeln!(
        out,
        "{lib}: block {0}\npins: {1}\nparameters (--param NAME=VALUE): {2}\n\nEvery pin needs one of \
         these: --port PIN (against ground), --port PIN,PIN (between two pins), --pin PIN=VOLTS or --pin \
         PIN=open.\n\nfastspice analyze sparam {lib} --part {0}{3} --from 10k --to 1g --export {0}.s{4}p",
        b.name,
        b.pins.join(", "),
        b.params.join(", "),
        ports.concat(),
        b.pins.len()
    );
}
