// Embed mode (?embed or #embed=1): compact read-only view for an <iframe>: plot, probing and
// results; the editor only with editable=1. The deck runs as soon as the engine is ready.
import { type LinkParams, playgroundLink } from "../share/codec";
import "./embed.css";

export interface EmbedApp {
  /** Settles once a linked deck (if any) has been applied. */
  loaded: Promise<unknown>;
  run(): void;
  /** The hidden netlist textarea: edits in an embed are not saved to the playground's storage. */
  netlist: HTMLTextAreaElement;
}

export interface EmbedHandle {
  /** main.ts calls this when the engine has loaded. */
  engineReady(): void;
}

export function initEmbed(params: LinkParams, app: EmbedApp): EmbedHandle | null {
  if (!params.embed) return null;
  const root = document.documentElement;
  root.classList.add("embed");
  if (params.editable) root.classList.add("embed-editable");

  // Keep the visitor's own playground deck: block the textarea's "input" event (main.ts saves
  // the netlist to localStorage on it) before it reaches the textarea.
  window.addEventListener(
    "input",
    (e) => {
      if (e.target === app.netlist) e.stopPropagation();
    },
    true,
  );

  const bar = document.querySelector(".bar");
  if (bar) {
    const a = document.createElement("a");
    a.className = "embed-open";
    a.href = playgroundLink(location.href);
    a.target = "_blank";
    a.rel = "noopener";
    a.textContent = "Open in playground ↗";
    bar.querySelector("h1")?.after(a);
  }

  let engine = false;
  let deck = false;
  const maybeRun = () => {
    if (engine && deck) app.run();
  };
  void app.loaded.finally(() => {
    deck = true;
    maybeRun();
  });
  return {
    engineReady() {
      engine = true;
      maybeRun();
    },
  };
}
