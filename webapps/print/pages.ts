// PDF・画像・テキストを、用紙に置いたページの画素にする
import { Cancelled, type Canceller } from "./http.ts";

export interface Paper {
  width: number; // 画素
  height: number;
  dpi: number;
  margin: number; // 印刷できない縁（画素）
}

// top から rows 行の画素（RGBA、用紙の幅）を返す。読めなければ null
export type Draw = (page: number, top: number, rows: number) => Uint8Array | null;
export interface Book { pages: number; draw: Draw; missing?: boolean; rough?: boolean } // 描けなかったもの、粗く描いた画像があったか（draw のたびに変わる）

interface Size { width: number; height: number }

declare const kingy: {
  readBytes(path: string): Uint8Array | null;
  pdf: {
    open(path: string, password?: string): "read" | "password" | "unsupported" | "format" | null;
    pages(): Size[] | null;
    render(page: number, scale: number, x: number, y: number, width: number, height: number): { data: Uint8Array; width: number; missing: boolean; rough: boolean } | null;
  };
};

const POINT = 72;
const SAME = 3; // 用紙と同じ大きさとみなす差（pt）
const FONT_POINTS = 10;
const LINE_POINTS = 13;
const TEXT_MARGIN_POINTS = 56;
const BREATH = 500; // 折り返しの計算で、画面の操作を受け付ける間隔（行）

const white = (paper: Paper, rows: number): Uint8Array => new Uint8Array(paper.width * rows * 4).fill(255);

// 印刷できる範囲に収める倍率と、置く所。大きさが用紙と同じか、より小さい PDF は、そのままの大きさにする
function place(paper: Paper, width: number, height: number, grow: boolean): { scale: number; left: number; top: number } {
  const slack = (SAME * paper.dpi) / POINT;
  let scale = 1;
  if (grow || width > paper.width + slack || height > paper.height + slack) {
    scale = Math.min((paper.width - paper.margin * 2) / width, (paper.height - paper.margin * 2) / height);
  }
  return { scale, left: Math.round((paper.width - width * scale) / 2), top: Math.round((paper.height - height * scale) / 2) };
}

const lies = (width: number, height: number, paper: Size): boolean => width > height !== paper.width > paper.height && width !== height;

// kingy.pdf で開いた PDF の印刷するページを、縮めも回しもせずに置けるか。用紙の大きさは pt。ranges が null なら、すべてのページ
export function fits(paper: Size, ranges: [number, number][] | null): boolean {
  return (kingy.pdf.pages() ?? []).every(({ width, height }, i) =>
    ranges !== null && !ranges.some(([from, last]) => from <= i + 1 && i + 1 <= last) || width <= paper.width + SAME && height <= paper.height + SAME);
}

// kingy.pdf で開いた PDF
export function pdfBook(paper: Paper): Book | null {
  const sizes = kingy.pdf.pages();
  if (sizes === null) return null;
  const draw = (page: number, top: number, rows: number): Uint8Array | null => {
    const unit = paper.dpi / POINT;
    const size = sizes[page];
    const turned = lies(size.width, size.height, paper);
    const [w, h] = turned ? [size.height, size.width] : [size.width, size.height];
    const at = place(paper, w * unit, h * unit, false);
    const scale = unit * at.scale;
    const [width, height] = [Math.max(1, Math.floor(w * scale + 0.5)), Math.max(1, Math.floor(h * scale + 0.5))];
    const out = white(paper, rows);
    // 用紙の中で、ページと重なる所
    const [x0, x1] = [Math.max(0, at.left), Math.min(paper.width, at.left + width)];
    const [y0, y1] = [Math.max(top, at.top), Math.min(top + rows, at.top + height)];
    if (x0 >= x1 || y0 >= y1) return out;
    const [cw, ch] = [x1 - x0, y1 - y0];
    const [px, py] = [x0 - at.left, y0 - at.top];
    // 横長のページは、右に 90 度回して置く
    const picture = turned ? kingy.pdf.render(page, scale, py, width - px - cw, ch, cw) : kingy.pdf.render(page, scale, px, py, cw, ch);
    if (picture === null) return null;
    book.missing ||= picture.missing;
    book.rough ||= picture.rough;
    const from = new Uint32Array(picture.data.buffer, picture.data.byteOffset, picture.data.length / 4);
    const to = new Uint32Array(out.buffer);
    const across = picture.width;
    const down = from.length / across;
    for (let y = 0; y < Math.min(ch, turned ? across : down); y++) {
      const row = (y0 - top + y) * paper.width + x0;
      if (!turned) to.set(from.subarray(y * across, y * across + Math.min(cw, across)), row);
      else for (let x = Math.max(0, cw - down); x < cw; x++) to[row + x] = from[(cw - 1 - x) * across + y];
    }
    return out;
  };
  const book: Book = { pages: sizes.length, draw, missing: false, rough: false };
  return book;
}

