// Share-link codec (pure; browser and Node): playground state <-> URL fragment.
//
// Fragment: #s=<payload>[&embed=1][&editable=1], payload = base64url(deflate-raw(UTF-8 JSON)).
// Decoding is bounded (compressed and decompressed size) and validates every field, so a
// hostile link can only yield a rejected link, never a huge allocation or an odd state.

export interface ShareState {
  netlist: string;
  /** Deck file name (diagnostics and output names use it). */
  deck?: string;
  /** Example id when the netlist is an unchanged example. */
  example?: string;
  /** Names of the extra files the deck needs (contents are not shared). */
  files?: string[];
  /** Traces to show first. */
  traces?: string[];
  /** AC display mode (db | phase | re | im). */
  complex?: string;
}

/** Links longer than this are not offered (the deck is offered as a .net download instead). */
export const MAX_URL_LENGTH = 8000;
/** Upper bounds for decoding. */
export const MAX_PAYLOAD_CHARS = 1 << 20;
export const MAX_JSON_BYTES = 4 << 20;

const VERSION = 1;

function toBase64Url(bytes: Uint8Array): string {
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function fromBase64Url(s: string): Uint8Array {
  if (!/^[A-Za-z0-9_-]*$/.test(s)) throw new Error("share link: invalid characters");
  const bin = atob(s.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (s.length % 4)) % 4));
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

async function pump(stream: ReadableStream<Uint8Array>, limit: number): Promise<Uint8Array> {
  const reader = stream.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.length;
    if (total > limit) {
      await reader.cancel();
      throw new Error("share link: content too large");
    }
    chunks.push(value);
  }
  const out = new Uint8Array(total);
  let off = 0;
  for (const c of chunks) {
    out.set(c, off);
    off += c.length;
  }
  return out;
}

function through(data: Uint8Array, t: CompressionStream | DecompressionStream, limit: number): Promise<Uint8Array> {
  const writer = t.writable.getWriter();
  void writer.write(data as Uint8Array<ArrayBuffer>).then(() => writer.close()).catch(() => {});
  return pump(t.readable as ReadableStream<Uint8Array>, limit);
}

const str = (v: unknown, max: number): string | undefined =>
  typeof v === "string" && v.length <= max ? v : undefined;
const strList = (v: unknown, maxItems: number, max: number): string[] | undefined =>
  Array.isArray(v) && v.length <= maxItems && v.every((x) => typeof x === "string" && x.length <= max)
    ? (v as string[])
    : undefined;

/** Keeps only known, well-typed fields; throws when the netlist is missing. */
export function validateState(o: unknown): ShareState {
  if (typeof o !== "object" || o === null) throw new Error("share link: not an object");
  const r = o as Record<string, unknown>;
  if (r.v !== VERSION) throw new Error(`share link: unsupported version ${String(r.v)}`);
  const netlist = str(r.netlist, MAX_JSON_BYTES);
  if (netlist === undefined) throw new Error("share link: no netlist");
  const s: ShareState = { netlist };
  const deck = str(r.deck, 255);
  if (deck && !/[\\/]/.test(deck)) s.deck = deck;
  const ex = str(r.example, 64);
  if (ex) s.example = ex;
  const files = strList(r.files, 256, 255)?.filter((f) => !/[\\/]/.test(f));
  if (files?.length) s.files = files;
  const traces = strList(r.traces, 256, 256);
  if (traces?.length) s.traces = traces;
  const complex = str(r.complex, 8);
  if (complex && ["db", "mag", "phase", "re", "im"].includes(complex)) s.complex = complex;
  return s;
}

export async function encodeState(s: ShareState): Promise<string> {
  const json = JSON.stringify({ v: VERSION, ...s });
  const z = await through(new TextEncoder().encode(json), new CompressionStream("deflate-raw"), Infinity);
  return toBase64Url(z);
}

export async function decodeState(payload: string): Promise<ShareState> {
  if (payload.length > MAX_PAYLOAD_CHARS) throw new Error("share link: too long");
  const bytes = await through(fromBase64Url(payload), new DecompressionStream("deflate-raw"), MAX_JSON_BYTES);
  let o: unknown;
  try {
    o = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
  } catch {
    throw new Error("share link: corrupt content");
  }
  return validateState(o);
}

export interface LinkParams {
  /** Encoded state (#s=). */
  state?: string;
  /** Gist id (#gist= or ?gist=), validated: hex only. */
  gist?: string;
  embed: boolean;
  editable: boolean;
}

/** Reads the share parameters from a location's hash and query (hash wins). */
export function parseLinkParams(hash: string, search: string): LinkParams {
  const h = new URLSearchParams(hash.replace(/^#/, ""));
  const q = new URLSearchParams(search.replace(/^\?/, ""));
  const get = (k: string) => h.get(k) ?? q.get(k);
  const flag = (k: string) => {
    const v = get(k);
    return v !== null && v !== "0" && v !== "false";
  };
  const gist = get("gist") ?? undefined;
  return {
    state: get("s") ?? undefined,
    gist: gist && /^[0-9a-f]{1,64}$/i.test(gist) ? gist : undefined,
    embed: flag("embed"),
    editable: flag("editable"),
  };
}

/** The page URL with the given fragment parameters (query and old fragment dropped). */
export function buildLink(pageUrl: string, params: Record<string, string>): string {
  const u = new URL(pageUrl);
  u.search = "";
  u.hash = new URLSearchParams(params).toString();
  return u.toString();
}

/** The same page without the embed parameters (for "Open in playground"). */
export function playgroundLink(href: string): string {
  const u = new URL(href);
  const h = new URLSearchParams(u.hash.slice(1));
  h.delete("embed");
  h.delete("editable");
  u.searchParams.delete("embed");
  u.searchParams.delete("editable");
  u.hash = h.toString();
  return u.toString();
}
