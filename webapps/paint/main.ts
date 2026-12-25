import { decode, type Decoded } from "./decode.ts";
import { fill } from "./fill.ts";
import { blank, crop, discard, resize, Picture, type Rect, type Sheet } from "./picture.ts";
import { encode } from "./png.ts";

type Vars = Record<string, string | number>;
interface Entry { name: string; dir: boolean }
interface Field extends HTMLElement { value: string }
interface List extends HTMLElement { selected: number }
interface Slider extends HTMLElement { value: number }
interface Choice { label: string; value: string }
type MenuItem = { label: string; key?: string; off?: boolean; on?: boolean; run: () => void } | "-";

declare const kingy: {
  t(key: string, vars?: Vars): string;
  readBytes(path: string): Uint8Array | null;
  writeFile(path: string, data: ArrayBuffer): boolean;
  readDir(path: string): Entry[] | null;
  createDir(path: string): boolean;
  size(path: string): number | null;
  memory(): { used: number; total: number };
  argument: string | null;
  exit(): void;
  dialog(options: { title?: string; text?: string; icon?: string; field?: string; buttons: Choice[] }): Promise<{ button: string; text: string }>;
};

const t = (key: string, vars?: Vars): string => kingy.t(key, vars);
const HOME = "pictures"; // 初めて保存するときのフォルダ
const NAME_MAX = 255;
const IMAGES = /\.(png|jpe?g|gif|webp)$/i;
const MAX_PIXELS = 4 << 20; // メモリが 256 MB のパソコンで扱える大きさ
const MAX_FILE = 32 << 20;
const COLORS = [
  "#000000", "#7f7f7f", "#880015", "#ed1c24", "#ff7f27", "#fff200", "#22b14c", "#00a2e8", "#3f48cc", "#a349a4",
  "#ffffff", "#c3c3c3", "#b97a57", "#ffaec9", "#ffc90e", "#efe4b0", "#b5e61d", "#99d9ea", "#7092be", "#c8bfe7",
];

function $(id: string): HTMLElement {
  return document.getElementById(id) as HTMLElement;
}

