//! Newton diagnostics (hidden; `Sim::set_newton_diag`): where the iterations of a transient go.
//! Collected by the fast engine (T1; in check mode by its T1 side) and the step controller;
//! results do not depend on it (the diagnostic only reads).
//!
//! - loads per attempt, histogram per attempt outcome;
//! - per failed convergence test (INITFLOAT, k >= 2): the reason (device limiting NONCON,
//!   device CONVFAIL, node test) and, for node-test failures, the unknown with the largest
//!   `|dx| / tol`;
//! - per group: iterations in which it limited (iteration 1 and later separately) or failed its
//!   own test.

/// Histogram bins (loads per attempt; the last bin collects the rest).
pub const BINS: usize = 16;

/// What happened to an attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Accepted point.
    Accept = 0,
    /// LTE rejection with `newh <= 0.5 h`.
    RejectLte = 1,
    /// LTE rejection with `0.5 h < newh <= 0.9 h` caused by a G2/G3/G4 event (G5).
    RejectG5 = 2,
    /// G2 jump rejection.
    RejectG2 = 3,
    /// Newton failure.
    Fail = 4,
    /// FSSPEC-2 S3 early LTE abort.
    Elte = 5,
}

pub const OUTCOMES: [&str; 6] = [
    "accept",
    "reject_lte",
    "reject_g5",
    "reject_g2",
    "newton_fail",
    "elte_abort",
];

/// The report.
#[derive(Clone, Debug, Default)]
pub struct NewtonDiag {
    /// `hist[outcome][min(loads, BINS - 1)]`.
    pub hist: [[u64; BINS]; 6],
    /// Loads per outcome.
    pub loads: [u64; 6],
    /// Failed convergence tests by reason.
    pub fail_noncon: u64,
    pub fail_convfail: u64,
    pub fail_node: u64,
    /// Convergence tests that passed.
    pub pass: u64,
    /// Per runtime group (plan recipe index): iterations with NONCON at iteration 1, at k >= 2,
    /// iterations with CONVFAIL.
    pub grp_noncon1: Vec<u64>,
    pub grp_noncon: Vec<u64>,
    pub grp_convfail: Vec<u64>,
    /// FSSPEC-2 S1: consistency failures per group.
    pub grp_consfail: Vec<u64>,
    /// FSSPEC-2 S1: nonlinear groups without a rule (`Group::consistency` -> None) found when
    /// S1 was switched off for the analysis.
    pub grp_nos1: Vec<bool>,
    /// FSSPEC-2 S1 loads at x1 failed per group, by reason: NONCON, CONVFAIL, lin_fail.
    pub grp_s1why: Vec<[u64; 3]>,
    /// Per unknown: node-test failures where it had the largest `|dx|/tol`.
    pub unk_worst: Vec<u64>,
    /// Per unknown: node-test failures where it failed (any).
    pub unk_fail: Vec<u64>,
    /// Node-test failures with exactly one failing unknown.
    pub node_single: u64,
    /// Iteration-k histogram of failed node tests (k = 2..).
    pub node_fail_k: [u64; BINS],
    /// Accepted points whose final attempt was order 1 / order 2.
    pub accept_ord: [u64; 3],
    /// Accepted points whose step was forced to order 1 by G3/G4.
    pub forced_be: u64,
    /// Rejections right after a step that grew (h > previous accepted h).
    pub reject_after_growth: u64,
    /// Group display names (kind key and first instance), set by the engine.
    pub grp_name: Vec<String>,
    /// Per decision: owning group; G4-relevant flips per group at accepted points.
    pub dec_group: Vec<u32>,
    pub dec_g4: Vec<bool>,
    pub grp_flips: Vec<u64>,
    pub grp_xflips: Vec<u64>,
    pub last_bits: Vec<bool>,
    /// Exact skipping per group (`Group::eval_lanes`, INITFLOAT loads of instrumented groups):
    /// loads, lanes offered, lanes evaluated (the rest reused their skip record).
    pub grp_loads: Vec<u64>,
    pub grp_lanes: Vec<u64>,
    pub grp_evals: Vec<u64>,
    /// ELTE probe (FSSPEC-1 with `Sim::set_elte_probe`): converged attempts that had a probe
    /// at iteration 2, by `[probe < 0.5 h][converged estimate < 0.5 h]` (a "false abort" is
    /// `[1][0]`), and the probe/converged ratio histogram (log2 bins from 1/256).
    pub elte_tab: [[u64; 2]; 2],
    pub elte_ratio: [u64; BINS],
    /// Bypass upper-bound probe (`FASTSPICE_BPPROBE`).
    pub bp: Option<crate::bpprobe::BypassProbe>,
    /// Per-iteration trace of transient attempts (`Sim::set_iter_trace`).
    pub it: Option<ItTrace>,
}

