// Parser robustness: a truncated .raw is an error (or, on request, a marked
// partial plot); bad ASCII values are errors; a nan .meas result is an explicit marker.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { measDetails, parseMeas, parseRaw, RawParseError } from "../dist/index.js";

const here = dirname(fileURLToPath(import.meta.url));
const full = new Uint8Array(readFileSync(join(here, "fixtures/four_l7.raw")));

test("binary .raw: complete file parses, a truncated one throws, partial marks it", () => {
  const p = parseRaw(full).plots[0];
  assert.equal(p.truncated, undefined);
  assert.ok(p.points > 2);
  const cut = full.subarray(0, full.length - 3); // the last point loses bytes
  assert.throws(() => parseRaw(cut), (e) => e instanceof RawParseError && /truncated \.raw: .*declares \d+ points, the file holds \d+/.test(e.message));
  const q = parseRaw(cut, { partial: true }).plots[0];
  assert.deepEqual(q.truncated, { declared: p.points, present: p.points - 1 });
  assert.equal(q.points, p.points - 1);
  assert.deepEqual([...q.x], [...p.x.subarray(0, p.points - 1)]);
});

const ascii = (points, values) =>
  new TextEncoder().encode(
    ["Title: t", "Date: x", "Plotname: Transient Analysis", "Flags: real forward", "No. Variables: 2",
      `No. Points: ${points}`, "Variables:", "\t0\ttime\ttime", "\t1\tV(out)\tvoltage", "Values:", ...values, ""].join("\n"),
  );

test("ASCII .raw: truncation throws (partial: marked), bad values throw, nan/inf accepted", () => {
  const rows = ["0\t0", "\t1", "1\t1e-3", "\tnan", "2\t2e-3", "\t-inf"];
  const p = parseRaw(ascii(3, rows)).plots[0];
  assert.deepEqual([...p.columns[1]], [1, Number.NaN, Number.NEGATIVE_INFINITY]);
  assert.throws(() => parseRaw(ascii(4, rows)), /truncated \.raw: .*declares 4 points, the file holds 3/);
  assert.deepEqual(parseRaw(ascii(4, rows), { partial: true }).plots[0].truncated, { declared: 4, present: 3 });
  assert.throws(() => parseRaw(ascii(1, ["0\t0", "\tbogus"])), (e) => e instanceof RawParseError && /bad value "bogus" at point 0/.test(e.message));
});

test(".meas nan: value null with status nan (failed: status failed)", () => {
  const log = ["a: v(x)=nan at 1", "b: v(x)=1.5 at 1", "c: v(x)=-inf at 1", "Measurement \"d\" FAIL'ed", ""].join("\n");
  const r = parseMeas(log);
  assert.deepEqual(r, { a: [null], b: [1.5], c: [Number.NEGATIVE_INFINITY], d: [null] });
  const d = measDetails(r);
  assert.deepEqual([d.a[0].status, d.b[0].status, d.c[0].status, d.d[0].status], ["nan", "ok", "ok", "failed"]);
  assert.equal(d.a[0].text, "nan");
});
