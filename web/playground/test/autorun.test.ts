import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { type AutoRunCandidate, LONG_GROUP, type PageState, quickExample, startupAction } from "../src/autorun.ts";

const EX: AutoRunCandidate[] = [
  { id: "crystal", group: "Showcase", text: "* crystal\n.tran 1m\n.end\n" },
  { id: "ring", group: "Mixed-signal", text: "* ring\n.end\n", slow: true },
  { id: "pll", group: LONG_GROUP, text: "* pll\n.end\n" },
];
const page = (p: Partial<PageState>): PageState => ({ selected: "crystal", netlist: EX[0].text, embed: false, nowarm: false, ran: false, ...p });

test("an unmodified quick example runs at page open (default or chosen by a link)", () => {
  assert.equal(startupAction(EX, page({})), "run");
});

test("slow and long examples get the warm-up instead", () => {
  assert.equal(startupAction(EX, page({ selected: "ring", netlist: EX[1].text })), "warmup");
  assert.equal(startupAction(EX, page({ selected: "pll", netlist: EX[2].text })), "warmup");
  assert.equal(quickExample(EX[0]), true);
  assert.equal(quickExample(EX[1]), false);
  assert.equal(quickExample(EX[2]), false);
});

test("restored, edited, shared non-example and opened decks are not auto-run", () => {
  // restored deck / opened file / shared non-example deck: the dropdown says "custom"
  assert.equal(startupAction(EX, page({ selected: "custom", netlist: "* mine\n.end\n" })), "warmup");
  // a restored deck that happens to equal an example is still the user's deck
  assert.equal(startupAction(EX, page({ selected: "custom" })), "warmup");
  // an edited example (text differs although the id is still selected)
  assert.equal(startupAction(EX, page({ netlist: EX[0].text + "R9 a 0 1\n" })), "warmup");
  assert.equal(startupAction(EX, page({ selected: "nosuch" })), "warmup");
});

test("?nowarm skips both, a started run skips both, an embed keeps its own autorun", () => {
  assert.equal(startupAction(EX, page({ nowarm: true })), "none");
  assert.equal(startupAction(EX, page({ nowarm: true, selected: "custom" })), "none");
  assert.equal(startupAction(EX, page({ ran: true })), "none");
  assert.equal(startupAction(EX, page({ embed: true })), "warmup");
});

test("examples.ts: every label with a duration is in the long group or flagged slow; the default is quick", () => {
  const src = readFileSync(new URL("../src/examples.ts", import.meta.url), "utf8");
  const rows = src.split("\n").filter((l) => /^\s*\{ id: "/.test(l));
  assert.ok(rows.length > 10);
  for (const row of rows) {
    const label = /label: "([^"]*)"/.exec(row)?.[1] ?? "";
    if (/\(.*(\d+ s|seconds)\)/.test(label)) assert.match(row, /group: LONG,|slow: true/, `${label}: not flagged slow`);
  }
  assert.doesNotMatch(rows[0], /group: LONG,|slow: true/, "the default example must be quick");
});
