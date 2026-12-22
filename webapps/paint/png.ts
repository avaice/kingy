import { readPixels, type Sheet } from "./picture.ts";

// canvas の toBlob は圧縮しないので、行を少しずつ圧縮して PNG にする
const BAND = 32; // 一度に圧縮する行数

async function compress(format: CompressionFormat, parts: Iterable<Uint8Array>): Promise<Uint8Array> {
  const { readable, writable } = new CompressionStream(format);
  const result = new Response(readable).arrayBuffer();
  const writer = writable.getWriter();
  for (const part of parts) await writer.write(part);
  await writer.close();
  return new Uint8Array(await result);
}

function uint32(value: number): Uint8Array {
  const bytes = new Uint8Array(4);
  new DataView(bytes.buffer).setUint32(0, value);
  return bytes;
}

async function chunk(type: string, data: Uint8Array): Promise<Uint8Array[]> {
  const name = new TextEncoder().encode(type);
  // CRC-32 は、gzip の末尾に付くものを使う（JS で 1 バイトずつ計算するより速い）
  const gzip = await compress("gzip", [name, data]);
  return [uint32(data.length), name, data, gzip.slice(-8, -4).reverse()];
}

function* rows(sheet: Sheet): Iterable<Uint8Array> {
  const stride = 1 + sheet.width * 4; // 行の先頭の 1 バイトはフィルターの種類（0 はなし）
  for (let y = 0; y < sheet.height; y += BAND) {
    const h = Math.min(BAND, sheet.height - y);
    const band = new Uint8Array(stride * h);
    readPixels(sheet, { x: 0, y, w: sheet.width, h }, band, stride, 1);
    yield band;
  }
}

export async function encode(sheet: Sheet): Promise<Blob> {
  return new Blob([
    new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    ...await chunk("IHDR", new Uint8Array([...uint32(sheet.width), ...uint32(sheet.height), 8, 6, 0, 0, 0])), // 8 bit の RGBA
    ...await chunk("IDAT", await compress("deflate", rows(sheet))),
    ...await chunk("IEND", new Uint8Array(0)),
  ], { type: "image/png" });
}
