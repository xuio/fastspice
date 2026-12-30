// Web Worker entry: runs one deck at a time. The package keeps idle workers in a pool and
// reuses them for later runs; `terminate()` still cancels a run at once (a
// cancelled or failed worker is never reused).

import { type CoreInput, type CoreOutput, runCore } from "./core.js";
import { FsrsReader } from "./fsrs.js";
import { parseOutput, rebuildRaw, transferables } from "./post.js";
import type { RawPlot } from "./raw.js";

export type WorkerRequest = {
  module: WebAssembly.Module;
  input: CoreInput;
  stream?: boolean;
  memory?: boolean;
  /** Parse the run's .raw here (rebuilt from the stream for a streamed run): `done.plots`. */
  parse?: boolean;
};
export type WorkerMessage =
  // first answer to every request (the package's start timeout)
  | { type: "started" }
  | { type: "output"; stream: "stdout" | "stderr"; text: string }
  | { type: "fsrs"; bytes: Uint8Array }
  | { type: "memory"; wasmBytes: number }
  // threads build: one port per engine thread (its traps and output, threads.ts HelperMessage)
  | { type: "helpers"; ports: MessagePort[] }
  // with `parse`: the .raw's plots (typed arrays transferred) or why it could not be read
  | { type: "done"; out: CoreOutput; plots?: RawPlot[]; rawError?: string }
  | { type: "error"; message: string; reserve?: boolean };

interface WorkerScope {
  onmessage: ((ev: MessageEvent<WorkerRequest>) => void) | null;
  onmessageerror: ((ev: MessageEvent) => void) | null;
  postMessage(msg: WorkerMessage, transfer?: Transferable[]): void;
}

const scope = globalThis as unknown as WorkerScope;

const fail = (e: unknown) => {
  const msg: WorkerMessage = { type: "error", message: e instanceof Error ? e.message : String(e) };
  // the run's memory could not be reserved before the engine started: the page may retry
  if (e instanceof Error && e.name === "MemoryReservationError") msg.reserve = true;
  scope.postMessage(msg);
};

scope.onmessageerror = () => fail("the run request could not be decoded in the worker");

scope.onmessage = (ev) => {
  scope.postMessage({ type: "started" });
  const { module, input, stream, memory, parse } = ev.data;
  input.ownFiles = true; // this message's own copies
  // the worker's own reader keeps the stream's records to rebuild the .raw (no column decode);
  // each chunk is a fresh copy and the reader copies what it keeps, so the chunk is transferred
  let keep = stream && parse ? new FsrsReader({ columns: false }) : undefined;
  const onStream = stream
    ? (bytes: Uint8Array) => {
        try {
          keep?.push(bytes);
        } catch {
          keep = undefined; // a malformed stream: no .raw (the page's reader reports the error)
        }
        scope.postMessage({ type: "fsrs", bytes }, [bytes.buffer as ArrayBuffer]);
      }
    : undefined;
  const onMemory = memory ? (wasmBytes: number) => scope.postMessage({ type: "memory", wasmBytes }) : undefined;
  const onPorts = (ports: MessagePort[]) => scope.postMessage({ type: "helpers", ports }, ports);
  runCore(module, input, (s, text) => scope.postMessage({ type: "output", stream: s, text }), onStream, onMemory, onPorts).then(
    (out) => {
      if (!parse) {
        scope.postMessage({ type: "done", out }, transferables(out, { plots: [] }));
        return;
      }
      rebuildRaw(input.deckName, out, keep);
      const parsed = parseOutput(input.deckName, out);
      const msg: WorkerMessage = { type: "done", out, plots: parsed.plots };
      if (parsed.rawError !== undefined) msg.rawError = parsed.rawError;
      scope.postMessage(msg, transferables(out, parsed));
    },
  ).catch(fail);
};
