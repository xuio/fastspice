import { circuitGrid, circuitModel, refreshCircuit, resetCircuit } from "./circuit";
import { decodeState, encodeState, MAX_URL_LENGTH } from "../share/codec";
import { sizes, studies, type Spec, type Goal } from "./studies";
import { el } from "./plots";

export const form = el("settings") as HTMLFormElement;
export const fields = form.querySelector("fieldset")!;
export const input = (key: string) => el(key) as HTMLInputElement;
export const base = studies.find((s) => s.slug === document.body.dataset.study)!;
export const custom = base.slug === "custom";
export const root = new URL(location.pathname.includes("/optimize/") ? "../../" : "./", location.href);
export const count = (n: number) => n.toLocaleString("en-US");
const max = Math.min(8, Math.max(1, (navigator.hardwareConcurrency || 2) - 1));
const workers = el("workers") as HTMLSelectElement;
for (let i = 1; i <= max; i++) workers.add(new Option(String(i), String(i)));
export const field = (id: string, label: string, v: number, min?: number) => {
  const l = document.createElement("label"),
    i = document.createElement("input");
  l.textContent = label;
  i.type = "number";
  i.id = id;
  i.step = "any";
  i.value = String(v);
  i.required = true;
  if (min !== undefined) i.min = String(min);
  l.append(i);
  return l;
};
const metricNames: Record<string, string> = {
  passband: "1 kHz gain",
  peak: "Peak gain",
  stopband: "10 kHz gain",
  vavg: "Average (V)",
  ripple: "Ripple (mV p-p)",
  h3: "H3 (%)",
  error: "Error (" + base.unit + ")",
};
function setSize(n: number) {
  const option = form.querySelector<HTMLInputElement>('input[name=size][value="' + n + '"]');
  if (!option || (n === 100000 && base.slug !== "rc-timing")) throw Error("Unknown workload");
  option.checked = true;
}
// Keep min/max as the source of truth for shared setups, including old links.
function syncNominals() {
  if (base.slug !== "monte-carlo") return;
  for (const key of ["x", "y"]) {
    const lo = input(key + "min").valueAsNumber,
      hi = input(key + "max").valueAsNumber;
    input(key + "nom").value = String(+((lo + hi) / 2).toPrecision(12));
    input(key + "pct").value = String(+((100 * (hi - lo)) / (hi + lo)).toPrecision(12));
  }
}
el("bounds").addEventListener("input", syncNominals);
el("nominals").addEventListener("input", () => {
  for (const key of ["x", "y"]) {
    const n = input(key + "nom").valueAsNumber,
      pct = input(key + "pct").valueAsNumber / 100;
    input(key + "min").value = String(+(n * (1 - pct)).toPrecision(12));
    input(key + "max").value = String(+(n * (1 + pct)).toPrecision(12));
  }
});
export function defaults() {
  el("bounds").replaceChildren();
  el("limits").replaceChildren();
  for (const key of ["x", "y"] as const) {
    const [label, unit, low, high] = base[key];
    for (const [suffix, v] of [
      ["min", low],
      ["max", high],
    ] as const)
      el("bounds").append(
        field(key + suffix, label + " " + suffix + (unit ? " (" + unit + ")" : ""), v, custom ? undefined : 0),
      );
  }
  if (base.slug === "monte-carlo") {
    const parts = el("nominals");
    parts.hidden = false;
    parts.replaceChildren();
    for (const key of ["x", "y"] as const) {
      const [name, unit] = base[key];
      const p = field(key + "pct", "Tolerance (±%)", 0, 0);
      p.querySelector("input")!.max = "100";
      parts.append(field(key + "nom", name + " (" + unit + ")", 0, 0), p);
    }
    syncNominals();
    const seed = field("seed", "Seed", 42, 0);
    seed.querySelector("input")!.step = "1";
    seed.querySelector("input")!.max = "4294967295";
    el("bounds").append(seed);
  }
  if (base.goal === "target") {
    el("limits").append(
      field("target", custom ? "Target" : "Target (V)", base.target, custom ? undefined : 0),
      field(
        "tolerance",
        custom ? "Tolerance ±" : "Tolerance (±mV)",
        custom ? base.tolerance : base.tolerance * 1000,
        0,
      ),
    );
    if (!custom) input("target").max = "1";
  }
  base.limits.forEach(([key, op, n], i) =>
    el("limits").append(
      field("limit" + i, metricNames[key] + (op === "min" ? " ≥" : " ≤"), key === "ripple" ? n * 1000 : n, 0),
    ),
  );
  el("custom").hidden = !custom;
  (el("ranges") as HTMLDetailsElement).open = custom;
  if (custom) {
    input("template").value = base.template;
    input("measure").value = base.metric;
    input("trace").value = base.trace;
    input("goal").value = base.goal;
    input("bound").value = "1";
  }
  workers.value = String(Math.min(4, max));
  el("buck-controls").hidden = base.slug !== "buck-converter";
  input("winding").value = "scaled";
  if (base.slug === "buck-converter") resetCircuit();
  input("compare").checked = false;
  input("pairs").checked = false;
  el("compare-parts").hidden = base.slug !== "monte-carlo";
  const rc = base.slug === "rc-timing";
  el("engine-mode").hidden = el("challenge").hidden = !rc;
  input("mode").value = rc ? "step" : "parallel";
  setSize(base.size ?? 1000);
}
function requestedSize() {
  return Number(form.querySelector<HTMLInputElement>("[name=size]:checked")!.value);
}
export function gridShape() {
  return (base.slug === "buck-converter" && circuitGrid()) || sizes.get(requestedSize())!;
}
export function size() {
  const [cols, rows] = gridShape();
  return cols * rows;
}
export function update() {
  if (base.slug === "buck-converter") refreshCircuit();
  const n = size();
  el("challenge-note").hidden = n !== 100000;
  el("shape").textContent = base.slug === "monte-carlo" ? "Seeded trials" : gridShape().join(" × ");
  el("run").textContent = "▶  Run " + count(n) + " designs";
  const rc = base.slug === "rc-timing";
  if (!input("mode").value || !rc) input("mode").value = "parallel";
  workers.disabled = rc && input("mode").value === "serial" && !input("compare").checked;
  el("compare-label").textContent = rc ? "Compare all three modes" : "Compare with one worker";
  input("compare").disabled = !rc && workers.value === "1";
  if (input("compare").disabled) input("compare").checked = false;
  if (custom) {
    const target = input("goal").value === "target";
    el("limits").hidden = !target;
    el("bound-label").hidden = target;
    input("bound").disabled = target;
    input("bound").required = !target;
    el("bound-name").textContent = input("goal").value === "min" ? "Maximum allowed" : "Minimum required";
    for (const k of ["target", "tolerance"]) input(k).disabled = !target;
  }
}
export function specification(): Spec {
  const s: Spec = { ...structuredClone(base), size: size(), seed: 42 };
  for (const k of ["x", "y"] as const) {
    if (s.slug === "buck-converter" && k === "y" && circuitGrid()) continue;
    const lo = input(k + "min").valueAsNumber,
      hi = input(k + "max").valueAsNumber;
    if (s.slug === "monte-carlo" && (!(lo > 0) || !(hi >= lo)))
      throw Error("Set a positive nominal value and a tolerance from 0% up to, but below, 100%.");
    if (s.slug !== "monte-carlo" && (!(hi > lo) || !Number.isFinite(hi - lo) || (!custom && lo <= 0)))
      throw Error(
        "Check " +
          s[k][0] +
          " range. The maximum must exceed the minimum" +
          (custom ? "." : " and both must be positive."),
      );
    s[k][2] = lo;
    s[k][3] = hi;
  }
  if (s.slug === "monte-carlo") {
    if (s.x[2] === s.x[3] && s.y[2] === s.y[3]) throw Error("Give at least one component a nonzero tolerance.");
    s.seed = input("seed").valueAsNumber;
  }
  if (s.slug === "buck-converter" && s.x[3] >= 4996)
    throw Error("Pulse width and both 2 ns edges must fit inside the 5 µs period.");
  if (custom) {
    s.template = input("template").value;
    s.metric = input("measure").value.toLowerCase().trim();
    s.trace = input("trace").value.trim();
    s.goal = input("goal").value as Goal;
    s.unit = "";
    if (s.goal !== "target")
      s.limits = [[s.metric, s.goal === "min" ? "max" : "min", input("bound").valueAsNumber]];
    if (!s.template.includes("{{x}}") || !s.template.includes("{{y}}"))
      throw Error("Insert both {{x}} and {{y}} into the netlist first.");
    if (s.template.length > 65536 || /^\s*\.(step|inc|include|lib|loadbias|savebias)\b/im.test(s.template))
      throw Error("Use one standalone deck under 64 KiB without includes, bias files or .step.");
    if (!/^[a-z_][\w.$]*$/.test(s.metric) || !s.trace || !s.goal)
      throw Error("Enter a .meas name, a trace and a goal.");
  }
  if (s.goal === "target") {
    s.target = input("target").valueAsNumber;
    s.tolerance = input("tolerance").valueAsNumber / (custom ? 1 : 1000);
    if (!Number.isFinite(s.target) || !(s.tolerance >= 0)) throw Error("Check the target and tolerance.");
  }
  if (!custom)
    s.limits.forEach((v, i) => {
      v[2] = input("limit" + i).valueAsNumber / (v[0] === "ripple" ? 1000 : 1);
    });
  if (s.slug === "buck-converter") {
    if (s.limits[0][2] > s.limits[1][2]) throw Error("Minimum output exceeds maximum output.");
    if (!input("catalog").value || !input("winding").value) throw Error("Invalid converter setup.");
    Object.assign(s, circuitModel());
  }
  return s;
}

