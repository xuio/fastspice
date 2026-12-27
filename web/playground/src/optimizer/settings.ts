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
  vavg: "Output (V)",
  ripple: "Ripple (V)",
  h3: "H3 (%)",
  error: "Error (" + base.unit + ")",
};
function setSize(n: number) {
  const option = form.querySelector<HTMLInputElement>('input[name=size][value="' + n + '"]');
  if (!option) throw Error("Unknown workload");
  option.checked = true;
}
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
    el("limits").append(field("limit" + i, metricNames[key] + (op === "min" ? " ≥" : " ≤"), n, 0)),
  );
  el("custom").hidden = !custom;
  (el("ranges") as HTMLDetailsElement).open = custom || base.slug === "monte-carlo";
  if (custom) {
    input("template").value = base.template;
    input("measure").value = base.metric;
    input("trace").value = base.trace;
    input("goal").value = base.goal;
    input("bound").value = "1";
  }
  workers.value = String(Math.min(4, max));
  input("compare").checked = false;
  setSize(base.size ?? 1000);
}
export function size() {
  return Number(form.querySelector<HTMLInputElement>("[name=size]:checked")!.value);
}
export function update() {
  const n = size();
  el("shape").textContent = base.slug === "monte-carlo" ? "Seeded trials" : sizes.get(n)!.join(" × ");
  el("run").textContent = "▶  Run " + count(n) + " designs";
  input("compare").disabled = workers.value === "1";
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
    const lo = input(k + "min").valueAsNumber,
      hi = input(k + "max").valueAsNumber;
    if (!(hi > lo) || !Number.isFinite(hi - lo) || (!custom && lo <= 0))
      throw Error(
        "Check " +
          s[k][0] +
          " range. The maximum must exceed the minimum" +
          (custom ? "." : " and both must be positive."),
      );
    s[k][2] = lo;
    s[k][3] = hi;
  }
  if (s.slug === "monte-carlo") s.seed = input("seed").valueAsNumber;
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
      v[2] = input("limit" + i).valueAsNumber;
    });
  return s;
}

function controls() {
  return [...fields.querySelectorAll<HTMLInputElement>("input[id],select[id],textarea[id]")].filter(
    (c) => custom || !c.closest("#custom"),
  );
}
export async function setupURL() {
  const values = Object.fromEntries(controls().map((c) => [c.id, c.type === "checkbox" ? c.checked : c.value]));
  const payload = await encodeState({ netlist: JSON.stringify({ size: size(), values }) });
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
  if (!hash.has("setup")) return;
  const { size: n, values } = JSON.parse((await decodeState(hash.get("setup")!)).netlist);
  if (!sizes.has(n) || !values || typeof values !== "object") throw Error("Invalid settings");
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
  update();
  if (!fields.querySelector(":invalid")) specification();
  else throw Error("Invalid settings");
}
