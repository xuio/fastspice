import { ParallelFallback, type ParallelInfo, runParallel } from "./steppar";
import { isRawName, rawResult } from "./openraw";
import { closeMenuOnPick } from "./toolmenu";
import { warmUp } from "./warmup";
import { startupAction } from "./autorun";
import { CancelledError, createFastspice, decodeText, type Fastspice, measDetails, type RawPlot, type RunResult, touchstoneFiles } from "fastspice";
import "uplot/dist/uPlot.min.css";
import "./style.css";
import "./workspace.css";
import { EXAMPLES, type Example } from "./examples";
import { lineNames, parseHbLines, withWaveforms } from "./hb";
import { type ComplexMode, Scope } from "./plot";
import { register, type Shortcut, SHORTCUTS } from "./shortcuts";
import { RunGate } from "./rungate";
import { lazyEditor } from "./editor/lazy"; // Editor (CodeMirror loads as its own chunk)
import { problemsPanel } from "./editor/problems"; // Problems panel
import { parseProblems } from "./editor/spice-syntax";
import { parseLinkParams } from "./share/codec";
import { attachShare } from "./share/share"; // Share
import { initEmbed } from "./embed/embed"; // Embed
import { registerServiceWorker } from "./pwa/register"; // PWA
import { attachModelLibrary } from "./models/browser"; // Model library
import { createViewer } from "./viewer"; // Waveform viewer features
import { clearViewZooms, resetViewZoom, undoViewZoom } from "./viewer/areazoom";
import { measColumns } from "./viewer/runstate";
import { installTheme } from "./theme";
import { LiveRun } from "./live";
import { RunStrip } from "./runstrip";
import { OverviewStrip } from "./overstrip";
import { sizeSplitter } from "./splitters";
import { cursors } from "./cursorbox";
import { storeGet, storeRemove, storeSet } from "./storage";
import { parseUiState, serializeUiState, UI_STATE_KEY, type UiState } from "./uistate";
import { idbBackend, ProjectStore } from "./persist";
import { fmtMeas, measUnits } from "./measunits";
import { parseFour } from "./measx";
import { fourTables, measTools } from "./measxview";
import { OutputBuffer } from "./outbuf";

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const ui = {
  example: $<HTMLSelectElement>("example"),
  open: $<HTMLButtonElement>("open"),
  openInput: $<HTMLInputElement>("open-input"),
  addFiles: $<HTMLButtonElement>("add-files"),
  filesInput: $<HTMLInputElement>("files-input"),
  files: $<HTMLDivElement>("files"),
  status: $<HTMLSpanElement>("status"),
  run: $<HTMLButtonElement>("run"),
  netlist: $<HTMLTextAreaElement>("netlist"),
  plotTitle: $<HTMLSpanElement>("plot-title"),
  complexWrap: $<HTMLLabelElement>("complex-wrap"),
  complexMode: $<HTMLSelectElement>("complex-mode"),
  plotSelectWrap: $<HTMLLabelElement>("plot-select-wrap"),
  plotSelect: $<HTMLSelectElement>("plot-select"),
  traces: $<HTMLDivElement>("traces"),
  traceFilter: $<HTMLInputElement>("trace-filter"),
  exprForm: $<HTMLFormElement>("expr-form"),
  exprInput: $<HTMLInputElement>("expr-input"),
  exprError: $<HTMLDivElement>("expr-error"),
  readout: $<HTMLDivElement>("readout"),
  help: $<HTMLDivElement>("help"),
  helpBody: $<HTMLDivElement>("help-body"),
  toolReset: $<HTMLButtonElement>("tool-reset"),
  toolUndo: $<HTMLButtonElement>("tool-undo"),
  toolFollow: $<HTMLButtonElement>("tool-follow"),
  toolIn: $<HTMLButtonElement>("tool-in"),
  toolOut: $<HTMLButtonElement>("tool-out"),
  toolY: $<HTMLButtonElement>("tool-y"),
  toolGrid: $<HTMLButtonElement>("tool-grid"),
  toolCursors: $<HTMLButtonElement>("tool-cursors"),
  toolOverview: $<HTMLButtonElement>("tool-overview"),
  toolLog: $<HTMLButtonElement>("tool-log"),
  toolHide: $<HTMLButtonElement>("tool-hide"),
  toolPin: $<HTMLButtonElement>("tool-pin"),
  toolPng: $<HTMLButtonElement>("tool-png"),
  toolCsv: $<HTMLButtonElement>("tool-csv"),
  toolSvg: $<HTMLButtonElement>("tool-svg"),
  toolHelp: $<HTMLButtonElement>("tool-help"),
  plot: $<HTMLDivElement>("plot"),
  downloads: $<HTMLSpanElement>("downloads"),
  meas: $<HTMLDivElement>("panel-meas"),
  log: $<HTMLPreElement>("panel-log"),
  output: $<HTMLPreElement>("panel-output"),
  emc: $<HTMLDivElement>("panel-emc"),
  emcTab: document.querySelector<HTMLButtonElement>('.tabs [data-tab="emc"]')!,
};

const STORE = "fastspice-playground-netlist";
/** The deck's file name (an opened file's name, else deck.net), next to STORE. */
const DECK_STORE = "fastspice-playground-deckname";
let engine: Fastspice | null = null;
let running: AbortController | null = null;
/** A run was started this session (the start-up auto-run is skipped then). */
let ranOnce = false;
const runStrip = new RunStrip($<HTMLSpanElement>("runstats"));
let deckName = "deck.net";
function nameDeck(name: string) {
  deckName = name;
  $("deck-title").textContent = name;
  $("deck-title").title = name;
}
/** deckName is an example's file name: the first edit makes it the user's deck.net (A4). */
let deckFromExample = false;
const extraFiles = new Map<string, Uint8Array>();
// Problems panel under the editor (jump to line, Add files for a missing include)
const problems = problemsPanel(document.getElementById("problems")!, {
  reveal: (i, line) => editor.reveal(i, line),
  addFiles: () => ui.filesInput.click(),
  hasFile: (name) => [...extraFiles.keys()].some((k) => k.toLowerCase() === name.toLowerCase()),
  fileLine: (name, line) => {
    const k = [...extraFiles.keys()].find((f) => (f.split("/").pop() ?? f).toLowerCase() === name.toLowerCase());
    const data = k === undefined ? undefined : extraFiles.get(k);
    return data && data.length <= 4 << 20 ? new TextDecoder().decode(data).split(/\r?\n/)[line - 1] : undefined;
  },
});
let result: RunResult | null = null;
/** While showResult runs: the live plot already shows this run's rows. */
let liveShown = false;
/** The run streaming into the plot (null: none, or it has not drawn a row yet). */
let activeLive: LiveRun | null = null;
/** Deck text of the shown result (the viewer's run identity: the run picker keeps its selection for it). */
let resultKey: string | null = null;
/** .step runs hidden in the run picker: the .meas table leaves their columns out. */
let measHidden: ReadonlySet<number> = new Set();
let preferred: string[] = [];

// ---------- examples and editor ----------

