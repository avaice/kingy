// 絵。TILE 角の canvas に分けて持つ（描いたときに画面へ送り直すのは、触れた canvas だけになる）
export interface Rect { x: number; y: number; w: number; h: number }
export interface Sheet { readonly width: number; readonly height: number; readonly tiles: readonly HTMLCanvasElement[] }

export const TILE = 256;

function columns(sheet: Sheet): number {
  return Math.ceil(sheet.width / TILE);
}

export function context(canvas: HTMLCanvasElement): CanvasRenderingContext2D {
  return canvas.getContext("2d") as CanvasRenderingContext2D;
}

// 使い終わった canvas。捨てずに次に使う（要素が回収されると、直後に作った canvas が
// 前の canvas の大きさと絵を引き継ぐことがある。i3engine が要素の番号を使い回すため）
const spare: HTMLCanvasElement[] = [];

function makeTile(width: number, height: number, margin: string): HTMLCanvasElement {
  const canvas = spare.pop() ?? document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  canvas.style.margin = margin;
  return canvas;
}

// 透明な絵。color があれば、その色で塗る
export function blank(width: number, height: number, color?: string): Sheet {
  const tiles: HTMLCanvasElement[] = [];
  for (let y = 0; y < height; y += TILE) {
    for (let x = 0; x < width; x += TILE) {
      const h = Math.min(TILE, height - y);
      // 右隣は、上へ戻して並べる（スクロールバーを隠さないのは、ふつうに積んだブロックだけ）
      const canvas = makeTile(Math.min(TILE, width - x), h, `${x > 0 ? -h : 0}px 0 0 ${x}px`);
      if (color !== undefined) {
        const c = context(canvas);
        c.fillStyle = color;
        c.fillRect(0, 0, canvas.width, canvas.height);
      }
      tiles.push(canvas);
    }
  }
  return { width, height, tiles };
}

// rect にかかる canvas を、その番号・左上の位置・重なる範囲（絵の座標）と一緒に渡す
export function eachTile(sheet: Sheet, rect: Rect, run: (index: number, left: number, top: number, part: Rect) => void): void {
  const [x0, y0] = [Math.max(0, Math.floor(rect.x)), Math.max(0, Math.floor(rect.y))];
  const [x1, y1] = [Math.min(sheet.width, Math.ceil(rect.x + rect.w)), Math.min(sheet.height, Math.ceil(rect.y + rect.h))];
  if (x0 >= x1 || y0 >= y1) return;
  for (let row = Math.floor(y0 / TILE); row * TILE < y1; row++) {
    for (let column = Math.floor(x0 / TILE); column * TILE < x1; column++) {
      const [left, top] = [column * TILE, row * TILE];
      const [x, y] = [Math.max(x0, left), Math.max(y0, top)];
      run(row * columns(sheet) + column, left, top, { x, y, w: Math.min(x1, left + TILE) - x, h: Math.min(y1, top + TILE) - y });
    }
  }
}

// rect の画素を、1 行 stride バイトの out の offset から先に写す
export function readPixels(sheet: Sheet, rect: Rect, out: Uint8Array, stride: number, offset = 0): void {
  eachTile(sheet, rect, (index, left, top, part) => {
    const { data } = context(sheet.tiles[index]).getImageData(part.x - left, part.y - top, part.w, part.h);
    for (let row = 0; row < part.h; row++) {
      out.set(data.subarray(row * part.w * 4, (row + 1) * part.w * 4), offset + (part.y - rect.y + row) * stride + (part.x - rect.x) * 4);
    }
  });
}

export function crop(sheet: Sheet, rect: Rect, background?: string): Sheet {
  const result = blank(rect.w, rect.h, background);
  eachTile(sheet, rect, (index, left, top, part) => {
    const pixels = context(sheet.tiles[index]).getImageData(part.x - left, part.y - top, part.w, part.h);
    const [x, y] = [part.x - rect.x, part.y - rect.y];
    eachTile(result, { x, y, w: part.w, h: part.h }, (to, toLeft, toTop) => {
      context(result.tiles[to]).putImageData(pixels, x - toLeft, y - toTop);
    });
  });
  return result;
}

// もう使わない絵の画素を捨て、canvas を次に使えるようにする
export function discard(sheet: Sheet): void {
  for (const tile of sheet.tiles) {
    tile.width = 0;
    spare.push(tile);
  }
}

export class Picture {
  sheet: Sheet = { width: 0, height: 0, tiles: [] };
  private base: Sheet | null = null; // 描き始める前の絵
  private undos: Sheet[] = [];
  private redos: Sheet[] = [];

  private host: HTMLElement;
  private limit: number; // 履歴に残す画素の数

  constructor(host: HTMLElement, limit: number) {
    this.host = host;
    this.limit = limit;
  }

  get canUndo(): boolean { return this.undos.length > 0; }
  get canRedo(): boolean { return this.redos.length > 0; }

  // 別の絵にする。履歴は消える
  reset(sheet: Sheet): void {
    const old = [...this.undos, ...this.redos, this.sheet];
    this.undos = [];
    this.redos = [];
    this.show(sheet);
    this.release(old);
  }

