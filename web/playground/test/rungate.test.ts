import assert from "node:assert/strict";
import { test } from "node:test";
import { RunGate, type GateState } from "../src/rungate.ts";

function gate() {
  let runs = 0;
  const states: GateState[] = [];
  const g = new RunGate(
    () => runs++,
    (s) => states.push(s),
  );
  return { g, states, runs: () => runs };
}

test("a Run before the engine is ready is queued and starts once when ready", () => {
  const { g, states, runs } = gate();
  assert.equal(g.request(), "queued");
  assert.equal(g.request(), "queued"); // a double click keeps ONE queued run
  assert.equal(runs(), 0);
  g.ready();
  assert.equal(runs(), 1);
  assert.deepEqual(states, ["queued", "ready"]);
  assert.equal(g.request(), "started");
  assert.equal(runs(), 2);
});

test("no request before ready: ready starts nothing", () => {
  const { g, runs } = gate();
  g.ready();
  assert.equal(runs(), 0);
  assert.equal(g.state, "ready");
});

test("Esc cancels the queued run; failure drops it and reports", () => {
  const a = gate();
  a.g.request();
  assert.equal(a.g.cancel(), true);
  assert.equal(a.g.cancel(), false);
  a.g.ready();
  assert.equal(a.runs(), 0);
  const b = gate();
  b.g.request();
  b.g.failed();
  assert.equal(b.g.state, "failed");
  assert.equal(b.g.request(), "failed");
  assert.equal(b.runs(), 0);
  assert.deepEqual(b.states, ["queued", "failed"]);
});