{
  const groups = new Map<string, HTMLOptGroupElement>();
  for (const ex of EXAMPLES) {
    let g = groups.get(ex.group);
    if (!g) {
      g = document.createElement("optgroup");
      g.label = ex.group;
      groups.set(ex.group, g);
      ui.example.append(g);
    }
    g.append(new Option(ex.label, ex.id));
  }
  ui.example.add(new Option("(your netlist)", "custom"));
}

function loadExample(id: string): void {
  const ex = EXAMPLES.find((e) => e.id === id);
  if (!ex) return;
  ui.netlist.value = ex.text;
  nameDeck(ex.file);
  deckFromExample = true;
  preferred = ex.show ?? [];
  forgetDeck();
  applyViewHint(ex.view ?? null);
}
// an example's view hint (XY ...): applied by the viewer, which is created further down
let pendingHint: Example["view"] | null = null;
/** Select the EMC bottom tab when the FFT view next delivers results (see showEmc). */
let emcWanted = false;
let applyViewHint = (h: Example["view"] | null): void => {
  pendingHint = h;
};

// ---------- persistence: deck + deck name (localStorage) with the added files (IndexedDB) ----------
// Every storage access is guarded (storage.ts, persist.ts): blocked or full storage only
// loses persistence. An embed never persists (it shows a linked deck).
/** The deck as last saved (null: an unedited example, nothing to restore). */
let savedNetlist: string | null = null;
/** The user changed the deck since start-up: the IndexedDB restore must not replace it. */
let touched = false;
const link = parseLinkParams(location.hash, location.search);
const embedMode = link.embed;
const exampleId = new URLSearchParams(location.search).get("example");
const linkedExample = link.state || link.gist ? undefined : EXAMPLES.find(ex => ex.id === exampleId);
// A gallery visit is a scratch session. Never mix its files or edits with the saved workspace.
const fromStudy = !!link.state && new URLSearchParams(location.search).has("candidate");
const temporary = embedMode || !!linkedExample || fromStudy;
if (fromStudy) $("example-note").hidden = false;
$("to-optimizer").onclick = async () => {
  try {
    if (extraFiles.size) throw Error("A custom sweep needs a standalone netlist. Inline the added models first.");
    const { encodeState, MAX_URL_LENGTH } = await import("./share/codec");
    const payload = await encodeState({netlist:ui.netlist.value});
    const url = new URL("./optimize/custom/",location.href);
    url.hash = "deck="+payload;
    if (url.href.length>MAX_URL_LENGTH) throw Error("Netlist too long for a link. Paste it in Optimize → Custom netlist.");
    location.assign(url.href);
  } catch(e) { setStatus(e instanceof Error ? e.message : "Could not open sweep","err"); }
};
/** Added files not kept across reloads (over the size cap, or the browser refused). */
let unsavedFiles: ReadonlySet<string> = new Set();
const project = new ProjectStore(
  idbBackend(),
  () => ({ netlist: savedNetlist, deckName, files: extraFiles }),
  (dropped) => {
    unsavedFiles = new Set(dropped ?? extraFiles.keys());
    renderFiles();
  },
);
function saveDeck(text: string): void {
  touched = true;
  if (temporary) return;
  savedNetlist = text;
  storeSet(STORE, text); // false over the quota: the IndexedDB copy still keeps it
  storeSet(DECK_STORE, deckName);
  project.schedule();
}
function forgetDeck(): void {
  touched = true;
  if (temporary) return;
  const had = savedNetlist !== null;
  savedNetlist = null;
  storeRemove(STORE);
  storeRemove(DECK_STORE);
  if (had) project.schedule();
}
function filesChanged(): void {
  renderFiles();
  problems.refresh();
  if (!temporary) project.schedule();
}

const saved = temporary ? null : storeGet(STORE);
if (linkedExample) {
  ui.example.value = linkedExample.id;
  loadExample(linkedExample.id);
  $("example-note").hidden = embedMode;
} else if (saved !== null) {
  ui.netlist.value = saved;
  savedNetlist = saved;
  nameDeck(storeGet(DECK_STORE) ?? "deck.net");
  ui.example.value = "custom";
} else {
  loadExample(EXAMPLES[0].id);
}
touched = false; // the start-up load is not a user change
ui.example.addEventListener("change", () => {
  if (ui.example.value !== "custom") loadExample(ui.example.value);
});
ui.netlist.addEventListener("input", () => {
  ui.example.value = "custom";
  if (deckFromExample) {
    nameDeck("deck.net"); // an edited example is the user's deck: downloads and error locations use this name
    deckFromExample = false;
  }
  saveDeck(ui.netlist.value);
});
ui.netlist.addEventListener("keydown", (e) => {
  if (e.key === "Tab" && !e.shiftKey) {
    e.preventDefault();
    ui.netlist.setRangeText("\t", ui.netlist.selectionStart, ui.netlist.selectionEnd, "end");
  }
});

// CodeMirror netlist editor (the hidden textarea stays the model)
const editor = lazyEditor(ui.netlist, undefined, { onCleared: () => problems.clear() });
// registered here (not in the lazy chunk) so the ? overlay lists it from the start
register({ keys: [], label: "Ctrl+Space", help: "Complete a directive or name in the netlist editor", run: () => {} });
// Share links (+ gist); `shared.loaded` settles once a linked deck is applied
const shared = attachShare(ui.open, {
  get: () => ({
    netlist: ui.netlist.value,
    deck: deckName,
    example: ui.example.value,
    files: [...extraFiles.keys()],
    traces: scope.traces.length ? [...scope.traces] : preferred,
    complex: ui.complexMode.value,
  }),
  apply: (st) => {
    ui.netlist.value = st.netlist;
    nameDeck(st.deck ?? "deck.net");
    touched = true;
    preferred = st.traces ?? [];
    if (st.complex) scope.mode = ui.complexMode.value = st.complex as ComplexMode; // runs after module init
    const ex = EXAMPLES.find((e) => e.id === st.example && e.text === st.netlist);
    ui.example.value = ex ? ex.id : "custom";
    deckFromExample = !!ex && deckName === ex.file;
    applyViewHint(ex?.view ?? null); // the linked deck's view, not the default example's
    if (!ex && !shared.params.embed) saveDeck(st.netlist);
  },
  addFile: (name, bytes) => {
    extraFiles.set(name, bytes);
    filesChanged();
  },
  status: setStatus,
});
// Embed mode (?embed / #embed=1): compact view, runs once engine and deck are ready
const embed = initEmbed(shared.params, { loaded: shared.loaded, run: () => requestRun(), netlist: ui.netlist });
registerServiceWorker({ showPrompt: !shared.params.embed }); // PWA (offline, update prompt)
// Model library ("Models" button after Share)
attachModelLibrary(document.querySelector(".share-wrap") ?? ui.open, { netlist: () => ui.netlist.value, edit: (at, text) => editor.edit(at, text), status: setStatus });

