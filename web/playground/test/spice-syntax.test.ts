import assert from "node:assert/strict";
import { test } from "node:test";
import { classifyLine, collectSymbols, deckMarks, lexLine, parseDiagnostics, parseProblems } from "../src/editor/spice-syntax.ts";

const kinds = (line: string, title = false) => lexLine(line, title).map((s) => [line.slice(s.from, s.to), s.type]);
const hl = (line: string) => classifyLine(line).map((s) => [line.slice(s.from, s.to), s.type]);

test("highlight classes: passive element, nodes, number with scale and unit", () => {
  assert.deepEqual(hl("R1 in 0 10kOhm"), [
    ["R1", "elemPassive"], ["in", "node"], ["0", "node"], ["10k", "number"], ["Ohm", "unit"],
  ]);
});

test("highlight classes: source keyword, transistor model, subcircuit, behavioural", () => {
  assert.deepEqual(hl("V1 a 0 PULSE(0 1 1n)"), [
    ["V1", "elemSource"], ["a", "node"], ["0", "node"], ["PULSE", "keyword"],
    ["0", "number"], ["1", "number"], ["1n", "number"],
  ]);
  assert.deepEqual(hl("Q1 c b e 2N3904"), [["Q1", "elemSemi"], ["c", "node"], ["b", "node"], ["e", "node"], ["2N3904", "model"]]);
  assert.deepEqual(hl("XU1 in out vcc opamp params: g=2"), [
    ["XU1", "elemSub"], ["in", "node"], ["out", "node"], ["vcc", "node"], ["opamp", "model"],
    ["params:", "keyword"], ["g", "attr"], ["2", "number"],
  ]);
  assert.deepEqual(hl("B1 o 0 V='2*v(a)'"), [["B1", "elemBehav"], ["o", "node"], ["0", "node"], ["V", "attr"], ["'2*v(a)'", "expr"]]);
});

test("highlight classes: directives, .param names, .model name and type, continuation", () => {
  assert.deepEqual(hl(".param rl={2*r0}"), [[".param", "directive"], ["rl", "paramName"], ["{2*r0}", "expr"]]);
  assert.deepEqual(hl(".model dx D(Is=1e-14)"), [[".model", "directive"], ["dx", "model"], ["D", "keyword"], ["Is", "attr"], ["1e-14", "number"]]);
  assert.deepEqual(hl("+ Rser=1m"), [["+", "continuation"], ["Rser", "attr"], ["1m", "number"]]);
});

test("element card: name, nodes, value with suffix, tail comment", () => {
  assert.deepEqual(kinds("R1 in out 10k ; load"), [
    ["R1", "element"], ["in", "word"], ["out", "word"], ["10k", "number"], ["; load", "comment"],
  ]);
});

test("comments and title", () => {
  assert.deepEqual(kinds("  * whole line"), [["* whole line", "comment"]]);
  assert.deepEqual(kinds("My RC deck", true), [["My RC deck", "comment"]]);
  assert.deepEqual(kinds("C1 a 0 1u $ cap"), [["C1", "element"], ["a", "word"], ["0", "number"], ["1u", "number"], ["$ cap", "comment"]]);
  // $ inside a word is not a comment
  assert.deepEqual(kinds("R$1 a b 1"), [["R$1", "element"], ["a", "word"], ["b", "word"], ["1", "number"]]);
});