function make(tag: string, cls: string, text?: string): HTMLElement {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

function join(dir: string, name: string): string {
  return dir === "" ? name : `${dir}/${name}`;
}

function parent(path: string): string {
  const at = path.lastIndexOf("/");
  return at < 0 ? "" : path.slice(0, at);
}

function baseName(path: string): string {
  return path.slice(path.lastIndexOf("/") + 1);
}

// ---- 状態 ----
const paper = $("paper");
// 履歴は搭載メモリの 1/8 まで（canvas の画素は、エンジンの中と画面用の 2 か所にある）
const picture = new Picture(paper, Math.max(4 << 20, Math.min(16 << 20, kingy.memory().total * 1024 / 8 / 8)));
let path: string | null = null; // 開いているファイル。無題なら null
let saved: Sheet | null = picture.sheet; // 最後に保存したときの絵。どこにもなければ null
let busy = false; // ダイアログが開いているか、読み書きの途中
let named = false; // 上書きしてよいか。PNG 以外から開いたものと、縮めたものは別名で保存する

function name(): string {
  return path === null ? t("untitled") : baseName(path);
}

function dirty(): boolean {
  return floating !== null || picture.sheet !== saved;
}

function render(): void {
  const canvas = sizing ?? picture.sheet;
  positionGrips(Math.max(canvas.width, floating?.width ?? 0), Math.max(canvas.height, floating?.height ?? 0));
  $("s-name").textContent = sizing?.limited ? t("sizeLimit") : dirty() ? `${name()} *` : name();
  const { width, height } = selection ?? { width: picture.sheet.width, height: picture.sheet.height };
  $("s-size").textContent = t("size", { w: width, h: height });
  $("undo").classList.toggle("off", !floating && !picture.canUndo);
  $("redo").classList.toggle("off", !!floating || !picture.canRedo);
  $("crop").classList.toggle("off", selection === null);
}

function show(sheet: Sheet, file: string | null, overwrite: boolean): void {
  select(null);
  picture.reset(sheet);
  path = file;
  named = overwrite;
  saved = sheet;
  $("body").scrollTo(0, 0);
  render();
}

// ---- 道具 ----
const TOOLS = ["select", "pen", "eraser", "fill", "line", "rect", "ellipse"] as const;
type Tool = typeof TOOLS[number];
const KEYS: Record<string, Tool> = { s: "select", p: "pen", e: "eraser", f: "fill", l: "line", r: "rect", o: "ellipse" };

let tool: Tool = "pen";
let color = COLORS[0];
let width = 4;
let eraserWidth = 20;

function renderTool(): void {
  for (const id of TOOLS) $(id).classList.toggle("on", id === tool);
  const value = tool === "eraser" ? eraserWidth : width;
  ($("width") as Slider).value = value;
  $("width-value").textContent = `${value} px`;
  $("color").style.backgroundColor = color;
}

function setTool(next: Tool): void {
  finishPaste(true);
  tool = next;
  if (tool !== "select") select(null);
  renderTool();
}

// ---- 範囲選択と切り抜き ----
interface Area { x: number; y: number; width: number; height: number }
let selection: Area | null = null;

let floating: Sheet | null = null;
let moving: Point | null = null;
let sizing: { edge: string; origin: Point; width: number; height: number; limited: boolean } | null = null;

function place(x: number, y: number): void {
  if (!floating) return;
  const { width, height } = floating;
  x = Math.max(0, Math.min(x, picture.sheet.width - width));
  y = Math.max(0, Math.min(y, picture.sheet.height - height));
  $("floating").style.left = `${x}px`;
  $("floating").style.top = `${y}px`;
  select({ x, y, width, height });
}

function finishPaste(keep: boolean): void {
  if (!floating || !selection) return;
  if (keep) picture.paste(floating, selection.x, selection.y);
  $("floating").classList.remove("open");
  $("floating").replaceChildren();
  discard(floating);
  floating = moving = null;
  select(null);
}

const grips = ["e", "s", "se"].map(edge => {
  const grip = make("div", "grip " + edge);
  grip.title = t("resize");
  $("body").append(grip);
  grip.addEventListener("mousedown", (e: MouseEvent) => {
    if (busy || menuOpen || start || e.button !== 0) return;
    e.preventDefault();
    finishPaste(true);
    const { width, height } = picture.sheet;
    sizing = { edge, origin: pointOf(e), width, height, limited: false };
    select({ x: 0, y: 0, width, height });
  });
  return grip;
});

function positionGrips(w: number, h: number): void {
  const positions = [[w + 1, Math.floor(h / 2) - 5], [Math.floor(w / 2) - 5, h + 1], [w + 1, h + 1]];
  grips.forEach((grip, i) => {
    grip.style.left = `${positions[i][0]}px`;
    grip.style.top = `${positions[i][1]}px`;
  });
}

function previewSize(point: Point): void {
  if (!sizing) return;
  const { edge, origin } = sizing;
  let width = Math.max(1, picture.sheet.width + (edge === "s" ? 0 : point.x - origin.x));
  let height = Math.max(1, picture.sheet.height + (edge === "e" ? 0 : point.y - origin.y));
  sizing.limited = width * height > MAX_PIXELS;
  if (sizing.limited) {
    // 同じ比率で縮める。ただし、縮める向きに動かしていない辺は、元の長さより短くしない
    const scale = Math.sqrt(MAX_PIXELS / (width * height));
    const [minWidth, minHeight] = [Math.min(width, picture.sheet.width), Math.min(height, picture.sheet.height)];
    if (width * scale < minWidth) [width, height] = [minWidth, Math.floor(MAX_PIXELS / minWidth)];
    else if (height * scale < minHeight) [width, height] = [Math.floor(MAX_PIXELS / minHeight), minHeight];
    else [width, height] = [Math.floor(width * scale), Math.floor(height * scale)];
  }
  sizing.width = width;
  sizing.height = height;
  select({ x: 0, y: 0, width, height });
}

function finishSize(keep: boolean): void {
  if (!sizing) return;
  const { width, height } = sizing;
  sizing = null;
  if (keep) setSize(width, height);
  else select(null);
}

function setSize(width: number, height: number): void {
  if (width !== picture.sheet.width || height !== picture.sheet.height) picture.replace(resize(picture.sheet, width, height));
  select(null);
}

async function askResize(): Promise<void> {
  finishPaste(true);
  const size = await askSize(t("resizeTitle"));
  if (size) setSize(size.width, size.height);
}

function select(area: Area | null): void {
  selection = area;
  const box = $("selection");
  box.classList.toggle("open", area !== null);
  if (area !== null) {
    box.style.left = `${area.x}px`;
    box.style.top = `${area.y}px`;
    box.style.width = `${area.width}px`;
    box.style.height = `${area.height}px`;
  }
  render();
}

function cropSelection(): void {
  if (selection === null) return;
  const { x, y, width: w, height: h } = selection;
  finishPaste(true);
  selection = null;
  picture.replace(crop(picture.sheet, { x, y, w, h }));
  $("body").scrollTo(0, 0);
  select(null);
}

function undo(): void {
  if (floating) return finishPaste(false);
  picture.undo();
  select(null);
}

function redo(): void {
  if (floating) return;
  picture.redo();
  select(null);
}

// ---- 描く ----
interface Point { x: number; y: number }
let start: Point | null = null; // ボタンを押した位置
let last: Point = { x: 0, y: 0 };
let drawn: Rect[] = []; // 途中の図形を描いた範囲
let pending = 0; // 途中の図形を描く requestAnimationFrame
let end: Point = last;

function pointOf(e: MouseEvent): Point {
  const box = paper.getBoundingClientRect();
  return { x: Math.floor(e.clientX - box.left), y: Math.floor(e.clientY - box.top) };
}

// a と b を結ぶ太さ size の線が収まる範囲
function around(a: Point, b: Point, size: number): Rect {
  const pad = size / 2 + 2;
  const [x, y] = [Math.min(a.x, b.x) - pad, Math.min(a.y, b.y) - pad];
  return { x, y, w: Math.abs(a.x - b.x) + pad * 2 + 1, h: Math.abs(a.y - b.y) + pad * 2 + 1 };
}

function stroke(from: Point, to: Point): void {
  const size = tool === "eraser" ? eraserWidth : width;
  const ink = tool === "eraser" ? "#ffffff" : color;
  picture.paint([around(from, to, size)], c => {
    c.beginPath();
    if (from.x === to.x && from.y === to.y) {
      c.fillStyle = ink;
      c.arc(to.x + 0.5, to.y + 0.5, size / 2, 0, Math.PI * 2);
      c.fill();
      return;
    }
    c.strokeStyle = ink;
    c.lineWidth = size;
    c.lineCap = "round";
    c.moveTo(from.x + 0.5, from.y + 0.5);
    c.lineTo(to.x + 0.5, to.y + 0.5);
    c.stroke();
  });
}

// Shift を押している間は、直線は 45 度ごと、四角と円は縦横を同じにする
function straighten(from: Point, to: Point): Point {
  const [dx, dy] = [to.x - from.x, to.y - from.y];
  const long = Math.max(Math.abs(dx), Math.abs(dy));
  if (tool === "line") {
    if (Math.abs(dx) * 2 < Math.abs(dy)) return { x: from.x, y: to.y };
    if (Math.abs(dy) * 2 < Math.abs(dx)) return { x: to.x, y: from.y };
  }
  return { x: from.x + (dx < 0 ? -long : long), y: from.y + (dy < 0 ? -long : long) };
}

// 図形の輪郭を、細かい折れ線の点で返す（描き直す範囲を輪郭の近くだけにする）
function outline(from: Point, to: Point): Point[] {
  const corners = tool === "line" ? [from, to] : [from, { x: to.x, y: from.y }, to, { x: from.x, y: to.y }, from];
  if (tool === "ellipse") {
    const [rx, ry] = [(to.x - from.x) / 2, (to.y - from.y) / 2];
    return Array.from({ length: 65 }, (_, i) => {
      const angle = i / 32 * Math.PI;
      return { x: from.x + rx + rx * Math.cos(angle), y: from.y + ry + ry * Math.sin(angle) };
    });
  }
  const points = [from];
  for (let i = 1; i < corners.length; i++) {
    const [a, b] = [corners[i - 1], corners[i]];
    const steps = Math.ceil(Math.max(Math.abs(b.x - a.x), Math.abs(b.y - a.y), 1) / 64);
    for (let k = 1; k <= steps; k++) points.push({ x: a.x + (b.x - a.x) * k / steps, y: a.y + (b.y - a.y) * k / steps });
  }
  return points;
}

function drawShape(): void {
  pending = 0;
  if (start === null) return;
  const from = start;
  const to = end;
  picture.restore(drawn);
  const points = outline(from, to);
  drawn = points.slice(1).map((point, i) => around(points[i], point, width));
  // 太さが奇数なら画素の中心、偶数なら境目を通すと、縦横の線がぼけない
  const shift = width % 2 / 2;
  picture.paint(drawn, c => {
    c.beginPath();
    c.strokeStyle = color;
    c.lineWidth = width;
    c.lineCap = "round";
    c.lineJoin = "miter";
    if (tool === "line") {
      c.moveTo(from.x + shift, from.y + shift);
      c.lineTo(to.x + shift, to.y + shift);
    } else if (tool === "rect") {
      c.rect(from.x + shift, from.y + shift, to.x - from.x, to.y - from.y);
    } else {
      c.ellipse((from.x + to.x) / 2 + shift, (from.y + to.y) / 2 + shift, Math.abs(to.x - from.x) / 2, Math.abs(to.y - from.y) / 2, 0, 0, Math.PI * 2);
    }
    c.stroke();
  });
}

function areaOf(a: Point, b: Point): Area | null {
  const clamp = (v: number, max: number): number => Math.max(0, Math.min(v, max));
  const { width: w, height: h } = picture.sheet;
  const [left, top] = [clamp(Math.min(a.x, b.x), w), clamp(Math.min(a.y, b.y), h)];
  const [right, bottom] = [clamp(Math.max(a.x, b.x) + 1, w), clamp(Math.max(a.y, b.y) + 1, h)];
  return a.x === b.x && a.y === b.y ? null : { x: left, y: top, width: right - left, height: bottom - top };
}

function press(point: Point): void {
  if (floating && selection) {
    const x = point.x - selection.x;
    const y = point.y - selection.y;
    if (x >= 0 && y >= 0 && x < selection.width && y < selection.height) {
      moving = { x, y };
      return;
    }
    finishPaste(true);
    return;
  }
  if (tool === "select") {
    start = point;
    select(null);
    return;
  }
  picture.begin();
  if (tool === "fill") {
    try {
      fill(picture, point.x, point.y, color);
      picture.commit();
    } catch (e) {
      picture.cancel();
      if (!(e instanceof RangeError)) throw e;
      void message(t("noMemory"));
    }
    render();
    return;
  }
  start = last = end = point;
  drawn = [];
  if (tool === "pen" || tool === "eraser") stroke(point, point);
}

function drag(point: Point, straight: boolean): void {
  if (start === null) return;
  if (tool === "select") {
    select(areaOf(start, point));
  } else if (tool === "pen" || tool === "eraser") {
    if (point.x === last.x && point.y === last.y) return;
    stroke(last, point);
    last = point;
  } else {
    end = straight ? straighten(start, point) : point;
    if (pending === 0) pending = requestAnimationFrame(drawShape);
  }
}

// ボタンを離した。描いたものを決めるか、keep が false なら取り消す
function finish(keep: boolean): void {
  if (start === null) return;
  // 図形は、動かさずに離したら何も描かない
  if ((tool === "line" || tool === "rect" || tool === "ellipse") && start.x === end.x && start.y === end.y) keep = false;
  if (pending !== 0) {
    cancelAnimationFrame(pending);
    if (keep) drawShape();
    pending = 0;
  }
  start = null;
  if (tool === "select") {
    if (!keep) select(null);
    return;
  }
  if (keep) picture.commit();
  else picture.cancel();
  render();
}

function pointerDown(e: MouseEvent): void {
  if (e.button !== 0 || busy || start !== null || menuOpen) return; // メニューが開いていたら、閉じるだけ
  e.preventDefault();
  (document.activeElement as HTMLElement | null)?.blur(); // Enter をツールバーのボタンに渡さない
  press(pointOf(e));
}
paper.addEventListener("mousedown", pointerDown);
$("floating").addEventListener("mousedown", pointerDown);
document.addEventListener("mousemove", (e: MouseEvent) => {
  const point = pointOf(e);
  if (sizing) {
    if (e.buttons & 1) previewSize(point);
    else finishSize(true);
    return;
  }
  if (moving) {
    if (e.buttons & 1) place(point.x - moving.x, point.y - moving.y);
    else moving = null;
    return;
  }
  const inside = point.x >= 0 && point.y >= 0 && point.x < picture.sheet.width && point.y < picture.sheet.height;
  $("s-pos").textContent = inside ? t("pos", point) : "";
  if (start === null) return;
  if ((e.buttons & 1) === 0) finish(true);
  else drag(point, e.shiftKey);
});
document.addEventListener("mouseup", (e: MouseEvent) => {
  if (e.button === 0 && sizing) {
    previewSize(pointOf(e));
    return finishSize(true);
  }
  if (e.button === 0 && moving) {
    const point = pointOf(e);
    place(point.x - moving.x, point.y - moving.y);
    moving = null;
    return;
  }
  if (e.button !== 0 || start === null) return;
  drag(pointOf(e), e.shiftKey);
  finish(true);
});

// ---- ツールバー ----
function button(id: string, run: () => void): void {
  const e = $(id);
  const icon = make("img", "") as HTMLImageElement;
  icon.src = `icons/${id}.svg`;
  icon.width = icon.height = 16;
  icon.alt = "";
  e.append(icon);
  e.title = t(id);
  activate(e, run);
}

// クリックか、フォーカスがあるときの Enter・Space
function activate(e: HTMLElement, run: () => void): void {
  e.tabIndex = 0;
  e.addEventListener("click", () => { if (!busy) run(); });
  e.addEventListener("keydown", (k: KeyboardEvent) => {
    if (busy || (k.key !== "Enter" && k.key !== " ")) return;
    k.preventDefault();
    k.stopPropagation();
    run();
  });
}

button("undo", undo);
button("redo", redo);
button("crop", cropSelection);
for (const id of TOOLS) button(id, () => setTool(id));

$("width-label").textContent = t("width");
$("width").addEventListener("input", () => {
  const value = ($("width") as Slider).value;
  if (tool === "eraser") eraserWidth = value;
  else width = value;
  $("width-value").textContent = `${value} px`;
});

for (const value of COLORS) {
  const swatch = make("div", "swatch");
  swatch.style.backgroundColor = value;
  activate(swatch, () => {
    color = value;
    renderTool();
  });
  $("palette").append(swatch);
}

// ---- ファイル ----
// 時間のかかる処理の間、状態を出して操作を止める
async function work<T>(key: string, run: () => Promise<T>): Promise<T> {
  busy = true;
  $("s-name").textContent = t(key);
  await new Promise(resolve => setTimeout(resolve, 0)); // 文字を出してから始める
  try {
    return await run();
  } finally {
    busy = false;
    render();
  }
}

async function load(file: string): Promise<void> {
  if ((kingy.size(file) ?? 0) > MAX_FILE) return void message(t("tooLarge"));
  const decoded = await work("loading", async () => {
    const bytes = kingy.readBytes(file);
    return bytes && decode(new Blob([bytes]), MAX_PIXELS);
  });
  await showDecoded(decoded, file);
}

async function showDecoded(decoded: Decoded | null, file: string | null): Promise<void> {
  if (decoded === null) return void message(t("loadFailed"));
  const { sheet, scaled } = decoded;
  show(sheet, file, !scaled && file !== null && /\.png$/i.test(file));
  if (file === null) saved = null;
  render();
  if (scaled) await message(t("scaled", { w: sheet.width, h: sheet.height }));
}

async function write(file: string): Promise<boolean> {
  finishPaste(true);
  const sheet = picture.sheet;
  const ok = await work("saving", async () => kingy.writeFile(file, await (await encode(sheet)).arrayBuffer()));
  if (!ok) {
    void message(t("saveFailed"));
    return false;
  }
  path = file;
  named = true;
  saved = sheet;
  render();
  return true;
}

async function save(): Promise<boolean> {
  return path !== null && named ? write(path) : saveAs();
}

async function saveAs(): Promise<boolean> {
  const file = await fileDialog(true);
  return file !== null && write(file);
}

// 変更を捨ててよいか。保存するか聞く。続けてよければ true
async function settle(): Promise<boolean> {
  finishPaste(true);
  if (!dirty()) return true;
  const answer = await message(t("askSave", { name: short(name()) }), [
    { label: t("doSave"), value: "save" },
    { label: t("dontSave"), value: "discard" },
    { label: t("cancel"), value: "" },
  ]);
  if (answer === "save") return save();
  return answer === "discard";
}

async function newFile(): Promise<void> {
  if (!(await settle())) return;
  const size = await askSize(t("newTitle"));
  if (size) show(blank(size.width, size.height, "#ffffff"), null, false);
}

// 絵の大きさを聞く。やめたら null
async function askSize(title: string): Promise<{ width: number; height: number } | null> {
  let typed = `${picture.sheet.width} x ${picture.sheet.height}`;
  for (;;) {
    busy = true;
    const answer = await kingy.dialog({ title, text: t("newSize"), field: typed, buttons: [{ label: t("ok"), value: "ok" }, { label: t("cancel"), value: "" }] });
    busy = false;
    if (answer.button !== "ok") return null;
    typed = answer.text;
    const match = /^\s*(\d{1,5})\s*[x*, ]\s*(\d{1,5})\s*$/i.exec(typed);
    const [w, h] = match ? [Number(match[1]), Number(match[2])] : [0, 0];
    if (w > 0 && h > 0 && w * h <= MAX_PIXELS) return { width: w, height: h };
    await message(t("badSize", { max: MAX_PIXELS }));
  }
}

// 選んだ範囲か、なければ絵全体
async function copy(): Promise<void> {
  const area = selection;
  finishPaste(true);
  const ok = await work("copying", async () => {
    const part = area && crop(picture.sheet, { x: area.x, y: area.y, w: area.width, h: area.height });
    try {
      await navigator.clipboard.write([new ClipboardItem({ "image/png": await encode(part ?? picture.sheet) })]);
      return true;
    } catch {
      return false;
    } finally {
      if (part) discard(part);
    }
  });
  if (!ok) void message(t("copyFailed"));
}

async function fromClipboard(create: boolean): Promise<void> {
  const items = await work("loading", () => navigator.clipboard.read().catch(() => []));
  const item = items.find(i => i.types.includes("image/png"));
  if (item === undefined) return void message(t("noImage"));
  if (create && !(await settle())) return;
  if (!create) finishPaste(true);
  const over = create ? undefined : picture.sheet;
  const decoded = await work("loading", async () => decode(await item.getType("image/png"), MAX_PIXELS, over)).catch(() => null);
  if (create || !decoded) return showDecoded(decoded, null);
  const { sheet, scaled } = decoded;
  if (scaled) await message(t("scaled", { w: sheet.width, h: sheet.height }));
  setTool("select");
  floating = sheet;
  (document.activeElement as HTMLElement | null)?.blur();
  $("floating").style.width = `${sheet.width}px`;
  $("floating").style.height = `${sheet.height}px`;
  $("floating").classList.add("open");
  $("floating").replaceChildren(...sheet.tiles);
  // 範囲選択がなければ、見えている所の左上に置く
  const seen = paper.getBoundingClientRect();
  const view = $("body").getBoundingClientRect();
  place(selection?.x ?? Math.ceil(view.left - seen.left), selection?.y ?? Math.ceil(view.top - seen.top));
}

async function openFile(): Promise<void> {
  if (!(await settle())) return;
  const file = await fileDialog(false);
  if (file !== null) await load(file);
}

async function exit(): Promise<void> {
  if (await settle()) kingy.exit();
}

// ---- メニュー ----
const popup = $("popup");
let menuOpen = "";

function closeMenu(): void {
  popup.className = "";
  menuOpen = "";
  for (const m of Array.from(document.querySelectorAll(".menu"))) m.className = "menu";
}

function showMenu(x: number, y: number, entries: MenuItem[], owner: string): void {
  closeMenu();
  menuOpen = owner;
  const nodes = entries.map((entry: MenuItem): HTMLElement => {
    if (entry === "-") return make("div", "line");
    const item = make("div", `item${entry.off ? " off" : ""}${entry.on ? " on" : ""}`, entry.label);
    if (entry.key) item.append(make("kbd", "", entry.key));
    item.addEventListener("click", () => {
      if (entry.off) return;
      closeMenu();
      entry.run();
    });
    return item;
  });
  popup.replaceChildren(...nodes);
  popup.className = "open";
  popup.style.left = `${Math.max(0, Math.min(x, window.innerWidth - popup.offsetWidth))}px`;
  popup.style.top = `${y}px`;
}

function menuItems(menu: string): MenuItem[] {
  if (menu === "file") {
    return [
      { label: t("new"), key: "Ctrl+N", run: () => void newFile() },
      { label: t("newFromClipboard"), run: () => void fromClipboard(true) },
      { label: t("open"), key: "Ctrl+O", run: () => void openFile() },
      { label: t("save"), key: "Ctrl+S", run: () => void save() },
      { label: t("saveAs"), key: "Ctrl+Shift+S", run: () => void saveAs() },
      "-",
      { label: t("exit"), run: () => void exit() },
    ];
  }
  if (menu === "edit") {
    return [
      { label: t("undo"), key: "Ctrl+Z", off: !floating && !picture.canUndo, run: undo },
      { label: t("redo"), key: "Ctrl+Y", off: !!floating || !picture.canRedo, run: redo },
      "-",
      { label: t("copy"), key: "Ctrl+C", run: () => void copy() },
      { label: t("paste"), key: "Ctrl+V", run: () => void fromClipboard(false) },
      { label: t("crop"), key: "Ctrl+Shift+X", off: selection === null, run: cropSelection },
      { label: t("resizeCanvas"), run: () => void askResize() },
    ];
  }
  return Object.entries(KEYS).map(([key, id]) => ({ label: t(id), key: key.toUpperCase(), on: id === tool, run: () => setTool(id) }));
}

const menubar = $("menubar");
for (const menuName of ["file", "edit", "tools"]) {
  const menu = make("div", "menu", t(menuName));
  const open = (): void => {
    const rect = menu.getBoundingClientRect();
    showMenu(rect.left, rect.bottom, menuItems(menuName), menuName);
    menu.className = "menu open";
  };
  menu.addEventListener("mousedown", (e: MouseEvent) => {
    e.stopPropagation();
    if (busy) return;
    if (menuOpen === menuName) closeMenu();
    else open();
  });
  menu.addEventListener("mouseover", () => {
    if (menuOpen && menuOpen !== menuName) open();
  });
  menubar.append(menu);
}

// ---- メッセージ ----
// buttons の最後は、閉じたときの答え（キャンセル）
async function message(body: string, buttons: Choice[] = [{ label: t("ok"), value: "" }]): Promise<string> {
  closeMenu();
  const outer = busy;
  busy = true;
  const answer = await kingy.dialog({ title: t("title"), text: body, icon: "warning", buttons });
  busy = outer;
  return answer.button;
}

// ---- 開く・名前を付けて保存 ----
const fileList = $("file-list") as List;
const fileField = $("file-field") as Field;
let dialogDir = "";
let entries: Entry[] = [];
let answerFile: ((file: string | null) => void) | null = null;
let saving = false;

$("file-label").textContent = t("fileName");
$("file-cancel").textContent = t("cancel");

function listDir(dir: string): Entry[] | null {
  const list = kingy.readDir(dir);
  if (list === null) return null;
  const key = (e: Entry): string => (e.dir ? "0" : "1") + e.name.toLowerCase();
  return list.filter(e => e.dir || IMAGES.test(e.name)).sort((a, b) => (key(a) < key(b) ? -1 : key(a) > key(b) ? 1 : 0));
}

function enter(dir: string): boolean {
  const list = listDir(dir);
  if (list === null) return false;
  dialogDir = dir;
  entries = list;
  $("file-path").textContent = [t("userSpace"), ...dir.split("/").filter(Boolean)].join("\\");
  $("file-up").className = dir === "" ? "tool off" : "tool";
  fileList.replaceChildren(...entries.map(e => make("k-item", "", e.dir ? `${e.name}/` : e.name)));
  fileList.selected = -1;
  return true;
}

function fileDialog(save: boolean): Promise<string | null> {
  return new Promise((resolve: (file: string | null) => void) => {
    closeMenu();
    busy = true;
    saving = save;
    $("file-cap").textContent = t(save ? "saveTitle" : "openTitle");
    $("file-ok").textContent = t(save ? "saveButton" : "openButton");
    const start = path !== null ? parent(path) : kingy.readDir(HOME) !== null || kingy.createDir(HOME) ? HOME : "";
    if (!enter(start)) enter("");
    fileField.value = save && path !== null ? baseName(path).replace(IMAGES, ".png") : "";
    answerFile = (file: string | null): void => {
      $("file-veil").className = "veil";
      answerFile = null;
      busy = false;
      fileField.blur();
      resolve(file);
    };
    $("file-veil").className = "veil open";
    fileField.focus();
  });
}

function goUp(): void {
  if (dialogDir !== "") enter(parent(dialogDir));
}

// ダイアログの文は折り返さないので、長い名前は途中を省く
const short = (name: string): string => (name.length > 40 ? `${name.slice(0, 24)}…${name.slice(-12)}` : name);

function validName(file: string): boolean {
  return file.length > 0 && file.length <= NAME_MAX && /^[\x21-\x7e][\x20-\x7e]*$/.test(file) && !/[\\/:*?"<>|]/.test(file);
}

// ファイル名の欄で決めた
async function confirmFile(): Promise<void> {
  const typed = fileField.value.trim();
  if (typed === "") return;
  const hit = entries.find(e => e.name.toLowerCase() === typed.toLowerCase());
  if (hit?.dir) {
    enter(join(dialogDir, hit.name));
    fileField.value = "";
    return;
  }
  if (!saving) {
    if (!hit) return void message(t("noFile"));
    return answerFile?.(join(dialogDir, hit.name));
  }
  const file = /\.png$/i.test(typed) ? typed : `${typed}.png`;
  if (!validName(file)) return void message(t("badName"));
  const target = join(dialogDir, file);
  if (kingy.size(target) !== null) {
    const answer = await message(t("overwrite", { name: short(file) }), [
      { label: t("ok"), value: "yes" },
      { label: t("cancel"), value: "" },
    ]);
    if (answer !== "yes") return;
  }
  answerFile?.(target);
}

fileList.addEventListener("change", () => {
  const entry = entries[fileList.selected];
  if (entry && !entry.dir) fileField.value = entry.name;
});
fileList.addEventListener("open", () => {
  const entry = entries[fileList.selected];
  if (!entry) return;
  if (entry.dir) {
    enter(join(dialogDir, entry.name));
    return;
  }
  fileField.value = entry.name;
  void confirmFile();
});
fileField.addEventListener("submit", () => void confirmFile());
$("file-ok").addEventListener("click", () => void confirmFile());
$("file-cancel").addEventListener("click", () => answerFile?.(null));
$("file-x").addEventListener("click", () => answerFile?.(null));
$("file-up").addEventListener("click", goUp);

// ---- 入力 ----
const ARROWS: Record<string, [number, number]> = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] };