/// Per-iteration trace of the transient attempts (diagnostics only): one text
/// line per attempt,
/// `A t h outcome pred lda e0v e0i n | k:mode:lc:noncon:convfail:linfail:conv:rv:ri:fv:fi:flips ...`
/// with `e0v/e0i` the initial guess's and `fv/fi` iterate k's largest `|x - x_final| / tol`
/// over voltage / branch unknowns (converged attempts; `-1` otherwise), `rv/ri` the node-test
/// ratios `|x_k - x_{k-1}| / tol`, `lc` 1 for the S1 load at x1 (no solve), `flips` the
/// number of decision bits that changed in iteration k, then `argv/argi` (the voltage and the
/// branch unknown of the largest step ratio) and the first flipped decisions. Tolerances as the node test (reltol, vntol,
/// abstol).
#[derive(Clone, Debug, Default)]
pub struct ItTrace {
    pub lines: String,
    reltol: f64,
    /// Per unknown: true for branch currents (abstol), false for voltages (vntol).
    branch: Vec<bool>,
    vntol: f64,
    abstol: f64,
    head: Option<(f64, f64, bool, bool)>,
    xs: Vec<Vec<f64>>,
    rows: Vec<ItRow>,
    dec_prev: Vec<bool>,
    final_x: Option<Vec<f64>>,
    /// Diagnostics names: unknowns and the declaring instance of each decision.
    unk_names: Vec<fs_ir::IStr>,
    dec_names: Vec<String>,
    /// `FASTSPICE_ITERWATCH=<name,name,...>`: unknowns whose iterate values each row prints.
    watch: Vec<usize>,
}

#[derive(Clone, Copy, Debug, Default)]
struct ItRow {
    k: u32,
    mode: u8,
    lc: bool,
    noncon: u32,
    convfail: u32,
    lin_fail: u32,
    conv: bool,
    rv: f64,
    ri: f64,
    flips: u32,
    /// The unknown of the largest voltage step ratio, and the first flipped decisions.
    argv: usize,
    /// The branch unknown of the largest branch step ratio.
    argi: usize,
    flip_ids: [u32; 3],
    /// Index into `xs` of the iterate after this iteration (none for an S1 load).
    xi: Option<usize>,
}

impl ItTrace {
    pub(crate) fn new(p: &crate::plan::Plan) -> Self {
        let branch = (0..p.n_unk)
            .map(|i| p.unk_kind[i] == fs_ir::UnknownKind::Branch)
            .collect();
        ItTrace {
            reltol: p.opts.reltol,
            vntol: p.opts.vntol,
            abstol: p.opts.abstol,
            branch,
            unk_names: p.unknown_names().to_vec(),
            dec_names: p.decision_names(),
            watch: std::env::var("FASTSPICE_ITERWATCH")
                .map(|w| {
                    w.split(',')
                        .filter_map(|n| p.unknown_names().iter().position(|u| u == n))
                        .collect()
                })
                .unwrap_or_default(),
            ..ItTrace::default()
        }
    }

