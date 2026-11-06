// a toolbar menu (<details>): closes after a pick, on Escape and on a click outside.
export function closeMenuOnPick(d: HTMLDetailsElement): void {
  d.addEventListener("click", (e) => {
    if ((e.target as HTMLElement).closest(".tool-menu-list button")) d.open = false;
  });
  d.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && d.open) {
      d.open = false;
      d.querySelector("summary")?.focus();
      e.stopPropagation();
    }
  });
  document.addEventListener("pointerdown", (e) => {
    if (d.open && !d.contains(e.target as Node)) d.open = false;
  });
  // a menu near the window edge opens towards the inside instead of being cut off
  d.addEventListener("toggle", () => {
    const list = d.querySelector<HTMLElement>(".tool-menu-list");
    if (!list || !d.open) return;
    list.classList.remove("flip-left", "flip-right");
    const r = list.getBoundingClientRect();
    if (r.right > document.documentElement.clientWidth) list.classList.add("flip-left");
    else if (r.left < 0) list.classList.add("flip-right");
  });
}
