// IPP（RFC 8010・8011）の要求を組み立て、返事を読む。通信は printer.ts
const VERSION = [2, 0];
const OPERATION_GROUP = 1;
const JOB_GROUP = 2;
const END = 3;
const COLLECTION = 0x34;
const COLLECTION_END = 0x37;

export const Operation = { print: 0x02, cancel: 0x08, job: 0x09, printer: 0x0b };

export const integer = (value: number): Value => ({ tag: 0x21, bytes: number(value) });
export const range = (from: number, to: number): Value => ({ tag: 0x33, bytes: [...number(from), ...number(to)] });
export const resolution = (dpi: number): Value => ({ tag: 0x32, bytes: [...number(dpi), ...number(dpi), 3] });
export const name = (value: string): Value => ({ tag: 0x42, bytes: text(value) });
export const keyword = (value: string): Value => ({ tag: 0x44, bytes: text(value) });
export const uri = (value: string): Value => ({ tag: 0x45, bytes: text(value) });
const charset = (value: string): Value => ({ tag: 0x47, bytes: text(value) });
const language = (value: string): Value => ({ tag: 0x48, bytes: text(value) });
export const mimeType = (value: string): Value => ({ tag: 0x49, bytes: text(value) });

export interface Value { tag: number; bytes: number[] }
export type Attributes = [string, ...Value[]][];

// 整数は数、範囲は [下, 上]、解像度は [横, 縦]（dpi）、ほかは文字列
export type Parsed = number | boolean | number[] | string;
export interface Reply { status: number; attributes: Map<string, Parsed[]> }

function number(value: number): number[] {
  return [value >>> 24, (value >>> 16) & 255, (value >>> 8) & 255, value & 255];
}

function text(value: string): number[] {
  return Array.from(new TextEncoder().encode(value));
}

function group(tag: number, attributes: Attributes): number[] {
  const out = [tag];
  for (const [key, ...values] of attributes) {
    values.forEach((value: Value, i: number): void => {
      const label = i === 0 ? text(key) : []; // 2 つ目からの値は、名前を空にする
      out.push(value.tag, label.length >> 8, label.length & 255, ...label, value.bytes.length >> 8, value.bytes.length & 255, ...value.bytes);
    });
  }
  return out;
}

// 印刷する中身は、この後ろに続けて送る
export function request(operation: number, printer: string, attributes: Attributes, job: Attributes = []): Uint8Array {
  const common: Attributes = [
    ["attributes-charset", charset("utf-8")],
    ["attributes-natural-language", language("en")],
    ["printer-uri", uri(printer)],
  ];
  return new Uint8Array([
    ...VERSION, operation >> 8, operation & 255, ...number(1),
    ...group(OPERATION_GROUP, common.concat(attributes)),
    ...(job.length > 0 ? group(JOB_GROUP, job) : []),
    END,
  ]);
}

function parse(tag: number, view: DataView): Parsed {
  if ((tag === 0x21 || tag === 0x23) && view.byteLength === 4) return view.getInt32(0);
  if (tag === 0x22 && view.byteLength === 1) return view.getUint8(0) !== 0;
  if (tag === 0x33 && view.byteLength === 8) return [view.getInt32(0), view.getInt32(4)];
  if (tag === 0x32 && view.byteLength === 9) {
    const unit = view.getUint8(8) === 4 ? 2.54 : 1; // 4 は 1 cm あたり
    return [Math.round(view.getInt32(0) * unit), Math.round(view.getInt32(4) * unit)];
  }
  return new TextDecoder().decode(view);
}

// 形が正しくなければ null。入れ子（collection）の中身は読み飛ばす
export function read(data: Uint8Array): Reply | null {
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  if (data.length < 9) return null;
  const attributes = new Map<string, Parsed[]>();
  let at = 8;
  let values: Parsed[] = [];
  let depth = 0;
  while (at < data.length) {
    const tag = data[at++];
    if (tag === END) return { status: view.getUint16(2), attributes };
    if (tag < 0x10) continue;
    if (at + 2 > data.length) return null;
    const label = view.getUint16(at);
    at += 2;
    if (at + label + 2 > data.length) return null;
    const key = new TextDecoder().decode(data.subarray(at, at + label));
    at += label;
    const length = view.getUint16(at);
    at += 2;
    if (at + length > data.length) return null;
    if (key !== "" && depth === 0) {
      values = [];
      if (!attributes.has(key)) attributes.set(key, values);
    }
    if (tag === COLLECTION) depth++;
    else if (tag === COLLECTION_END) depth--;
    else if (depth === 0 && tag >= 0x20) values.push(parse(tag, new DataView(data.buffer, data.byteOffset + at, length)));
    at += length;
  }
  return null;
}
