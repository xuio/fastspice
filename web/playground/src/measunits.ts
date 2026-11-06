// Units for the .meas table, read from the deck's .meas directives: the
// measured quantity decides the unit (V(..) -> V, I(..) -> A, V*I -> W, db() -> dB, a
// TRIG/TARG or WHEN result -> the analysis' x axis: s, Hz, or the .dc sweep source's unit).
// Anything not recognised (PARAM expressions, mixed expressions) stays unitless: a wrong
// unit would mislead, a missing one does not. Values get SI prefixes (5.26586 ns).

type Analysis = "tran" | "ac" | "dc" | "noise" | "";

/** Logical deck lines: comments dropped, "+" continuation lines joined. */
function deckLines(deck: string): string[] {
  const out: string[] = [];
  for (const raw of deck.replace(/\r/g, "").split("\n")) {
    const line = raw.replace(/\s;.*$/, "").replace(/^;.*$/, "");
    if (/^\s*\*/.test(line)) continue;
    const t = line.trim();
    if (t.startsWith("+") && out.length > 0) out[out.length - 1] += ` ${t.slice(1)}`;
    else if (t !== "") out.push(t);
  }
  return out;
}

/** Unit of a single quantity expression (no spaces), or "" when not recognised. */
export function exprUnit(e: string, an: Analysis): string {
  let s = e.replace(/\s+/g, "").toLowerCase();
  // unary minus, outer parentheses and unit-preserving wrappers
  for (;;) {
    const w = /^(?:abs|mag|re|im|real|imag)\((.*)\)$/.exec(s);
    if (s.startsWith("-")) s = s.slice(1);
    else if (w && balanced(w[1])) s = w[1];
    else if (s.startsWith("(") && s.endsWith(")") && balanced(s.slice(1, -1))) s = s.slice(1, -1);
    else break;
  }
  const db = /^db\((.*)\)$/.exec(s);
  if (db && balanced(db[1])) return "dB";
  const ph = /^(?:ph|phase)\((.*)\)$/.exec(s);
  if (ph && balanced(ph[1])) return "°";
  const V = String.raw`v\([^()]*\)`;
  const I = String.raw`i\w?\([^()]*\)`;
  const noise = an === "noise" ? "/√Hz" : "";
  if (new RegExp(`^${V}(?:[-+]${V})*$`).test(s)) return `V${noise}`;
  if (new RegExp(`^${I}(?:[-+]${I})*$`).test(s)) return `A${noise}`;
  if (an !== "noise" && (new RegExp(`^${V}\\*${I}$`).test(s) || new RegExp(`^${I}\\*${V}$`).test(s))) return "W";
  if (an !== "noise" && new RegExp(`^${V}/${I}$`).test(s)) return "Ω";
  return "";
}

function balanced(s: string): boolean {
  let d = 0;
  for (const c of s) {
    if (c === "(") d++;
    else if (c === ")" && --d < 0) return false;
  }
  return d === 0;
}

/** Unit of the x axis of an analysis (the .dc sweep: its first source's unit). */
function xUnit(an: Analysis, lines: string[]): string {
  if (an === "tran") return "s";
  if (an === "ac" || an === "noise") return "Hz";
  if (an === "dc") {
    const dc = lines.find((l) => /^\.dc\s/i.test(l));
    const src = dc?.split(/\s+/)[1]?.toLowerCase() ?? "";
    if (src === "temp") return "°C";
    if (src.startsWith("v")) return "V";
    if (src.startsWith("i")) return "A";
  }
  return "";
}

/**
 * Unit per .meas name (lower-case, as the result table keys them) for the deck's own
 * .meas directives. Names without a recognised unit are left out.
 */
