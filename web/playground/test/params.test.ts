import assert from "node:assert/strict";
import { test } from "node:test";
import { isSimpleValue, parseParams } from "../src/params.ts";

const deck = [
  "* title .param notme=1",
  "R1 in out {R}",
  ".param R=1k C=100n",
  "  .PARAM gain = 2.5 ; inline comment",
  ".param tau={R*C} f0=1Meg",
  ".subckt amp a b",
  ".param local=3",
  ".ends",
  ".param a=1+2 b=3",
  ".param s = 1 + 2",
  ".param long=1",
  "+ more=2",
  "* .param commented=1",
  ".params x=-1.5e-3",
  ".end",
].join("\n");

test("parseParams: top-level simple pairs editable, expressions read-only, cards that do not parse whole", () => {
  const ps = parseParams(deck);
  const rows = ps.map((p) => [p.name, p.value, p.line, p.editable]);
  assert.deepEqual(rows, [
    ["R", "1k", 3, true],
    ["C", "100n", 3, true],
    ["gain", "2.5", 4, true],
    ["tau", "{R*C}", 5, false],
    ["f0", "1Meg", 5, true],
    ["a", "1+2", 9, false], // a formula without spaces: read-only, its neighbour stays editable
    ["b", "3", 9, true],
    ["", ".param s = 1 + 2", 10, false], // does not parse as pairs: the whole card, read-only
    ["", ".param long=1", 11, false], // continued on a + line
    ["x", "-1.5e-3", 14, true],
  ]);
  // offsets point at the value text: replacing [from, to) rewrites exactly that value
  for (const p of ps) assert.equal(deck.slice(p.from, p.to), p.value);
  const c = ps[1];
  const edited = deck.slice(0, c.from) + "220n" + deck.slice(c.to);
  assert.equal(edited.split("\n")[2], ".param R=1k C=220n");
  assert.deepEqual(parseParams(edited)[1], { ...c, value: "220n", to: c.from + 4 });
});

test("parseParams: CRLF lines, unbalanced braces, no params", () => {
  const ps = parseParams("t\r\n.param a=1\r\n.param b={2\r\n");
  assert.deepEqual(ps.map((p) => [p.name, p.value, p.editable]), [["a", "1", true], ["", ".param b={2", false]]);
  assert.deepEqual(parseParams("t\nR1 a b 1k\n.end\n"), []);
});

test("isSimpleValue: plain numbers with suffixes only", () => {
  for (const v of ["1", "1k", " 2.2u ", "10Meg", "1e-3", ".5", "-3", "5V", "4.7µ"]) assert.equal(isSimpleValue(v), true, v);
  for (const v of ["", "{R}", "1+2", "1 k", "a", "1;x", "1=2"]) assert.equal(isSimpleValue(v), false, v);
});
