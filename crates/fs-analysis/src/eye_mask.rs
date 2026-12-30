//! The eye mask of the [`crate::eye`] analysis: keep-out regions the user writes into a small
//! text file, and the exact test of the piecewise-linear waveform against them. The project
//! ships no mask of any standard.
//!
//! ```text
//! # one statement per line; '#' starts a comment; numbers may carry SPICE suffixes
//! x ui                 # polygon times in UI (default) or s; 0 and 1 are the crossings
//! y volt               # levels in the trace's unit (default, "volt") or norm
//! margin 10            # percent (default 0; --margin overrides it)
//! top 1.3              # the waveform must stay at or below this level
//! bottom -0.3          # ... at or above this one
//! polygon 0.25,0.5 0.4,0.75 0.6,0.75 0.75,0.5 0.6,0.25 0.4,0.25
//! ```
//!
//! * **Axes.** x = 0 is the mean crossing at the start of the bit, x = 1 the one at its end (the
//!   eye centre is 0.5); with `x s` the times are seconds from the crossing at the start. With
//!   `y norm` level 0 is 0 and level 1 is 1 (the measured levels of that signal and run).
//! * **Polygons** (any number) are convex, given by 3 or more vertices x,y in order (either
//!   direction). A waveform that enters the *interior* of a polygon hits it; touching the edge
//!   (to [`TOUCH`] of the polygon's size) is no hit. A concave region is written as several
//!   convex ones.
//! * **Margin** m (percent / 100) grows every region: a polygon is scaled by 1 + m about the
//!   mean of its vertices; the top limit moves to top - m (top - level 1), the bottom limit to
//!   bottom + m (level 0 - bottom), so 100 % puts them on level 1 and level 0. A negative margin
//!   (> -100 %) shrinks the regions.
//! * **Largest passing margin**: with the gauge G(P) of a polygon (the scale at which its edge
//!   passes through P) it is min G - 1 over every point of the waveform, for a limit the margin at
//!   which it touches the waveform's extreme; the mask's is the smallest over its regions.

/// Waveform points closer to a region's edge than this fraction of its size touch it (no hit):
/// far above the rounding of the folded time, far below any drawn mask.
pub const TOUCH: f64 = 1e-9;

/// Most vertices of one polygon and most polygons of one mask.
pub const MAX_VERTICES: usize = 1000;

/// A mask as written.
#[derive(Debug, Clone, PartialEq)]
pub struct Mask {
    /// Polygon times in s (else UI).
    pub x_seconds: bool,
    /// Levels relative to level 0 / level 1 (else in the trace's unit).
    pub y_norm: bool,
    /// Margin in percent.
    pub margin: f64,
    pub top: Option<f64>,
    pub bottom: Option<f64>,
    pub polygons: Vec<Vec<[f64; 2]>>,
}