ui.open.addEventListener("click", () => ui.openInput.click());
ui.openInput.addEventListener("change", async () => {
  const f = ui.openInput.files?.[0];
  if (!f) return;
  if (isRawName(f.name)) {
    // view a .raw without simulating; the deck in the editor stays
    ui.openInput.value = "";
    try {
      // the run selection / run tab belongs to this file, not to the deck simulated before
      resultKey = `raw:${f.name}:${f.size}`;
      showResult(rawResult(f.name, new Uint8Array(await f.arrayBuffer())));
      selectTab("output"); // no log: Output says what was opened
      setStatus(`Viewing ${f.name} (no simulation)`, "ok");
    } catch (e) {
      setStatus(`Cannot open ${f.name}: ${e instanceof Error ? e.message : String(e)}`, "err");
    }
    return;
  }
  // LTspice writes the µ of a value as one byte (Windows-1252) in many files
  const bytes = new Uint8Array(await f.arrayBuffer());
  const text = decodeText(bytes);
  ui.netlist.value = text.includes("\ufffd") ? new TextDecoder("windows-1252").decode(bytes) : text;
  nameDeck(f.name);
  deckFromExample = false;
  ui.example.value = "custom";
  preferred = [];
  saveDeck(ui.netlist.value);
  ui.openInput.value = "";
});

ui.addFiles.addEventListener("click", () => ui.filesInput.click());
ui.filesInput.addEventListener("change", async () => {
  for (const f of Array.from(ui.filesInput.files ?? [])) {
    extraFiles.set(f.name, new Uint8Array(await f.arrayBuffer()));
  }
  ui.filesInput.value = "";
  filesChanged();
});

function renderFiles(): void {
  ui.files.replaceChildren();
  if (extraFiles.size === 0) return;
  const kept = project.available && !temporary;
  const label = document.createElement("span");
  label.textContent = "Files next to the deck:";
  label.title = kept ? "Kept in this browser with the deck until you remove them (×)" : "Kept for this session only";
  ui.files.append(label);
  for (const [name, data] of extraFiles) {
    const chip = document.createElement("span");
    chip.className = "chip";
    chip.textContent = `${name} (${fmtBytes(data.length)})`;
    if (kept && unsavedFiles.has(name)) {
      chip.classList.add("unsaved");
      chip.textContent += " · this session only";
      chip.title = "Not kept across reloads: over the 32 MiB total for saved files, or the browser refused to store it";
    }
    const x = document.createElement("button");
    x.type = "button";
    x.textContent = "×";
    x.title = `Remove ${name}${kept ? " (also from this browser's storage)" : ""}`;
    x.addEventListener("click", () => {
      extraFiles.delete(name);
      filesChanged();
    });
    chip.append(x);
    ui.files.append(chip);
  }
  if (extraFiles.size > 1) {
    const all = document.createElement("button");
    all.type = "button";
    all.className = "files-clear";
    all.textContent = "Remove all";
    all.title = `Remove every added file${kept ? " (also from this browser's storage)" : ""}`;
    all.addEventListener("click", () => {
      extraFiles.clear();
      filesChanged();
    });
    ui.files.append(all);
  }
}

// Restore the added files saved with the deck (and the deck itself when localStorage could
// not keep it). Saves requested before this ran wait for it (ProjectStore.restore).
if (!temporary) {
  void project.restore((p) => {
    if (!p) return;
    let restored = 0;
    for (const f of p.files) {
      if (extraFiles.has(f.name)) continue; // a file added or linked meanwhile wins
      extraFiles.set(f.name, f.bytes);
      restored++;
    }
    if (!touched && saved === null && p.netlist !== null) {
      ui.netlist.value = p.netlist; // localStorage was full or blocked when it was saved
      savedNetlist = p.netlist;
      nameDeck(p.deckName);
      deckFromExample = false;
      ui.example.value = "custom";
      preferred = [];
    }
    if (restored > 0) {
      renderFiles();
      if (!running) setStatus(`Restored ${restored} added file${restored > 1 ? "s" : ""} from the last session (× removes)`);
    }
  });
}

// ---------- running ----------

function setStatus(text: string, kind: "" | "ok" | "err" | "busy" = ""): void {
  ui.status.textContent = text;
  ui.status.className = `status ${kind}`;
}

/** Engine stdout reaches the Output panel batched per frame (B4). */
const outBuf = new OutputBuffer(ui.output);
/** Until then the status line says that a Run request during a run was ignored (A6). */
let busyHintUntil = 0;

/** Marks the .meas table, Log and downloads as the previous run's while a new run goes (A1). */
function markResultsStale(on: boolean): void {
  for (const el of [ui.meas, ui.log, ui.downloads]) {
    el.classList.toggle("stale", on);
    if (on) el.title = "From the previous run (a new run is going)";
    else el.removeAttribute("title");
  }
}

/** A stopped or crashed run has no results: never leave the previous run's up as current (A1). */
function clearResults(why: string): void {
  result = null;
  markResultsStale(false);
  ui.meas.replaceChildren();
  ui.meas.textContent = `No .meas results: ${why}.`;
  ui.log.textContent = `(no .log: ${why})`;
  renderDownloads(null);
}

/** The badge next to the plot title: the plot shown is not this run's (C4); null hides it. */
const staleBadge = document.createElement("span");
staleBadge.className = "plot-stale";
staleBadge.hidden = true;
ui.plotTitle.after(staleBadge);
function setPlotStale(why: string | null): void {
  staleBadge.hidden = why === null || !scope.plot;
  staleBadge.textContent = why === null ? "" : "previous run";
  staleBadge.title = why === null ? "" : `This waveform is from the previous run: ${why}`;
}