function controls() {
  return [...fields.querySelectorAll<HTMLInputElement>("input[id],select[id],textarea[id]")].filter(
    (c) =>
      !c.closest("#nominals") &&
      (base.slug === "buck-converter" || !c.closest("#buck-controls")) &&
      (custom || !c.closest("#custom")),
  );
}
export function captureSetup() {
  const values = Object.fromEntries(controls().map((c) => [c.id, c.type === "checkbox" ? c.checked : c.value]));
  return { size: requestedSize(), values };
}
export async function setupURL() {
  const payload = await encodeState({ netlist: JSON.stringify(captureSetup()) });
  const url = new URL("optimize/" + base.slug + "/", root);
  url.hash = "setup=" + payload;
  if (url.href.length > MAX_URL_LENGTH) throw Error("Setup is too long to share. Download Python instead.");
  return url.href;
}
export async function restore() {
  const hash = new URLSearchParams(location.hash.slice(1));
  if (custom && hash.has("deck")) {
    input("template").value = (await decodeState(hash.get("deck")!)).netlist;
    return;
  }
  if (!hash.has("setup")) {
    if (base.slug === "buck-converter" && new URLSearchParams(location.search).get("catalog") === "1")
      input("catalog").value = "parts";
    return;
  }
  applySetup(JSON.parse((await decodeState(hash.get("setup")!)).netlist));
}
export function applySetup({ size: n, values }: ReturnType<typeof captureSetup>) {
  if (!sizes.has(n) || !values || typeof values !== "object") throw Error("Invalid settings");
  // Older shared buck setups used volts and a constant 40 mΩ winding.
  if (base.slug === "buck-converter" && !Object.hasOwn(values, "winding")) {
    values.winding = "fixed";
    values.limit2 = String(Number(values.limit2) * 1000);
  }
  setSize(n);
  for (const c of controls()) {
    const v = values[c.id];
    if (c.type === "checkbox") c.checked = v === true;
    else if (typeof v === "string") {
      c.value = v;
      if (c === document.getElementById("workers") && !c.value) c.value = String(max);
    }
  }
  if (!workers.value) workers.value = "1";
  syncNominals();
  update();
  if (!fields.querySelector(":invalid")) specification();
  else throw Error("Invalid settings");
}
