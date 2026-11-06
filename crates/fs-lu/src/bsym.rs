//! Symbolic analysis of the block (supernodal) LU path
//! Integer-only, deterministic.
//!
//! 1. Groups: every branch unknown (a flag from the caller, and every unknown without a
//!    structural diagonal) is joined with each unknown it shares a pattern entry with (row or
//!    column); groups = connected components of these joins ([`groups`]). Each group is
//!    eliminated as one dense diagonal block, so the block pivot rule (row swaps inside a
//!    supernode's diagonal block, `bnum`) sees the whole voltage-source / short structure:
//!    a V source to ground forms {node, branch} (block determinant +-1, whatever the
//!    conductances), a floating short {a, b, branch} behaves like one merged node.
//! 2. Units are the unknowns themselves: unit u = (row u, column u) (no matching).
//! 3. Order: nested dissection and approximate minimum degree of the quotient graph (one vertex
//!    per group, weight = its size), each group expanded in ascending index, then the postorder
//!    of the elimination tree of the unit graph (symmetrised pattern plus a clique per group;
//!    children ascending). A group's members stay consecutive and form a chain of the tree. Of
//!    the two the analysis keeps the one with fewer multiply-adds (item 5; ties: nested
//!    dissection). Neither wins everywhere (probe 7479, benchmark decks: AMD 0.48-0.86x
//!    the multiply-adds of ND on power grids, meshes and some gate netlists, 1.4-2.9x on
//!    others).
//! 4. Structure: symmetric filled pattern; column counts by row-subtree traversal; fundamental
//!    supernodes (never cut inside a group) merged bottom-up by the relaxed rule [`merge_ok`].
//! 5. Supernode J = steps `first..=last`, width w, rows below r: dense diagonal block w x w,
//!    L panel r x w, U panel w x r; entries `w² + 2wr`; multiply-adds `Σ_k c_k²` with
//!    `c_k = (w - 1 - k) + r` (the updates of its columns, padding included).
#![forbid(unsafe_code)]

use crate::nd::{self, Graph};
use crate::pattern::{Csr, NONE};

/// Supernode width from which [`BlockSize::fma_wide`] counts a supernode.
pub const WIDE: u64 = 8;

/// Sizes of a block program, counted before anything per entry is allocated (G14b).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockSize {
    pub n: u64,
    pub supernodes: u64,
    /// Stored values (padding included): `Σ w² + 2wr`.
    pub entries: u64,
    /// Multiply-adds of one factorisation (padding included).
    pub fma: u64,
    /// Multiply-adds without padding (symmetric filled pattern).
    pub fma_unpadded: u64,
    /// Multiply-adds (padding included) of the supernodes at least [`WIDE`] columns wide: the
    /// share the dense kernels run at their calibrated speed (engine block selector).
    pub fma_wide: u64,
    /// Row indices stored (`Σ r`).
    pub index_words: u64,
}

impl BlockSize {
    /// Memory of the factor storage and its indices, bytes (8 B per value, 4 B per row index,
    /// 32 B per supernode).
    pub fn bytes(&self) -> u64 {
        self.entries
            .saturating_mul(8)
            .saturating_add(self.index_words.saturating_mul(4))
            .saturating_add(self.supernodes.saturating_mul(32))
    }
    /// G14b: within the memory budget `max_bytes` and the multiply-add budget `max_fma`.
    pub fn within(&self, max_bytes: u64, max_fma: u64) -> bool {
        self.bytes() <= max_bytes && self.fma <= max_fma
    }
}

/// The symbolic block program.
// n, sn_parent, rows: read by the block executor (M1b) and the tests.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub(crate) struct BlockSym {
    pub n: usize,
    /// Pivot (IR row, IR column) per step.
    pub piv_row: Vec<u32>,
    pub piv_col: Vec<u32>,
    /// Supernode J = steps `sn_beg[J]..sn_beg[J+1]`.
    pub sn_beg: Vec<u32>,
    /// Parent supernode (NONE for a root).
    pub sn_parent: Vec<u32>,
    /// Rows (steps, ascending) below supernode J: `rows[rbeg[J]..rbeg[J+1]]`.
    pub rbeg: Vec<u64>,
    pub rows: Vec<u32>,
    pub size: BlockSize,
}

