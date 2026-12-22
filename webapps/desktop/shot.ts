// スクリーンショット：キーで撮った画面の絵を PNG にして、クリップボードに入れる。
// 窓か範囲を選ぶときは、撮った絵を全部のウィンドウより前に出し、その上で選ぶ
import { setOverlay } from "./overlay.ts";

interface Area { x: number; y: number; width: number; height: number }
export interface Shot { select: boolean; image: ImageData; windows: Area[] } // windows は手前から。画素

const DRAG = 4; // これだけ動いたら、範囲を選んでいる

const box = document.getElementById("shot") as HTMLElement;
const picture = document.getElementById("shot-image") as HTMLCanvasElement;
const frame = document.getElementById("shot-frame") as HTMLElement;
const shades = Array.from(box.querySelectorAll<HTMLElement>(".shade")); // 選んだ所の上、下、左、右

let windows: Area[] = [];
let picked = -1; // 選んでいる窓
let start: { x: number; y: number } | null = null; // 押した所
let area: Area | null = null; // 引いた範囲
let finished: (restore: boolean) => void = () => {};

export const isPicking = (): boolean => box.classList.contains("open");

async function copy(image: ImageData): Promise<void> {
  const canvas = document.createElement("canvas");
  canvas.width = image.width;
  canvas.height = image.height;
  (canvas.getContext("2d") as CanvasRenderingContext2D).putImageData(image, 0, 0);
  const blob = await new Promise<Blob | null>(resolve => canvas.toBlob(resolve));
  if (blob) await navigator.clipboard.write([new ClipboardItem({ [blob.type]: blob })]);
}

export function copyScreen(shot: Shot): void {
  void copy(shot.image);
}

// done は、選び終えたかやめたときに呼ぶ。restore が真なら、前にいた窓に戻す
export function pick(shot: Shot, done: (restore: boolean) => void): void {
  picture.width = shot.image.width;
  picture.height = shot.image.height;
  (picture.getContext("2d") as CanvasRenderingContext2D).putImageData(shot.image, 0, 0);
  windows = shot.windows;
  picked = windows.length ? 0 : -1;
  start = area = null;
  finished = done;
  box.classList.add("open");
  show();
  setOverlay("shot", [{ x: 0, y: 0, width: box.clientWidth, height: box.clientHeight }]);
}

export function cancelPick(restore: boolean): void {
  if (!isPicking()) return;
  box.classList.remove("open");
  setOverlay("shot", []);
  picture.width = picture.height = 0;
  finished(restore);
}

function show(): void {
  const { x, y, width, height } = area ?? windows[picked] ?? { x: 0, y: 0, width: 0, height: 0 };
  const scale = box.clientWidth / picture.width;
  const [left, top, right, bottom] = [x, y, x + width, y + height].map(v => v * scale);
  const put = (node: HTMLElement, l: number, t: number, r: number, b: number): void => {
    Object.assign(node.style, { left: `${l}px`, top: `${t}px`, width: `${r - l}px`, height: `${b - t}px` });
  };
  put(shades[0], 0, 0, box.clientWidth, top);
  put(shades[1], 0, bottom, box.clientWidth, box.clientHeight);
  put(shades[2], 0, top, left, bottom);
  put(shades[3], right, top, box.clientWidth, bottom);
  put(frame, left, top, right, bottom);
}

function take(): void {
  const target = area ?? windows[picked];
  if (!target) return;
  const image = (picture.getContext("2d") as CanvasRenderingContext2D).getImageData(target.x, target.y, target.width, target.height);
  cancelPick(true);
  void copy(image);
}

// ポインターの場所（画素）
function point(e: MouseEvent): { x: number; y: number } {
  const scale = picture.width / box.clientWidth;
  const fit = (v: number, max: number): number => Math.max(0, Math.min(max, Math.round(v * scale)));
  return { x: fit(e.clientX, picture.width), y: fit(e.clientY, picture.height) };
}

box.addEventListener("mousedown", (e: MouseEvent) => {
  e.stopPropagation();
  if (e.button === 0) start = point(e);
});

box.addEventListener("mousemove", (e: MouseEvent) => {
  e.stopPropagation();
  const { x, y } = point(e);
  if (start) {
    if (!area && Math.abs(x - start.x) < DRAG && Math.abs(y - start.y) < DRAG) return;
    area = { x: Math.min(x, start.x), y: Math.min(y, start.y), width: Math.abs(x - start.x), height: Math.abs(y - start.y) };
  } else {
    const over = windows.findIndex(w => x >= w.x && x < w.x + w.width && y >= w.y && y < w.y + w.height);
    if (over === picked) return;
    picked = over;
  }
  show();
});

box.addEventListener("mouseup", (e: MouseEvent) => {
  e.stopPropagation();
  if (e.button !== 0 || !start) return;
  start = null;
  if (area && (!area.width || !area.height)) {
    area = null;
    return show();
  }
  take();
});

box.addEventListener("contextmenu", (e: MouseEvent) => {
  e.preventDefault();
  e.stopPropagation();
  cancelPick(true);
});

// 選んでいる間のキーは、ほかのキー操作より先に受け取る
window.addEventListener("keydown", (e: KeyboardEvent) => {
  if (!isPicking()) return;
  e.preventDefault();
  e.stopPropagation();
  if (e.key === "Escape") cancelPick(true);
  else if (e.key === "Enter") take();
  else if (e.key === "Tab" && windows.length && !start) {
    picked = e.shiftKey ? (picked > 0 ? picked : windows.length) - 1 : (picked + 1) % windows.length;
    show();
  }
}, true);

window.addEventListener("resize", () => cancelPick(true));
