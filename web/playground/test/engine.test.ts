import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";

import { compileEngine, runInThread } from "fastspice";

// The built site carries the modules of the package unchanged and runs from them.
const assets = new URL("../dist/assets/", import.meta.url);
const release = process.env.FASTSPICE_ENGINE === "release";

for (const name of ["fastspice", "fastspice-relaxed", "fastspice-threads"]) {
  test(`dist/ has ${name}.wasm of the package and runs it`, { skip: !release && !existsSync(assets) && "no dist/ (npm run build)" }, async () => {
    const [file, ...more] = readdirSync(assets).filter((f) => f.replace(/-[\w-]{8}\.wasm$/, "") === name);
    assert.ok(file && !more.length, `one ${name}.wasm: ${[file, ...more]}`);
    const bytes = readFileSync(new URL(file, assets));
    assert.ok(bytes.equals(readFileSync(new URL(`../../packages/fastspice/dist/${name}.wasm`, import.meta.url))));
    const deck = "* core\nV1 a 0 SINE(0 1 50)\nR1 a b 1\nL1 b 0 Hc=16 Bs=.44 Br=.1 A=25u Lm=20m N=100\n.tran 0 40m 0 20u\n.meas tran ipk MAX I(L1)\n.end\n";
    const engine = await compileEngine(bytes);
    const sheet = readFileSync(new URL("../dist/guides/step.asc", import.meta.url), "utf8");
    const step = await runInThread(engine, sheet, { deckName: "step.asc" });
    assert.equal(step.exitCode, 0, step.stderr);
    assert.ok(Math.abs(step.meas.vout - 0.632108) < 1e-5);
    const r = await runInThread(engine, deck, { deckName: "core.net" });
    // user guide 4.2: an engine built from the public source refuses this coil by name
    if (!release && r.exitCode === 3) assert.match(r.stdout + r.stderr, /lt:elem:L:core/);
    else assert.ok(r.exitCode === 0 && r.meas.ipk > 0.9 && r.meas.ipk < 1, r.stderr);
  });
}