    /// Largest `|a - b| / tol` over voltage and over branch unknowns.
    fn ratio(&self, a: &[f64], b: &[f64]) -> (f64, f64) {
        let (mut rv, mut ri) = (0.0f64, 0.0f64);
        for i in 1..a.len().min(b.len()) {
            let atol = if self.branch[i] {
                self.abstol
            } else {
                self.vntol
            };
            let tol = self.reltol * fs_spec::fmax(a[i].abs(), b[i].abs()) + atol;
            let r = (a[i] - b[i]).abs() / tol;
            let r = if r.is_finite() { r } else { 1e300 };
            if self.branch[i] {
                ri = fs_spec::fmax(ri, r);
            } else {
                rv = fs_spec::fmax(rv, r);
            }
        }
        (rv, ri)
    }

    /// The voltage (`branch` false) or branch unknown with the largest `|a - b| / tol` (0 if
    /// none).
    fn argmax_v(&self, a: &[f64], b: &[f64], branch: bool) -> usize {
        let (mut best, mut at) = (-1.0f64, 0usize);
        for i in 1..a.len().min(b.len()) {
            if self.branch[i] != branch {
                continue;
            }
            let atol = if branch { self.abstol } else { self.vntol };
            let tol = self.reltol * fs_spec::fmax(a[i].abs(), b[i].abs()) + atol;
            let r = (a[i] - b[i]).abs() / tol;
            if r > best {
                (best, at) = (r, i);
            }
        }
        at
    }

    /// Start of a transient attempt at the initial guess `x0`.
    pub(crate) fn begin(
        &mut self,
        t: f64,
        h: f64,
        pred: bool,
        lda: bool,
        x0: &[f64],
        bits: &[bool],
    ) {
        if self.head.is_some() {
            self.finish("unknown");
        }
        self.head = Some((t, h, pred, lda));
        self.xs.clear();
        self.xs.push(x0.to_vec());
        self.rows.clear();
        self.final_x = None;
        self.dec_prev = bits.to_vec();
    }

    /// Iteration k ended with the iterate `x` (after the commit).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn iter(
        &mut self,
        k: u32,
        mode: u8,
        noncon: u32,
        convfail: u32,
        conv: bool,
        x: &[f64],
        bits: &[bool],
    ) {
        if self.head.is_none() {
            return;
        }
        let prev = self.xs.last().map_or(&[][..], |v| v.as_slice());
        let (rv, ri) = self.ratio(x, prev);
        let argv = self.argmax_v(x, prev, false);
        let argi = self.argmax_v(x, prev, true);
        let mut flip_ids = [u32::MAX; 3];
        for (j, i) in bits
            .iter()
            .zip(&self.dec_prev)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| i)
            .take(3)
            .enumerate()
        {
            flip_ids[j] = i as u32;
        }
        let flips = bits
            .iter()
            .zip(&self.dec_prev)
            .filter(|(a, b)| a != b)
            .count() as u32;
        self.dec_prev.clear();
        self.dec_prev.extend_from_slice(bits);
        self.xs.push(x.to_vec());
        self.rows.push(ItRow {
            k,
            mode,
            noncon,
            convfail,
            conv,
            rv,
            ri,
            flips,
            argv,
            argi,
            flip_ids,
            xi: Some(self.xs.len() - 1),
            ..ItRow::default()
        });
    }

    /// The S1 load (load k at x_{k-1}, no solve; k = 2 for S1, k > 2 with `fs_ldak`).
    pub(crate) fn s1_load(&mut self, k: u32, ok: bool, noncon: u32, convfail: u32, lin_fail: u32) {
        if self.head.is_none() {
            return;
        }
        self.rows.push(ItRow {
            k,
            mode: 3,
            lc: true,
            noncon,
            convfail,
            lin_fail: lin_fail + (!ok) as u32,
            ..ItRow::default()
        });
    }

    /// The attempt converged at `x`.
    pub(crate) fn converged(&mut self, x: &[f64]) {
        if self.head.is_some() {
            self.final_x = Some(x.to_vec());
        }
    }

    /// The attempt's outcome (writes its line).
    pub(crate) fn finish(&mut self, outcome: &str) {
        use std::fmt::Write;
        let Some((t, h, pred, lda)) = self.head.take() else {
            return;
        };
        let fin = self.final_x.take();
        let f = |s: &Self, i: usize| match &fin {
            Some(xf) => s.ratio(&s.xs[i], xf),
            None => (-1.0, -1.0),
        };
        let (e0v, e0i) = f(self, 0);
        let _ = write!(
            self.lines,
            "A {t:e} {h:e} {outcome} {} {} {e0v:.3e} {e0i:.3e} {} |",
            pred as u8,
            lda as u8,
            self.rows.len()
        );
        for r in self.rows.clone() {
            let (fv, fi) = r.xi.map_or((-1.0, -1.0), |i| f(self, i));
            let _ = write!(
                self.lines,
                " {}:{}:{}:{}:{}:{}:{}:{:.3e}:{:.3e}:{:.3e}:{:.3e}:{}:{}/{}:{}",
                r.k,
                r.mode,
                r.lc as u8,
                r.noncon,
                r.convfail,
                r.lin_fail,
                r.conv as u8,
                r.rv,
                r.ri,
                fv,
                fi,
                r.flips,
                self.unk_names.get(r.argv).map_or("-", |s| s.as_str()),
                self.unk_names.get(r.argi).map_or("-", |s| s.as_str()),
                r.flip_ids
                    .iter()
                    .filter(|&&i| i != u32::MAX)
                    .map(|&i| self.dec_names.get(i as usize).map_or("?", |s| s.as_str()))
                    .collect::<Vec<_>>()
                    .join(",")
            );
            if let Some(xi) = r.xi {
                for &u in &self.watch {
                    let _ = write!(self.lines, ":{:.6e}", self.xs[xi][u]);
                }
            }
        }
        if !self.watch.is_empty() {
            let _ = write!(self.lines, " W0");
            for &u in &self.watch {
                let _ = write!(self.lines, ":{:.6e}", self.xs[0][u]);
            }
        }
        self.lines.push('\n');
    }
}

