import { type Entry, type Tick, copyAll, deleteAll, deleteSource, exists, join, list, split } from "./fs.ts";
import { Input, type Source as ZipSource, ZipError, items as zipItems, pack, unpack } from "./zip.ts";

type Vars = Record<string, string | number>;
interface Clip { path: string; dir: boolean; cut: boolean }
interface Choice { label: string; value: string }
interface Mods { shift: boolean; ctrl: boolean }
type MenuItem = { label: string; key?: string; off?: boolean; icon?: string; now?: boolean; run?: () => void } | "-";

declare const kingy: {
  t(key: string, vars?: Vars): string;
  open(path: string): number; // 0 開いた、1 アプリがない、2 開けなかった、3 開くアプリの権限がない
  openers(path: string): unknown[];
  launch(app: string, argument: string): boolean;
  createDir(path: string): boolean;
  readDir(path: string): Entry[] | null;
  readFile(path: string): string | null;
  readBytes(path: string, offset?: number, length?: number): Uint8Array | null;
  revision(): string;
  writeFile(path: string, data: string | Uint8Array): boolean;
  appendFile(path: string, data: string | Uint8Array): boolean;
  size(path: string): number | null;
  appIcon(path: string): string | null;
  appTitle(path: string): string | null;
  argument: string | null;
  exit(): void;
  drives(): Drive[];
  dialog(options: { title?: string; text: string; icon?: string; field?: string; buttons: Choice[]; default?: number }): Promise<{ button: string; text: string }>;
};

const t = (key: string, vars?: Vars): string => kingy.t(key, vars);
const ROW = 20;
const NAME_MAX = 255;
const EXTENSION_MAX = 16; // これより長ければ、拡張子とみなさない（. を含む）
const PATH_MAX = 1024; // UTF-8 のバイト数（syscall.rs の MAX_PATH）

function $(id: string): HTMLElement {
  return document.getElementById(id) as HTMLElement;
}

