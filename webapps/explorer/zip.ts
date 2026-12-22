// ZIP の読み書き。圧縮と CRC-32 は、標準の CompressionStream / DecompressionStream の gzip に任せる

export const MAX_MB = 32;
export const MAX_BYTES = MAX_MB << 20; // ファイルは分けて読み書きできないので、メモリに載る大きさまで
const MAX_ITEMS = 0xfffe; // これより多いと ZIP64 が要る

const LOCAL = 0x04034b50;
const CENTRAL = 0x02014b50;
const END = 0x06054b50;
const STORED = 0;
const DEFLATED = 8;
const UTF8 = 0x800;
const GZIP_HEAD = 10;
const GZIP_TAIL = 8;

// message は strings/ のキー
export class ZipError extends Error {}

// 進んだバイト数を受け取り、画面に処理を譲る。中止なら例外を投げる
export type Tick = (bytes: number) => Promise<void>;

export interface Source { name: string; dir: boolean; size: number; read: () => Uint8Array }
export interface Item { name: string; dir: boolean; method: number; crc: number; packed: number; size: number; at: number }

// 結果を書く場所。大きなものを毎回確保すると、ヒープが細切れになって確保できなくなるので、使い回す
let work: Uint8Array | null = null;
function room(size: number): Uint8Array {
  if (size <= 1 << 20) return new Uint8Array(size);
  if (!work || work.length < size) work = new Uint8Array(Math.max(size, MAX_BYTES + (1 << 20)));
  return work.subarray(0, size);
}

function* slices(data: Uint8Array, size: number): Generator<Uint8Array> {
  for (let at = 0; at < data.length; at += size) yield data.subarray(at, at + size);
}

async function pipe(stream: CompressionStream | DecompressionStream, input: Iterable<Uint8Array>, output: (data: Uint8Array) => void, tick: Tick): Promise<void> {
  const writer = stream.writable.getWriter();
  const reader = stream.readable.getReader();
  const feed = async (): Promise<void> => {
    for (const data of input) {
      await writer.write(data);
      await tick(data.length);
    }
    await writer.close();
  };
  const drain = async (): Promise<void> => {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) return;
      output(value);
    }
  };
  try {
    await Promise.all([feed(), drain()]);
  } catch (e) {
    writer.abort().catch(() => {});
    throw e;
  }
}

// ---- 圧縮 ----
// data を圧縮して out の先頭に書く。元より小さくならなければ size は null
async function deflate(data: Uint8Array, out: Uint8Array, tick: Tick): Promise<{ size: number | null; crc: number }> {
  const tail = new Uint8Array(GZIP_TAIL); // 最後の 8 バイトは、終わるまで中身か分からない
  let total = 0;
  const put = (part: Uint8Array, at: number): void => {
    if (at < data.length && part.length) out.set(part.subarray(0, data.length - at), at);
  };
  await pipe(new CompressionStream("gzip"), slices(data, 1 << 16), part => {
    const skip = Math.max(0, Math.min(part.length, GZIP_HEAD - total));
    total += skip;
    // out には gzip の頭を除いて置く
    put(part.subarray(skip), total - GZIP_HEAD);
    total += part.length - skip;
    if (part.length >= GZIP_TAIL) {
      tail.set(part.subarray(part.length - GZIP_TAIL));
    } else {
      tail.copyWithin(0, part.length);
      tail.set(part, GZIP_TAIL - part.length);
    }
  }, tick);
  const size = total - GZIP_HEAD - GZIP_TAIL;
  return { size: size < data.length ? size : null, crc: new DataView(tail.buffer).getUint32(0, true) };
}

function dosTime(d: Date): number {
  const date = ((d.getFullYear() - 1980) << 9) | ((d.getMonth() + 1) << 5) | d.getDate();
  const time = (d.getHours() << 11) | (d.getMinutes() << 5) | (d.getSeconds() >> 1);
  return ((date << 16) | time) >>> 0;
}

// sources を 1 つの ZIP にする。フォルダーの名前は / で終える。結果は次の pack・unpack まで使える
export async function pack(sources: Source[], tick: Tick): Promise<Uint8Array> {
  if (sources.length > MAX_ITEMS) throw new ZipError("compressFailed");
  const time = dosTime(new Date());
  const names = sources.map(source => new TextEncoder().encode(source.name));
  // 圧縮で大きくなるものは無圧縮で入れるので、これより大きくならない
  const out = room(sources.reduce((n, source, i) => n + 76 + names[i].length * 2 + source.size, 22));
  const view = new DataView(out.buffer, 0, out.length);
  const central: Uint8Array[] = [];
  let at = 0;
  for (const [i, source] of sources.entries()) {
    const name = names[i];
    const start = at + 30 + name.length;
    let method = STORED;
    let size = 0;
    let packed = 0;
    let crc = 0;
    if (source.size) {
      const data = source.read();
      if (data.length !== source.size) throw new ZipError("compressFailed");
      const result = await deflate(data, out.subarray(start), tick);
      crc = result.crc;
      size = packed = data.length;
      if (result.size === null) {
        out.set(data, start);
      } else {
        method = DEFLATED;
        packed = result.size;
      }
    }
    // 2 つのヘッダーに共通の、版から追加領域の長さまで
    const common = new DataView(new ArrayBuffer(26));
    common.setUint16(0, 20, true);
    common.setUint16(2, UTF8, true);
    common.setUint16(4, method, true);
    common.setUint32(6, time, true);
    common.setUint32(10, crc, true);
    common.setUint32(14, packed, true);
    common.setUint32(18, size, true);
    common.setUint16(22, name.length, true);
    view.setUint32(at, LOCAL, true);
    out.set(new Uint8Array(common.buffer), at + 4);
    out.set(name, at + 30);
    const entry = new Uint8Array(46);
    const fields = new DataView(entry.buffer);
    fields.setUint32(0, CENTRAL, true);
    fields.setUint16(4, 20, true);
    entry.set(new Uint8Array(common.buffer), 6);
    fields.setUint32(38, source.dir ? 0x10 : 0, true);
    fields.setUint32(42, at, true);
    central.push(entry, name);
    at = start + packed;
    await tick(0);
  }
  const directory = at;
  for (const part of central) {
    out.set(part, at);
    at += part.length;
  }
  // 途中まで書いた圧縮の結果が残っていることがあるので、全部の欄を書く
  out.fill(0, at, at + 22);
  view.setUint32(at, END, true);
  view.setUint16(at + 8, sources.length, true);
  view.setUint16(at + 10, sources.length, true);
  view.setUint32(at + 12, at - directory, true);
  view.setUint32(at + 16, directory, true);
  return out.subarray(0, at + 22);
}

