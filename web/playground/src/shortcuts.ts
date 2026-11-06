// Keyboard shortcuts as data: other playground modules register theirs with `register`.

export interface Shortcut {
  /** KeyboardEvent.key values, e.g. [" "], ["+", "="], ["ArrowLeft"]. */
  keys: string[];
  /** Shown in the help overlay and in button tooltips, e.g. "Space". */
  label: string;
  /** What it does (help overlay text). */
  help: string;
  run: (e: KeyboardEvent) => void;
  /** Also active while typing in the netlist or an input (default false). */
  global?: boolean;
  /** Needs Ctrl or Cmd (default false). */
  mod?: boolean;
}

export const SHORTCUTS: Shortcut[] = [];

export function register(...s: Shortcut[]): void {
  SHORTCUTS.push(...s);
}

function typing(t: EventTarget | null): boolean {
  const el = t as HTMLElement | null;
  if (!el) return false;
  return el.isContentEditable || el.tagName === "TEXTAREA" || el.tagName === "SELECT" || (el.tagName === "INPUT" && !["checkbox", "radio", "button"].includes((el as HTMLInputElement).type));
}

window.addEventListener("keydown", (e) => {
  const mod = e.ctrlKey || e.metaKey;
  for (const s of SHORTCUTS) {
    if (!s.keys.includes(e.key) || !!s.mod !== mod) continue;
    if (!s.global && typing(e.target)) continue;
    if (!s.mod && e.altKey) continue;
    e.preventDefault();
    s.run(e);
    return;
  }
});