function make(tag: string, cls: string, text?: string): HTMLElement {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

function icon(src: string, url = false): HTMLElement {
  const e = make("img", "icon");
  e.setAttribute("src", url ? src : `icons/${src}-16.png`);
  e.setAttribute("width", "16");
  e.setAttribute("height", "16");
  e.setAttribute("alt", "");
  return e;
}

// ---- 状態 ----
interface Drive { path: string; label: string }

let path = "";
let drives: Drive[] = kingy.drives();
let items: Entry[] = [];
let sizes: Record<string, number | null> = {};
let selected: string[] = [];
let cursor = -1;
let anchor = -1;
let clip: Clip[] = [];
let past: string[] = [];
let future: string[] = [];
let expanded: string[] = [""];
let top = 0; // 一覧のスクロール（画素）
let treeTop = 0;
let lastClick = { name: "", time: 0 };
let busy = false; // ダイアログが開いている
let job: Job | null = null; // 進行中のコピー・移動・圧縮・展開など

const rowsBox = $("rows");
const rowsIn = $("rows-in");
const treeBox = $("tree");
const treeIn = $("tree-in");

// ---- 文字 ----
$("h-name").textContent = t("name");
$("h-size").textContent = t("size");
for (const id of ["back", "forward", "up"]) $(id).setAttribute("title", t(id));

function formatSize(bytes: number): string {
  const kb = String(Math.max(1, Math.ceil(bytes / 1024)));
  return `${bytes === 0 ? "0" : kb.replace(/\B(?=(\d{3})+$)/g, ",")} KB`;
}

function sizeOf(name: string): number | null {
  if (!(name in sizes)) sizes[name] = kingy.size(join(path, name));
  return sizes[name];
}

// ---- ショートカット ----
// ○○.link の 1 行目が指し先。開くのはカーネル
const LINK = ".link";
const DESKTOP = "desktop";
let targets: Record<string, string | null> = {};

function isLink(name: string, dir: boolean): boolean {
  return !dir && name.length > LINK.length && name.toLowerCase().endsWith(LINK);
}

// ダイアログの文は折り返さないので、長い名前は途中を省く
const short = (name: string): string => (name.length > 40 ? `${name.slice(0, 24)}…${name.slice(-12)}` : name);

// 画面に出す名前
function shown(name: string, dir: boolean): string {
  return isLink(name, dir) ? name.slice(0, -LINK.length) : name;
}

function linkTarget(p: string): string | null {
  return kingy.readFile(p)?.split("\n")[0].trim() || null;
}

function fileIcon(name: string, dir: boolean): string {
  return dir ? "folder" : name.endsWith(".txt") ? "text-file" : "file";
}

// ショートカットは、指し先の絵に矢印を重ねる
// アプリのファイルは、自分のアイコンを出す。拡張子のないものだけ調べる
const appIcons = new Map<string, string | null>();
function appIcon(p: string, name: string): string | null {
  if (name.includes(".")) return null;
  const key = `${p}\n${name}`;
  if (!appIcons.has(key)) appIcons.set(key, kingy.appIcon(join(p, name)));
  return appIcons.get(key) ?? null;
}

function entryIcon(e: Entry): HTMLElement {
  if (!isLink(e.name, e.dir)) {
    const own = e.dir ? null : appIcon(path, e.name);
    return own === null ? icon(fileIcon(e.name, e.dir)) : icon(own, true);
  }
  if (!(e.name in targets)) targets[e.name] = linkTarget(join(path, e.name));
  const target = targets[e.name];
  const box = make("span", "ico");
  const arrow = icon("link");
  arrow.classList.add("arrow-mark");
  box.append(icon(target === null ? "file" : fileIcon(target, kingy.readDir(target) !== null)), arrow);
  return box;
}

// sources を指すショートカットを dir に作る。ショートカットは指し先を写す
function createLinks(sources: Source[], dir: string): void {
  if (dir === DESKTOP && !exists(DESKTOP)) kingy.createDir(DESKTOP);
  const names: string[] = [];
  let failed = false;
  for (const c of sources) {
    const target = (isLink(split(c.path)[1], c.dir) ? linkTarget(c.path) : null) ?? c.path;
    // アプリへのショートカットは、アプリの名前にする
    const app = c.path.startsWith("apps/") ? kingy.appTitle(c.path)?.replace(/[/\\]/g, " ") : null;
    const base = app || shown(split(c.path)[1], c.dir);
    let name = "";
    for (let n = 1; name === "" || exists(join(dir, name)); n++) {
      const suffix = n === 1 ? "" : ` ${n}`;
      name = `${base.slice(0, NAME_MAX - LINK.length - suffix.length)}${suffix}${LINK}`;
    }
    if (kingy.writeFile(join(dir, name), target)) names.push(name);
    else failed = true;
  }
  update(path, dir === path ? names : selected);
  if (failed) void alertBox(t("createFailed"));
}

// ---- 一覧 ----
function maxTop(): number {
  return Math.max(0, items.length * ROW - rowsBox.clientHeight);
}

function revealCursor(): void {
  const height = rowsBox.clientHeight;
  if (cursor * ROW < top) top = cursor * ROW;
  else if ((cursor + 1) * ROW > top + height) top = (cursor + 1) * ROW - height;
  top = Math.max(0, Math.min(top, maxTop()));
}

function renderList(): void {
  top = Math.max(0, Math.min(top, maxTop()));
  const height = rowsBox.clientHeight;
  const first = Math.floor(top / ROW);
  const last = Math.min(items.length, Math.ceil((top + height) / ROW));
  const rows: HTMLElement[] = [];
  for (let i = first; i < last; i++) {
    const item = items[i];
    const row = make("div", selected.includes(item.name) ? "row sel" : "row");
    row.setAttribute("data-index", String(i));
    if (item.dir) {
      const dir = join(path, item.name);
      row.setAttribute("data-dir", dir);
      if (carry?.to === dir) row.classList.add("drop");
    }
    const name = make("span", "c name");
    const label = make("span", "label");
    label.append(entryIcon(item), shown(item.name, item.dir));
    name.append(label);
    const size = make("span", "c size", item.dir ? "" : formatSize(sizeOf(item.name) ?? 0));
    row.append(name, size);
    row.addEventListener("mousedown", (e: MouseEvent) => rowDown(i, e));
    row.addEventListener("contextmenu", (e: MouseEvent) => {
      e.preventDefault();
      showMenu(e.clientX, e.clientY, itemMenu(item));
    });
    rows.push(row);
  }
  rowsIn.style.marginTop = `${-(top % ROW)}px`;
  rowsIn.replaceChildren(...rows);
  renderScroll();
}

function renderScroll(): void {
  const thumb = $("thumb");
  const space = $("track").clientHeight;
  const max = maxTop();
  if (max === 0 || space === 0) {
    thumb.style.display = "none";
    return;
  }
  const size = Math.max(16, Math.round((space * rowsBox.clientHeight) / (items.length * ROW)));
  thumb.style.display = "block";
  thumb.style.height = `${size}px`;
  thumb.style.top = `${Math.round(((space - size) * top) / max)}px`;
}

function scrollTo(y: number): void {
  const next = Math.max(0, Math.min(y, maxTop()));
  if (next === top) return;
  top = next;
  renderList();
}

function renderCount(): void {
  $("s-count").textContent = job ? t(job.label, { n: job.percent }) : t("items", { n: items.length });
}

function renderStatus(): void {
  renderCount();
  $("s-sel").textContent = selected.length ? t("selected", { n: selected.length }) : "";
  let bytes = 0;
  let files = 0;
  for (const name of selected) {
    const entry = items.find(e => e.name === name);
    if (entry && !entry.dir) {
      bytes += sizeOf(name) ?? 0;
      files++;
    }
  }
  $("s-size").textContent = files ? formatSize(bytes) : "";
}

// ---- 選択 ----
function select(index: number, mods: Mods): void {
  if (index < 0 || index >= items.length) return;
  if (mods.shift && anchor >= 0) {
    const [a, b] = anchor < index ? [anchor, index] : [index, anchor];
    const range = items.slice(a, b + 1).map(e => e.name);
    selected = mods.ctrl ? selected.concat(range.filter(n => !selected.includes(n))) : range;
  } else if (mods.ctrl) {
    const name = items[index].name;
    selected = selected.includes(name) ? selected.filter(n => n !== name) : selected.concat(name);
    anchor = index;
  } else {
    selected = [items[index].name];
    anchor = index;
  }
  cursor = index;
  revealCursor();
  renderList();
  renderStatus();
}

function selectedEntries(): Entry[] {
  return items.filter(e => selected.includes(e.name));
}

function rowDown(index: number, e: MouseEvent): void {
  const name = items[index].name;
  closeMenu();
  if (e.button === 2) {
    if (!selected.includes(name)) select(index, { shift: false, ctrl: false });
    return;
  }
  const now = Date.now();
  const again = lastClick.name === name && now - lastClick.time < 500 && !e.shiftKey && !e.ctrlKey;
  lastClick = again ? { name: "", time: 0 } : { name, time: now };
  // 選択中の行は、ドラッグしなかったときに mouseup で選び直す
  if (!again && !e.shiftKey && selected.includes(name)) return;
  select(index, { shift: e.shiftKey, ctrl: again ? false : e.ctrlKey });
  if (again) {
    endBand();
    endCarry();
    openSelected();
  }
}

// ---- 範囲選択 ----
// y は一覧の中身の座標、px と py はポインタの画面座標
interface Band { x: number; y: number; startX: number; startY: number; px: number; py: number; ctrl: boolean; shift: boolean; base: string[]; on: boolean }
let band: Band | null = null;
let bandTimer = 0;
const bandEl = make("div", "");
bandEl.id = "band";
rowsBox.append(bandEl);

function clamp(v: number, max: number): number {
  return Math.max(0, Math.min(v, max));
}

function updateBand(): void {
  if (!band?.on) return;
  const box = rowsBox.getBoundingClientRect();
  const x = clamp(band.px - box.left, box.width);
  const y = clamp(band.py - box.top, box.height) + top;
  const lo = Math.min(band.y, y);
  const hi = Math.max(band.y, y);
  const first = Math.floor(lo / ROW);
  const last = Math.min(items.length - 1, Math.floor(hi / ROW));
  const hit = items.slice(first, last + 1).map(e => e.name);
  const { base } = band;
  if (band.shift) selected = base.concat(hit.filter(n => !base.includes(n)));
  else if (band.ctrl) selected = base.filter(n => !hit.includes(n)).concat(hit.filter(n => !base.includes(n)));
  else selected = hit;
  if (hit.length) {
    cursor = y >= band.y ? last : first;
    anchor = y >= band.y ? first : last;
  } else if (!band.shift && !band.ctrl) {
    cursor = anchor = -1;
  }
  bandEl.style.display = "block";
  bandEl.style.left = `${Math.min(band.x, x)}px`;
  bandEl.style.top = `${lo - top}px`;
  bandEl.style.width = `${Math.abs(x - band.x)}px`;
  bandEl.style.height = `${hi - lo}px`;
  renderList();
  renderStatus();
}

// ポインタが一覧の上下に出ている間は送る
function scrollBand(): void {
  if (!band) return;
  const box = rowsBox.getBoundingClientRect();
  const over = band.py < box.top ? band.py - box.top : Math.max(0, band.py - box.bottom);
  if (over === 0) return;
  scrollTo(top + Math.sign(over) * Math.min(ROW * 3, Math.ceil(Math.abs(over) / 2)));
  updateBand();
}

function endBand(): void {
  if (band?.on) lastClick = { name: "", time: 0 };
  band = null;
  clearInterval(bandTimer);
  bandEl.style.display = "none";
}

// ---- ドラッグ&ドロップ ----
// 名前か選択中の行から引くと運び、ほかの場所から引くと範囲選択
interface Carry { index: number; wasSelected: boolean; startX: number; startY: number; px: number; py: number; ctrl: boolean; shift: boolean; on: boolean; sources: Source[]; to: string | null }
let carry: Carry | null = null;
let carryTimer = 0;
const ghost = $("ghost");

// ポインタの下の、移し先にできるフォルダー
function dropTarget(c: Carry): string | null {
  if (job) return null;
  const to = document.elementFromPoint(c.px, c.py)?.closest("[data-dir]")?.getAttribute("data-dir") ?? null;
  if (to === null || c.sources.some(s => (s.dir && inside(to, s.path)) || split(s.path)[0] === to)) return null;
  return to;
}

// Ctrl でコピー、Shift で移動。どちらもなければ、別のドライブへはコピー
function copying(c: Carry): boolean {
  return c.ctrl || (!c.shift && c.to !== null && rootOf(c.to) !== rootOf(path));
}

function updateCarry(): void {
  if (!carry?.on) return;
  const to = dropTarget(carry);
  const changed = to !== carry.to;
  carry.to = to;
  ghost.className = copying(carry) ? "copy" : "";
  ghost.style.left = `${carry.px + 12}px`;
  ghost.style.top = `${carry.py + 12}px`;
  if (!changed) return;
  renderTree();
  renderList();
}

function startCarry(c: Carry): void {
  const entries = selectedEntries();
  if (!entries.length) return;
  c.on = true;
  c.sources = entries.map(e => ({ path: join(path, e.name), dir: e.dir }));
  const label = entries.length === 1 ? shown(entries[0].name, entries[0].dir) : t("items", { n: entries.length });
  ghost.replaceChildren(entryIcon(entries[0]), label);
  ghost.style.display = "flex";
  lastClick = { name: "", time: 0 };
  carryTimer = setInterval(scrollCarry, 50);
}

// ポインタが一覧や木の上下に出ている間は送る
function scrollCarry(): void {
  if (!carry) return;
  const { px, py } = carry;
  const over = (box: DOMRect): number => (px < box.left || px >= box.right ? 0 : py < box.top ? -1 : py >= box.bottom ? 1 : 0);
  const list = over(rowsBox.getBoundingClientRect());
  const tree = over(treeBox.getBoundingClientRect());
  if (list) scrollTo(top + list * ROW);
  if (tree) {
    treeTop += tree * ROW;
    renderTree();
  }
  if (list || tree) updateCarry();
}

function endCarry(): void {
  const shown = carry !== null && carry.to !== null;
  carry = null;
  clearInterval(carryTimer);
  ghost.style.display = "none";
  if (!shown) return;
  renderTree();
  renderList();
}

function drop(e: MouseEvent): void {
  const c = carry;
  if (!c || e.button !== 0) return;
  const copy = copying(c);
  endCarry();
  if (!c.on) {
    if (c.wasSelected && !c.shift) select(c.index, { shift: false, ctrl: c.ctrl });
    return;
  }
  if (c.to !== null) void transfer(c.sources, c.to, !copy, copy ? "copyFailed" : "moveFailed");
}

document.addEventListener("mousemove", (e: MouseEvent) => {
  if (!carry) return;
  if (!(e.buttons & 1)) return endCarry();
  carry.px = e.clientX;
  carry.py = e.clientY;
  carry.ctrl = e.ctrlKey;
  carry.shift = e.shiftKey;
  if (!carry.on) {
    if (Math.abs(e.clientX - carry.startX) < 4 && Math.abs(e.clientY - carry.startY) < 4) return;
    startCarry(carry);
  }
  updateCarry();
});
document.addEventListener("mouseup", drop);

// 行の mousedown が選択を変える前の状態を残すため、捕獲の段階で受ける
rowsBox.addEventListener("mousedown", (e: MouseEvent) => {
  if (busy || e.button !== 0) return;
  endBand();
  endCarry();
  const target = e.target as HTMLElement;
  const row = target.closest(".row");
  if (row && (target.closest(".label") || row.classList.contains("sel"))) {
    const index = Number(row.getAttribute("data-index"));
    carry = { index, wasSelected: row.classList.contains("sel"), startX: e.clientX, startY: e.clientY, px: e.clientX, py: e.clientY, ctrl: e.ctrlKey, shift: e.shiftKey, on: false, sources: [], to: null };
    return;
  }
  const box = rowsBox.getBoundingClientRect();
  band = { x: e.clientX - box.left, y: e.clientY - box.top + top, startX: e.clientX, startY: e.clientY, px: e.clientX, py: e.clientY, ctrl: e.ctrlKey, shift: e.shiftKey, base: selected.slice(), on: false };
}, true);
document.addEventListener("mousemove", (e: MouseEvent) => {
  if (!band) return;
  if (!(e.buttons & 1)) return endBand();
  band.px = e.clientX;
  band.py = e.clientY;
  if (!band.on) {
    if (Math.abs(e.clientX - band.startX) < 4 && Math.abs(e.clientY - band.startY) < 4) return;
    band.on = true;
    // Shift は mousedown で伸ばした範囲に足す
    if (band.shift) band.base = selected.slice();
    bandTimer = setInterval(scrollBand, 50);
  }
  updateBand();
});
document.addEventListener("mouseup", endBand);

// ---- お気に入り ----
// 1 行に 1 フォルダー
const FAVORITES = "system/config/favorites.txt";

let favorites = (kingy.readFile(FAVORITES) ?? "").split("\n").filter(Boolean);

function setFavorites(next: string[]): void {
  const text = next.join("\n");
  if (text === favorites.join("\n")) return;
  favorites = next;
  if (kingy.writeFile(FAVORITES, text)) return;
  kingy.createDir("system");
  kingy.createDir("system/config");
  kingy.writeFile(FAVORITES, text);
}

// ---- フォルダの木 ----
// header は「お気に入り」の見出し、favorite はその中のフォルダー
interface Node { path: string; name: string; depth: number; kind?: "header" | "favorite" }

// 道すじの根（"" はユーザースペース、"usb1:" は外部の USB メモリ）
function rootOf(p: string): string {
  return /^usb\d+:/.exec(p)?.[0] ?? "";
}

function rootName(root: string): string {
  if (root === "") return t("userSpace");
  return drives.find(d => d.path === root)?.label || t("usbDrive");
}

function rootIcon(root: string): string {
  return root === "" ? "user-space" : "usb-drive";
}

function treeNodes(): Node[] {
  const nodes: Node[] = [];
  const walk = (dir: string, depth: number): void => {
    for (const entry of list(dir) ?? []) {
      if (!entry.dir) continue;
      const p = join(dir, entry.name);
      nodes.push({ path: p, name: entry.name, depth });
      if (expanded.includes(p)) walk(p, depth + 1);
    }
  };
  nodes.push({ path: "", name: t("favorites"), depth: 0, kind: "header" });
  // ないフォルダー（USB メモリを抜いたなど）は出さない
  for (const p of favorites) {
    if (list(p) !== null) nodes.push({ path: p, name: split(p)[1], depth: 1, kind: "favorite" });
  }
  for (const root of ["", ...drives.map(d => d.path)]) {
    nodes.push({ path: root, name: rootName(root), depth: 0 });
    walk(root, 1);
  }
  return nodes;
}

// USB メモリの抜き差しを見る
function watchDrives(): void {
  const now = kingy.drives();
  if (JSON.stringify(now) === JSON.stringify(drives)) return;
  drives = now;
  if (rootOf(path) !== "" && !drives.some(d => d.path === rootOf(path))) {
    past = past.filter(p => rootOf(p) === "" || drives.some(d => d.path === rootOf(p)));
    future = [];
    path = "";
    reload();
  }
  renderAll();
}

function renderTree(): void {
  const nodes = treeNodes();
  const rows = nodes.map((node: Node): HTMLElement => {
    const row = make("div", !node.kind && node.path === path ? "node sel" : "node");
    row.style.paddingLeft = `${8 + node.depth * 14}px`;
    const label = make("span", "t", node.name);
    if (node.kind === "header") {
      const blank = make("span", "tw");
      blank.style.visibility = "hidden";
      row.append(blank, icon("favorite"), label);
      row.addEventListener("mousedown", () => closeMenu());
      return row;
    }
    row.setAttribute("data-dir", node.path);
    if (carry?.to === node.path) row.classList.add("drop");
    const tw = make("span", expanded.includes(node.path) ? "tw open" : "tw");
    if (node.depth === 0 || node.kind === "favorite") tw.style.visibility = "hidden";
    tw.addEventListener("mousedown", (e: MouseEvent) => {
      if (e.button !== 0) return;
      e.stopPropagation();
      toggle(node.path);
    });
    row.append(tw, icon(node.depth === 0 ? rootIcon(node.path) : "folder"), label);
    row.addEventListener("mousedown", (e: MouseEvent) => {
      closeMenu();
      if (e.button === 0) go(node.path);
    });
    row.addEventListener("contextmenu", (e: MouseEvent) => {
      e.preventDefault();
      showMenu(e.clientX, e.clientY, node.kind === "favorite" ? favoriteMenu(node.path) : nodeMenu(node));
      row.classList.add("target");
    });
    return row;
  });
  const max = Math.max(0, nodes.length * ROW - treeBox.clientHeight);
  treeTop = Math.max(0, Math.min(treeTop, max));
  treeIn.style.marginTop = `${-treeTop}px`;
  treeIn.replaceChildren(...rows);
}

function toggle(p: string): void {
  expanded = expanded.includes(p) ? expanded.filter(x => x !== p) : expanded.concat(p);
  renderTree();
}

// ---- 移動 ----
function reload(keep?: string[]): boolean {
  appIcons.clear();
  const entries = list(path);
  if (entries === null) return false;
  items = entries;
  sizes = {};
  targets = {};
  selected = (keep ?? []).filter(n => items.some(e => e.name === n));
  cursor = selected.length ? items.findIndex(e => e.name === selected[0]) : -1;
  anchor = cursor;
  if (keep === undefined) top = 0;
  if (cursor >= 0) revealCursor();
  return true;
}

// 表示中のフォルダを読み直す。選択とスクロールの位置は変えない
function reread(): boolean {
  const y = top;
  const names = [cursor, anchor].map(i => items[i]?.name);
  if (!reload(selected)) return false;
  [cursor, anchor] = names.map(n => items.findIndex(e => e.name === n));
  top = y;
  return true;
}

// 押せないときは白黒の絵にする
function tool(id: string, on: boolean): void {
  const button = $(id);
  button.className = on ? "tool" : "tool off";
  (button.firstElementChild as HTMLElement).setAttribute("src", `icons/${id}${on ? "" : "-off"}-16.png`);
}

function renderAll(): void {
  const root = rootOf(path);
  renderCrumbs();
  ($("path-icon") as HTMLImageElement).src = `icons/${path === root ? rootIcon(root) : "folder"}-16.png`;
  tool("back", past.length > 0);
  tool("forward", future.length > 0);
  tool("up", path !== rootOf(path));
  renderTree();
  renderList();
  renderStatus();
}

// ---- 道すじ ----
// 名前を押すとそのフォルダーへ移り、▸ を押すと中のフォルダーを選べる
function folderMenu(dir: string): MenuItem[] {
  return (list(dir) ?? []).filter(e => e.dir).map((e): MenuItem => {
    const p = join(dir, e.name);
    return { label: e.name, icon: "folder", now: inside(path, p), run: () => go(p) };
  });
}

function driveMenu(): MenuItem[] {
  const root = rootOf(path);
  return ["", ...drives.map(d => d.path)].map(p => ({ label: rootName(p), icon: rootIcon(p), now: p === root, run: () => go(p) }));
}

function moreButton(crumb: HTMLElement, owner: string, text: string, entries: () => MenuItem[]): HTMLElement {
  const more = make("span", "more", text);
  const tw = make("span", "tw");
  if (!text) more.append(tw);
  const open = (): void => {
    const bottom = $("address").getBoundingClientRect().bottom;
    showMenu(more.getBoundingClientRect().left, bottom, entries(), owner);
    // 長い一覧は、パス欄に重ねずに下へ収めて送る
    popup.style.maxHeight = `${window.innerHeight - bottom}px`;
    popup.style.top = `${bottom}px`;
    crumb.classList.add("open");
    tw.className = "tw open";
  };
  more.addEventListener("mousedown", (e: MouseEvent) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    if (menuOpen === owner) closeMenu();
    else open();
  });
  more.addEventListener("mouseover", () => {
    if (menuOpen.startsWith("crumb") && menuOpen !== owner) open();
  });
  return more;
}

