//! Logic blocks (`d_logic_block`): a part whose outputs and
//! registers follow assignments that the user has written. The reader (fs-front
//! elab/simplis/block.rs) gives the text as a list of words and numbers; here it becomes a list of
//! operations, worked out in its order each time an input or a register changes. The registers are
//! outputs of the part without a pin, one per bit.

use std::collections::HashMap;

use fs_ir::Value;

use super::{Net, State, X};

/// So many changes of its registers without one at its inputs: a block that never rests.
pub const MOST: f64 = 1000.0;

/// 32 bits and which of them are unknown (0 in the value).
#[derive(Clone, Copy, Default)]
struct Word {
    v: u32,
    x: u32,
}

const UNKNOWN: Word = Word { v: 0, x: u32::MAX };

impl Word {
    fn known(v: u32) -> Word {
        Word { v, x: 0 }
    }

    /// The bits `(level of the n-th)`, lowest first.
    fn of(levels: impl Iterator<Item = u8>) -> Word {
        levels.enumerate().fold(Word::default(), |w, (n, l)| Word {
            v: w.v | u32::from(l == 1) << n,
            x: w.x | u32::from(l == X) << n,
        })
    }

    fn bit(self, n: u32) -> u8 {
        if self.x >> n & 1 == 1 {
            X
        } else {
            (self.v >> n & 1) as u8
        }
    }

    /// 1: not zero.
    fn truth(self) -> u8 {
        match self {
            Word { v: 0, x: 0 } => 0,
            Word { v: 0, .. } => X,
            _ => 1,
        }
    }

    /// Unknown where the two are not the same.
    fn or_else(self, o: Word) -> Word {
        let x = self.x | o.x | (self.v ^ o.v);
        Word { v: self.v & !x, x }
    }

    fn two(self, op: &str, b: Word) -> Word {
        let a = self;
        let yes = |c: bool| Word::known(u32::from(c));
        match op {
            "&" => Word {
                v: a.v & b.v,
                x: (a.x | b.x) & (a.v | a.x) & (b.v | b.x),
            },
            "|" => Word {
                v: a.v | b.v,
                x: (a.x | b.x) & !(a.v | b.v),
            },
            "^" => Word {
                v: (a.v ^ b.v) & !(a.x | b.x),
                x: a.x | b.x,
            },
            "&&" | "||" => {
                let [a, b] = [a, b].map(|w| Word::of([w.truth()].into_iter()));
                a.two(&op[..1], b)
            }
            "<<" | ">>" if b.x == 0 => {
                let by = |w: u32| match op {
                    "<<" => w.checked_shl(b.v).unwrap_or(0),
                    _ => w.checked_shr(b.v).unwrap_or(0),
                };
                Word {
                    v: by(a.v),
                    x: by(a.x),
                }
            }
            "==" | "!=" | "<>" | "<" | ">" | "<=" | ">=" if a.x | b.x != 0 => Word { v: 0, x: 1 },
            _ if a.x | b.x != 0 => UNKNOWN,
            "+" => Word::known(a.v.wrapping_add(b.v)),
            "-" => Word::known(a.v.wrapping_sub(b.v)),
            "*" => Word::known(a.v.wrapping_mul(b.v)),
            "/" => a.v.checked_div(b.v).map_or(UNKNOWN, Word::known),
            "%" => a.v.checked_rem(b.v).map_or(UNKNOWN, Word::known),
            "==" => yes(a.v == b.v),
            "!=" | "<>" => yes(a.v != b.v),
            "<" => yes(a.v < b.v),
            ">" => yes(a.v > b.v),
            "<=" => yes(a.v <= b.v),
            _ => yes(a.v >= b.v),
        }
    }
}

/// Operators between two values, those that bind least first.
const TWO: [&[&str]; 10] = [
    &["||"],
    &["&&"],
    &["|"],
    &["^"],
    &["&"],
    &["==", "!=", "<>"],
    &["<", ">", "<=", ">="],
    &["<<", ">>"],
    &["+", "-"],
    &["*", "/", "%"],
];

