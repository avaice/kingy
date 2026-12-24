import { type Entry, type Tick, copyAll, deleteAll, deleteSource, exists, join, list, split } from "./fs.ts";
import { type Choice, showDialog } from "./dialog.ts";
import { setOverlay } from "./overlay.ts";
import "./shell.ts";
import { desktopIcon } from "./frames.ts";

type Vars = Record<string, string | number>;
type MenuItem = { label: string; key?: string; off?: boolean; run?: () => void; sub?: MenuItem[] } | "-";

declare const kingy: {
  t(key: string, vars?: Vars): string;
  open(path: string): number; // 0 開いた、1 アプリがない、2 開けなかった、3 開くアプリの権限がない
  openers(path: string): unknown[];
  launch(app: string, argument?: string): boolean;
  readDir(path: string): Entry[] | null;
  readFile(path: string): string | null;
  writeFile(path: string, text: string): boolean;
  createDir(path: string): boolean;
  size(path: string): number | null;
  wallpaper(): string | null;
  revision(): string; // ファイルや背景、音量が変わるたびに変わる
  audio: { save(): boolean };
};

const t = (key: string, vars?: Vars): string => kingy.t(key, vars);
const DIR = "desktop";
const ORDER = "system/config/desktop.txt";
const CELL_W = 76;
const CELL_H = 72;
const PAD = 4;
const NAME_MAX = 255;

const desk = document.getElementById("desk") as HTMLElement;
const bandEl = document.getElementById("band") as HTMLElement;
const ghost = document.getElementById("ghost") as HTMLElement;
const popup = document.getElementById("popup") as HTMLElement;
const subPopup = document.getElementById("sub") as HTMLElement;

let items: Entry[] = []; // 並んでいる順（上から下、次の列は右）
let nodes: HTMLElement[] = [];
let selected: string[] = [];
let cursor = -1;
let anchor = -1;
let clip: { path: string; dir: boolean; cut: boolean }[] = [];
let busy = false; // ダイアログが開いている
let copying = false; // コピーか移動、名前の変更の途中

// ---- 並び ----
const rows = (): number => Math.max(1, Math.floor((desk.clientHeight - PAD * 2) / CELL_H));
const place = (i: number): [number, number] => [PAD + Math.floor(i / rows()) * CELL_W, PAD + (i % rows()) * CELL_H];

// (x, y) のマスの番号（並びの外なら items.length 以上になることもある）
function cell(x: number, y: number): number {
  const col = Math.max(0, Math.floor((x - PAD) / CELL_W));
  const row = Math.max(0, Math.min(rows() - 1, Math.floor((y - PAD) / CELL_H)));
  return col * rows() + row;
}

function savedOrder(): string[] {
  return (kingy.readFile(ORDER) ?? "").split("\n").filter(n => n !== "");
}

function saveOrder(): void {
  const text = items.map(e => e.name + "\n").join("");
  if (kingy.readFile(ORDER) !== text) kingy.writeFile(ORDER, text);
}

// フォルダを読み直す。覚えている順に並べ、新しいものは後ろに足す
function load(): void {
  const found = list(DIR) ?? [];
  const order = savedOrder();
  const at = (e: Entry): number => {
    const i = order.indexOf(e.name);
    return i < 0 ? order.length : i;
  };
  items = found.sort((a: Entry, b: Entry): number => at(a) - at(b));
  selected = selected.filter(n => items.some(e => e.name === n));
  cursor = Math.min(cursor, items.length - 1);
  render();
}

// ショートカット（○○.link）は、1 行目が指し先。開くのはカーネル
const LINK = ".link";
const isLink = (e: Entry): boolean => !e.dir && e.name.length > LINK.length && e.name.toLowerCase().endsWith(LINK);
// 画面に出す名前
const shown = (e: Entry): string => (isLink(e) ? e.name.slice(0, -LINK.length) : e.name);
// ダイアログの文は折り返さないので、長い名前は途中を省く
const short = (name: string): string => (name.length > 40 ? `${name.slice(0, 24)}…${name.slice(-12)}` : name);