export function measUnits(deck: string): Map<string, string> {
  const lines = deckLines(deck);
  const analyses = new Set(lines.map((l) => /^\.(tran|ac|dc|noise)\b/i.exec(l)?.[1].toLowerCase()).filter((a): a is string => !!a));
  const only: Analysis = analyses.size === 1 ? ([...analyses][0] as Analysis) : "";
  const units = new Map<string, string>();
  for (const l of lines) {
    const m = /^\.meas(?:ure)?\s+(?:(tran|ac|dc|noise|op)\s+)?(\S+)\s+(.*)$/i.exec(l);
    if (!m) continue;
    const an = ((m[1]?.toLowerCase() ?? only) === "op" ? "" : (m[1]?.toLowerCase() ?? only)) as Analysis;
    const name = m[2].toLowerCase();
    const rest = m[3];
    const u = measUnit(rest, an, lines);
    if (u) units.set(name, u);
  }
  return units;
}

function measUnit(rest: string, an: Analysis, lines: string[]): string {
  const r = rest.trim();
  if (/^param\b/i.test(r)) return "";
  if (/^trig\b/i.test(r) || /\btarg\b/i.test(r)) return xUnit(an, lines);
  const find = /^find\s+(.*?)\s+(?:when|at)\b/i.exec(r);
  if (find) return exprUnit(find[1], an);
  if (/^when\b/i.test(r)) return xUnit(an, lines);
  const agg = /^(avg|rms|max|min|pp|integ|deriv)\s+(.*?)(?:\s+(?:from|to|trig|targ|td|at|when)\b.*)?$/i.exec(r);
  if (agg) {
    const fn = agg[1].toLowerCase();
    const u = exprUnit(agg[2], an);
    if (!u || u === "dB" || u === "°") return fn === "integ" || fn === "deriv" ? "" : u;
    const x = xUnit(an, lines);
    if (fn === "integ") return an === "noise" && u.endsWith("/√Hz") ? u.slice(0, -4) : x ? `${u}·${x}` : "";
    if (fn === "deriv") return x ? `${u}/${x}` : "";
    return u;
  }
  return "";
}

const PREFIX: [number, string][] = [
  [1e12, "T"],
  [1e9, "G"],
  [1e6, "M"],
  [1e3, "k"],
  [1, ""],
  [1e-3, "m"],
  [1e-6, "µ"],
  [1e-9, "n"],
  [1e-12, "p"],
  [1e-15, "f"],
];

/** Units printed without SI prefix (logarithmic or angular). */
const NO_PREFIX = new Set(["dB", "°", "°C"]);

/**
 * A .meas value for the table: 6 significant digits, an SI prefix when the unit has one
 * (5.26586 ns, 12.5 mV), plain numbers when unitless (the exact text stays on hover).
 */
export function fmtMeas(v: number | null, unit = ""): string {
  if (v === null) return "failed";
  if (!Number.isFinite(v)) return String(v);
  if (!unit || NO_PREFIX.has(unit)) {
    const plain = Math.abs(v) !== 0 && (Math.abs(v) < 1e-3 || Math.abs(v) >= 1e6) ? v.toExponential(5) : String(Number(v.toPrecision(6)));
    return unit === "°" ? `${plain}°` : unit ? `${plain} ${unit}` : plain;
  }
  const a = Math.abs(v);
  if (a === 0) return `0 ${unit}`;
  if (a < 1e-15 / 2 || a >= 1e15) return `${v.toExponential(5)} ${unit}`;
  let [scale, p] = PREFIX[PREFIX.length - 1];
  for (const [s, q] of PREFIX) {
    if (a >= s) {
      [scale, p] = [s, q];
      break;
    }
  }
  let m = Number((v / scale).toPrecision(6));
  // rounding can reach the next prefix (999.9996 m -> 1000 m): move up one
  const i = PREFIX.findIndex(([s]) => s === scale);
  if (Math.abs(m) >= 1000 && i > 0) {
    [scale, p] = PREFIX[i - 1];
    m = Number((v / scale).toPrecision(6));
  }
  return `${m} ${p}${unit}`;
}