/// Relaxed amalgamation rule (integer form of CHOLMOD's defaults): a child block merges into its
/// parent if the merged width is at most 4, or its explicit zeros are below 80 % of its entries
/// with width <= 16, below 10 % with width <= 48, or below 5 %.
pub(crate) fn merge_ok(width: u64, zeros: u64, dense: u64) -> bool {
    width <= 4
        || (width <= 16 && zeros * 10 < dense * 8)
        || (width <= 48 && zeros * 10 < dense)
        || zeros * 20 < dense
}

/// Elimination tree of the graph `adj` under the order `ord` (step -> vertex); parent per step.
fn etree(adj: &[Vec<u32>], ord: &[u32], pos: &[u32]) -> Vec<u32> {
    let n = ord.len();
    let mut parent = vec![NONE; n];
    let mut anc = vec![NONE; n];
    for i in 0..n {
        for &w in &adj[ord[i] as usize] {
            let mut k = pos[w as usize] as usize;
            if k >= i {
                continue;
            }
            while anc[k] != NONE && anc[k] as usize != i {
                let nx = anc[k] as usize;
                anc[k] = i as u32;
                k = nx;
            }
            if anc[k] == NONE {
                anc[k] = i as u32;
                parent[k] = i as u32;
            }
        }
    }
    parent
}

/// Postorder of a forest given by `parent` (children visited ascending, roots ascending).
fn postorder(parent: &[u32]) -> Vec<u32> {
    let n = parent.len();
    let mut head = vec![NONE; n];
    let mut next = vec![NONE; n];
    for j in (0..n).rev() {
        let p = parent[j];
        if p != NONE {
            next[j] = head[p as usize];
            head[p as usize] = j as u32;
        }
    }
    let mut post = Vec::with_capacity(n);
    let mut stack: Vec<u32> = Vec::new();
    for r in 0..n {
        if parent[r] != NONE {
            continue;
        }
        stack.push(r as u32);
        while let Some(&top) = stack.last() {
            let c = head[top as usize];
            if c != NONE {
                head[top as usize] = next[c as usize];
                stack.push(c);
            } else {
                post.push(top);
                stack.pop();
            }
        }
    }
    post
}

/// Multiply-adds of a dense supernode of width w with r rows below.
pub(crate) fn dense_fma(w: u64, r: u64) -> u64 {
    // Σ_{c = r}^{r + w - 1} c²
    let sq = |m: u64| m * (m + 1) * (2 * m + 1) / 6; // Σ_{c=0}^{m} c²
    let hi = r + w - 1;
    sq(hi) - if r == 0 { 0 } else { sq(r - 1) }
}

/// Largest group (units) the analysis accepts before building its clique (a group is one dense
/// diagonal block; G14b bounds the whole program afterwards).
pub(crate) const MAX_GROUP: usize = 1 << 14;

/// Group of every unknown (numbered by smallest member, ascending): see the module doc.
pub(crate) fn groups(csr: &Csr, branch: &[bool]) -> Vec<u32> {
    let n = csr.n;
    let mut par: Vec<u32> = (0..n as u32).collect();
    fn root(par: &mut [u32], mut x: u32) -> u32 {
        while par[x as usize] != x {
            let p = par[x as usize];
            par[x as usize] = par[p as usize];
            x = p;
        }
        x
    }
    for x in 0..n {
        let br = branch.get(x).copied().unwrap_or(false) || csr.find(x as u32, x as u32).is_none();
        if !br {
            continue;
        }
        for &y in csr.row(x).0.iter().chain(csr.col(x).0.iter()) {
            let (a, b) = (root(&mut par, x as u32), root(&mut par, y));
            if a != b {
                // the smaller index is the representative (deterministic)
                let (lo, hi) = if a < b { (a, b) } else { (b, a) };
                par[hi as usize] = lo;
            }
        }
    }
    let mut gid = vec![NONE; n];
    let mut next = 0u32;
    for x in 0..n {
        let r = root(&mut par, x as u32) as usize;
        if gid[r] == NONE {
            gid[r] = next;
            next += 1;
        }
        gid[x] = gid[r];
    }
    gid
}