/// One operation on a stack of words.
#[derive(Clone, Copy)]
enum Op {
    Word(Word),
    /// Input pins from the first on, so many.
    Ins(usize, usize),
    Reg(usize),
    Var(usize),
    /// Entry of a table by its number on the stack.
    Table(usize),
    /// `!`, `~`, `-`.
    One(char),
    Two(&'static str),
    /// `c ? a : b`.
    Pick,
}

/// What a name stands for: also where an assignment goes.
#[derive(Clone, Copy)]
enum Name {
    Ins(usize, usize),
    Outs(usize, usize),
    Reg(usize),
    Var(usize),
    Table(usize),
}

struct Set {
    to: Name,
    /// `:=` acts while this is not 0.
    when: Option<Vec<Op>>,
    ops: Vec<Op>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Comb,
    Edge,
    Level,
}

struct Reg {
    kind: Kind,
    /// Input pin of the clock or the enable.
    clk: usize,
    /// Its first bit among those of all registers, and how many it has.
    first: usize,
    width: usize,
    start: u32,
    delay: f64,
    /// Delay of `:=`.
    soon: f64,
    /// How long the data stand after the edge (or before the enable ends), and the clock.
    stand: f64,
    least: f64,
    /// Its place in [`State::more`]: clock, time of the edge that counts; behind them, when
    /// the data have to stand before the enable ends, level and time of its last change per bit.
    more: usize,
}

#[derive(Default)]
pub struct Block {
    regs: Vec<Reg>,
    sets: Vec<Set>,
    tables: Vec<Vec<u32>>,
    vars: usize,
    /// Input and output pins on the card.
    pins: [usize; 2],
    /// Per output pin, then per bit of the registers.
    pub delay: Vec<f64>,
    /// Bits of all registers, numbers to remember.
    pub bits: usize,
    pub more: usize,
}

type Res<T> = Result<T, String>;

struct Reader<'a> {
    words: &'a [Value],
    at: usize,
    names: HashMap<String, Name>,
    b: Block,
}

