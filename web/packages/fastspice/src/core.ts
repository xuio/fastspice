// Runs the fastspice CLI (wasm32-wasip1) on an in-memory file system.
// Used by the Web Worker and directly by `runInThread` (Node, or code that already runs in a worker).

import { ConsoleStdout, Directory, File, Inode, OpenFile, PreopenDirectory, WASI, wasi } from "@bjorn3/browser_wasi_shim";
import { JIT_ENV, JIT_PATH, JitFile, jitTarget } from "./jit.js";
import { MemDirectory, MemFile } from "./memfs.js";
import { MemoryReservationError } from "./pool.js";
import { type HelperInit, type HelperMessage, isThreadsModule, type MemoryLimits, newSlotTable, threadSpawn } from "./threads.js";

/** Directory the deck and the user's files live in inside the WASI file system. */
export const WORKDIR = "/work";

export interface CoreInput {
  /** File name of the deck inside WORKDIR, e.g. `deck.net`. */
  deckName: string;
  netlist: string;
  /** Extra files next to the deck (`.lib`, `.include`, ...), paths relative to WORKDIR. */
  files?: Record<string, string | Uint8Array>;
  /** The arrays of `files` belong to the run (a worker's message): they are read in place, not copied first. */
  ownFiles?: boolean;
  /** Extra CLI arguments after the deck, e.g. `["--raw-double"]`. */
  args?: string[];
  /**
   * The whole command line after `fastspice` instead of `-b <deck> --no-ltspice-lib ...args`, e.g.
   * `["emi", "/work/run.raw", "V(lisn_l)", "--json"]` (paths under WORKDIR; the deck file is still
   * written but not run).
   */
  argv?: string[];
  /**
   * Threads build only: engine threads (MT-1 members, the calling thread included; default 1)
   * and the limits of its shared memory import (`sharedMemoryImport`; required).
   */
  threads?: number;
  memory?: MemoryLimits;
  /** Extra environment variables of the run, `NAME=value` (e.g. engine test switches). */
  env?: string[];
}

export interface CoreOutput {
  exitCode: number;
  stdout: string;
  stderr: string;
  /** Files created or changed by the run, paths relative to WORKDIR. */
  files: Record<string, Uint8Array>;
  /** Set when the module trapped (a panic aborts under wasm). */
  trap?: string;
  /**
   * Wall time of instantiation (with the threads build: and of starting its engine threads)
   * and of the engine itself (`wasi.start`), where it ran.
   */
  timing?: { instantiateMs: number; engineMs: number };
  /** Engine threads the run had (1 unless the threads build ran with more). */
  threads?: number;
}

export type OutputStream = "stdout" | "stderr";

const enc = new TextEncoder();

function checkRelPath(p: string): string[] {
  const parts = p.replace(/\\/g, "/").split("/").filter((s) => s !== "" && s !== ".");
  if (parts.length === 0 || parts.some((s) => s === "..") || p.startsWith("/")) {
    throw new Error(`invalid file path ${JSON.stringify(p)}: use a relative path without '..'`);
  }
  return parts;
}

function put(root: Map<string, Inode>, path: string, data: Uint8Array): MemFile {
  const parts = checkRelPath(path);
  let dir = root;
  for (const name of parts.slice(0, -1)) {
    let next = dir.get(name);
    if (next === undefined) {
      next = new MemDirectory(new Map());
      dir.set(name, next);
    }
    if (!(next instanceof Directory)) throw new Error(`${path}: '${name}' is a file, not a directory`);
    dir = next.contents;
  }
  const f = new MemFile(data);
  dir.set(parts[parts.length - 1], f);
  return f;
}

function collect(dir: Map<string, Inode>, prefix: string, out: Map<string, MemFile>): void {
  for (const [name, node] of dir) {
    const p = prefix === "" ? name : `${prefix}/${name}`;
    if (node instanceof MemFile) out.set(p, node);
    else if (node instanceof Directory) collect(node.contents, p, out);
  }
}

function preopen(name: string, contents: Map<string, Inode>): PreopenDirectory {
  const d = new PreopenDirectory(name, new Map());
  d.dir = new MemDirectory(contents);
  return d;
}

/** WASI path the live waveform stream goes to (intercepted, never stored). */
export const STREAM_PATH = "/tmp/fastspice-live.fsrs";
/** Minimum interval between two `onMemory` samples during a run. */
const MEMORY_MS = 500;

/**
 * A file whose every open returns a write-only sink: the engine's `--raw-stream` writes reach
 * `write` at once, in write order, while the run continues (nothing is buffered here).
 */
class StreamSink extends Inode {
  constructor(private readonly write: (bytes: Uint8Array) => void) {
    super();
  }
  stat(): wasi.Filestat {
    return new wasi.Filestat(this.ino, wasi.FILETYPE_CHARACTER_DEVICE, 0n);
  }
  path_open(): { ret: number; fd_obj: ConsoleStdout } {
    // a copy: the worker transfers the chunk to the page, and the shim still reads the length of
    // its own array after the call (a transferred array has length 0: a failed write)
    return { ret: 0, fd_obj: new ConsoleStdout((buf: Uint8Array) => this.write(buf.slice())) };
  }
}