/// Twice the signed area of the triangle a, b, c.
fn cross(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// Err when `p` is not a convex polygon with a non-empty interior.
fn check_convex(p: &[[f64; 2]]) -> Result<(), String> {
    let n = p.len();
    if n < 3 {
        return Err(format!("a polygon needs 3 or more vertices, got {n}"));
    }
    if n > MAX_VERTICES {
        return Err(format!("{n} vertices, at most {MAX_VERTICES}"));
    }
    // orientation from the total area; every vertex on the inner side of every edge
    let area: f64 = (1..n - 1).map(|i| cross(p[0], p[i], p[i + 1])).sum();
    if !(area.is_finite() && area != 0.0) {
        return Err("the polygon has no area".into());
    }
    let sg = if area > 0.0 { 1.0 } else { -1.0 };
    for i in 0..n {
        let (a, b) = (p[i], p[(i + 1) % n]);
        if a == b {
            return Err(format!("vertex {} is repeated", i + 1));
        }
        for &c in p {
            // the rounding of a straight-line vertex is no concavity
            if sg * cross(a, b, c) < -1e-12 * area.abs() {
                return Err(
                    "the polygon is not convex, or its vertices are not in order (split a \
                     concave region into convex polygons)"
                        .into(),
                );
            }
        }
    }
    Ok(())
}

impl Mask {
    /// Parses a mask file (module docs); `num` reads one number (the caller's SPICE suffixes).
    pub fn parse(text: &str, num: &dyn Fn(&str) -> Option<f64>) -> Result<Mask, String> {
        let mut m = Mask {
            x_seconds: false,
            y_norm: false,
            margin: 0.0,
            top: None,
            bottom: None,
            polygons: vec![],
        };
        let mut seen: Vec<String> = vec![];
        for (i, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
            let mut w = line.split_whitespace();
            let Some(key) = w.next() else { continue };
            let key = key.to_ascii_lowercase();
            let args: Vec<&str> = w.collect();
            let at = |e: String| format!("line {}: {e}", i + 1);
            let number = |s: &str| {
                num(s)
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| at(format!("{s}: not a number")))
            };
            if key == "polygon" {
                let mut p = Vec::with_capacity(args.len());
                for a in &args {
                    let (x, y) = a
                        .split_once(',')
                        .ok_or_else(|| at(format!("{a}: need a vertex X,Y (no space inside)")))?;
                    p.push([number(x)?, number(y)?]);
                }
                check_convex(&p).map_err(at)?;
                if m.polygons.len() >= MAX_VERTICES {
                    return Err(at(format!("more than {MAX_VERTICES} polygons")));
                }
                m.polygons.push(p);
                continue;
            }
            if seen.contains(&key) {
                return Err(at(format!("a second '{key}'")));
            }
            let [arg] = args[..] else {
                return Err(at(format!(
                    "'{key}': need x, y, margin, top or bottom with one value, or polygon with \
                     vertices X,Y"
                )));
            };
            let word = arg.to_ascii_lowercase();
            match key.as_str() {
                "x" => {
                    m.x_seconds = match word.as_str() {
                        "ui" => false,
                        "s" => true,
                        _ => return Err(at(format!("x {arg}: need ui or s"))),
                    }
                }
                "y" => {
                    m.y_norm = match word.as_str() {
                        "volt" => false,
                        "norm" => true,
                        _ => return Err(at(format!("y {arg}: need volt or norm"))),
                    }
                }
                "margin" => {
                    m.margin = number(arg.strip_suffix('%').unwrap_or(arg))?;
                    check_margin(m.margin).map_err(at)?;
                }
                "top" => m.top = Some(number(arg)?),
                "bottom" => m.bottom = Some(number(arg)?),
                _ => {
                    return Err(at(format!(
                        "unknown statement '{key}' (x, y, margin, top, bottom, polygon)"
                    )));
                }
            }
            seen.push(key);
        }
        if m.top.is_none() && m.bottom.is_none() && m.polygons.is_empty() {
            return Err("the mask is empty (no polygon, top or bottom)".into());
        }
        if let (Some(t), Some(b)) = (m.top, m.bottom) {
            if t <= b {
                return Err(format!("top {t} is not above bottom {b}"));
            }
        }
        if !m.x_seconds {
            for (k, p) in m.polygons.iter().enumerate() {
                check_span(p, k)?;
            }
        }
        Ok(m)
    }
}

/// Err for a margin (percent) at or below -100 %.
pub fn check_margin(m: f64) -> Result<(), String> {
    if m.is_finite() && m > -100.0 {
        Ok(())
    } else {
        Err(format!("margin {m} %: need more than -100 %"))
    }
}

/// Err when polygon `k` (times in UI) leaves the folded trace [-0.5, 1.5].
fn check_span(p: &[[f64; 2]], k: usize) -> Result<(), String> {
    match p.iter().find(|v| !(-0.5..=1.5).contains(&v[0])) {
        Some(v) => Err(format!(
            "polygon {}: x = {} UI is outside the 2 UI of the eye (-0.5 to 1.5)",
            k + 1,
            v[0]
        )),
        None => Ok(()),
    }
}

/// One edge of a scaled polygon as a linear function of the point: `nx (x - cx) + ny (y - cy)`,
/// 1 on the edge, 0 at the centre.
#[derive(Debug, Clone, Copy)]
struct Side {
    nx: f64,
    ny: f64,
}

#[derive(Debug, Clone)]
enum Shape {
    Polygon {
        c: [f64; 2],
        sides: Vec<Side>,
        /// A point below this gauge is inside at the applied margin.
        gauge: f64,
    },
    /// Forbidden above (`up`) or below `at`; `span` = distance of the drawn limit from
    /// level 1 (up) or level 0.
    Limit {
        up: bool,
        drawn: f64,
        at: f64,
        span: f64,
    },
}

/// A region placed on one signal's eye, with its results.
#[derive(Debug, Clone)]
struct Region {
    name: String,
    shape: Shape,
    hits: usize,
    /// (time, x in UI, level) of the first entry.
    first: Option<[f64; 3]>,
    /// As tested, for a picture: the vertices (x in UI, level), or the level of a limit.
    polygon: Vec<[f64; 2]>,
    limit: Option<f64>,
    /// Smallest scale (1 + margin) at which the region touches the waveform so far.
    gauge: f64,
}

