// Problems panel (D1): the located errors/warnings of the last run as a list
// under the editor. A row jumps to its line (a problem in an added include file jumps to the
// deck's .include line that names it); a missing .include/.lib target offers "Add files…".
// Plain DOM, no CodeMirror: it lives in the main chunk and works with the textarea fallback.
import type { Problem } from "./spice-syntax";

export interface ProblemsHooks {
  /** Go to problem `index` (its mark), else to deck line `line`; false when it went nowhere. */
  reveal(index: number, line?: number): boolean;
  /** Opens the page's Add files picker. */
  addFiles(): void;
  /** A file of this name is next to the deck now (case-insensitive). */
  hasFile(name: string): boolean;
  /** Text of line `line` (1-based) of the added file `name`, when it is next to the deck. */
  fileLine?(name: string, line: number): string | undefined;
}

export interface ProblemsPanel {
  show(problems: readonly Problem[]): void;
  clear(): void;
  /** Re-renders (after files were added or removed: "Add files…" becomes "added, run again"). */
  refresh(): void;
}

const SEV_WORD: Record<Problem["severity"], string> = { error: "Error", warning: "Warning", info: "Note" };

/** "2 errors, 1 warning" style count line (empty list: ""). */
export function problemSummary(problems: readonly Problem[]): string {
  const n = { error: 0, warning: 0, info: 0 };
  for (const p of problems) n[p.severity]++;
  const part = (k: number, one: string, many: string) => (k ? [`${k} ${k === 1 ? one : many}`] : []);
  return [...part(n.error, "error", "errors"), ...part(n.warning, "warning", "warnings"), ...part(n.info, "note", "notes")].join(", ");
}

/**
 * Where a problem is: `deck.net:4`, `sub.lib:3 (added file)` for an included file, or
 * `deck.net` for an engine error without a line (line 0).
 */
export function problemLocation(p: Problem): string {
  return `${p.file}${p.line >= 1 ? `:${p.line}` : ""}${p.inDeck ? "" : " (added file)"}`;
}

export function problemsPanel(el: HTMLElement, hooks: ProblemsHooks): ProblemsPanel {
  let list: readonly Problem[] = [];
  el.setAttribute("role", "region");
  el.setAttribute("aria-label", "Problems");

  function row(p: Problem, index: number): HTMLLIElement {
    const li = document.createElement("li");
    li.className = `problem ${p.severity}`;
    const jump = document.createElement("button");
    jump.type = "button";
    jump.className = "problem-jump";
    const sev = document.createElement("span");
    sev.className = "problem-sev";
    sev.textContent = SEV_WORD[p.severity];
    const loc = document.createElement("span");
    loc.className = "problem-loc";
    loc.textContent = problemLocation(p);
    const msg = document.createElement("span");
    msg.className = "problem-msg";
    msg.textContent = p.message;
    jump.append(sev, loc, msg);
    if (p.line < 1) {
      // An engine error without a location: a row, nothing to jump to
      jump.disabled = true;
      jump.title = "The engine gave no line for this error";
      li.append(jump);
      return li;
    }
    jump.title = p.inDeck
      ? `Go to line ${p.line} of the deck`
      : `In the added file ${p.file}, line ${p.line}: go to the deck line that includes it`;
    // An added file has no editor: its offending line is shown in the row
    const src = p.inDeck ? undefined : hooks.fileLine?.(p.file, p.line);
    if (src !== undefined) {
      const code = document.createElement("code");
      code.className = "problem-src";
      code.textContent = src.trim();
      code.title = `${p.file}, line ${p.line}`;
      jump.append(code);
    }
    jump.addEventListener("click", () => {
      if (!hooks.reveal(index, p.inDeck ? p.line : undefined)) {
        jump.title = p.inDeck ? `Line ${p.line} is no longer in the deck` : `The deck does not include ${p.file} directly`;
      }
    });
    li.append(jump);
    if (p.missing) {
      if (hooks.hasFile(p.missing)) {
        const ok = document.createElement("span");
        ok.className = "problem-fix done";
        ok.textContent = `${p.missing} added: run again`;
        li.append(ok);
      } else {
        const add = document.createElement("button");
        add.type = "button";
        add.className = "problem-fix";
        add.textContent = "Add files…";
        add.title = `${p.missing} was not found: add it next to the deck, then run again`;
        add.addEventListener("click", () => hooks.addFiles());
        li.append(add);
      }
    }
    return li;
  }

  function render(): void {
    el.replaceChildren();
    el.hidden = list.length === 0;
    if (list.length === 0) return;
    const head = document.createElement("div");
    head.className = "problems-head";
    head.textContent = `Problems: ${problemSummary(list)}`;
    const ul = document.createElement("ul");
    list.forEach((p, i) => ul.append(row(p, i)));
    el.append(head, ul);
  }

  return {
    show(problems) {
      list = [...problems];
      render();
    },
    clear() {
      list = [];
      render();
    },
    refresh: render,
  };
}
