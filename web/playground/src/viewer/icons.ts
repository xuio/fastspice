// small inline SVG icons for the pane headers (no dependency; style.css .ico).
const NS = "http://www.w3.org/2000/svg";

/** 16x16 stroke icons (path data). */
const PATHS = {
  chevron: "M4 6l4 4 4-4",
  gear: "M8 5.6a2.4 2.4 0 1 0 0 4.8 2.4 2.4 0 0 0 0-4.8zM8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M3.4 12.6l1.4-1.4M11.2 4.8l1.4-1.4",
  max: "M2.5 6V2.5H6M10 2.5h3.5V6M13.5 10v3.5H10M6 13.5H2.5V10",
  restore: "M6 2.5V6H2.5M10 2.5V6h3.5M13.5 10H10v3.5M2.5 10H6v3.5",
  close: "M4 4l8 8M12 4l-8 8",
  fity: "M8 1.5v13M5 4l3-2.5L11 4M5 12l3 2.5 3-2.5M2 8h3M11 8h3",
  plus: "M8 3v10M3 8h10",
} as const;

export type IconName = keyof typeof PATHS;

export function icon(name: IconName): SVGSVGElement {
  const s = document.createElementNS(NS, "svg");
  s.setAttribute("class", "ico");
  s.setAttribute("viewBox", "0 0 16 16");
  s.setAttribute("aria-hidden", "true");
  s.setAttribute("focusable", "false");
  const p = document.createElementNS(NS, "path");
  p.setAttribute("d", PATHS[name]);
  s.append(p);
  return s;
}

/** An icon-only button: the label is its tooltip and accessible name. */
export function iconButton(name: IconName, label: string, run: () => void): HTMLButtonElement {
  const b = document.createElement("button");
  b.type = "button";
  b.className = "icon-btn fsv-ibtn";
  b.title = label;
  b.setAttribute("aria-label", label);
  b.append(icon(name));
  b.addEventListener("click", run);
  return b;
}

/** Swap a button's icon (maximize / restore). */
export function setIcon(b: HTMLButtonElement, name: IconName): void {
  b.querySelector("svg")?.replaceWith(icon(name));
}
