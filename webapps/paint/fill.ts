import { type Picture, readPixels, type Sheet, TILE } from "./picture.ts";

const NEAR = 48; // 同じ色とみなす、RGBA それぞれの差

const [CLOSED, OPEN, FILLED] = [0, 1, 2]; // 塗れない・塗れるが届いていない・塗った

function near(a: number, b: number): boolean {
  for (let shift = 0; shift < 32; shift += 8) {
    if (Math.abs((a >>> shift & 255) - (b >>> shift & 255)) > NEAR) return false;
  }
  return true;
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
    const inside = (row: number): Uint8Array => mask.subarray(1 + row * stride + left, 1 + row * stride + left + w);
    let any = false;
    for (let row = Math.max(0, top - 1); row < Math.min(height, top + h + 1) && !any; row++) any = inside(row).includes(FILLED);
    if (!any) return;

    // 縁の画素は、2 つ隣までの色を見て決める
    const wide = w + 4;
    const old = new Uint32Array(wide * (h + 4));
    readPixels(before, { x: left - 2, y: top - 2, w: wide, h: h + 4 }, new Uint8Array(old.buffer), wide * 4);
    picture.paint([{ x: left, y: top, w: 1, h: 1 }], c => {
      const image = c.getImageData(0, 0, w, h);
      const data = new Uint32Array(image.data.buffer);

      // (px, py) が縁なら塗り替える。(dx, dy) は塗った所から見た向き
      const edge = (px: number, py: number, dx: number, dy: number): void => {
        if (px < 0 || py < 0 || px >= w || py >= h) return;
        const [far, near2] = [[left + px + dx, top + py + dy], (py + 2) * wide + px + 2];
        if (far[0] < 0 || far[1] < 0 || far[0] >= width || far[1] >= height || data[py * w + px] !== old[near2]) return;
        data[py * w + px] = blend(old[near2], ground, old[near2 + dy * wide + dx], value);
      };

      for (let py = -1; py <= h; py++) {
        const row = top + py;
        if (row < 0 || row >= height) continue;
        const spans = inside(row);
        for (let from = spans.indexOf(FILLED); from >= 0; from = spans.indexOf(FILLED, from)) {
          const end = spans.indexOf(CLOSED, from);
          const to = end < 0 ? w : end;
          if (py >= 0 && py < h) data.fill(value, py * w + from, py * w + to);
          edge(from - 1, py, -1, 0);
          edge(to, py, 1, 0);
          for (const step of [-1, 1]) {
            if (py + step < 0 || py + step >= h) continue;
            const next = inside(row + step).subarray(from, to);
            for (let i = next.indexOf(CLOSED); i >= 0; i = next.indexOf(CLOSED, i + 1)) edge(from + i, py + step, 0, step);
          }
          from = to;
        }
      }
      c.putImageData(image, 0, 0);
    });
  }
}
