// 窓の枠。絵は canvas に描いてカーネルに渡し、重ねるのとボタンの操作はカーネルがする
export interface FrameWindow { task: number; app: string; fixed: boolean; maximized: boolean; width: number }

declare const kingy: {
  appIcon(path: string, size?: number): string | null;
  shell: {
    frame(task: number, image: ImageData, top: number, left: number, span: number): boolean;
    frameStyle(layout: { title: number; edge: number; button: number[]; gap: number; right: number; top: number; close: number; effects: number }, image: ImageData): boolean;
  };
};

// 寸法（論理）
const TITLE = 25; // 枠の上端から、アプリの画面まで
const EDGE = 2;   // 左右と下の枠の太さ（線と、そのすぐ内側の明るい線）
const BUTTON = [20, 18];
const GAP = 2;
const RIGHT = 4;
const TOP = 4;
const RADIUS = 7;
const STATES = 7; // ボタンの絵の列（カーネルと同じ並び）

const CLOSE = 40;
let tint = 62;
let gloss = true;
let effects = 0;
let last = "";

export function appearance(config: string): void {
  if (last === config && effects !== 0) return;
  last = config;
  const lines = config.split("\n");
  const value = (key: string, fallback: string): string => lines.find(s => s.startsWith(key + "="))?.slice(key.length + 1).trim() ?? fallback;
  const quality = value("quality", "auto");
  const level = quality === "full" ? 3 : quality === "standard" ? 2 : quality === "basic" ? 1 : 0;
  effects = 128 | level | (value("shadow", "1") === "1" ? 4 : 0) | (value("motion", "1") === "1" ? 8 : 0);
  const accent = ["blue", "green", "violet", "gray"].indexOf(value("accent","blue"));
  effects |= Math.max(0, accent) << 4;
  if (value("flat","0") === "1") effects |= 64;
  tint = Math.max(0, Math.min(100, Number(value("tint", "62")) || 0));
  gloss = value("gloss", "1") === "1";
  document.body.classList.toggle("still", !(effects & 8) || level === 1);
  resetFrames();
}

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
  const down = state === 4;
  const hot = state === 2 || state === 3;
  const w = which === 0 ? CLOSE : BUTTON[0];
  const h = BUTTON[1];
  if (which === 0) {
    const red = state !== 1;
    round(ctx, 0, 0, w, h, 3, "#10131a");
    round(ctx, 1, 1, w-2, h-2, 2, red ? "#ffc3ae" : "#889099");
    const bands = !red ? ["#53606c","#353b43","#22272e","#414850"] :
      down ? ["#be3923","#8f261e","#841e16","#bb3524"] :
      hot ? ["#ffb790","#ff8958","#ed3617","#ff8c4c"] : ["#ffac88","#ef7656","#b72b18","#ff623b"];
    for (let i=0; i<4; i++) {
      ctx.fillStyle = bands[i];
      ctx.fillRect(2, 2 + [0,3,7,11][i], w-4, [3,4,4,3][i]);
    }
  } else if (hot || down) {
    round(ctx,0,0,w,h,3,down ? "rgba(0,0,0,0.22)" : "rgba(255,255,255,0.10)");
  }
  ctx.fillStyle = state >= 5 ? "#93989e" : "#ffffff";
  const x = w/2-4, y = 5;
  if (which === 0) {
    for (let i=0;i<8;i++) {
      ctx.fillRect(x+i,y+i,1.5,1);
      ctx.fillRect(x+7-i,y+i,1.5,1);
    }
  } else if (which === 1) {
    ctx.fillRect(x,y,8,2);
    ctx.fillRect(x,y+7,8,1);
    ctx.fillRect(x,y+2,1,5);
    ctx.fillRect(x+7,y+2,1,5);
  } else ctx.fillRect(x,8,8,2);
}

