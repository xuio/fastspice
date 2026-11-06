// .param panel (D6): the deck's top-level `.param name=value` assignments, simple values
// editable. Pure parsing here; paramspanel.ts renders it and rewrites one value in the editor.
// Only the plain forms are parsed: `.param a=1 b=2.2k` (one card line, no continuation);
// expressions ({...}, formulas) are listed read-only; a card that does not parse as
// `name=value` pairs is listed read-only as a whole.

export interface ParamEntry {
  name: string;
  /** The value text as written. */
  value: string;
  /** Offsets of `value` in the deck text: an edit replaces [from, to). */
  from: number;
  to: number;
  /** 1-based deck line of the card. */
  line: number;
  /** A plain number with an optional SI suffix/unit (1k, 2.2u, 10Meg, 1e-3, 5V): editable. */
  editable: boolean;
}

/** A plain SPICE number: digits, optional exponent, optional suffix letters (k, Meg, u, µ, V...). */
const SIMPLE = /^[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?[a-zA-Zµ]*$/;

/** True when `v` may replace a value in the deck: one plain SPICE number token. */
export function isSimpleValue(v: string): boolean {
  return SIMPLE.test(v.trim());
}

/** The value token starting at `i` of `s`: a {...} or (...) group, else up to whitespace or ';'. */
function valueEnd(s: string, i: number): number {
  const open = s[i];
  if (open === "{" || open === "(") {
    const close = open === "{" ? "}" : ")";
    let depth = 0;
    for (let k = i; k < s.length; k++) {
      if (s[k] === open) depth++;
      else if (s[k] === close && --depth === 0) return k + 1;
    }
    return -1;
  }
  let k = i;
  while (k < s.length && !/[\s;]/.test(s[k])) k++;
  return k;
}

/** The `name=value` pairs of one .param card body (`body` starts at deck offset `at`), or null when it does not parse. */
function pairs(body: string, at: number, line: number): ParamEntry[] | null {
  const out: ParamEntry[] = [];
  let i = 0;
  for (;;) {
    while (i < body.length && /\s/.test(body[i])) i++;
    if (i >= body.length || body[i] === ";") return out;
    const m = /^([A-Za-z_][\w.]*)\s*=\s*/.exec(body.slice(i));
    if (!m) return null;
    const vs = i + m[0].length;
    const ve = valueEnd(body, vs);
    if (ve <= vs) return null;
    const value = body.slice(vs, ve);
    out.push({ name: m[1], value, from: at + vs, to: at + ve, line, editable: SIMPLE.test(value) });
    i = ve;
    if (i < body.length && !/[\s;]/.test(body[i])) return null; // "a=1+2" style: not a plain pair
  }
}

/**
 * The top-level .param assignments of a deck (line 1 is the title; cards inside
 * .subckt ... .ends are local and left out). A card continued on `+` lines, or one that does not
 * parse as pairs, comes back as one read-only entry with the card text as its value.
 */
export function parseParams(text: string): ParamEntry[] {
  const out: ParamEntry[] = [];
  const lines = text.split("\n");
  let off = 0;
  let depth = 0;
  for (let n = 0; n < lines.length; off += lines[n].length + 1, n++) {
    if (n === 0) continue; // the title line
    const raw = lines[n].replace(/\r$/, "");
    const lead = raw.length - raw.trimStart().length;
    const t = raw.trimStart();
    if (/^\.subckt\b/i.test(t)) depth++;
    else if (/^\.ends\b/i.test(t)) depth = Math.max(0, depth - 1);
    const m = /^\.params?\b/i.exec(t);
    if (!m || depth > 0) continue;
    const bodyAt = lead + m[0].length;
    const continued = n + 1 < lines.length && /^\s*\+/.test(lines[n + 1]);
    const got = continued ? null : pairs(raw.slice(bodyAt), off + bodyAt, n + 1);
    if (got) out.push(...got);
    else out.push({ name: "", value: t, from: off + lead, to: off + raw.length, line: n + 1, editable: false });
  }
  return out;
}