  // 元に戻せる形で、別の絵にする
  replace(sheet: Sheet): void {
    const before = this.sheet;
    this.show(sheet);
    this.remember(before);
  }

  // begin から commit までが、1 回で元に戻る
  begin(): void {
    this.base = this.sheet;
    this.sheet = { ...this.sheet, tiles: [...this.sheet.tiles] };
  }

  commit(): void {
    const base = this.base;
    if (base === null) return;
    this.base = null;
    if (base.tiles.every((tile, i) => tile === this.sheet.tiles[i])) this.sheet = base;
    else this.remember(base);
  }

  cancel(): void {
    const base = this.base;
    if (base === null) return;
    const drawn = this.sheet;
    this.base = null;
    this.show(base);
    this.release([drawn]);
  }

  // rects にかかる canvas のそれぞれに draw で描く。座標は絵のもの
  paint(rects: readonly Rect[], draw: (c: CanvasRenderingContext2D) => void): void {
    const touched = new Map<number, [number, number]>();
    for (const rect of rects) eachTile(this.sheet, rect, (index, left, top) => touched.set(index, [left, top]));
    for (const [index, [left, top]] of touched) {
      const c = context(this.own(index));
      c.setTransform(1, 0, 0, 1, -left, -top);
      draw(c);
    }
  }

  // source を重ねる。はみ出すなら広げる。1 回で元に戻る
  paste(source: Sheet, x: number, y: number): void {
    const { width, height } = this.sheet;
    const [right, bottom] = [Math.max(width, x + source.width), Math.max(height, y + source.height)];
    const before = this.sheet;
    const grown = right > width || bottom > height;
    if (grown) this.show(resize(before, right, bottom));
    else this.begin();
    eachTile(source, { x: 0, y: 0, w: source.width, h: source.height }, (index, left, top, part) => {
      this.paint([{ ...part, x: x + left, y: y + top }], c => c.drawImage(source.tiles[index], x + left, y + top));
    });
    if (grown) this.remember(before);
    else this.commit();
  }

  // rects を begin のときの絵に戻す
  restore(rects: readonly Rect[]): void {
    const base = this.base;
    if (base === null) return;
    for (const rect of rects) {
      eachTile(this.sheet, rect, (index, left, top, part) => {
        if (this.sheet.tiles[index] === base.tiles[index]) return;
        const [x, y] = [part.x - left, part.y - top];
        context(this.sheet.tiles[index]).putImageData(context(base.tiles[index]).getImageData(x, y, part.w, part.h), x, y);
      });
    }
  }

  undo(): void {
    const sheet = this.undos.pop();
    if (sheet === undefined) return;
    this.redos.push(this.sheet);
    this.show(sheet);
  }

  redo(): void {
    const sheet = this.redos.pop();
    if (sheet === undefined) return;
    this.undos.push(this.sheet);
    this.show(sheet);
  }

  // 書き換えてよい canvas。begin のときのままなら写しを作って差し替える
  private own(index: number): HTMLCanvasElement {
    const old = this.sheet.tiles[index];
    if (old !== this.base?.tiles[index]) return old;
    const canvas = makeTile(old.width, old.height, old.style.margin);
    context(canvas).putImageData(context(old).getImageData(0, 0, old.width, old.height), 0, 0);
    (this.sheet.tiles as HTMLCanvasElement[])[index] = canvas;
    old.replaceWith(canvas);
    return canvas;
  }

  private show(sheet: Sheet): void {
    const old = this.sheet;
    this.sheet = sheet;
    this.host.style.width = `${sheet.width}px`;
    this.host.style.height = `${sheet.height}px`;
    if (old.width !== sheet.width || old.height !== sheet.height) this.host.replaceChildren(...sheet.tiles);
    else old.tiles.forEach((tile, i) => { if (tile !== sheet.tiles[i]) tile.replaceWith(sheet.tiles[i]); });
  }

  private remember(before: Sheet): void {
    const redos = this.redos;
    this.redos = [];
    this.undos.push(before);
    this.release(redos);
    while (this.undos.length > 1 && this.size() > this.limit) this.release(this.undos.splice(0, 1));
  }

  // 履歴だけが持つ画素の数
  private size(): number {
    const tiles = new Set(this.undos.flatMap(sheet => sheet.tiles));
    for (const tile of this.sheet.tiles) tiles.delete(tile);
    let pixels = 0;
    for (const tile of tiles) pixels += tile.width * tile.height;
    return pixels;
  }

  // sheets のうち、ほかで使っていない canvas を捨てる
  private release(sheets: readonly Sheet[]): void {
    const used = new Set([this.sheet, ...this.undos, ...this.redos].flatMap(sheet => sheet.tiles));
    const tiles = [...new Set(sheets.flatMap(sheet => sheet.tiles))].filter(tile => !used.has(tile));
    discard({ width: 0, height: 0, tiles });
  }
}

// 左上を固定し、増えた部分だけ白で埋める。元の透明部分はそのまま写す。
export function resize(sheet: Sheet, width: number, height: number): Sheet {
  return crop(sheet, { x: 0, y: 0, w: width, h: height }, "#ffffff");
}
