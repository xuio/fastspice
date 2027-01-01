//! `.meas` card parser: a port `parse_meas` (LTspice-validated).
//! Expressions stay LTspice text; they are parsed by [`super::expr`] when evaluated (and checked
//! up front by [`MeasSpec::check`]).

use crate::plot::AnalysisKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeasOp {
    Param,
    Find,
    Deriv,
    When,
    Avg,
    Max,
    Min,
    Pp,
    Rms,
    Integ,
    TrigTarg,
    /// A function of a `.hb` result ([`super::hb`]).
    Hb(super::hb::HbOp),
}

impl MeasOp {
    /// LTspice's spelling in `.log` lines (`MAX(v(out))=...`).
    pub fn log_name(self) -> &'static str {
        match self {
            MeasOp::Avg => "AVG",
            MeasOp::Max => "MAX",
            MeasOp::Min => "MIN",
            MeasOp::Pp => "PP",
            MeasOp::Rms => "RMS",
            MeasOp::Integ => "INTEG",
            MeasOp::Deriv => "D",
            _ => "",
        }
    }
    pub fn is_range(self) -> bool {
        matches!(
            self,
            MeasOp::Avg | MeasOp::Max | MeasOp::Min | MeasOp::Pp | MeasOp::Rms | MeasOp::Integ
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Edge {
    Rise,
    Fall,
    #[default]
    Cross,
}

/// A WHEN / TRIG / TARG condition.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Cond {
    pub lhs: Option<String>,
    pub rhs: Option<String>,
    /// `TRIG AT=t`.
    pub at: Option<String>,
    pub td: Option<String>,
    pub edge: Edge,
    /// Count text: a number expression or `LAST`; `None` = 1.
    pub count: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MeasSpec {
    pub analysis: AnalysisKind,
    /// Name as written.
    pub name: String,
    /// The card text (trimmed).
    pub line: String,
    pub op: MeasOp,
    pub expr: Option<String>,
    pub when: Option<Cond>,
    pub trig: Option<Cond>,
    pub targ: Option<Cond>,
    pub at: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    /// The words of [`MeasOp::Hb`].
    pub hb: Option<Box<super::hb::HbFn>>,
}

impl MeasSpec {
    pub fn key(&self) -> String {
        self.name.to_lowercase()
    }

    /// Parse every expression of the card (syntax check; decline key `meas:syntax`).
    pub fn check(&self) -> Result<(), String> {
        for t in self.texts() {
            super::expr::parse(t).map_err(|e| format!("{}: {e}", self.name))?;
        }
        Ok(())
    }

    /// Does an expression of the card apply `sin`/`cos`/`tan` to an argument that uses
    /// the axis (`time`, `freq`, `frequency`) or `pi`? Such an argument is written in radians,
    /// but LTspice 17.2.4's `.meas` trig takes DEGREES, so the card most likely
    /// measures something other than its author meant (the log notice says so).
    pub fn radian_trig_hint(&self) -> bool {
        self.texts()
            .into_iter()
            .filter_map(|t| super::expr::parse(t).ok())
            .any(|n| super::expr::radian_trig(&n))
    }

    /// Every expression text of the card.
    pub fn texts(&self) -> Vec<&String> {
        let conds = [&self.when, &self.trig, &self.targ];
        let mut texts: Vec<&String> = vec![];
        texts.extend(self.expr.iter());
        texts.extend(self.at.iter());
        texts.extend(self.from.iter());
        texts.extend(self.to.iter());
        texts.extend(self.hb.iter().flat_map(|h| h.texts()));
        for c in conds.into_iter().flatten() {
            texts.extend(c.lhs.iter());
            texts.extend(c.rhs.iter());
            texts.extend(c.at.iter());
            texts.extend(c.td.iter());
            if let Some(n) = &c.count {
                if !n.eq_ignore_ascii_case("last") {
                    texts.push(n);
                }
            }
        }
        texts
    }
}

const KEYWORDS: [&str; 21] = [
    "find",
    "deriv",
    "derivative",
    "param",
    "when",
    "at",
    "avg",
    "max",
    "min",
    "pp",
    "rms",
    "integ",
    "trig",
    "targ",
    "from",
    "to",
    "td",
    "rise",
    "fall",
    "cross",
    "val",
];

/// Whitespace split keeping parenthesised/braced groups together; `a = b` glued to `a=b`.
fn split_top(s: &str) -> Vec<String> {
    let mut toks: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    for c in s.chars() {
        if c == '(' || c == '{' {
            depth += 1;
        } else if c == ')' || c == '}' {
            depth -= 1;
        }
        if c.is_whitespace() && depth <= 0 {
            if !cur.is_empty() {
                toks.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        toks.push(cur);
    }
    let mut merged: Vec<String> = Vec::new();
    for t in toks {
        let glue = match merged.last() {
            Some(m) => {
                t.starts_with('=')
                    || (m.ends_with('=')
                        && !(m.ends_with("<=")
                            || m.ends_with(">=")
                            || m.ends_with("!=")
                            || m.ends_with("==")))
            }
            None => false,
        };
        if glue {
            merged.last_mut().expect("non-empty").push_str(&t);
        } else {
            merged.push(t);
        }
    }
    merged
}

/// Split `lhs=rhs` at the top-level assignment `=` (not `==`, `<=`, `>=`, `!=`).
fn split_eq(cond: &str) -> Option<(String, String)> {
    let mut depth = 0i32;
    let cs: Vec<(usize, char)> = cond.char_indices().collect();
    for (k, &(i, c)) in cs.iter().enumerate() {
        if c == '(' || c == '{' {
            depth += 1;
        } else if c == ')' || c == '}' {
            depth -= 1;
        } else if c == '=' && depth == 0 {
            let prev = if k > 0 { Some(cs[k - 1].1) } else { None };
            let next = cs.get(k + 1).map(|p| p.1);
            if matches!(prev, Some('<' | '>' | '!' | '=')) || next == Some('=') {
                continue;
            }
            return Some((
                cond[..i].trim().to_string(),
                cond[i + 1..].trim().to_string(),
            ));
        }
    }
    None
}

/// `(keyword, inline value)` if the token is a keyword or `keyword=value`.
fn kw(tok: &str) -> Option<(String, Option<String>)> {
    let low = tok.to_lowercase();
    if KEYWORDS.contains(&low.as_str()) {
        return Some((low, None));
    }
    let alpha: usize = tok
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .map(char::len_utf8)
        .sum();
    if alpha > 0 && tok[alpha..].starts_with('=') {
        let k = tok[..alpha].to_lowercase();
        if KEYWORDS.contains(&k.as_str()) {
            return Some((k, Some(tok[alpha + 1..].to_string())));
        }
    }
    None
}

/// `(keyword, "(...)rest")` for a token `KEYWORD(...)rest`, e.g. `AVG(v(out))*2` ->
/// (`avg`, `(v(out))*2`): LTspice 17.2.4 ends a keyword at `(` (probe f1409 p1:
/// `AVG(v(out))*2` prints `AVG((v(out))*2)`, `FIND(v(in)) WHEN(v(out)=0.8)` = the spaced form).
fn kw_paren(tok: &str) -> Option<(String, String)> {
    let alpha: usize = tok
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .map(char::len_utf8)
        .sum();
    if alpha == 0 || !tok[alpha..].starts_with('(') {
        return None;
    }
    let k = tok[..alpha].to_lowercase();
    KEYWORDS
        .contains(&k.as_str())
        .then(|| (k, tok[alpha..].to_string()))
}

/// A `KEYWORD(...)` token is an expression term, not a keyword, while the expression of the
/// open clause still needs a term: right after its keyword (`AVG max(v(out),0.5)`,
/// `FIND max(v(out),0.5) AT 1m`) or after a trailing operator (`FIND v(in)+ max(v(out),0.5)`);
/// LTspice 17.2.4 evaluates all three as expressions (probe f1409 p1 avgm_s, findm_s, findm2_s).
fn continues_expr(clauses: &[(String, Vec<String>)]) -> bool {
    match clauses.last() {
        None => false,
        Some((_, args)) => match args.last() {
            None => true,
            Some(a) => a.ends_with([
                '+', '-', '*', '/', '^', ',', '<', '>', '=', '&', '|', '!', '(',
            ]),
        },
    }
}

/// `inner` of `(inner)` when the outer parentheses enclose the whole text.
fn strip_outer_parens(s: &str) -> Option<&str> {
    let inner = s.strip_prefix('(')?.strip_suffix(')')?;
    let mut depth = 0i32;
    for c in inner.chars() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
            _ => {}
        }
    }
    (depth == 0).then_some(inner)
}

/// Strip `.meas` / `.measure` and leading whitespace.
fn strip_card(line: &str) -> &str {
    let t = line.trim_start();
    let low = t.to_ascii_lowercase();
    for p in [".measure", ".meas"] {
        if low.starts_with(p) {
            let rest = &t[p.len()..];
            if rest.starts_with(char::is_whitespace) {
                return rest.trim();
            }
        }
    }
    t.trim()
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Parse one `.meas` card. `default_analysis` applies when the card names none.
pub fn parse_meas(line: &str, default_analysis: AnalysisKind) -> Result<MeasSpec, String> {
    let body = strip_card(line);
    let mut toks = split_top(body);
    let mut analysis = default_analysis;
    if let Some(a) = toks.first().and_then(|t| AnalysisKind::from_keyword(t)) {
        analysis = a;
        toks.remove(0);
    }
    if toks.is_empty() {
        return Err("empty .meas".into());
    }
    let name = toks.remove(0);
    let mut spec = MeasSpec {
        analysis,
        name: name.clone(),
        line: line.trim().to_string(),
        op: MeasOp::Param,
        expr: None,
        when: None,
        trig: None,
        targ: None,
        at: None,
        from: None,
        to: None,
        hb: None,
    };
    if analysis == AnalysisKind::Hb
        && let Some(r) = super::hb::read(&toks)
    {
        let (expr, f) = r?;
        spec.op = MeasOp::Hb(f.op);
        spec.expr = Some(expr);
        spec.hb = Some(Box::new(f));
        return Ok(spec);
    }
    let Some(first) = toks.first() else {
        return Err("incomplete .meas".into());
    };
    // PARAM takes the rest of the line verbatim (searched after the name, so a name like
    // `a.param` cannot be mistaken for the keyword)
    let fl = first.to_lowercase();
    if fl == "param" || fl.starts_with("param=") {
        let name_end = body.find(name.as_str()).map_or(0, |p| p + name.len());
        let low = body.to_lowercase();
        let mut pos = None;
        let mut from = name_end;
        while let Some(off) = low[from..].find("param") {
            let s = from + off;
            let e = s + 5;
            let before_ok = s == 0 || !low[..s].chars().next_back().is_some_and(is_word);
            let after_ok = !low[e..].chars().next().is_some_and(is_word);
            if before_ok && after_ok {
                pos = Some(e);
                break;
            }
            from = e;
        }
        let e = pos.ok_or("PARAM keyword not found")?;
        let rest = body[e..].trim_start();
        let rest = rest.strip_prefix('=').unwrap_or(rest).trim();
        // LTspice's .meas expression ends at `?` (probes front/parity/syn_m_tern*:
        // `param 1?2:3` prints `mq: 1=1`)
        let rest = rest.split('?').next().unwrap_or(rest).trim_end();
        spec.op = MeasOp::Param;
        spec.expr = Some(rest.to_string());
        return Ok(spec);
    }
    // group tokens into keyword clauses; tokens before the first keyword are ignored, as in
    // LTspice 17.2.4 (probes m1/m2: `w3 FOO V(1)`, `w1 ERRX V(1) V(2) FROM=0.2 TO=0.7`,
    // `w8 avgx V(1)` all measure the interval, see the `None` arm below)
    let mut clauses: Vec<(String, Vec<String>)> = Vec::new();
    for t in toks {
        if let Some((k, v)) = kw(&t) {
            clauses.push((k, v.filter(|s| !s.is_empty()).into_iter().collect()));
        } else if let Some((k, v)) = kw_paren(&t).filter(|_| !continues_expr(&clauses)) {
            // `AVG(v(out))` = `AVG (v(out))` (LTspice 17.2.4, probe f1409 p1)
            clauses.push((k, vec![v]));
        } else if let Some(last) = clauses.last_mut() {
            last.1.push(t);
        }
    }
    #[derive(Clone, Copy, PartialEq)]
    enum Target {
        Spec,
        When,
        Trig,
        Targ,
    }
    let mut op: Option<MeasOp> = None;
    let mut target = Target::Spec;
    let mut spec_td: Option<String> = None;
    let mut spec_edge: (Edge, Option<String>) = (Edge::Cross, None);
    let mut spec_rhs: Option<String> = None;
    for (k, args) in clauses {
        let text = args.join(" ").trim().to_string();
        match k.as_str() {
            "find" => {
                op = Some(MeasOp::Find);
                spec.expr = Some(text);
            }
            "deriv" | "derivative" => {
                op = Some(MeasOp::Deriv);
                spec.expr = Some(text);
            }
            "avg" | "max" | "min" | "pp" | "rms" | "integ" => {
                op = Some(match k.as_str() {
                    "avg" => MeasOp::Avg,
                    "max" => MeasOp::Max,
                    "min" => MeasOp::Min,
                    "pp" => MeasOp::Pp,
                    "rms" => MeasOp::Rms,
                    _ => MeasOp::Integ,
                });
                spec.expr = Some(text);
            }
            "when" | "trig" | "targ" => {
                let mut cond = Cond::default();
                if !text.is_empty() {
                    // `WHEN(v(out)=0.8)` / `WHEN (v(out)=0.8)`: LTspice 17.2.4 reads the
                    // parenthesised condition like the bare one (probe f1409 p1 wh_p, fw_p)
                    let eq =
                        split_eq(&text).or_else(|| strip_outer_parens(&text).and_then(split_eq));
                    match eq {
                        Some((l, r)) => {
                            cond.lhs = Some(l);
                            cond.rhs = Some(r);
                        }
                        None => cond.lhs = Some(text),
                    }
                }
                match k.as_str() {
                    "when" => {
                        spec.when = Some(cond);
                        if op.is_none() {
                            op = Some(MeasOp::When);
                        }
                        target = Target::When;
                    }
                    "trig" => {
                        spec.trig = Some(cond);
                        target = Target::Trig;
                    }
                    _ => {
                        spec.targ = Some(cond);
                        target = Target::Targ;
                    }
                }
            }
            "from" => spec.from = Some(text),
            "to" => spec.to = Some(text),
            "val" | "at" | "td" | "rise" | "fall" | "cross" => {
                let cond = match target {
                    Target::Spec => None,
                    Target::When => spec.when.as_mut(),
                    Target::Trig => spec.trig.as_mut(),
                    Target::Targ => spec.targ.as_mut(),
                };
                match (k.as_str(), cond) {
                    ("val", Some(c)) => c.rhs = Some(text),
                    ("val", None) => spec_rhs = Some(text),
                    ("at", Some(c)) => c.at = Some(text),
                    ("at", None) => spec.at = Some(text),
                    ("td", Some(c)) => c.td = Some(text),
                    ("td", None) => spec_td = Some(text),
                    (e, Some(c)) => {
                        c.edge = edge_of(e);
                        c.count = Some(text);
                    }
                    (e, None) => spec_edge = (edge_of(e), Some(text)),
                }
            }
            // "param" inside a clause list: meas.py ignores it
            _ => {}
        }
    }
    // spec-level VAL/TD/RISE without a condition carry no meaning (meas.py stores and ignores them)
    let _ = (spec_td, spec_edge, spec_rhs);
    // No operation: TRIG/TARG measure targ - trig; without them LTspice 17.2.4 measures the
    // length of the interval, FROM/TO (default: the run) [probes m1/m2: `w0 FROM=0.2
    // TO=0.7` = 0.5, `w2 ERRX V(1) V(2)` = 1 on a 1 s run, `.ac` `w2 ERRX V(out)` = 9000 on
    // 1k..10k; spec-level TD is ignored: `w7 TD=0.3` = 1]. Both are TrigTarg (printed alike).
    spec.op = op.unwrap_or(MeasOp::TrigTarg);
    Ok(spec)
}

fn edge_of(k: &str) -> Edge {
    match k {
        "rise" => Edge::Rise,
        "fall" => Edge::Fall,
        _ => Edge::Cross,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> MeasSpec {
        parse_meas(s, AnalysisKind::Tran).unwrap()
    }

    /// Radians written into `.meas` trig (LTspice takes degrees there) are flagged;
    /// degree arguments, the `*180/pi` conversion and inverse trig are not.
    #[test]
    fn radian_trig_hint() {
        for (card, want) in [
            (
                ".meas tran a AVG V(x)*sin(2*pi*1k*(time-1u)) FROM 0 TO 1m",
                true,
            ),
            (
                ".meas tran a AVG V(x)*cos(6.283185307179586*614400*time) FROM 0 TO 1m",
                true,
            ),
            (".meas tran a FIND -TAN(TIME*1e3) AT 1m", true),
            (".meas tran a PARAM cos(pi)", true),
            (".meas tran a WHEN sin(2*pi*1k*time)=V(x) RISE=1", true),
            (
                ".meas tran a AVG V(x)*abs(sin(2*pi*1k*time)) FROM 0 TO 1m",
                true,
            ),
            (".meas ac a FIND cos(freq/1k) AT 1k", true),
            (
                ".meas tran a AVG V(x)*sin(2*pi*1k*time*180/pi) FROM 0 TO 1m",
                false,
            ),
            (".meas tran a FIND sin(V(a)) AT 5u", false),
            (".meas tran a PARAM sin(30)", false),
            (".meas tran a FIND atan2(V(a),V(b))*pi/180 AT 5u", false),
            (".meas tran a AVG V(x)*time FROM 0 TO 1m", false),
            (".meas tran a FIND sinh(time*1e3) AT 1m", false),
        ] {
            assert_eq!(p(card).radian_trig_hint(), want, "{card}");
        }
    }

    #[test]
    fn forms() {
        let s = p(".meas TRAN f2 FIND V(out) AT=1.2345m");
        assert_eq!(
            (s.op, s.expr.as_deref(), s.at.as_deref()),
            (MeasOp::Find, Some("V(out)"), Some("1.2345m"))
        );
        let s = p(".meas TRAN w5 WHEN V(out)=0.5 TD=1.1m RISE=1");
        let w = s.when.unwrap();
        assert_eq!(s.op, MeasOp::When);
        assert_eq!(
            (w.lhs.as_deref(), w.rhs.as_deref(), w.td.as_deref()),
            (Some("V(out)"), Some("0.5"), Some("1.1m"))
        );
        assert_eq!((w.edge, w.count.as_deref()), (Edge::Rise, Some("1")));
        let s = p(".meas TRAN wsp WHEN V(out) = 0.25");
        assert_eq!(s.when.unwrap().rhs.as_deref(), Some("0.25"));
        let s = p(".meas TRAN t2 TRIG V(sq) VAL=1 RISE=2 TD=0.5m TARG V(out) VAL=0.6 RISE=1 TD=1m");
        assert_eq!(s.op, MeasOp::TrigTarg);
        let (tr, ta) = (s.trig.unwrap(), s.targ.unwrap());
        assert_eq!(
            (tr.lhs.as_deref(), tr.rhs.as_deref(), tr.td.as_deref()),
            (Some("V(sq)"), Some("1"), Some("0.5m"))
        );
        assert_eq!(
            (ta.rhs.as_deref(), ta.count.as_deref()),
            (Some("0.6"), Some("1"))
        );
        let s = p(".meas TRAN t3 AVG V(out) TRIG V(out) VAL=0.5 RISE=1 TARG V(out) VAL=0.5 FALL=2");
        assert_eq!(s.op, MeasOp::Avg);
        let s = p(".meas TRAN t4 TRIG AT=1m TARG V(out) VAL=0.5 RISE=2");
        assert_eq!(s.trig.unwrap().at.as_deref(), Some("1m"));
        let s = p(".meas TRAN fw1 FIND V(in) WHEN V(out)=0.5 FALL=2");
        assert_eq!(s.op, MeasOp::Find);
        assert!(s.when.is_some());
        let s = p(".measure tran x MAX V(out) - V(in) FROM 0.5m TO 2.2m");
        assert_eq!(s.expr.as_deref(), Some("V(out) - V(in)"));
        let s = p(".meas mn2 MIN V(tri) FROM 1m");
        assert_eq!(
            (s.analysis, s.name.as_str(), s.from.as_deref()),
            (AnalysisKind::Tran, "mn2", Some("1m"))
        );
        let s = p(".meas AC g1 FIND mag(V(out)) AT 1234");
        assert_eq!(s.analysis, AnalysisKind::Ac);
        let s = p(".meas tran VA FIND V(hold) AT={TSW-1.1u}");
        assert_eq!(s.at.as_deref(), Some("{TSW-1.1u}"));
        let s = p(".meas TRAN wl WHEN V(out)=0.5 CROSS=LAST");
        assert_eq!(s.when.unwrap().count.as_deref(), Some("LAST"));
        let s = p(".meas DC trip WHEN V(out)=V(ref)*0.6 RISE=1");
        assert_eq!(s.when.unwrap().rhs.as_deref(), Some("V(ref)*0.6"));
        let s = p(".meas TRAN T_SETTLE WHEN abs(V(adc)-V(hallb))=25m FALL=LAST");
        assert_eq!(s.when.unwrap().lhs.as_deref(), Some("abs(V(adc)-V(hallb))"));
    }

    #[test]
    fn param_forms() {
        let s = p(".meas TRAN pp1 PARAM f1*2+w8");
        assert_eq!((s.op, s.expr.as_deref()), (MeasOp::Param, Some("f1*2+w8")));
        let s = p(".meas TRAN g PARAM if(a >= 0, 1, 0)");
        assert_eq!(s.expr.as_deref(), Some("if(a >= 0, 1, 0)"));
        let s = p(".meas TRAN g PARAM=x+1");
        assert_eq!(s.expr.as_deref(), Some("x+1"));
        let s = p(".meas op my.param PARAM v(a)*2");
        assert_eq!(
            (s.name.as_str(), s.expr.as_deref()),
            ("my.param", Some("v(a)*2"))
        );
    }

    #[test]
    fn errors() {
        assert!(parse_meas(".meas tran", AnalysisKind::Tran).is_err());
        assert!(parse_meas(".meas tran x", AnalysisKind::Tran).is_err());
    }

    /// No operation keyword: leading tokens are ignored and the card measures its interval
    /// (LTspice 17.2.4, probes m1/m2).
    #[test]
    fn no_operation_measures_the_interval() {
        for line in [
            ".meas tran x V(out)",
            ".meas tran x FROM 1m TO 2m",
            ".meas tran x ERR1 V(1) V(2) MINVAL=1.5",
            ".meas tran x avgx V(1) FROM=1m",
        ] {
            let s = parse_meas(line, AnalysisKind::Tran).unwrap();
            assert_eq!(s.op, MeasOp::TrigTarg, "{line}");
            assert!(
                s.trig.is_none() && s.targ.is_none() && s.expr.is_none(),
                "{line}"
            );
        }
        let s = parse_meas(".meas tran x FOO FROM 1m TO 2m", AnalysisKind::Tran).unwrap();
        assert_eq!(
            (s.from.as_deref(), s.to.as_deref()),
            (Some("1m"), Some("2m"))
        );
    }

    #[test]
    fn split_eq_rules() {
        assert_eq!(
            split_eq("V(a)=V(b)*0.5"),
            Some(("V(a)".into(), "V(b)*0.5".into()))
        );
        assert_eq!(split_eq("a>=b"), None);
        assert_eq!(
            split_eq("if(a==b,1,0)=1"),
            Some(("if(a==b,1,0)".into(), "1".into()))
        );
    }

    /// `FUNC(expr)` without a space parses like `FUNC (expr)` (LTspice 17.2.4, probe
    /// f1409 p1); a function-named term inside an open expression stays an expression.
    #[test]
    fn keyword_glued_to_paren() {
        for (op, k) in [
            (MeasOp::Avg, "AVG"),
            (MeasOp::Rms, "RMS"),
            (MeasOp::Max, "MAX"),
            (MeasOp::Min, "MIN"),
            (MeasOp::Pp, "PP"),
            (MeasOp::Integ, "INTEG"),
            (MeasOp::Find, "FIND"),
            (MeasOp::Deriv, "DERIV"),
        ] {
            let g = p(&format!(".meas tran x {k}(v(out)) from 0 to 1.9m"));
            let sp = p(&format!(".meas tran x {k} (v(out)) from 0 to 1.9m"));
            assert_eq!((g.op, g.expr.as_deref()), (op, Some("(v(out))")), "{k}");
            assert_eq!(
                (g.op, &g.expr, &g.from, &g.to),
                (sp.op, &sp.expr, &sp.from, &sp.to)
            );
            assert_eq!(g.to.as_deref(), Some("1.9m"));
        }
        let s = p(".meas tran x avg(v(out))*2 from 0 to 1.9m");
        assert_eq!((s.op, s.expr.as_deref()), (MeasOp::Avg, Some("(v(out))*2")));
        let s = p(".meas tran x FIND(v(in)) WHEN(v(out)=0.8)");
        let w = s.when.unwrap();
        assert_eq!((s.op, s.expr.as_deref()), (MeasOp::Find, Some("(v(in))")));
        assert_eq!(
            (w.lhs.as_deref(), w.rhs.as_deref()),
            (Some("v(out)"), Some("0.8"))
        );
        let s = p(".meas tran x WHEN(v(out)=0.8)");
        assert_eq!(s.op, MeasOp::When);
        let s = p(".meas tran x TRIG(v(out)=0.3) TARG(v(out)=0.8)");
        assert_eq!(s.op, MeasOp::TrigTarg);
        assert_eq!(s.trig.unwrap().rhs.as_deref(), Some("0.3"));
        assert_eq!(s.targ.unwrap().lhs.as_deref(), Some("v(out)"));
        // expression terms named like a keyword stay expressions
        let s = p(".meas tran x AVG max(v(out),0.5) from 0 to 1.9m");
        assert_eq!(
            (s.op, s.expr.as_deref()),
            (MeasOp::Avg, Some("max(v(out),0.5)"))
        );
        let s = p(".meas tran x FIND max(v(out),0.5) AT 1m");
        assert_eq!(
            (s.op, s.expr.as_deref()),
            (MeasOp::Find, Some("max(v(out),0.5)"))
        );
        let s = p(".meas tran x FIND v(in)+ max(v(out),0.5) AT 1m");
        assert_eq!(
            (s.op, s.expr.as_deref(), s.at.as_deref()),
            (MeasOp::Find, Some("v(in)+ max(v(out),0.5)"), Some("1m"))
        );
    }
}