/// The result of one region.
#[derive(Debug, Clone, PartialEq)]
pub struct RegionResult {
    pub name: String,
    /// Bits whose trace enters the region.
    pub hits: usize,
    /// (time, x in UI, level) of the first entry.
    pub first: Option<[f64; 3]>,
    /// Largest margin (ratio) that still passes; None when a limit does not clear its level.
    pub max_margin: Option<f64>,
    /// The region as tested, margin included: the vertices (x in UI, level) of a polygon, or the
    /// level of a limit.
    pub polygon: Vec<[f64; 2]>,
    pub limit: Option<f64>,
}

/// The result of a mask on one signal and run.
#[derive(Debug, Clone, PartialEq)]
pub struct MaskResult {
    /// Applied margin (percent).
    pub margin: f64,
    /// Bits tested, and bits that hit any region.
    pub bits: usize,
    pub hits: usize,
    /// (time, x in UI, level) of the first entry into any region.
    pub first: Option<[f64; 3]>,
    pub max_margin: Option<f64>,
    pub regions: Vec<RegionResult>,
}

impl MaskResult {
    pub fn pass(&self) -> bool {
        self.hits == 0
    }
}

/// A mask placed on one signal's eye.
#[derive(Debug, Clone)]
pub struct Placed {
    margin: f64,
    regions: Vec<Region>,
    bits: usize,
    hits: usize,
}

/// One straight piece of the folded waveform: (t, x in UI, level) at both ends.
pub type Piece = [[f64; 3]; 2];

/// The part of [0, 1] where the linear function from `a` to `b` is below `s`.
fn below(a: f64, b: f64, s: f64, lo: &mut f64, hi: &mut f64) {
    if a < s && b < s {
        return;
    }
    if a >= s && b >= s {
        *hi = -1.0;
        return;
    }
    let l = (s - a) / (b - a);
    if a < s {
        if l < *hi {
            *hi = l;
        }
    } else if l > *lo {
        *lo = l;
    }
}

/// Minimum over [0, 1] of the largest of the linear functions a_i + (b_i - a_i) l: the upper
/// envelope is convex, so walk down it from l = 0 until it rises.
fn min_of_max(v: &[(f64, f64)]) -> f64 {
    // the active line: largest value, then the steepest rise
    let (mut l, mut val, mut slope) = (0.0, f64::NEG_INFINITY, 0.0);
    for &(a, b) in v {
        if a > val || (a == val && b - a > slope) {
            (val, slope) = (a, b - a);
        }
    }
    while slope < 0.0 && l < 1.0 {
        // the next line that overtakes the active one
        let mut next: Option<(f64, f64)> = None;
        for &(a, b) in v {
            let d = b - a;
            if d <= slope {
                continue;
            }
            let gap = val - (a + d * l);
            let step = if gap > 0.0 { gap / (d - slope) } else { 0.0 };
            if next.is_none_or(|(s, n)| step < s || (step == s && d > n)) {
                next = Some((step, d));
            }
        }
        match next {
            Some((s, d)) if l + s < 1.0 => {
                l += s;
                val += slope * s;
                slope = d;
            }
            _ => {
                val += slope * (1.0 - l);
                l = 1.0;
            }
        }
    }
    val
}

impl Mask {
    /// Places the mask on an eye with these levels and unit interval, at `margin` percent.
    pub fn place(&self, level0: f64, level1: f64, ui: f64, percent: f64) -> Result<Placed, String> {
        let margin = percent / 100.0;
        let yv = |y: f64| {
            if self.y_norm {
                level0 + y * (level1 - level0)
            } else {
                y
            }
        };
        let mut regions = vec![];
        for (k, p) in self.polygons.iter().enumerate() {
            let p: Vec<[f64; 2]> = p
                .iter()
                .map(|v| [if self.x_seconds { v[0] / ui } else { v[0] }, yv(v[1])])
                .collect();
            check_span(&p, k)?;
            let n = p.len() as f64;
            let c = [
                p.iter().map(|v| v[0]).sum::<f64>() / n,
                p.iter().map(|v| v[1]).sum::<f64>() / n,
            ];
            let mut sides = vec![];
            for i in 0..p.len() {
                let (a, b) = (p[i], p[(i + 1) % p.len()]);
                let (nx, ny) = (b[1] - a[1], a[0] - b[0]);
                let d = nx * (a[0] - c[0]) + ny * (a[1] - c[1]);
                if !(d.is_finite() && d != 0.0) {
                    return Err(format!("polygon {}: no area on this eye", k + 1));
                }
                sides.push(Side {
                    nx: nx / d,
                    ny: ny / d,
                });
            }
            regions.push(Region {
                name: format!("polygon {}", k + 1),
                shape: Shape::Polygon {
                    c,
                    sides,
                    gauge: (1.0 + margin) * (1.0 - TOUCH),
                },
                hits: 0,
                first: None,
                polygon: p
                    .iter()
                    .map(|v| [0, 1].map(|i| c[i] + (1.0 + margin) * (v[i] - c[i])))
                    .collect(),
                limit: None,
                gauge: f64::INFINITY,
            });
        }
        for (up, lim) in [(true, self.top), (false, self.bottom)] {
            let Some(l) = lim else { continue };
            let l = yv(l);
            let span = if up { l - level1 } else { level0 - l };
            // a limit that does not clear its level (1 for top, 0 for bottom) is tested as drawn
            let m = if span > 0.0 { margin } else { 0.0 };
            let slack = TOUCH * (level1 - level0).abs();
            let at = if up {
                l - m * span + slack
            } else {
                l + m * span - slack
            };
            regions.push(Region {
                name: (if up { "top" } else { "bottom" }).into(),
                shape: Shape::Limit {
                    up,
                    drawn: l,
                    at,
                    span,
                },
                hits: 0,
                first: None,
                polygon: vec![],
                limit: Some(if up { l - m * span } else { l + m * span }),
                gauge: f64::INFINITY,
            });
        }
        Ok(Placed {
            margin: percent,
            regions,
            bits: 0,
            hits: 0,
        })
    }
}

