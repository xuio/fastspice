import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { analyzeInThread, runInThread, touchstoneFiles } from "fastspice";
import { experiments } from "../src/labs/catalog.ts";
import { eyeDeck, eyeOptions, loopDeck, matchingDeck } from "../src/labs/decks.ts";
import { impedance, response } from "../src/labs/charts.ts";

const module = await WebAssembly.compile(
  readFileSync(new URL("../../packages/fastspice/dist/fastspice.wasm", import.meta.url)),
);
const fixture = (path: string) => readFileSync(new URL("../../../" + path, import.meta.url), "utf8");
const defaults = (slug: string) =>
  Object.fromEntries(experiments.find((e) => e.path === slug)!.fields.map(([id, , v]) => [id, v]));

test("the eye lab simulates a single corner, with density and a real mask verdict", async () => {
  const bits = fixture("docs/examples/flows/bits.inc"),
    mask = fixture("docs/examples/flows/rx.mask");
  const files = { "link.ibs": fixture("tests/decks/ibis/link.ibs") };
  for (const drive of [0, 1]) {
    const settings = { ...defaults("eye-diagram"), drive };
    const deck = eyeDeck(settings, bits);
    assert.doesNotMatch(deck, /\.step/);
    const r = await runInThread(module, deck, { files });
    assert.equal(r.exitCode, 0, r.stderr);
    const report = await analyzeInThread(module, r.raw!, "eye", eyeOptions(settings, mask));
    const signal = report.runs[0].signals[0];
    assert.equal(signal.status, "ok", signal.error ?? "");
    assert.equal(signal.mask?.pass, drive === 0);
    assert.equal(signal.grid?.values?.length, 500 * 220);
    assert.ok(signal.jitter_pkpk! > 0);
    assert.ok(signal.opening.width! > 0);
    if (drive === 0) {
      assert.ok(Math.abs(signal.opening.height! - 0.411) < 0.005);
      assert.ok(Math.abs(signal.opening.width! * 1e12 - 587) < 2);
    }
  }
  const changed = { ...defaults("eye-diagram"), rate: 3.2, term: 2, eq: 3 };
  assert.match(eyeDeck(changed, bits), /0\.3n 1 0\.325n 0/);
  assert.match(eyeDeck(changed, bits), /Rt b1 mid 50/);
  assert.equal(eyeOptions(changed, mask).ctle?.peaking, 3);
});

test("matching network gives passive scattering parameters and a reusable Touchstone file", async () => {
  const settings = defaults("s-parameters");
  assert.throws(() => matchingDeck({ ...settings, end: settings.start }));
  const r = await runInThread(module, matchingDeck(settings));
  assert.equal(r.exitCode, 0, r.stderr);
  const a = response(r.waveform!, "S11(V1)"),
    b = response(r.waveform!, "s21(v1)");
  assert.ok(a.length >= 200);
  assert.ok(a.every((p, i) => 10 ** (p.db / 10) + 10 ** (b[i].db / 10) < 1.001));
  assert.match(impedance({ ...a[0], re: 0, im: 0 }), /^50.0 /);
  const file = touchstoneFiles(r.waveform!, r.log, "matched")[0];
  assert.equal(file.name, "matched.s2p");
  const second = await runInThread(module, matchingDeck(settings, true), { files: { "network.s2p": file.text() } });
  assert.equal(second.exitCode, 0, second.stderr);
  assert.notEqual(response(second.waveform!, "s21(v1)").at(-1)?.db, b.at(-1)?.db);
});

test("loop lab reads margins from the probe and reflects a stricter threshold", async () => {
  const settings = defaults("loop-stability");
  const r = await runInThread(module, loopDeck(settings));
  assert.equal(r.exitCode, 0, r.stderr);
  const gain = response(r.waveform!, "loopgain(vp)");
  assert.ok(gain[0].db > 0 && gain.at(-1)!.db < 0);
  const result = async (minPm: number) =>
    (await analyzeInThread(module, r.raw!, "stability", { signals: [], minPm })).runs[0];
  const normal = await result(settings.minimum);
  assert.equal(normal.status, "ok", normal.error ?? "");
  assert.ok(normal.loop!.phase_margin! > settings.minimum);
  assert.ok(normal.closed_loop!.bw_freq! > 0);
  assert.equal(normal.pass, true);
  assert.equal((await result(90)).pass, false);
});
