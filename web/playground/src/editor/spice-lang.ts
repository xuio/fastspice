// CodeMirror 6 language support for SPICE netlists: a StreamLanguage on top of lexLine(),
// a highlight style using the playground's CSS custom properties, and autocomplete.
import { type Completion, type CompletionContext, type CompletionResult } from "@codemirror/autocomplete";
import { HighlightStyle, StreamLanguage, type StringStream, syntaxHighlighting } from "@codemirror/language";
import { Tag, tags as t } from "@lezer/highlight";
import { classifyLine, collectSymbols, DIRECTIVES, type HlSpan, type HlType } from "./spice-syntax";

interface State {
  line: number; // physical lines seen so far
  spans: HlSpan[];
  idx: number;
}

// One tag per highlight class. Most derive from a standard tag so other highlighters still
// give a sensible colour; the colours themselves are the --cm-* variables in style.css.
const TAGS: Record<HlType, Tag> = {
  comment: t.comment,
  directive: t.processingInstruction,
  elemPassive: Tag.define(t.typeName),
  elemSource: Tag.define(t.typeName),
  elemSemi: Tag.define(t.typeName),
  elemBehav: Tag.define(t.typeName),
  elemSub: Tag.define(t.typeName),
  elemOther: t.typeName,
  continuation: t.operator,
  node: t.variableName,
  number: t.number,
  unit: t.unit,
  expr: t.special(t.string),
  string: t.string,
  paramName: t.definition(t.variableName),
  attr: t.propertyName,
  model: t.className,
  keyword: t.keyword,
  word: Tag.define(),
};

export const spiceLanguage = StreamLanguage.define<State>({
  name: "spice",
  startState: () => ({ line: 0, spans: [], idx: 0 }),
  copyState: (s) => ({ line: s.line, spans: s.spans, idx: s.idx }),
  blankLine: (s) => {
    s.line++;
  },
  token(stream: StringStream, s: State): string | null {
    if (stream.sol()) {
      s.spans = classifyLine(stream.string, s.line === 0);
      s.idx = 0;
      s.line++;
    }
    const pos = stream.pos;
    while (s.idx < s.spans.length && s.spans[s.idx].to <= pos) s.idx++;
    const sp = s.spans[s.idx];
    if (!sp) {
      stream.skipToEnd();
      return null;
    }
    if (sp.from > pos) {
      stream.pos = sp.from;
      return null;
    }
    stream.pos = sp.to;
    return sp.type === "word" ? null : sp.type;
  },
  tokenTable: TAGS,
  languageData: { commentTokens: { line: "*" } },
});

/** Highlight class -> CSS colour variable (style.css defines each for light and dark). */
export const HL_VARS: Record<Exclude<HlType, "word">, string> = {
  comment: "--cm-comment",
  directive: "--cm-directive",
  elemPassive: "--cm-el-passive",
  elemSource: "--cm-el-source",
  elemSemi: "--cm-el-semi",
  elemBehav: "--cm-el-behav",
  elemSub: "--cm-el-sub",
  elemOther: "--cm-element",
  continuation: "--cm-cont",
  node: "--cm-node",
  number: "--cm-number",
  unit: "--cm-unit",
  expr: "--cm-param",
  string: "--cm-string",
  paramName: "--cm-param-name",
  attr: "--cm-attr",
  model: "--cm-model",
  keyword: "--cm-keyword",
};
const BOLD = new Set<HlType>(["directive", "elemPassive", "elemSource", "elemSemi", "elemBehav", "elemSub", "elemOther", "continuation"]);

export const spiceHighlight = syntaxHighlighting(
  HighlightStyle.define(
    (Object.keys(HL_VARS) as (keyof typeof HL_VARS)[]).map((k) => ({
      tag: TAGS[k],
      color: `var(${HL_VARS[k]})`,
      ...(k === "comment" ? { fontStyle: "italic" } : {}),
      ...(BOLD.has(k) ? { fontWeight: "600" } : {}),
    })),
  ),
);

/** Autocomplete: dot-directives at a card start, .param names inside { }, deck names elsewhere. */
export function spiceCompletions(ctx: CompletionContext): CompletionResult | null {
  const word = ctx.matchBefore(/[.\w$#µ]+/);
  if (!word && !ctx.explicit) return null;
  const from = word ? word.from : ctx.pos;
  const line = ctx.state.doc.lineAt(ctx.pos);
  const before = line.text.slice(0, from - line.from);
  const text = word?.text ?? "";
  if (text.startsWith(".") && /^\s*$/.test(before)) {
    return { from, options: DIRECTIVES.map((d) => ({ label: d, type: "keyword" })), validFor: /^\.\w*$/ };
  }
  if (!word && !ctx.explicit) return null;
  const sym = collectSymbols(ctx.state.doc.toString());
  const inBrace = before.lastIndexOf("{") > before.lastIndexOf("}");
  const opts: Completion[] = sym.params.map((p) => ({ label: p, type: "variable", detail: ".param" }));
  if (!inBrace) {
    for (const m of sym.models) opts.push({ label: m, type: "class", detail: ".model" });
    for (const m of sym.subckts) opts.push({ label: m, type: "class", detail: ".subckt" });
    for (const e of sym.elements) opts.push({ label: e, type: "function", detail: "element" });
  }
  const self = text;
  const options = opts.filter((o) => o.label !== self);
  return options.length ? { from, options, validFor: /^[\w$#µ]*$/ } : null;
}
