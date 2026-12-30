// The run-time compiler the package offers the engine (crates/fs-jit/src/wasm.rs): a virtual file.
// The engine writes a small WebAssembly module to it and reads back four bytes, the first of the
// new slots of its own function table that hold the module's exports f0, f1, ..., or -1. Hosts
// without this file (wasmtime, node:wasi) need nothing: the engine then interprets the same work.
// The module may import the engine's memory and its function table and nothing else, so it reaches
// nothing but the engine: no function of this page.

import { Fd, Inode, wasi } from "@bjorn3/browser_wasi_shim";

/** WASI path of the compile file; the engine learns it from the environment variable. */
export const JIT_PATH = "/tmp/fastspice-jit";
export const JIT_ENV = `FASTSPICE_WASM_JIT=${JIT_PATH}`;

/** What one run may ask for (the engine has the same kind of limits, this side does not rely on them). */
const MAX_MODULES = 64;
const MAX_MODULE_BYTES = 4 << 20;
const MAX_TOTAL_BYTES = 32 << 20;
const MAX_FUNCTIONS = 8;

/** The engine instance the modules belong to; set once it exists, before `_start`. */
export interface JitTarget {
  memory: WebAssembly.Memory;
  table: WebAssembly.Table;
}

/** The parts of an instance a generated module needs, or undefined (a module without its table exported). */
export function jitTarget(exports: WebAssembly.Exports, memory: WebAssembly.Memory | undefined): JitTarget | undefined {
  const table = exports.__indirect_function_table;
  return memory && table instanceof WebAssembly.Table ? { memory, table } : undefined;
}

export class JitFile extends Inode {
  /** Undefined until the engine is instantiated, and for engines that cannot use it: every answer is -1. */
  target: JitTarget | undefined;
  private modules = 0;
  private bytes = 0;

  stat(): wasi.Filestat {
    return new wasi.Filestat(this.ino, wasi.FILETYPE_CHARACTER_DEVICE, 0n);
  }
  path_open(): { ret: number; fd_obj: Fd } {
    return { ret: 0, fd_obj: new JitFd((code) => this.install(code)) };
  }

  /** Compiles `code` for the engine; -1 where that is refused (page policy, main thread, limits). */
  private install(code: Uint8Array<ArrayBuffer>): number {
    const t = this.target;
    if (!t || ++this.modules > MAX_MODULES || (this.bytes += code.length) > MAX_TOTAL_BYTES) return -1;
    try {
      const { exports } = new WebAssembly.Instance(new WebAssembly.Module(code), { e: { m: t.memory, t: t.table } });
      const fns: WebAssembly.ExportValue[] = [];
      while (fns.length < MAX_FUNCTIONS && typeof exports[`f${fns.length}`] === "function") fns.push(exports[`f${fns.length}`]);
      if (fns.length === 0) return -1;
      // always new slots: nothing the engine holds ever changes its meaning
      const first = t.table.grow(fns.length);
      fns.forEach((f, i) => t.table.set(first + i, f));
      return first;
    } catch {
      return -1;
    }
  }
}

class JitFd extends Fd {
  private parts: Uint8Array[] = [];
  private size = 0;

  constructor(private readonly install: (code: Uint8Array<ArrayBuffer>) => number) {
    super();
  }
  fd_fdstat_get(): { ret: number; fdstat: wasi.Fdstat | null } {
    const s = new wasi.Fdstat(wasi.FILETYPE_CHARACTER_DEVICE, 0);
    s.fs_rights_base = BigInt(wasi.RIGHTS_FD_READ | wasi.RIGHTS_FD_WRITE);
    return { ret: 0, fdstat: s };
  }
  fd_write(data: Uint8Array): { ret: number; nwritten: number } {
    this.size += data.length;
    if (this.size > MAX_MODULE_BYTES) this.parts = [];
    else this.parts.push(data);
    return { ret: 0, nwritten: data.length };
  }
  fd_read(size: number): { ret: number; data: Uint8Array } {
    let slot = -1;
    if (size >= 4 && this.size > 0 && this.size <= MAX_MODULE_BYTES) {
      const code = new Uint8Array(this.size);
      let at = 0;
      for (const p of this.parts) {
        code.set(p, at);
        at += p.length;
      }
      slot = this.install(code);
    }
    this.parts = [];
    this.size = 0;
    const data = new Uint8Array(4);
    new DataView(data.buffer).setInt32(0, slot, true);
    return { ret: 0, data: data.subarray(0, size) };
  }
}