function renderCrumbs(): void {
  const root = rootOf(path);
  const steps = [{ path: root, name: rootName(root) }];
  for (const name of path.slice(root.length).split("/").filter(Boolean)) {
    steps.push({ path: join(steps[steps.length - 1].path, name), name });
  }
  const crumbs = steps.map((step, i): HTMLElement => {
    const last = i === steps.length - 1;
    const crumb = make("div", "crumb");
    const name = make("span", "t", step.name);
    name.addEventListener("click", () => go(step.path));
    crumb.append(name);
    if (!last || folderMenu(step.path).length) crumb.append(moreButton(crumb, `crumb${i}`, "", () => folderMenu(step.path)));
    return crumb;
  });
  // 入りきらない親は « の中に入れる
  const box = $("crumbs");
  for (let hidden = 0; hidden < steps.length; hidden++) {
    const first = make("div", "crumb");
    const parents = (): MenuItem[] => steps.slice(1, hidden).reverse().map((s): MenuItem => ({ label: s.name, icon: "folder", run: () => go(s.path) }));
    first.append(moreButton(first, "crumbs", hidden ? "«" : "", () => [...parents(), ...driveMenu()]));
    box.replaceChildren(first, ...crumbs.slice(hidden));
    if (box.scrollWidth <= box.clientWidth) return;
  }
  crumbs[crumbs.length - 1].classList.add("last");
}

