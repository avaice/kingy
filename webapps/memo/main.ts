type Vars = Record<string, string | number>;
interface Entry { name: string; dir: boolean }
interface Field extends HTMLElement { value: string }
interface List extends HTMLElement { selected: number }
interface Choice { label: string; value: string }
type MenuItem = { label: string; key?: string; off?: boolean; on?: boolean; run?: () => void } | "-";

declare const kingy: {
  t(key: string, vars?: Vars): string;
  readFile(path: string): string | null;
  writeFile(path: string, text: string): boolean;
  readDir(path: string): Entry[] | null;
  createDir(path: string): boolean;
  size(path: string): number | null;
  argument: string | null;
  exit(): void;
  edit(target: HTMLElement, command: string, text?: string): void;
  dialog(options: { title?: string; text: string; icon?: string; field?: string; buttons: Choice[]; default?: number }): Promise<{ button: string; text: string }>;
};

const t = (key: string, vars?: Vars): string => kingy.t(key, vars);
const HOME = "memo"; // 初めて保存するときのフォルダ
const NAME_MAX = 255;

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
const text = $("text") as HTMLTextAreaElement;
let path: string | null = null; // 開いているファイル。無題なら null
let dirty = false;
let busy = false; // ダイアログが開いている

function name(): string {
  return path === null ? t("untitled") : baseName(path);
}

function renderName(): void {
  $("s-name").textContent = dirty ? `${name()} *` : name();
}

function renderPos(): void {
  const before = text.value.slice(0, text.selectionEnd ?? 0);
  const line = before.split("\n").length;
  const col = before.length - before.lastIndexOf("\n");
  $("s-pos").textContent = t("pos", { line, col });
}

function setDirty(value: boolean): void {
  dirty = value;
  renderName();
}

// 入力欄が受け付けない字（\r と制御文字）を落とす
function clean(s: string): string {
  return s.replace(/\r\n?/g, "\n").replace(/[\u0000-\u0008\u000b-\u001f\u007f-\u009f]/g, "");
}

function show(content: string, file: string | null): void {
  text.value = content;
  text.setSelectionRange(0, 0);
  path = file;
  setDirty(false);
  renderPos();
  text.focus();
}

// ---- ファイル ----
function load(file: string): boolean {
  const content = kingy.readFile(file);
  if (content === null) {
    void message(t("loadFailed"));
    return false;
  }
  if (content.includes("�")) {
    void message(t("notText"));
    return false;
  }
  show(clean(content), file);
  return true;
}

function write(file: string): boolean {
  if (!kingy.writeFile(file, text.value)) {
    void message(t("saveFailed"));
    return false;
  }
  path = file;
  setDirty(false);
  return true;
}

async function save(): Promise<boolean> {
  return path === null ? saveAs() : write(path);
}

async function saveAs(): Promise<boolean> {
  const file = await fileDialog(true);
  return file !== null && write(file);
}

// 変更を捨ててよいか。保存するか聞く。続けてよければ true
async function settle(): Promise<boolean> {
  if (!dirty) return true;
  const answer = await message(t("askSave", { name: short(name()) }), [
    { label: t("doSave"), value: "save" },
    { label: t("dontSave"), value: "discard" },
    { label: t("cancel"), value: "" },
  ]);
  if (answer === "save") return save();
  return answer === "discard";
}

async function newFile(): Promise<void> {
  if (await settle()) show("", null);
}

async function openFile(): Promise<void> {
  if (!(await settle())) return;
  const file = await fileDialog(false);
  if (file !== null) load(file);
}

async function exit(): Promise<void> {
  if (await settle()) kingy.exit();
}

function insertDate(): void {
  const d = new Date();
  const two = (n: number): string => String(n).padStart(2, "0");
  kingy.edit(text, "insert", `${d.getHours()}:${two(d.getMinutes())} ${d.getFullYear()}/${two(d.getMonth() + 1)}/${two(d.getDate())}`);
}

// 入力欄は高さの % が効かないので、入れ物に合わせる
function fit(): void {
  text.style.height = `${$("body").clientHeight}px`;
}

