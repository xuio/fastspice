import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { test } from "node:test";

import { runInThread } from "fastspice";
import { WARMUP_DECK } from "../src/warmup.ts";

const wasm = new URL("../../packages/fastspice/dist/fastspice.wasm", import.meta.url);

test("the warm-up deck runs clean and fast (exit 0, no raw, no warnings)", { skip: !existsSync(wasm) && "no dist/fastspice.wasm (npm run build)" }, async () => {
  const module = await WebAssembly.compile(readFileSync(wasm));
  const r = await runInThread(module, WARMUP_DECK, { deckName: "warmup.net", args: ["--no-raw"] });
  assert.equal(r.exitCode, 0, r.stderr);
  assert.equal(r.raw, null);
  assert.doesNotMatch(r.stdout + r.stderr, /warning|error/i);
  assert.ok((r.engineMs ?? 0) < 2000, `warm-up took ${r.engineMs} ms`);
});
