// Netlist editor: CodeMirror 6 mounted in place of the playground's <textarea>. Loaded lazily
// (lazy.ts: a separate chunk; the plain textarea serves until it arrives).
//
// The textarea stays in the DOM (hidden) and keeps working as the model main.ts talks to:
// reading/writing `textarea.value` goes to the editor, and user edits fire the textarea's
// "input" event (programmatic writes do not, like a real textarea). A Ctrl/Cmd/Alt-click puts the
// textarea's caret on the clicked position and re-sends the click to the textarea, so the probe
// handler in main.ts works unchanged. Ctrl/Cmd+Enter is the page's global run shortcut.
import { autocompletion, closeBrackets, completionKeymap } from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { bracketMatching } from "@codemirror/language";
import { type Diagnostic, forEachDiagnostic, lintGutter, setDiagnostics } from "@codemirror/lint";
import { Compartment, EditorState, type Extension } from "@codemirror/state";
import {
  drawSelection,
  EditorView,
  highlightActiveLine,
  highlightActiveLineGutter,
  highlightSpecialChars,
  keymap,
  lineNumbers,
} from "@codemirror/view";
import "./editor.css";
import { spiceCompletions, spiceHighlight, spiceLanguage } from "./spice-lang";
import { deckMarks, parseProblems, type Problem } from "./spice-syntax";

export interface EditorOptions {
  readOnly?: boolean;
  /** Called when a programmatic text change (a new deck) drops the diagnostics. */
  onCleared?: () => void;
}

export interface NetlistEditor {
  view: EditorView;
  /** Underlines the deck lines named in engine output (stdout/stderr/log); returns the count. */
  showDiagnostics(output: string, deckName: string): number;
  /**
   * Underlines the deck lines of `problems` (problems in included files on the deck's
   * `.include` line, see deckMarks); returns the number of marks.
   */
  showProblems(problems: readonly Problem[]): number;
  /**
   * Moves the caret to problem `index` of the last showProblems call, at its mark's current
   * position (marks move with edits), scrolls it into view and focuses the editor. Without a
   * mark (none, or edited away) it goes to deck line `line` (1-based) when given and present;
   * false when it went nowhere.
   */
  reveal(index: number, line?: number): boolean;
  clearDiagnostics(): void;
  setReadOnly(ro: boolean): void;
  /** Inserts text at an offset as a user edit (undoable; fires the textarea's input event). */
  edit(at: number, text: string): void;
}

export function createEditor(textarea: HTMLTextAreaElement, opts: EditorOptions = {}): NetlistEditor {
  const valueDesc = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!;
  const initial = valueDesc.get!.call(textarea) as string;
  const ro = new Compartment();
  const roExt = (r: boolean): Extension => [EditorState.readOnly.of(r), EditorView.editable.of(!r)];
  let programmatic = false;

  const view = new EditorView({
    parent: textarea.parentElement!,
    state: EditorState.create({
      doc: initial,
      extensions: [
        lineNumbers(),
        highlightActiveLineGutter(),
        highlightSpecialChars(),
        history(),
        drawSelection(),
        bracketMatching(),
        closeBrackets(),
        highlightActiveLine(),
        spiceLanguage,
        spiceHighlight,
        autocompletion({ override: [spiceCompletions] }),
        lintGutter(),
        keymap.of([
          ...completionKeymap,
          ...defaultKeymap,
          ...historyKeymap,
          indentWithTab,
        ]),
        ro.of(roExt(!!opts.readOnly)),
        EditorView.contentAttributes.of({ "aria-label": textarea.getAttribute("aria-label") ?? "Netlist" }),
        EditorView.domEventHandlers({
          mousedown: (e, v) => {
            if (!(e.ctrlKey || e.metaKey || e.altKey) || e.button !== 0) return false;
            const pos = v.posAtCoords({ x: e.clientX, y: e.clientY });
            if (pos === null) return false;
            e.preventDefault();
            textarea.setSelectionRange(pos, pos);
            const init = { bubbles: true, ctrlKey: e.ctrlKey, metaKey: e.metaKey, altKey: e.altKey, shiftKey: e.shiftKey, clientX: e.clientX, clientY: e.clientY };
            textarea.dispatchEvent(new MouseEvent("click", init));
            return true;
          },
        }),
        EditorView.updateListener.of((u) => {
          if (!u.docChanged) return;
          valueDesc.set!.call(textarea, u.state.doc.toString());
          // Diagnostics stay and move with the text (the lint state maps them through edits).
          if (!programmatic) textarea.dispatchEvent(new Event("input", { bubbles: true }));
        }),
      ],
    }),
  });
  textarea.parentElement!.insertBefore(view.dom, textarea);
  textarea.hidden = true;

  Object.defineProperty(textarea, "value", {
    configurable: true,
    get: () => view.state.doc.toString(),
    set: (v: string) => {
      const s = String(v);
      valueDesc.set!.call(textarea, s);
      if (s === view.state.doc.toString()) return;
      programmatic = true;
      try {
        view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: s }, selection: { anchor: 0 } });
        clear();
      } finally {
        programmatic = false;
      }
      opts.onCleared?.();
    },
  });

  /** Problem index -> its lint diagnostic (identity is kept by the lint state through edits). */
  let marks = new Map<number, Diagnostic>();
  function clear(): void {
    marks = new Map();
    view.dispatch(setDiagnostics(view.state, []));
  }

  function showProblems(problems: readonly Problem[]): number {
    const doc = view.state.doc;
    const diags: Diagnostic[] = [];
    marks = new Map();
    for (const m of deckMarks(problems, doc.toString())) {
      if (m.line > doc.lines) continue;
      const l = doc.line(m.line);
      const lead = l.text.length - l.text.trimStart().length;
      const d: Diagnostic = { from: l.from + lead, to: Math.max(l.to, l.from + lead), severity: m.severity, message: m.message };
      marks.set(m.index, d);
      diags.push(d);
    }
    view.dispatch(setDiagnostics(view.state, diags));
    return diags.length;
  }

  function reveal(index: number, line?: number): boolean {
    const want = marks.get(index);
    let at = -1;
    if (want) forEachDiagnostic(view.state, (d, from) => {
      if (d === want && at < 0) at = from;
    });
    if (at < 0 && line !== undefined && line >= 1 && line <= view.state.doc.lines) at = view.state.doc.line(line).from;
    if (at < 0) return false;
    view.dispatch({ selection: { anchor: at }, scrollIntoView: true });
    view.focus();
    return true;
  }

  return {
    view,
    showDiagnostics: (output, deckName) => showProblems(parseProblems(output, deckName)),
    showProblems,
    reveal,
    clearDiagnostics: clear,
    setReadOnly: (r) => view.dispatch({ effects: ro.reconfigure(roExt(r)) }),
    edit: (at, text) => {
      const pos = Math.min(Math.max(0, at), view.state.doc.length);
      view.dispatch({ changes: { from: pos, insert: text }, selection: { anchor: pos + text.length }, scrollIntoView: true, userEvent: "input" });
      view.focus();
    },
  };
}
