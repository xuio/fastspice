//! What the value of a `.meas` card is: a real number, a complex signal, or a level in dB. A
//! `.log` of an `.ac` shows all three as `(xdB,y°)`, and the engine keeps a level as a complex
//! number with the dB in its real part, so whoever takes "the dB" of a result has to know:
//! only a [`Sort::Signal`] has a dB to take, all others are read as the real part (in `tol`
//! and `opt`, in `analyze stats`). The evaluator orders by the same rule: `max`,
//! `min`, `limit` and the comparisons of an `.ac` or `.hb` card take a signal by its magnitude and
//! everything else by its real part.

use fs_ir::FuncDef;

use super::MeasSpec;
use super::expr::{Node, parse};
use super::parse::MeasOp;

/// Ordered: the larger one decides for a sum or a choice of two.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sort {
    /// A number without a signal in it.
    Plain,
    /// A real number made from a signal: `mag()`, `ph()`, `re()`, a time or a frequency.
    Real,
    /// A signal, or something complex computed from one.
    Signal,
    /// The logarithm of a signal: the number meant is the real part.
    Level,
}

/// Name and expression of a card; without an expression it is a crossing (WHEN, TRIG / TARG).
#[derive(Clone, Copy, Debug)]
pub struct Card<'a> {
    pub name: &'a str,
    pub expr: Option<&'a str>,
}

impl<'a> Card<'a> {
    pub fn of(c: &'a MeasSpec) -> Card<'a> {
        let crossing = matches!(c.op, MeasOp::When | MeasOp::TrigTarg);
        Card {
            name: &c.name,
            expr: c.expr.as_deref().filter(|_| !crossing),
        }
    }
}

/// Functions that give a real number whatever they get.
const REAL: &[&str] = &[
    "abs", "mag", "ph", "phase", "re", "real", "im", "imag", "atan2", "hypot", "floor", "ceil",
    "int", "round", "sgn", "u", "stp", "uramp", "buf", "inv", "table",
];

/// Functions that give a real number for real ones and a complex one for a signal.
const SAME: &[&str] = &[
    "sqrt", "exp", "pow", "pwr", "pwrs", "sin", "cos", "tan", "asin", "acos", "atan", "arcsin",
    "arccos", "arctan", "sinh", "cosh", "tanh", "mod", "square", "asinh", "acosh", "atanh",
];

/// Argument names (lower case) and body of the deck's function of that name.
pub(super) type Funcs<'a> = &'a dyn Fn(&str) -> Option<(&'a [String], &'a str)>;

/// The names an expression may use.
#[derive(Clone)]
pub(super) struct Names<'a> {
    pub cards: &'a [Card<'a>],
    pub funcs: Funcs<'a>,
    /// Arguments of the functions whose bodies are read, the innermost last.
    pub args: Vec<(String, Sort)>,
}

