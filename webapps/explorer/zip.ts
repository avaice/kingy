// ZIP の読み書き。圧縮と CRC-32 は、標準の CompressionStream / DecompressionStream の gzip に任せる

const CHUNK = 1 << 18; // まとめて読む大きさ
const MAX_ITEMS = 0xfffe; // これより多いと ZIP64 が要る
const MAX_SIZE = 0xfffffffe; // これより大きいと ZIP64 が要る。FAT32 のファイルの大きさの上限でもある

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

// ファイルの at から length バイトまで。終わりに届けば短い
export type Read = (at: number, length: number) => Uint8Array;
export type Write = (data: Uint8Array) => void;

export interface Source { name: string; dir: boolean; size: number; read: Read }
export interface Item { name: string; dir: boolean; method: number; crc: number; packed: number; size: number; at: number }

// ファイルを少しずつ読む
export class Input {
  size: number;
  #read: Read;
  #data = new Uint8Array(0); // 最後に読んだところ
  #start = 0;

  constructor(size: number, read: Read) {
    this.size = size;
    this.#read = read;
  }

  bytes(at: number, length: number): Uint8Array {
    if (at < this.#start || at + length > this.#start + this.#data.length) {
      this.#data = this.#read(at, Math.max(length, CHUNK));
      this.#start = at;
      if (this.#data.length < length) throw new Error("short read");
    }
    return this.#data.subarray(at - this.#start, at - this.#start + length);
  }

  *slices(at: number, length: number, step: number): Generator<Uint8Array> {
    for (const end = at + length; at < end; at += step) yield this.bytes(at, Math.min(step, end - at));
  }
}

async function pipe(stream: CompressionStream | DecompressionStream, input: Iterable<Uint8Array>, output: Write, tick: Tick): Promise<void> {
  const writer = stream.writable.getWriter();
  const reader = stream.readable.getReader();
  let stopped = false;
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
      if (done || stopped) return;
      output(value);
    }
  };
  try {
    await Promise.all([feed(), drain()]);
  } catch (e) {
    stopped = true;
    writer.abort().catch(() => {});
    throw e;
  }
}

// ---- 圧縮 ----
// 圧縮したものを write に渡す
async function deflate(input: Input, write: Write, tick: Tick): Promise<{ size: number; crc: number }> {
  let head = GZIP_HEAD;
  let held = new Uint8Array(0); // 最後の 8 バイトは、終わるまで中身か分からない
  let size = 0;
  await pipe(new CompressionStream("gzip"), input.slices(0, input.size, 1 << 16), data => {
    const part = data.subarray(Math.min(head, data.length));
    head -= data.length - part.length;
    const ready = Math.max(0, held.length + part.length - GZIP_TAIL);
    const first = held.subarray(0, ready);
    const second = part.subarray(0, ready - first.length);
    write(first);
    write(second);
    size += ready;
    const rest = new Uint8Array(held.length + part.length - ready);
    rest.set(held.subarray(first.length));
    rest.set(part.subarray(second.length), held.length - first.length);
    held = rest;
  }, tick);
  return { size, crc: new DataView(held.buffer).getUint32(0, true) };
}

function dosTime(d: Date): number {
  const date = ((d.getFullYear() - 1980) << 9) | ((d.getMonth() + 1) << 5) | d.getDate();
  const time = (d.getHours() << 11) | (d.getMinutes() << 5) | (d.getSeconds() >> 1);
  return ((date << 16) | time) >>> 0;
}