impl NewtonDiag {
    /// One line per group that failed an S1 test (consistency rule or load at x1), most
    /// failures first: `S1FAIL <tests failed> <noncon> <convfail> <lin_fail> <group>`.
    pub fn s1_fail_lines(&self) -> String {
        let mut v: Vec<usize> = (0..self.grp_name.len())
            .filter(|&i| self.grp_consfail[i] > 0)
            .collect();
        v.sort_by_key(|&i| std::cmp::Reverse(self.grp_consfail[i]));
        let mut s = String::new();
        for i in v {
            let w = self.grp_s1why[i];
            s.push_str(&format!(
                "S1FAIL {} {} {} {} {}\n",
                self.grp_consfail[i], w[0], w[1], w[2], self.grp_name[i]
            ));
        }
        s
    }

    /// The groups without an S1 rule (`grp_nos1`), `;`-separated, or `-` if none was found.
    pub fn s1_off_line(&self) -> String {
        let v: Vec<&str> = (0..self.grp_name.len())
            .filter(|&i| self.grp_nos1[i])
            .map(|i| self.grp_name[i].as_str())
            .collect();
        if v.is_empty() {
            "-".to_string()
        } else {
            v.join("; ")
        }
    }

    pub(crate) fn new(n_groups: usize, n_unk: usize) -> Self {
        NewtonDiag {
            grp_noncon1: vec![0; n_groups],
            grp_noncon: vec![0; n_groups],
            grp_convfail: vec![0; n_groups],
            grp_consfail: vec![0; n_groups],
            grp_nos1: vec![false; n_groups],
            grp_s1why: vec![[0; 3]; n_groups],
            unk_worst: vec![0; n_unk],
            unk_fail: vec![0; n_unk],
            grp_name: vec![String::new(); n_groups],
            grp_flips: vec![0; n_groups],
            grp_xflips: vec![0; n_groups],
            grp_loads: vec![0; n_groups],
            grp_lanes: vec![0; n_groups],
            grp_evals: vec![0; n_groups],
            ..NewtonDiag::default()
        }
    }

    pub(crate) fn attempt(&mut self, o: Outcome, loads: u64) {
        if let Some(it) = &mut self.it {
            it.finish(OUTCOMES[o as usize]);
        }
        let b = (loads as usize).min(BINS - 1);
        self.hist[o as usize][b] += 1;
        self.loads[o as usize] += loads;
    }

