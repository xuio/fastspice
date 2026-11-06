//! LTspice `.machine` blocks: one [`InstKind::LtMachine`]
//! instance per block and scope instance. Every form not probed in LTspice 17.2.4 (probe decks
//! `tests/decks/front/fe2/machine/`) declines with an `lt:machine:*` key.

use fs_ir::fx::FxHashMap as HashMap;

use fs_ir::{InstKind, Leaf, Param, Value};

use super::{Elab, LErr, RUNTIME, after_tokens, decline, err};
use crate::lex::{kv, split_tokens};
use crate::library::ElemCard;
use crate::num::{lt_value, si_value};

impl Elab<'_> {
    /// A `.machine` block (`card.text`: the block's cards joined by '\n', header first).
    pub(super) fn elem_machine(&mut self, card: &ElemCard, env: usize) -> Result<(), LErr> {
        let lib = self.lib;
        let scope = &lib.scopes[self.envs[env].scope];
        // k-th machine of the scope (instance name `<prefix>@machine<k>`)
        let k = scope
            .elems
            .iter()
            .filter(|c| c.text.starts_with('.'))
            .position(|c| std::ptr::eq(c, card))
            .map_or(0, |p| p + 1);
        let name = format!("{}@machine{k}", self.envs[env].prefix);
        let mut lines = card.text.split('\n');
        let header = lines.next().unwrap_or("");
        let mut params: Vec<Param> = Vec::new();
        // header: `.machine`, `.machine <time>`, `.machine tripdt=<time>` (probes m13a/m13b:
        // the positional value is tripdt)
        // (the keyword is any word starting with `.mach`, library.rs `is_machine_open`)
        let kw = header.split_whitespace().next().unwrap_or("");
        let htoks = split_tokens(header.get(kw.len()..).unwrap_or(""));
        let tripdt = match htoks.as_slice() {
            [] => None,
            [t] => match kv(t) {
                Some((k, v)) if k.eq_ignore_ascii_case("tripdt") => Some(v.to_string()),
                Some(_) => {
                    return Err(decline(
                        "lt:machine:header",
                        format!("{header}: unknown .machine parameter"),
                    ));
                }
                None => Some(t.clone()),
            },
            _ => {
                return Err(decline(
                    "lt:machine:header",
                    format!("{header}: more than one .machine argument"),
                ));
            }
        };
        if let Some(t) = tripdt {
            let v = self.eval_inst_num(&t, env)?;
            if !(v.is_finite() && v > 0.0) {
                return Err(decline(
                    "lt:machine:tripdt",
                    format!("{header}: tripdt must be a positive time (not probed otherwise)"),
                ));
            }
            self.diags.feature("lt:machine:tripdt");
            params.push(Param {
                key: "tripdt".into(),
                value: Value::Num(v),
            });
        }
        let mut states: Vec<(String, f64)> = Vec::new();
        let mut rules: Vec<(String, String, String)> = Vec::new();
        let mut outputs: Vec<(Vec<String>, String)> = Vec::new();
        for line in lines {
            let line = line.trim();
            let word = line
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            let rest = line[word.len()..].trim();
            match word.as_str() {
                ".state" => {
                    let toks = split_tokens(rest);
                    let [n, v] = toks.as_slice() else {
                        return Err(decline(
                            "lt:machine:state:form",
                            format!("{line}: expected .state <name> <value>"),
                        ));
                    };
                    let n = n.to_ascii_lowercase();
                    if states.iter().any(|(s, _)| *s == n) {
                        return Err(decline(
                            "lt:machine:state:duplicate",
                            format!("{line}: state {n} defined twice (not probed)"),
                        ));
                    }
                    let v = self.eval_inst_num(v, env)?;
                    states.push((n, v));
                }
                ".rule" => {
                    let mut w = rest.split_whitespace();
                    let (Some(from), Some(to)) = (w.next(), w.next()) else {
                        return Err(err(
                            "lt:machine:rule:form",
                            format!("{line}: expected .rule <from|*> <to> <condition>"),
                        ));
                    };
                    let cond = after_tokens(rest, 2);
                    if from.contains(['(', ')', '{', '}'])
                        || to.contains(['(', ')', '{', '}'])
                        || cond.is_empty()
                    {
                        return Err(decline(
                            "lt:machine:rule:form",
                            format!("{line}: expected .rule <from|*> <to> <condition>"),
                        ));
                    }
                    rules.push((
                        from.to_ascii_lowercase(),
                        to.to_ascii_lowercase(),
                        cond.to_string(),
                    ));
                }
                ".output" => {
                    let Some((nodes, expr)) = output_form(rest) else {
                        return Err(decline(
                            "lt:machine:output:form",
                            format!("{line}: expected .output (<node>[,<node>]) <expression>"),
                        ));
                    };
                    outputs.push((nodes, expr.to_string()));
                }
                _ => {
                    let what = match word.strip_prefix('.') {
                        Some(w) => w.to_string(),
                        None => "element".to_string(),
                    };
                    return Err(decline(
                        format!("lt:machine:card:{what}"),
                        format!("{line}: card not supported inside .machine"),
                    ));
                }
            }
        }
        let state_ix = |n: &str| states.iter().position(|(s, _)| s == n);
        for (n, v) in &states {
            params.push(Param {
                key: "state".into(),
                value: Value::List(vec![Value::Str(n.clone()), Value::Num(*v)]),
            });
        }
        let mut args = HashMap::default();
        args.insert("state".to_string(), self.pool.leaf(Leaf::X));
        for (from, to, cond) in &rules {
            // LTspice: "Fatal Error: Unknown machine state name" (probe m26)
            let unknown = |n: &str| {
                err(
                    "lt:machine:rule:state",
                    format!("unknown machine state name {n} (LTspice stops)"),
                )
            };
            let f = if from == "*" {
                -1.0
            } else {
                state_ix(from).ok_or_else(|| unknown(from))? as f64
            };
            let t = state_ix(to).ok_or_else(|| unknown(to))? as f64;
            let e = self.machine_expr(cond, env, &args)?;
            params.push(Param {
                key: "rule".into(),
                value: Value::List(vec![Value::Num(f), Value::Num(t), Value::Expr(e)]),
            });
        }
        let mut terms = Vec::with_capacity(2 * outputs.len());
        for (nodes, expr) in &outputs {
            let p = self.term(env, &nodes[0]);
            let n = match nodes.get(1) {
                Some(n) => self.term(env, n),
                None => self.term(env, "0"),
            };
            terms.extend([p, n]);
            let e = self.machine_expr(expr, env, &args)?;
            params.push(Param {
                key: "output".into(),
                value: Value::Expr(e),
            });
        }
        if !states.is_empty() {
            self.diags.feature("lt:machine:state");
        }
        if !rules.is_empty() {
            self.diags.feature("lt:machine:rule");
        }
        if rules.iter().any(|r| r.0 == "*") {
            self.diags.feature("lt:machine:rule:star");
        }
        if outputs.iter().any(|o| o.0.len() == 2) {
            self.diags.feature("lt:machine:output:pair");
        }
        let mut i = self.inst(name, InstKind::LtMachine, terms, card.loc);
        i.params = params;
        self.push(i)?;
        Ok(())
    }

    /// A rule condition or output expression: run-time context, `state` is [`Leaf::X`].
    fn machine_expr(
        &mut self,
        text: &str,
        env: usize,
        args: &HashMap<String, fs_ir::ExprId>,
    ) -> Result<fs_ir::ExprId, LErr> {
        let t = text.trim();
        if let Some(v) = si_value(t) {
            return Ok(self.pool.konst(lt_value(t).unwrap_or(v)));
        }
        let a = self.cache.get(t)?;
        self.lower(&a, env, RUNTIME, Some(args))
    }
}

/// `(<node>) <expr>` or `(<node>, <node>) <expr>` (spaces allowed inside the parentheses):
/// the node names and the expression text.
fn output_form(rest: &str) -> Option<(Vec<String>, &str)> {
    let r = rest.trim_start().strip_prefix('(')?;
    let close = r.find(')')?;
    let inner = &r[..close];
    if inner.contains(['(', '{', '}', '=', '\'', '"']) {
        return None;
    }
    let nodes: Vec<String> = inner
        .split([',', ' ', '\t'])
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    let expr = r[close + 1..].trim();
    (matches!(nodes.len(), 1 | 2) && !expr.is_empty()).then_some((nodes, expr))
}