document.addEventListener("mousedown", (e: MouseEvent) => {
  if (!busy && !menuOpen && e.target === $("body")) finishPaste(true);
  if (!popup.contains(e.target as Node)) closeMenu();
});

document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.key === "Escape") {
    if (answerFile) answerFile(null);
    else if (menuOpen) closeMenu();
    else if (sizing) finishSize(false);
    else if (busy) return;
    else if (floating) finishPaste(false);
    else if (start) finish(false);
    else if (selection) select(null);
    return;
  }
  if (busy || start || sizing || moving) return;
  const key = e.key.toLowerCase();
  if (!e.ctrlKey) {
    if (e.altKey) return;
    if (floating && selection && Object.hasOwn(ARROWS, e.key)) {
      const [x, y] = ARROWS[e.key];
      const step = e.shiftKey ? 10 : 1;
      place(selection.x + x * step, selection.y + y * step);
      $("floating").scrollIntoView({ block: "nearest", inline: "nearest" });
      e.preventDefault();
      return;
    }
    if (key === "enter" && floating) finishPaste(true);
    else if (key === "enter" && selection) cropSelection();
    else if (Object.hasOwn(KEYS, key)) setTool(KEYS[key]);
    else return;
  } else if (key === "n") void newFile();
  else if (key === "o") void openFile();
  else if (key === "s") void (e.shiftKey ? saveAs() : save());
  else if (key === "z") (e.shiftKey ? redo : undo)();
  else if (key === "y") redo();
  else if (key === "c") void copy();
  else if (key === "v") void fromClipboard(false);
  else if (key === "x" && e.shiftKey) cropSelection();
  else return;
  closeMenu();
  e.preventDefault();
});

// 閉じるボタン。変更があれば聞いてから閉じる
window.addEventListener("beforeunload", (e: Event) => {
  if (!dirty()) return;
  e.preventDefault();
  if (!busy) void exit();
});

document.title = t("title");
renderTool();
show(blank(640, 400, "#ffffff"), null, false);
if (kingy.argument !== null) void load(kingy.argument);