async function run(): Promise<void> {
  if (!engine) return;
  // Run (Ctrl/Cmd+Enter) during a run does not stop it: Stop (the button) or Esc does (A6)
  if (running) {
    busyHintUntil = performance.now() + 3000;
    return;
  }
  running = new AbortController();
  ranOnce = true;
  ui.run.textContent = "Stop";
  ui.run.classList.add("stop");
  setStatus("Running…", "busy");
  clearViewZooms();
  viewer.setRunning(true); // the previous result stays up, marked "updating", until new data replaces it
  markResultsStale(true);
  outBuf.discard();
  ui.output.textContent = "";
  const t0 = performance.now();
  // live waveform: rows stream in while the run goes (FSRS-1), the final .raw replaces them
  const live = new LiveRun(scope, () => preferred, ui.netlist.value);
  activeLive = live;
  let parNote = "";
  const tick = setInterval(() => {
    const hint = performance.now() < busyHintUntil ? " · already running: Stop or Esc stops it" : "";
    setStatus(live.status(performance.now() - t0) + (parNote ? ` · ${parNote}` : "") + hint, "busy");
  }, 200);
  runStrip.start((t) => live.sample(t), t0);
  let lastSample = null as ReturnType<LiveRun["sample"]>;
  try {
    const netlist = ui.netlist.value;
    const opts = {
      deckName,
      files: Object.fromEntries(extraFiles),
      signal: running.signal,
      onProgress: ({ text }: { text: string }) => outBuf.push(text),
      onStream: live.update,
      onMemory: runStrip.memory,
    };
    // .step points in parallel on a worker pool (steppar.ts); same outputs as one run
    let par: ParallelInfo | null = null;
    let r: RunResult;
    try {
      const p = await runParallel(engine, netlist, opts, navigator.hardwareConcurrency ?? 1, (m) => (parNote = m));
      par = p?.info ?? null;
      r = p?.result ?? (await engine.run(netlist, opts));
    } catch (e) {
      if (!(e instanceof ParallelFallback)) throw e;
      parNote = "";
      outBuf.push(`parallel .step run failed (${e.message}): running sequentially\n`);
      r = await engine.run(netlist, opts);
    }
    if (par) r.elapsedMs = performance.now() - t0; // wall time of the whole parallel run
    lastSample = live.sample(r.elapsedMs);
    live.dispose();
    liveShown = live.shown;
    activeLive = null;
    // a failed run without a waveform (and no streamed rows) keeps the previous plot: its identity stays
    if (r.plots.length > 0 || r.exitCode === 0 || liveShown) resultKey = netlist;
    resultUnits = measUnits(netlist);
    const tShow = performance.now();
    showResult(r);
    liveShown = false;
    if (PERF) logPerf(r, live, performance.now() - tShow, performance.now() - t0, par);
    const secs = (r.elapsedMs / 1000).toFixed(r.elapsedMs < 10000 ? 2 : 1);
    const how = par ? ` (wall; ${par.steps} .step runs on ${par.workers} workers)` : "";
    if (r.exitCode === 0) setStatus(`Done in ${secs} s${how}`, "ok");
    else setStatus(`Failed (exit code ${r.exitCode}) after ${secs} s — see Log/Output`, "err");
  } catch (e) {
    outBuf.flush();
    // Stop wins: a failure that ends a stopped run (a worker torn down mid-start, an
    // allocation that fails while the stopped run's workers are still being released) is "Stopped"
    const stopped = e instanceof CancelledError || running?.signal.aborted === true;
    if (stopped && !(e instanceof CancelledError)) console.debug("fastspice: failure of a stopped run (reported as Stopped):", e);
    clearResults(stopped ? "the run was stopped" : "the run did not finish");
    // no streamed rows of this run on screen: the plot still shows the previous run's waveform
    if (!live.shown) setPlotStale(stopped ? "this run was stopped before it produced data" : "this run did not finish");
    if (stopped) setStatus("Stopped", "err");
    else {
      setStatus("Error — see Output", "err");
      ui.output.append(`\n${e instanceof Error ? e.message : String(e)}`);
      selectTab("output");
    }
  } finally {
    runStrip.finish(lastSample ?? live.sample(performance.now() - t0), lastSample?.t ?? performance.now() - t0);
    live.dispose();
    // stopped or failed with streamed rows on screen: they stay this run's plot
    if (activeLive === live && live.shown) resultKey = live.netlist;
    activeLive = null;
    scope.stopLive();
    viewer.setRunning(false);
    clearInterval(tick);
    running = null;
    ui.run.textContent = "Run";
    ui.run.classList.remove("stop");
  }
}
/**
 * Debug flag (off by default): `?perf` in the URL or localStorage `fastspice.perf` = "1"
 * logs where a run's wall time went (engine in the worker, main-thread live redraws, the
 * final result display) to the console after each run.
 */
const PERF = ((): boolean => {
  try {
    return new URLSearchParams(location.search).has("perf") || storeGet("fastspice.perf") === "1";
  } catch {
    return false;
  }
})();
function logPerf(r: RunResult, live: LiveRun, showMs: number, totalMs: number, par: ParallelInfo | null): void {
  const ms = (v: number | undefined) => (v === undefined ? "n/a" : Math.round(v));
  const d = live.drawStats;
  // which engine build ran and with how many engine threads (threads build: MT-1 Workers)
  const threads = par ? `${par.workers} .step workers x ${par.threads}` : String(r.threads ?? 1);
  console.log(`fastspice perf: module ${engine?.kind ?? "?"}, engine threads ${threads} (max ${engine?.threads ?? 1} per run, ${navigator.hardwareConcurrency ?? "?"} cores)`);
  // parallel .step: r.engineMs/instantiateMs are the merge run's only; the point runs are listed apart
  const rows: Record<string, number | string> = par
    ? {
        [`.step point runs (${par.steps} runs on ${par.workers} workers; sum of their times)`]: ms(par.pointMs),
        ".step point 0 engine (the sequential estimate)": ms(par.point0Ms),
        ".step setup (--step-count run engine; each point repeats it)": ms(par.setupMs),
        ".step merge run (in a worker)": ms(par.mergeMs),
        "run as seen by the page (wall of the whole parallel run)": ms(r.elapsedMs),
      }
    : {
        "engine (wasi.start, in the worker)": ms(r.engineMs),
        "instantiate (in the worker)": ms(r.instantiateMs),
        "run as seen by the page (elapsedMs)": ms(r.elapsedMs),
        "overhead: worker start, transfer, parse": ms(r.engineMs === undefined ? undefined : r.elapsedMs - r.engineMs - (r.instantiateMs ?? 0)),
      };
  rows[`live redraws on the main thread (${d.count}, max ${Math.round(d.maxMs)} ms)`] = ms(d.totalMs);
  rows["final result display (showResult)"] = ms(showMs);
  rows["click to result shown"] = ms(totalMs);
  console.table(rows);
}
// Run before the engine is ready: queued, starts when it is (rungate.ts has the root cause)
const runGate = new RunGate(
  () => void run(),
  (s) => {
    if (s === "queued") {
      ui.run.textContent = "Loading engine…";
      ui.run.setAttribute("aria-busy", "true");
      setStatus("Run queued: it starts as soon as the engine has loaded (Esc cancels)", "busy");
      return;
    }
    ui.run.removeAttribute("aria-busy");
    if (!running) ui.run.textContent = "Run";
  },
);
function requestRun(): void {
  if (runGate.request() === "failed") setStatus("Cannot run: the engine failed to load (reload the page)", "err");
}
// the button is Stop while a run goes; Ctrl/Cmd+Enter (requestRun) never stops a run
ui.run.addEventListener("click", () => (running ? running.abort() : requestRun()));

// ---------- results ----------

/** The plots of the shown result as the plot list has them. */
let resultPlots: RawPlot[] = [];

function showResult(r: RunResult): void {
  result = r;
  emcWanted = false;
  markResultsStale(false);
  ui.log.textContent = r.log || "(no .log written)";
  const out = [r.stdout, r.stderr, r.trap ? `engine aborted: ${r.trap}` : ""].filter((s) => s !== "").join("\n");
  outBuf.discard(); // the full output replaces the streamed chunks
  ui.output.textContent = out || "(no output)";
  const found = parseProblems([r.stdout, r.stderr, r.log].join("\n"), deckName); // Underlines + problems panel
  editor.showProblems(found);
  problems.show(found);
  renderMeas(r);
  renderDownloads(r);
  ui.plotSelect.replaceChildren();
  // .hb: the waveforms rebuilt from the lines stand behind the spectrum in the list
  resultPlots = withWaveforms(r.plots, r.log);
  resultPlots.forEach((p, i) => ui.plotSelect.add(new Option(p.plotname || `Plot ${i + 1}`, String(i))));
  ui.plotSelectWrap.hidden = resultPlots.length < 2;
  // a failed run without a waveform keeps the previous plot (or its own streamed rows) on
  // screen, next to the error; a successful run without one (e.g. .op only) clears it
  if (r.plots.length > 0 || r.exitCode === 0) showPlot(r.plots[0] ?? null);
  else if (!liveShown) setPlotStale(`this run failed (exit code ${r.exitCode}) without a waveform`);
  if (r.exitCode !== 0) selectTab(r.log ? "log" : "output");
  else if (Object.keys(r.measAll).length === 0) selectTab("log");
  else selectTab("meas");
  // A run whose example view opens the EMI receiver shows its EMC tab once (B4).
  if (r.exitCode === 0 && pendingHint?.mode === "fft" && pendingHint.receiver) wantEmcTab();
}