impl Reader<'_> {
    fn next(&self, w: &str) -> bool {
        matches!(self.words.get(self.at), Some(Value::Str(s)) if s == w)
    }

    /// Passes the word `w` if it comes next.
    fn is(&mut self, w: &str) -> bool {
        let yes = self.next(w);
        self.at += usize::from(yes);
        yes
    }

    fn found(&self) -> String {
        match self.words.get(self.at) {
            Some(Value::Str(s)) => s.clone(),
            Some(Value::Num(v)) => v.to_string(),
            _ => "the end".into(),
        }
    }

    fn want(&mut self, w: &str) -> Res<()> {
        if self.is(w) {
            return Ok(());
        }
        Err(format!("{w} expected, not {}", self.found()))
    }

    fn name(&mut self) -> Res<String> {
        match self.words.get(self.at) {
            Some(Value::Str(s)) if s.starts_with(|c: char| c == '_' || c.is_alphabetic()) => {
                self.at += 1;
                Ok(s.clone())
            }
            _ => Err(format!("a name expected, not {}", self.found())),
        }
    }

    fn number(&mut self) -> Res<f64> {
        let sign = if self.is("-") { -1.0 } else { 1.0 };
        match self.words.get(self.at) {
            Some(Value::Num(v)) => {
                self.at += 1;
                Ok(sign * v)
            }
            _ => Err(format!("a number expected, not {}", self.found())),
        }
    }

    /// A whole number from `lo` to `hi`.
    fn whole(&mut self, lo: usize, hi: usize) -> Res<usize> {
        let v = self.number()?;
        if v.fract() == 0.0 && v >= lo as f64 && v <= hi as f64 {
            return Ok(v as usize);
        }
        Err(format!("{v} is no whole number from {lo} to {hi}"))
    }

    /// `[a]` or `[a:b]` of the inputs (0) or the outputs (1): the first pin and how many.
    fn pins(&mut self, side: usize) -> Res<(usize, usize)> {
        self.want("[")?;
        let top = self.b.pins[side].checked_sub(1);
        let top = top.ok_or("a pin that is not on the card")?;
        let a = self.whole(0, top)?;
        let b = if self.is(":") {
            self.whole(a, top.min(a + 31))?
        } else {
            a
        };
        self.want("]")?;
        Ok((a, b - a + 1))
    }

    /// `(KEY=value, ..)` with these keys, their values without one.
    fn options<const N: usize>(&mut self, mut v: [(&str, f64); N]) -> Res<[f64; N]> {
        let open = self.is("(");
        while open && !self.is(")") {
            if self.is(",") {
                continue;
            }
            let key = self.name()?;
            let o = v.iter_mut().find(|o| o.0 == key);
            let o = o.ok_or_else(|| format!("{key}= is not supported here"))?;
            self.want("=")?;
            o.1 = if key == "clock" {
                self.want("in")?;
                self.pins(0)?.0 as f64
            } else {
                self.number()?
            };
            if o.1 < 0.0 || key == "width" && !(1..=32).any(|n| f64::from(n) == o.1) {
                return Err(format!("{key}={} is not possible", o.1));
            }
        }
        Ok(v.map(|o| o.1))
    }

    fn define(&mut self, name: String, what: Name) -> Res<()> {
        match self.names.insert(name.clone(), what) {
            None => Ok(()),
            Some(_) => Err(format!("{name} is defined twice")),
        }
    }

    fn port(&mut self, delay: f64) -> Res<()> {
        let [delay] = self.options([("delay", delay)])?;
        let name = self.name()?;
        let out = self.is("out");
        if !out {
            self.want("in")?;
        }
        let (a, n) = self.pins(usize::from(out))?;
        if out {
            self.b.delay[a..a + n].fill(delay);
        }
        self.define(
            name,
            if out {
                Name::Outs(a, n)
            } else {
                Name::Ins(a, n)
            },
        )
    }

    fn register(&mut self, kind: Kind, or: &dyn Fn(&str) -> f64) -> Res<()> {
        let key = |on: bool, key: &'static str| if on { key } else { "" };
        let (edge, level) = (kind == Kind::Edge, kind == Kind::Level);
        let stand = if edge { "hold" } else { "setup" };
        let [delay, width, clk, soon, hold, least] = self.options([
            ("delay", or("reg_delay")),
            ("width", 32.0),
            (key(edge || level, "clock"), f64::NAN),
            (key(edge || level, "asyncdelay"), f64::NAN),
            (
                key(edge || level, stand),
                or(if edge { "hold_time" } else { "setup_time" }),
            ),
            (key(edge, "minclock"), or("min_clock")),
        ])?;
        let name = self.name()?;
        if clk.is_nan() && kind != Kind::Comb {
            return Err(format!("{name}: CLOCK= is missing"));
        }
        if self.is("[") {
            return Err(format!(
                "{name}: a table that can be written is not supported"
            ));
        }
        let start = if self.is("=") { self.number()? } else { 0.0 };
        let (first, more, width) = (self.b.bits, self.b.more, width as usize);
        self.b.bits += width;
        self.b.delay.extend(vec![delay; width]);
        self.b.more += [0, 2, 2 + 2 * width][kind as usize];
        self.define(name, Name::Reg(self.b.regs.len()))?;
        self.b.regs.push(Reg {
            kind,
            clk: clk as usize,
            first,
            width,
            start: start as i64 as u32,
            delay,
            soon: if soon.is_nan() { delay } else { soon },
            stand: hold,
            least,
            more,
        });
        Ok(())
    }

    fn table(&mut self) -> Res<()> {
        let [width] = self.options([("width", 32.0)])?;
        let name = self.name()?;
        let mut size = 1;
        if self.is("[") {
            size = self.whole(1, 1 << 16)?;
            self.want("]")?;
        }
        let mask = u32::MAX >> (32 - width as u32);
        let mut v = Vec::new();
        self.want("=")?;
        while !self.next(";") {
            if !self.is(",") {
                v.push(self.number()? as i64 as u32 & mask);
            }
        }
        if v.len() > size {
            return Err(format!("{name}[{size}] has {} values", v.len()));
        }
        v.resize(size, 0);
        self.define(name, Name::Table(self.b.tables.len()))?;
        self.b.tables.push(v);
        Ok(())
    }

    fn set(&mut self, word: String) -> Res<()> {
        let known = self.names.get(&word).copied();
        let to = match known {
            _ if word == "out" && self.next("[") => {
                let (a, n) = self.pins(1)?;
                Name::Outs(a, n)
            }
            Some(to @ (Name::Reg(_) | Name::Outs(..) | Name::Var(_))) => to,
            None => Name::Var(self.b.vars),
            _ => return Err(format!("{word} cannot be assigned")),
        };
        let mut when = None;
        if matches!(to, Name::Reg(_)) && self.is(":=") {
            let mut c = Vec::new();
            self.binary(&mut c, 0)?;
            self.want("?")?;
            when = Some(c);
        } else {
            self.want("=")?;
        }
        let mut ops = Vec::new();
        self.value(&mut ops)?;
        // (a variable is known behind its assignment)
        if let (None, Name::Var(_)) = (known, to) {
            self.b.vars += 1;
            self.define(word, to)?;
        }
        self.b.sets.push(Set { to, when, ops });
        Ok(())
    }

    fn value(&mut self, ops: &mut Vec<Op>) -> Res<()> {
        self.binary(ops, 0)?;
        if self.is("?") {
            self.value(ops)?;
            self.want(":")?;
            self.value(ops)?;
            ops.push(Op::Pick);
        }
        Ok(())
    }

    /// Operators from rank `r` of [`TWO`] on.
    fn binary(&mut self, ops: &mut Vec<Op>, r: usize) -> Res<()> {
        let Some(own) = TWO.get(r) else {
            return self.unary(ops);
        };
        self.binary(ops, r + 1)?;
        while let Some(op) = own.iter().find(|o| self.is(o)) {
            self.binary(ops, r + 1)?;
            ops.push(Op::Two(op));
        }
        Ok(())
    }

    fn unary(&mut self, ops: &mut Vec<Op>) -> Res<()> {
        fs_spec::stack::check(0);
        for op in ["!", "~", "-", "+"] {
            if self.is(op) {
                self.unary(ops)?;
                ops.extend(op.chars().filter(|c| *c != '+').map(Op::One));
                return Ok(());
            }
        }
        if self.is("(") {
            self.value(ops)?;
            return self.want(")");
        }
        if let Some(Value::Num(v)) = self.words.get(self.at) {
            self.at += 1;
            ops.push(Op::Word(Word::known(*v as i64 as u32)));
            return Ok(());
        }
        let name = self.name()?;
        let op = match self.names.get(&name).copied() {
            _ if name == "in" && self.next("[") => {
                let (a, n) = self.pins(0)?;
                Op::Ins(a, n)
            }
            Some(Name::Ins(a, n)) => Op::Ins(a, n),
            Some(Name::Reg(k)) => Op::Reg(k),
            Some(Name::Var(k)) => Op::Var(k),
            Some(Name::Table(k)) => {
                if self.is("[") {
                    self.value(ops)?;
                    self.want("]")?;
                } else {
                    ops.push(Op::Word(Word::default()));
                }
                Op::Table(k)
            }
            _ => return Err(format!("{name} has no value here")),
        };
        ops.push(op);
        Ok(())
    }
}