function surface(paper: Paper): (rows: number, paint: (c: CanvasRenderingContext2D) => void) => Uint8Array {
  const canvas = document.createElement("canvas");
  return (rows: number, paint: (c: CanvasRenderingContext2D) => void): Uint8Array => {
    canvas.width = paper.width;
    canvas.height = rows;
    const c = canvas.getContext("2d") as CanvasRenderingContext2D;
    c.fillStyle = "#ffffff";
    c.fillRect(0, 0, paper.width, rows);
    paint(c);
    const { data } = c.getImageData(0, 0, paper.width, rows);
    return new Uint8Array(data.buffer, data.byteOffset, data.length);
  };
}

export async function loadImage(path: string): Promise<HTMLImageElement | null> {
  const data = kingy.readBytes(path);
  if (data === null) return null;
  const image = new Image();
  image.src = URL.createObjectURL(new Blob([data]));
  try {
    await image.decode();
    return image;
  } catch {
    return null;
  } finally {
    URL.revokeObjectURL(image.src);
  }
}

export function imageBook(image: HTMLImageElement, paper: Paper): Book {
  const band = surface(paper);
  const turned = lies(image.naturalWidth, image.naturalHeight, paper);
  const [w, h] = turned ? [image.naturalHeight, image.naturalWidth] : [image.naturalWidth, image.naturalHeight];
  const { scale, left, top: above } = place(paper, w, h, true);
  const draw = (_page: number, top: number, rows: number): Uint8Array => band(rows, (c: CanvasRenderingContext2D): void => {
    c.translate(left, above - top);
    if (turned) {
      c.translate(w * scale, 0);
      c.rotate(Math.PI / 2);
    }
    c.drawImage(image, 0, 0, image.naturalWidth * scale, image.naturalHeight * scale);
  });
  return { pages: 1, draw };
}

// 幅に入るところで折り返す。文字の幅は、1 文字ずつ測ったものを足す
async function wrap(text: string, width: number, measure: (letter: string) => number, canceller: Canceller): Promise<string[]> {
  const lines: string[] = [];
  const widths = new Map<string, number>();
  const widthOf = (letter: string): number => {
    let known = widths.get(letter);
    if (known === undefined) widths.set(letter, known = measure(letter));
    return known;
  };
  for (const line of text.replace(/\r\n?/g, "\n").replace(/\n$/, "").split(/[\n\f]/)) {
    const letters = Array.from(line.replace(/\t/g, "    "));
    let at = 0;
    do {
      let end = at;
      let space = -1;
      for (let used = 0; end < letters.length; end++) {
        used += widthOf(letters[end]);
        if (letters[end] === " ") space = end;
        if (used > width && end > at) break;
      }
      // 単語の途中で切らない
      if (end < letters.length && space > at && /[!-~]/.test(letters[end - 1]) && /[!-~]/.test(letters[end])) end = space + 1;
      lines.push(letters.slice(at, end).join(""));
      at = end;
      if (lines.length % BREATH === 0) {
        await new Promise(resolve => setTimeout(resolve, 0));
        if (canceller.cancelled) throw new Cancelled();
      }
    } while (at < letters.length);
  }
  return lines;
}

export async function textBook(text: string, paper: Paper, canceller: Canceller): Promise<Book> {
  const unit = paper.dpi / POINT;
  const margin = Math.max(paper.margin, Math.round(TEXT_MARGIN_POINTS * unit));
  const font = `${FONT_POINTS * unit}px monospace`;
  const c = document.createElement("canvas").getContext("2d") as CanvasRenderingContext2D;
  c.font = font;
  const lines = await wrap(text, paper.width - margin * 2, (letter: string): number => c.measureText(letter).width, canceller);
  const step = LINE_POINTS * unit;
  const perPage = Math.max(1, Math.floor((paper.height - margin * 2) / step));
  const band = surface(paper);
  const draw = (page: number, top: number, rows: number): Uint8Array => band(rows, (c: CanvasRenderingContext2D): void => {
    c.font = font;
    c.fillStyle = "#000000";
    c.textBaseline = "alphabetic";
    lines.slice(page * perPage, (page + 1) * perPage).forEach((line: string, i: number): void => {
      const y = margin + (i + 1) * step - step * 0.25 - top;
      if (y > -step && y < rows + step) c.fillText(line, margin, y);
    });
  });
  return { pages: Math.max(1, Math.ceil(lines.length / perPage)), draw };
}
