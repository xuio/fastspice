//! The report as one page without any other file: the verdict, the table, the worst case of every
//! test with its waveform, and what was not covered.

use std::fmt::Write as _;

use fs_spec::{fmax, fmin};

use super::judge::Pass;
use super::report::{
    CHANGE_HEADS, CHANGES, Report, TestReport, Word, eng, group_name, heads, lines,
};
use super::spectrum::{self, Spectrum};

/// A curve for the page: the signal of a criterion in the run that decides.
#[derive(Clone, Debug)]
pub struct Curve {
    /// Index into [`Report::tests`].
    pub test: usize,
    pub title: String,
    pub unit: &'static str,
    pub t: Vec<f64>,
    pub y: Vec<f64>,
    /// The same without the disturbance.
    pub quiet: Option<(Vec<f64>, Vec<f64>)>,
    /// Allowed range.
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// The disturbance.
    pub start: f64,
    pub end: f64,
}

impl Curve {
    pub fn limits(&mut self, p: &Pass) {
        self.min = p.limits.min.or(p.limits.peak.map(|v| -v));
        self.max = p.limits.max.or(p.limits.peak);
    }
}

pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

const W: f64 = 720.0;
const H: f64 = 220.0;
/// Room for the axis texts.
const LEFT: f64 = 64.0;
const BOTTOM: f64 = 24.0;

/// Smallest and largest value per pixel column, so that no spike is lost.
fn thin(t: &[f64], y: &[f64], from: f64, to: f64) -> Vec<(f64, f64)> {
    let n = (W - LEFT) as usize;
    let mut out: Vec<(f64, f64)> = Vec::new();
    let mut col: Option<(usize, [(f64, f64); 4])> = None;
    let flush = |c: Option<(usize, [(f64, f64); 4])>, out: &mut Vec<(f64, f64)>| {
        if let Some((_, mut p)) = c {
            // first, lowest, highest, last, in the order of time
            p.sort_by(|a, b| a.0.total_cmp(&b.0));
            for p in p {
                if out.last() != Some(&p) {
                    out.push(p);
                }
            }
        }
    };
    let k0 = t.partition_point(|x| *x < from).saturating_sub(1);
    for (&t, &y) in t.iter().zip(y).skip(k0).take_while(|p| *p.0 <= to) {
        let p = (fmax(t, from), y);
        let k = ((p.0 - from) / (to - from) * n as f64) as usize;
        match &mut col {
            Some((c, v)) if *c == k => {
                if y < v[1].1 {
                    v[1] = p;
                }
                if y > v[2].1 {
                    v[2] = p;
                }
                v[3] = p;
            }
            _ => {
                flush(col.take(), &mut out);
                col = Some((k, [p; 4]));
            }
        }
    }
    flush(col, &mut out);
    out
}

fn svg(c: &Curve, o: &mut String) {
    let len = c.end - c.start;
    let last = c.t.last().copied().unwrap_or(c.end);
    // a little before, and as long again after the disturbance
    let from = fmax(c.start - 0.15 * len, 0.0);
    let to = fmax(fmin(c.end + 1.5 * len, last), c.end);
    let own = thin(&c.t, &c.y, from, to);
    let quiet = c.quiet.as_ref().map(|(t, y)| thin(t, y, from, to));
    let all = own.iter().chain(quiet.iter().flatten()).map(|p| p.1);
    let all = all.chain(c.min).chain(c.max);
    let (mut lo, mut hi) = all.fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
        (fmin(a, v), fmax(b, v))
    });
    if !(lo.is_finite() && hi.is_finite()) || to <= from {
        o.push_str("<p>no curve</p>");
        return;
    }
    let pad = if hi > lo {
        0.06 * (hi - lo)
    } else {
        0.5 + 0.1 * hi.abs()
    };
    (lo, hi) = (lo - pad, hi + pad);
    let x = |t: f64| LEFT + (t - from) / (to - from) * (W - LEFT);
    let y = |v: f64| (hi - v) / (hi - lo) * (H - BOTTOM);
    let _ = write!(
        o,
        "<svg viewBox=\"0 0 {W} {H}\" role=\"img\" aria-label=\"{}\">",
        esc(&c.title)
    );
    let _ = write!(
        o,
        "<rect class=\"on\" x=\"{:.1}\" y=\"0\" width=\"{:.1}\" height=\"{:.1}\"/>",
        x(c.start),
        x(c.end) - x(c.start),
        H - BOTTOM
    );
    for k in 0..=4 {
        let v = lo + (hi - lo) * f64::from(k) / 4.0;
        let _ = write!(
            o,
            "<line class=\"grid\" x1=\"{LEFT}\" x2=\"{W}\" y1=\"{0:.1}\" y2=\"{0:.1}\"/>\
             <text x=\"{1}\" y=\"{2:.1}\" text-anchor=\"end\">{3}</text>",
            y(v),
            LEFT - 6.0,
            (y(v) + 4.0).clamp(10.0, H - BOTTOM),
            esc(&eng(sig(v, hi - lo), c.unit))
        );
        let t = from + (to - from) * f64::from(k) / 4.0;
        let anchor = ["start", "middle", "middle", "middle", "end"][k as usize];
        let _ = write!(
            o,
            "<text x=\"{:.1}\" y=\"{}\" text-anchor=\"{anchor}\">{}</text>",
            x(t),
            H - 6.0,
            esc(&eng(sig(t - c.start, to - from), "s"))
        );
    }
    for v in [c.min, c.max].into_iter().flatten() {
        let _ = write!(
            o,
            "<line class=\"limit\" x1=\"{LEFT}\" x2=\"{W}\" y1=\"{0:.1}\" y2=\"{0:.1}\"/>",
            y(v)
        );
    }
    let mut line = |class: &str, p: &[(f64, f64)]| {
        let _ = write!(o, "<polyline class=\"{class}\" points=\"");
        for &(t, v) in p {
            let _ = write!(o, "{:.1},{:.1} ", x(t), y(v));
        }
        o.push_str("\"/>");
    };
    if let Some(q) = &quiet {
        line("quiet", q);
    }
    line("own", &own);
    o.push_str("</svg>");
}

