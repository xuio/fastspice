// An engine thread of the threads build (threads.ts): instantiates the module on the shared
// memory, reports "ready", then runs every thread the slot table hands it
// (`wasi_thread_start(tid, arg)`) until it is terminated. Runs as a Web Worker, or as a Node
// worker_threads Worker (Node's in-thread path and the tests).

import {
  CTL_HEAD,
  type HelperInit,
  type HelperMessage,
  SLOT_CELLS,
  S_DEAD,
  S_IDLE,
  S_RUN,
  threadSpawn,
} from "./threads.js";

interface Parent {
  post(m: HelperMessage): void;
  onInit(cb: (init: HelperInit) => void): void;
}

async function parent(): Promise<Parent> {
  const g = globalThis as unknown as {
    WorkerGlobalScope?: unknown;
    postMessage(m: unknown): void;
    onmessage: ((ev: MessageEvent<HelperInit>) => void) | null;
  };
  if (g.WorkerGlobalScope !== undefined) {
    return { post: (m) => g.postMessage(m), onInit: (cb) => (g.onmessage = (ev) => cb(ev.data)) };
  }
  const name = "node:worker_threads"; // not resolved by bundlers: Node only
  const wt = (await import(/* @vite-ignore */ name)) as {
    parentPort: { postMessage(m: unknown): void; once(ev: "message", cb: (m: HelperInit) => void): void };
  };
  return { post: (m) => wt.parentPort.postMessage(m), onInit: (cb) => wt.parentPort.once("message", cb) };
}

class HelperExit extends Error {
  constructor(readonly code: number) {
    super(`engine thread called proc_exit(${code})`);
  }
}

const ENOSYS = 52;
const EBADF = 8;

/**
 * The WASI calls an engine thread may make: clocks, yield, random, stdout/stderr (forwarded),
 * proc_exit; everything else (files: the run's file system lives in the main engine thread)
 * fails with ENOSYS, so it is an error in the engine, never a silent wrong result.
 */
function helperWasi(memory: WebAssembly.Memory, out: (stream: "stdout" | "stderr", text: string) => void) {
  const decs = { 1: new TextDecoder(), 2: new TextDecoder() } as Record<number, TextDecoder>;
  const fns: Record<string, (...a: never[]) => number> = {
    clock_time_get(id: number, _precision: bigint, ptr: number): number {
      const ns = id === 0 ? BigInt(Date.now()) * 1000000n : BigInt(Math.round(performance.now() * 1e6));
      new DataView(memory.buffer).setBigUint64(ptr, ns, true);
      return 0;
    },
    clock_res_get(_id: number, ptr: number): number {
      new DataView(memory.buffer).setBigUint64(ptr, 1000n, true);
      return 0;
    },
    sched_yield: () => 0,
    random_get(buf: number, len: number): number {
      // getRandomValues refuses views of shared memory: fill a copy
      const t = new Uint8Array(len);
      for (let i = 0; i < len; i += 65536) crypto.getRandomValues(t.subarray(i, Math.min(len, i + 65536)));
      new Uint8Array(memory.buffer).set(t, buf);
      return 0;
    },
    fd_write(fd: number, iovs: number, n: number, nwritten: number): number {
      const dec = decs[fd];
      if (!dec) return EBADF;
      const dv = new DataView(memory.buffer);
      const b8 = new Uint8Array(memory.buffer);
      let total = 0;
      let text = "";
      for (let k = 0; k < n; k++) {
        const p = dv.getUint32(iovs + 8 * k, true);
        const len = dv.getUint32(iovs + 8 * k + 4, true);
        text += dec.decode(b8.slice(p, p + len), { stream: true });
        total += len;
      }
      dv.setUint32(nwritten, total, true);
      if (text !== "") out(fd === 1 ? "stdout" : "stderr", text);
      return 0;
    },
    proc_exit(code: number): number {
      throw new HelperExit(code);
    },
  };
  return new Proxy(fns, { get: (t, k: string) => t[k] ?? (() => ENOSYS) });
}

const p = await parent();
p.onInit(async ({ module, memory, ctl, slot, port }) => {
  const at = CTL_HEAD + SLOT_CELLS * slot;
  const send = (m: HelperMessage) => {
    if (port) port.postMessage(m);
    else if (m.type === "output") (m.stream === "stdout" ? console.log : console.error)(m.text);
  };
  const fail = (e: unknown) => {
    Atomics.store(ctl, at, S_DEAD);
    const message = e instanceof Error ? `${e.name}: ${e.message}` : String(e);
    const m: HelperMessage = { type: "trap", message: `engine thread: ${message}` };
    send(m);
    p.post(m);
  };
  let start: (tid: number, arg: number) => void;
  try {
    const inst = await WebAssembly.instantiate(module, {
      env: { memory },
      wasi: { "thread-spawn": (arg: number) => threadSpawn(ctl, arg) },
      wasi_snapshot_preview1: helperWasi(memory, (stream, text) => send({ type: "output", stream, text })),
    });
    start = inst.exports.wasi_thread_start as (tid: number, arg: number) => void;
  } catch (e) {
    fail(e);
    return;
  }
  Atomics.store(ctl, at, S_IDLE);
  p.post({ type: "ready" });
  // From here this worker only blocks and runs threads (no messages): one engine thread at a
  // time, the instance reused (wasi_thread_start sets the stack and TLS of each thread).
  for (;;) {
    let s: number;
    while ((s = Atomics.load(ctl, at)) !== S_RUN) Atomics.wait(ctl, at, s);
    const tid = Atomics.load(ctl, at + 1);
    const arg = Atomics.load(ctl, at + 2);
    try {
      start(tid, arg);
    } catch (e) {
      fail(e);
      return;
    }
    Atomics.store(ctl, at, S_IDLE);
  }
});
