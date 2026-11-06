//! Nested dissection for the block LU path.
//!
//! Integer-only and deterministic: every decision is a function of the graph and the vertex
//! indices (no randomness, no floating point, no hash iteration), so the order is identical on
//! every platform. Multilevel scheme:
//! 1. coarsen by heavy-edge matching (visit by ascending (degree, index); partner: heaviest edge,
//!    then lightest vertex, then smallest index; a coarse vertex never exceeds `maxvw`),
//! 2. bisect the coarsest graph by greedy graph growing from fixed seeds, each refined by FM,
//! 3. uncoarsen with boundary FM edge refinement at every level,
//! 4. turn the edge cut into a minimum vertex cover (Hopcroft-Karp, König),
//! 5. refine the vertex separator with node FM,
//!    and compare with a second candidate (the coarsest vertex separator, node-FM refined at
//!    every level); keep the smaller separator (weight, balance, then the first),
//! 6. recurse on both sides (connected components separately); order = side 0, side 1,
//!    separator (ascending index); parts of at most `LEAF` vertices are ordered by exact minimum
//!    degree (explicit fill, ties to the smallest index).
#![forbid(unsafe_code)]

use std::cmp::Reverse;
use std::collections::BTreeSet;

use crate::pattern::NONE;

/// Parts of at most this many vertices are ordered by minimum degree.
pub(crate) const LEAF: usize = 200;
/// Coarsening stops at this many vertices.
const COARSEN_TO: usize = 100;
/// FM passes per level.
const FM_PASSES: usize = 8;

/// Symmetric graph (CSR), no self loops, neighbours ascending, positive weights.
#[derive(Clone, Debug, Default)]
pub(crate) struct Graph {
    pub xadj: Vec<u32>,
    pub adj: Vec<u32>,
    pub ew: Vec<u32>,
    pub vw: Vec<u32>,
}

impl Graph {
    #[inline]
    pub fn n(&self) -> usize {
        self.vw.len()
    }
    #[inline]
    fn range(&self, v: usize) -> std::ops::Range<usize> {
        self.xadj[v] as usize..self.xadj[v + 1] as usize
    }
    #[inline]
    fn deg(&self, v: usize) -> u32 {
        self.xadj[v + 1] - self.xadj[v]
    }
    fn total(&self) -> u64 {
        self.vw.iter().map(|&w| w as u64).sum()
    }
    /// Unit-weight graph from sorted, deduplicated adjacency lists without self loops.
    pub fn from_lists(lists: &[Vec<u32>]) -> Graph {
        let mut xadj = Vec::with_capacity(lists.len() + 1);
        xadj.push(0u32);
        let m: usize = lists.iter().map(|l| l.len()).sum();
        let mut adj = Vec::with_capacity(m);
        for l in lists {
            adj.extend_from_slice(l);
            xadj.push(adj.len() as u32);
        }
        Graph {
            xadj,
            ew: vec![1; adj.len()],
            adj,
            vw: vec![1; lists.len()],
        }
    }
}

/// Separator construction: 0 = edge bisection refined at every level, then vertex cover + node
/// FM at the finest level; 1 = vertex separator at the coarsest level projected and node-FM
/// refined at every level; 2 = both, keep the better (separator weight, then balance, then 0).
pub(crate) const DEFAULT_VARIANT: u8 = 2;

/// Nested-dissection order of the vertices of `g` (unit weights expected at the top level).
pub(crate) fn nd_order_with(g: &Graph, variant: u8) -> Vec<u32> {
    let n = g.n();
    let mut order = Vec::with_capacity(n);
    let mut loc = vec![NONE; n];
    let all: Vec<u32> = (0..n as u32).collect();
    nd_rec(g, &all, &mut loc, &mut order, variant);
    debug_assert_eq!(order.len(), n);
    order
}