// ショートカットは、指し先の絵に矢印を重ねる
function picture(e: Entry): HTMLElement {
  const img = document.createElement("img");
  img.setAttribute("alt", "");
  if (!isLink(e)) {
    img.setAttribute("src", `icons/${iconOf(e)}-32.png`);
    return img;
  }
  const target = kingy.readFile(join(DIR, e.name))?.split("\n")[0].trim() || null;
  if (target?.startsWith("apps/")) {
    const icon = desktopIcon(target.slice(5), 32);
    if (icon !== null) {
      img.setAttribute("src", icon);
      return img;
    }
  }
  img.setAttribute("src", `icons/${target === null ? "file" : iconOf({ name: target, dir: kingy.readDir(target) !== null })}-32.png`);
  const arrow = document.createElement("img");
  arrow.className = "mark";
  arrow.setAttribute("src", "icons/link-16.png");
  arrow.setAttribute("alt", "");
  const box = document.createElement("div");
  box.className = "ico";
  box.append(img, arrow);
  return box;
}

function iconOf(e: Entry): string {
  if (e.dir) return "folder";
  return /\.(txt|ini|json|md|log|html?)$/i.test(e.name) ? "text-file" : "file";
}

function render(): void {
  for (const node of nodes) node.remove();
  nodes = items.map((e, i) => {
    const node = document.createElement("div");
    node.className = "item";
    node.setAttribute("data-index", String(i));
    const label = document.createElement("span");
    label.textContent = shown(e);
    node.append(picture(e), label);
    const [x, y] = place(i);
    node.style.left = `${x}px`;
    node.style.top = `${y}px`;
    desk.append(node);
    return node;
  });
  mark();
}

function mark(): void {
  const cut = clip.filter(c => c.cut).map(c => c.path);
  nodes.forEach((node, i) => {
    node.classList.toggle("sel", selected.includes(items[i].name));
    node.classList.toggle("cut", cut.includes(join(DIR, items[i].name)));
  });
}

// ---- 背景 ----
function paper(): void {
  const path = kingy.wallpaper();
  desk.classList.toggle("plain", path === null);
  const url = path === null ? "none" : `url("file:///${path.split("/").map(encodeURIComponent).join("/")}")`;
  if (desk.style.backgroundImage !== url) desk.style.backgroundImage = url;
}

// ---- 選択 ----
const selectedEntries = (): Entry[] => items.filter(e => selected.includes(e.name));

function select(index: number, shift: boolean, ctrl: boolean): void {
  const name = items[index].name;
  if (shift && anchor >= 0 && anchor < items.length) {
    const range = items.slice(Math.min(anchor, index), Math.max(anchor, index) + 1).map(e => e.name);
    selected = ctrl ? selected.concat(range.filter(n => !selected.includes(n))) : range;
  } else {
    if (ctrl) selected = selected.includes(name) ? selected.filter(n => n !== name) : selected.concat(name);
    else selected = [name];
    anchor = index;
  }
  cursor = index;
  mark();
}

// ---- 範囲選択とドラッグ ----
interface Band { x: number; y: number; base: string[]; on: boolean }
interface Carry { index: number; x: number; y: number; shift: boolean; ctrl: boolean; wasSelected: boolean; on: boolean }
let band: Band | null = null;
let carry: Carry | null = null;
let dropAt = -1; // 重なっているフォルダ

const itemAt = (target: EventTarget | null): number => {
  const node = (target as HTMLElement).closest(".item");
  return node ? Number(node.getAttribute("data-index")) : -1;
};

// (x, y) にあるアイコン
function under(x: number, y: number): number {
  return nodes.findIndex((_, i) => {
    const [left, top] = place(i);
    return x >= left && x < left + CELL_W && y >= top && y < top + CELL_H;
  });
}

function endDrag(): void {
  if (dropAt >= 0) nodes[dropAt]?.classList.remove("drop");
  dropAt = -1;
  band = null;
  carry = null;
  bandEl.style.display = "none";
  ghost.style.display = "none";
  ghost.textContent = "";
}

function startGhost(): void {
  ghost.style.display = "block";
  nodes.forEach((node, i) => {
    if (selected.includes(items[i].name)) ghost.append(node.cloneNode(true));
  });
}