/// Values of all registers and output pins that the assignments give.
struct Out {
    regs: Vec<Word>,
    /// Of `:=`: whether it acts, and its value.
    soon: Vec<(u8, Word)>,
    pins: Vec<u8>,
}

impl Block {
    /// Reads the text for a card with so many inputs and outputs; `or`: values of the model.
    pub fn new(words: &[Value], pins: [usize; 2], or: &dyn Fn(&str) -> f64) -> Res<Block> {
        let mut r = Reader {
            words,
            at: 0,
            names: HashMap::new(),
            b: Block {
                pins,
                delay: vec![or("out_delay"); pins[1]],
                // (the first number counts: [`MOST`])
                more: 1,
                ..Block::default()
            },
        };
        while r.at < words.len() {
            if r.is(";") {
                continue;
            }
            let word = r.name()?;
            match word.as_str() {
                "port" => r.port(or("out_delay"))?,
                "comb" => r.register(Kind::Comb, or)?,
                "edge" => r.register(Kind::Edge, or)?,
                "level" => r.register(Kind::Level, or)?,
                "readonly" => r.table()?,
                _ => r.set(word)?,
            }
            if r.at < words.len() {
                r.want(";")?;
            }
        }
        Ok(r.b)
    }

    /// Works out all assignments: `ins`, the levels of the input pins; `regs`, the registers.
    fn work(&self, ins: &dyn Fn(usize) -> u8, regs: &[Word]) -> Out {
        let mut vars = vec![UNKNOWN; self.vars];
        let mut out = Out {
            regs: regs.to_vec(),
            soon: vec![(0, UNKNOWN); regs.len()],
            pins: vec![X; self.pins[1]],
        };
        for s in &self.sets {
            let run = |ops: &[Op]| {
                let mut st: Vec<Word> = Vec::with_capacity(8);
                for op in ops {
                    let mut pop = || st.pop().unwrap_or(UNKNOWN);
                    let w = match *op {
                        Op::Word(w) => w,
                        Op::Ins(a, n) => Word::of((a..a + n).map(ins)),
                        Op::Reg(k) => regs[k],
                        Op::Var(k) => vars[k],
                        Op::Table(k) => match pop() {
                            Word { v, x: 0 } => (self.tables[k].get(v as usize))
                                .map_or(UNKNOWN, |&v| Word::known(v)),
                            _ => UNKNOWN,
                        },
                        Op::One(op) => {
                            let a = pop();
                            match op {
                                '~' => Word {
                                    v: !(a.v | a.x),
                                    x: a.x,
                                },
                                '-' => Word::default().two("-", a),
                                _ => Word::of([super::not(a.truth())].into_iter()),
                            }
                        }
                        Op::Two(op) => {
                            let b = pop();
                            pop().two(op, b)
                        }
                        Op::Pick => {
                            let (b, a) = (pop(), pop());
                            match pop().truth() {
                                0 => b,
                                1 => a,
                                _ => a.or_else(b),
                            }
                        }
                    };
                    st.push(w);
                }
                st.pop().unwrap_or(UNKNOWN)
            };
            let w = run(&s.ops);
            match (s.to, &s.when) {
                (Name::Reg(k), Some(c)) => out.soon[k] = (run(c).truth(), w),
                (Name::Reg(k), None) => out.regs[k] = w,
                (Name::Outs(a, n), _) => {
                    for (n, y) in out.pins[a..a + n].iter_mut().enumerate() {
                        *y = w.bit(n as u32);
                    }
                }
                (Name::Var(k), _) => vars[k] = w,
                _ => {}
            }
        }
        out
    }
}

