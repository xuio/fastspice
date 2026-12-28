import { eng } from "../plot";
import { analyzeArgs, createFastspice, touchstoneFiles } from "fastspice";
import type { Experiment } from "./catalog";
import { eyeDeck, eyeOptions, loopDeck, matchingDeck, type Controls } from "./decks";
import { fixed, metrics, rfChart, loopChart } from "./charts";
import { eyeFigures } from "../viewer/eyeview";
import "../viewer/viewer.css";
import mask from "../../../../docs/examples/flows/rx.mask?raw";
import bits from "../../../../docs/examples/flows/bits.inc?raw";
import ibis from "../../../../tests/decks/ibis/link.ibs?raw";

const el = (id: string) => document.getElementById(id)!;
const form = el("controls") as HTMLFormElement;
const run = el("run") as HTMLButtonElement;
const visual = el("visual");
const status = (s: string) => {
  el("status").textContent = s;
};
function download(name: string, contents: string | File) {
  const button = document.createElement("button");
  button.textContent = "↓ " + name;
  button.onclick = () => {
    const link = document.createElement("a");
    link.href = URL.createObjectURL(new Blob([contents], { type: "application/octet-stream" }));
    link.download = name;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 30000);
  };
  el("downloads").append(button);
}
function clear() {
  visual.replaceChildren();
  metrics();
  el("message").textContent = "";
  el("source").hidden = true;
  el("sim-log").hidden = true;
  el("downloads").replaceChildren();
}

export async function start(lab: Experiment) {
  const engine = await createFastspice({ threads: 1 });
  let pending: AbortController | undefined;
  let timer: number | undefined;
  async function simulate() {
    window.clearTimeout(timer);
    clear();
    if (!form.checkValidity()) {
      status("Check the highlighted settings");
      return;
    }
    const ac = (pending = new AbortController());
    const signal = ac.signal;
    run.textContent = "Stop simulation";
    run.classList.add("running");
    status("Running simulation…");
    const start = performance.now();
    try {
      const data = new FormData(form);
      const inputs: Controls = Object.fromEntries(lab.fields.map(([id]) => [id, Number(data.get(id))]));
      const files: Record<string, string | Uint8Array> = {};
      let deck: string;
      if (lab.path === "eye-diagram") {
        deck = eyeDeck(inputs, bits);
        files["link.ibs"] = ibis;
        download("link.ibs", ibis);
        download("rx.mask", mask);
      } else if (lab.path === "s-parameters") {
        const file = (el("network") as HTMLInputElement).files?.[0];
        deck = matchingDeck(inputs, !!file);
        if (file) {
          if (!/\.s2p$/i.test(file.name) || !file.size || file.size > 2_000_000)
            throw Error("Choose a nonempty .s2p file up to 2 MB.");
          files["network.s2p"] = new Uint8Array(await file.arrayBuffer());
          signal.throwIfAborted();
          download("network.s2p", file);
        }
      } else {
        deck = loopDeck(inputs);
      }
      el("source").hidden = false;
      el("source").querySelector("pre")!.textContent = deck;
      download(lab.path + ".cir", deck);
      let replay = "fastspice -b " + lab.path + ".cir";
      if (lab.path === "s-parameters") replay += " --snp";
      else {
        const args =
          lab.path === "eye-diagram"
            ? analyzeArgs("eye", lab.path + ".raw", eyeOptions(inputs, mask))
            : analyzeArgs("stability", lab.path + ".raw", { signals: [], minPm: inputs.minimum });
        // analyzeArgs names a WASI path for the mask. The downloaded copy lives next to the deck.
        const index = args.indexOf("--mask");
        if (index !== -1) args[index + 1] = "rx.mask";
        replay += "\nfastspice " + args.map((arg) => (arg.includes("(") ? '"' + arg + '"' : arg)).join(" ");
      }
      el("replay").textContent = replay;
      const result = await engine.run(deck, { files, signal });
      signal.throwIfAborted();
      const log = [result.log, result.stderr, result.trap].filter(Boolean).join("\n");
      el("sim-log").hidden = !log;
      el("sim-log").querySelector("pre")!.textContent = log;
      if (result.exitCode || !result.waveform || !result.raw)
        throw Error(result.stderr.slice(-260) || "Simulation failed. Check the simulator log.");
      let outcome = "Complete";
      if (lab.path === "eye-diagram") {
        status("Measuring receiver eye…");
        const report = await engine.analyze(result.raw, "eye", eyeOptions(inputs, mask), signal);
        signal.throwIfAborted();
        const s = report.runs[0]?.signals[0];
        if (s?.status !== "ok" || !s.mask) throw Error(s?.error || "No receiver eye found.");
        const ps = (n: number | null) => fixed(n == null ? null : n * 1e12, " ps");
        metrics(
          ["Opening height", fixed(s.opening.height == null ? null : s.opening.height * 1e3, " mV")],
          ["Opening width", ps(s.opening.width)],
          ["Jitter p-p", ps(s.jitter_pkpk)],
          ["Mask", s.mask.pass ? "Pass" : "Fail", s.mask.pass],
        );
        visual.append(...eyeFigures(report, eng));
        outcome = s.mask.bits + " bits tested · " + s.mask.hits + " mask hits";
      } else if (lab.path === "s-parameters") {
        const snp = touchstoneFiles(result.waveform, result.log, "matched")[0];
        if (!snp) throw Error("No complete two-port response. Check the simulator log.");
        download(snp.name, snp.text());
        rfChart(visual, result.waveform);
        outcome = result.waveform.x.length + " frequency points";
      } else {
        const report = await engine.analyze(
          result.raw,
          "stability",
          { signals: [], minPm: inputs.minimum },
          signal,
        );
        signal.throwIfAborted();
        const r = report.runs[0];
        if (r?.status !== "ok" || !r.loop) throw Error(r?.error || "No loop response found.");
        loopChart(visual, result.waveform, r);
        outcome = (r.pass ? "Pass" : "Fail") + " · " + inputs.minimum + "° minimum";
        if (r.notices.length) {
          const note = document.createElement("p");
          note.textContent = r.notices.join(" ");
          visual.append(note);
        }
      }
      status(outcome + " · " + Math.round(performance.now() - start) + " ms");
    } catch (error) {
      if (signal.aborted) return;
      status("Unable to complete simulation");
      el("message").textContent = error instanceof Error ? error.message : String(error);
    } finally {
      if (pending === ac) {
        pending = undefined;
        run.textContent = "Run simulation";
        run.classList.remove("running");
      }
    }
  }
  function stop() {
    pending?.abort();
    pending = undefined;
    run.textContent = "Run simulation";
    run.classList.remove("running");
    window.clearTimeout(timer);
  }
  form.onsubmit = (event) => {
    event.preventDefault();
    if (pending) {
      stop();
      status("Stopped");
    } else void simulate();
  };
  function edit() {
    stop();
    clear();
    status("Updating…");
    timer = window.setTimeout(simulate, 400);
  }
  form.oninput = edit;
  form.onreset = edit;
  form.querySelector("fieldset")!.disabled = false;
  run.disabled = false;
  await simulate();
}
