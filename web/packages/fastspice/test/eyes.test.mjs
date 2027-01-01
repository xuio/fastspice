// The eye of a data link (`link`, user guide 5.14) and the memory interface test (`ddr`, 5.13) through
// the package API, in all three modules: resistors against the divider worked out by hand, the example
// plans of the guide, what is refused, and the page API from the package's worker. An engine built from
// the public source refuses both by name.
//   FASTSPICE_ENGINE=release    they must be there (Pages, release checks)
//   FASTSPICE_NATIVE=<program>  the same reports as the native program of the release

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { Worker } from "node:worker_threads";

import {
  CancelledError,
  compileEngine,
  ddrDeckInThread,
  ddrInThread,
  engineOn,
  linkDeckInThread,
  linkInThread,
  linkRunsInThread,
  runInThread,
  StudyError,
} from "../dist/index.js";

const release = process.env.FASTSPICE_ENGINE === "release";
const native = process.env.FASTSPICE_NATIVE ? resolve(process.env.FASTSPICE_NATIVE) : null;
const examples = fileURLToPath(new URL("../../../../docs/examples", import.meta.url));
const read = (...p) => readFileSync(join(examples, ...p), "utf8");
const near = (is, want, part) => assert.ok(Math.abs(is - want) <= part * want, `${is} and not ${want}`);

// 50 ohm into 50 ohm: the half of 0.8 V arrives
const HALF = { "half.cir": "* half\nV1 s 0 0\nR1 s a 50\nR2 a 0 50\n.end\n" };
const half = {
  deck: "half.cir",
  rate: 1e9,
  line: { rx: { source: "V1", at: "V(a)" } },
  transmitter: { high: 0.8 },
  receiver: { sample: "trained", level: "trained" },
  limit: { height: "0.3" },
};
// a matched attenuator of 6.02 dB behind the 50 ohm of the sender: a quarter arrives
const pad = Array.from({ length: 41 }, (_, k) => `${k * 0.5} 0 0 0.5 0 0.5 0 0 0`).join("\n");
const PAD = { "pad.s2p": `# GHz S RI R 50\n${pad}\n` };
const { deck: _, line: __, ...rest } = half;
const channel = { ...rest, channel: { file: "pad.s2p", through: ["1 > 2"] }, limit: { height: 0.1 } };

// 40 ohm from a supply of 1.2 V behind 2 ohm into 60 ohm
const LINE = {
  "line.cir": `* one line and its supply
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
`,
};
const line = {
  deck: "line.cir",
  rate: 1e9,
  settle: "2n",
  bits: 127,
  supply: { v: { voltage: 1.2, power: ["vdd"] } },
  strobe: { s: { write: { source: "Vs", inverse: "Vsn", at: "V(s,sn)" } } },
  line: { dq: { write: { source: "V0", at: "V(d)" } } },
  test: { write: { level: 0.35, sample: 0 } },
  limit: { height: 0.1 },
  pattern: { use: ["prbs", "bursts"], bursts: [4] },
};

// link.toml of the guide
const LINK = { "link.cir": read("link", "link.cir") };
const link = {
  deck: "link.cir",
  rate: 16e9,
  line: { rx: { source: "V1", inverse: "V2", at: "V(r1,r2)" } },
  neighbour: { beside: { source: "V3", inverse: "V4" } },
  transmitter: { low: 0, high: 0.8, edge: "12p", taps: [-0.05, 0.8, -0.15], jitter: "0.3p" },
  receiver: {
    ctle: { zero: 1e9, poles: [4e9, 10e9], gain: -3 },
    dfe: ["15m", "8m"],
    sample: "trained",
    level: "trained",
    noise: "6m",
    jitter: "0.4p",
  },
  limit: { errors: 1e-12, height: "20m" },
  condition: { crx: ["0.3p", "0.6p"] },
};
// memory.toml of the guide, of its cases those of one corner, one direction and two patterns
const MEMORY = { "memory.cir": read("ddr", "memory.cir"), "parts.ibs": read("ddr", "parts.ibs") };
const memory = {
  deck: "memory.cir",
  rate: 2400e6,
  settle: "20n",
  supply: { vddq: { voltage: "{vddq}", power: ["vddc", "vddm"], ground: ["vssc", "vssm"], max_noise: "160m" } },
  strobe: { dqs: { write: { source: "Vwt", inverse: "Vwc", at: "V(xmt.die,xmc.die)" } } },
  line: Object.fromEntries(Array.from({ length: 8 }, (_, k) => [`dq${k}`, { write: { source: `Vw${k}`, at: `V(xm${k}.die,vssm)` } }])),
  test: { write: { values: { wr: 1 }, launch: 0.5, sample: "trained", level: "trained" } },
  limit: { mask: { width: 0.32, height: "208m" }, setup: "60p", hold: "60p" },
  pattern: { use: ["together", "bursts"], bursts: [2] },
  condition: { corner: [1] },
};