// target が木に見えるように、親を開く
function expandTo(target: string): void {
  const parts = target.split("/");
  for (let i = 1; i < parts.length; i++) {
    const p = parts.slice(0, i).join("/");
    if (!expanded.includes(p)) expanded.push(p);
  }
}

function go(target: string, history = true): void {
  if (target === path) return;
  const before = path;
  path = target;
  if (!reload()) {
    path = before;
    void alertBox(t("loadFailed"));
    return;
  }
  if (history) {
    past.push(before);
    future = [];
  }
  expandTo(target);
  renderAll();
}

function goUp(): void {
  if (path === rootOf(path)) return;
  const [parent, name] = split(path);
  go(parent);
  const index = items.findIndex(e => e.name === name);
  if (index >= 0) select(index, { shift: false, ctrl: false });
}

function goBack(): void {
  const to = past.pop();
  if (to === undefined) return;
  future.push(path);
  go(to, false);
}

function goForward(): void {
  const to = future.pop();
  if (to === undefined) return;
  past.push(path);
  go(to, false);
}

function refresh(): void {
  if (reload(selected)) renderAll();
}

// ---- 操作 ----
function openSelected(): void {
  const entry = selectedEntries()[0];
  if (!entry) return;
  const full = join(path, entry.name);
  // フォルダーを指すショートカットは、この窓で移る
  const target = isLink(entry.name, entry.dir) ? linkTarget(full) : null;
  if (entry.dir) {
    go(full);
  } else if (target !== null && kingy.readDir(target) !== null) {
    go(target);
  } else {
    const result = kingy.open(full);
    if (result !== 0) void alertBox(t(result === 1 ? "noApp" : "openFailed"));
  }
}