impl Placed {
    /// Tests one bit: `pieces` its 2 UI trace (polygons), `own` marks the pieces of its own UI
    /// (the limits: each instant once).
    pub fn bit(&mut self, pieces: &[(Piece, bool)]) {
        self.bits += 1;
        let mut any = false;
        let mut f: Vec<(f64, f64)> = vec![];
        for r in &mut self.regions {
            let mut entered = false;
            for &([p, q], own) in pieces {
                let (mut lo, mut hi) = (0.0f64, 1.0f64);
                match &r.shape {
                    Shape::Polygon { c, sides, gauge } => {
                        f.clear();
                        f.extend(sides.iter().map(|s| {
                            (
                                s.nx * (p[1] - c[0]) + s.ny * (p[2] - c[1]),
                                s.nx * (q[1] - c[0]) + s.ny * (q[2] - c[1]),
                            )
                        }));
                        // one side beyond the smallest gauge so far at both ends: cannot matter
                        let bar = if r.gauge > *gauge { r.gauge } else { *gauge };
                        if f.iter().any(|&(a, b)| a >= bar && b >= bar) {
                            continue;
                        }
                        let g = min_of_max(&f);
                        if g < r.gauge {
                            r.gauge = g;
                        }
                        if entered {
                            continue;
                        }
                        for &(a, b) in &f {
                            below(a, b, *gauge, &mut lo, &mut hi);
                        }
                    }
                    Shape::Limit {
                        up,
                        drawn,
                        at,
                        span,
                    } => {
                        if !own {
                            continue;
                        }
                        let sg = if *up { -1.0 } else { 1.0 };
                        let ext = if sg * p[2] < sg * q[2] { p[2] } else { q[2] };
                        let g = 1.0 + sg * (ext - drawn) / span;
                        if g < r.gauge {
                            r.gauge = g;
                        }
                        if entered {
                            continue;
                        }
                        below(sg * p[2], sg * q[2], sg * at, &mut lo, &mut hi);
                    }
                }
                if lo < hi {
                    entered = true;
                    let at = |i: usize| p[i] + (q[i] - p[i]) * lo;
                    if r.first.is_none_or(|v| at(0) < v[0]) {
                        r.first = Some([at(0), at(1), at(2)]);
                    }
                }
            }
            if entered {
                r.hits += 1;
                any = true;
            }
        }
        if any {
            self.hits += 1;
        }
    }

    /// The result (the bits tested so far).
    pub fn finish(self) -> MaskResult {
        let regions: Vec<RegionResult> = self
            .regions
            .into_iter()
            .map(|r| RegionResult {
                max_margin: match r.shape {
                    Shape::Limit { span, .. } if span <= 0.0 => None,
                    _ => Some(r.gauge - 1.0).filter(|m| m.is_finite()),
                },
                name: r.name,
                hits: r.hits,
                first: r.first,
                polygon: r.polygon,
                limit: r.limit,
            })
            .collect();
        let first = regions
            .iter()
            .filter_map(|r| r.first)
            .reduce(|a, b| if b[0] < a[0] { b } else { a });
        let max_margin = regions
            .iter()
            .map(|r| r.max_margin)
            .reduce(|a, b| {
                Some(match (a?, b?) {
                    (a, b) if b < a => b,
                    (a, _) => a,
                })
            })
            .flatten();
        MaskResult {
            margin: self.margin,
            bits: self.bits,
            hits: self.hits,
            first,
            max_margin,
            regions,
        }
    }
}
