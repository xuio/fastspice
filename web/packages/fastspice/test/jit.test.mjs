// The kernels the engine generates at run time (src/jit.ts, crates/fs-jit/src/wasm.rs): the compile
// file refuses what it must, and a run with generated kernels has the bytes of one without.
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { compileEngine, runInThread } from "../dist/index.js";
import { JitFile, jitTarget } from "../dist/jit.js";
import { DECKS, deckInput } from "../../../scripts/bench/decks.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../../..");
const dist = (n) => join(here, "../dist", n);

const memory = new WebAssembly.Memory({ initial: 1 });
const table = () => new WebAssembly.Table({ element: "anyfunc", initial: 3 });
// (module (import "e" "m" (memory 1)) (func (export "f0") (result i32) i32.const 7) (func (export "f1") (result i32) i32.const 8))
const TWO = new Uint8Array([
  0, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 1, 5, 1, 0x60, 0, 1, 0x7f, 2, 8, 1, 1, 0x65, 1, 0x6d, 2, 0, 1, 3, 3, 2, 0, 0,
  7, 11, 2, 2, 0x66, 0x30, 0, 0, 2, 0x66, 0x31, 0, 1, 10, 11, 2, 4, 0, 0x41, 7, 0x0b, 4, 0, 0x41, 8, 0x0b,
]);
/** Writes `parts` and reads the answer. */
function ask(fd, ...parts) {
  for (const p of parts) assert.equal(fd.fd_write(p).nwritten, p.length);
  const { data } = fd.fd_read(4);
  return new DataView(data.buffer, data.byteOffset).getInt32(0, true);
}

test("compile file: new table slots, never old ones; -1 for everything else", () => {
  const f = new JitFile();
  const fd = f.path_open().fd_obj;
  assert.equal(ask(fd, TWO), -1, "no engine yet");
  const t = table();
  f.target = jitTarget({ __indirect_function_table: t }, memory);
  assert.equal(ask(fd, TWO), 3);
  assert.equal(ask(fd, TWO.subarray(0, 20), TWO.subarray(20)), 5, "written in two parts");
  assert.deepEqual([3, 4, 5, 6].map((i) => t.get(i)()), [7, 8, 7, 8]);
  assert.equal(ask(fd), -1, "nothing written");
  assert.equal(ask(fd, TWO.subarray(0, 30)), -1, "half a module");
  assert.equal(ask(fd, new Uint8Array((4 << 20) + 1)), -1, "too large");
  assert.equal(ask(fd, TWO), 7, "still works after refusals");
  assert.equal(t.length, 9);
  while (ask(fd, TWO) !== -1) assert.ok(t.length < 200, "a limit on the number of modules");
});

test("compile file: engines without an exported table, and a page that forbids compiling", () => {
  assert.equal(jitTarget({}, memory), undefined);
  const f = new JitFile();
  f.target = { memory, table: table() };
  const { Module } = WebAssembly;
  WebAssembly.Module = class {
    constructor() {
      throw new WebAssembly.CompileError("violates the following Content Security Policy directive");
    }
  };
  try {
    assert.equal(ask(f.path_open().fd_obj, TWO), -1);
  } finally {
    WebAssembly.Module = Module;
  }
});

/** Type of every function of a module, and the type table (each type as hex of its bytes). */
function functionTypes(b) {
  let p = 8;
  const leb = () => {
    let r = 0, s = 0, x;
    do {
      x = b[p++];
      r += (x & 127) * 2 ** s;
      s += 7;
    } while (x & 128);
    return r;
  };
  const name = () => {
    const n = leb();
    p += n;
  };
  const types = [], fns = [];
  while (p < b.length) {
    const id = b[p++], len = leb(), end = p + len;
    if (id === 1) {
      for (let n = leb(); n > 0; n--) {
        assert.equal(b[p], 0x60, "only plain function types");
        const at = p++;
        for (const _ of [0, 1]) name();
        types.push(Buffer.from(b.subarray(at, p)).toString("hex"));
      }
    } else if (id === 2) {
      for (let n = leb(); n > 0; n--) {
        name();
        name();
        const kind = b[p++];
        if (kind === 0) fns.push(leb());
        else {
          assert.equal(kind, 2, "imports are functions and memory");
          const fl = b[p++];
          leb();
          if (fl & 1) leb();
        }
      }
    } else if (id === 3) for (let n = leb(); n > 0; n--) fns.push(leb());
    p = end;
  }
  return { types, fns };
}