function openWith(): MenuItem {
  const entry = one() ? selectedEntries()[0] : undefined;
  const full = entry && !entry.dir ? join(path, entry.name) : null;
  const run = (): void => {
    if (full !== null && !kingy.launch("openwith", full)) void alertBox(t("openFailed"));
  };
  return { label: t("openWith"), off: full === null || !kingy.openers(full).length, run };
}

const PRINTABLE = ["pdf", "png", "jpg", "jpeg", "gif", "webp", "svg", "txt"];

function printMenu(): MenuItem {
  const entry = one() ? selectedEntries()[0] : undefined;
  const off = !entry || entry.dir || !PRINTABLE.includes(entry.name.slice(entry.name.lastIndexOf(".") + 1).toLowerCase());
  const run = (): void => {
    if (entry && !kingy.launch("print", join(path, entry.name))) void alertBox(t("openFailed"));
  };
  return { label: t("print"), off, run };
}

interface Source { path: string; dir: boolean }
interface Job { label: string; percent: number; cancelled: boolean }

function selectedSources(): Source[] {
  return selectedEntries().map(e => ({ path: join(path, e.name), dir: e.dir }));
}

function pick(cut: boolean, sources = selectedSources()): void {
  clip = sources.map(c => ({ ...c, cut }));
}

function inside(child: string, parent: string): boolean {
  return `${child}/`.startsWith(`${parent}/`);
}

// from が to へ移った（null なら消えた）ので、中を指している道すじを直す
function relocate(from: string, to: string | null): void {
  const follow = (p: string): string | null => (!inside(p, from) ? p : to === null ? null : to + p.slice(from.length));
  const keep = (paths: string[]): string[] => paths.map(follow).filter((p): p is string => p !== null);
  past = keep(past);
  future = keep(future);
  expanded = keep(expanded);
  clip = clip.filter(c => !inside(c.path, from));
  setFavorites(keep(favorites));
  path = follow(path) ?? split(from)[0];
}

// 操作のあとの描き直し。表示中のフォルダーが同じなら keep を選ぶ
function update(before: string, keep = selected): void {
  if (path !== before) expandTo(path);
  reload(path === before ? keep : undefined);
  renderAll();
}

// 中身を合わせたバイト数
async function bytesOf(c: Source, tick: Tick): Promise<number> {
  await tick(0);
  if (!c.dir) return kingy.size(c.path) ?? 0;
  let bytes = 0;
  for (const e of kingy.readDir(c.path) ?? []) bytes += await bytesOf({ path: join(c.path, e.name), dir: e.dir }, tick);
  return bytes;
}

// c を target に写す（cut なら移す）。できなければ例外。途中まで写した分は runJob が片付ける
async function carryOver(c: Source, target: string, cut: boolean, tick: Tick): Promise<void> {
  if (exists(target)) throw new ZipError("nameUsed");
  unfinished = { path: target, dir: c.dir };
  if (!await copyAll(c.path, target, c.dir, tick)) throw new Error("copy failed");
  unfinished = null;
  if (!cut) return;
  if (!deleteSource(c.path, target, c.dir)) throw new Error("delete failed");
  const before = path;
  relocate(c.path, target);
  if (path !== before) update(before);
}

// sources を dest に写す（cut なら移す）。failed は、できなかったときの文字列のキー
async function transfer(sources: Source[], dest: string, cut: boolean, failed: string): Promise<void> {
  if (job) return;
  for (const c of sources) {
    if (c.dir && inside(dest, c.path)) return alertBox(t("pasteSelf"));
    if (exists(join(dest, split(c.path)[1]))) return alertBox(t("nameUsed"));
  }
  await runJob(cut ? "moving" : "copying", failed, async (tick, total) => {
    let bytes = 0;
    for (const c of sources) bytes += await bytesOf(c, tick);
    total(bytes);
    const made: string[] = [];
    for (const c of sources) {
      const target = join(dest, split(c.path)[1]);
      await carryOver(c, target, cut, tick);
      made.push(target);
    }
    return made;
  });
}

function paste(dest = path): void {
  if (clip.length) void transfer(clip, dest, clip[0].cut, "pasteFailed");
}

async function remove(sources = selectedSources()): Promise<void> {
  if (!sources.length) return;
  const name = split(sources[0].path)[1];
  const text = sources.length > 1 ? t("deleteMany", { n: sources.length }) : t(isLink(name, sources[0].dir) ? "deleteLink" : "deleteOne", { name: short(shown(name, sources[0].dir)) });
  const answer = await dialog({ text, warn: true, buttons: [{ label: t("delete"), value: "ok" }, { label: t("cancel"), value: "" }], focus: 1 });
  if (answer.button !== "ok") return;
  const before = path;
  let failed = false;
  for (const c of sources) {
    if (deleteAll(c.path, c.dir)) relocate(c.path, null);
    else failed = true;
  }
  update(before);
  if (failed) void alertBox(t("deleteFailed"));
}

async function askName(title: string, initial: string, max = NAME_MAX): Promise<string | null> {
  for (;;) {
    const answer = await dialog({ text: title, field: initial, buttons: [{ label: t("ok"), value: "ok" }, { label: t("cancel"), value: "" }] });
    if (answer.button !== "ok") return null;
    const name = answer.text.trim();
    if (name === "") continue;
    if (name.includes("/") || name.includes("\\") || name === "." || name === ".." || name.length > max) {
      await alertBox(t("badName"));
      initial = name;
      continue;
    }
    return name;
  }
}

async function newFolder(): Promise<void> {
  const name = await askName(t("newFolderName"), "");
  if (name === null) return;
  if (exists(join(path, name))) return alertBox(t("nameUsed"));
  if (!kingy.createDir(join(path, name))) return alertBox(t("createFailed"));
  reload([name]);
  renderAll();
}