/** Units of the shown result's .meas names, from its deck's .meas directives (C3). */
let resultUnits: ReadonlyMap<string, string> = new Map();

function renderMeas(r: RunResult): void {
  const names = Object.keys(r.measAll);
  ui.meas.replaceChildren();
  // D4: the .four / THD blocks of the log as tables, after the .meas table
  const four = parseFour(r.log);
  if (names.length === 0) {
    if (four.length) ui.meas.append(fourTables(four));
    else ui.meas.textContent = "No .meas results.";
    return;
  }
  const details = measDetails(r.measAll);
  // D5: CSV export and the .meas-vs-step plot
  ui.meas.append(measTools(details, (n) => resultUnits.get(n) ?? ""));
  const runs = Math.max(...names.map((n) => r.measAll[n].length));
  // the run picker's selection: hidden .step runs leave the table (all hidden: show them all)
  const cols = measColumns(runs, measHidden);
  const table = document.createElement("table");
  if (runs === 1 && names.length <= 12) table.className = "readings";
  const head = table.createTHead().insertRow();
  head.append(th("name"));
  for (const i of cols) head.append(th(runs > 1 ? `step ${i + 1}` : "value"));
  const body = table.createTBody();
  for (const n of names) {
    const row = body.insertRow();
    row.append(th(n));
    const unit = resultUnits.get(n) ?? "";
    for (const i of cols) {
      const d = details[n]?.[i];
      const cell = row.insertCell();
      if (!d) continue;
      // a complex AC value is shown as magnitude dB and phase, whatever the quantity
      cell.textContent = d.phaseDeg !== undefined ? `${fmtMeas(d.value, "dB")}, ${fmtMeas(d.phaseDeg, "°")}` : fmtMeas(d.value, unit);
      cell.title = d.phaseDeg === undefined && unit ? `${d.text} ${unit}` : d.text; // exact value on hover
      // An engine "nan" is a result (NaN), not a failed measurement
      if (d.status === "nan") {
        cell.textContent = "NaN";
        cell.className = "nan";
        cell.title = `${d.text}: the measurement evaluated to NaN (not a number)`;
      } else if (d.value === null) cell.className = "fail";
    }
  }
  ui.meas.append(table);
  if (four.length) ui.meas.append(fourTables(four));
}

function th(text: string): HTMLTableCellElement {
  const c = document.createElement("th");
  c.textContent = text;
  return c;
}

function fmtBytes(n: number): string {
  return n < 1024 ? `${n} B` : n < 1048576 ? `${(n / 1024).toFixed(1)} KiB` : `${(n / 1048576).toFixed(1)} MiB`;
}

/** Download links of the run's .raw / .log and, for a deck with ports (.net), its S-parameters as
 * Touchstone files (.s2p ...; of a stepped run the first ones only): the Blob is made on click, not per run
 * (copying a 1M-point .raw on every run was a 320 ms long task). */
function renderDownloads(r: RunResult | null): void {
  ui.downloads.replaceChildren();
  for (const [name, data] of Object.entries(r?.files ?? {}).sort()) {
    if (!/\.(raw|log)$/i.test(name)) continue;
    const a = document.createElement("a");
    const file = name.split("/").pop() ?? name;
    a.href = "#";
    a.textContent = `${file} (${fmtBytes(data.length)})`;
    a.title = `Download ${file}`;
    a.addEventListener("click", (e) => {
      e.preventDefault();
      download(file, new Blob([data as BlobPart], { type: "application/octet-stream" }));
    });
    ui.downloads.append(a);
  }
  const MAX_LINKS = 12;
  const log = Object.entries(r?.files ?? {}).find(([name]) => /\.log$/i.test(name))?.[1];
  const snp = r && log ? touchstoneFiles(r.waveform, decodeText(log), stem()) : [];
  for (const f of snp.slice(0, MAX_LINKS)) {
    const a = document.createElement("a");
    a.href = "#";
    a.textContent = f.name;
    a.title = `Download ${f.name} (S-parameters, Touchstone)`;
    a.addEventListener("click", (e) => {
      e.preventDefault();
      download(f.name, new Blob([f.text()], { type: "text/plain" }));
    });
    ui.downloads.append(a);
  }
}

// ---------- waveform viewer ----------

const scope = new Scope(ui.plot);
cursors.mount(ui.readout);
cursors.subscribe(() => {
  ui.toolCursors.classList.toggle("on", cursors.on);
  ui.toolCursors.setAttribute("aria-pressed", String(cursors.on));
});
// theme: uPlot bakes colours into its options, so a theme change rebuilds the chart
installTheme($<HTMLSelectElement>("theme"), () => scope.draw(true));
scope.onError = (msg) => {
  ui.exprError.textContent = msg;
  ui.exprError.classList.remove("expr-info");
};
// Viewer features (avg/RMS, runs, views, panes, measurements, settings, a11y)
const viewer = createViewer({
  scope,
  log: () => result?.log ?? "",
  // while a run streams, the shown plot is the live one: its runs and identity are the live run's
  stepNames: () => (activeLive?.shown ? activeLive.stepNames() : null),
  runKey: () => (activeLive?.shown ? activeLive.netlist : resultKey),
  onRuns: (hidden) => {
    measHidden = new Set(hidden);
    if (result) renderMeas(result);
  },
  plotEl: ui.plot,
  toolbarEl: $<HTMLElement>("tool-viewer"), // the viewer's items join the plot toolbar
  emc: showEmc,
  // the receiver reads the final .raw: only when the shown plot is that run's waveform
  emi: (opts, signal) =>
    engine && result?.raw && result.waveform && scope.plot === result.waveform && !scope.live
      ? engine.emi(result.raw, { ...opts, log: new TextEncoder().encode(result.log) }, signal)
      : null,
  // the engine's FFT, same condition (the view falls back to its own spectrum() otherwise)
  fft: (opts, signal) => (engine && result?.raw && result.waveform && scope.plot === result.waveform && !scope.live ? engine.fft(result.raw, opts, signal) : null),
  // the engine's analyses, same condition; the .log gives the .step labels and .meas
  analyze: (kind, opts, signal) =>
    engine && result?.raw && result.waveform && scope.plot === result.waveform && !scope.live
      ? engine.analyze(result.raw, kind, { ...opts, log: new TextEncoder().encode(result.log) }, signal)
      : null,
});
applyViewHint = (h) => {
  pendingHint = h; // kept: showResult reads it (EMC tab auto-select, B4)
  viewer.applyHint(h ?? null);
};
if (pendingHint) viewer.applyHint(pendingHint);
// the viewer's rare items (Save view / Load view) go into the toolbar's "⋯" menu; the
// elements move, so their handlers stay (matched by label: the viewer gives them no ids)
{
  const more = $<HTMLDivElement>("tool-more-list");
  for (const b of $<HTMLElement>("tool-viewer").querySelectorAll<HTMLButtonElement>(":scope > button")) {
    const t = b.textContent?.trim();
    if (t === "Save view" || t === "Load view") {
      b.setAttribute("role", "menuitem");
      more.append(b);
    }
  }
}
scope.onChange = () => {
  viewer.onChart();
  if (scope.live) setPlotStale(null); // this run's rows replace the previous plot
  renderTraceList();
  const p = scope.plot;
  ui.plotTitle.textContent = p && p.points ? `${p.plotname} · ${p.points.toLocaleString()} points${p.steps.length > 1 ? ` · ${p.steps.length} steps` : ""}` : "No waveform";
  ui.complexWrap.hidden = !scope.isComplex;
  ui.toolGrid.classList.toggle("on", scope.grid);
  showPin();
  ui.toolLog.classList.toggle("on", scope.logY);
};