/** One engine thread's worker (Web Worker, or Node worker_threads). */
interface Helper {
  post(m: HelperInit, transfer: Transferable[]): void;
  onMessage(cb: (m: HelperMessage) => void): void;
  onError(cb: (e: unknown) => void): void;
  terminate(): void;
}

async function newHelper(): Promise<Helper> {
  if (typeof Worker !== "undefined") {
    // the literal pattern lets bundlers (Vite) emit the worker
    const w = new Worker(new URL("./thread-worker.js", import.meta.url), { type: "module" });
    return {
      post: (m, t) => w.postMessage(m, t),
      onMessage: (cb) => (w.onmessage = (ev: MessageEvent<HelperMessage>) => cb(ev.data)),
      onError: (cb) => (w.onerror = (ev) => cb(ev.message || "failed to start")),
      terminate: () => w.terminate(),
    };
  }
  const name = "node:worker_threads"; // not resolved by bundlers: Node only
  type NodeWorker = {
    postMessage(m: unknown, t?: unknown[]): void;
    on(ev: string, cb: (x: never) => void): void;
    terminate(): Promise<number>;
    unref(): void;
  };
  const wt = (await import(/* @vite-ignore */ name)) as { Worker: new (u: URL) => NodeWorker };
  const w = new wt.Worker(new URL("./thread-worker.js", import.meta.url));
  w.unref();
  return {
    post: (m, t) => w.postMessage(m, t),
    onMessage: (cb) => w.on("message", cb),
    onError: (cb) => w.on("error", cb),
    terminate: () => void w.terminate(),
  };
}

/** Longest wait for one engine thread to report ready; a late one joins when it is ready. */
const HELPER_START_MS = 10000;

/**
 * Starts `n` engine threads on `memory` and waits until each is ready (or failed, or
 * HELPER_START_MS passed: a spawn then finds fewer idle helpers and the engine runs that part
 * serially, with the same results). With `onPorts` (browser) each helper gets a port whose
 * other end goes to `onPorts`: its traps and output go there, since the engine thread reads no
 * messages while it runs. Without, its output goes to `onHelperMessage`.
 */
async function startHelpers(
  module: WebAssembly.Module,
  memory: WebAssembly.Memory,
  n: number,
  onHelperMessage: ((m: HelperMessage) => void) | undefined,
  onPorts: ((ports: MessagePort[]) => void) | undefined,
): Promise<{ ctl: Int32Array; terminate: () => void }> {
  const ctl = newSlotTable(n);
  const hs: Helper[] = [];
  const ports: MessagePort[] = [];
  await Promise.all(
    Array.from({ length: n }, async (_, slot) => {
      let h: Helper;
      try {
        h = await newHelper();
      } catch {
        return; // this slot never becomes idle
      }
      hs.push(h);
      let port: MessagePort | undefined;
      if (onPorts && typeof MessageChannel !== "undefined") {
        const ch = new MessageChannel();
        port = ch.port2;
        ports.push(ch.port1);
      }
      await new Promise<void>((done) => {
        const t = setTimeout(done, HELPER_START_MS);
        const end = () => {
          clearTimeout(t);
          done();
        };
        h.onMessage((m) => {
          if (m.type === "ready" || m.type === "trap") end();
          if (!port) onHelperMessage?.(m);
        });
        h.onError(end);
        const init: HelperInit = { module, memory, ctl, slot };
        if (port) init.port = port;
        h.post(init, port ? [port] : []);
      });
    }),
  );
  if (ports.length > 0) onPorts?.(ports);
  return { ctl, terminate: () => hs.forEach((h) => h.terminate()) };
}

/**
 * Runs one deck. `onOutput` receives stdout/stderr text as it is written. With `onStream` the
 * run writes its waveform as an FSRS-1 stream (`--raw-stream`) instead of `deck.raw`, and
 * `onStream` receives the stream bytes as they are written.
 */