    /// ELTE probe against the converged estimate of the same attempt.
    pub(crate) fn elte(&mut self, probe: f64, est: f64, h: f64) {
        self.elte_tab[(probe < 0.5 * h) as usize][(est < 0.5 * h) as usize] += 1;
        let r = probe / est;
        let b = if r > 0.0 && r.is_finite() {
            (fs_libm::log2(r) + 8.0).clamp(0.0, (BINS - 1) as f64) as usize
        } else {
            0
        };
        self.elte_ratio[b] += 1;
    }

    /// An accepted point's decision bits (flip counts per group).
    pub(crate) fn bits(&mut self, bits: &[bool]) {
        if self.last_bits.len() == bits.len() {
            for (d, (a, b)) in bits.iter().zip(&self.last_bits).enumerate() {
                if a != b {
                    let g = self.dec_group[d] as usize;
                    if self.dec_g4[d] {
                        self.grp_flips[g] += 1;
                    } else {
                        self.grp_xflips[g] += 1;
                    }
                }
            }
            self.last_bits.copy_from_slice(bits);
        } else {
            self.last_bits = bits.to_vec();
        }
    }

    /// Plain-text report; `names` are the unknown names.
    pub fn report(&self, names: &[fs_ir::IStr]) -> String {
        use std::fmt::Write;
        let mut s = String::new();
        let _ = writeln!(
            s,
            "attempts by outcome: loads histogram (bins 1..{})",
            BINS - 1
        );
        for (k, n) in OUTCOMES.iter().enumerate() {
            let tot: u64 = self.hist[k].iter().sum();
            if tot == 0 {
                continue;
            }
            let _ = writeln!(
                s,
                "  {n:<12} {tot:>9} attempts {:>10} loads ({:.3}/attempt) hist {:?}",
                self.loads[k],
                self.loads[k] as f64 / tot as f64,
                &self.hist[k][1..]
            );
        }
        let _ = writeln!(
            s,
            "convergence tests: pass {} fail noncon {} convfail {} node {} (single unknown {})",
            self.pass, self.fail_noncon, self.fail_convfail, self.fail_node, self.node_single
        );
        let _ = writeln!(
            s,
            "node-test failures by iteration k: {:?}",
            &self.node_fail_k[2..]
        );
        let _ = writeln!(
            s,
            "accepted order 1/2: {}/{}; forced order 1 (G3/G4) {}; rejections after growth {}",
            self.accept_ord[1], self.accept_ord[2], self.forced_be, self.reject_after_growth
        );
        let mut g: Vec<(u64, u64, u64, &String)> = (0..self.grp_name.len())
            .map(|i| {
                (
                    self.grp_noncon1[i],
                    self.grp_noncon[i],
                    self.grp_convfail[i],
                    &self.grp_name[i],
                )
            })
            .filter(|r| r.0 + r.1 + r.2 > 0)
            .collect();
        g.sort_by_key(|r| std::cmp::Reverse(r.0 + r.1 + r.2));
        let _ = writeln!(s, "groups: noncon@1 noncon@k>=2 convfail");
        for r in g.iter().take(30) {
            let _ = writeln!(s, "  {:>9} {:>9} {:>9}  {}", r.0, r.1, r.2, r.3);
        }
        let t = &self.elte_tab;
        if t[0][0] + t[0][1] + t[1][0] + t[1][1] > 0 {
            let _ = writeln!(
                s,
                "ELTE probe vs converged estimate: both pass {} | probe pass, converged rejects {} | probe aborts, converged rejects {} | false aborts {}; log2(probe/est)+8 hist {:?}",
                t[0][0], t[0][1], t[1][1], t[1][0], self.elte_ratio
            );
        }
        let _ = writeln!(
            s,
            "FSSPEC-2 S1 off: groups without a rule: {}",
            self.s1_off_line()
        );
        let _ = writeln!(s, "FSSPEC-2 consistency failures per group");
        let mut c: Vec<(u64, &String)> = (0..self.grp_name.len())
            .map(|i| (self.grp_consfail[i], &self.grp_name[i]))
            .filter(|r| r.0 > 0)
            .collect();
        c.sort_by_key(|r| std::cmp::Reverse(r.0));
        for r in c.iter().take(30) {
            let _ = writeln!(s, "  {:>9}  {}", r.0, r.1);
        }
        let _ = writeln!(
            s,
            "decision flips at accepted points per group: G4 / crossing-only"
        );
        let mut f: Vec<(u64, u64, &String)> = (0..self.grp_name.len())
            .map(|i| (self.grp_flips[i], self.grp_xflips[i], &self.grp_name[i]))
            .filter(|r| r.0 + r.1 > 0)
            .collect();
        f.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        for r in f.iter().take(30) {
            let _ = writeln!(s, "  {:>9} {:>9}  {}", r.0, r.1, r.2);
        }
        // exact skipping per device kind (the kind key is the group name's first word)
        let mut kinds: std::collections::BTreeMap<&str, (u64, u64, u64, u64)> =
            std::collections::BTreeMap::new();
        for i in 0..self.grp_name.len() {
            if self.grp_loads[i] == 0 {
                continue;
            }
            let k = self.grp_name[i].split(' ').next().unwrap_or("?");
            let e = kinds.entry(k).or_default();
            e.0 += 1;
            e.1 += self.grp_loads[i];
            e.2 += self.grp_lanes[i];
            e.3 += self.grp_evals[i];
        }
        let _ = writeln!(
            s,
            "exact skip per kind (INITFLOAT loads): groups loads lanes evaluated hit%"
        );
        for (k, e) in &kinds {
            let hit = if e.2 > 0 {
                100.0 * (e.2 - e.3) as f64 / e.2 as f64
            } else {
                0.0
            };
            let _ = writeln!(
                s,
                "  {k:<14} {:>5} {:>10} {:>12} {:>12} {hit:>6.1}",
                e.0, e.1, e.2, e.3
            );
        }
        let mut u: Vec<(u64, u64, usize)> = (0..self.unk_worst.len())
            .map(|i| (self.unk_worst[i], self.unk_fail[i], i))
            .filter(|r| r.0 + r.1 > 0)
            .collect();
        u.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        let _ = writeln!(s, "unknowns: worst / failing in node-test failures");
        for r in u.iter().take(40) {
            let _ = writeln!(
                s,
                "  {:>9} {:>9}  {}",
                r.0,
                r.1,
                names.get(r.2).map(|s| s.as_str()).unwrap_or("?")
            );
        }
        s
    }
}

