// 窓の枠。絵は canvas に描いてカーネルに渡し、重ねるのとボタンの操作はカーネルがする
export interface FrameWindow { task: number; app: string; fixed: boolean; maximized: boolean; width: number }

declare const kingy: {
  appIcon(path: string, size?: number): string | null;
  shell: {
    frame(task: number, image: ImageData, top: number): boolean;
    frameStyle(layout: { title: number; edge: number; button: number[]; gap: number; right: number; top: number }, image: ImageData): boolean;
  };
};

// 寸法（論理）
const TITLE = 25; // 枠の上端から、アプリの画面まで
const EDGE = 2;   // 左右と下の枠の太さ（線と、そのすぐ内側の明るい線）
const BUTTON = [20, 18];
const GAP = 2;
const RIGHT = 4;
const TOP = 4;
const RADIUS = 4;
const STATES = 7; // ボタンの絵の列（カーネルと同じ並び）

const OUTLINE = "#14161a";
const RING = "#eef1f5";
const BODY = "#000000";
const WHITE = "#ffffff";
const FRONT = { bar: "#2460b9", ink: WHITE, text: WHITE, off: "#7a9cd3", hot: "#4f84d6", down: "#1b4c96", close: ["#cf3a2b", "#7d1a10", "#e2695c"] };
const BACK = { bar: "#bcc1ca", ink: "#4a505b", text: "#555555", off: "#9298a3", hot: "#d0d4db", down: "#a3a9b3", close: ["#8a909b", "#666c78", "#a3a9b3"] };
const CLOSE_HOT = ["#e04a3a", "#7d1a10", "#e2695c"];
const CLOSE_DOWN = ["#a82a1e", "#7d1a10", "#8a2016"];

const ratio = (): number => window.devicePixelRatio || 1;

function canvas(width: number, height: number): CanvasRenderingContext2D {
  const node = document.createElement("canvas");
  node.width = width;
  node.height = height;
  return node.getContext("2d") as CanvasRenderingContext2D;
}

function round(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number | number[], color: string): void {
  ctx.fillStyle = color;
  ctx.beginPath();
  ctx.roundRect(x, y, w, h, r);
  ctx.fill();
}

// ---- ボタン ----
// which: 0 閉じる・1 最大化・2 最小化。state: 0 前面・1 背面・2 乗った（前面）・3 乗った（背面）・4 押した・5 使えない（前面）・6 使えない（背面）
function drawButton(ctx: CanvasRenderingContext2D, which: number, state: number): void {
  const front = state === 0 || state === 2 || state === 4 || state === 5;
  const colors = front ? FRONT : BACK;
  const down = state === 4;
  const [w, h] = BUTTON;
  let ink = which === 0 ? WHITE : state >= 5 ? colors.off : colors.ink;
  if (which === 0) {
    const [face, edge, top] = down ? CLOSE_DOWN : state === 2 ? CLOSE_HOT : state === 3 ? FRONT.close : colors.close;
    round(ctx, 0, 0, w, h, 3, edge);
    round(ctx, 1, 1, w - 2, h - 2, 2, top);
    round(ctx, 1, 2, w - 2, h - 3, [0, 0, 2, 2], face);
  } else if (state === 2 || state === 3 || down) {
    round(ctx, 0, 0, w, h, 3, down ? FRONT.down : colors.hot);
    if (down) ink = FRONT.ink;
  }
  // 印（10×10）
  const [x, y] = [5, 4 + (down ? 1 : 0)];
  ctx.fillStyle = ink;
  if (which === 0) {
    for (let row = 0; row < 10; row++) {
      const from = Math.min(row, 9 - row);
      ctx.fillRect(x + from, y + row, 2, 1);
      ctx.fillRect(x + 8 - from, y + row, 2, 1);
    }
  } else if (which === 1) {
    ctx.fillRect(x, y, 10, 2);
    ctx.fillRect(x, y + 9, 10, 1);
    ctx.fillRect(x, y + 2, 1, 7);
    ctx.fillRect(x + 9, y + 2, 1, 7);
  } else {
    ctx.fillRect(x + 1, y + 7, 8, 2);
  }
}

