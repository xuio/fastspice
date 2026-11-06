//! `{...}` groups in `.meas` cards, as LTspice 17.2.4 treats them (probes `tr7brace`,
//! `tr8bracefmt` in tests/decks/meas; corpus deck evidence in the fs-out report):
//!
//! * every top-level `{expr}` of a card is evaluated ONCE, with parameters only and with the
//!   parameter values of the LAST `.step` point, and replaced by the text `" " + %.15g + " "`
//!   (so `{1/3}*3-1` measures -1.11022e-15, and `PARAM {A*10}` prints the last step's value in
//!   every step, while `PARAM A*10` follows the step);
//! * if the group references anything but parameters (a measurement, a probe, `time`), LTspice
//!   reports `Questionable use of curly braces in "<card>"` / `Error: undefined symbol in:
//!   "<expr with [name]>"` at the top of the log and treats the braces as parentheses
//!   (evaluated per step like the rest of the card).

use super::eval::{MeasEnv, eval_param_expr};
use crate::fmt::c_g;

/// The card with its brace groups substituted, and LTspice's warning lines if a group could
/// not be substituted.
pub fn substitute(card: &str, last_step: &MeasEnv) -> (String, Vec<String>) {
    let card = &quotes_to_braces(card);
    let mut out = String::with_capacity(card.len());
    let mut warnings = Vec::new();
    let chars: Vec<char> = card.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '{' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        // matching close brace (nested braces/parens inside are part of the expression)
        let mut depth = 0i32;
        let mut j = i;
        while j < chars.len() {
            match chars[j] {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        if j >= chars.len() {
            // unbalanced: leave the rest as written (the parser reports it)
            out.extend(&chars[i..]);
            break;
        }
        let inner: String = chars[i + 1..j].iter().collect();
        match eval_param_expr(&inner, last_step) {
            Ok(v) => {
                out.push(' ');
                out.push_str(&c_g(v, 15));
                out.push(' ');
            }
            Err(e) => {
                let low = inner.to_lowercase();
                // the undefined symbol in brackets: a name, or a probe's function letter
                // (`0.9*[v](2)`, LTspice 17.2.4 probe tests/decks/meas/mfail.net)
                let sym = match e.strip_prefix("unknown name ") {
                    Some(n) => Some((n.to_lowercase(), String::new())),
                    None => e
                        .strip_prefix("probe ")
                        .and_then(|p| p.split_once('('))
                        .map(|(f, _)| (f.to_lowercase(), "(".to_string())),
                };
                let detail = match sym
                    .and_then(|(n, tail)| low.find(&format!("{n}{tail}")).map(|p| (p, n)))
                {
                    Some((p, n)) => format!("{}[{}]{}", &low[..p], n, &low[p + n.len()..]),
                    None => low.clone(),
                };
                let shown: Vec<&str> = card.split_whitespace().collect();
                warnings.push(format!(
                    "Questionable use of curly braces in \"{}\"\n    Error: undefined symbol in: \"{detail}\"",
                    shown.join(" ").to_lowercase()
                ));
                out.push('(');
                out.push_str(&inner);
                out.push(')');
            }
        }
        i = j + 1;
    }
    (out, warnings)
}

/// LTspice 17.2.4 reads a single-quoted `'expr'` in a `.meas` card as `{expr}` (its warning
/// shows `par({0.9*v(2)})` for `par('0.9*v(2)')`; probes tests/decks/meas/mfail.net a1/a5/a7).
/// Quotes pair left to right; an unpaired last quote stays.
fn quotes_to_braces(card: &str) -> String {
    if card.matches('\'').count() < 2 {
        return card.to_string();
    }
    let mut out = String::with_capacity(card.len());
    let mut open = false;
    let mut left = card.matches('\'').count();
    for c in card.chars() {
        if c != '\'' {
            out.push(c);
            continue;
        }
        if open {
            out.push('}');
            open = false;
        } else if left >= 2 {
            out.push('{');
            open = true;
        } else {
            out.push(c);
        }
        left -= 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meas::ParamDef;

    #[test]
    fn substitution() {
        let env = MeasEnv {
            params: vec![("a".into(), ParamDef::Value(3.0))],
            ..MeasEnv::default()
        };
        assert_eq!(
            substitute(".meas tran p PARAM {1/3}*3-1", &env).0,
            ".meas tran p PARAM  0.333333333333333 *3-1"
        );
        assert_eq!(
            substitute(".meas tran p PARAM 2-{-A}", &env).0,
            ".meas tran p PARAM 2- -3 "
        );
        assert_eq!(
            substitute(".meas tran f FIND V(x) AT={A*0.2m}", &env).0,
            ".meas tran f FIND V(x) AT= 0.0006 "
        );
        let (t, w) = substitute(".meas tran q2 PARAM {p1+A}", &env);
        assert_eq!(t, ".meas tran q2 PARAM (p1+A)");
        assert_eq!(
            w,
            vec![
                "Questionable use of curly braces in \".meas tran q2 param {p1+a}\"\n    Error: undefined symbol in: \"[p1]+a\""
                    .to_string()
            ]
        );
        assert_eq!(
            substitute(".meas tran x PARAM a+1", &env).0,
            ".meas tran x PARAM a+1"
        );
        // Quotes read as braces (evaluated like them), an unpaired quote stays
        assert_eq!(
            substitute(".meas tran p PARAM 'A*2'+1", &env).0,
            ".meas tran p PARAM  6 +1"
        );
        assert_eq!(quotes_to_braces("'a'+'b'+'c"), "{a}+{b}+'c");
        assert_eq!(quotes_to_braces("x'y"), "x'y");
    }
}