/// Unit graph of the block path: symmetrised pattern (units = unknowns) plus a clique per
/// group; sorted, no self loops. `None` if a group exceeds [`MAX_GROUP`].
pub(crate) fn grouped_adjacency(csr: &Csr, gid: &[u32]) -> Option<Vec<Vec<u32>>> {
    let n = csr.n;
    let ng = gid.iter().map(|&g| g as usize + 1).max().unwrap_or(0);
    let mut gbeg = vec![0u32; ng + 1];
    for &g in gid {
        gbeg[g as usize + 1] += 1;
    }
    if gbeg.iter().any(|&c| c as usize > MAX_GROUP) {
        return None;
    }
    for g in 0..ng {
        gbeg[g + 1] += gbeg[g];
    }
    let mut fill = gbeg.clone();
    let mut mem = vec![0u32; n];
    for x in 0..n {
        let g = gid[x] as usize;
        mem[fill[g] as usize] = x as u32;
        fill[g] += 1;
    }
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); n];
    for x in 0..n {
        for &y in csr.row(x).0 {
            if y as usize != x {
                adj[x].push(y);
                adj[y as usize].push(x as u32);
            }
        }
    }
    for x in 0..n {
        let g = gid[x] as usize;
        let m = &mem[gbeg[g] as usize..gbeg[g + 1] as usize];
        if m.len() > 1 {
            adj[x].extend(m.iter().copied().filter(|&y| y as usize != x));
        }
        adj[x].sort_unstable();
        adj[x].dedup();
    }
    Some(adj)
}

/// Block symbolic analysis of `csr` with the nested-dissection order; `branch` flags the branch
/// unknowns (may be empty: then only unknowns without a structural diagonal are branches).
pub(crate) fn analyze(csr: &Csr, branch: &[bool]) -> Result<BlockSym, crate::LuError> {
    // module doc item 3: both orders, the one with fewer multiply-adds (ties: nested dissection)
    let nd = analyze_with(csr, branch, nd::DEFAULT_VARIANT)?;
    let amd = analyze_with(csr, branch, ORDER_AMD)?;
    Ok(if amd.size.fma < nd.size.fma { amd } else { nd })
}

/// Order variant of [`analyze_with`]: approximate minimum degree ([`crate::order::amd`]) of the
/// weighted quotient graph instead of nested dissection.
pub(crate) const ORDER_AMD: u8 = 255;

/// [`analyze`] with a separator variant of [`nd::nd_order_with`] (measurements, tests), or
/// [`ORDER_AMD`].
pub(crate) fn analyze_with(
    csr: &Csr,
    branch: &[bool],
    variant: u8,
) -> Result<BlockSym, crate::LuError> {
    let n = csr.n;
    let gid = groups(csr, branch);
    let Some(adj) = grouped_adjacency(csr, &gid) else {
        return Err(crate::LuError::TooLarge(crate::LuSize {
            n: n as u64,
            fma: u64::MAX,
            entries: (MAX_GROUP as u64 + 1).pow(2),
            budget: fs_spec::guards::G14B_MAX_FMA,
            exact: false,
            looped: false,
        }));
    };
    // quotient graph: one vertex per group, weight = size
    let ng = gid.iter().map(|&g| g as usize + 1).max().unwrap_or(0);
    let mut q: Vec<Vec<u32>> = vec![Vec::new(); ng];
    let mut vw = vec![0u32; ng];
    for x in 0..n {
        let g = gid[x];
        vw[g as usize] += 1;
        for &y in &adj[x] {
            let h = gid[y as usize];
            if h != g {
                q[g as usize].push(h);
            }
        }
    }
    for l in q.iter_mut() {
        l.sort_unstable();
        l.dedup();
    }
    let gord = if variant == ORDER_AMD {
        crate::order::amd(q, Some(vw.iter().map(|&w| w as u64).collect()))
    } else {
        let mut g = Graph::from_lists(&q);
        drop(q);
        g.vw = vw;
        nd::nd_order_with(&g, variant)
    };
    // expand: members of each group ascending
    let mut gbeg = vec![0u32; ng + 1];
    for &h in &gid {
        gbeg[h as usize + 1] += 1;
    }
    for h in 0..ng {
        gbeg[h + 1] += gbeg[h];
    }
    let mut fill = gbeg.clone();
    let mut mem = vec![0u32; n];
    for x in 0..n {
        let h = gid[x] as usize;
        mem[fill[h] as usize] = x as u32;
        fill[h] += 1;
    }
    let mut ord = Vec::with_capacity(n);
    for &h in &gord {
        ord.extend_from_slice(&mem[gbeg[h as usize] as usize..gbeg[h as usize + 1] as usize]);
    }
    let ident: Vec<u32> = (0..n as u32).collect();
    Ok(analyze_order(&adj, &ident, &ord, Some(&gid)))
}