function showPlot(p: RawPlot | null): void {
  ui.exprError.textContent = "";
  setPlotStale(null);
  scope.lineNames = p && result ? lineNames(p, parseHbLines(result.log)) : null;
  if (liveShown) scope.endLive(p, preferred); // same data as the live rows: keep traces and zoom
  else scope.setPlot(p, preferred);
}

ui.plotSelect.addEventListener("change", () => showPlot(resultPlots[Number(ui.plotSelect.value)] ?? null));
ui.complexMode.addEventListener("change", () => {
  scope.mode = ui.complexMode.value as ComplexMode;
  scope.draw(false);
});

/** The rendered trace list: its rows are rebuilt only when the (filtered) name list changes; a
 *  trace toggle only updates the boxes, so keyboard focus stays on the box. */
let traceRows = { key: "", boxes: new Map<string, HTMLInputElement>() };
function renderTraceList(): void {
  const f = ui.traceFilter.value.trim().toLowerCase();
  const names = scope.names();
  const known = new Set(names);
  const shown = new Set(scope.traces);
  const all = [...names, ...scope.traces.filter((t) => !known.has(t))].filter((n) => !f || n.toLowerCase().includes(f));
  const key = all.join("\n");
  if (key === traceRows.key) {
    for (const [name, cb] of traceRows.boxes) cb.checked = shown.has(name);
    return;
  }
  const boxes = new Map<string, HTMLInputElement>();
  const rows = all.map((name) => {
    const l = document.createElement("label");
    const cb = document.createElement("input");
    cb.type = "checkbox";
    cb.checked = shown.has(name);
    cb.addEventListener("change", () => (cb.checked ? scope.addTrace(name) : scope.removeTrace(name)));
    l.append(cb, ` ${name}`);
    boxes.set(name, cb);
    return l;
  });
  ui.traces.replaceChildren(...rows);
  traceRows = { key, boxes };
}
ui.traceFilter.addEventListener("input", renderTraceList);
// the input is also the command window (help, fft, rms, four ...; viewer/command.ts)
ui.exprForm.addEventListener("submit", (e) => {
  e.preventDefault();
  const r = viewer.command(ui.exprInput.value);
  const err = r.handled ? (r.error ?? null) : scope.addTrace(ui.exprInput.value);
  scope.flushSelection(); // addTrace applies on the next frame; the result shows with this submit
  ui.exprError.textContent = err ?? r.info ?? "";
  ui.exprError.classList.toggle("expr-info", !err && !!r.info);
  if (!err) ui.exprInput.value = "";
});

// Probe from the netlist: Ctrl/Cmd-click (or Alt-click) a node or element name.
ui.netlist.addEventListener("click", (e) => {
  if (!(e.ctrlKey || e.metaKey || e.altKey) || !scope.plot) return;
  const text = ui.netlist.value;
  const at = ui.netlist.selectionStart;
  const isWord = (c: string | undefined) => !!c && /[\w.:$#+\-[\]]/.test(c);
  let a = at, b = at;
  while (isWord(text[a - 1])) a--;
  while (isWord(text[b])) b++;
  const word = text.slice(a, b);
  if (!word) return;
  const lineStart = text.lastIndexOf("\n", a - 1) + 1;
  const isElement = a === lineStart;
  const names = scope.names();
  const has = (n: string) => names.find((x) => x.toLowerCase() === n.toLowerCase());
  const pick = isElement ? has(`I(${word})`) ?? names.find((x) => new RegExp(`^I\\w?\\(${word.replace(/[.$+[\]]/g, "\\$&")}\\)$`, "i").test(x)) : has(`V(${word})`);
  if (pick) {
    scope.addTrace(pick);
    scope.flushSelection();
    setStatus(`Probed ${pick}`, "ok");
  } else setStatus(`${isElement ? "No current" : "No node voltage"} for ${word} in the .raw`, "err");
});

// ---------- plot tools and shortcuts ----------

function download(name: string, blob: Blob): void {
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 10000); // large .raw downloads start late
}

const stem = () => deckName.replace(/\.[^.]+$/, "");
const tools: { el: HTMLButtonElement; sc: Shortcut }[] = [];
function tool(el: HTMLButtonElement, sc: Shortcut): void {
  tools.push({ el, sc });
  el.title = `${el.title || sc.help} (${sc.label})`;
  el.addEventListener("click", () => sc.run(new KeyboardEvent("keydown")));
  register(sc);
}
// A viewer view (panes, FFT, Bode ...) replaces the main plot while shown: it gets the keys.
tool(ui.toolReset, { keys: [" "], label: "Space", help: "Reset zoom (also double-click)", run: () => void (resetViewZoom() || scope.resetZoom()) });
tool(ui.toolUndo, { keys: ["Backspace"], label: "Backspace", help: "Undo zoom", run: () => void (undoViewZoom() || scope.undoZoom()) });
tool(ui.toolFollow, { keys: ["f", "F"], label: "F", help: "While a run streams: follow the growing waveform on/off (a zoom or pan stops following)", run: () => scope.setFollow(!scope.follow) });
scope.onFollowChange = () => {
  ui.toolFollow.hidden = !scope.live;
  ui.toolFollow.classList.toggle("on", scope.follow);
  ui.toolFollow.setAttribute("aria-pressed", String(scope.follow));
};
tool(ui.toolIn, { keys: ["+", "="], label: "+", help: "Zoom in (x)", run: () => scope.zoomX(0.5) });
tool(ui.toolOut, { keys: ["-", "_"], label: "−", help: "Zoom out (x)", run: () => scope.zoomX(2) });
tool(ui.toolY, { keys: ["y", "Y"], label: "Y", help: "Autoscale y to the visible x range", run: () => scope.autoscaleY() });
tool(ui.toolGrid, { keys: ["g", "G"], label: "G", help: "Grid on/off", run: () => scope.toggleGrid() });
tool(ui.toolCursors, { keys: ["c", "C"], label: "C", help: "Cursors on/off (reopens a closed cursor readout)", run: () => cursors.toggle() });
// resizable panels: editor | right column, plot area / panel below (CSS hides them where unused)
{
  const layout = document.querySelector<HTMLElement>(".layout")!;
  const left = document.querySelector<HTMLElement>(".left")!;
  const right = document.querySelector<HTMLElement>(".right")!;
  const tabs = right.querySelector<HTMLElement>(".tabs")!;
  left.after(
    sizeSplitter({
      kind: "col",
      label: "Resize editor",
      storeKey: "editor",
      sign: 1,
      size: () => left.getBoundingClientRect().width,
      limits: () => [240, layout.clientWidth - 6 - 360],
      apply: (px) => (px === null ? layout.style.removeProperty("--left-w") : layout.style.setProperty("--left-w", `${px}px`)),
    }),
  );
  const shownPanel = () => right.querySelector<HTMLElement>(".panel:not([hidden])");
  tabs.before(
    sizeSplitter({
      kind: "row",
      label: "Resize plot and panel",
      storeKey: "panel",
      sign: -1,
      size: () => shownPanel()?.getBoundingClientRect().height ?? 0,
      limits: () => [60, right.clientHeight - tabs.offsetHeight - 6 - 200],
      apply: (px) => {
        right.classList.toggle("panel-sized", px !== null);
        if (px === null) right.style.removeProperty("--panel-h");
        else right.style.setProperty("--panel-h", `${px}px`);
      },
    }),
  );
}