impl Names<'_> {
    /// `depth`: a circle of names ends there.
    fn card(&self, c: &Card, depth: usize) -> Sort {
        let Some(e) = c.expr else {
            return Sort::Real;
        };
        // only the function's own arguments are hidden from the text of another card
        let n = Names {
            args: Vec::new(),
            ..self.clone()
        };
        (parse(e).ok()).map_or(Sort::Signal, |x| n.sort(&x, depth))
    }

    /// The function of the deck; `None`: it has none of that name.
    fn func(&self, name: &str, args: &[Sort], depth: usize) -> Option<Sort> {
        let (own, body) = (self.funcs)(&name.to_ascii_lowercase())?;
        if depth == 0 {
            return Some(Sort::Signal);
        }
        // the caller's arguments stay visible, as in the evaluation
        let mut n = self.clone();
        let own = own.iter().map(|a| a.to_lowercase());
        n.args.extend(own.zip(args.iter().copied()));
        Some((parse(body).ok()).map_or(Sort::Signal, |x| n.sort(&x, depth - 1)))
    }

    /// `depth`: how many names and functions deep.
    pub fn sort(&self, n: &Node, depth: usize) -> Sort {
        let of = |n: &Node| self.sort(n, depth);
        match n {
            Node::Num(_) => Sort::Plain,
            // the parser reads `im(x)` as a probe
            Node::Probe(p) if p.starts_with("im(") => Sort::Real,
            Node::Probe(_) => Sort::Signal,
            Node::Name(s) => {
                // the evaluator's order: a card (the last of a name), then an argument
                match self.cards.iter().rfind(|c| c.name.eq_ignore_ascii_case(s)) {
                    Some(c) if depth > 0 => self.card(c, depth - 1),
                    Some(_) => Sort::Signal,
                    None => {
                        let low = s.to_lowercase();
                        let arg = self.args.iter().rfind(|a| a.0 == low);
                        // else a parameter or a constant
                        arg.map_or(Sort::Plain, |a| a.1)
                    }
                }
            }
            Node::Un(_, a) => of(a),
            Node::Bin("+" | "-" | "*" | "/", a, b) | Node::Tern(_, a, b) => of(a).max(of(b)),
            Node::Bin("**" | "^", a, b) => of(a).max(of(b)).min(Sort::Signal),
            // a comparison
            Node::Bin(_, a, b) => of(a).max(of(b)).min(Sort::Real),
            Node::Call(f, a) => {
                let f = f.to_ascii_lowercase();
                let args: Vec<Sort> = a.iter().map(of).collect();
                let all = args.iter().copied().max().unwrap_or(Sort::Plain);
                match f.as_str() {
                    // before the deck's functions, as in the evaluation; the condition gives
                    // no part of the value
                    "if" => (args.iter().skip(1).copied().max()).unwrap_or(Sort::Plain),
                    _ => match self.func(&f, &args, depth) {
                        Some(s) => s,
                        None if all == Sort::Plain => Sort::Plain,
                        None => match f.as_str() {
                            "db" | "log10" | "log" | "ln" => Sort::Level,
                            "min" | "max" | "limit" => all,
                            g if REAL.contains(&g) => Sort::Real,
                            _ => all.min(Sort::Signal),
                        },
                    },
                }
            }
        }
    }
}

/// The sort of the value of `card`; `cards`: all cards its expression may name.
pub fn sort_of(card: &Card, cards: &[Card], funcs: &[FuncDef]) -> Sort {
    let find = |name: &str| {
        let f = (funcs.iter()).rfind(|f| f.name.eq_ignore_ascii_case(name))?;
        Some((&f.args[..], &f.body[..]))
    };
    let n = Names {
        cards,
        funcs: &find,
        args: Vec::new(),
    };
    n.card(card, (cards.len() + funcs.len()).min(50))
}

/// The functions of the text that are neither built in nor in `funcs` (a `.log` alone does not
/// tell what they are).
pub fn unknown_functions(expr: &str, funcs: &[FuncDef]) -> Vec<String> {
    fn walk(n: &Node, funcs: &[FuncDef], out: &mut Vec<String>) {
        match n {
            Node::Num(_) | Node::Name(_) | Node::Probe(_) => {}
            Node::Un(_, a) => walk(a, funcs, out),
            Node::Bin(_, a, b) => [a, b].iter().for_each(|x| walk(x, funcs, out)),
            Node::Tern(a, b, c) => [a, b, c].iter().for_each(|x| walk(x, funcs, out)),
            Node::Call(f, a) => {
                let f = f.to_ascii_lowercase();
                let own = ["if", "db", "log10", "log", "ln", "min", "max", "limit"];
                let own = own.iter().chain(REAL).chain(SAME).any(|x| *x == f);
                let known = own || funcs.iter().any(|x| x.name.eq_ignore_ascii_case(&f));
                if !known && !out.contains(&f) {
                    out.push(f);
                }
                a.iter().for_each(|x| walk(x, funcs, out));
            }
        }
    }
    let mut out = Vec::new();
    if let Ok(n) = parse(expr) {
        walk(&n, funcs, &mut out);
    }
    out
}
