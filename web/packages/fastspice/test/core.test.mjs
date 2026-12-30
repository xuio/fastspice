// The coil on a magnetic core with hysteresis (user guide 4.2) and the memory interface test `ddr` (5.13) in all
// three modules: the engine of a release has them, one built from the public source refuses them by name.
//   FASTSPICE_ENGINE=release    they must be there (Pages, release checks)
//   FASTSPICE_NATIVE=<program>  the same .raw and .meas as the native program of the release

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { runCore } from "../dist/core.js";
import { compileEngine, decodeText, parseMeas, parseRaw, runInThread } from "../dist/index.js";
import { memoryLimits } from "../dist/threads.js";

// the transformer of the guide, switched on where the mains voltage is zero
const DECK = `* inrush current of a mains transformer
V1 mains 0 SINE(0 325 50)
R1 mains a 4
L1 a 0 Hc=40 Bs=1.7 Br=1.1 A=1.2m Lm=250m N=600
E1 s 0 a 0 0.1
V2 s sec 0
F1 a 0 V2 0.1
R2 sec 0 20
.tran 0 1 0 100u
.meas tran first MAX I(L1) FROM 0 TO 20m
.meas tran late MAX I(L1) FROM 980m TO 1
.end
`;
// one line and its supply, 127 bits
const LINE = `* one line and its supply
Vreg reg 0 1.2
Rv reg vdd 2
V0 a 0 0
Su vdd d a 0 up
Sd d 0 0 a dn
R0 d 0 60
Vs s 0 0
Vsn sn 0 0
Rs s sn 1k
.model up SW(Ron=40 Roff=1g Vt=0.5 Vh=-0.3)
.model dn SW(Ron=40 Roff=1g Vt=-0.5 Vh=-0.3)
.tran 0 1n
.end
`;
const PLAN = JSON.stringify({
  deck: "line.cir",
  rate: 1e9,
  settle: "2n",
  bits: 127,
  supply: { v: { voltage: 1.2, power: ["vdd"] } },
  strobe: { s: { write: { source: "Vs", inverse: "Vsn", at: "V(s,sn)" } } },
  line: { dq: { write: { source: "V0", at: "V(d)" } } },
  test: { write: { level: 0.35, sample: 0 } },
  limit: { height: 0.1 },
  pattern: { use: ["prbs"] },
});
const release = process.env.FASTSPICE_ENGINE === "release";
const native = process.env.FASTSPICE_NATIVE;

for (const name of ["fastspice", "fastspice-relaxed", "fastspice-threads"]) {
  const file = new URL(`../dist/${name}.wasm`, import.meta.url);
  test(`${name}.wasm: coil on a magnetic core`, { skip: !release && !existsSync(file) && `no ${name}.wasm` }, async () => {
    const r = await runInThread(await compileEngine(readFileSync(file)), DECK, { deckName: "inrush.net" });
    if (!release && r.exitCode === 3) {
      assert.match(r.stdout + r.stderr, /lt:elem:L:core/);
      return;
    }
    assert.equal(r.exitCode, 0, r.stderr);
    assert.ok(Math.abs(r.meas.first - 66) < 1, `inrush ${r.meas.first} A`);
    assert.ok(r.meas.late > 0.05 && r.meas.late < 0.2, `after a second ${r.meas.late} A`);
    if (!native) return;
    const dir = mkdtempSync(join(tmpdir(), "fs-core-"));
    writeFileSync(join(dir, "inrush.net"), DECK);
    assert.equal(spawnSync(native, ["-b", join(dir, "inrush.net"), "--no-ltspice-lib"]).status, 0);
    assert.deepEqual(r.measAll, parseMeas(decodeText(readFileSync(join(dir, "inrush.log")))));
    const n = parseRaw(readFileSync(join(dir, "inrush.raw"))).plots[0];
    assert.deepEqual(r.waveform.variables, n.variables);
    assert.deepEqual(r.waveform.columns, n.columns);
  });
  test(`${name}.wasm: memory interface test`, { skip: !release && !existsSync(file) && `no ${name}.wasm` }, async () => {
    const m = await compileEngine(readFileSync(file));
    const memory = memoryLimits(m);
    const ddr = (plan) =>
      runCore(m, {
        deckName: "x.net",
        netlist: "",
        files: { "line.cir": LINE, "plan.json": plan },
        argv: ["ddr", "/work/plan.json", "--no-ltspice-lib"],
        ...(memory && { memory, threads: 1 }),
      });
    const r = await ddr(PLAN);
    if (!release && r.exitCode === 6) {
      assert.match(r.stdout + r.stderr, /this source build does not contain the memory interface test/);
      return;
    }
    assert.equal(r.exitCode, 0, r.stderr);
    assert.match(r.stdout, /^PASS/);
    // it knows the table [errors], and says what is missing in an empty one
    const e = await ddr('{ "errors": {} }');
    assert.equal(e.exitCode, 2, e.stderr);
    assert.match(e.stdout + e.stderr, /\[errors\]: /);
  });
}