export function setStyle(): void {
  const r = ratio();
  const [cw, ch] = [Math.round(CLOSE * r), Math.round(BUTTON[1] * r)];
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
  kingy.shell.frameStyle({ title: TITLE, edge: EDGE, button: BUTTON, gap: GAP, right: RIGHT, top: TOP, close: CLOSE, effects }, ctx.getImageData(0, 0, cw * STATES, ch * 3));
}

// ---- 枠 ----
export function desktopIcon(app: string, size: number): string | null {
  if ((size === 16 || size === 32) && ["explorer", "memo", "settings"].includes(app)) {
    return `icons/${app}-${size}.png`;
  }
  return kingy.appIcon(`apps/${app}`, size);
}

const icons = new Map<string, HTMLImageElement | null>();
const sent = new Map<number, string>(); // 窓ごとに、最後に渡した枠の中身
let redraw = (): void => {};

function icon(app: string): HTMLImageElement | null {
  if (!icons.has(app)) {
    const src = desktopIcon(app, 16);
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
  const h = TITLE + EDGE;
  // 中央を不透明な下塗りで塞がず、背面の色を透かす
  round(ctx,0,0,w,h,RADIUS,"rgba(4,6,10," + (front ? tint/100 : tint*0.0042) + ")");
  ctx.lineWidth = 1;
  for (let i=0;i<2;i++) {
    ctx.strokeStyle = i === 0 ? "rgba(0,0,0,0.8)" : front ? "rgba(255,255,255,0.46)" : "rgba(255,255,255,0.22)";
    ctx.beginPath();
    ctx.roundRect(i+.5,i+.5,w-1-i*2,h-1-i*2,RADIUS-i);
    ctx.stroke();
  }
  if (gloss) {
    for (let y=2;y<TITLE;y++) {
      ctx.fillStyle = y < 12 ? "rgba(255,255,255," + (12-y)*.016 + ")" : "rgba(0,0,0," + (25-y)*.009 + ")";
      ctx.fillRect(y<5?5:2,y,w-(y<5?10:4),1);
      ctx.fillStyle = "rgba(255,255,255,0.055)";
      ctx.fillRect(Math.floor(w*.36-y/2),y,Math.floor(w*.08),1);
      ctx.fillRect(Math.floor(w*.70-y/2),y,Math.floor(w*.03),1);
    }
  }
  // The kernel stretches the outer two pixels of the last title row
  // down the sides. They must be straight, not the bottom corner arc.
  for (const side of [0, w-EDGE]) {
    ctx.fillStyle = "rgba(0,0,0,0.78)";
    ctx.fillRect(side === 0 ? 0 : w-1, TITLE-1, 1, 1);
    ctx.fillStyle = front ? "rgba(255,255,255,0.46)" : "rgba(255,255,255,0.22)";
    ctx.fillRect(side === 0 ? 1 : w-2, TITLE-1, 1, 1);
  }
  let x = 6;
  if (img !== null) {
    ctx.drawImage(img, x, 5, 16, 16);
    x += 22;
  }
  const room = w - RIGHT - (CLOSE + 2 * BUTTON[0]) - 2 * GAP - 6 - x;
  ctx.font = "12px sans-serif";
  ctx.textBaseline = "middle";
  ctx.fillStyle = "rgba(0,0,0,0.75)";
  let text = title;
  while (text.length > 0 && ctx.measureText(text).width > room) text = text.slice(0, -1);
  ctx.fillText(text, x, 1 + TITLE / 2);
  ctx.fillStyle = "#ffffff";
  ctx.fillText(text, x, TITLE / 2);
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
    const item = document.getElementById("task-" + win.task);
    const left = item ? item.getBoundingClientRect().left | 0 : 0;
    const span = item ? item.offsetWidth : 0;
    const key = `${left}/${span}/${win.width}/${name}/${img !== null}/${r}`;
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
    if (kingy.shell.frame(win.task, ctx.getImageData(0, 0, win.width, 2 * half), top, left, span)) sent.set(win.task, key);
  }
}

// 倍率が変わったら描き直す
export function resetFrames(): void {
  sent.clear();
  setStyle();
}