// sources を 1 つの ZIP にして、先頭から順に write に渡す。フォルダーの名前は / で終える
// ヘッダーに大きさと CRC を書くので、ファイルは 2 回読む。tick には 2 回分のバイト数を渡す
export async function pack(sources: Source[], write: Write, tick: Tick): Promise<void> {
  if (sources.length > MAX_ITEMS) throw new ZipError("compressFailed");
  const time = dosTime(new Date());
  const central: Uint8Array[] = [];
  let at = 0;
  const put = (data: Uint8Array): void => {
    at += data.length;
    if (at > MAX_SIZE) throw new ZipError("tooLarge");
    write(data);
  };
  for (const source of sources) {
    const name = new TextEncoder().encode(source.name);
    const input = new Input(source.size, source.read);
    const { size, crc } = source.size ? await deflate(input, () => {}, tick) : { size: 0, crc: 0 };
    const method = size < source.size ? DEFLATED : STORED;
    const packed = method === DEFLATED ? size : source.size;
    // 2 つのヘッダーに共通の、版から追加領域の長さまで
    const common = new DataView(new ArrayBuffer(26));
    common.setUint16(0, 20, true);
    common.setUint16(2, UTF8, true);
    common.setUint16(4, method, true);
    common.setUint32(6, time, true);
    common.setUint32(10, crc, true);
    common.setUint32(14, packed, true);
    common.setUint32(18, source.size, true);
    common.setUint16(22, name.length, true);
    const entry = new Uint8Array(46 + name.length);
    const fields = new DataView(entry.buffer);
    fields.setUint32(0, CENTRAL, true);
    fields.setUint16(4, 20, true);
    entry.set(new Uint8Array(common.buffer), 6);
    fields.setUint32(38, source.dir ? 0x10 : 0, true);
    fields.setUint32(42, at, true);
    entry.set(name, 46);
    central.push(entry);
    const local = new Uint8Array(30 + name.length);
    new DataView(local.buffer).setUint32(0, LOCAL, true);
    local.set(new Uint8Array(common.buffer), 4);
    local.set(name, 30);
    put(local);
    if (method === DEFLATED) {
      const again = await deflate(input, put, tick);
      if (again.size !== size || again.crc !== crc) throw new ZipError("compressFailed"); // 途中で書き換えられた
    } else {
      for (const part of input.slices(0, source.size, 1 << 16)) {
        put(part);
        await tick(part.length);
      }
    }
    await tick(0);
  }
  const directory = at;
  for (const entry of central) put(entry);
  const end = new DataView(new ArrayBuffer(22));
  end.setUint32(0, END, true);
  end.setUint16(8, sources.length, true);
  end.setUint16(10, sources.length, true);
  end.setUint32(12, at - directory, true);
  end.setUint32(16, directory, true);
  put(new Uint8Array(end.buffer));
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

function viewOf(bytes: Uint8Array): DataView {
  return new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
}

function findEnd(zip: Input): number {
  const start = Math.max(0, zip.size - 22 - 0xffff);
  const view = viewOf(zip.bytes(start, zip.size - start));
  for (let at = view.byteLength - 22; at >= 0; at--) {
    if (view.getUint32(at, true) === END && at + 22 + view.getUint16(at + 20, true) === view.byteLength) return start + at;
  }
  throw new ZipError("zipBroken");
}

// 中身の一覧。展開できないものがあれば例外
export async function items(zip: Input, tick: Tick): Promise<Item[]> {
  const end = findEnd(zip);
  const last = viewOf(zip.bytes(end, 22));
  const count = last.getUint16(10, true);
  let at = last.getUint32(16, true);
  if (count === 0xffff || at === 0xffffffff || last.getUint16(4, true) !== 0) throw new ZipError("zipUnsupported");
  const out: Item[] = [];
  for (let i = 0; i < count; i++) {
    if (at + 46 > end) throw new ZipError("zipBroken");
    const entry = viewOf(zip.bytes(at, 46));
    if (entry.getUint32(0, true) !== CENTRAL) throw new ZipError("zipBroken");
    const flags = entry.getUint16(8, true);
    const method = entry.getUint16(10, true);
    const crc = entry.getUint32(16, true);
    const packed = entry.getUint32(20, true);
    const size = entry.getUint32(24, true);
    const length = entry.getUint16(28, true);
    const local = entry.getUint32(42, true);
    const next = at + 46 + length + entry.getUint16(30, true) + entry.getUint16(32, true);
    if (next > end) throw new ZipError("zipBroken");
    if (flags & 1) throw new ZipError("zipLocked");
    if ((method !== STORED && method !== DEFLATED) || packed === 0xffffffff || size === 0xffffffff || local === 0xffffffff) throw new ZipError("zipUnsupported");
    if (local + 30 + packed > end || (method === STORED && packed !== size)) throw new ZipError("zipBroken");
    const name = decodeName(zip.bytes(at + 46, length), (flags & UTF8) !== 0).replace(/\\/g, "/");
    out.push({ name, dir: name.endsWith("/"), method, crc, packed, size, at: local });
    at = next;
    await tick(0);
  }
  return out;
}

// 1 件を gzip の形に包む。無圧縮のものは、無圧縮のブロックにする
function* wrap(zip: Input, item: Item): Generator<Uint8Array> {
  const local = viewOf(zip.bytes(item.at, 30));
  const start = item.at + 30 + local.getUint16(26, true) + local.getUint16(28, true);
  if (local.getUint32(0, true) !== LOCAL || start + item.packed > zip.size) throw new ZipError("zipBroken");
  yield new Uint8Array([0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255]);
  if (item.method === DEFLATED) {
    yield* zip.slices(start, item.packed, 1 << 12); // 1000 倍に膨らむことがあるので、少しずつ渡す
  } else {
    for (const part of zip.slices(start, item.packed, 0xffff)) {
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

// 1 件の中身を、先頭から順に write に渡す
export async function unpack(zip: Input, item: Item, write: Write, tick: Tick): Promise<void> {
  let left = item.size;
  try {
    await pipe(new DecompressionStream("gzip"), wrap(zip, item), data => {
      left -= data.length;
      if (left < 0) throw new ZipError("zipBroken");
      write(data);
    }, tick);
  } catch (e) {
    throw e instanceof TypeError ? new ZipError("zipBroken") : e;
  }
}
