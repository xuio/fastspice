// Share via link (+ load from a GitHub gist after confirmation).
//
// attachShare() adds a "Share" button with a small popover (copy link, copy embed code, or a
// .net download when the link would be too long) and loads a shared state from the page URL.
import "./share.css";
import { buildLink, decodeState, encodeState, type LinkParams, MAX_URL_LENGTH, parseLinkParams, type ShareState } from "./codec";

export type { ShareState };

/** What the share feature needs from the app (main.ts wires it). */
export interface ShareApp {
  get(): ShareState;
  apply(s: ShareState): void;
  addFile(name: string, bytes: Uint8Array): void;
  status(text: string, kind?: "" | "ok" | "err" | "busy"): void;
}

export interface ShareHandle {
  params: LinkParams;
  /** Settles once a shared state (link or confirmed gist) has been applied or rejected. */
  loaded: Promise<boolean>;
}

const GIST_API = "https://api.github.com/gists/";
const GIST_MAX_FILE = 1 << 20;
const NETLIST_EXT = /\.(net|cir|sp|spi|ckt|txt)$/i;

function download(name: string, text: string): void {
  const a = document.createElement("a");
  a.href = URL.createObjectURL(new Blob([text], { type: "text/plain" }));
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
}

/** <iframe> snippet for embedding the given link. */
export function embedSnippet(link: string): string {
  const u = new URL(link);
  const p = new URLSearchParams(u.hash.slice(1));
  p.set("embed", "1");
  u.hash = p.toString();
  const src = u.toString().replace(/&/g, "&amp;").replace(/"/g, "&quot;");
  return `<iframe src="${src}" width="800" height="450" style="border:1px solid #ccc" title="fastspice simulation" loading="lazy"></iframe>`;
}

async function copy(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

function buildPopover(btn: HTMLButtonElement, app: ShareApp): void {
  const pop = document.createElement("div");
  pop.className = "share-pop";
  pop.hidden = true;
  pop.setAttribute("role", "dialog");
  pop.setAttribute("aria-label", "Share");
  btn.after(pop);

  const close = () => {
    pop.hidden = true;
    btn.setAttribute("aria-expanded", "false");
  };
  document.addEventListener("pointerdown", (e) => {
    if (!pop.hidden && !pop.contains(e.target as Node) && e.target !== btn) close();
  });
  pop.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      close();
      btn.focus();
    }
  });

  btn.addEventListener("click", async () => {
    if (!pop.hidden) return close();
    const s = app.get();
    const link = buildLink(location.href, { s: await encodeState(s) });
    pop.replaceChildren();
    if (link.length > MAX_URL_LENGTH) {
      const p = document.createElement("p");
      p.textContent = `This deck is too large for a link (${link.length} characters; limit ${MAX_URL_LENGTH}). Share the netlist file instead.`;
      const dl = document.createElement("button");
      dl.type = "button";
      dl.textContent = `Download ${s.deck ?? "deck.net"}`;
      dl.addEventListener("click", () => download(s.deck ?? "deck.net", s.netlist));
      pop.append(p, dl);
    } else {
      const input = document.createElement("input");
      input.readOnly = true;
      input.value = link;
      input.setAttribute("aria-label", "Share link");
      const row = document.createElement("div");
      row.className = "share-row";
      const mk = (label: string, text: () => string) => {
        const b = document.createElement("button");
        b.type = "button";
        b.textContent = label;
        b.addEventListener("click", async () => {
          const ok = await copy(text());
          b.textContent = ok ? "Copied" : "Copy failed: select and copy";
          setTimeout(() => (b.textContent = label), 1500);
        });
        return b;
      };
      row.append(mk("Copy link", () => link), mk("Copy embed code", () => embedSnippet(link)));
      const note = document.createElement("p");
      note.className = "share-note";
      note.textContent = s.files?.length
        ? `The link holds the netlist and view settings, not the added files (${s.files.join(", ")}).`
        : "The link holds the netlist and view settings; nothing is uploaded.";
      pop.append(input, row, note);
      queueMicrotask(() => input.select());
    }
    pop.hidden = false;
    btn.setAttribute("aria-expanded", "true");
  });
}

interface GistFile {
  filename?: unknown;
  content?: unknown;
  truncated?: unknown;
  size?: unknown;
}

async function loadGist(id: string, app: ShareApp): Promise<boolean> {
  const ok = window.confirm(
    `This link asks to load a netlist from GitHub gist ${id}.\n\n` +
      "Loading contacts api.github.com and replaces the editor content. Only continue if you trust the link.",
  );
  if (!ok) {
    app.status("Gist not loaded");
    return false;
  }
  app.status(`Loading gist ${id}…`, "busy");
  const r = await fetch(GIST_API + id, { headers: { Accept: "application/vnd.github+json" }, credentials: "omit", referrerPolicy: "no-referrer" });
  if (!r.ok) throw new Error(`gist ${id}: HTTP ${r.status}`);
  const g = (await r.json()) as { files?: Record<string, GistFile> };
  const files = Object.values(g.files ?? {}).filter(
    (f): f is { filename: string; content: string } =>
      typeof f.filename === "string" && typeof f.content === "string" && f.truncated !== true && f.content.length <= GIST_MAX_FILE && !/[\\/]/.test(f.filename),
  );
  const deck = files.find((f) => NETLIST_EXT.test(f.filename)) ?? files[0];
  if (!deck) throw new Error(`gist ${id}: no readable file (files over 1 MiB are not loaded)`);
  for (const f of files) if (f !== deck) app.addFile(f.filename, new TextEncoder().encode(f.content));
  app.apply({ netlist: deck.content, deck: deck.filename });
  app.status(`Loaded gist ${id} (${files.length} file${files.length === 1 ? "" : "s"})`, "ok");
  return true;
}

/** Adds the Share button after `anchor` and loads a shared state from the URL, if any. */
export function attachShare(anchor: Element, app: ShareApp): ShareHandle {
  const btn = document.createElement("button");
  btn.type = "button";
  btn.textContent = "Share";
  btn.title = "Link to this netlist and view (nothing is uploaded)";
  btn.setAttribute("aria-haspopup", "dialog");
  btn.setAttribute("aria-expanded", "false");
  const wrap = document.createElement("span");
  wrap.className = "share-wrap";
  wrap.append(btn);
  anchor.after(wrap);
  buildPopover(btn, app);

  const params = parseLinkParams(location.hash, location.search);
  const loaded = (async () => {
    try {
      if (params.state) {
        const s = await decodeState(params.state);
        app.apply(s);
        if (s.files?.length) app.status(`Shared deck loaded; it needs these files: ${s.files.join(", ")} (Add files…)`, "err");
        return true;
      }
      if (params.gist) return await loadGist(params.gist, app);
    } catch (e) {
      app.status(e instanceof Error ? e.message : String(e), "err");
    }
    return false;
  })();
  return { params, loaded };
}
