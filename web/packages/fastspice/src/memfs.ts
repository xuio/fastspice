// In-memory files of a run. The WASI shim's own file (`OpenFile.fd_write`) allocates an array of
// the exact new size and copies the whole file at every write past the end: time quadratic in
// the file size (PROFILE f: 6 / 35 / 71 % of the engine time at a .raw of 4 / 16 / 65 MiB).
// Here a file is a list of blocks: a write touches only its own bytes, nothing is copied when
// the file grows, and the bytes are put together once, in an array of the exact length, when
// the run is over (`take`). Same WASI semantics as the shim's file: a write past the end leaves
// zeros in the gap, truncation drops the rest, every open file has its own position.

import { Directory, File, type Inode, OpenFile, wasi } from "@bjorn3/browser_wasi_shim";

/** Block size: the first block starts small and doubles up to it (most files are tiny). */
const BLOCK = 1 << 20;
const FIRST = 1 << 12;

/** The bytes of one file. */
export class Blocks {
  /** Every block but the last one is BLOCK long; bytes from `size` on are zero. */
  private blocks: Uint8Array[] = [];
  size = 0;

  /** Makes room for `size` bytes (does not change `size`). */
  private room(size: number): void {
    const have = this.blocks.length;
    if (have <= 1 && size <= BLOCK) {
      const b = this.blocks[0];
      if (b && b.length >= size) return;
      let n = Math.max(FIRST, b ? b.length : 0);
      while (n < size) n *= 2;
      const grown = new Uint8Array(n);
      if (b) grown.set(b);
      this.blocks[0] = grown;
      return;
    }
    if (have > 0 && this.blocks[0].length < BLOCK) {
      const full = new Uint8Array(BLOCK);
      full.set(this.blocks[0]);
      this.blocks[0] = full;
    }
    while (this.blocks.length * BLOCK < size) this.blocks.push(new Uint8Array(BLOCK));
  }

  write(data: Uint8Array, at: number): void {
    if (data.length === 0) return;
    const end = at + data.length;
    this.room(end);
    for (let p = at, from = 0; p < end; ) {
      const o = p % BLOCK;
      const n = Math.min(end - p, BLOCK - o);
      this.blocks[(p - o) / BLOCK].set(n === data.length ? data : data.subarray(from, from + n), o);
      p += n;
      from += n;
    }
    if (end > this.size) this.size = end;
  }

  /** A copy of `[at, at + length)`, cut at the end of the file. */
  read(at: number, length: number): Uint8Array {
    const start = Math.min(at, this.size);
    const end = Math.min(start + length, this.size);
    const out = new Uint8Array(end - start);
    for (let p = start; p < end; ) {
      const o = p % BLOCK;
      const n = Math.min(end - p, BLOCK - o);
      out.set(this.blocks[(p - o) / BLOCK].subarray(o, o + n), p - start);
      p += n;
    }
    return out;
  }

  /** Cuts the file or extends it with zeros. */
  resize(size: number): void {
    if (size < this.size) {
      this.blocks.length = Math.ceil(size / BLOCK);
      const o = size % BLOCK;
      if (o > 0) this.blocks[this.blocks.length - 1].fill(0, o);
    } else this.room(size);
    this.size = size;
  }

  /** The whole file in an array of its exact length; the blocks are given up (the file is empty). */
  take(): Uint8Array {
    const out = new Uint8Array(this.size);
    for (let i = 0; i < this.blocks.length; i++) {
      const at = i * BLOCK;
      const n = Math.min(BLOCK, this.size - at);
      if (n > 0) out.set(this.blocks[i].subarray(0, n), at);
    }
    this.blocks = [];
    this.size = 0;
    return out;
  }
}

/** One file of the run's file system. */
export class MemFile extends File {
  private readonly blocks = new Blocks();
  /** Bytes the caller gave, used as they are until the first change. */
  private given: Uint8Array | undefined;
  /** True once the run wrote, cut or extended the file. */
  changed = false;