async function renameEntry(source = selectedSources()[0]): Promise<void> {
  if (!source || job) return;
  const [parent, old] = split(source.path);
  // ショートカットは拡張子を出さない
  const suffix = isLink(old, source.dir) ? old.slice(-LINK.length) : "";
  const base = await askName(t("renameTo"), shown(old, source.dir), NAME_MAX - suffix.length);
  if (base === null) return;
  const name = base + suffix;
  if (name === old) return;
  const to = join(parent, name);
  if (exists(to)) return alertBox(t("nameUsed"));
  await runJob("renaming", "renameFailed", async (tick, total) => {
    total(await bytesOf(source, tick));
    await carryOver(source, to, true, tick);
    return [to];
  });
}

// ---- 圧縮と展開 ----
const ZIP = ".zip";

function isZip(c: Source): boolean {
  const name = split(c.path)[1];
  return !c.dir && name.length > ZIP.length && name.toLowerCase().endsWith(ZIP);
}

// カーネルが受け付ける文字だけにする（fat32.rs の valid_name）
function cleanName(name: string): string {
  return name.replace(/[\x00-\x1f\x7f"*/:<>?\\|]/g, "_").replace(/^ +|[ .]+$/g, "") || "_";
}

// カーネルが受け付ける名前にする。長ければ、end を残して縮める
function safeName(name: string, max = NAME_MAX, end = ""): string {
  const whole = cleanName(name);
  if (whole.length <= max) return whole;
  let base = "";
  for (const c of whole.slice(0, whole.length - end.length)) {
    if (base.length + c.length + end.length > max) break;
    base += c;
  }
  return cleanName(base + end);
}

function extensionOf(name: string): string {
  const dot = name.lastIndexOf(".");
  return dot > 0 && name.length - dot <= EXTENSION_MAX ? name.slice(dot) : "";
}

// 途中まで作ったファイルかフォルダー
let unfinished: Source | null = null;
function cleanUp(): void {
  if (unfinished !== null && deleteAll(unfinished.path, unfinished.dir)) relocate(unfinished.path, null);
  unfinished = null;
}
window.addEventListener("beforeunload", cleanUp);

function close(): void {
  cleanUp();
  kingy.exit();
}

// ファイルに少しずつ書く
const buffer = new Uint8Array(1 << 18);
class Output {
  #path: string;
  #used = 0;
  #made = false;

  constructor(path: string) {
    this.#path = path;
  }

  write(data: Uint8Array): void {
    for (let at = 0; at < data.length;) {
      const part = data.subarray(at, at + buffer.length - this.#used);
      buffer.set(part, this.#used);
      this.#used += part.length;
      at += part.length;
      if (this.#used === buffer.length) this.flush();
    }
  }

  flush(): void {
    const data = buffer.subarray(0, this.#used);
    if (!(this.#made ? kingy.appendFile(this.#path, data) : kingy.writeFile(this.#path, data))) throw new Error("write failed");
    this.#made = true;
    this.#used = 0;
  }
}

function readFrom(p: string): (at: number, length: number) => Uint8Array {
  return (at, length) => {
    const data = kingy.readBytes(p, at, length);
    if (data === null) throw new Error("read failed");
    return data;
  };
}

// work を、画面を止めずに進める。終わったら、できたもの（work が返す道すじ）を選ぶ。label と failed は strings/ のキー
async function runJob(label: string, failed: string, work: (tick: Tick, total: (bytes: number) => void) => Promise<string[]>): Promise<void> {
  if (job) return;
  const mine: Job = { label, percent: 0, cancelled: false };
  job = mine;
  renderCount();
  let total = 0;
  let done = 0;
  let last = performance.now();
  let error: string | null = null;
  let made: string[] = [];
  try {
    made = await work(async bytes => {
      done += bytes;
      if (performance.now() - last >= 30) {
        mine.percent = total ? Math.min(99, Math.floor((done / total) * 100)) : 0;
        renderCount();
        await new Promise(resolve => setTimeout(resolve, 0));
        last = performance.now();
      }
      if (mine.cancelled) throw new Error("cancelled");
    }, bytes => {
      total = bytes;
    });
  } catch (e) {
    error = e instanceof ZipError ? e.message : failed;
  }
  const before = path;
  cleanUp();
  job = null;
  const names = made.filter(p => split(p)[0] === path).map(p => split(p)[1]);
  if (names.length || path !== before) update(before, names);
  else {
    reread();
    renderAll();
  }
  if (error !== null && !mine.cancelled) await alertBox(t(error));
}

// 選んだものを、同じフォルダーの 1 つの ZIP にする
function compress(sources: Source[]): Promise<void> {
  return runJob("compressing", "compressFailed", async (tick, total) => {
    const [dir, first] = split(sources[0].path);
    const base = sources[0].dir ? first : first.slice(0, first.length - extensionOf(first).length);
    const name = safeName(base, NAME_MAX - ZIP.length) + ZIP;
    const target = join(dir, name);
    if (exists(target)) throw new ZipError("nameUsed");
    const found: ZipSource[] = [];
    let bytes = 0;
    const add = async (c: Source, as: string): Promise<void> => {
      await tick(0);
      const size = c.dir ? 0 : kingy.size(c.path);
      if (size === null) throw new ZipError("compressFailed");
      found.push({ name: c.dir ? `${as}/` : as, dir: c.dir, size, read: readFrom(c.path) });
      if (!c.dir) {
        bytes += size;
        return;
      }
      const entries = list(c.path);
      if (entries === null) throw new ZipError("compressFailed");
      for (const e of entries) await add({ path: join(c.path, e.name), dir: e.dir }, `${as}/${e.name}`);
    };
    for (const c of sources) await add(c, split(c.path)[1]);
    total(bytes * 2);
    if (exists(target)) throw new ZipError("nameUsed");
    unfinished = { path: target, dir: false };
    const out = new Output(target);
    out.flush();
    await pack(found, data => out.write(data), tick);
    out.flush();
    unfinished = null;
    return [target];
  });
}

// ZIP を、同じ場所の同じ名前のフォルダーに展開する
async function extract(source: Source): Promise<void> {
  let changed = 0;
  await runJob("extracting", "extractFailed", async (tick, total) => {
    const [dir, file] = split(source.path);
    const name = safeName(file.slice(0, -ZIP.length));
    const root = join(dir, name);
    if (exists(root)) throw new ZipError("nameUsed");
    const size = kingy.size(source.path);
    if (size === null) throw new ZipError("extractFailed");
    const zip = new Input(size, readFrom(source.path));
    const found = await zipItems(zip, tick);
    for (const { name } of found) {
      if (/^(\/|[a-z]:)/i.test(name) || name.split("/").includes("..")) throw new ZipError("zipOutside");
    }
    total(found.reduce((n, item) => n + item.packed, 0));

    const folders = new Map<string, string>(); // ZIP の中のフォルダー → 作ったフォルダー
    const used = new Set<string>(); // 大文字と小文字は区別されない
    let renamed = 0;
    const numbers = new Map<string, number>(); // 重なった道すじ → 次に付ける番号
    // parent の中で使える道すじを決める
    const place = (parent: string, name: string, dir: boolean): string => {
      const wanted = name.normalize("NFC");
      const whole = cleanName(wanted);
      const extension = dir ? "" : extensionOf(whole);
      let to = safeName(whole, NAME_MAX, extension);
      const first = join(parent, to).toLowerCase();
      for (let n = numbers.get(first) ?? 2; used.has(join(parent, to).toLowerCase()); n++) {
        const end = ` ${n}${extension}`;
        to = safeName(whole.slice(0, whole.length - extension.length) + end, NAME_MAX, end);
        numbers.set(first, n + 1);
      }
      if (new TextEncoder().encode(join(parent, to)).length > PATH_MAX) throw new ZipError("pathTooLong");
      if (to !== wanted) renamed++;
      used.add(join(parent, to).toLowerCase());
      return join(parent, to);
    };
    const folder = (names: string[]): string => {
      let key = "";
      let parent = root;
      for (const name of names) {
        key += `/${name}`;
        let made = folders.get(key);
        if (made === undefined) {
          made = place(parent, name, true);
          if (!kingy.createDir(made)) throw new ZipError("extractFailed");
          folders.set(key, made);
        }
        parent = made;
      }
      return parent;
    };
    if (!kingy.createDir(root)) throw new ZipError("extractFailed");
    unfinished = { path: root, dir: true };
    for (const item of found) {
      await tick(0);
      const names = item.name.split("/").filter(n => n !== "" && n !== ".");
      if (item.dir) {
        folder(names);
        continue;
      }
      if (!names.length) throw new ZipError("zipBroken");
      const parent = folder(names.slice(0, -1));
      const out = new Output(place(parent, names[names.length - 1], false));
      await unpack(zip, item, data => out.write(data), tick);
      out.flush();
    }
    unfinished = null;
    changed = renamed;
    return [root];
  });
  if (changed) await alertBox(t("renamed", { n: changed }));
}

// apps/ にはアプリのほかを置かない
function zipMenu(sources: Source[], off = false): MenuItem[] {
  const stop = off || job !== null || !sources.length || sources.some(c => split(c.path)[0] === "apps");
  const menu: MenuItem[] = [{ label: t("compress"), off: stop, run: () => void compress(sources) }];
  if (sources.length === 1 && isZip(sources[0])) menu.push({ label: t("extract"), off: stop, run: () => void extract(sources[0]) });
  return menu;
}

function selectAll(): void {
  selected = items.map(e => e.name);
  renderList();
  renderStatus();
}

// ---- メニュー ----
const popup = $("popup");
let menuOpen = "";

function closeMenu(): void {
  popup.className = "";
  menuOpen = "";
  for (const m of Array.from(document.querySelectorAll(".menu"))) m.className = "menu";
  for (const c of Array.from(document.querySelectorAll(".crumb.open"))) {
    c.classList.remove("open");
    (c.querySelector(".tw") as HTMLElement | null)?.classList.remove("open");
  }
  for (const n of Array.from(document.querySelectorAll(".node.target"))) n.classList.remove("target");
}

function showMenu(x: number, y: number, entries: MenuItem[], owner = ""): void {
  closeMenu();
  menuOpen = owner;
  const nodes = entries.map((entry: MenuItem): HTMLElement => {
    if (entry === "-") return make("div", "line");
    const item = make("div", entry.off ? "item off" : "item");
    if (entry.icon) item.append(icon(entry.icon));
    if (entry.now) item.classList.add("now");
    item.append(entry.label);
    if (entry.key) item.append(make("kbd", "", entry.key));
    item.addEventListener("click", () => {
      if (entry.off) return;
      closeMenu();
      entry.run?.();
    });
    return item;
  });
  popup.replaceChildren(...nodes);
  popup.className = "open";
  popup.scrollTop = 0;
  popup.style.maxHeight = "";
  popup.style.left = "0px";
  popup.style.top = "0px";
  const w = popup.offsetWidth;
  const h = popup.offsetHeight;
  popup.style.left = `${Math.max(0, Math.min(x, window.innerWidth - w))}px`;
  popup.style.top = `${Math.max(0, Math.min(y, window.innerHeight - h))}px`;
}

const hasSel = (): boolean => selected.length > 0;
const one = (): boolean => selected.length === 1;

function menuItems(name: string): MenuItem[] {
  const open = { label: t("open"), key: "Enter", off: !one(), run: openSelected };
  const rename = { label: t("rename"), key: "F2", off: !one() || job !== null, run: () => void renameEntry() };
  const del = { label: t("delete"), key: "Del", off: !hasSel(), run: () => void remove() };
  const cut = { label: t("cut"), key: "Ctrl+X", off: !hasSel(), run: () => pick(true) };
  const copy = { label: t("copy"), key: "Ctrl+C", off: !hasSel(), run: () => pick(false) };
  const pasteItem = { label: t("paste"), key: "Ctrl+V", off: !clip.length || job !== null, run: () => paste() };
  if (name === "file") {
    return [open, openWith(), printMenu(), "-", { label: t("newFolder"), key: "Ctrl+Shift+N", run: () => void newFolder() }, "-", rename, del, "-", ...zipMenu(selectedSources()), "-", { label: t("close"), run: close }];
  }
  if (name === "edit") return [cut, copy, pasteItem, "-", { label: t("selectAll"), key: "Ctrl+A", off: !items.length, run: selectAll }];
  return [{ label: t("refresh"), key: "F5", run: refresh }];
}

function itemMenu(item: Entry): MenuItem[] {
  const m = menuItems("file").concat(menuItems("edit"));
  const by = (label: string): MenuItem => m.find(x => x !== "-" && x.label === label) as MenuItem;
  const menu: MenuItem[] = [by(t("open")), by(t("openWith")), by(t("print")), "-", by(t("cut")), by(t("copy")), by(t("paste")), "-", ...zipMenu(selectedSources()), "-", ...linkMenu(selectedSources()), "-", by(t("rename")), by(t("delete"))];
  if (item.dir) menu.push("-", addFavorite());
  return menu;
}

function backgroundMenu(): MenuItem[] {
  const m = menuItems("file").concat(menuItems("edit"));
  const by = (label: string): MenuItem => m.find(x => x !== "-" && x.label === label) as MenuItem;
  return [by(t("paste")), by(t("newFolder")), "-", { label: t("refresh"), run: refresh }];
}

// apps/ にはアプリのほかを置かない
function linkMenu(sources: Source[], off = false): MenuItem[] {
  const inApps = sources.some(c => split(c.path)[0] === "apps");
  return [
    { label: t("createLink"), off: off || inApps, run: () => createLinks(sources, split(sources[0].path)[0]) },
    { label: t("createDesktopLink"), off, run: () => createLinks(sources, DESKTOP) },
  ];
}

// 選択中のフォルダーを足す
function addFavorite(): MenuItem {
  const added = selectedEntries().filter(e => e.dir).map(e => join(path, e.name)).filter(p => !favorites.includes(p));
  const run = (): void => {
    setFavorites(favorites.concat(added));
    renderTree();
  };
  return { label: t("addFavorite"), off: !added.length, run };
}

function favoriteMenu(target: string): MenuItem[] {
  const remove = (): void => {
    setFavorites(favorites.filter(p => p !== target));
    renderTree();
  };
  return [{ label: t("open"), run: () => go(target) }, { label: t("removeFavorite"), run: remove }];
}

// 木のフォルダー。ドライブの根は切り取りも名前の変更も削除もできない
function nodeMenu(node: Node): MenuItem[] {
  const off = node.depth === 0;
  const source = { path: node.path, dir: true };
  return [
    { label: t("open"), run: () => go(node.path) },
    "-",
    { label: t("cut"), off, run: () => pick(true, [source]) },
    { label: t("copy"), off, run: () => pick(false, [source]) },
    { label: t("paste"), off: !clip.length || job !== null, run: () => paste(node.path) },
    "-",
    ...zipMenu([source], off),
    "-",
    ...linkMenu([source], off),
    "-",
    { label: t("rename"), off: off || job !== null, run: () => void renameEntry(source) },
    { label: t("delete"), off, run: () => void remove([source]) },
  ];
}

const menubar = $("menubar");
for (const name of ["file", "edit", "view"]) {
  const menu = make("div", "menu", t(name));
  const open = (): void => {
    const rect = menu.getBoundingClientRect();
    showMenu(rect.left, rect.bottom, menuItems(name), name);
    menu.className = "menu open";
  };
  menu.addEventListener("mousedown", (e: MouseEvent) => {
    e.stopPropagation();
    if (menuOpen === name) closeMenu();
    else open();
  });
  menu.addEventListener("mouseover", () => {
    if (menuOpen && menuOpen !== name) open();
  });
  menubar.append(menu);
}

// ---- ダイアログ ----
interface DialogOptions { text: string; warn?: boolean; field?: string; buttons: Choice[]; focus?: number }
interface Answer { button: string; text: string }

async function dialog(options: DialogOptions): Promise<Answer> {
  closeMenu();
  busy = true;
  const answer = await kingy.dialog({ title: t("title"), text: options.text, icon: options.warn ? "warning" : undefined, field: options.field, buttons: options.buttons, default: options.focus });
  busy = false;
  return answer;
}

function alertBox(text: string): Promise<void> {
  return dialog({ text, warn: true, buttons: [{ label: t("ok"), value: "" }] }).then(() => undefined);
}

// ---- 入力 ----
$("back").addEventListener("click", goBack);
$("forward").addEventListener("click", goForward);
$("up").addEventListener("click", goUp);

document.addEventListener("mousedown", (e: MouseEvent) => {
  if (busy) return;
  if (!popup.contains(e.target as Node)) closeMenu();
});

$("files").addEventListener("mousedown", (e: MouseEvent) => {
  const target = e.target as HTMLElement;
  if (busy || !target.closest("#rows") && !target.closest("#head")) return;
  if (target.closest("#rows") && !target.closest(".row")) {
    closeMenu();
    selected = [];
    cursor = -1;
    renderList();
    renderStatus();
  }
});
$("rows").addEventListener("contextmenu", (e: MouseEvent) => {
  e.preventDefault();
  if (!(e.target as HTMLElement).closest(".row")) showMenu(e.clientX, e.clientY, backgroundMenu());
});

rowsBox.addEventListener("wheel", (e: WheelEvent) => {
  if (e.deltaY === 0) return;
  e.preventDefault();
  scrollTo(top + e.deltaY);
  updateBand();
  updateCarry();
});
treeBox.addEventListener("wheel", (e: WheelEvent) => {
  if (e.deltaY === 0) return;
  e.preventDefault();
  treeTop += e.deltaY;
  renderTree();
});
$("s-up").addEventListener("click", () => scrollTo(top - ROW));
$("s-down").addEventListener("click", () => scrollTo(top + ROW));

// つまみのドラッグ
let drag: { y: number; top: number } | null = null;
$("thumb").addEventListener("mousedown", (e: MouseEvent) => {
  e.stopPropagation();
  drag = { y: e.clientY, top };
});
document.addEventListener("mousemove", (e: MouseEvent) => {
  if (!drag) return;
  const space = $("track").clientHeight - $("thumb").offsetHeight;
  if (space > 0) scrollTo(drag.top + ((e.clientY - drag.y) * maxTop()) / space);
});
document.addEventListener("mouseup", () => {
  drag = null;
});

function carryKey(e: KeyboardEvent): void {
  if (!carry) return;
  carry.ctrl = e.ctrlKey;
  carry.shift = e.shiftKey;
  updateCarry();
}
document.addEventListener("keyup", carryKey);

document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (busy) return;
  if (carry?.on) {
    e.preventDefault();
    if (e.key === "Escape") endCarry();
    else carryKey(e);
    return;
  }
  if (e.key === "Escape") {
    if (job && !menuOpen && popup.className === "") job.cancelled = true;
    return closeMenu();
  }
  const mods = { shift: e.shiftKey, ctrl: e.ctrlKey };
  const rows = Math.max(1, Math.floor(rowsBox.clientHeight / ROW));
  const move = (to: number): void => {
    e.preventDefault();
    select(Math.max(0, Math.min(items.length - 1, to)), { shift: mods.shift, ctrl: false });
  };
  if (e.ctrlKey) {
    const key = e.key.toLowerCase();
    if (key === "a") selectAll();
    else if (key === "c") pick(false);
    else if (key === "x") pick(true);
    else if (key === "v") paste();
    else if (key === "n" && e.shiftKey) void newFolder();
    else return;
    e.preventDefault();
    return;
  }
  if (e.altKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
    e.preventDefault();
    return e.key === "ArrowLeft" ? goBack() : goForward();
  }
  switch (e.key) {
    case "ArrowUp": return move(cursor < 0 ? 0 : cursor - 1);
    case "ArrowDown": return move(cursor + 1);
    case "PageUp": return move(cursor - rows);
    case "PageDown": return move(cursor + rows);
    case "Home": return move(0);
    case "End": return move(items.length - 1);
    case "Enter": return openSelected();
    case "Backspace": return goUp();
    case "Delete": return void remove();
    case "F2": e.preventDefault(); return void (one() && renameEntry());
    case "F5": e.preventDefault(); return refresh();
  }
});

window.addEventListener("resize", () => {
  closeMenu();
  renderAll();
});

// 引数のフォルダーから開く。開けなければユーザースペースのルート
path = kingy.argument ?? "";
if (!reload()) {
  path = "";
  if (!reload()) items = [];
}
expandTo(path);
renderAll();
setInterval(watchDrives, 2000);
let appearanceRevision = "";
function updateAppearance(): void {
  const revision = kingy.revision();
  if (appearanceRevision === revision) return;
  appearanceRevision = revision;
  const config = kingy.readFile("system/config/glass.ini") ?? "";
  for (const color of ["green","violet","gray"]) {
    document.body.classList.toggle(color, config.split("\n").includes("accent=" + color));
  }
}
updateAppearance();
setInterval(updateAppearance, 500);

// ほかのアプリ（AI のコネクタなど）が変えたファイルとお気に入りを映す
let filesRevision = kingy.revision();
setInterval(() => {
  const revision = kingy.revision();
  if (filesRevision === revision) return;
  filesRevision = revision;
  favorites = (kingy.readFile(FAVORITES) ?? "").split("\n").filter(Boolean);
  if (!reread()) {
    path = "";
    reload();
  }
  renderAll();
}, 1000);
