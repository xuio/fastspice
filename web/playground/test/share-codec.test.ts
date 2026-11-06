import assert from "node:assert/strict";
import { test } from "node:test";
import { buildLink, decodeState, encodeState, MAX_JSON_BYTES, parseLinkParams, playgroundLink, validateState } from "../src/share/codec.ts";

test("encode/decode round trip (unicode, all fields)", async () => {
  const s = {
    netlist: "* µ-test äöü 🙂\nR1 a 0 {r}\n.param r=1k\n.tran 1m\n.end\n",
    deck: "rc.net",
    example: "rc",
    files: ["models.lib"],
    traces: ["V(out)", "I(R1)"],
    complex: "phase",
  };
  const enc = await encodeState(s);
  assert.match(enc, /^[A-Za-z0-9_-]+$/);
  assert.deepEqual(await decodeState(enc), s);
});

test("a long repetitive deck compresses well", async () => {
  const netlist = Array.from({ length: 400 }, (_, i) => `R${i} n${i} n${i + 1} 1k`).join("\n");
  const enc = await encodeState({ netlist });
  assert.ok(enc.length < netlist.length / 2, `${enc.length} vs ${netlist.length}`);
  assert.equal((await decodeState(enc)).netlist, netlist);
});

test("corrupt, foreign and oversized payloads are rejected", async () => {
  await assert.rejects(decodeState("not base64!"), /invalid characters/);
  await assert.rejects(decodeState("AAAA"));
  // a zip bomb: 8 MiB of spaces in a JSON string compresses to a few kB
  const bomb = await encodeState({ netlist: " ".repeat(MAX_JSON_BYTES * 2) });
  await assert.rejects(decodeState(bomb), /too large/);
});

test("validateState keeps only well-typed known fields", () => {
  assert.throws(() => validateState({ v: 2, netlist: "x" }), /version/);
  assert.throws(() => validateState({ v: 1 }), /no netlist/);
  assert.deepEqual(
    validateState({ v: 1, netlist: "x", deck: "../evil.net", files: ["a.lib", "../b", 3], complex: "rm -rf", extra: 1, traces: [] }),
    { netlist: "x" },
  );
});

test("link parameters", () => {
  assert.deepEqual(parseLinkParams("#s=abc&embed=1", ""), { state: "abc", gist: undefined, embed: true, editable: false });
  assert.deepEqual(parseLinkParams("", "?embed&editable=1&gist=0123abcd"), { state: undefined, gist: "0123abcd", embed: true, editable: true });
  assert.equal(parseLinkParams("#gist=../../x", "").gist, undefined);
  assert.equal(parseLinkParams("#embed=0", "").embed, false);
  assert.equal(buildLink("https://x.io/play/?a=1#old", { s: "Zz-_" }), "https://x.io/play/#s=Zz-_");
});

test("playgroundLink drops only the embed parameters", () => {
  assert.equal(playgroundLink("https://x.io/p/?embed#s=abc&embed=1&editable=1"), "https://x.io/p/#s=abc");
  assert.equal(playgroundLink("https://x.io/p/?embed=1&gist=ab"), "https://x.io/p/?gist=ab");
});