// overview strip under the main plot (off in embed mode; hidden by CSS while a viewer view is shown)
const overview = new OverviewStrip(scope, ui.plot);
const OVERVIEW_KEY = "fastspice.overview";
function setOverview(on: boolean): void {
  overview.setShown(on);
  ui.toolOverview.classList.toggle("on", on);
  ui.toolOverview.setAttribute("aria-pressed", String(on));
}
ui.toolOverview.hidden = !!shared.params.embed;
setOverview(!shared.params.embed && storeGet(OVERVIEW_KEY) !== "0");
tool(ui.toolOverview, {
  keys: ["o", "O"],
  label: "O",
  help: "Overview strip under the plot on/off (the rectangle is the view: drag it to pan x and y, its edges to zoom)",
  run: () => {
    if (shared.params.embed) return;
    setOverview(!overview.shown);
    storeSet(OVERVIEW_KEY, overview.shown ? "1" : "0");
  },
});
tool(ui.toolLog, { keys: ["l", "L"], label: "L", help: "Log/linear y", run: () => { const err = scope.toggleLogY(); if (err) setStatus(err, "err"); } });
// D3: pinned reference run (memory only: kept across re-runs, not across a reload)
function showPin(): void {
  const on = scope.pinned;
  ui.toolPin.classList.toggle("on", on);
  ui.toolPin.setAttribute("aria-pressed", String(on));
  ui.toolPin.textContent = on ? "Unpin ref" : "Pin ref";
  ui.toolPin.title = !on
    ? "Pin this run as the reference: later runs draw its traces dashed (legend \"ref\")"
    : scope.refNote
      ? `Reference run pinned, not drawn on this plot: ${scope.refNote}. Click to unpin`
      : "Unpin the reference run (its traces are drawn dashed, legend \"ref\")";
}
tool(ui.toolPin, {
  keys: ["r", "R"],
  label: "R",
  help: "Pin the shown run as the reference / unpin it (later runs draw its traces dashed)",
  run: () => {
    if (scope.pinned) scope.unpinRef();
    else if (!scope.pinRef()) setStatus("No finished waveform to pin", "err");
    showPin();
  },
});
tool(ui.toolHide, { keys: ["h", "H"], label: "H", help: "Hide all / show all traces", run: () => scope.toggleAll() });
tool(ui.toolPng, { keys: ["p", "P"], label: "P", help: "Export the plot as PNG", run: () => void scope.pngBlob().then((b) => b && download(`${stem()}.png`, b)) });
tool(ui.toolSvg, { keys: ["s", "S"], label: "S", help: "Export the plot as SVG (vector)", run: () => {
  const svg = scope.svg(`${stem()}: ${ui.plotTitle.textContent ?? ""}`);
  if (svg) download(`${stem()}.svg`, new Blob([svg], { type: "image/svg+xml" }));
} });
closeMenuOnPick($<HTMLDetailsElement>("tool-export"));
closeMenuOnPick($<HTMLDetailsElement>("tool-more"));
closeMenuOnPick($<HTMLDetailsElement>("bar-more"));
tool(ui.toolCsv, { keys: ["e", "E"], label: "E", help: "Export the visible traces as CSV", run: () => download(`${stem()}.csv`, new Blob([scope.csv()], { type: "text/csv" })) });
tool(ui.toolHelp, { keys: ["?"], label: "?", help: "Show the keyboard shortcuts", run: () => toggleHelp() });
register(
  // cursors on: the arrows move the active cursor by one sample of its trace, Shift+arrow pans
  { keys: ["ArrowLeft"], label: "← / Shift+←", help: "Pan left; cursors on: move the active cursor one sample left (Shift+← pans)", run: (e) => void ((!e.shiftKey && cursors.on && cursors.nudge(-1)) || scope.pan(-0.1, 0)) },
  { keys: ["ArrowRight"], label: "→ / Shift+→", help: "Pan right; cursors on: move the active cursor one sample right (Shift+→ pans)", run: (e) => void ((!e.shiftKey && cursors.on && cursors.nudge(1)) || scope.pan(0.1, 0)) },
  { keys: ["ArrowUp"], label: "↑", help: "Pan up", run: () => scope.pan(0, 0.1) },
  { keys: ["ArrowDown"], label: "↓", help: "Pan down", run: () => scope.pan(0, -0.1) },
  { keys: ["Enter"], label: "Ctrl/Cmd+Enter", help: "Run the deck (anywhere); during a run it does nothing: Stop or Esc stops a run", mod: true, global: true, run: () => requestRun() },
  {
    keys: ["Escape"],
    label: "Esc",
    help: "Stop the run (or a run queued while the engine loads) / close this list",
    global: true,
    run: () => {
      if (!ui.help.hidden) toggleHelp();
      else if (running) running.abort();
      else if (runGate.cancel()) setStatus("Queued run cancelled");
    },
  },
);

