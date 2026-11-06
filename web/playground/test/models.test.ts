import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { extractModel, insertionPoint, modelType } from "../src/models/extract.ts";

const deck = "* t\nQ1 c b 0 QN\n.model QN NPN(Is=1e-15 Bf=200\n+ Vaf=100)\n.model QN2 PNP\n.model nch nmos level=8\n.tran 1m\n.end\n";

test("extractModel: exact name, continuation lines, absent", () => {
  assert.equal(extractModel(deck, "QN"), ".model QN NPN(Is=1e-15 Bf=200\n+ Vaf=100)");
  assert.equal(extractModel(deck, "qn2"), ".model QN2 PNP");
  assert.equal(extractModel(deck, "Q"), null);
});

test("modelType", () => {
  assert.equal(modelType(".model QN NPN(Is=1)"), "NPN");
  assert.equal(modelType(".model nch nmos level=8"), "NMOS");
  assert.equal(modelType(".model D1 D (Is=1)"), "D");
});

test("insertionPoint: before .end, else appended on a new line", () => {
  const p = insertionPoint(deck, ".model X D");
  assert.equal(deck.slice(0, p.at) + p.text + deck.slice(p.at), deck.replace(".end\n", ".model X D\n.end\n"));
  assert.deepEqual(insertionPoint("R1 a 0 1", ".model X D"), { at: 8, text: "\n.model X D\n" });
  // .ends / .endl are not .end
  const sub = ".subckt a 1\n.ends\n";
  assert.equal(insertionPoint(sub, "C").at, sub.length);
});

test("every library entry exists in its source deck", () => {
  const src = readFileSync(new URL("../src/models/library.ts", import.meta.url), "utf8");
  const root = new URL("../../../", import.meta.url);
  const entries = [...src.matchAll(/\[\w+, `\$\{([TE])\}([^`]+)`, "([^"]+)"/g)];
  assert.ok(entries.length >= 10);
  for (const [, base, rel, name] of entries) {
    const path = (base === "T" ? "tests/decks/" : "web/playground/examples/") + rel;
    const text = readFileSync(new URL(path, root), "utf8");
    assert.ok(extractModel(text, name), `${name} in ${path}`);
  }
});