export function setStyle(): void {
  const r = ratio();
  const [cw, ch] = [Math.round(BUTTON[0] * r), Math.round(BUTTON[1] * r)];
  const ctx = canvas(cw * STATES, ch * 3);
  for (let which = 0; which < 3; which++) {
    for (let state = 0; state < STATES; state++) {
      ctx.save();
      ctx.translate(state * cw, which * ch);
      ctx.scale(r, r);
      drawButton(ctx, which, state);
      ctx.restore();
    }
  }
  kingy.shell.frameStyle({ title: TITLE, edge: EDGE, button: BUTTON, gap: GAP, right: RIGHT, top: TOP }, ctx.getImageData(0, 0, cw * STATES, ch * 3));
}

// ---- 枠 ----
const icons = new Map<string, HTMLImageElement | null>();
const sent = new Map<number, string>(); // 窓ごとに、最後に渡した枠の中身
let redraw = (): void => {};

function icon(app: string): HTMLImageElement | null {
  if (!icons.has(app)) {
    const src = kingy.appIcon(`apps/${app}`, 16);
    if (src === null) {
      icons.set(app, null);
    } else {
      const img = new Image();
      img.addEventListener("load", () => {
        icons.set(app, img);
        sent.clear();
        redraw();
      });
      img.src = src;
      icons.set(app, null);
    }
  }
  return icons.get(app) ?? null;
}

// 高さ TITLE + EDGE の窓として描く（論理）
function drawFrame(ctx: CanvasRenderingContext2D, w: number, title: string, img: HTMLImageElement | null, front: boolean): void {
  const colors = front ? FRONT : BACK;
  const h = TITLE + EDGE;
  round(ctx, 0, 0, w, h, RADIUS, OUTLINE);
  round(ctx, 1, 1, w - 2, h - 2, RADIUS - 1, RING);
  round(ctx, EDGE, EDGE, w - 2 * EDGE, h - 2 * EDGE, RADIUS - EDGE, BODY);
  round(ctx, EDGE, EDGE, w - 2 * EDGE, TITLE - EDGE, [RADIUS - EDGE, RADIUS - EDGE, 0, 0], colors.bar);
  let x = 9;
  if (img !== null) {
    ctx.drawImage(img, x, 5, 16, 16);
    x += 22;
  }
  const room = w - RIGHT - 3 * BUTTON[0] - 2 * GAP - 6 - x;
  ctx.font = "13px sans-serif";
  ctx.textBaseline = "middle";
  ctx.fillStyle = colors.text;
  let text = title;
  while (text.length > 0 && ctx.measureText(text).width > room) text = text.slice(0, -1);
  ctx.fillText(text, x, 1 + TITLE / 2);
}

// 窓の枠の絵を、変わったものだけ渡す
export function updateFrames(list: FrameWindow[], title: (app: string) => string, again: () => void): void {
  redraw = again;
  const r = ratio();
  const top = Math.round(TITLE * r);
  const edge = Math.round(EDGE * r);
  const half = top + edge;
  for (const task of Array.from(sent.keys())) {
    if (!list.some(w => w.task === task)) sent.delete(task);
  }
  for (const win of list) {
    if (win.width <= 0) continue;
    const img = icon(win.app);
    const name = title(win.app);
    const key = `${win.width}/${name}/${img !== null}/${r}`;
    if (sent.get(win.task) === key) continue;
    const ctx = canvas(win.width, 2 * half);
    const w = win.width / r;
    for (const [i, front] of [[0, true], [1, false]] as const) {
      // 上の枠は上から top 行、下の枠は下から edge 行を写す
      for (const [y, rows, shift] of [[0, top, 0], [top, edge, half - (TITLE + EDGE) * r]]) {
        ctx.save();
        ctx.beginPath();
        ctx.rect(0, i * half + y, win.width, rows);
        ctx.clip();
        ctx.translate(0, i * half + shift);
        ctx.scale(r, r);
        drawFrame(ctx, w, name, img, front);
        ctx.restore();
      }
    }
    if (kingy.shell.frame(win.task, ctx.getImageData(0, 0, win.width, 2 * half), top)) sent.set(win.task, key);
  }
}

// 倍率が変わったら描き直す
export function resetFrames(): void {
  sent.clear();
  setStyle();
}