function toggleHelp(): void {
  if (ui.help.hidden) {
    const t = document.createElement("table");
    for (const s of SHORTCUTS) {
      const r = t.insertRow();
      r.insertCell().textContent = s.label;
      r.insertCell().textContent = s.help;
    }
    const mouse = [
      ["Drag", "Zoom to the box in x and y (as LTspice; every view and pane)"],
      ["Alt/Option+drag", "Zoom to box (x only)"],
      ["Shift+drag", "Zoom to box (y only)"],
      ["Double-click", "Reset zoom"],
      ["Pinch", "Zoom x and y around the pointer (Alt/Option: x only, Shift: y only; every view and pane)"],
      ["Wheel", "Zoom x around the pointer (Shift: y)"],
      ["Two-finger swipe", "Pan x (Alt + vertical: pan y)"],
      ["Click (cursors on)", "Place cursor 1, then 2 (later clicks move the nearer one); drag a cursor to move it; it sticks to its trace"],
      ["Cursor readout", "Drag its title to move it, × closes it (C reopens); pick each cursor's trace; click a cursor's section to make it the one the arrows move"],
      ["Cursors on Nyquist", "A cursor snaps to the nearest sample of its curve (arrows step one sample); the readout shows frequency, Re, Im, |H| dB and phase"],
      ["AC result in Panes", "Each pane has a Magnitude (dB) / Phase / dB + phase choice (phase dashed on the right axis); cursors show both"],
      ["Ctrl/Cmd/Alt+click in the netlist", "Plot the node voltage or element current"],
      ["Drag a splitter bar", "Resize editor / plot / panel / panes (focus it: arrow keys, Shift = bigger steps; double-click resets)"],
      ["Overview strip (O)", "The rectangle is the view (x and y): drag it = pan, left/right edges = zoom x, top/bottom edges = zoom y, click = centre the view there"],
      ["Hover the run strip", "Engine memory, JS heap, CPU, main-thread load, sim time/s, points/s (what each means)"],
    ];
    for (const [k, v] of mouse) {
      const r = t.insertRow();
      r.insertCell().textContent = k;
      r.insertCell().textContent = v;
    }
    ui.helpBody.replaceChildren(t);
  }
  ui.help.hidden = !ui.help.hidden;
}
ui.help.addEventListener("click", (e) => {
  if (e.target === ui.help) toggleHelp();
});

// ---------- tabs ----------

function selectTab(name: string): void {
  for (const b of document.querySelectorAll<HTMLButtonElement>(".tabs [data-tab]")) {
    b.classList.toggle("active", b.dataset.tab === name);
  }
  ui.meas.hidden = name !== "meas";
  ui.log.hidden = name !== "log";
  ui.output.hidden = name !== "output";
  ui.emc.hidden = name !== "emc";
}
for (const b of document.querySelectorAll<HTMLButtonElement>(".tabs [data-tab]")) {
  b.addEventListener("click", () => {
    emcWanted = false; // the user's pick wins over any pending automatic EMC selection
    // the open tab again collapses / expands the panel; another tab always opens it
    if (b.classList.contains("active")) setUi({ bottomCollapsed: !uiState.bottomCollapsed });
    else if (uiState.bottomCollapsed) setUi({ bottomCollapsed: false });
    selectTab(b.dataset.tab ?? "meas");
  });
}

// ---------- collapsible editor column and bottom panel ----------
// Persisted as JSON under UI_STATE_KEY (sanitised by parseUiState); embeds keep their own layout.
const uiEditorBtn = $<HTMLButtonElement>("ui-editor");
const uiPanelBtn = $<HTMLButtonElement>("ui-panel");
let uiState: UiState = parseUiState(temporary ? null : storeGet(UI_STATE_KEY));
if (linkedExample && !embedMode && matchMedia("(max-width: 600px)").matches) uiState.editorCollapsed = true;
function applyUi(): void {
  const layout = document.querySelector<HTMLElement>(".layout")!;
  const right = document.querySelector<HTMLElement>(".right")!;
  layout.classList.toggle("editor-collapsed", uiState.editorCollapsed);
  right.classList.toggle("bottom-collapsed", uiState.bottomCollapsed);
  uiEditorBtn.setAttribute("aria-pressed", String(!uiState.editorCollapsed));
  uiEditorBtn.classList.toggle("on", !uiState.editorCollapsed);
  uiPanelBtn.setAttribute("aria-expanded", String(!uiState.bottomCollapsed));
}
function setUi(p: Partial<UiState>): void {
  uiState = { ...uiState, ...p };
  applyUi();
  if (!temporary) storeSet(UI_STATE_KEY, serializeUiState(uiState));
}
applyUi();
const toggleEditor = (): void => setUi({ editorCollapsed: !uiState.editorCollapsed });
const toggleBottom = (): void => setUi({ bottomCollapsed: !uiState.bottomCollapsed });
uiEditorBtn.addEventListener("click", toggleEditor);
uiPanelBtn.addEventListener("click", toggleBottom);
uiEditorBtn.title = "Show / hide the netlist editor (B)";
uiPanelBtn.title = "Collapse / expand the bottom panel (J, or click the open tab again)";
register(
  { keys: ["b", "B"], label: "B", help: "Netlist editor column on/off (more room for the plot)", run: toggleEditor },
  { keys: ["j", "J"], label: "J", help: "Bottom panel (.meas, Log, Output, EMC) collapsed to its tabs / expanded", run: toggleBottom },
);

// EMC tab: the FFT view's final-measurement table (receiver or limits on, with results).
// It is selected automatically only when wanted: once after a run whose view hint opens the
// receiver, or again when the FFT view redraws while the EMC tab was the open one.
function wantEmcTab(): void {
  if (!ui.emcTab.hidden) {
    emcWanted = false;
    selectTab("emc");
  } else emcWanted = true; // the FFT view may draw after the run's results
}
function showEmc(c: { verdict: HTMLElement; table: HTMLElement } | null): void {
  if (!c) {
    if (ui.emcTab.hidden) return;
    if (!ui.emc.hidden) {
      emcWanted = true; // a redraw (cleanup, then draw) brings it back
      selectTab("meas");
    }
    ui.emcTab.hidden = true;
    ui.emc.replaceChildren();
    return;
  }
  ui.emc.replaceChildren(c.verdict, c.table);
  ui.emcTab.hidden = false;
  if (emcWanted) {
    emcWanted = false;
    // after the caller's own tab choice (showResult picks .meas / Log first)
    queueMicrotask(() => {
      if (!ui.emcTab.hidden) selectTab("emc");
    });
  }
}

// ---------- start ----------

createFastspice().then(
  (e) => {
    engine = e;
    setStatus("Ready");
    runGate.ready(); // a Run clicked while loading starts now
    embed?.engineReady(); // Embed autorun
    // An unmodified quick example runs once through the normal Run path (the shown deck
    // plots without a click); otherwise the warm-up (warmup.ts) takes the first worker start
    // and hot-code tier-up off the first Run. ?nowarm skips both (browser checks without a
    // laptop simulation). Decided after a share link is applied (it may pick another example).
    void shared.loaded.catch(() => false).then(() => {
      const act = startupAction(EXAMPLES, {
        selected: ui.example.value,
        netlist: ui.netlist.value,
        embed: embedMode,
        nowarm: new URLSearchParams(location.search).has("nowarm"),
        ran: ranOnce || running !== null,
      });
      if (act === "run") requestRun();
      else if (act === "warmup") void warmUp(e);
    });
  },
  (e: unknown) => {
    runGate.failed();
    setStatus(`Engine failed to load: ${e instanceof Error ? e.message : String(e)}`, "err");
  },
);
