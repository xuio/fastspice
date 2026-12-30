// The run's in-memory files (memfs.ts) against the WASI shim's own file: the same random calls
// must give the same answers and the same bytes, across block boundaries.
import assert from "node:assert/strict";
import { test } from "node:test";
import { File, PreopenDirectory, wasi } from "@bjorn3/browser_wasi_shim";
import { Blocks, MemDirectory, MemFile } from "../dist/memfs.js";

const MIB = 1 << 20;
/** xorshift32: the same calls in every run. */
function rng(seed) {
  let s = seed;
  return (n) => {
    s ^= s << 13;
    s ^= s >>> 17;
    s ^= s << 5;
    return (s >>> 0) % n;
  };
}
const eq = (a, b, what) => assert.ok(Buffer.compare(Buffer.from(a.buffer, a.byteOffset, a.length), Buffer.from(b.buffer, b.byteOffset, b.length)) === 0, what);

for (const seed of [1, 2, 3, 4]) {
  test(`random calls answer like the shim's file (seed ${seed})`, () => {
    const r = rng(seed * 7919);
    const start = new Uint8Array(r(5000)).map(() => r(256));
    const a = new File(start.slice());
    const b = new MemFile(start);
    const keep = start.slice();
    const open = (fl, app) => [a, b].map((f) => f.path_open(fl, 0n, app).fd_obj);
    const fds = [open(0, 0), open(0, wasi.FDFLAGS_APPEND)];
    // sizes and places around the block limits, and small ones
    const place = () => BigInt([r(9000), MIB - 50 + r(100), 2 * MIB - 50 + r(100), r(3 * MIB)][r(4)]);
    const bytes = () => new Uint8Array(1 + [r(40), r(5000), r(5000), MIB + r(3000)][r(4)]).fill(1 + r(255));
    for (let i = 0; i < 400; i++) {
      const fd = fds[r(fds.length)];
      const op = r(20);
      let what;
      let args;
      if (op < 7) [what, args] = ["fd_write", [bytes()]];
      else if (op < 9) [what, args] = ["fd_pwrite", [bytes(), place()]];
      else if (op < 11) [what, args] = ["fd_seek", [place(), wasi.WHENCE_SET]];
      else if (op < 12) [what, args] = ["fd_seek", [BigInt(r(9000)) - 6000n, wasi.WHENCE_CUR]];
      else if (op < 13) [what, args] = ["fd_seek", [BigInt(r(9000)) - 6000n, wasi.WHENCE_END]];
      else if (op < 15) [what, args] = ["fd_read", [r(2 * MIB)]];
      else if (op < 17) [what, args] = ["fd_pread", [r(70000), place()]];
      else if (op < 18) [what, args] = ["fd_filestat_set_size", [place()]];
      else if (op < 19) [what, args] = ["fd_allocate", [place(), BigInt(r(3000))]];
      else {
        fds[r(fds.length)] = open(r(3) === 0 ? wasi.OFLAGS_TRUNC : 0, r(2) ? wasi.FDFLAGS_APPEND : 0);
        continue;
      }
      const [x, y] = fd.map((f) => f[what](...args));
      const at = `call ${i}: ${what}`;
      if (x.data) {
        eq(x.data, y.data, at);
        assert.equal(x.ret, y.ret, at);
      } else assert.deepEqual(y, x, at);
      assert.equal(fd[1].file_pos, fd[0].file_pos, at);
      assert.equal(b.size, a.size, at);
      assert.deepEqual(b.stat().size, a.stat().size, at);
    }
    assert.ok(a.data.length > 0);
    const out = b.take();
    eq(out, a.data, "the bytes at the end");
    assert.equal(out.byteLength, out.buffer.byteLength, "an array of the exact length");
    eq(start, keep, "the caller's array is not written");
  });
}

test("zeros in gaps and after a cut", () => {
  const f = new Blocks();
  f.write(new Uint8Array(MIB + 10).fill(7), 0);
  f.resize(5);
  f.write(Uint8Array.of(1), 2 * MIB + 3);
  const out = f.take();
  assert.equal(out.length, 2 * MIB + 4);
  assert.deepEqual([...out.subarray(0, 7)], [7, 7, 7, 7, 7, 0, 0]);
  assert.equal(out.reduce((s, x) => s + x, 0), 36);
});

test("given files: read in place, unchanged until written", () => {
  const given = Uint8Array.of(1, 2, 3);
  const f = new MemFile(given);
  assert.equal(f.size, 3n);
  assert.equal(f.changed, false);
  const fd = f.path_open(0, 0n, 0).fd_obj;
  assert.deepEqual([...fd.fd_read(2).data], [1, 2]);
  assert.equal(f.changed, false);
  fd.fd_write(Uint8Array.of(9)); // in place, the length stays
  assert.equal(f.changed, true);
  assert.deepEqual([...given], [1, 2, 3]);
  assert.deepEqual([...f.take()], [1, 2, 9]);
});

test("directories: create, reopen, unlink, sub-directories, rename", () => {
  const root = new Map();
  const d = new PreopenDirectory("/work", new Map());
  d.dir = new MemDirectory(root);
  const create = (p) => d.path_open(0, p, wasi.OFLAGS_CREAT, 0n, 0n, 0);
  assert.equal(create("a.raw").ret, 0);
  assert.ok(root.get("a.raw") instanceof MemFile);
  create("a.raw").fd_obj.fd_write(Uint8Array.of(5)); // exists: opened, not replaced
  assert.equal(root.get("a.raw").size, 1n);
  assert.equal(d.path_open(0, "a.raw", wasi.OFLAGS_CREAT | wasi.OFLAGS_EXCL, 0n, 0n, 0).ret, wasi.ERRNO_EXIST);
  assert.equal(d.path_create_directory("sub"), 0);
  assert.equal(create("./sub/../sub/b.log").ret, 0);
  assert.ok(root.get("sub").contents.get("b.log") instanceof MemFile);
  assert.equal(create("none/b.log").ret, wasi.ERRNO_NOENT);
  // an unlinked file stays usable for who has it open; a new one of the name is empty
  const fd = d.path_open(0, "a.raw", 0, 0n, 0n, 0).fd_obj;
  assert.equal(d.path_unlink_file("a.raw"), 0);
  assert.deepEqual([...fd.fd_read(9).data], [5]);
  assert.equal(create("a.raw").ret, 0);
  assert.equal(root.get("a.raw").size, 0n);
  const { inode_obj } = d.path_unlink("a.raw");
  assert.equal(d.path_link("c.raw", inode_obj, true), 0);
  assert.equal(root.get("c.raw"), inode_obj);
});