// ---- 展開 ----
// UTF-8 の印がない ZIP は、UTF-8 として読めなければ Shift_JIS とみなす
function decodeName(bytes: Uint8Array, utf8: boolean): string {
  if (utf8) return new TextDecoder().decode(bytes);
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    return new TextDecoder("shift_jis").decode(bytes);
  }
}

function findEnd(view: DataView): number {
  const last = view.byteLength - 22;
  for (let at = last; at >= 0 && at >= last - 0xffff; at--) {
    if (view.getUint32(at, true) === END && at + 22 + view.getUint16(at + 20, true) === view.byteLength) return at;
  }
  throw new ZipError("zipBroken");
}

// 中身の一覧。展開できないものがあれば例外
export function items(zip: Uint8Array): Item[] {
  const view = new DataView(zip.buffer, zip.byteOffset, zip.byteLength);
  const end = findEnd(view);
  const count = view.getUint16(end + 10, true);
  let at = view.getUint32(end + 16, true);
  if (count === 0xffff || at === 0xffffffff || view.getUint16(end + 4, true) !== 0) throw new ZipError("zipUnsupported");
  const out: Item[] = [];
  for (let i = 0; i < count; i++) {
    if (at + 46 > end || view.getUint32(at, true) !== CENTRAL) throw new ZipError("zipBroken");
    const flags = view.getUint16(at + 8, true);
    const method = view.getUint16(at + 10, true);
    const crc = view.getUint32(at + 16, true);
    const packed = view.getUint32(at + 20, true);
    const size = view.getUint32(at + 24, true);
    const nameEnd = at + 46 + view.getUint16(at + 28, true);
    const local = view.getUint32(at + 42, true);
    if (nameEnd > end) throw new ZipError("zipBroken");
    if (flags & 1) throw new ZipError("zipLocked");
    if ((method !== STORED && method !== DEFLATED) || packed === 0xffffffff || size === 0xffffffff || local === 0xffffffff) throw new ZipError("zipUnsupported");
    if (size > MAX_BYTES) throw new ZipError("tooLarge");
    if (local + 30 > end || view.getUint32(local, true) !== LOCAL) throw new ZipError("zipBroken");
    const data = local + 30 + view.getUint16(local + 26, true) + view.getUint16(local + 28, true);
    if (data + packed > end || (method === STORED && packed !== size)) throw new ZipError("zipBroken");
    const name = decodeName(zip.subarray(at + 46, nameEnd), (flags & UTF8) !== 0).replace(/\\/g, "/");
    out.push({ name, dir: name.endsWith("/"), method, crc, packed, size, at: data });
    at = nameEnd + view.getUint16(at + 30, true) + view.getUint16(at + 32, true);
  }
  return out;
}

// 1 件を gzip の形に包む。無圧縮のものは、無圧縮のブロックにする
function* wrap(body: Uint8Array, item: Item): Generator<Uint8Array> {
  yield new Uint8Array([0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255]);
  if (item.method === DEFLATED) {
    yield* slices(body, 1 << 12); // 1000 倍に膨らむことがあるので、少しずつ渡す
  } else {
    for (const part of slices(body, 0xffff)) {
      const n = part.length;
      yield new Uint8Array([0, n & 255, n >> 8, ~n & 255, (~n >> 8) & 255]);
      yield part;
    }
    yield new Uint8Array([1, 0, 0, 255, 255]);
  }
  const tail = new DataView(new ArrayBuffer(GZIP_TAIL));
  tail.setUint32(0, item.crc, true);
  tail.setUint32(4, item.size, true);
  yield new Uint8Array(tail.buffer);
}

// 1 件の中身。次の pack・unpack まで使える
export async function unpack(zip: Uint8Array, item: Item, tick: Tick): Promise<Uint8Array> {
  const out = room(item.size);
  let at = 0;
  const put = (data: Uint8Array): void => {
    if (at + data.length > out.length) throw new ZipError("zipBroken");
    out.set(data, at);
    at += data.length;
  };
  try {
    await pipe(new DecompressionStream("gzip"), wrap(zip.subarray(item.at, item.at + item.packed), item), put, tick);
  } catch (e) {
    throw e instanceof TypeError ? new ZipError("zipBroken") : e;
  }
  return out;
}
