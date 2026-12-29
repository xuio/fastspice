import { buckModel, capacitors, combinations, inductors, pulseCount } from "./parts.ts";
import { el } from "./plots.ts";
const field = (key: string) => el(key) as HTMLInputElement;
const value = (key: string) => field(key).valueAsNumber;
const partsMode = () => field("catalog").value === "parts";
const labels = (key: string, unit: string) => {
  const p = [...inductors, ...capacitors].find((p) => p.mpn === field(key).value);
  return p ? p.value + unit : "3 parts";
};
export function resetCircuit() {
  for (const i of el("circuit").querySelectorAll("input")) i.value = i.defaultValue;
  for (const i of el("circuit").querySelectorAll("select")) i.selectedIndex = 0;
  for (const i of el("circuit").querySelectorAll("details")) i.open = false;
}
export function circuitModel() {
  const prices = Object.fromEntries(
    [...inductors, ...capacitors].map((p) => [p.mpn, Math.round(value("price-" + p.mpn) * 100)]),
  );
  const parts = partsMode() ? combinations(field("inductor").value, field("capacitor").value, prices) : undefined;
  return buckModel({
    parts,
    switchResistance: value("switch-r"),
    load: value("load-r"),
    capacitance: value("cap-u"),
    esr: value("cap-esr"),
    fixed: field("winding").value === "fixed",
  });
}
export function circuitGrid() {
  if (!partsMode()) return;
  return [pulseCount, combinations(field("inductor").value, field("capacitor").value).length];
}
export function refreshCircuit() {
  const parts = partsMode();
  el("catalog-parts").hidden = !parts;
  for (const i of el("catalog-parts").querySelectorAll("input,select")) (i as HTMLInputElement).disabled = !parts;
  for (const id of ["cap-u", "cap-esr", "ymin", "ymax", "winding"]) {
    const i = field(id);
    i.disabled = parts;
    i.closest("label")!.hidden = parts;
  }
  el("sizes").hidden = parts;
  el("symbol-sw").textContent = field("switch-r").value + " mΩ";
  el("symbol-rl").textContent = field("load-r").value + " Ω";
  el("symbol-l").textContent = parts
    ? labels("inductor", " µH")
    : field("ymin").value + "–" + field("ymax").value + " µH";
  el("symbol-c").textContent = parts ? labels("capacitor", " µF") : field("cap-u").value + " µF";
  el("symbol-pwm").textContent = "12 V";
  el("electrical").querySelector("summary")!.textContent = parts ? "Switch & load" : "Switch, load & capacitor";
}
export function wireCircuit() {
  for (const b of el("circuit").querySelectorAll<HTMLButtonElement>("[data-focus]")) {
    b.onclick = () => {
      let id = b.dataset.focus!;
      if (!partsMode() && id === "inductor") id = "ymin";
      if (!partsMode() && id === "capacitor") id = "cap-u";
      const target = el(id);
      const detail = target.closest("details");
      if (detail) detail.open = true;
      target.focus({ preventScroll: true });
      target.scrollIntoView({ block: "nearest" });
      if (target instanceof HTMLInputElement) target.select();
    };
  }
}
