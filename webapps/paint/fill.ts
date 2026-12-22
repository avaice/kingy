import { type Picture, readPixels, type Sheet, TILE } from "./picture.ts";

const NEAR = 48; // 同じ色とみなす、RGBA それぞれの差

const [CLOSED, OPEN, FILLED] = [0, 1, 2]; // 塗れない・塗れるが届いていない・塗った

function near(a: number, b: number): boolean {
  for (let shift = 0; shift < 32; shift += 8) {
    if (Math.abs((a >>> shift & 255) - (b >>> shift & 255)) > NEAR) return false;
  }
  return true;
}

// RGBA の差の合計
function distance(a: number, b: number): number {
  let sum = 0;
  for (let shift = 0; shift < 32; shift += 8) sum += Math.abs((a >>> shift & 255) - (b >>> shift & 255));
  return sum;
}

// 線の縁の、ぼかしの画素 pixel を塗り替える。pixel が地の色 ground と線の色 ink の間にあれば、地の分だけ color にする
function blend(pixel: number, ground: number, ink: number, color: number): number {
  let [dot, length] = [0, 0];
  for (let shift = 0; shift < 32; shift += 8) {
    const [from, to] = [ink >>> shift & 255, ground >>> shift & 255];
    dot += ((pixel >>> shift & 255) - from) * (to - from);
    length += (to - from) ** 2;
  }
  if (length === 0 || dot <= 0) return pixel;
  const share = Math.min(1, dot / length);
  let result = 0;
  for (let shift = 0; shift < 32; shift += 8) {
    const value = (pixel >>> shift & 255) + share * ((color >>> shift & 255) - (ground >>> shift & 255));
    result += Math.max(0, Math.min(255, Math.round(value))) * 2 ** shift;
  }
  return result;
}

// (x, y) とつながった、同じ色の所を塗る。picture.begin の後で呼ぶ
export function fill(picture: Picture, x: number, y: number, color: string): void {
  const { width, height } = picture.sheet;
  const before: Sheet = { width, height, tiles: [...picture.sheet.tiles] };
  const value = parseInt(`ff${color.slice(5, 7)}${color.slice(3, 5)}${color.slice(1, 3)}`, 16); // メモリの並びは RGBA

  // 絵の画素。行の右に CLOSED を 1 つ置き、探すときに行をまたがないようにする
  const stride = width + 1;
  const mask = new Uint8Array(1 + stride * height);
  const known = new Uint8Array(height); // mask に入れた行
  const line = new Uint32Array(width);
  const readLine = (row: number): void => readPixels(before, { x: 0, y: row, w: width, h: 1 }, new Uint8Array(line.buffer), width * 4);
  readLine(y);
  const ground = line[x];

  function look(row: number): void {
    known[row] = 1;
    readLine(row);
    let at = 1 + row * stride;
    let [last, state] = [ground, OPEN];
    for (let i = 0; i < width; i++, at++) {
      const pixel = line[i];
      if (pixel !== last) {
        last = pixel;
        state = near(pixel, ground) ? OPEN : CLOSED;
      }
      mask[at] = state;
    }
  }

  look(y);
  const seeds = [1 + y * stride + x];
  for (let seed = seeds.pop(); seed !== undefined; seed = seeds.pop()) {
    if (mask[seed] !== OPEN) continue;
    const left = mask.lastIndexOf(CLOSED, seed) + 1;
    const right = mask.indexOf(CLOSED, seed);
    mask.fill(FILLED, left, right);
    const row = Math.floor((left - 1) / stride);
    for (const step of [-1, 1]) {
      if (row + step < 0 || row + step >= height) continue;
      if (known[row + step] === 0) look(row + step);
      const start = left + step * stride;
      const part = mask.subarray(start, right + step * stride);
      for (let i = part.indexOf(OPEN); i >= 0; i = part.indexOf(OPEN, i)) {
        seeds.push(start + i);
        i = part.indexOf(CLOSED, i);
        if (i < 0) break;
      }
    }
  }

  for (let top = 0; top < height; top += TILE) {
    for (let left = 0; left < width; left += TILE) paintTile(left, top);
  }

  function paintTile(left: number, top: number): void {
    const [w, h] = [Math.min(TILE, width - left), Math.min(TILE, height - top)];
    // 隣の canvas で塗った所の縁もあるので、左右を 1 列広く見る（絵の外は CLOSED）
    const inside = (row: number): Uint8Array => mask.subarray(row * stride + left, row * stride + left + w + 2);
    let any = false;
    for (let row = Math.max(0, top - 1); row < Math.min(height, top + h + 1) && !any; row++) any = inside(row).includes(FILLED);
    if (!any) return;

    // 縁の画素は、隣の色も見て決める
    const wide = w + 2;
    const old = new Uint32Array(wide * (h + 2));
    readPixels(before, { x: left - 1, y: top - 1, w: wide, h: h + 2 }, new Uint8Array(old.buffer), wide * 4);
    picture.paint([{ x: left, y: top, w: 1, h: 1 }], c => {
      const image = c.getImageData(0, 0, w, h);
      const data = new Uint32Array(image.data.buffer);

      // 塗った所の隣 (px, py) を塗り替える。線の色は、まわりで地の色から一番遠いもの
      const edge = (px: number, py: number): void => {
        if (px < 0 || py < 0 || px >= w || py >= h) return;
        const at = (py + 1) * wide + px + 1;
        let [ink, most] = [ground, 0];
        for (const [dx, dy] of [[-1, 0], [1, 0], [0, -1], [0, 1]]) {
          const [x, y] = [left + px + dx, top + py + dy];
          if (x < 0 || y < 0 || x >= width || y >= height) continue;
          const pixel = old[at + dy * wide + dx];
          const far = distance(pixel, ground);
          if (far > most) [ink, most] = [pixel, far];
        }
        data[py * w + px] = blend(old[at], ground, ink, value);
      };

      for (let py = -1; py <= h; py++) {
        const row = top + py;
        if (row < 0 || row >= height) continue;
        const spans = inside(row);
        for (let from = spans.indexOf(FILLED); from >= 0; from = spans.indexOf(FILLED, from)) {
          const end = spans.indexOf(CLOSED, from);
          const to = end < 0 ? w + 2 : end;
          if (py >= 0 && py < h) data.fill(value, py * w + Math.max(0, from - 1), py * w + Math.min(w, to - 1));
          edge(from - 2, py);
          edge(to - 1, py);
          for (const step of [-1, 1]) {
            if (py + step < 0 || py + step >= h) continue;
            const next = inside(row + step).subarray(from, to);
            for (let i = next.indexOf(CLOSED); i >= 0; i = next.indexOf(CLOSED, i + 1)) edge(from + i - 1, py + step);
          }
          from = to;
        }
      }
      c.putImageData(image, 0, 0);
    });
  }
}