test("directives, attributes, braces, numbers with exponents and meg", () => {
  assert.deepEqual(kinds(".param rload=1.5meg c = {2*rload}"), [
    [".param", "directive"], ["rload", "attr"], ["1.5meg", "number"], ["c", "attr"], ["{2*rload}", "param"],
  ]);
  assert.deepEqual(kinds(".tran 0 1e-3 0 10n"), [[".tran", "directive"], ["0", "number"], ["1e-3", "number"], ["0", "number"], ["10n", "number"]]);
  assert.deepEqual(kinds("D1 a k 1N4148"), [["D1", "element"], ["a", "word"], ["k", "word"], ["1N4148", "word"]]);
  assert.deepEqual(kinds("V1 in 0 PULSE(0 1 0 1n)"), [
    ["V1", "element"], ["in", "word"], ["0", "number"], ["PULSE", "word"], ["0", "number"], ["1", "number"], ["0", "number"], ["1n", "number"],
  ]);
  assert.deepEqual(kinds("+ tr=1n"), [["+", "continuation"], ["tr", "attr"], ["1n", "number"]]);
  // ; inside braces does not start a comment; unterminated brace runs to the line end
  assert.deepEqual(kinds("B1 a 0 V={x;y} ; c"), [["B1", "element"], ["a", "word"], ["0", "number"], ["V", "attr"], ["{x;y}", "param"], ["; c", "comment"]]);
  assert.deepEqual(kinds("E1 a 0 {x+"), [["E1", "element"], ["a", "word"], ["0", "number"], ["{x+", "param"]]);
});

test("collectSymbols", () => {
  const deck = [
    "title R1 here is not an element",
    "R1 a b {rl}",
    "* Q9 commented",
    "Q1 c b e mynpn",
    ".model mynpn NPN(BF=100)",
    ".subckt amp in out",
    ".ends",
    ".param rl=1k",
    "+ gain=2",
    ".params w = 3",
  ].join("\n");
  assert.deepEqual(collectSymbols(deck), {
    elements: ["Q1", "R1"], models: ["mynpn"], subckts: ["amp"], params: ["gain", "rl", "w"],
  });
});

test("parseDiagnostics: fastspice and LTspice formats, deck file only", () => {
  const out = [
    "/tmp/x/deck.net:3: Error [syntax] unknown element 'Z1'",
    "/tmp/x/models.lib:7: Warning [model] ignored",
    "deck.net:5: Warning [param] unused parameter",
    "deck.net:3: Error [syntax] unknown element 'Z1'",
    "Error on line 9 : .model mk NPN",
    "-: Note [x] no location",
  ].join("\n");
  assert.deepEqual(parseDiagnostics(out, "deck.net"), [
    { line: 3, severity: "error", message: "Error: [syntax] unknown element 'Z1'" },
    { line: 5, severity: "warning", message: "Warning: [param] unused parameter" },
    { line: 9, severity: "error", message: ".model mk NPN" },
  ]);
});

// the engine's `key at file:N: message` findings (stderr `declined:` list and
// .log `Fatal Error:` lines), as the wasm build prints them for the playground's /work dir.
test("parseProblems: declined list + Fatal Error lines, one problem each, deck and included files", () => {
  const out = [
    "fastspice: declined:",
    "  lt:model:unresolved:Q at /work/deck.net:4: q1: model NOSUCHMODEL not found",
    "  lt:elem:X:unresolved at /work/deck.net:5: subcircuit nosub not found",
    "  lt:model:unresolved:Q at /work/sub.lib:3: x1.q7: model NOPE not found",
    "Fatal Error: lt:model:unresolved:Q at /work/deck.net:4: q1: model NOSUCHMODEL not found",
    "Fatal Error: lt:elem:X:unresolved at /work/deck.net:5: subcircuit nosub not found",
    "Error: lt:model:unresolved:Q at /work/deck.net:3: q9: model NOSUCHMODEL not found",
    "Warning: lt:opt:ignored at /work/deck.net:6: option foo ignored",
  ].join("\n");
  assert.deepEqual(parseProblems(out, "deck.net"), [
    { file: "deck.net", inDeck: true, line: 4, severity: "error", message: "q1: model NOSUCHMODEL not found [lt:model:unresolved:Q]", key: "lt:model:unresolved:Q" },
    { file: "deck.net", inDeck: true, line: 5, severity: "error", message: "subcircuit nosub not found [lt:elem:X:unresolved]", key: "lt:elem:X:unresolved" },
    { file: "sub.lib", inDeck: false, line: 3, severity: "error", message: "x1.q7: model NOPE not found [lt:model:unresolved:Q]", key: "lt:model:unresolved:Q" },
    { file: "deck.net", inDeck: true, line: 3, severity: "error", message: "q9: model NOSUCHMODEL not found [lt:model:unresolved:Q]", key: "lt:model:unresolved:Q" },
    { file: "deck.net", inDeck: true, line: 6, severity: "warning", message: "option foo ignored [lt:opt:ignored]", key: "lt:opt:ignored" },
  ]);
  // the deck-only view keeps the old shape (editor underlines)
  assert.deepEqual(parseDiagnostics(out, "deck.net").map((d) => d.line), [4, 5, 3, 6]);
  // an opened deck keeps its own name; a different deck name never claims deck.net's lines
  assert.equal(parseProblems(out, "amp.cir").filter((p) => p.inDeck).length, 0);
});

