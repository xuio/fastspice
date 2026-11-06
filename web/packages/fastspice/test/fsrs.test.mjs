// FSRS-1 live stream (`onStream`, the incremental FsrsReader):
// - a stream captured from the native CLI (test/fixtures/four_l7.fsrs, `fastspice -b
//   tests/decks/meas/four_l7.net --raw-stream four_l7.fsrs`) and its native .raw
//   (four_l7.raw, same deck without --raw-stream): the reader fed in odd-sized chunks gives
//   the native .raw byte for byte and rows equal to parseRaw of it;
// - the wasm build streams the same rows and frames (row-block cuts are wall-clock timed), and a
//   streamed run's result (.raw rebuilt from the stream) equals a run without streaming.
//
//   npm run build && npm test

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { runCore } from "../dist/core.js";
import { FsrsReader, parseRaw, runInThread, StreamFormatError } from "../dist/index.js";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../../..");
const fixture = (n) => new Uint8Array(readFileSync(join(here, "fixtures", n)));
const nativeStream = fixture("four_l7.fsrs");
const nativeRaw = fixture("four_l7.raw");
const deck = readFileSync(join(repo, "tests/decks/meas/four_l7.net"), "utf8");
const module = await WebAssembly.compile(readFileSync(join(here, "../dist/fastspice.wasm")));

/** Bytes as latin1 text without the Date: header line and the version in the Command: line
 *  (UTF-16LE; the fixtures were captured at 1.0.0), for comparison. */
function withoutDate(bytes) {
  return Buffer.from(bytes)
    .toString("latin1")
    .replace(/D\0a\0t\0e\0:\0(?:[^\n]\0)*\n\0/, "")
    .replace(/(f\0a\0s\0t\0s\0p\0i\0c\0e\0 \0)(?:[0-9.]\0)+/, "$1");
}

function feed(bytes, sizes) {
  const r = new FsrsReader();
  const events = [];
  for (let o = 0, k = 0; o < bytes.length; k++) {
    const n = sizes[k % sizes.length];
    events.push(...r.push(bytes.subarray(o, o + n)));
    o += n;
  }
  return { r, events };
}

function assertSamePlot(live, final) {
  assert.equal(live.points, final.points);
  assert.deepEqual(live.variables, final.variables);
  assert.deepEqual(live.flags, final.flags);
  assert.deepEqual(
    live.steps.map((s) => [s.start, s.end]),
    final.steps.map((s) => [s.start, s.end]),
  );
  for (let v = 0; v < final.columns.length; v++) {
    assert.deepEqual(live.columns[v], final.columns[v], `column ${v}`);
    if (final.imag) assert.deepEqual(live.imag[v], final.imag[v], `imag ${v}`);
  }
}

test("native stream: chunked reader rebuilds the native .raw and its rows", () => {
  const final = parseRaw(nativeRaw).plots[0];
  for (const sizes of [[1], [7, 3, 1000], [nativeStream.length]]) {
    const { r, events } = feed(nativeStream, sizes);
    assert.ok(r.ended && !r.error);
    assert.equal(withoutDate(r.rawBytes()), withoutDate(nativeRaw));
    assertSamePlot(r.plot(), final);
    assert.equal(events[0].type, "head");
    assert.equal(events.at(-1).type, "end");
    const steps = events.filter((e) => e.type === "step");
    assert.equal(steps.length, final.steps.length);
    assert.equal(steps[0].label, "rl=1000");
    assert.equal(events.filter((e) => e.type === "rows").reduce((n, e) => n + e.count, 0), final.points);
  }
});

test("reader is loud: truncated, trailing bytes, corrupt magic", () => {
  const { r } = feed(nativeStream.subarray(0, nativeStream.length - 1), [4096]);
  assert.ok(!r.ended);
  assert.throws(() => r.finish(), StreamFormatError);
  assert.throws(() => r.rawBytes(), /TRUNCATED/);
  const ok = new FsrsReader();
  ok.push(nativeStream);
  assert.throws(() => ok.push(new Uint8Array([0])), /after the terminal frame/);
  const bad = nativeStream.slice();
  bad[0] = 0x58;
  assert.throws(() => new FsrsReader().push(bad), /not an FSRS stream/);
});

/** The decoded events without the row-block boundaries: the engine cuts a live block by wall
 *  clock (fs-out fsrs.rs BLOCK_WAIT/TICK), so where `rows` frames split differs from run to run
 *  and host to host; the rows themselves, the other frames and the .raw do not. */
function framesWithoutBlocks(events) {
  return events.filter((e) => e.type !== "rows");
}

test("wasm streams the native rows and frames (row-block cuts aside)", async () => {
  const native = feed(nativeStream, [nativeStream.length]);
  const rows = (ev) => ev.filter((e) => e.type === "rows").reduce((n, e) => n + e.count, 0);
  // stallMs: the consumer blocks once on its first chunk, as a slow or loaded host does; that
  // moves the clock-timed block cuts (measured: 2 -> 3 rows frames) but nothing else
  for (const stallMs of [0, 120]) {
    const parts = [];
    const sink = (b) => {
      const t = Date.now();
      while (parts.length === 0 && Date.now() - t < stallMs);
      parts.push(b);
    };
    const out = await runCore(module, { deckName: "four_l7.net", netlist: deck }, undefined, sink);
    assert.equal(out.exitCode, 0);
    assert.equal(out.files["four_l7.raw"], undefined); // the stream replaces the .raw
    assert.ok(parts.length > 1);
    const wasm = feed(Buffer.concat(parts), [Number.MAX_SAFE_INTEGER]);
    assert.ok(wasm.r.ended && !wasm.r.error);
    assert.deepEqual(framesWithoutBlocks(wasm.events), framesWithoutBlocks(native.events));
    assert.equal(rows(wasm.events), rows(native.events));
    assertSamePlot(wasm.r.plot(), native.r.plot());
    assert.equal(withoutDate(wasm.r.rawBytes()), withoutDate(nativeRaw), `stall ${stallMs} ms`);
  }
});

test("onStream: live rows, then a result equal to a run without streaming", async () => {
  let updates = 0;
  let lastRows = 0;
  const streamed = await runInThread(module, deck, {
    deckName: "four_l7.net",
    onStream: (u) => {
      updates++;
      assert.ok(u.reader.rows >= lastRows);
      lastRows = u.reader.rows;
    },
  });
  const plain = await runInThread(module, deck, { deckName: "four_l7.net" });
  assert.equal(streamed.exitCode, 0);
  assert.equal(plain.exitCode, 0);
  assert.ok(updates > 1);
  assert.equal(withoutDate(streamed.raw), withoutDate(plain.raw));
  assert.equal(withoutDate(streamed.raw), withoutDate(nativeRaw));
  assert.equal(lastRows, plain.waveform.points);
  assert.deepEqual(streamed.measAll, plain.measAll);
});
