// Model library browser: a "Models" button opens a searchable list of the library's .model cards;
// "Insert" puts a card before the deck's .end line (as an edit, so it is saved and undoable).
import { insertionPoint } from "./extract";
import { type LibraryModel, MODELS } from "./library";
import "./models.css";

export interface ModelsApp {
  netlist(): string;
  /** Inserts text at an offset as a user edit. */
  edit(at: number, text: string): void;
  status(text: string, kind?: "" | "ok" | "err" | "busy"): void;
}

function row(m: LibraryModel, app: ModelsApp, dlg: HTMLDialogElement): HTMLElement {
  const li = document.createElement("li");
  const head = document.createElement("div");
  head.className = "models-head";
  const name = document.createElement("strong");
  name.textContent = m.name;
  const type = document.createElement("span");
  type.className = "models-type";
  type.textContent = m.type;
  const desc = document.createElement("span");
  desc.textContent = m.description;
  const ins = document.createElement("button");
  ins.type = "button";
  ins.textContent = "Insert";
  ins.addEventListener("click", () => {
    const deck = app.netlist();
    if (new RegExp(`^\\s*\\.model\\s+${m.name}\\b`, "im").test(deck)) {
      app.status(`The deck already has a .model ${m.name}; not inserted`, "err");
    } else {
      const p = insertionPoint(deck, m.card);
      app.edit(p.at, p.text);
      app.status(`Inserted .model ${m.name}`, "ok");
    }
    dlg.close();
  });
  head.append(name, type, desc, ins);
  const pre = document.createElement("pre");
  pre.textContent = m.card;
  const src = document.createElement("div");
  src.className = "models-src";
  src.textContent = `from ${m.source}`;
  li.append(head, pre, src);
  li.dataset.search = `${m.name} ${m.type} ${m.description} ${m.card}`.toLowerCase();
  return li;
}

/** Adds the "Models" button after `anchor`. */
export function attachModelLibrary(anchor: Element, app: ModelsApp): void {
  const btn = document.createElement("button");
  btn.type = "button";
  btn.textContent = "Models";
  btn.title = "Browse generic device models and insert one into the deck";
  btn.className = "models-btn";
  anchor.after(btn);

  const dlg = document.createElement("dialog");
  dlg.className = "models-dlg";
  dlg.setAttribute("aria-label", "Model library");
  const top = document.createElement("div");
  top.className = "models-top";
  const search = document.createElement("input");
  search.type = "search";
  search.placeholder = "Filter: name, type (npn, nmos, d, sw), parameter…";
  search.setAttribute("aria-label", "Filter models");
  const close = document.createElement("button");
  close.type = "button";
  close.textContent = "Close";
  close.addEventListener("click", () => dlg.close());
  top.append(search, close);
  const note = document.createElement("p");
  note.className = "models-note";
  note.textContent =
    "Generic models from fastspice's own example and test decks (MIT-0). They are not models of specific commercial parts.";
  const list = document.createElement("ul");
  list.className = "models-list";
  for (const m of MODELS) list.append(row(m, app, dlg));
  search.addEventListener("input", () => {
    const q = search.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    for (const li of list.children as HTMLCollectionOf<HTMLElement>) {
      li.hidden = !q.every((w) => li.dataset.search!.includes(w));
    }
  });
  dlg.append(top, note, list);
  dlg.addEventListener("click", (e) => {
    if (e.target === dlg) dlg.close(); // backdrop
  });
  document.body.append(dlg);
  btn.addEventListener("click", () => {
    dlg.showModal();
    search.focus();
  });
}