const KERNEL = "600a" + "7f".repeat(7) + "7e7e7d" + "017f";
const EXPRESSION = "60047f7d7e7d017f";
for (const file of ["fastspice-relaxed.wasm", "fastspice-threads.wasm"]) {
  test(`${file}: no function of the engine has the type of the generated kernels`, { skip: !existsSync(dist(file)) }, () => {
    const { types, fns } = functionTypes(readFileSync(dist(file)));
    assert.ok(fns.length > 1000);
    for (const type of [KERNEL, EXPRESSION]) {
      const t = types.indexOf(type);
      assert.ok(t >= 0 && types.lastIndexOf(type) === t, "the engine calls through this type");
      assert.equal(fns.filter((f) => f === t).length, 0);
    }
  });
}

/** The .raw without its Date: header line. */
const body = (raw) => Buffer.from(raw).toString("latin1").replace(/D\0a\0t\0e\0:\0(?:[^\n]\0)*\n\0/, "");
const relaxed = dist("fastspice-relaxed.wasm");
test("runs with generated kernels: same bytes as interpreted, also in check mode", { skip: !existsSync(relaxed) }, async () => {
  const module = await compileEngine(readFileSync(relaxed));
  const deck = { ...DECKS.find((d) => d.name === "bjt_pll"), edit: [[".tran 0 20m 0", ".tran 0 50u 0"]] };
  const files = deckInput(repo, deck, readFileSync);
  const text = new TextDecoder().decode(files["bjt_pll.net"]);
  const run = async (env, ...args) => {
    const r = await runInThread(module, text, { deckName: "a.net", args: ["--stats", ...args], env });
    assert.equal(r.exitCode, 0, r.stderr);
    const stats = Object.entries(r.files).find(([n]) => /stats/.test(n));
    assert.ok(stats, `files: ${Object.keys(r.files)}`);
    return { raw: body(r.raw), s: JSON.parse(new TextDecoder().decode(stats[1])) };
  };
  const t1 = await run(["FASTSPICE_LU=t1"]);
  const t2 = await run(["FASTSPICE_LU=t2"]);
  const none = await run(["FASTSPICE_LU=t2", "FASTSPICE_WASM_JIT="]);
  // check mode compares every step with the reference tier and ends with exit code 5 if one differs
  const check = await run(["FASTSPICE_LU=t2"], "--mode", "check");
  assert.ok(check.s.lu_t2_iterations > 0);
  assert.equal(t1.s.lu_t2_iterations, 0);
  assert.ok(t2.s.lu_t2_iterations > 0 && t2.s.lu_jit_errors === 0, JSON.stringify(t2.s));
  assert.equal(none.s.lu_t2_iterations, 0);
  assert.ok(t1.raw.length > 1000);
  assert.ok([t2, none, check].every((r) => r.raw === t1.raw), "same .raw");
});

test("runs with generated expressions: same bytes as interpreted, also in check mode", { skip: !existsSync(relaxed) }, async () => {
  const module = await compileEngine(readFileSync(relaxed));
  const deck = { ...DECKS.find((d) => d.name === "expr_hh"), edit: [] };
  const text = new TextDecoder().decode(deckInput(repo, deck, readFileSync)["expr_hh.net"]);
  const { Module } = WebAssembly;
  const run = async (env, ...args) => {
    let modules = 0;
    WebAssembly.Module = class extends Module {
      constructor(code) {
        super(code);
        modules++;
      }
    };
    try {
      const r = await runInThread(module, text, { deckName: "a.net", args, env: ["FASTSPICE_LU=t1", ...env] });
      assert.equal(r.exitCode, 0, r.stderr);
      return { raw: body(r.raw), modules };
    } finally {
      WebAssembly.Module = Module;
    }
  };
  const vm = await run(["FS_EXPR_JIT=off"]);
  const sync = await run(["FS_EXPR_JIT=sync"]);
  const check = await run(["FS_EXPR_JIT=sync"], "--mode", "check");
  const none = await run(["FS_EXPR_JIT=sync", "FASTSPICE_WASM_JIT="]);
  assert.ok(vm.raw.length > 1000);
  assert.deepEqual([vm.modules, none.modules], [0, 0]);
  assert.ok(sync.modules > 0 && check.modules > 0, `${sync.modules} ${check.modules}`);
  assert.ok([sync, check, none].every((r) => r.raw === vm.raw), "same .raw");
});
