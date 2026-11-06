// Trace expressions like LTspice's "Add trace": V(a,b), V(a)-V(b), I(R1)*V(out), db(V(out)) ...
// A small recursive-descent parser (no eval) over complex sample arrays, with simple unit
// tracking (V, A and their products/quotients).

/** Values of one trace: real parts, and imaginary parts for AC data (null when real). */
export interface Wave {
  re: Float64Array;
  im: Float64Array | null;
}

/** Physical dimension as exponents of volt and ampere; null = unknown. dB and degrees are tags. */
export type Dim = { v: number; a: number; tag?: "dB" | "deg" } | null;

export interface Evaluated {
  wave: Wave;
  dim: Dim;
  /** True when the expression is already a real display quantity (db, ph, re, im, abs). */
  real: boolean;
}

/** Resolves a trace name such as `V(out)` or `Ic(Q1)` (case-insensitive) to its data. */
export type Lookup = (name: string) => { wave: Wave; dim: Dim } | null;

export class ExprError extends Error {}

const FUNCS = new Set(["abs", "sqrt", "db", "ph", "re", "im", "mag"]);
const SUFFIX: Record<string, number> = { t: 1e12, g: 1e9, meg: 1e6, k: 1e3, m: 1e-3, u: 1e-6, "µ": 1e-6, n: 1e-9, p: 1e-12, f: 1e-15 };

type Tok = { k: "num"; v: number } | { k: "id"; v: string } | { k: "op"; v: string };