/// An axis number: three digits of the span.
pub fn sig(v: f64, span: f64) -> f64 {
    let step = fs_libm::pow(10.0, fs_libm::log10(span).floor() - 2.0);
    (v / step).round() * step
}

pub const STYLE: &str = "
:root{color-scheme:light dark;--bg:#fff;--fg:#1c2126;--dim:#5b6570;--line:#d9dee3;--bad:#b3261e;--ok:#1b6e3c;--open:#8a5a00;--own:#1f5fbf;--on:#eef2f7}
@media(prefers-color-scheme:dark){:root{--bg:#14181c;--fg:#e6e9ec;--dim:#9aa5b0;--line:#323a42;--bad:#ff8a80;--ok:#7fd6a0;--open:#f0c060;--own:#8ab4ff;--on:#1e252c}}
body{background:var(--bg);color:var(--fg);font:15px/1.5 system-ui,sans-serif;max-width:1100px;margin:2rem auto;padding:0 1rem}
h1{font-size:1.4rem;margin:0}h2{font-size:1.1rem;margin:2rem 0 .5rem}h3{font-size:1rem;margin:1.5rem 0 .25rem}
.scroll{overflow-x:auto}table{border-collapse:collapse;width:100%;font-variant-numeric:tabular-nums}
th,td{text-align:left;padding:.35rem .6rem;border-bottom:1px solid var(--line);vertical-align:top}th{color:var(--dim);font-weight:600}
.FAIL{color:var(--bad);font-weight:700}.PASS{color:var(--ok);font-weight:700}.INCOMPLETE,.ESTIMATE,.NOT{color:var(--open);font-weight:700}
.dim{color:var(--dim)}svg{width:100%;max-width:720px;height:auto;display:block}svg text{fill:var(--dim);font-size:11px}
.grid{stroke:var(--line);stroke-width:1}.on{fill:var(--on)}.limit{stroke:var(--bad);stroke-dasharray:5 4;stroke-width:1.5}
polyline{fill:none;stroke-width:1.5;stroke-linejoin:round}.own{stroke:var(--own)}.quiet{stroke:var(--dim);stroke-dasharray:2 3}
";

pub fn list(o: &mut String, title: &str, l: &[String]) {
    if l.is_empty() {
        return;
    }
    let _ = write!(o, "<h2>{title}</h2><ul>");
    for x in l {
        let _ = write!(o, "<li>{}</li>", esc(x));
    }
    o.push_str("</ul>");
}

fn name(t: &TestReport) -> String {
    match &t.variant {
        Some(v) => format!("{} + {v}", t.test),
        None => t.test.clone(),
    }
}

/// The start of a page, up to its heading.
pub fn start(title: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{0}</title><style>{STYLE}</style></head><body>\n<h1>{0}</h1>",
        esc(title)
    )
}

/// `spectra`: with their index into [`Report::tests`].
pub fn page(r: &Report, curves: &[Curve], spectra: &[(usize, Spectrum)]) -> String {
    let mut o = start(&r.headline());
    let _ = write!(
        o,
        "<p class=\"dim\">EMC test plan of {}, simulated with fastspice {}. Not a test in a \
         laboratory.</p>",
        esc(&r.deck),
        fs_out::PRODUCT_VERSION
    );
    if let Some(b) = &r.broken {
        let _ = write!(o, "<p class=\"{}\">{}</p>", r.word(), esc(&b.text));
    }
    o.push_str("<h2>Tests</h2>");
    let whys = r.whys();
    for (emission, tests) in r.tables() {
        o.push_str("<div class=\"scroll\"><table><tr>");
        for h in heads(emission) {
            let _ = write!(o, "<th>{h}</th>");
        }
        o.push_str("</tr>");
        for t in tests.iter().map(|i| &r.tests[*i]) {
            for c in lines(t, &whys) {
                let _ = write!(o, "<tr><td>{}</td><td>{}</td>", esc(&t.port), esc(&name(t)));
                for (i, x) in c.iter().enumerate() {
                    let class = if i == 1 { x.as_str() } else { "" };
                    let _ = write!(o, "<td class=\"{class}\">{}</td>", esc(x));
                }
                o.push_str("</tr>");
            }
        }
        o.push_str("</table></div>");
    }
    for w in Report::why_lines(&whys)
        .iter()
        .filter(|_| r.broken.is_none())
    {
        let _ = write!(o, "<p>{}</p>", esc(w));
    }
    if r.tests.iter().any(|t| t.variant.is_some()) {
        o.push_str("<p class=\"dim\">Variants do not count in the title.</p>");
    }
    let changes = r.change_lines();
    if !changes.is_empty() && r.broken.is_none() {
        let _ = write!(
            o,
            "<h2>Variant minus base</h2><p class=\"dim\">{CHANGES}.</p><div class=\"scroll\"><table><tr>"
        );
        for h in CHANGE_HEADS {
            let _ = write!(o, "<th>{h}</th>");
        }
        o.push_str("</tr>");
        for l in &changes {
            o.push_str("<tr>");
            for x in l {
                let _ = write!(o, "<td>{}</td>", esc(x));
            }
            o.push_str("</tr>");
        }
        o.push_str("</table></div>");
        if let Some(l) = r.changes_left() {
            let _ = write!(o, "<p>{l}</p>");
        }
    }
    o.push_str("<h2>Worst cases</h2>");
    for (i, t) in r
        .tests
        .iter()
        .enumerate()
        .filter(|t| t.1.word != Word::NotRun)
    {
        let _ = write!(
            o,
            "<h3>{} at port {}: <span class=\"{2}\">{2}</span></h3><p class=\"dim\">{3}</p>",
            esc(&name(t)),
            esc(&t.port),
            t.word.name(),
            esc(&about(t))
        );
        for c in curves.iter().filter(|c| c.test == i) {
            let _ = write!(o, "<p>{}</p>", esc(&c.title));
            svg(c, &mut o);
            o.push_str(
                "<p class=\"dim\">Time from the start of the disturbance (shaded). Solid: with the \
                 disturbance. Dotted: without. Dashed: limit.</p>",
            );
        }
        for (_, s) in spectra.iter().filter(|s| s.0 == i) {
            draw(s, &mut o);
        }
        if !t.stress.is_empty() {
            o.push_str(
                "<div class=\"scroll\"><table><tr><th>Part at the port</th><th>Peak current</th>\
                 <th>Energy</th><th>Run</th></tr>",
            );
            for s in &t.stress {
                let _ = write!(
                    o,
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                    esc(&s.part.to_uppercase()),
                    esc(&eng(s.peak, "A")),
                    s.energy.map_or("-".into(), |e| esc(&eng(e, "J"))),
                    s.run
                );
            }
            o.push_str("</table></div>");
        }
        for n in &t.notes {
            let _ = write!(o, "<p class=\"dim\">{}</p>", esc(n));
        }
    }
    for m in &r.measured {
        let _ = write!(o, "<h2>{}</h2>", esc(&m.title));
        if let Some(s) = &m.spectrum {
            draw(s, &mut o);
        }
        let _ = write!(o, "<div class=\"scroll\"><pre>{}</pre></div>", esc(&m.text));
    }
    list(
        &mut o,
        "Asked by the preset, not in the plan",
        &r.left_out(),
    );
    list(&mut o, "Not covered", &r.not_covered);
    if let Some(t) = &r.tune {
        list(&mut o, "--tune", &t.notes());
    }
    list(&mut o, "Notices", &r.notices);
    list(&mut o, "Hints", &r.hints);
    o.push_str("</body></html>\n");
    o
}

fn draw(s: &Spectrum, o: &mut String) {
    let _ = write!(o, "<p>{}</p>{}", esc(&s.title), spectrum::svg(s, esc));
    let _ = write!(
        o,
        "<p class=\"dim\">Solid: {}. Dashed: limits.</p>",
        esc(&(s.curves.iter().map(|c| c.0.as_str()))
            .collect::<Vec<_>>()
            .join(". Dotted: "))
    );
}

fn about(t: &TestReport) -> String {
    let mut v = vec![t.group.map_or("", group_name).to_string()];
    if !t.standard.is_empty() {
        v.push(t.standard.clone());
    }
    v.extend(t.verdict.map(|v| {
        match v {
            super::tests::Verdict::Circuit => "result for the circuit as modelled",
            super::tests::Verdict::Coupling => "result for the coupling as given",
            super::tests::Verdict::Estimate => "estimate, no verdict",
        }
        .to_string()
    }));
    v.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_spike_stays() {
        let t: Vec<f64> = (0..100_000).map(f64::from).collect();
        let mut y = vec![0.0; t.len()];
        y[51_234] = 7.0;
        let p = thin(&t, &y, 0.0, 99_999.0);
        assert!(p.len() < 4000 && p.contains(&(51_234.0, 7.0)));
    }

    #[test]
    fn texts_cannot_break_the_page() {
        assert_eq!(esc("<b a=\"1\">&'"), "&lt;b a=&quot;1&quot;&gt;&amp;&#39;");
    }
}
