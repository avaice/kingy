// ページの画素を、プリンターが受け取る形式（PWG Raster・Apple Raster）にする
// どちらも、同じ行の繰り返しと、同じ画素の繰り返しを縮める（PackBits に似た）同じ方法を使う
export type Kind = "pwg" | "urf";
export type Side = "one-sided" | "two-sided-long-edge" | "two-sided-short-edge";
export type Back = "normal" | "flipped" | "rotated" | "manual-tumble"; // 裏面を、どの向きで送るか

export interface Format {
  kind: Kind;
  width: number;
  height: number;
  dpi: number;
  gray: boolean;
  side: Side;
  back: Back;
  media: string;
  points: [number, number]; // 用紙の大きさ（pt）
  pages: number;
}

const FLUSH = 1 << 16;
const PWG_HEADER = 1796;
const URF_HEADER = 32;
const SRGB = 19;
const SGRAY = 18;

const ascii = (text: string): Uint8Array => new TextEncoder().encode(text);

export function start(format: Format): Uint8Array {
  if (format.kind === "pwg") return ascii("RaS2");
  const out = new Uint8Array(12);
  out.set(ascii("UNIRAST\0"));
  new DataView(out.buffer).setUint32(8, format.pages);
  return out;
}

// 裏面の向き。[左右を逆にするか, 上下を逆にするか]
export function turn(format: Format, index: number): [boolean, boolean] {
  if (format.side === "one-sided" || index % 2 === 0) return [false, false];
  const tumble = format.side === "two-sided-short-edge";
  if (format.back === "flipped") return tumble ? [true, false] : [false, true];
  if (format.back === "manual-tumble") return [tumble, tumble];
  if (format.back === "rotated") return [!tumble, !tumble];
  return [false, false];
}

export function header(format: Format, [mirror, upside]: [boolean, boolean]): Uint8Array {
  const { width, height, dpi, gray } = format;
  const bytes = gray ? 1 : 3;
  const duplex = format.side !== "one-sided";
  const tumble = format.side === "two-sided-short-edge";
  if (format.kind === "urf") {
    const out = new Uint8Array(URF_HEADER);
    const view = new DataView(out.buffer);
    out.set([bytes * 8, gray ? 0 : 1, duplex ? (tumble ? 2 : 3) : 1, 4]);
    view.setUint32(12, width);
    view.setUint32(16, height);
    view.setUint32(20, dpi);
    return out;
  }
  const out = new Uint8Array(PWG_HEADER);
  const view = new DataView(out.buffer);
  const set = (at: number, ...values: number[]): void => values.forEach((value: number, i: number): void => view.setInt32(at + i * 4, value));
  out.set(ascii("PwgRaster"));
  set(272, duplex ? 1 : 0);
  set(276, dpi, dpi);
  set(352, format.points[0], format.points[1]);
  set(368, tumble ? 1 : 0);
  set(372, width, height);
  set(384, 8, bytes * 8, width * bytes, 0, gray ? SGRAY : SRGB);
  set(420, bytes);
  set(452, format.pages, mirror ? -1 : 1, upside ? -1 : 1);
  out.set(ascii(format.media).subarray(0, 63), 1732);
  return out;
}

export class Encoder {
  private readonly width: number;
  private readonly gray: boolean;
  private readonly mirror: boolean;
  private out = new Uint8Array(FLUSH * 2);
  private at = 0;

  constructor(format: Format, mirror: boolean) {
    this.width = format.width;
    this.gray = format.gray;
    this.mirror = mirror;
  }

  // 帯の行を送る順に縮める。rgba の行は上から
  *rows(rgba: Uint8Array, upside: boolean): Generator<Uint8Array> {
    const width = this.width;
    if (this.gray) toGray(rgba);
    const pixels = new Uint32Array(rgba.buffer, rgba.byteOffset, rgba.length / 4);
    const height = pixels.length / width;
    const line = (i: number): Uint32Array => {
      const y = upside ? height - 1 - i : i;
      return pixels.subarray(y * width, (y + 1) * width);
    };
    if (this.mirror) for (let y = 0; y < height; y++) line(y).reverse();
    for (let y = 0; y < height;) {
      const row = line(y);
      let same = 1;
      while (same < 256 && y + same < height && equal(row, line(y + same))) same++;
      this.row(row, same);
      y += same;
      if (this.at >= FLUSH) yield this.take();
    }
    if (this.at > 0) yield this.take();
  }

  private take(): Uint8Array {
    const done = this.out.slice(0, this.at);
    this.at = 0;
    return done;
  }

  private row(row: Uint32Array, same: number): void {
    const width = this.width;
    const most = this.at + width * 4 + 2; // いちばん長くなるとき
    if (most > this.out.length) {
      const bigger = new Uint8Array(most * 2);
      bigger.set(this.out.subarray(0, this.at));
      this.out = bigger;
    }
    const out = this.out;
    const gray = this.gray;
    let at = this.at;
    out[at++] = same - 1;
    let x = 0;
    while (x < width) {
      const first = row[x];
      let run = 1;
      while (run < 128 && x + run < width && row[x + run] === first) run++;
      let count = 1;
      if (run > 1 || x + 1 === width) {
        out[at++] = run - 1;
      } else {
        // 次に同じ画素が 2 つ続くまでを、そのまま並べる
        while (count < 128 && x + count < width && (x + count + 1 === width || row[x + count] !== row[x + count + 1])) count++;
        out[at++] = count === 1 ? 0 : 257 - count;
        run = count;
      }
      for (let i = x; i < x + count; i++) {
        const pixel = row[i];
        out[at++] = pixel & 255;
        if (!gray) {
          out[at++] = (pixel >>> 8) & 255;
          out[at++] = (pixel >>> 16) & 255;
        }
      }
      x += run;
    }
    this.at = at;
  }
}

function equal(a: Uint32Array, b: Uint32Array): boolean {
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

export function toGray(rgba: Uint8Array): void {
  for (let i = 0; i < rgba.length; i += 4) {
    const gray = (rgba[i] * 54 + rgba[i + 1] * 183 + rgba[i + 2] * 19 + 128) >> 8; // sRGB の明るさの重み
    rgba[i] = rgba[i + 1] = rgba[i + 2] = gray;
  }
}
