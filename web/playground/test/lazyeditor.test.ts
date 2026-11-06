import assert from "node:assert/strict";
import { test } from "node:test";

// minimal DOM stand-in: captureState reads document.activeElement
(globalThis as unknown as Record<string, unknown>).document ??= { activeElement: null };
const { clampSel, lazyEditor, lineStart } = await import("../src/editor/lazy.ts");
const { problemLocation, problemSummary } = await import("../src/editor/problems.ts");

function fakeTextarea(text: string) {
  const events: string[] = [];
  const ta = {
    value: text,
    selectionStart: 2,
    selectionEnd: 4,
    selectionDirection: "backward",
    scrollTop: 37,
    scrollLeft: 0,
    readOnly: false,
    setRangeText(t: string, s: number, e: number) {
      this.value = this.value.slice(0, s) + t + this.value.slice(e);
    },
    dispatchEvent(ev: Event) {
      events.push(ev.type);
      return true;
    },
    focus() {},
  };
  return { ta, events };
}

test("clampSel keeps the caret inside the document", () => {
  assert.deepEqual(clampSel({ anchor: 5, head: 99 }, 10), { anchor: 5, head: 10 });
  assert.deepEqual(clampSel({ anchor: -3, head: NaN }, 10), { anchor: 0, head: 0 });
});

test("lazyEditor: calls before the chunk arrives are kept or applied to the textarea; caret and scroll carry over", async () => {
  const { ta, events } = fakeTextarea("R1 a b 1k\n");
  let release!: () => void;
  const gate = new Promise<void>((r) => (release = r));
  const calls: string[] = [];
  const view = {
    state: { doc: { length: 0 } },
    scrollDOM: { scrollTop: 0, scrollLeft: 0 },
    dispatch(t: { selection: { anchor: number; head: number } }) {
      calls.push(`sel ${t.selection.anchor}-${t.selection.head}`);
    },
    focus() {},
  };
  const load = async () => {
    await gate;
    return {
      createEditor(t: { value: string }, o: { readOnly?: boolean }) {
        view.state.doc.length = t.value.length;
        calls.push(`create ro=${o.readOnly} text=${JSON.stringify(t.value)}`);
        return {
          view,
          showDiagnostics: (out: string) => (calls.push(`diag ${out}`), 1),
          clearDiagnostics: () => calls.push("clear"),
          setReadOnly: (r: boolean) => calls.push(`ro ${r}`),
          edit: () => calls.push("edit"),
        };
      },
    };
  };
  const ed = lazyEditor(ta as unknown as HTMLTextAreaElement, load as never);
  // before the swap: the textarea takes edits (as user input), diagnostics wait, read-only applies
  ed.edit(0, "* ");
  assert.equal(ta.value, "* R1 a b 1k\n");
  assert.deepEqual(events, ["input"]);
  ed.showDiagnostics("Error on line 1", "deck.cir");
  ed.setReadOnly(true);
  assert.equal(ta.readOnly, true);
  assert.deepEqual(calls, []);
  release();
  const e = await ed.ready;
  assert.ok(e);
  // created with the current text and read-only state, then caret (backward selection), scroll, diagnostics
  assert.deepEqual(calls, ['create ro=true text="* R1 a b 1k\\n"', "sel 4-2", "diag Error on line 1"]);
  assert.equal(view.scrollDOM.scrollTop, 37);
  // after the swap: calls go to CodeMirror
  ed.edit(0, "x");
  ed.clearDiagnostics();
  assert.deepEqual(calls.slice(-2), ["edit", "clear"]);
});

test("lineStart: offsets of 1-based lines", () => {
  const t = "a\nbb\n\nccc";
  assert.deepEqual([1, 2, 3, 4, 5, 0].map((n) => lineStart(t, n)), [0, 2, 5, 6, -1, -1]);
});