impl Net {
    /// Block `k` sees its inputs at time `t`: outputs and registers change one delay later, each bit
    /// for itself; at -inf (the state at rest) at once.
    pub fn work(&self, b: &Block, s: &mut State, k: usize, t: f64) {
        let p = &self.parts[k];
        let rest = t == f64::NEG_INFINITY;
        if s.more[k][0] > MOST {
            return;
        }
        let set = |s: &mut State, o: usize, v: u8, d: f64| {
            if rest {
                s.v[o] = v;
            } else if s.v[o] == v {
                s.due[o] = f64::INFINITY;
            } else if s.due[o] == f64::INFINITY || s.to[o] != v {
                (s.due[o], s.to[o]) = (t + d, v);
            } else {
                s.due[o] = fs_spec::fmin(s.due[o], t + d);
            }
        };
        let pins = p.out as usize;
        let bits = pins + b.pins[1];
        let ins: Vec<u8> = p.ins.iter().map(|&i| s.v[i as usize]).collect();
        let ins = |n: usize| ins[n];
        let regs: Vec<Word> = (b.regs.iter())
            .map(|r| Word::of(s.v[bits + r.first..][..r.width].iter().copied()))
            .collect();
        let new = b.work(&ins, &regs);
        for (r, (&data, &(acts, now))) in b.regs.iter().zip(new.regs.iter().zip(&new.soon)) {
            let mut more = std::mem::take(&mut s.more[k]);
            let mine = bits + r.first..bits + r.first + r.width;
            // (a clock that passes X keeps its last level: one edge)
            let mut takes = r.kind == Kind::Comb;
            if !takes {
                let m = &mut more[r.more..];
                let clk = ins(r.clk);
                let clk = if clk == X { m[0] } else { f64::from(clk) };
                let (rise, fall) = (m[0] == 0.0 && clk == 1.0, m[0] == 1.0 && clk == 0.0);
                m[0] = clk;
                takes = if r.kind == Kind::Level {
                    clk == 1.0
                } else {
                    rise && !rest
                };
                let since = t - m[1];
                for (n, o) in mine.clone().enumerate() {
                    // data or a clock that do not stand long enough: the register keeps its bit
                    let level = f64::from(data.bit(n as u32));
                    let late = if r.kind == Kind::Edge {
                        let moved = f64::from(s.to[o]) != level;
                        !takes && (moved && since < r.stand || fall && since < r.least)
                    } else {
                        let late = fall && t - m[3 + 2 * n] < r.stand;
                        if m[2 + 2 * n] != level || rest {
                            (m[2 + 2 * n], m[3 + 2 * n]) = (level, t);
                        }
                        late
                    };
                    if late && !rest {
                        s.due[o] = f64::INFINITY;
                    }
                }
                if takes {
                    m[1] = t;
                }
                if rest || acts == 1 || fall && since < r.least {
                    m[1] = f64::NEG_INFINITY;
                }
            }
            for (n, o) in mine.enumerate() {
                let goal = if s.due[o] < f64::INFINITY {
                    s.to[o]
                } else {
                    s.v[o]
                };
                let own = if takes { data.bit(n as u32) } else { goal };
                let (v, d) = match acts {
                    0 if takes => (own, r.delay),
                    1 => (now.bit(n as u32), r.soon),
                    // it may act or not
                    X if now.bit(n as u32) != own => (X, r.soon),
                    X if takes => (own, r.delay),
                    _ => continue,
                };
                set(s, o, v, d);
            }
            s.more[k] = more;
        }
        for (n, &v) in new.pins.iter().enumerate() {
            set(s, pins + n, v, self.edge[pins + n][usize::from(v == 0)]);
        }
    }

    /// The state of block `k` at rest with its inputs as they are.
    pub fn settle(&self, b: &Block, s: &mut State, k: usize) {
        let first = self.parts[k].out as usize + b.pins[1];
        for r in &b.regs {
            for n in 0..r.width {
                s.v[first + r.first + n] = (r.start >> n & 1) as u8;
            }
        }
        s.more[k].fill(0.0);
        // (registers that feed each other may never rest)
        for _ in 0..100 {
            let before = s.v.clone();
            self.work(b, s, k, f64::NEG_INFINITY);
            if s.v == before {
                break;
            }
        }
    }
}
