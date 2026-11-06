// Lazy netlist editor: the plain <textarea> works from the first paint; CodeMirror (editor.ts and
// its CSS) is a separate chunk loaded by a dynamic import, then swapped in with the same text,
// caret, selection, scroll and focus. Calls made before the swap are kept (diagnostics, read-only)
// or applied to the textarea (edit), so callers never wait for the chunk.
import type { NetlistEditor } from "./editor";
import type { Problem } from "./spice-syntax";

export interface LazyEditor {
  /** Underlines deck lines named in engine output (after the swap; kept until then). */
  showDiagnostics(output: string, deckName: string): void;
  /** Underlines the deck lines of located problems (after the swap; kept until then). */
  showProblems(problems: readonly Problem[]): void;
  /**
   * Goes to problem `index` of the last showProblems call (its current mark), else to deck
   * line `line` when given; false when it went nowhere. Before the swap: line `line` in the
   * textarea.
   */
  reveal(index: number, line?: number): boolean;
  clearDiagnostics(): void;
  setReadOnly(ro: boolean): void;
  /** Inserts text at an offset as a user edit (fires the textarea's input event). */
  edit(at: number, text: string): void;
  /** Resolves with the CodeMirror editor, or null if the chunk failed (the textarea stays). */
  readonly ready: Promise<NetlistEditor | null>;
}

/** The textarea state carried into CodeMirror. */
export interface TextState {
  text: string;
  anchor: number;
  head: number;
  scrollTop: number;
  scrollLeft: number;
  focused: boolean;
}

export function captureState(ta: HTMLTextAreaElement): TextState {
  const back = ta.selectionDirection === "backward";
  const s = ta.selectionStart ?? 0, e = ta.selectionEnd ?? s;
  return {
    text: ta.value,
    anchor: back ? e : s,
    head: back ? s : e,
    scrollTop: ta.scrollTop,
    scrollLeft: ta.scrollLeft,
    focused: document.activeElement === ta,
  };
}

/** Clamps a caret/selection to a document of length `len`. */
export function clampSel(st: Pick<TextState, "anchor" | "head">, len: number): { anchor: number; head: number } {
  const c = (v: number) => Math.max(0, Math.min(len, Number.isFinite(v) ? v : 0));
  return { anchor: c(st.anchor), head: c(st.head) };
}

/** Offset of the start of 1-based line `line` in `text`, or -1 when there is no such line. */
export function lineStart(text: string, line: number): number {
  if (!(line >= 1)) return -1;
  let at = 0;
  for (let n = 1; n < line; n++) {
    const nl = text.indexOf("\n", at);
    if (nl < 0) return -1;
    at = nl + 1;
  }
  return at;
}

/**
 * Calls `onSet` after a programmatic assignment to `ta.value` that changes the text (typing
 * does not use the setter). Wraps the instance's own `value` property or the prototype's.
 */
function watchValue(ta: HTMLTextAreaElement, onSet: () => void): void {
  let d: PropertyDescriptor | undefined;
  for (let o: object | null = ta; o && !d; o = Object.getPrototypeOf(o)) d = Object.getOwnPropertyDescriptor(o, "value");
  if (!d) return;
  const desc = d;
  let data: unknown = desc.value;
  const get = desc.get ? () => String(desc.get!.call(ta)) : () => String(data);
  const set = desc.set ? (v: string) => desc.set!.call(ta, v) : (v: string) => void (data = v);
  Object.defineProperty(ta, "value", {
    configurable: true,
    enumerable: true,
    get,
    set: (v: string) => {
      const old = get();
      set(v);
      if (String(v) !== old) onSet();
    },
  });
}

export function lazyEditor(
  textarea: HTMLTextAreaElement,
  load: () => Promise<typeof import("./editor")> = () => import("./editor"),
  opts: { onCleared?: () => void } = {},
): LazyEditor {
  let ed: NetlistEditor | null = null;
  /** The last diagnostics call made before the swap, replayed on the editor. */
  let pendingDiag: ((e: NetlistEditor) => void) | null = null;
  let ro = false;
  let editing = false;
  // On the plain textarea (before the swap, or for good when the chunk failed) a
  // programmatic new deck drops the pending diagnostics and clears the problems panel, as the
  // editor does; the editor replaces this hook with its own when it mounts
  watchValue(textarea, () => {
    if (ed || editing) return;
    pendingDiag = null;
    opts.onCleared?.();
  });

  const ready = load()
    .then((m) => {
      const st = captureState(textarea);
      const e = m.createEditor(textarea, { readOnly: ro, onCleared: opts.onCleared });
      const view = e.view;
      view.dispatch({ selection: clampSel(st, view.state.doc.length) });
      // the textarea is hidden now; restore its scroll in CodeMirror's scroller
      view.scrollDOM.scrollTop = st.scrollTop;
      view.scrollDOM.scrollLeft = st.scrollLeft;
      if (st.focused) view.focus();
      ed = e;
      if (pendingDiag) pendingDiag(e);
      pendingDiag = null;
      return e;
    })
    .catch((err: unknown) => {
      console.warn("netlist editor: CodeMirror failed to load; the plain textarea stays", err);
      return null;
    });

  return {
    ready,
    showDiagnostics(output, deckName) {
      if (ed) ed.showDiagnostics(output, deckName);
      else pendingDiag = (e) => e.showDiagnostics(output, deckName);
    },
    showProblems(problems) {
      if (ed) ed.showProblems(problems);
      else pendingDiag = (e) => e.showProblems(problems);
    },
    reveal(index, line) {
      if (ed) return ed.reveal(index, line);
      const at = line === undefined ? -1 : lineStart(textarea.value, line);
      if (at < 0) return false;
      textarea.focus();
      textarea.setSelectionRange(at, at);
      return true;
    },
    clearDiagnostics() {
      if (ed) ed.clearDiagnostics();
      else pendingDiag = null;
    },
    setReadOnly(r) {
      ro = r;
      if (ed) ed.setReadOnly(r);
      else textarea.readOnly = r;
    },
    edit(at, text) {
      if (ed) return ed.edit(at, text);
      const pos = Math.min(Math.max(0, at), textarea.value.length);
      editing = true;
      try {
        textarea.setRangeText(text, pos, pos, "end");
      } finally {
        editing = false;
      }
      textarea.dispatchEvent(new Event("input", { bubbles: true }));
      textarea.focus();
    },
  };
}