  /** `given` is read, never written; the caller must not change it during the run. */
  constructor(given?: Uint8Array) {
    super([]);
    this.given = given;
  }

  get length(): number {
    return this.given ? this.given.length : this.blocks.size;
  }

  override get size(): bigint {
    return BigInt(this.length);
  }

  private own(): Blocks {
    this.changed = true;
    if (this.given) {
      this.blocks.write(this.given, 0);
      this.given = undefined;
    }
    return this.blocks;
  }

  read(at: number, length: number): Uint8Array {
    return this.given ? this.given.slice(at, at + length) : this.blocks.read(at, length);
  }

  write(data: Uint8Array, at: number): void {
    this.own().write(data, at);
  }

  resize(size: number): void {
    if (size === 0) this.given = undefined; // nothing to keep
    this.own().resize(size);
  }

  /** The content in an array of its own and of its exact length; call it once, after the run. */
  take(): Uint8Array {
    return this.given ? this.given.slice() : this.blocks.take();
  }

  override path_open(oflags: number, _rights: bigint, fdFlags: number): { ret: number; fd_obj: OpenFile } {
    if ((oflags & wasi.OFLAGS_TRUNC) === wasi.OFLAGS_TRUNC) this.resize(0);
    const fd = new OpenMemFile(this);
    if (fdFlags & wasi.FDFLAGS_APPEND) fd.fd_seek(0n, wasi.WHENCE_END);
    return { ret: wasi.ERRNO_SUCCESS, fd_obj: fd };
  }
}

/** An open MemFile: the calls of the shim's OpenFile that touch the bytes. */
class OpenMemFile extends OpenFile {
  constructor(private readonly mem: MemFile) {
    super(mem);
  }
  override fd_allocate(offset: bigint, len: bigint): number {
    if (offset + len > this.mem.size) this.mem.resize(Number(offset + len));
    return wasi.ERRNO_SUCCESS;
  }
  override fd_filestat_set_size(size: bigint): number {
    this.mem.resize(Number(size));
    return wasi.ERRNO_SUCCESS;
  }
  override fd_read(size: number): { ret: number; data: Uint8Array } {
    const data = this.mem.read(Number(this.file_pos), size);
    this.file_pos += BigInt(data.length);
    return { ret: 0, data };
  }
  override fd_pread(size: number, offset: bigint): { ret: number; data: Uint8Array } {
    return { ret: 0, data: this.mem.read(Number(offset), size) };
  }
  override fd_seek(offset: bigint, whence: number): { ret: number; offset: bigint } {
    if (whence !== wasi.WHENCE_END) return super.fd_seek(offset, whence);
    return super.fd_seek(this.mem.size + offset, wasi.WHENCE_SET);
  }
  override fd_write(data: Uint8Array): { ret: number; nwritten: number } {
    this.mem.write(data, Number(this.file_pos));
    this.file_pos += BigInt(data.length);
    return { ret: 0, nwritten: data.length };
  }
  override fd_pwrite(data: Uint8Array, offset: bigint): { ret: number; nwritten: number } {
    this.mem.write(data, Number(offset));
    return { ret: 0, nwritten: data.length };
  }
}

/** A directory whose new files are MemFiles (the shim's creates its own File). */
export class MemDirectory extends Directory {
  override create_entry_for_path(path: string, isDir: boolean): { ret: number; entry: Inode | null } {
    const r = super.create_entry_for_path(path, isDir);
    if (r.entry === null) return r;
    const entry = isDir ? new MemDirectory(new Map()) : new MemFile();
    const parts: string[] = [];
    for (const p of path.split("/")) {
      if (p === "..") parts.pop();
      else if (p !== "" && p !== ".") parts.push(p);
    }
    let dir: Directory = this;
    for (const p of parts.slice(0, -1)) dir = dir.contents.get(p) as Directory; // exists: `super` created the entry in it
    dir.contents.set(parts[parts.length - 1], entry);
    return { ret: r.ret, entry };
  }
}