// problems wait for the swap like diagnostics; reveal works on the textarea before it
test("lazyEditor: showProblems is replayed after the swap, the last call wins; reveal goes to the textarea line before it", async () => {
  const { ta } = fakeTextarea("* t\nQ1 c b 0 X\n.end\n");
  let sel: [number, number] | null = null;
  (ta as unknown as { setSelectionRange: (a: number, b: number) => void }).setSelectionRange = (a, b) => (sel = [a, b]);
  let release!: () => void;
  const gate = new Promise<void>((r) => (release = r));
  const calls: string[] = [];
  let cleared: (() => void) | undefined;
  const view = { state: { doc: { length: 0 } }, scrollDOM: { scrollTop: 0, scrollLeft: 0 }, dispatch() {}, focus() {} };
  const load = async () => {
    await gate;
    return {
      createEditor(_t: unknown, o: { onCleared?: () => void }) {
        cleared = o.onCleared;
        return {
          view,
          showDiagnostics: () => (calls.push("diag"), 0),
          showProblems: (ps: { line: number }[]) => (calls.push(`problems ${ps.map((p) => p.line).join(",")}`), ps.length),
          reveal: (i: number, line?: number) => (calls.push(`reveal ${i} ${line}`), true),
          clearDiagnostics: () => calls.push("clear"),
          setReadOnly: () => {},
          edit: () => {},
        };
      },
    };
  };
  let n = 0;
  const ed = lazyEditor(ta as unknown as HTMLTextAreaElement, load as never, { onCleared: () => n++ });
  const p = (line: number) => ({ file: "deck.net", inDeck: true, line, severity: "error" as const, message: "m" });
  ed.showDiagnostics("Error on line 1", "deck.net");
  ed.showProblems([p(2), p(3)]);
  assert.equal(ed.reveal(0, 2), true);
  assert.deepEqual(sel, [4, 4], "line 2 of the textarea");
  assert.equal(ed.reveal(0, 9), false, "no such line");
  assert.equal(ed.reveal(0), false, "an included-file problem has no deck line before the swap");
  release();
  await ed.ready;
  assert.deepEqual(calls, ["problems 2,3"]);
  assert.equal(ed.reveal(1, 3), true);
  assert.deepEqual(calls.slice(-1), ["reveal 1 3"]);
  cleared?.();
  assert.equal(n, 1, "the editor's onCleared reaches the caller");
});

test("problems panel text: counts and locations (included files say so)", () => {
  const p = (severity: "error" | "warning" | "info", file = "deck.net", line = 4) => ({ file, inDeck: file === "deck.net", line, severity, message: "m" });
  assert.equal(problemSummary([]), "");
  assert.equal(problemSummary([p("error"), p("warning"), p("error"), p("info")]), "2 errors, 1 warning, 1 note");
  assert.equal(problemSummary([p("warning")]), "1 warning");
  assert.equal(problemLocation(p("error")), "deck.net:4");
  assert.equal(problemLocation(p("error", "sub.lib", 3)), "sub.lib:3 (added file)");
  assert.equal(problemLocation(p("error", "deck.net", 0)), "deck.net", "no line");
});

test("lazyEditor: a failed chunk keeps the textarea working", async () => {
  const { ta } = fakeTextarea("V1 1 0 1\n");
  const orig = console.warn;
  console.warn = () => {};
  try {
    let n = 0;
    const ed = lazyEditor(ta as unknown as HTMLTextAreaElement, (() => Promise.reject(new Error("offline"))) as never, { onCleared: () => n++ });
    assert.equal(await ed.ready, null);
    ed.edit(0, "* ");
    assert.equal(ta.value, "* V1 1 0 1\n");
    assert.equal(n, 0, "an edit is not a new deck");
    // A new deck on the textarea fallback clears the problems panel
    ta.value = "* other deck\n";
    assert.equal(n, 1);
    ta.value = "* other deck\n";
    assert.equal(n, 1, "the same text again is no new deck");
    assert.equal(ta.value, "* other deck\n");
  } finally {
    console.warn = orig;
  }
});
