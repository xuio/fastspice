/**
 * Colour theme: Auto (follows `prefers-color-scheme`), Light or Dark.
 *
 * The choice is stored in localStorage. The effective theme is written to
 * `<html data-theme="light|dark">`; style.css keys every colour off that
 * attribute. index.html sets the attribute before first paint with the same
 * rule (see the inline script there), so there is no light flash.
 */
import { storeGet, storeRemove, storeSet } from "./storage";

export type ThemeChoice = "auto" | "light" | "dark";

export const THEME_STORE = "fastspice-playground-theme";
const media = typeof matchMedia === "function" ? matchMedia("(prefers-color-scheme: dark)") : null;

export function themeChoice(): ThemeChoice {
  const v = storeGet(THEME_STORE);
  return v === "light" || v === "dark" ? v : "auto";
}

export function effectiveTheme(choice = themeChoice()): "light" | "dark" {
  if (choice !== "auto") return choice;
  return media?.matches ? "dark" : "light";
}

/**
 * Wire the theme select: apply the stored choice, follow the OS while on
 * Auto, and call `onChange` after every effective change (the plot redraws
 * because uPlot bakes colours into its options).
 */
export function installTheme(select: HTMLSelectElement, onChange: () => void): void {
  const apply = () => {
    const t = effectiveTheme();
    if (document.documentElement.dataset.theme === t) return;
    document.documentElement.dataset.theme = t;
    onChange();
  };
  select.value = themeChoice();
  document.documentElement.dataset.theme = effectiveTheme();
  select.addEventListener("change", () => {
    const v = select.value as ThemeChoice;
    if (v === "auto") storeRemove(THEME_STORE);
    else storeSet(THEME_STORE, v);
    apply();
  });
  media?.addEventListener("change", apply);
}