/** The report of the native program; `toml`: a plan file instead of the object. */
function byNative(command, plan, files, more = []) {
  const dir = mkdtempSync(join(tmpdir(), "fs-eyes-"));
  try {
    for (const [n, t] of Object.entries(files)) writeFileSync(join(dir, n), t);
    const name = typeof plan === "string" ? "a.toml" : "a.json";
    writeFileSync(join(dir, name), typeof plan === "string" ? plan : JSON.stringify(plan));
    const n = spawnSync(native, [command, name, "--no-ltspice-lib", "--json", ...more], { cwd: dir, encoding: "utf8" });
    return JSON.parse(n.stdout || assert.fail(n.stderr));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

const is = (code, what) => (e) => e instanceof StudyError && e.exitCode === code && what.test(e.message);

for (const name of ["fastspice", "fastspice-relaxed", "fastspice-threads"]) {
  const file = new URL(`../dist/${name}.wasm`, import.meta.url);
  const there = release || existsSync(file);
  const module = there ? await compileEngine(readFileSync(file)) : undefined;
  const skip = !there && `no ${name}.wasm`;

  // true: an engine of the public source, which has said so
  const refused = async (call, what) => {
    if (release) return false;
    try {
      await call();
      return false;
    } catch (e) {
      if (e.exitCode !== 6) throw e;
      assert.ok(is(6, new RegExp(`this source build does not contain the ${what}`))(e), String(e));
      return true;
    }
  };

  test(`${name}.wasm: link`, { skip }, async () => {
    if (await refused(() => linkInThread(module, half, { files: HALF }), "eye of a data link")) return;
    const r = await linkInThread(module, half, { files: HALF, html: true });
    assert.deepEqual([r.ok, r.word, r.failed.length, r.report.format], [true, "PASS", 0, "fastspice-link-1"]);
    near(r.eyes[0].height, 0.4, 1e-6);
    near(r.eyes[0].middle, 0.2, 1e-6);
    assert.equal(r.eyes[0].error_ratio, null); // no noise given
    assert.match(r.html, /<svg/);
    const bad = await linkInThread(module, { ...half, limit: { height: 0.5 } }, { files: HALF });
    assert.deepEqual([bad.ok, bad.word, bad.failed.length], [false, "FAIL", 1]);
    const s = await linkInThread(module, channel, { files: PAD });
    near(s.eyes[0].height, 0.2, 1e-3);

    const e = await linkInThread(module, link, { files: LINK });
    assert.deepEqual([e.word, e.eyes.length], ["PASS", 2]);
    if (native) {
      assert.deepEqual(e.report, byNative("link", read("link", "link.toml"), LINK));
      assert.deepEqual(s.report, byNative("link", channel, PAD));
    }

    const runs = await linkRunsInThread(module, half, { files: HALF });
    assert.equal(runs[0], "step on rx");
    const deck = await linkDeckInThread(module, half, 0, { files: HALF });
    const run = await runInThread(module, deck, { files: HALF });
    assert.equal(run.exitCode, 0, run.stderr);
    await assert.rejects(linkDeckInThread(module, half, 99, { files: HALF }), is(2, /there is no run 99/));

    const model = { ami: "a.ami", program: "a.so" };
    const foreign = { ...half, transmitter: { high: 0.8, model } };
    await assert.rejects(linkInThread(module, foreign, { files: HALF }), is(2, /which a browser cannot run/));
    await assert.rejects(linkInThread(module, half, { files: {} }), is(4, /deck not found/));
  });

  test(`${name}.wasm: ddr`, { skip }, async () => {
    if (await refused(() => ddrInThread(module, line, { files: LINE }), "memory interface test")) return;
    const r = await ddrInThread(module, line, { files: LINE, html: true });
    assert.deepEqual([r.ok, r.word, r.failed.length, r.report.format], [true, "PASS", 0, "fastspice-ddr-1"]);
    const height = r.lines[0].worst.find((w) => w.name === "height");
    near(height.real, (1.2 * 60) / 102, 1e-5);
    near(height.ideal, 0.72, 1e-5);
    near(height.supply_costs, 0.72 - 72 / 102, 1e-3);
    near(r.supplies[0].noise, 1.2 - (1.2 * 100) / 102, 1e-3);
    assert.match(r.html, /<svg/);
    // two patterns with both supplies
    assert.deepEqual(r.runs.map((x) => x.run), [0, 1, 2, 3]);
    const deck = await ddrDeckInThread(module, line, height.run, { files: LINE }, r.journal);
    assert.equal(await ddrDeckInThread(module, line, height.run, { files: LINE }), deck);
    const run = await runInThread(module, deck, { files: LINE });
    assert.equal(run.exitCode, 0, run.stderr);

    const strict = { ...line, limit: { height: 0.71 } };
    const bad = await ddrInThread(module, strict, { files: LINE, tune: r });
    assert.deepEqual([bad.ok, bad.failed.length, bad.report.tune.done, bad.report.tune.sorted], [false, 1, 1, true]);
    assert.deepEqual([bad.journal, bad.runs], [r.journal, []]);

    const files = MEMORY;
    const e = await ddrInThread(module, memory, { files, only: "write" });
    assert.equal(e.lines.length, 8);
    const guess = { ...line, errors: { ratio: 1e-6, noise: "10m", jitter: "1p", bits: 10000 } };
    const w = await ddrInThread(module, guess, { files: LINE });
    assert.deepEqual([w.errors.length, w.errors[0].wrong], [1, 0]);
    if (native) {
      assert.deepEqual(e.report, byNative("ddr", memory, files));
      assert.deepEqual(w.report, byNative("ddr", guess, LINE));
    }
    await assert.rejects(ddrInThread(module, { ...line, rat: 1 }, { files: LINE }), is(2, /did you mean rate/));
  });
}

const WORKER = `
  const { parentPort, workerData } = require("node:worker_threads");
  globalThis.postMessage = (m, t) => parentPort.postMessage(m, t);
  const early = [];
  parentPort.on("message", (data) => (globalThis.onmessage ? globalThis.onmessage({ data }) : early.push(data)));
  import(workerData).then(() => early.forEach((data) => globalThis.onmessage({ data })));
`;
function spawn() {
  const w = new Worker(WORKER, { eval: true, workerData: new URL("../dist/worker.js", import.meta.url).href });
  w.unref();
  const like = { onmessage: null, onerror: null, onmessageerror: null, postMessage: (m, t) => w.postMessage(m, t), terminate: () => void w.terminate() };
  w.on("message", (data) => like.onmessage?.({ data }));
  w.on("error", (e) => like.onerror?.({ message: String(e) }));
  return like;
}

test("Fastspice.link and Fastspice.ddr: the same from the package's worker, and a run can be stopped", async (t) => {
  const module = await compileEngine(readFileSync(new URL("../dist/fastspice.wasm", import.meta.url)));
  const fs = engineOn(module, "plain", 1, 4, spawn);
  try {
    let r;
    try {
      r = await fs.link(half, { files: HALF });
    } catch (e) {
      if (!release && e.exitCode === 6) return t.skip("an engine of the public source");
      throw e;
    }
    assert.deepEqual(r, await linkInThread(module, half, { files: HALF }));
    assert.equal((await fs.linkRuns(half, { files: HALF }))[0], "step on rx");
    assert.match(await fs.linkDeck(half, 0, { files: HALF }), /^V1 /im);
    const d = await fs.ddr(line, { files: LINE });
    assert.deepEqual(d, await ddrInThread(module, line, { files: LINE }));
    assert.match(await fs.ddrDeck(line, 0, { files: LINE }, d.journal), /^V0 /im);

    const stop = new AbortController();
    const long = fs.ddr(memory, { files: MEMORY }, stop.signal);
    setTimeout(() => stop.abort(), 200);
    await assert.rejects(long, (e) => e instanceof CancelledError);
  } finally {
    fs.dispose();
  }
});