function toggleStatus(): void {
  $("app").classList.toggle("bare");
  fit();
  text.focus();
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
      entry.run?.();
    });
    return item;
  });
  popup.replaceChildren(...nodes);
  popup.className = "open";
  popup.style.left = `${Math.max(0, Math.min(x, window.innerWidth - popup.offsetWidth))}px`;
  popup.style.top = `${y}px`;
}

function menuItems(menu: string): MenuItem[] {
  const selected = (text.selectionStart ?? 0) !== (text.selectionEnd ?? 0);
  const edit = (command: string) => (): void => kingy.edit(text, command);
  if (menu === "file") {
    return [
      { label: t("new"), key: "Ctrl+N", run: () => void newFile() },
      { label: t("open"), key: "Ctrl+O", run: () => void openFile() },
      { label: t("save"), key: "Ctrl+S", run: () => void save() },
      { label: t("saveAs"), key: "Ctrl+Shift+S", run: () => void saveAs() },
      "-",
      { label: t("exit"), run: () => void exit() },
    ];
  }
  if (menu === "edit") {
    return [
      { label: t("undo"), key: "Ctrl+Z", run: edit("undo") },
      "-",
      { label: t("cut"), key: "Ctrl+X", off: !selected, run: edit("cut") },
      { label: t("copy"), key: "Ctrl+C", off: !selected, run: edit("copy") },
      { label: t("paste"), key: "Ctrl+V", run: edit("paste") },
      { label: t("delete"), key: "Del", off: !selected, run: () => kingy.edit(text, "insert", "") },
      "-",
      { label: t("selectAll"), key: "Ctrl+A", run: edit("selectAll") },
      { label: t("dateTime"), key: "F5", run: insertDate },
    ];
  }
  return [{ label: t("statusBar"), on: !$("app").classList.contains("bare"), run: toggleStatus }];
}

const menubar = $("menubar");
for (const menuName of ["file", "edit", "view"]) {
  const menu = make("div", "menu", t(menuName));
  const open = (): void => {
    const rect = menu.getBoundingClientRect();
    showMenu(rect.left, rect.bottom, menuItems(menuName), menuName);
    menu.className = "menu open";
  };
  menu.addEventListener("mousedown", (e: MouseEvent) => {
    e.stopPropagation();
    if (busy) return;
    if (menuOpen === menuName) {
      closeMenu();
      text.focus();
    } else {
      open();
    }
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
  return list.sort((a: Entry, b: Entry): number => (key(a) < key(b) ? -1 : key(a) > key(b) ? 1 : 0));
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
    fileField.value = save && path !== null ? baseName(path) : "";
    answerFile = (file: string | null): void => {
      $("file-veil").className = "veil";
      answerFile = null;
      busy = false;
      text.focus();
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
  const file = typed.includes(".") ? typed : `${typed}.txt`;
  if (!validName(file)) return void message(t("badName"));
  const target = join(dialogDir, hit ? hit.name : file);
  if (kingy.size(target) !== null) {
    const answer = await message(t("overwrite", { name: short(baseName(target)) }), [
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
text.addEventListener("input", () => {
  if (!dirty) setDirty(true);
  renderPos();
});
text.addEventListener("selectionchange", renderPos);

document.addEventListener("mousedown", (e: MouseEvent) => {
  if (!popup.contains(e.target as Node)) closeMenu();
});

document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.key === "Escape") {
    if (answerFile) answerFile(null);
    else if (menuOpen) {
      closeMenu();
      text.focus();
    }
    return;
  }
  if (busy) return;
  if (e.key === "F5" && !e.ctrlKey) insertDate();
  else if (!e.ctrlKey) return;
  else if (e.key.toLowerCase() === "n") void newFile();
  else if (e.key.toLowerCase() === "o") void openFile();
  else if (e.key.toLowerCase() === "s") void (e.shiftKey ? saveAs() : save());
  else return;
  e.preventDefault();
});

// 閉じるボタン。変更があれば聞いてから閉じる
window.addEventListener("beforeunload", (e: Event) => {
  if (!dirty) return;
  e.preventDefault();
  if (!busy) void exit();
});

window.addEventListener("resize", fit);
fit();
show("", null);
if (kingy.argument !== null) load(kingy.argument);
