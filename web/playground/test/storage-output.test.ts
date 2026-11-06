// safe storage (A3), project persistence (C5/D2), .meas units (C3), output batching (B4)
import assert from "node:assert/strict";
import { test } from "node:test";
import { storeGet, storeRemove, storeSet } from "../src/storage.ts";
import { capFiles, ProjectStore, validProject, type ProjectBackend, type SavedProject } from "../src/persist.ts";
import { exprUnit, fmtMeas, measUnits } from "../src/measunits.ts";
import { OutputBuffer } from "../src/outbuf.ts";

function withStorage(value: unknown, f: () => void): void {
  const d = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", { configurable: true, ...(typeof value === "function" ? { get: value as () => unknown } : { value }) });
  try {
    f();
  } finally {
    if (d) Object.defineProperty(globalThis, "localStorage", d);
    else delete (globalThis as { localStorage?: unknown }).localStorage;
  }
}

test("storage: works when available", () => {
  const m = new Map<string, string>();
  const fake = { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) };
  withStorage(fake, () => {
    assert.equal(storeGet("a"), null);
    assert.equal(storeSet("a", "1"), true);
    assert.equal(storeGet("a"), "1");
    storeRemove("a");
    assert.equal(storeGet("a"), null);
  });
});

test("storage: blocked getter, throwing methods, quota and missing storage never throw", () => {
  withStorage(() => {
    throw new DOMException("denied", "SecurityError");
  }, () => {
    assert.equal(storeGet("a"), null);
    assert.equal(storeSet("a", "1"), false);
    storeRemove("a");
  });
  const boom = () => {
    throw new DOMException("quota", "QuotaExceededError");
  };
  withStorage({ getItem: boom, setItem: boom, removeItem: boom }, () => {
    assert.equal(storeGet("a"), null);
    assert.equal(storeSet("a", "x".repeat(10)), false);
    storeRemove("a");
  });
  withStorage(undefined, () => {
    assert.equal(storeGet("a"), null);
    assert.equal(storeSet("a", "1"), false);
  });
});

const bytes = (n: number) => new Uint8Array(n);

test("persist: capFiles keeps files in order under the cap, skips the ones that do not fit", () => {
  const r = capFiles([["a.lib", bytes(60)], ["big.lib", bytes(50)], ["c.inc", bytes(40)]], 100);
  assert.deepEqual(r.kept.map((f) => f.name), ["a.lib", "c.inc"]);
  assert.deepEqual(r.dropped, ["big.lib"]);
  assert.deepEqual(capFiles([], 100), { kept: [], dropped: [] });
});

test("persist: validProject rejects foreign shapes and filters bad files", () => {
  assert.equal(validProject(null), null);
  assert.equal(validProject({ v: 2, deckName: "d", files: [] }), null);
  assert.equal(validProject({ v: 1, deckName: 3, files: [] }), null);
  assert.equal(validProject({ v: 1, deckName: "d", netlist: 5, files: [] }), null);
  const p = validProject({ v: 1, deckName: "d.net", netlist: "x", files: [{ name: "m.lib", bytes: bytes(2) }, { name: "", bytes: bytes(1) }, { name: "s", bytes: "no" }] });
  assert.deepEqual(p?.files.map((f) => f.name), ["m.lib"]);
  assert.equal(p?.netlist, "x");
});

function fakeBackend(fail = false): ProjectBackend & { stored: unknown; puts: number } {
  const b = {
    stored: undefined as unknown,
    puts: 0,
    get: async () => b.stored,
    put: async (p: SavedProject) => {
      b.puts++;
      if (fail) throw new DOMException("quota", "QuotaExceededError");
      b.stored = structuredClone(p);
    },
  };
  return b;
}

test("persist: the store saves the latest snapshot together with the files and loads it back", async () => {
  const be = fakeBackend();
  const files = new Map<string, Uint8Array>([["m.lib", Uint8Array.of(1, 2, 3)]]);
  let netlist: string | null = "* deck\n.include m.lib\n";
  const saved: (string[] | null)[] = [];
  const st = new ProjectStore(be, () => ({ netlist, deckName: "amp.net", files }), (d) => saved.push(d), 5);
  st.schedule();
  netlist = "* edited\n.include m.lib\n";
  st.schedule(); // coalesced: one put with the latest state
  await new Promise((r) => setTimeout(r, 30));
  await st.saveNow();
  const p = await load(st);
  assert.equal(p?.netlist, "* edited\n.include m.lib\n");
  assert.equal(p?.deckName, "amp.net");
  assert.deepEqual([...p!.files[0].bytes], [1, 2, 3]);
  assert.equal(be.puts, 2);
  assert.deepEqual(saved, [[], []]);
});

test("persist: a failing or missing backend reports and never throws", async () => {
  const saved: (string[] | null)[] = [];
  const st = new ProjectStore(fakeBackend(true), () => ({ netlist: null, deckName: "d", files: [] }), (d) => saved.push(d));
  await st.saveNow();
  assert.deepEqual(saved, [null]);
  const none = new ProjectStore(null, () => ({ netlist: null, deckName: "d", files: [] }));
  assert.equal(none.available, false);
  assert.equal(await load(none), null);
  await none.saveNow();
  const broken: ProjectBackend = { get: async () => { throw new Error("x"); }, put: async () => {} };
  assert.equal(await load(new ProjectStore(broken, () => ({ netlist: null, deckName: "d", files: [] }))), null);
});

const load = (st: ProjectStore) => new Promise<SavedProject | null>((r) => void st.restore(r));