function tokenize(s: string): Tok[] {
  const out: Tok[] = [];
  let i = 0;
  while (i < s.length) {
    const c = s[i];
    if (/\s/.test(c)) {
      i++;
      continue;
    }
    const num = /^(\d+\.?\d*|\.\d+)(e[+-]?\d+)?(meg|[tgkmuµnpf])?/i.exec(s.slice(i));
    if (num && /[\d.]/.test(c)) {
      let v = Number(num[1] + (num[2] ?? ""));
      if (num[3]) v *= SUFFIX[num[3].toLowerCase()];
      out.push({ k: "num", v });
      i += num[0].length;
      continue;
    }
    const id = /^[A-Za-z_][\w.:$#]*/.exec(s.slice(i));
    if (id) {
      out.push({ k: "id", v: id[0] });
      i += id[0].length;
      continue;
    }
    if ("+-*/(),@".includes(c)) { // '@' for V(x)@N
      out.push({ k: "op", v: c });
      i++;
      continue;
    }
    throw new ExprError(`unexpected '${c}'`);
  }
  return out;
}

function mulDim(a: Dim, b: Dim, sign: 1 | -1): Dim {
  if (!a || !b || a.tag || b.tag) return null;
  return { v: a.v + sign * b.v, a: a.a + sign * b.a };
}

const ONE: Dim = { v: 0, a: 0 };

/** Unit text of a dimension: V, A, W, Ω, S, dB, ° or "" (dimensionless); null when unknown. */
export function dimUnit(d: Dim): string | null {
  if (!d) return null;
  if (d.tag === "dB") return "dB";
  if (d.tag === "deg") return "°";
  const key = `${d.v},${d.a}`;
  const map: Record<string, string> = { "0,0": "", "1,0": "V", "0,1": "A", "1,1": "W", "1,-1": "Ω", "-1,1": "S", "2,0": "V²", "0,2": "A²" };
  return map[key] ?? null;
}

/** Parses and evaluates `src` over `n` samples. Throws ExprError with a short message. */
export function evaluate(src: string, n: number, lookup: Lookup): Evaluated {
  const toks = tokenize(src);
  let p = 0;
  const peek = () => toks[p];
  const isOp = (v: string) => peek()?.k === "op" && peek().v === v;
  const expect = (v: string) => {
    if (!isOp(v)) throw new ExprError(`expected '${v}'`);
    p++;
  };

  const constant = (v: number): Evaluated => ({ wave: { re: new Float64Array(n).fill(v), im: null }, dim: ONE, real: false });

  function binary(a: Evaluated, b: Evaluated, op: string): Evaluated {
    const re = new Float64Array(n);
    const cplx = a.wave.im !== null || b.wave.im !== null;
    const im = cplx ? new Float64Array(n) : null;
    const ar = a.wave.re, ai = a.wave.im, br = b.wave.re, bi = b.wave.im;
    for (let i = 0; i < n; i++) {
      const x = ar[i], y = ai ? ai[i] : 0, u = br[i], w = bi ? bi[i] : 0;
      if (op === "+") { re[i] = x + u; if (im) im[i] = y + w; }
      else if (op === "-") { re[i] = x - u; if (im) im[i] = y - w; }
      else if (op === "*") { re[i] = x * u - y * w; if (im) im[i] = x * w + y * u; }
      else {
        const d = u * u + w * w;
        re[i] = (x * u + y * w) / d;
        if (im) im[i] = (y * u - x * w) / d;
      }
    }
    let dim: Dim;
    if (op === "+" || op === "-") {
      const da = a.dim, db = b.dim;
      dim = da && db && da.v === db.v && da.a === db.a && da.tag === db.tag ? da : null;
    } else dim = mulDim(a.dim, b.dim, op === "*" ? 1 : -1);
    return { wave: { re, im }, dim, real: false };
  }

  function func(name: string, a: Evaluated): Evaluated {
    const re = new Float64Array(n);
    const ar = a.wave.re, ai = a.wave.im;
    for (let i = 0; i < n; i++) {
      const x = ar[i], y = ai ? ai[i] : 0;
      switch (name) {
        case "abs": case "mag": re[i] = Math.hypot(x, y); break;
        case "sqrt": re[i] = ai ? Math.sqrt(Math.hypot(x, y)) : Math.sqrt(x); break;
        case "db": re[i] = 20 * Math.log10(Math.hypot(x, y)); break;
        case "ph": re[i] = (Math.atan2(y, x) * 180) / Math.PI; break;
        case "re": re[i] = x; break;
        case "im": re[i] = y; break;
      }
    }
    let dim: Dim = a.dim;
    if (name === "db") dim = { v: 0, a: 0, tag: "dB" };
    else if (name === "ph") dim = { v: 0, a: 0, tag: "deg" };
    else if (name === "sqrt") dim = a.dim && !a.dim.tag && a.dim.v % 2 === 0 && a.dim.a % 2 === 0 ? { v: a.dim.v / 2, a: a.dim.a / 2 } : null;
    return { wave: { re, im: null }, dim, real: true };
  }

  function primary(): Evaluated {
    const t = peek();
    if (!t) throw new ExprError("unexpected end");
    if (t.k === "num") {
      p++;
      return constant(t.v);
    }
    if (t.k === "op" && t.v === "(") {
      p++;
      const e = sum();
      expect(")");
      return e;
    }
    if (t.k === "op" && (t.v === "-" || t.v === "+")) {
      p++;
      const e = primary();
      return t.v === "-" ? binary(constant(0), e, "-") : e;
    }
    if (t.k === "id") {
      p++;
      const name = t.v;
      const low = name.toLowerCase();
      if (FUNCS.has(low) && isOp("(")) {
        p++;
        const a = sum();
        expect(")");
        return func(low, a);
      }
      if (isOp("(")) {
        // a trace reference: collect the raw text up to the matching ')', e.g. V(a,b) or I(R1)
        p++;
        const args: string[] = [];
        let cur = "";
        while (peek() && !isOp(")")) {
          const q = toks[p++];
          if (q.k === "op" && q.v === ",") {
            args.push(cur);
            cur = "";
          } else cur += String(q.v);
        }
        expect(")");
        args.push(cur);
        const at = atRun(); // V(x)@N = run N of a .step plot
        if (args.length === 2 && low === "v") {
          const a = ref(`V(${args[0]})${at}`);
          const b = args[1] === "0" ? constant(0) : ref(`V(${args[1]})${at}`);
          return binary(a, b, "-");
        }
        if (args.length !== 1) throw new ExprError(`${name}(…): one argument expected`);
        return ref(`${name}(${args[0]})${at}`);
      }
      if (low === "pi") return constant(Math.PI);
      return ref(`${name}${atRun()}`);
    }
    throw new ExprError(`unexpected '${t.v}'`);
  }

  /** Optional `@N` run suffix after a trace reference: "" or "@N". */
  function atRun(): string {
    if (!isOp("@")) return "";
    p++;
    const t = toks[p++];
    if (t?.k !== "num" || !Number.isInteger(t.v) || t.v < 1) throw new ExprError("expected a run number after '@'");
    return `@${t.v}`;
  }

  function ref(name: string): Evaluated {
    const r = lookup(name);
    if (!r) throw new ExprError(`unknown trace ${name}`);
    return { wave: r.wave, dim: r.dim, real: false };
  }

  function product(): Evaluated {
    let a = primary();
    while (isOp("*") || isOp("/")) {
      const op = String(toks[p++].v);
      a = binary(a, primary(), op);
    }
    return a;
  }

  function sum(): Evaluated {
    let a = product();
    while (isOp("+") || isOp("-")) {
      const op = String(toks[p++].v);
      a = binary(a, product(), op);
    }
    return a;
  }

  if (toks.length === 0) throw new ExprError("empty expression");
  const r = sum();
  if (p < toks.length) throw new ExprError(`unexpected '${String(toks[p].v)}'`);
  return r;
}