document.addEventListener("mousedown", (e: MouseEvent) => {
  if (busy) return;
  if (popup.contains(e.target as Node) || subPopup.contains(e.target as Node)) return;
  closeMenu();
  endDrag();
  const index = itemAt(e.target);
  if (index < 0) {
    if (e.button !== 0 || !e.ctrlKey && !e.shiftKey) {
      selected = [];
      cursor = -1;
      mark();
    }
    if (e.button === 0) band = { x: e.clientX, y: e.clientY, base: selected.slice(), on: false };
    return;
  }
  const wasSelected = selected.includes(items[index].name);
  if (!wasSelected) select(index, e.shiftKey, e.ctrlKey);
  else if (e.shiftKey) select(index, true, e.ctrlKey);
  if (e.button === 0) carry = { index, x: e.clientX, y: e.clientY, shift: e.shiftKey, ctrl: e.ctrlKey, wasSelected, on: false };
});

const moved = (e: MouseEvent, from: { x: number; y: number }): boolean => Math.abs(e.clientX - from.x) >= 4 || Math.abs(e.clientY - from.y) >= 4;

document.addEventListener("mousemove", (e: MouseEvent) => {
  if (!(e.buttons & 1)) return endDrag();
  if (band) {
    if (!band.on && !moved(e, band)) return;
    band.on = true;
    const left = Math.min(band.x, e.clientX), right = Math.max(band.x, e.clientX);
    const top = Math.min(band.y, e.clientY), bottom = Math.max(band.y, e.clientY);
    Object.assign(bandEl.style, { display: "block", left: `${left}px`, top: `${top}px`, width: `${right - left + 1}px`, height: `${bottom - top + 1}px` });
    const hit = items.filter((_, i) => {
      const [x, y] = place(i);
      return x + 14 <= right && x + CELL_W - 14 >= left && y + 4 <= bottom && y + CELL_H - 4 >= top;
    }).map(x => x.name);
    const base = band.base;
    selected = base.concat(hit.filter(n => !base.includes(n)));
    mark();
  } else if (carry) {
    if (!carry.on) {
      if (!moved(e, carry)) return;
      carry.on = true;
      startGhost();
    }
    // 複製は元の場所に置いてあるので、ポインタが動いた分だけずらす
    ghost.style.transform = `translate(${e.clientX - carry.x}px, ${e.clientY - carry.y}px)`;
    const over = under(e.clientX, e.clientY);
    const next = over >= 0 && items[over].dir && !copying && !selected.includes(items[over].name) ? over : -1;
    if (next !== dropAt) {
      if (dropAt >= 0) nodes[dropAt].classList.remove("drop");
      if (next >= 0) nodes[next].classList.add("drop");
      dropAt = next;
    }
  }
});

document.addEventListener("mouseup", (e: MouseEvent) => {
  if (e.button !== 0) return;
  const c = carry;
  const folder = dropAt;
  endDrag();
  if (!c) return;
  if (!c.on) {
    if (c.wasSelected && !c.shift) select(c.index, false, c.ctrl);
    return;
  }
  if (folder >= 0) {
    const sources = selectedEntries().map(x => ({ path: join(DIR, x.name), dir: x.dir }));
    void transfer(sources, join(DIR, items[folder].name), !e.ctrlKey).then(finish);
  } else {
    reorder(cell(e.clientX, e.clientY));
  }
});

// 選んでいるものを、to 番目のマスに詰める
function reorder(to: number): void {
  const moving = selectedEntries();
  const rest = items.filter(x => !selected.includes(x.name));
  rest.splice(Math.min(to, rest.length), 0, ...moving);
  items = rest;
  saveOrder();
  render();
}

// ---- 操作 ----
function open(): void {
  const entry = selectedEntries()[0];
  if (!entry) return;
  const result = kingy.open(join(DIR, entry.name));
  if (result !== 0) void alertBox(t(result === 1 ? "noApp" : "openFailed"));
}

function pick(cut: boolean): void {
  clip = selectedEntries().map(e => ({ path: join(DIR, e.name), dir: e.dir, cut }));
  mark();
}

interface Source { path: string; dir: boolean }

