// The Touchstone text of a run equals the file of `fastspice -b --snp` (made by the CLI from the
// deck fixtures/net_step.net: three ports with two reference impedances, two .step points; and
// net_two.net: two two-port networks; net_noise.net: the same with noise blocks, version 1 and 2).
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { decodeText, parseRaw, touchstoneFiles } from "../dist/index.js";

const dir = join(dirname(fileURLToPath(import.meta.url)), "fixtures");
const bytes = (name) => new Uint8Array(readFileSync(join(dir, name)));
const files = (stem, log) =>
  touchstoneFiles(parseRaw(bytes(`${stem}.raw`)).plots[0], log ?? decodeText(bytes(`${stem}.log`)), stem);
/** Without the first line, which names the program. */
const body = (t) => t.slice(t.indexOf("\n") + 1);

for (const [stem, names] of [
  ["net_step", ["net_step.step1.s3p", "net_step.step2.s3p"]],
  ["net_two", ["net_two.v1.s2p", "net_two.v3.s2p"]],
  ["net_noise", ["net_noise.v1.s2p", "net_noise.v3.s2p"]],
]) {
  test(`${stem}: the bytes of the CLI's files`, () => {
    const f = files(stem);
    assert.deepEqual(f.map((x) => x.name), names);
    for (const x of f) assert.equal(body(x.text()), body(decodeText(bytes(x.name))));
  });
}

test("no network: no files", () => {
  assert.deepEqual(files("net_two", "Circuit: * x\n.net I(R1) V1\n"), []);
  assert.deepEqual(touchstoneFiles(null, "", "x"), []);
});