test("persist: a save requested before the restore ran keeps the stored files", async () => {
  const be = fakeBackend();
  be.stored = { v: 1, netlist: "x", deckName: "d.net", files: [{ name: "m.lib", bytes: Uint8Array.of(7) }] };
  const files = new Map<string, Uint8Array>();
  const st = new ProjectStore(be, () => ({ netlist: "x", deckName: "d.net", files }));
  const restored = st.restore((p) => p?.files.forEach((f) => files.set(f.name, f.bytes)));
  const save = st.saveNow(); // e.g. a keystroke right after start-up
  await Promise.all([restored, save]);
  assert.deepEqual((be.stored as SavedProject).files.map((f) => f.name), ["m.lib"]);
});

test("meas units: quantity decides the unit", () => {
  assert.equal(exprUnit("V(out)", "tran"), "V");
  assert.equal(exprUnit("abs(I(Lm))", "tran"), "A");
  assert.equal(exprUnit("Ic(Q1)", "dc"), "A");
  assert.equal(exprUnit("V(a)-V(b)", "tran"), "V");
  assert.equal(exprUnit("V(a)*I(R1)", "tran"), "W");
  assert.equal(exprUnit("V(in)/I(V1)", "ac"), "Ω");
  assert.equal(exprUnit("db(V(out))", "ac"), "dB");
  assert.equal(exprUnit("ph(V(out))", "ac"), "°");
  assert.equal(exprUnit("mag(V(out))", "ac"), "V");
  assert.equal(exprUnit("V(onoise)", "noise"), "V/√Hz");
  assert.equal(exprUnit("V(a)*V(b)", "tran"), "");
  assert.equal(exprUnit("2*V(a)", "tran"), "");
});

test("meas units: from the deck's directives", () => {
  const deck = [
    "* test",
    ".tran 1m",
    ".meas tran tper TRIG V(c4) VAL=0.5 RISE=10",
    "+ TARG V(c4) VAL=0.5 RISE=20",
    ".meas tran Vout_avg AVG V(out) FROM=60m TO=100m",
    ".meas tran I_pk MAX abs(I(Lm))",
    ".meas tran q INTEG I(C1) FROM 0 TO 1m",
    ".meas tran sr DERIV V(out) AT 1m",
    ".meas tran t50 WHEN V(out)=2.5",
    ".meas tran v1 FIND V(out) AT 1m ; comment",
    ".meas tran p AVG V(a)*I(R1)",
    ".meas tran freq PARAM 10/tper",
    ".measure f3 MAX V(x)",
    "* .meas tran gone MAX V(x)",
  ].join("\n");
  const u = measUnits(deck);
  assert.equal(u.get("tper"), "s");
  assert.equal(u.get("vout_avg"), "V");
  assert.equal(u.get("i_pk"), "A");
  assert.equal(u.get("q"), "A·s");
  assert.equal(u.get("sr"), "V/s");
  assert.equal(u.get("t50"), "s");
  assert.equal(u.get("v1"), "V");
  assert.equal(u.get("p"), "W");
  assert.equal(u.has("freq"), false);
  assert.equal(u.get("f3"), "V"); // no analysis named: the deck's only one
  assert.equal(u.has("gone"), false);
  const ac = measUnits(".ac dec 10 1 1meg\n.meas AC f3db WHEN mag(V(out))=0.7071 FALL=1\n.meas AC db1 FIND db(V(out)) AT 1.5k");
  assert.equal(ac.get("f3db"), "Hz");
  assert.equal(ac.get("db1"), "dB");
  const nz = measUnits(".noise V(out) V1 dec 10 1 100k\n.meas NOISE vno INTEG V(onoise) FROM 20 TO 20k\n.meas NOISE en FIND V(inoise) AT 1k");
  assert.equal(nz.get("vno"), "V");
  assert.equal(nz.get("en"), "V/√Hz");
  const dc = measUnits(".dc V1 0 5 0.1\n.meas DC vth WHEN V(out)=2.5\n.meas DC iq FIND I(Vdd) AT 5");
  assert.equal(dc.get("vth"), "V");
  assert.equal(dc.get("iq"), "A");
});

test("meas units: SI formatting", () => {
  assert.equal(fmtMeas(5.26586e-9, "s"), "5.26586 ns");
  assert.equal(fmtMeas(0.0125, "V"), "12.5 mV");
  assert.equal(fmtMeas(-1.5e-6, "A"), "-1.5 µA");
  assert.equal(fmtMeas(1234.5678, "Hz"), "1.23457 kHz");
  assert.equal(fmtMeas(0.9999996, "V"), "1 V");
  assert.equal(fmtMeas(999.9996e-3, "s"), "1 s");
  assert.equal(fmtMeas(0, "V"), "0 V");
  assert.equal(fmtMeas(-3.0103, "dB"), "-3.0103 dB");
  assert.equal(fmtMeas(-45.00001, "°"), "-45°");
  assert.equal(fmtMeas(25, "°C"), "25 °C");
  assert.equal(fmtMeas(5.265860e-9), "5.26586e-9");
  assert.equal(fmtMeas(2.5), "2.5");
  assert.equal(fmtMeas(null, "V"), "failed");
  assert.equal(fmtMeas(Infinity, "V"), "Infinity");
});

test("output buffer: one append per frame, flush and discard", () => {
  const out: string[] = [];
  const frames: (() => void)[] = [];
  const b = new OutputBuffer({ append: (t) => out.push(t) }, (f) => frames.push(f));
  b.push("a");
  b.push("b");
  b.push("");
  assert.equal(frames.length, 1);
  assert.deepEqual(out, []);
  frames.shift()!();
  assert.deepEqual(out, ["ab"]);
  b.push("c");
  b.flush();
  assert.deepEqual(out, ["ab", "c"]);
  frames.shift()!(); // the scheduled frame finds nothing left
  b.push("d");
  b.discard();
  frames.shift()!();
  assert.deepEqual(out, ["ab", "c"]);
});
