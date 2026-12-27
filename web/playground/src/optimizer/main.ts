import { createFastspice, type Fastspice, type RawPlot } from "fastspice";
import { better, columns, deck, grid, rows, score, sweep, type Point } from "./grid";

const el = (id: string) => document.getElementById(id)!;
const input = (id: string) => el(id) as HTMLInputElement;
const fmt = (n: number) => n.toLocaleString("en-US");
const workers = el("workers") as HTMLSelectElement;
const max = Math.min(8, Math.max(1, (navigator.hardwareConcurrency || 2) - 1));
for (let i = 1; i <= max; i++) workers.add(new Option(String(i), String(i)));
workers.value = String(Math.min(4, max));
const canvas = el("grid") as HTMLCanvasElement;
const ctx = canvas.getContext("2d")!;
const all = grid();
const results = new Map<number, Point>();
let best: Point | undefined;
let controller: AbortController | undefined;
let engine: Fastspice | undefined;
const cells = (i: number) => [i % columns * 20, (rows - 1 - Math.floor(i / columns)) * 20];
const label = (p: Point) => `${fmt(p.ohms)} Ω · ${p.nf} nF`;
function paint() {
  for (const d of all) {
    const [x, y] = cells(d.index);
    const p = results.get(d.index);
    ctx.fillStyle = !p ? "#203958" : p === best ? "#ffda76" : p.pass ? "#30e4bc" :
      p.volts < input("target").valueAsNumber ? "#539bf5" : "#b196f8";
    ctx.fillRect(x+1,y+1,17,17);
  }
  if (best) {
    const [x,y] = cells(best.index);
    ctx.lineWidth = 3;
    ctx.strokeStyle = "#fff";
    ctx.strokeRect(x+1.5,y+1.5,16,16);
  }
}
function reset() {
  results.clear();
  best = undefined;
  paint();
  el("wave").removeAttribute("d");
  el("sample").setAttribute("visibility", "hidden");
  const y = 212 - 200 * input("target").valueAsNumber;
  const half = input("tolerance").valueAsNumber / 5;
  el("goal").setAttribute("d", Number.isFinite(y) ? `M42 ${y}H402M162 12V212` : "");
  el("band").setAttribute("y", String(Math.max(12,y-half) || 12));
  el("band").setAttribute("height", String(Math.max(0,Math.min(212,y+half)-Math.max(12,y-half)) || 0));
  el("pair").textContent = "The best pair will appear here.";
  el("volts").textContent = "V(out) at 100 µs";
  el("count").textContent = "0 / 1,000";
  el("hover").textContent = "C increases from 20 to 260 nF ↑";
  for (const name of ["error", "pass", "reject", "time", "speed"]) el(name).textContent = "—";
  (el("progress") as HTMLProgressElement).value = 0;
  input("save").disabled = input("csv").disabled = true;
  el("status").textContent = "Ready · Local WebAssembly";
}
function plot(p: Point, w: RawPlot) {
  const values = w.columns[w.variables.findIndex(v => v.name.toLowerCase() === "v(out)")];
  if (!values) throw new Error("Missing V(out) trace");
  const path = Array.from(w.x, (t,i) => [t*1e6-1, values[i]])
    .filter(([t]) => t >= 0)
    .map(([t,v]) => (42+1.2*t).toFixed(2) + "," + (212-200*v).toFixed(2));
  el("wave").setAttribute("d", "M" + path.join(" L"));
  el("sample").setAttribute("cy", String(212-200*p.volts));
  el("sample").setAttribute("visibility", "visible");
  el("pair").textContent = label(p) + (p.pass ? " · In range" : " · Outside tolerance");
  el("volts").textContent = p.volts.toFixed(5) + " V";
  el("error").textContent = (p.error*1000).toFixed(3) + " mV error";
}
canvas.onpointermove = event => {
  const x = Math.floor(columns*event.offsetX/canvas.clientWidth);
  const y = rows - 1 - Math.floor(rows*event.offsetY/canvas.clientHeight);
  const p = results.get(y*columns + x);
  if (p) el("hover").textContent = label(p) + " · " + p.volts.toFixed(5) + " V";
};
canvas.onpointerleave = () => { el("hover").textContent = "C increases from 20 to 260 nF ↑"; };
function download(name: string, text: string) {
  const link = document.createElement("a");
  link.download = name;
  link.href = URL.createObjectURL(new Blob([text], { type: "text/plain;charset=utf-8" }));
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 5000);
}
el("save").onclick = () => { if (best) download("best.net", deck(best)); };
el("csv").onclick = () => download("designs.csv", ["R_ohm,C_nF,V_out_V,error_V,in_range",
  ...Array.from(results.values()).sort((a,b) => a.index-b.index)
    .map(p => [p.ohms,p.nf,p.volts,p.error,p.pass].join(","))].join("\n")+"\n");

const form = el("settings") as HTMLFormElement;
form.oninput = reset;
form.onsubmit = async event => {
  event.preventDefault();
  if (controller) {
    controller.abort();
    return;
  }
  reset();
  const target = input("target").valueAsNumber;
  const tolerance = input("tolerance").valueAsNumber / 1000;
  const lanes = Number(workers.value);
  const fields = form.querySelector("fieldset")!;
  const ac = controller = new AbortController();
  fields.disabled = true;
  el("run").textContent = "Stop";
  el("status").textContent = "Loading simulation engine…";
  let start = 0, last = 0, passed = 0;
  function refresh() {
    const n = results.size;
    last = performance.now();
    const seconds = (last-start)/1000;
    el("count").textContent = fmt(n) + " / 1,000";
    el("speed").textContent = seconds > 0 ? fmt(Math.round(n/seconds)) : "—";
    el("time").textContent = seconds.toFixed(2) + " s";
    el("pass").textContent = fmt(passed);
    el("reject").textContent = fmt(n-passed);
    (el("progress") as HTMLProgressElement).value = n;
    paint();
  }
  try {
    engine ??= await createFastspice({ threads: 1 });
    const instance = engine;
    start = performance.now();
    el("status").textContent = "Simulating on " + lanes + (lanes === 1 ? " worker…" : " workers…");
    await sweep(all, lanes, ac.signal, async d => {
      const result = await instance.run(deck(d), { signal: ac.signal });
      if (ac.signal.aborted) return;
      if (result.exitCode || !result.waveform) throw new Error("Simulation failed at " + d.ohms + " Ω");
      const p = score(d, result.meas.vout, target, tolerance);
      if (better(p,best)) {
        plot(p, result.waveform);
        best = p;
      }
      results.set(d.index,p);
      if (p.pass) passed++;
      if (performance.now()-last > 70) refresh();
    });
    el("status").textContent = ac.signal.aborted ? "Stopped · Partial results" :
      (passed ? "Complete · Best pair highlighted" : "Complete · No pair met both constraints");
  } catch (e) {
    el("status").textContent = ac.signal.aborted ? "Stopped · Partial results" :
      "Incomplete · " + (e instanceof Error ? e.message : "Engine unavailable");
    ac.abort();
    engine?.dispose();
    engine = undefined;
  } finally {
    if (start) refresh();
    input("save").disabled = input("csv").disabled = !results.size;
    fields.disabled = false;
    controller = undefined;
    el("run").textContent = "▶  Run 1,000 designs";
  }
};
reset();