export async function runCore(
  module: WebAssembly.Module,
  input: CoreInput,
  onOutput?: (stream: OutputStream, text: string) => void,
  onStream?: (bytes: Uint8Array) => void,
  onMemory?: (wasmBytes: number) => void,
  onHelperPorts?: (ports: MessagePort[]) => void,
): Promise<CoreOutput> {
  // the engine runs synchronously inside `wasi.start`, so the memory size is sampled from the
  // output/stream callbacks (at most every MEMORY_MS) and once more at the end
  let memory: WebAssembly.Memory | undefined;
  let memAt = -Infinity;
  const sampleMemory = (force: boolean) => {
    if (!onMemory || !memory) return;
    const now = performance.now();
    if (!force && now - memAt < MEMORY_MS) return;
    memAt = now;
    onMemory(memory.buffer.byteLength);
  };
  const root = new Map<string, Inode>();
  const given = new Map<string, MemFile>();
  for (const [p, v] of Object.entries(input.files ?? {})) {
    const f = put(root, p, typeof v === "string" ? enc.encode(v) : input.ownFiles ? v : v.slice());
    given.set(checkRelPath(p).join("/"), f);
  }
  const deck = put(root, input.deckName, enc.encode(input.netlist));
  given.set(checkRelPath(input.deckName).join("/"), deck);

  const text = { stdout: "", stderr: "" };
  const sink = (stream: OutputStream) => {
    const dec = new TextDecoder();
    return new ConsoleStdout((buf: Uint8Array) => {
      const s = dec.decode(buf, { stream: true });
      if (s === "") return;
      text[stream] += s;
      onOutput?.(stream, s);
      sampleMemory(false);
    });
  };
  const work = preopen(WORKDIR, root);
  const tmpFiles = new Map<string, Inode>();
  if (onStream) {
    const sinkStream = (b: Uint8Array) => {
      onStream(b);
      sampleMemory(false);
    };
    tmpFiles.set(STREAM_PATH.slice("/tmp/".length), new StreamSink(sinkStream));
  }
  const jit = new JitFile();
  tmpFiles.set(JIT_PATH.slice("/tmp/".length), jit);
  const tmp = preopen("/tmp", tmpFiles);
  const fds = [new OpenFile(new File([])), sink("stdout"), sink("stderr"), work, tmp];
  const args = input.argv
    ? ["fastspice", ...input.argv]
    : [
        "fastspice",
        "-b",
        `${WORKDIR}/${checkRelPath(input.deckName).join("/")}`,
        "--no-ltspice-lib",
        ...(input.args ?? []),
        ...(onStream ? ["--raw-stream", STREAM_PATH] : []),
      ];
  const env = ["TMPDIR=/tmp", ...(input.env ?? []), JIT_ENV]; // the first of a name counts: a caller can switch it off
  const imports: WebAssembly.Imports = {};
  const tInst = performance.now();
  // threads build: shared memory, engine threads started before the run (threads.ts)
  let helpers: { ctl: Int32Array; terminate: () => void } | undefined;
  let threads = 1;
  if (isThreadsModule(module)) {
    if (!input.memory) throw new Error("fastspice: the threads build needs CoreInput.memory (sharedMemoryImport)");
    threads = Math.max(1, Math.floor(input.threads ?? 1));
    let shared: WebAssembly.Memory;
    try {
      shared = new WebAssembly.Memory({ initial: input.memory.initial, maximum: input.memory.maximum, shared: true });
    } catch (e) {
      // nothing ran yet: the caller may retry once terminated workers released theirs
      throw new MemoryReservationError(e instanceof Error ? e.message : String(e));
    }
    memory = shared;
    const h = await startHelpers(
      module,
      shared,
      threads - 1,
      (m) => {
        if (m.type === "output") onOutput?.(m.stream, m.text);
      },
      onHelperPorts,
    );
    helpers = h;
    imports.env = { memory: shared };
    imports.wasi = { "thread-spawn": (arg: number) => threadSpawn(h.ctl, arg) };
    // MT-1's maximum; its gate lowers it on decks with little device work (fs-core mt.rs)
    env.push(`FASTSPICE_MT_THREADS=${threads}`);
  }
  const wasi = new WASI(args, env, fds, { debug: false });
  imports.wasi_snapshot_preview1 = wasi.wasiImport;
  let instance: WebAssembly.Instance;
  try {
    instance = (await WebAssembly.instantiate(module, imports)) as WebAssembly.Instance;
  } catch (e) {
    helpers?.terminate();
    // a RangeError here is the instance's own memory (non-shared builds): nothing ran yet
    if (e instanceof RangeError) throw new MemoryReservationError(e.message);
    throw e;
  }
  const mem = instance.exports.memory;
  if (mem instanceof WebAssembly.Memory) memory = mem;
  jit.target = jitTarget(instance.exports, memory);
  // the shim reads `exports.memory`: the threads build imports it (and may not export it)
  const startee = memory && mem !== memory ? { exports: { ...instance.exports, memory } } : instance;
  sampleMemory(true);

  let exitCode: number;
  let trap: string | undefined;
  const tStart = performance.now();
  try {
    exitCode = wasi.start(startee as unknown as Parameters<WASI["start"]>[0]);
  } catch (e) {
    // panic=abort traps (`unreachable`); report it like a crashed process.
    exitCode = 134;
    trap = e instanceof Error ? `${e.name}: ${e.message}` : String(e);
  } finally {
    helpers?.terminate();
  }
  const tEnd = performance.now();
  sampleMemory(true);

  const all = new Map<string, MemFile>();
  collect(work.dir.contents, "", all);
  const files: Record<string, Uint8Array> = {};
  for (const [p, f] of all) {
    if (given.get(p) !== f || f.changed) files[p] = f.take();
  }
  const out: CoreOutput = { exitCode, stdout: text.stdout, stderr: text.stderr, files, timing: { instantiateMs: tStart - tInst, engineMs: tEnd - tStart } };
  if (trap !== undefined) out.trap = trap;
  if (helpers) out.threads = threads;
  return out;
}