test("parseProblems: missing .include / .lib targets name the file to add", () => {
  const out = [
    "  lt:include:missing at /work/deck.net:2: .include target not found: missing.lib",
    "Fatal Error: lt:include:missing at /work/deck.net:3: .lib target not found: \"sub dir/Models2.LIB\"",
    "  lt:model:unresolved:Q at /work/deck.net:4: q1: model not found: x.lib",
  ].join("\n");
  const ps = parseProblems(out, "deck.net");
  assert.deepEqual(ps.map((p) => [p.line, p.missing]), [[2, "missing.lib"], [3, "Models2.LIB"], [4, undefined]]);
});

test("deckMarks: deck lines as is, included-file problems on the deck's .include/.lib line", () => {
  const deck = ["* t", ".include sub.lib", ".LIB \"Other.lib\" typ", "Q1 c b 0 NOSUCH", ".end"].join("\n");
  const ps = parseProblems(
    [
      "lt:model:unresolved:Q at /work/deck.net:4: q1: model NOSUCH not found",
      "lt:model:unresolved:Q at /work/sub.lib:3: x1.q7: model NOPE not found",
      "lt:x:y at /work/other.lib:9: bad",
      "lt:x:y at /work/nested.lib:1: not included by the deck",
      "lt:x:y at /work/deck.net:99: past the end",
    ].join("\n"),
    "deck.net",
  );
  assert.deepEqual(deckMarks(ps, deck), [
    { line: 4, severity: "error", message: "q1: model NOSUCH not found [lt:model:unresolved:Q]", index: 0 },
    { line: 2, severity: "error", message: "in sub.lib:3: x1.q7: model NOPE not found [lt:model:unresolved:Q]", index: 1 },
    { line: 3, severity: "error", message: "in other.lib:9: bad [lt:x:y]", index: 2 },
  ]);
});

test("parseProblems: an engine error without file:line gets a row (line 0), no mark", () => {
  const out = ["Fatal Error: Analysis:  Time step too small; time = 0.007", "fastspice: error: no analysis card", "Fatal Error: Analysis:  Time step too small; time = 0.007"].join("\n");
  const ps = parseProblems(out, "deck.net");
  assert.deepEqual(
    ps.map((p) => [p.file, p.inDeck, p.line, p.severity, p.message]),
    [
      ["deck.net", true, 0, "error", "Fatal Error: Analysis:  Time step too small; time = 0.007"],
      ["deck.net", true, 0, "error", "error: no analysis card"],
    ],
  );
  assert.deepEqual(deckMarks(ps, "* t\n.end\n"), []);
  assert.deepEqual(parseDiagnostics(out, "deck.net"), []);
});

test("parseProblems: a clean run has no problems", () => {
  const out = "fastspice: 1 step(s), 0 measurement(s), 0 failed; log /work/deck.log\nDirect Newton iteration for .op point succeeded.\nV(a)  1  voltage";
  assert.deepEqual(parseProblems(out, "deck.net"), []);
});