// c を target に写す。失敗したら、途中まで写した分を片付ける
async function copyTo(c: Source, target: string): Promise<boolean> {
  copying = true;
  let last = performance.now();
  const tick: Tick = async () => {
    if (performance.now() - last < 30) return;
    await new Promise(resolve => setTimeout(resolve, 0)); // 画面を止めない
    last = performance.now();
  };
  const done = await copyAll(c.path, target, c.dir, tick);
  if (!done) deleteAll(target, c.dir);
  // このあと選択と並びが変わるので、ドラッグ・メニュー・ダイアログが終わるのを待つ
  while (carry || band || busy || popup.classList.contains("open")) await new Promise(resolve => setTimeout(resolve, 50));
  copying = false;
  return done;
}

// sources を dest に写す（cut なら移す）。できなければ理由の文字列のキー
async function transfer(sources: Source[], dest: string, cut: boolean): Promise<string | null> {
  for (const c of sources) {
    if (c.dir && `${dest}/`.startsWith(`${c.path}/`)) return "pasteSelf";
    if (exists(join(dest, split(c.path)[1]))) return "nameUsed";
  }
  for (const c of sources) {
    const target = join(dest, split(c.path)[1]);
    if (exists(target)) return "nameUsed"; // 前のものを写している間にできた
    if (!await copyTo(c, target)) return cut ? "moveFailed" : "copyFailed";
    if (cut && !deleteSource(c.path, target, c.dir)) return "moveFailed";
  }
  return null;
}

// 変えた後に読み直して、失敗していれば知らせる
function finish(error: string | null): void {
  load();
  saveOrder();
  if (error !== null) void alertBox(t(error));
}

async function paste(): Promise<void> {
  if (!clip.length || copying) return;
  const sources = clip;
  const names = sources.map(c => split(c.path)[1]);
  const error = await transfer(sources, DIR, sources[0].cut);
  if (error === null) {
    if (sources[0].cut && clip === sources) clip = [];
    selected = names;
  }
  finish(error === null || error === "pasteSelf" || error === "nameUsed" ? error : "pasteFailed");
}