/// Block symbolic analysis for a given unit order (tests, tools).
/// `gid`: group per unit; a supernode is never cut between two units of one group.
pub(crate) fn analyze_order(
    adj: &[Vec<u32>],
    mrow: &[u32],
    ord0: &[u32],
    gid: Option<&[u32]>,
) -> BlockSym {
    let n = ord0.len();
    let mut pos = vec![0u32; n];
    for (i, &v) in ord0.iter().enumerate() {
        pos[v as usize] = i as u32;
    }
    let parent0 = etree(adj, ord0, &pos);
    let post = postorder(&parent0);
    let ord: Vec<u32> = post.iter().map(|&j| ord0[j as usize]).collect();
    for (i, &v) in ord.iter().enumerate() {
        pos[v as usize] = i as u32;
    }
    let mut newof = vec![0u32; n];
    for (i, &j) in post.iter().enumerate() {
        newof[j as usize] = i as u32;
    }
    let mut parent = vec![NONE; n];
    for j in 0..n {
        if parent0[j] != NONE {
            parent[newof[j] as usize] = newof[parent0[j] as usize];
        }
    }
    drop(parent0);
    // column counts below the diagonal (row-subtree traversal; work = nnz(L))
    let mut cc = vec![0u64; n];
    let mut mark = vec![NONE; n];
    for i in 0..n {
        mark[i] = i as u32;
        for &w in &adj[ord[i] as usize] {
            let mut k = pos[w as usize] as usize;
            if k >= i {
                continue;
            }
            while mark[k] != i as u32 {
                mark[k] = i as u32;
                cc[k] += 1;
                k = parent[k] as usize;
            }
        }
    }
    // fundamental supernodes: j+1 = parent(j), j its only child, cc[j+1] = cc[j] - 1; or j and
    // j+1 in one group (j+1 = parent(j) by the group's clique; padding accepted)
    let mut nchild = vec![0u32; n];
    for j in 0..n {
        if parent[j] != NONE {
            nchild[parent[j] as usize] += 1;
        }
    }
    let mut fund: Vec<(usize, usize)> = Vec::new();
    let mut f = 0;
    for j in 0..n {
        let same =
            |a: usize, b: usize| gid.is_some_and(|g| g[ord[a] as usize] == g[ord[b] as usize]);
        let join = j + 1 < n
            && parent[j] == (j + 1) as u32
            && ((nchild[j + 1] == 1 && cc[j + 1] + 1 == cc[j]) || same(j, j + 1));
        if !join {
            fund.push((f, j));
            f = j + 1;
        }
    }
    // relaxed amalgamation, bottom-up along postorder: the open block merges into the next
    // fundamental supernode when that one is its parent and the rule allows it
    let mut sn_beg: Vec<u32> = Vec::new();
    let mut cur: Option<(usize, usize, u64)> = None; // (first, last, true lower entries)
    for &(a, b) in &fund {
        let true_ent: u64 = (a..=b).map(|j| cc[j] + 1).sum();
        if let Some((ca, cb, ct)) = cur {
            if parent[cb] as usize == a {
                let w = (b - ca + 1) as u64;
                let r = cc[b];
                let dense = w * (w + 1) / 2 + w * r;
                let tot = ct + true_ent;
                if merge_ok(w, dense - tot.min(dense), dense) {
                    cur = Some((ca, b, tot));
                    continue;
                }
            }
            sn_beg.push(ca as u32);
        }
        cur = Some((a, b, true_ent));
    }
    if let Some((ca, _, _)) = cur {
        sn_beg.push(ca as u32);
    }
    let ns = sn_beg.len();
    sn_beg.push(n as u32);
    let mut sn_of = vec![0u32; n];
    for s in 0..ns {
        for j in sn_beg[s]..sn_beg[s + 1] {
            sn_of[j as usize] = s as u32;
        }
    }
    let sn_parent: Vec<u32> = (0..ns)
        .map(|s| {
            let last = sn_beg[s + 1] as usize - 1;
            if parent[last] == NONE {
                NONE
            } else {
                sn_of[parent[last] as usize]
            }
        })
        .collect();
    // row structures: own columns' graph neighbours below + children's rows below
    let mut children_beg = vec![0u32; ns + 1];
    for s in 0..ns {
        if sn_parent[s] != NONE {
            children_beg[sn_parent[s] as usize + 1] += 1;
        }
    }
    for s in 0..ns {
        children_beg[s + 1] += children_beg[s];
    }
    let mut fill = children_beg.clone();
    let mut children = vec![0u32; children_beg[ns] as usize];
    for s in 0..ns {
        if sn_parent[s] != NONE {
            let p = sn_parent[s] as usize;
            children[fill[p] as usize] = s as u32;
            fill[p] += 1;
        }
    }
    let mut rbeg: Vec<u64> = Vec::with_capacity(ns + 1);
    rbeg.push(0);
    let mut rows: Vec<u32> = Vec::new();
    let mut mark = vec![NONE; n];
    let mut tmp: Vec<u32> = Vec::new();
    let mut size = BlockSize {
        n: n as u64,
        supernodes: ns as u64,
        fma_unpadded: cc.iter().map(|&c| c * c).sum(),
        ..Default::default()
    };
    for s in 0..ns {
        let (first, last) = (sn_beg[s] as usize, sn_beg[s + 1] as usize - 1);
        tmp.clear();
        for j in first..=last {
            for &w in &adj[ord[j] as usize] {
                let k = pos[w as usize];
                if k as usize > last && mark[k as usize] != s as u32 {
                    mark[k as usize] = s as u32;
                    tmp.push(k);
                }
            }
        }
        for &c in &children[children_beg[s] as usize..children_beg[s + 1] as usize] {
            let c = c as usize;
            for &k in &rows[rbeg[c] as usize..rbeg[c + 1] as usize] {
                if k as usize > last && mark[k as usize] != s as u32 {
                    mark[k as usize] = s as u32;
                    tmp.push(k);
                }
            }
        }
        tmp.sort_unstable();
        debug_assert_eq!(tmp.len() as u64, cc[last], "row count of supernode {s}");
        rows.extend_from_slice(&tmp);
        rbeg.push(rows.len() as u64);
        let w = (last - first + 1) as u64;
        let r = tmp.len() as u64;
        size.entries += w * w + 2 * w * r;
        let f = dense_fma(w, r);
        size.fma += f;
        if w >= WIDE {
            size.fma_wide += f;
        }
    }
    size.index_words = rows.len() as u64;
    let piv_row: Vec<u32> = ord.iter().map(|&c| mrow[c as usize]).collect();
    BlockSym {
        n,
        piv_row,
        piv_col: ord,
        sn_beg,
        sn_parent,
        rbeg,
        rows,
        size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Pattern;

    /// Brute-force symmetric fill: eliminate in step order on a dense boolean matrix.
    fn brute(adj: &[Vec<u32>], ord: &[u32]) -> Vec<Vec<bool>> {
        let n = ord.len();
        let mut pos = vec![0usize; n];
        for (i, &v) in ord.iter().enumerate() {
            pos[v as usize] = i;
        }
        let mut m = vec![vec![false; n]; n];
        for v in 0..n {
            for &w in &adj[v] {
                m[pos[v]][pos[w as usize]] = true;
            }
        }
        for k in 0..n {
            let nb: Vec<usize> = (k + 1..n).filter(|&i| m[i][k]).collect();
            for &i in &nb {
                for &j in &nb {
                    if i != j {
                        m[i][j] = true;
                    }
                }
            }
        }
        m
    }

    fn lcg(seed: &mut u64) -> u64 {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *seed >> 33
    }

    fn random_pattern(n: usize, extra: usize, seed: &mut u64) -> Pattern {
        let mut entries: Vec<(u32, u32)> = (0..n as u32).map(|i| (i, i)).collect();
        for _ in 0..extra {
            let (a, b) = ((lcg(seed) % n as u64) as u32, (lcg(seed) % n as u64) as u32);
            entries.push((a, b));
            entries.push((b, a));
        }
        Pattern {
            n,
            entries,
            nonlinear_row: vec![],
            nonlinear_col: vec![],
        }
    }

    #[test]
    fn dense_fma_formula() {
        for w in 1..6u64 {
            for r in 0..6u64 {
                let direct: u64 = (0..w).map(|k| ((w - 1 - k) + r).pow(2)).sum();
                assert_eq!(dense_fma(w, r), direct, "w {w} r {r}");
            }
        }
    }

    /// The block structure covers the exact symmetric fill (of the grouped unit graph), row
    /// counts match, sizes add up, every group lies inside one supernode.
    #[test]
    fn block_structure_covers_fill() {
        let mut seed = 7u64;
        for case in 0..60 {
            let n = 5 + case * 7 % 300;
            let mut p = random_pattern(n, n + case * 3, &mut seed);
            // drop some diagonals: those unknowns become branches (grouped)
            p.entries
                .retain(|&(r, c)| r != c || (r as usize * 7 + case) % 5 != 0);
            let csr = Csr::build(&p).unwrap();
            let b = analyze(&csr, &[]).unwrap();
            let gid = groups(&csr, &[]);
            let adj = grouped_adjacency(&csr, &gid).unwrap();
            let ord = &b.piv_col;
            assert_eq!(&b.piv_row, ord, "units are the unknowns");
            let m = brute(&adj, ord);
            let mut sn_of = vec![0usize; n];
            for s in 0..b.sn_beg.len() - 1 {
                for j in b.sn_beg[s]..b.sn_beg[s + 1] {
                    sn_of[j as usize] = s;
                }
            }
            let mut gsn = vec![usize::MAX; n];
            for j in 0..n {
                let g = gid[ord[j] as usize] as usize;
                assert!(
                    gsn[g] == usize::MAX || gsn[g] == sn_of[j],
                    "case {case}: group {g} split"
                );
                gsn[g] = sn_of[j];
            }
            let mut unpadded = 0u64;
            for j in 0..n {
                let s = sn_of[j];
                let last = b.sn_beg[s + 1] as usize - 1;
                let rs = &b.rows[b.rbeg[s] as usize..b.rbeg[s + 1] as usize];
                let mut c = 0u64;
                for i in j + 1..n {
                    if m[i][j] {
                        c += 1;
                        assert!(
                            i <= last || rs.binary_search(&(i as u32)).is_ok(),
                            "case {case}: fill ({i},{j}) outside supernode {s}"
                        );
                    }
                }
                unpadded += c * c;
            }
            assert_eq!(unpadded, b.size.fma_unpadded, "case {case}");
            assert!(b.size.fma >= b.size.fma_unpadded);
        }
    }

    #[test]
    fn analysis_is_deterministic() {
        let mut seed = 11u64;
        let p = random_pattern(2000, 3000, &mut seed);
        let csr = Csr::build(&p).unwrap();
        let a = analyze(&csr, &[]).unwrap();
        let b = analyze(&csr, &[]).unwrap();
        assert_eq!(a.piv_col, b.piv_col);
        assert_eq!(a.sn_beg, b.sn_beg);
        assert_eq!(a.size, b.size);
    }
}