fn nd_rec(g: &Graph, verts: &[u32], loc: &mut [u32], order: &mut Vec<u32>, variant: u8) {
    if verts.len() <= LEAF {
        leaf_md(g, verts, loc, order);
        return;
    }
    let sub = induced(g, verts, loc);
    // connected components, numbered by their smallest vertex
    let (comp, ncomp) = components(&sub);
    if ncomp > 1 {
        let mut lists: Vec<Vec<u32>> = vec![Vec::new(); ncomp];
        for (i, &v) in verts.iter().enumerate() {
            lists[comp[i] as usize].push(v);
        }
        drop(sub);
        for l in &lists {
            nd_rec(g, l, loc, order, variant);
        }
        return;
    }
    let part = separator(&sub, variant);
    drop(sub);
    let mut sides: [Vec<u32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for (i, &v) in verts.iter().enumerate() {
        sides[part[i] as usize].push(v);
    }
    if sides[0].is_empty() || sides[1].is_empty() {
        // no useful separator (e.g. a clique): order the whole part by minimum degree
        leaf_md(g, verts, loc, order);
        return;
    }
    let [a, b, s] = sides;
    nd_rec(g, &a, loc, order, variant);
    nd_rec(g, &b, loc, order, variant);
    order.extend_from_slice(&s);
}

/// Subgraph induced by `verts` (ascending); local index i = verts[i]. `loc` is all NONE on entry
/// and on exit.
fn induced(g: &Graph, verts: &[u32], loc: &mut [u32]) -> Graph {
    for (i, &v) in verts.iter().enumerate() {
        loc[v as usize] = i as u32;
    }
    let mut xadj = Vec::with_capacity(verts.len() + 1);
    xadj.push(0u32);
    let mut adj = Vec::new();
    let mut ew = Vec::new();
    for &v in verts {
        for q in g.range(v as usize) {
            let l = loc[g.adj[q] as usize];
            if l != NONE {
                adj.push(l);
                ew.push(g.ew[q]);
            }
        }
        xadj.push(adj.len() as u32);
    }
    let vw = verts.iter().map(|&v| g.vw[v as usize]).collect();
    for &v in verts {
        loc[v as usize] = NONE;
    }
    Graph { xadj, adj, ew, vw }
}

fn components(g: &Graph) -> (Vec<u32>, usize) {
    let n = g.n();
    let mut comp = vec![NONE; n];
    let mut nc = 0u32;
    let mut queue = Vec::new();
    for s in 0..n {
        if comp[s] != NONE {
            continue;
        }
        comp[s] = nc;
        queue.clear();
        queue.push(s as u32);
        let mut h = 0;
        while h < queue.len() {
            let v = queue[h] as usize;
            h += 1;
            for q in g.range(v) {
                let u = g.adj[q] as usize;
                if comp[u] == NONE {
                    comp[u] = nc;
                    queue.push(u as u32);
                }
            }
        }
        nc += 1;
    }
    (comp, nc as usize)
}

/// Exact minimum degree with explicit fill on the subgraph `verts`; ties to the smallest index.
fn leaf_md(g: &Graph, verts: &[u32], loc: &mut [u32], order: &mut Vec<u32>) {
    let sub = induced(g, verts, loc);
    let n = sub.n();
    let mut adj: Vec<Vec<u32>> = (0..n)
        .map(|v| sub.range(v).map(|q| sub.adj[q]).collect())
        .collect();
    let mut set: BTreeSet<(u32, u32)> = (0..n).map(|v| (adj[v].len() as u32, v as u32)).collect();
    let mut merged: Vec<u32> = Vec::new();
    while let Some((_, best)) = set.pop_first() {
        let best = best as usize;
        order.push(verts[best]);
        let nb = std::mem::take(&mut adj[best]);
        for &x in &nb {
            let x = x as usize;
            set.remove(&(adj[x].len() as u32, x as u32));
            merged.clear();
            let (a, b) = (&adj[x], &nb);
            let (mut i, mut j) = (0, 0);
            while i < a.len() || j < b.len() {
                let v = if j >= b.len() || (i < a.len() && a[i] < b[j]) {
                    i += 1;
                    a[i - 1]
                } else if i >= a.len() || b[j] < a[i] {
                    j += 1;
                    b[j - 1]
                } else {
                    i += 1;
                    j += 1;
                    a[i - 1]
                };
                if v as usize != x && v as usize != best {
                    merged.push(v);
                }
            }
            std::mem::swap(&mut adj[x], &mut merged);
            set.insert((adj[x].len() as u32, x as u32));
        }
    }
}

/// Vertex separator of a connected graph: part 0 / 1 / 2 (= separator) per vertex.
fn separator(g: &Graph, variant: u8) -> Vec<u8> {
    let total = g.total();
    let maxvw = (3 * total / (2 * COARSEN_TO as u64)).max(1);
    let mut levels: Vec<(Graph, Vec<u32>)> = Vec::new();
    loop {
        let fine = levels.last().map(|l| &l.0).unwrap_or(g);
        if fine.n() <= COARSEN_TO {
            break;
        }
        let (cmap, cn) = hem(fine, maxvw);
        if cn * 20 > fine.n() * 19 {
            break;
        }
        let cg = contract(fine, &cmap, cn);
        levels.push((cg, cmap));
    }
    let coarsest = levels.last().map(|l| &l.0).unwrap_or(g);
    let part0 = initial_bisection(coarsest);
    let node = (variant != 0).then(|| {
        let mut p3 = vertex_cover(coarsest, &part0);
        fm_node(coarsest, &mut p3);
        for i in (0..levels.len()).rev() {
            let fine = if i == 0 { g } else { &levels[i - 1].0 };
            let cmap = &levels[i].1;
            p3 = (0..fine.n()).map(|v| p3[cmap[v] as usize]).collect();
            fm_node(fine, &mut p3);
        }
        p3
    });
    if variant == 1 {
        return node.unwrap();
    }
    let mut part = part0;
    for i in (0..levels.len()).rev() {
        let fine = if i == 0 { g } else { &levels[i - 1].0 };
        let cmap = &levels[i].1;
        part = (0..fine.n()).map(|v| part[cmap[v] as usize]).collect();
        fm_edge(fine, &mut part);
    }
    drop(levels);
    let mut p3 = vertex_cover(g, &part);
    fm_node(g, &mut p3);
    match node {
        Some(q) if sep_score(g, &q) < sep_score(g, &p3) => q,
        _ => p3,
    }
}

fn sep_score(g: &Graph, p: &[u8]) -> (u64, u64) {
    let mut w = [0u64; 3];
    for v in 0..g.n() {
        w[p[v] as usize] += g.vw[v] as u64;
    }
    (w[2], w[0].abs_diff(w[1]))
}

/// Heavy-edge matching; returns (fine -> coarse map, coarse count). Coarse vertices are numbered
/// by their smallest fine vertex.
fn hem(g: &Graph, maxvw: u64) -> (Vec<u32>, usize) {
    let n = g.n();
    let mut visit: Vec<u32> = (0..n as u32).collect();
    visit.sort_unstable_by_key(|&v| (g.deg(v as usize), v));
    let mut m = vec![NONE; n];
    for &v in &visit {
        let v = v as usize;
        if m[v] != NONE {
            continue;
        }
        let mut best = NONE;
        let (mut bw, mut bvw) = (0u32, u32::MAX);
        for q in g.range(v) {
            let u = g.adj[q] as usize;
            if m[u] != NONE || g.vw[u] as u64 + g.vw[v] as u64 > maxvw {
                continue;
            }
            let w = g.ew[q];
            if w > bw || (w == bw && g.vw[u] < bvw) {
                best = u as u32;
                bw = w;
                bvw = g.vw[u];
            }
        }
        if best != NONE {
            m[v] = best;
            m[best as usize] = v as u32;
        } else {
            m[v] = v as u32;
        }
    }
    let mut cmap = vec![NONE; n];
    let mut cn = 0u32;
    for v in 0..n {
        let u = m[v] as usize;
        if u >= v {
            cmap[v] = cn;
            cmap[u] = cn;
            cn += 1;
        }
    }
    (cmap, cn as usize)
}

fn contract(g: &Graph, cmap: &[u32], cn: usize) -> Graph {
    let n = g.n();
    // members of each coarse vertex, ascending
    let mut cbeg = vec![0u32; cn + 1];
    for v in 0..n {
        cbeg[cmap[v] as usize + 1] += 1;
    }
    for c in 0..cn {
        cbeg[c + 1] += cbeg[c];
    }
    let mut fill = cbeg.clone();
    let mut mem = vec![0u32; n];
    for v in 0..n {
        let c = cmap[v] as usize;
        mem[fill[c] as usize] = v as u32;
        fill[c] += 1;
    }
    let mut pos = vec![NONE; cn];
    let mut xadj = Vec::with_capacity(cn + 1);
    xadj.push(0u32);
    let mut adj: Vec<u32> = Vec::with_capacity(g.adj.len());
    let mut ew: Vec<u32> = Vec::with_capacity(g.adj.len());
    let mut vw = vec![0u32; cn];
    let mut tmp: Vec<(u32, u32)> = Vec::new();
    for c in 0..cn {
        tmp.clear();
        for &v in &mem[cbeg[c] as usize..cbeg[c + 1] as usize] {
            vw[c] += g.vw[v as usize];
            for q in g.range(v as usize) {
                let cu = cmap[g.adj[q] as usize];
                if cu as usize == c {
                    continue;
                }
                let p = pos[cu as usize];
                if p == NONE {
                    pos[cu as usize] = tmp.len() as u32;
                    tmp.push((cu, g.ew[q]));
                } else {
                    tmp[p as usize].1 += g.ew[q];
                }
            }
        }
        for &(cu, _) in &tmp {
            pos[cu as usize] = NONE;
        }
        tmp.sort_unstable();
        for &(cu, w) in &tmp {
            adj.push(cu);
            ew.push(w);
        }
        xadj.push(adj.len() as u32);
    }
    Graph { xadj, adj, ew, vw }
}

/// Farthest vertex from `s` by BFS (last vertex of the last level, smallest index within it).
fn bfs_far(g: &Graph, s: usize) -> usize {
    let n = g.n();
    let mut dist = vec![NONE; n];
    dist[s] = 0;
    let mut queue = vec![s as u32];
    let mut h = 0;
    while h < queue.len() {
        let v = queue[h] as usize;
        h += 1;
        for q in g.range(v) {
            let u = g.adj[q] as usize;
            if dist[u] == NONE {
                dist[u] = dist[v] + 1;
                queue.push(u as u32);
            }
        }
    }
    let dmax = dist[*queue.last().unwrap() as usize];
    queue
        .iter()
        .map(|&v| v as usize)
        .filter(|&v| dist[v] == dmax)
        .min()
        .unwrap()
}

fn balance_limit(g: &Graph) -> u64 {
    let total = g.total();
    let maxv = g.vw.iter().copied().max().unwrap_or(1) as u64;
    total / 2 + (total / 20).max(maxv)
}

fn cut_of(g: &Graph, part: &[u8]) -> u64 {
    let mut c = 0u64;
    for v in 0..g.n() {
        for q in g.range(v) {
            if part[g.adj[q] as usize] != part[v] {
                c += g.ew[q] as u64;
            }
        }
    }
    c / 2
}

fn initial_bisection(g: &Graph) -> Vec<u8> {
    let n = g.n();
    let total = g.total();
    let lim = balance_limit(g);
    let p0 = bfs_far(g, 0);
    let p1 = bfs_far(g, p0);
    let mut seeds = vec![p0, p1];
    for i in 0..4 {
        seeds.push(i * n / 4);
    }
    let mut seen = Vec::new();
    let mut best: Option<((u8, u64, u64), Vec<u8>)> = None;
    for &s in &seeds {
        if seen.contains(&s) {
            continue;
        }
        seen.push(s);
        let mut part = vec![1u8; n];
        // gain of a vertex outside the region: edges into the region - edges to the rest
        let mut gain = vec![0i64; n];
        for v in 0..n {
            gain[v] = -(g.range(v).map(|q| g.ew[q] as i64).sum::<i64>());
        }
        let mut q: BTreeSet<(Reverse<i64>, u32)> = BTreeSet::new();
        let mut w0 = 0u64;
        let mut next_free = 0usize;
        let mut cand = Some(s);
        while 2 * w0 < total {
            let v = match cand.take() {
                Some(v) => v,
                None => match q.pop_first() {
                    Some((_, v)) => v as usize,
                    None => {
                        while next_free < n && part[next_free] == 0 {
                            next_free += 1;
                        }
                        if next_free >= n {
                            break;
                        }
                        next_free
                    }
                },
            };
            if part[v] == 0 {
                continue;
            }
            q.remove(&(Reverse(gain[v]), v as u32));
            part[v] = 0;
            w0 += g.vw[v] as u64;
            for e in g.range(v) {
                let u = g.adj[e] as usize;
                if part[u] == 1 {
                    q.remove(&(Reverse(gain[u]), u as u32));
                    gain[u] += 2 * g.ew[e] as i64;
                    q.insert((Reverse(gain[u]), u as u32));
                }
            }
        }
        fm_edge(g, &mut part);
        let w0: u64 = (0..n)
            .filter(|&v| part[v] == 0)
            .map(|v| g.vw[v] as u64)
            .sum();
        let w1 = total - w0;
        let score = ((w0.max(w1) > lim) as u8, cut_of(g, &part), w0.abs_diff(w1));
        if best.as_ref().is_none_or(|b| score < b.0) {
            best = Some((score, part));
        }
    }
    best.unwrap().1
}

/// Boundary FM edge-cut refinement with balance limit; each pass keeps its best prefix.
fn fm_edge(g: &Graph, part: &mut [u8]) {
    let n = g.n();
    let lim = balance_limit(g);
    let limit_moves = (n / 50).clamp(25, 400);
    let mut w = [0u64; 2];
    for v in 0..n {
        w[part[v] as usize] += g.vw[v] as u64;
    }
    let mut gain = vec![0i64; n];
    let mut locked = vec![false; n];
    for _ in 0..FM_PASSES {
        let mut q: [BTreeSet<(Reverse<i64>, u32)>; 2] = [BTreeSet::new(), BTreeSet::new()];
        let mut cut = 0i64;
        for v in 0..n {
            let (mut ed, mut id) = (0i64, 0i64);
            for e in g.range(v) {
                if part[g.adj[e] as usize] != part[v] {
                    ed += g.ew[e] as i64;
                } else {
                    id += g.ew[e] as i64;
                }
            }
            cut += ed;
            gain[v] = ed - id;
            if ed > 0 {
                q[part[v] as usize].insert((Reverse(gain[v]), v as u32));
            }
            locked[v] = false;
        }
        cut /= 2;
        let score =
            |w: &[u64; 2], cut: i64| ((w[0].max(w[1]) > lim) as u8, cut, w[0].abs_diff(w[1]));
        let mut best = score(&w, cut);
        let mut best_len = 0usize;
        let mut moves: Vec<u32> = Vec::new();
        loop {
            let mut pick: Option<(usize, usize, i64)> = None; // (side, v, gain)
            for s in 0..2 {
                // the first entry whose move keeps the other side within the limit, or any
                // move from an over-limit side
                if let Some(&(Reverse(gn), v)) = q[s].first() {
                    let v = v as usize;
                    let ok = w[1 - s] + g.vw[v] as u64 <= lim || w[s] > lim;
                    if !ok {
                        continue;
                    }
                    let better = match pick {
                        None => true,
                        Some((ps, _, pg)) => gn > pg || (gn == pg && w[s] > w[ps]),
                    };
                    if better {
                        pick = Some((s, v, gn));
                    }
                }
            }
            let Some((s, v, gn)) = pick else { break };
            q[s].remove(&(Reverse(gn), v as u32));
            part[v] = (1 - s) as u8;
            locked[v] = true;
            w[s] -= g.vw[v] as u64;
            w[1 - s] += g.vw[v] as u64;
            cut -= gn;
            gain[v] = -gn;
            moves.push(v as u32);
            for e in g.range(v) {
                let u = g.adj[e] as usize;
                if locked[u] {
                    continue;
                }
                let su = part[u] as usize;
                let had = q[su].remove(&(Reverse(gain[u]), u as u32));
                let _ = had;
                // v moved from s to 1-s: for u on side s the edge became external (+2w), on
                // side 1-s internal (-2w)
                let d = 2 * g.ew[e] as i64;
                gain[u] += if su == s { d } else { -d };
                let ext = g.range(u).any(|e2| part[g.adj[e2] as usize] != part[u]);
                if ext {
                    q[su].insert((Reverse(gain[u]), u as u32));
                }
            }
            let sc = score(&w, cut);
            if sc < best {
                best = sc;
                best_len = moves.len();
            }
            if moves.len() - best_len > limit_moves {
                break;
            }
        }
        for &v in moves[best_len..].iter().rev() {
            let v = v as usize;
            let s = part[v] as usize;
            part[v] = (1 - s) as u8;
            w[s] -= g.vw[v] as u64;
            w[1 - s] += g.vw[v] as u64;
        }
        if best_len == 0 {
            break;
        }
    }
}

/// Minimum vertex cover of the cut edges (Hopcroft-Karp + König); part 2 = separator.
fn vertex_cover(g: &Graph, part: &[u8]) -> Vec<u8> {
    let n = g.n();
    let mut p3: Vec<u8> = part.to_vec();
    // left = boundary vertices of side 0, right = of side 1 (local ids into lv / rv)
    let mut lid = vec![NONE; n];
    let mut lv: Vec<u32> = Vec::new();
    let mut rv: Vec<u32> = Vec::new();
    for v in 0..n {
        if g.range(v).any(|q| part[g.adj[q] as usize] != part[v]) {
            if part[v] == 0 {
                lid[v] = lv.len() as u32;
                lv.push(v as u32);
            } else {
                lid[v] = rv.len() as u32;
                rv.push(v as u32);
            }
        }
    }
    let nl = lv.len();
    let nr = rv.len();
    // bipartite adjacency left -> right
    let mut badj_beg = vec![0u32; nl + 1];
    let mut badj: Vec<u32> = Vec::new();
    for (i, &v) in lv.iter().enumerate() {
        for q in g.range(v as usize) {
            let u = g.adj[q] as usize;
            if part[u] == 1 {
                badj.push(lid[u]);
            }
        }
        badj_beg[i + 1] = badj.len() as u32;
    }
    let mut ml = vec![NONE; nl];
    let mut mr = vec![NONE; nr];
    // Hopcroft-Karp
    let mut dist = vec![u32::MAX; nl];
    let mut it = vec![0u32; nl];
    let mut queue: Vec<u32> = Vec::new();
    let mut stack: Vec<u32> = Vec::new();
    loop {
        queue.clear();
        for l in 0..nl {
            if ml[l] == NONE {
                dist[l] = 0;
                queue.push(l as u32);
            } else {
                dist[l] = u32::MAX;
            }
        }
        let mut found = false;
        let mut h = 0;
        while h < queue.len() {
            let l = queue[h] as usize;
            h += 1;
            for q in badj_beg[l] as usize..badj_beg[l + 1] as usize {
                let r = badj[q] as usize;
                let l2 = mr[r];
                if l2 == NONE {
                    found = true;
                } else if dist[l2 as usize] == u32::MAX {
                    dist[l2 as usize] = dist[l] + 1;
                    queue.push(l2);
                }
            }
        }
        if !found {
            break;
        }
        // DFS along layers, iterative
        it[..nl].copy_from_slice(&badj_beg[..nl]);
        for s in 0..nl {
            if ml[s] != NONE {
                continue;
            }
            stack.clear();
            stack.push(s as u32);
            while let Some(&l) = stack.last() {
                let l = l as usize;
                if it[l] == badj_beg[l + 1] {
                    dist[l] = u32::MAX; // dead end
                    stack.pop();
                    continue;
                }
                let r = badj[it[l] as usize] as usize;
                it[l] += 1;
                let l2 = mr[r];
                if l2 == NONE {
                    // augment along the stack
                    let mut r_cur = r as u32;
                    while let Some(lx) = stack.pop() {
                        let prev = ml[lx as usize];
                        ml[lx as usize] = r_cur;
                        mr[r_cur as usize] = lx;
                        r_cur = prev;
                    }
                    break;
                } else if dist[l2 as usize] == dist[l] + 1 {
                    stack.push(l2);
                }
            }
        }
    }
    // König: Z = reachable from unmatched left via alternating paths
    let mut zl = vec![false; nl];
    let mut zr = vec![false; nr];
    queue.clear();
    for l in 0..nl {
        if ml[l] == NONE {
            zl[l] = true;
            queue.push(l as u32);
        }
    }
    let mut h = 0;
    while h < queue.len() {
        let l = queue[h] as usize;
        h += 1;
        for q in badj_beg[l] as usize..badj_beg[l + 1] as usize {
            let r = badj[q] as usize;
            if !zr[r] {
                zr[r] = true;
                let l2 = mr[r];
                if l2 != NONE && !zl[l2 as usize] {
                    zl[l2 as usize] = true;
                    queue.push(l2);
                }
            }
        }
    }
    for l in 0..nl {
        if !zl[l] {
            p3[lv[l] as usize] = 2;
        }
    }
    for r in 0..nr {
        if zr[r] {
            p3[rv[r] as usize] = 2;
        }
    }
    p3
}

/// Node FM: move separator vertices into one side, pulling their neighbours on the other side
/// into the separator; keeps the best prefix of each pass (separator weight, then balance).
fn fm_node(g: &Graph, p: &mut [u8]) {
    let n = g.n();
    let total = g.total();
    let maxv = g.vw.iter().copied().max().unwrap_or(1) as u64;
    let lim = total / 2 + (total / 20).max(maxv);
    let limit_moves = (n / 50).clamp(25, 400);
    let mut w = [0u64; 3];
    for v in 0..n {
        w[p[v] as usize] += g.vw[v] as u64;
    }
    let mut gain = vec![0i64; n];
    let mut locked = vec![false; n];
    let mut fails = 0;
    let mut to = if w[0] <= w[1] { 0usize } else { 1 };
    for _ in 0..2 * FM_PASSES {
        let other = 1 - to;
        let mut q: BTreeSet<(Reverse<i64>, u32)> = BTreeSet::new();
        for v in 0..n {
            locked[v] = false;
            if p[v] == 2 {
                gain[v] = g.vw[v] as i64
                    - g.range(v)
                        .filter(|&e| p[g.adj[e] as usize] as usize == other)
                        .map(|e| g.vw[g.adj[e] as usize] as i64)
                        .sum::<i64>();
                q.insert((Reverse(gain[v]), v as u32));
            }
        }
        let score = |w: &[u64; 3]| (w[2], w[0].abs_diff(w[1]));
        let mut best = score(&w);
        let mut best_len = 0usize;
        // move log: (v, start of its pulled list)
        let mut moves: Vec<(u32, u32)> = Vec::new();
        let mut pulled: Vec<u32> = Vec::new();
        while let Some((Reverse(gn), v)) = q.pop_first() {
            let v = v as usize;
            if locked[v] || p[v] != 2 {
                continue;
            }
            if w[to] + g.vw[v] as u64 > lim {
                continue;
            }
            locked[v] = true;
            let _ = gn;
            p[v] = to as u8;
            w[to] += g.vw[v] as u64;
            w[2] -= g.vw[v] as u64;
            moves.push((v as u32, pulled.len() as u32));
            for e in g.range(v) {
                let u = g.adj[e] as usize;
                if p[u] as usize != other {
                    continue;
                }
                p[u] = 2;
                w[other] -= g.vw[u] as u64;
                w[2] += g.vw[u] as u64;
                pulled.push(u as u32);
                // u left `other`: separator neighbours of u gain vw[u]
                for e2 in g.range(u) {
                    let x = g.adj[e2] as usize;
                    if p[x] == 2 && !locked[x] && x != u {
                        q.remove(&(Reverse(gain[x]), x as u32));
                        gain[x] += g.vw[u] as i64;
                        q.insert((Reverse(gain[x]), x as u32));
                    }
                }
                gain[u] = g.vw[u] as i64
                    - g.range(u)
                        .filter(|&e2| p[g.adj[e2] as usize] as usize == other)
                        .map(|e2| g.vw[g.adj[e2] as usize] as i64)
                        .sum::<i64>();
                q.insert((Reverse(gain[u]), u as u32));
            }
            let sc = score(&w);
            if sc < best {
                best = sc;
                best_len = moves.len();
            }
            if moves.len() - best_len > limit_moves {
                break;
            }
        }
        // roll back
        while moves.len() > best_len {
            let (v, pb) = moves.pop().unwrap();
            for &u in &pulled[pb as usize..] {
                p[u as usize] = other as u8;
                w[other] += g.vw[u as usize] as u64;
                w[2] -= g.vw[u as usize] as u64;
            }
            pulled.truncate(pb as usize);
            p[v as usize] = 2;
            w[to] -= g.vw[v as usize] as u64;
            w[2] += g.vw[v as usize] as u64;
        }
        if best_len == 0 {
            fails += 1;
            if fails == 2 {
                break;
            }
        } else {
            fails = 0;
        }
        to = 1 - to;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(nx: usize, ny: usize) -> Graph {
        let id = |x: usize, y: usize| (y * nx + x) as u32;
        let mut l: Vec<Vec<u32>> = vec![Vec::new(); nx * ny];
        for y in 0..ny {
            for x in 0..nx {
                let v = id(x, y) as usize;
                if x > 0 {
                    l[v].push(id(x - 1, y));
                }
                if y > 0 {
                    l[v].push(id(x, y - 1));
                }
                if x + 1 < nx {
                    l[v].push(id(x + 1, y));
                }
                if y + 1 < ny {
                    l[v].push(id(x, y + 1));
                }
                l[v].sort_unstable();
            }
        }
        Graph::from_lists(&l)
    }

    fn is_perm(o: &[u32], n: usize) -> bool {
        let mut s = vec![false; n];
        o.len() == n
            && o.iter().all(|&v| {
                let f = !s[v as usize];
                s[v as usize] = true;
                f
            })
    }

    #[test]
    fn separator_is_valid() {
        let g = grid(40, 30);
        let p = separator(&g, DEFAULT_VARIANT);
        for v in 0..g.n() {
            for q in g.range(v) {
                let u = g.adj[q] as usize;
                assert!(
                    !(p[v] == 0 && p[u] == 1),
                    "edge {v}-{u} crosses the separator"
                );
            }
        }
        let s = p.iter().filter(|&&x| x == 2).count();
        assert!(s <= 45, "separator {s} on a 40x30 grid");
        let a = p.iter().filter(|&&x| x == 0).count();
        assert!(a * 10 >= g.n() * 3 && a * 10 <= g.n() * 7, "balance {a}");
    }

    /// Platform identity: the order of a fixed irregular graph is pinned by its hash (the same
    /// constant must pass on x86-64 and aarch64).
    #[test]
    fn nd_golden_hash() {
        let (nx, ny) = (90usize, 60usize);
        let g0 = grid(nx, ny);
        let mut l: Vec<Vec<u32>> = (0..g0.n())
            .map(|v| g0.range(v).map(|q| g0.adj[q]).collect())
            .collect();
        let mut seed = 12345u64;
        for _ in 0..400 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let a = ((seed >> 33) % (nx * ny) as u64) as u32;
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let b = ((seed >> 33) % (nx * ny) as u64) as u32;
            if a != b {
                l[a as usize].push(b);
                l[b as usize].push(a);
            }
        }
        for x in l.iter_mut() {
            x.sort_unstable();
            x.dedup();
        }
        let g = Graph::from_lists(&l);
        let mut h = crate::pattern::Fnv::new();
        for v in [0u8, 1, 2] {
            for &x in &nd_order_with(&g, v) {
                h.u32(x);
            }
        }
        assert_eq!(h.0, 17805587520264856877, "nd golden hash");
    }

    #[test]
    fn nd_is_a_deterministic_permutation() {
        let g = grid(70, 50);
        let o1 = nd_order_with(&g, DEFAULT_VARIANT);
        assert!(is_perm(&o1, g.n()));
        assert_eq!(o1, nd_order_with(&g, DEFAULT_VARIANT));
    }
}