async function remove(): Promise<void> {
  const entries = selectedEntries();
  if (!entries.length) return;
  const text = entries.length > 1 ? t("deleteMany", { n: entries.length }) : t(isLink(entries[0]) ? "deleteLink" : "deleteOne", { name: short(shown(entries[0])) });
  const answer = await dialog({ text, warn: true, buttons: [{ label: t("delete"), value: "ok" }, { label: t("cancel"), value: "" }], focus: 1 });
  if (answer.button !== "ok") return;
  let failed = false;
  for (const e of entries) {
    const path = join(DIR, e.name);
    if (!deleteAll(path, e.dir)) failed = true;
    clip = clip.filter(c => c.path !== path);
  }
  finish(failed ? "deleteFailed" : null);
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

// at は、作ったフォルダを置くマス
async function newFolder(at: number): Promise<void> {
  const name = await askName(t("newFolderName"), "");
  if (name === null) return;
  if (exists(join(DIR, name))) return alertBox(t("nameUsed"));
  if (!kingy.createDir(join(DIR, name))) return alertBox(t("createFailed"));
  load();
  selected = [name];
  reorder(at);
  cursor = items.findIndex(e => e.name === name);
}

// at は、作ったファイルを置くマス
async function newText(at: number): Promise<void> {
  let name = await askName(t("newTextName"), t("textDefault"));
  if (name === null) return;
  if (!/\.txt$/i.test(name)) name += ".txt";
  if (exists(join(DIR, name))) return alertBox(t("nameUsed"));
  if (!kingy.writeFile(join(DIR, name), "")) return alertBox(t("createFailed"));
  load();
  selected = [name];
  reorder(at);
  cursor = items.findIndex(e => e.name === name);
}

function launch(app: string, argument?: string): void {
  if (!kingy.launch(app, argument)) void alertBox(t("openFailed"));
}

async function rename(): Promise<void> {
  const entry = selectedEntries()[0];
  if (!entry || selected.length !== 1 || copying) return;
  // ショートカットは拡張子を出さない
  const suffix = isLink(entry) ? entry.name.slice(-LINK.length) : "";
  const base = await askName(t("renameTo"), shown(entry), NAME_MAX - suffix.length);
  if (base === null) return;
  const name = base + suffix;
  if (name === entry.name) return;
  const from = join(DIR, entry.name);
  const to = join(DIR, name);
  // 大文字と小文字だけの違いは、同じ名前として扱われる
  if (name.toLowerCase() === entry.name.toLowerCase() || exists(to)) return alertBox(t("nameUsed"));
  if (!await copyTo({ path: from, dir: entry.dir }, to) || !deleteSource(from, to, entry.dir)) return finish("renameFailed");
  clip = clip.filter(c => c.path !== from);
  // 途中で読み直していると、新しい名前のものも並んでいる
  items = items.filter(e => e.name !== name);
  const old = items.find(e => e.name === entry.name);
  if (old) old.name = name;
  selected = [name];
  saveOrder(); // 同じ場所に残す
  finish(null);
}

function arrange(key: (e: Entry) => string | number): void {
  const name = (e: Entry): string => (e.dir ? "0" : "1") + e.name.toLowerCase();
  items.sort((a: Entry, b: Entry): number => {
    if (a.dir !== b.dir) return a.dir ? -1 : 1;
    const x = key(a), y = key(b);
    if (x !== y) return x < y ? -1 : 1;
    return name(a) < name(b) ? -1 : name(a) > name(b) ? 1 : 0;
  });
  saveOrder();
  render();
}

function refresh(): void {
  load();
  paper();
}

// ---- メニュー ----
// 開いているメニューは、ほかのウィンドウより前に表示する
function syncOverlay(): void {
  setOverlay("menu", [popup, subPopup].filter(box => box.classList.contains("open")).map(box => box.getBoundingClientRect()));
}

function closeMenu(): void {
  popup.classList.remove("open");
  subPopup.classList.remove("open");
  syncOverlay();
}

// box に menu を並べて、画面からはみ出さない位置に出す。left は、右に入らないときの右端
function fill(box: HTMLElement, menu: MenuItem[], x: number, y: number, left = desk.clientWidth): void {
  box.textContent = "";
  for (const item of menu) {
    const node = document.createElement("div");
    if (item === "-") {
      node.className = "line";
    } else {
      node.className = item.off ? "entry off" : "entry";
      node.textContent = item.label;
      if (item.key) {
        const key = document.createElement("kbd");
        key.textContent = item.key;
        node.append(key);
      }
      if (item.sub) {
        const arrow = document.createElement("i");
        arrow.className = "more";
        node.append(arrow);
      }
      const openSub = (): void => {
        if (!item.sub) return;
        const rect = node.getBoundingClientRect();
        fill(subPopup, item.sub, box.getBoundingClientRect().right - 3, rect.top - 4, box.getBoundingClientRect().left + 3);
      };
      node.addEventListener("mouseover", () => {
        if (box !== popup) return;
        if (item.sub) openSub();
        else {
          subPopup.classList.remove("open");
          syncOverlay();
        }
      });
      node.addEventListener("mouseup", () => {
        if (item.off) return;
        if (item.sub) return openSub();
        closeMenu();
        item.run?.();
      });
    }
    box.append(node);
  }
  box.classList.add("open");
  box.style.left = `${x + box.offsetWidth <= desk.clientWidth ? x : left - box.offsetWidth}px`;
  box.style.top = `${Math.min(y, desk.clientHeight - box.offsetHeight)}px`;
  syncOverlay();
}

function showMenu(x: number, y: number, menu: MenuItem[]): void {
  closeMenu();
  fill(popup, menu, x, y, x);
}

window.addEventListener("blur", closeMenu);
document.addEventListener("contextmenu", (e: MouseEvent) => {
  e.preventDefault();
  if (busy) return;
  const pasteItem: MenuItem = { label: t("paste"), key: "Ctrl+V", off: !clip.length || copying, run: () => void paste() };
  if (itemAt(e.target) >= 0) {
    const many = selected.length !== 1;
    const entry = selectedEntries()[0];
    const file = many || !entry || entry.dir ? null : join(DIR, entry.name);
    showMenu(e.clientX, e.clientY, [
      { label: t("open"), key: "Enter", off: many, run: open },
      { label: t("openWith"), off: file === null || !kingy.openers(file).length, run: () => launch("openwith", file ?? "") },
      "-",
      { label: t("cut"), key: "Ctrl+X", run: () => pick(true) },
      { label: t("copy"), key: "Ctrl+C", run: () => pick(false) },
      pasteItem,
      "-",
      { label: t("rename"), key: "F2", off: many || copying, run: () => void rename() },
      { label: t("delete"), key: "Delete", run: () => void remove() },
    ]);
  } else {
    const at = cell(e.clientX, e.clientY);
    showMenu(e.clientX, e.clientY, [
      pasteItem,
      {
        label: t("new"), sub: [
          { label: t("newFolder"), key: "Ctrl+Shift+N", run: () => void newFolder(at) },
          "-",
          { label: t("textFile"), run: () => void newText(at) },
        ],
      },
      "-",
      { label: t("sortName"), run: () => arrange(() => 0) },
      { label: t("sortType"), run: () => arrange(x => split(x.name)[1].replace(/^.*?(\.[^.]*)?$/, "$1").toLowerCase()) },
      { label: t("sortSize"), run: () => arrange(x => kingy.size(join(DIR, x.name)) ?? 0) },
      "-",
      { label: t("refresh"), key: "F5", run: refresh },
      "-",
      { label: t("settings"), run: () => launch("settings", "desktop") },
      { label: t("sysinfo"), run: () => launch("sysinfo") },
    ]);
  }
});

document.addEventListener("dblclick", (e: MouseEvent) => {
  if (!busy && itemAt(e.target) >= 0 && !e.ctrlKey && !e.shiftKey) open();
});

// ---- ダイアログ ----
interface DialogOptions { text: string; warn?: boolean; field?: string; buttons: Choice[]; focus?: number }

async function dialog(options: DialogOptions): Promise<{ button: string; text: string }> {
  closeMenu();
  endDrag();
  busy = true;
  const answer = await showDialog({ title: t("title"), text: options.text, icon: options.warn ? "warning" : undefined, field: options.field, buttons: options.buttons, default: options.focus });
  busy = false;
  return answer;
}

function alertBox(text: string): Promise<void> {
  return dialog({ text, warn: true, buttons: [{ label: t("ok"), value: "" }] }).then(() => undefined);
}

// ---- キー ----
document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (busy) return;
  if (e.key === "Escape") {
    closeMenu();
    return endDrag();
  }
  if (e.ctrlKey) {
    const key = e.key.toLowerCase();
    if (key === "a") {
      selected = items.map(x => x.name);
      mark();
    } else if (key === "c") pick(false);
    else if (key === "x") pick(true);
    else if (key === "v") void paste();
    else if (key === "n" && e.shiftKey) void newFolder(items.length);
    else return;
    e.preventDefault();
    return;
  }
  const move = (to: number): void => {
    e.preventDefault();
    if (items.length) select(cursor < 0 ? 0 : Math.max(0, Math.min(items.length - 1, to)), e.shiftKey, false);
  };
  switch (e.key) {
    case "ArrowUp": return move(cursor - 1);
    case "ArrowDown": return move(cursor + 1);
    case "ArrowLeft": return move(cursor - rows());
    case "ArrowRight": return move(cursor + rows());
    case "Home": return move(0);
    case "End": return move(items.length - 1);
    case "Enter": return open();
    case "Delete": return void remove();
    case "F2": e.preventDefault(); return void rename();
    case "F5": e.preventDefault(); return refresh();
  }
});

window.addEventListener("resize", render);

// Only populate a newly created desktop. Never recreate a deleted shortcut.
if (list(DIR) === null && kingy.createDir(DIR)) {
  const names: string[] = [];
  for (const app of ["explorer", "memo", "settings"]) {
    const name = t("shortcut_" + app) + LINK;
    if (kingy.writeFile(join(DIR, name), "apps/" + app + "\n")) names.push(name);
  }
  if (names.length) kingy.writeFile(ORDER, names.join("\n") + "\n");
}
refresh();
let seen = kingy.revision();
setInterval(() => {
  const now = kingy.revision();
  if (now === seen || busy || carry || band) return;
  seen = now;
  kingy.audio.save(); // 音量キーで変えた音量を、次の起動でも使う
  refresh();
}, 1000);
