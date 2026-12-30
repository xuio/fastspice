// SPICE netlist lexer, symbol collector and diagnostic parser (pure; no DOM, no CodeMirror).
// Used by the CodeMirror mode (spice-lang.ts) and by the unit tests (web/playground/test/).

export type TokenType =
  | "comment" // * line, ; or $ tail comment, title line
  | "directive" // .tran, .model, ...
  | "element" // first word of an element card (R1, Q2, XU1)
  | "continuation" // leading +
  | "number" // 10k, 1.5meg, 2e-9, 3n
  | "param" // { expression }
  | "attr" // name= (parameter assignment)
  | "string" // "..."
  | "word"; // node names, model names, keywords

export interface Span {
  from: number;
  to: number;
  type: TokenType;
}

const NUMBER = /^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?[a-zµ]*/i;
const WORD = /^[^\s=(),{}"';]+/;

/**
 * Lexes one physical line. `title`: the line is the deck's first line (SPICE title, not a card).
 * Spans cover every non-blank character; types follow SPICE/LTspice rules: `*` at the line start
 * comments the whole line; `;` and a `$` after a blank start a tail comment.
 */
export function lexLine(line: string, title = false): Span[] {
  const spans: Span[] = [];
  const n = line.length;
  let i = 0;
  while (i < n && (line[i] === " " || line[i] === "\t")) i++;
  if (i >= n) return spans;
  if (title || line[i] === "*") return [{ from: i, to: n, type: "comment" }];
  let first = true;
  let depth = 0; // inside { }
  let braceStart = 0;
  while (i < n) {
    const c = line[i];
    if (c === " " || c === "\t" || c === "," || c === "(" || c === ")") {
      i++;
      continue;
    }
    if (depth === 0 && (c === ";" || (c === "$" && (i === 0 || line[i - 1] === " " || line[i - 1] === "\t")))) {
      spans.push({ from: i, to: n, type: "comment" });
      return spans;
    }
    if (c === "{") {
      if (depth === 0) braceStart = i;
      depth++;
      i++;
      continue;
    }
    if (depth > 0) {
      if (c === "}") {
        depth--;
        if (depth === 0) spans.push({ from: braceStart, to: i + 1, type: "param" });
      }
      i++;
      continue;
    }
    if (c === "'") {
      // '...' expressions (LTspice/PSpice) lex like { }.
      const end = line.indexOf("'", i + 1);
      const to = end < 0 ? n : end + 1;
      spans.push({ from: i, to, type: "param" });
      i = to;
      first = false;
      continue;
    }
    if (c === '"') {
      const end = line.indexOf('"', i + 1);
      const to = end < 0 ? n : end + 1;
      spans.push({ from: i, to, type: "string" });
      i = to;
      first = false;
      continue;
    }
    if (first && c === "+") {
      spans.push({ from: i, to: i + 1, type: "continuation" });
      i++;
      first = false;
      continue;
    }
    if (c === "=") {
      i++;
      continue;
    }
    const rest = line.slice(i);
    if (first) {
      const w = WORD.exec(rest)![0];
      spans.push({ from: i, to: i + w.length, type: w.startsWith(".") ? "directive" : "element" });
      i += w.length;
      first = false;
      continue;
    }
    const num = NUMBER.exec(rest);
    const word = WORD.exec(rest);
    const wlen = word ? word[0].length : 1;
    if (num && num[0].length >= wlen) {
      spans.push({ from: i, to: i + num[0].length, type: "number" });
      i += num[0].length;
      continue;
    }
    let j = i + wlen;
    while (j < n && (line[j] === " " || line[j] === "\t")) j++;
    spans.push({ from: i, to: i + wlen, type: line[j] === "=" ? "attr" : "word" });
    i += wlen;
  }
  if (depth > 0) spans.push({ from: braceStart, to: n, type: "param" });
  return spans;
}

/** Highlight classes: a refinement of the lexer's token types (see classifyLine). */
export type HlType =
  | "comment"
  | "directive" // .tran, .model
  | "elemPassive" // R L C K
  | "elemSource" // V I and the controlled sources E F G H
  | "elemSemi" // D Q M J Z
  | "elemBehav" // A (LTspice A-devices) and B (behavioural sources)
  | "elemSub" // X subcircuit instances
  | "elemOther" // S W T O U and anything else
  | "continuation"
  | "node"
  | "number" // mantissa plus SI scale suffix
  | "unit" // letters after the scale suffix (LTspice ignores them)
  | "expr" // { } and ' ' expressions
  | "string"
  | "paramName" // .param left-hand sides
  | "attr" // other name=
  | "model" // model and subcircuit names
  | "keyword" // PULSE SIN AC DC NPN ...
  | "word";

export interface HlSpan {
  from: number;
  to: number;
  type: HlType;
}

/** Source functions, analysis keywords and .model types, matched case-insensitively. */
export const KEYWORDS = new Set(
  (
    "pulse sin sine exp pwl sffm am ac dc tran table poly value laplace freq dec oct lin list uic noise " +
    "temp params: file repeat forever endrepeat trigger npn pnp d nmos pmos njf pjf sw csw vswitch iswitch " +
    "vdmos ako r c l nmf pmf"
  ).split(" "),
);

/** Node count by element letter; X takes all plain words but the last, A takes 8. */
const NODES: Record<string, number> = {
  r: 2, l: 2, c: 2, d: 2, v: 2, i: 2, b: 2, f: 2, h: 2, w: 2,
  q: 3, j: 3, z: 3, m: 4, e: 4, g: 4, s: 4, t: 4, o: 4, u: 3, a: 8,
};
/** Elements whose word after the nodes is a model name (W: after the controlling source). */
const HAS_MODEL = new Set(["d", "q", "j", "z", "m", "s", "o", "u"]);
const ELEMENT_CLASS: Record<string, HlType> = {
  r: "elemPassive", l: "elemPassive", c: "elemPassive", k: "elemPassive",
  v: "elemSource", i: "elemSource", e: "elemSource", f: "elemSource", g: "elemSource", h: "elemSource",
  d: "elemSemi", q: "elemSemi", m: "elemSemi", j: "elemSemi", z: "elemSemi",
  a: "elemBehav", b: "elemBehav", x: "elemSub",
};
const SCALE = /^(?:meg|mil|[fpnuµmkgt])/i;
const MANTISSA = /^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?/i;

/** Splits a number token into mantissa+scale (number) and trailing unit letters (unit). */
function splitNumber(text: string, from: number, out: HlSpan[]): void {
  const m = MANTISSA.exec(text);
  let k = m ? m[0].length : text.length;
  const sc = SCALE.exec(text.slice(k));
  if (sc) k += sc[0].length;
  out.push({ from, to: from + k, type: "number" });
  if (k < text.length) out.push({ from: from + k, to: from + text.length, type: "unit" });
}

/**
 * Lexes one physical line and refines the token types for highlighting: element names by
 * device class, node and model names by position, numbers split from unit letters, .param
 * names and keywords. Continuation lines carry no node positions (attributes only).
 */
export function classifyLine(line: string, title = false): HlSpan[] {
  const spans = lexLine(line, title);
  const out: HlSpan[] = [];
  const head = spans[0];
  let mode: "element" | "directive" | "other" = "other";
  let letter = "";
  let dir = "";
  if (head?.type === "element") {
    mode = "element";
    letter = line[head.from].toLowerCase();
  } else if (head?.type === "directive") {
    mode = "directive";
    dir = line.slice(head.from, head.to).toLowerCase();
  }
  // Plain (word/number) positions after the card name, for node/model placement.
  const plain = spans.filter((s, k) => k > 0 && (s.type === "word" || s.type === "number"));
  const plainIdx = new Map(plain.map((s, k) => [s, k]));
  let nodes = letter === "k" ? 0 : (NODES[letter] ?? 0);
  let modelAt = -1;
  if (mode === "element") {
    if (letter === "x") {
      // Nodes run up to the subcircuit name: the last plain word before "params:".
      let end = plain.findIndex((s) => line.slice(s.from, s.to).toLowerCase() === "params:");
      if (end < 0) end = plain.length;
      nodes = Math.max(0, end - 1);
      modelAt = end - 1;
    } else if (letter === "q" && plain.length >= 5 && plain[4].type === "word") nodes = 4;
    else if (letter === "w") modelAt = nodes + 1;
    else if (HAS_MODEL.has(letter)) modelAt = nodes;
  }
  for (let k = 0; k < spans.length; k++) {
    const s = spans[k];
    const text = line.slice(s.from, s.to);
    let type: HlType;
    if (k === 0 && s.type === "element") type = ELEMENT_CLASS[letter] ?? "elemOther";
    else if (s.type === "param") type = "expr";
    else if (s.type === "attr") type = dir === ".param" || dir === ".params" ? "paramName" : "attr";
    else if (s.type === "element") type = "elemOther";
    else if (s.type !== "word" && s.type !== "number") type = s.type;
    else {
      const pi = plainIdx.get(s) ?? -1;
      if (mode === "element" && pi >= 0 && pi < nodes) type = "node";
      else if (s.type === "word" && KEYWORDS.has(text.toLowerCase())) type = "keyword";
      else if (s.type === "number") {
        splitNumber(text, s.from, out);
        continue;
      } else if ((mode === "element" && pi === modelAt) || (mode === "directive" && pi === 0 && /^\.(model|subckt|ends)$/.test(dir)))
        type = "model";
      else if (mode === "directive" && pi > 0 && dir === ".subckt") type = "node";
      else type = "word";
    }
    out.push({ from: s.from, to: s.to, type });
  }
  return out;
}

export interface Symbols {
  elements: string[];
  models: string[];
  subckts: string[];
  params: string[];
}

/** Names defined in a deck: element names, .model / .subckt names and .param names. */
export function collectSymbols(text: string): Symbols {
  const el = new Set<string>();
  const models = new Set<string>();
  const subckts = new Set<string>();
  const params = new Set<string>();
  const lines = text.split(/\r?\n/);
  let lastDirective = "";
  lines.forEach((line, idx) => {
    if (idx === 0) return;
    const spans = lexLine(line);
    if (spans.length === 0 || spans[0].type === "comment") return;
    const words = spans.map((s) => ({ ...s, text: line.slice(s.from, s.to) }));
    let k = 0;
    let dir = "";
    if (words[0].type === "continuation") {
      dir = lastDirective;
      k = 1;
    } else if (words[0].type === "directive") {
      dir = words[0].text.toLowerCase();
      k = 1;
    } else if (words[0].type === "element") {
      el.add(words[0].text);
      lastDirective = "";
      return;
    }
    lastDirective = dir;
    if ((dir === ".model" || dir === ".subckt") && k === 1 && words[1]) {
      (dir === ".model" ? models : subckts).add(words[1].text);
    }
    if (dir === ".param" || dir === ".params") {
      for (const w of words.slice(k)) if (w.type === "attr") params.add(w.text);
    }
  });
  const sorted = (s: Set<string>) => [...s].sort((a, b) => a.localeCompare(b));
  return { elements: sorted(el), models: sorted(models), subckts: sorted(subckts), params: sorted(params) };
}

export interface DeckDiagnostic {
  /** 1-based line in the deck. */
  line: number;
  severity: "error" | "warning" | "info";
  message: string;
}

/** One located problem from engine output, in the deck or in an added (included) file. */
export interface Problem extends DeckDiagnostic {
  /** Base name of the file the engine names (the deck's own name for deck lines). */
  file: string;
  /** The file is the deck (the editor's text). */
  inDeck: boolean;
  /** Engine finding key (e.g. `lt:model:unresolved:Q`), when the engine printed one. */
  key?: string;
  /** Base name of a `.include` / `.lib` target that was not found. */
  missing?: string;
}

/** fastspice parser diagnostics: `file:line: Severity [key] message`. */
const FS_DIAG = /^(.*?):(\d+): (Note|Warning|Unsupported|Error)\b:?\s*(.*)$/;
/**
 * fastspice findings: `key at file:line: message`, as listed under `declined:` on stderr and as
 * `Fatal Error: ...` lines in the .log (also `Error:` / `Warning:` / `Note:` prefixed). The key
 * has at least one `:` and no spaces (`lt:elem:X:unresolved`).
 */
const FS_FINDING = /^(?:fastspice:\s*)?(?:(Fatal Error|Error|Unsupported|Warning|Note):\s*)?([A-Za-z][\w.+-]*(?::[\w.+-]+)+) at (.+?):(\d+):\s*(.*)$/;
const LT_DIAG = /Error on line (\d+)\s*:?\s*(.*)$/i;
/** An engine error without a location: `Fatal Error: ...`, `Error: ...`, `fastspice: error: ...`. */
const UNLOCATED = /^(?:fastspice:\s*)?(Fatal Error|Error|error)\s*:\s*(\S.*)$/;
const MISSING_INCLUDE = /\.(?:include|inc|lib)\b[^:]*not found:\s*(.+?)\s*$/i;

function baseName(p: string): string {
  return p.replace(/^.*[\\/]/, "");
}

function severityOf(word: string | undefined): DeckDiagnostic["severity"] {
  return word === "Note" ? "info" : word === "Warning" ? "warning" : "error";
}

/** WARNINGs of harmonic balance runs: the numbers may be wrong. */
const HB_WARNING = /^(?:fastspice: )?WARNING: (\.(?:hb|ac hb|noise hb|net hb|meas hb)\b.*)$/;

/**
 * Located problems from engine output (stdout/stderr/log), in output order, duplicates dropped
 * (the same finding appears on stderr and in the .log):
 * - fastspice findings `key at /work/<file>:N: message` (`declined:` list, `Fatal Error:` lines);
 * - fastspice parser lines `file:N: Severity [key] message`;
 * - LTspice-style `Error on line N : ...` (deck lines).
 * `file` is the base name; `inDeck` says whether it is the deck (`deckName`).
 */
export function parseProblems(output: string, deckName: string): Problem[] {
  const out: Problem[] = [];
  const seen = new Set<string>();
  const deck = baseName(deckName).toLowerCase();
  const mk = (path: string | null, line: number, severity: Problem["severity"], message: string, key?: string): Problem => {
    const file = path === null ? baseName(deckName) : baseName(path);
    return { file, inDeck: file.toLowerCase() === deck, line, severity, message, ...(key ? { key } : {}) };
  };
  for (const raw of output.split(/\r?\n/)) {
    const line = raw.trim();
    let p: Problem | null = null;
    const f = FS_FINDING.exec(line);
    const m = f ? null : FS_DIAG.exec(line);
    if (f) {
      p = mk(f[3], Number(f[4]), severityOf(f[1]), `${f[5]} [${f[2]}]`, f[2]);
      const miss = /include/i.test(f[2]) ? MISSING_INCLUDE.exec(f[5]) : null;
      if (miss) p.missing = baseName(miss[1].replace(/^["']|["']$/g, ""));
    } else if (m) {
      p = mk(m[1], Number(m[2]), severityOf(m[3]), `${m[3]}: ${m[4]}`);
    } else {
      const lt = LT_DIAG.exec(line);
      const un = lt ? null : UNLOCATED.exec(line);
      if (lt) p = mk(null, Number(lt[1]), "error", lt[2] || line);
      // An engine error without file:line still gets a row (line 0: no jump, no mark)
      // what a .hb run says about its result has no line of the deck either
      else if (HB_WARNING.test(line)) p = { ...mk(null, 0, "warning", HB_WARNING.exec(line)![1]), line: 0 };
      else if (un) p = { ...mk(null, 0, "error", `${un[1]}: ${un[2]}`), line: 0 };
    }
    if (!p || !(p.line >= 1 || p.line === 0) || !p.file || p.file === "-") continue;
    const k = `${p.file.toLowerCase()}\u0000${p.line}\u0000${p.message}`;
    if (seen.has(k)) continue;
    seen.add(k);
    out.push(p);
  }
  return out;
}

/**
 * Diagnostics for the deck itself from engine output: the deck's own lines of
 * {@link parseProblems} (findings, parser lines, LTspice-style lines).
 */
export function parseDiagnostics(output: string, deckName: string): DeckDiagnostic[] {
  return parseProblems(output, deckName)
    .filter((p) => p.inDeck && p.line >= 1)
    .map(({ line, severity, message }) => ({ line, severity, message }));
}

/** `.include` / `.inc` / `.lib` lines of a deck: 1-based line -> target base name (lower case). */
export function includeLines(deckText: string): Map<number, string> {
  const res = new Map<number, string>();
  deckText.split(/\r?\n/).forEach((text, i) => {
    const m = /^\s*\.(?:include|inc|lib)\s+("[^"]+"|'[^']+'|\S+)/i.exec(text);
    if (m) res.set(i + 1, baseName(m[1].replace(/^["']|["']$/g, "")).toLowerCase());
  });
  return res;
}

/** A deck-line mark for a problem: the problem's own line, or the `.include` line of its file. */
export interface DeckMark extends DeckDiagnostic {
  /** Index of the problem in the list given to {@link deckMarks}. */
  index: number;
}

/**
 * Deck lines to underline for `problems`: a deck problem on its own line (when the deck has it);
 * a problem in an included file on the deck's `.include` / `.lib` line that names that file
 * (message `in file:N: ...`), so it is visible in the editor. Problems in files the deck does not
 * include directly (nested includes) get no mark.
 */
export function deckMarks(problems: readonly Problem[], deckText: string): DeckMark[] {
  const nLines = deckText.split(/\r?\n/).length;
  const incs = includeLines(deckText);
  const marks: DeckMark[] = [];
  problems.forEach((p, index) => {
    if (p.inDeck) {
      if (p.line >= 1 && p.line <= nLines) marks.push({ line: p.line, severity: p.severity, message: p.message, index });
      return;
    }
    const want = p.file.toLowerCase();
    for (const [line, target] of incs) {
      if (target === want) {
        marks.push({ line, severity: p.severity, message: `in ${p.file}:${p.line}: ${p.message}`, index });
        break;
      }
    }
  });
  return marks;
}

/** Dot-directives offered by autocomplete (LTspice/PSpice dialects as accepted by fastspice). */
export const DIRECTIVES = [
  ".ac", ".backanno", ".dc", ".end", ".endl", ".ends", ".four", ".func", ".global", ".ic", ".include",
  ".inc", ".lib", ".machine", ".meas", ".measure", ".model", ".net", ".nodeset", ".noise", ".op",
  ".options", ".param", ".save", ".step", ".subckt", ".temp", ".tf", ".tran", ".wave",
];