/// One convergence test of iteration `k` (`old` = x_{k-1}, `new` = x_k).
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_test(
    d: &mut NewtonDiag,
    p: &crate::plan::Plan,
    old: &[f64],
    new: &[f64],
    noncon: u32,
    convfail: u32,
    conv: bool,
    k: u32,
) {
    if conv && noncon == 0 && convfail == 0 {
        d.pass += 1;
        return;
    }
    if noncon > 0 {
        d.fail_noncon += 1;
        return;
    }
    if convfail > 0 {
        d.fail_convfail += 1;
        return;
    }
    d.fail_node += 1;
    d.node_fail_k[(k as usize).min(BINS - 1)] += 1;
    let o = &p.opts;
    let (mut worst, mut wr, mut nfail) = (0usize, 0.0f64, 0u32);
    for i in 1..p.n_unk {
        let atol = match p.unk_kind[i] {
            fs_ir::UnknownKind::Branch => o.abstol,
            _ => o.vntol,
        };
        let tol = o.reltol * fs_spec::fmax(old[i].abs(), new[i].abs()) + atol;
        let r = (new[i] - old[i]).abs() / tol;
        if r > 1.0 {
            nfail += 1;
            d.unk_fail[i] += 1;
            if r > wr {
                wr = r;
                worst = i;
            }
        }
    }
    if nfail == 1 {
        d.node_single += 1;
    }
    d.unk_worst[worst] += 1;
}
