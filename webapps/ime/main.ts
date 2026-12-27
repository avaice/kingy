// 日本語入力を切り替えるキーと、ユーザー辞書。変えたらすぐに保存して、カーネルに読み直させる
interface Field extends HTMLElement { value: string }
interface List extends HTMLElement { selected: number }
interface Button extends HTMLElement { disabled: boolean }

declare const kingy: {
  t(key: string): string;
  readFile(path: string): string | null;
  writeFile(path: string, text: string): boolean;
  createDir(path: string): boolean;
  applyIme(): void;
  dialog(options: { title?: string; text: string; icon?: string; buttons: { label: string; value: string }[] }): Promise<unknown>;
  exit(): void;
};

const KEYS = ["alt+grave", "grave", "ctrl+space", "shift+space", "capslock"]; // kernel/src/keyboard.rs と合わせる
const CONFIG = "system/config/ime.ini";
const WORDS = "system/config/userdict.txt"; // 1行が「よみ 単語」
const MAX_BYTES = 8192; // カーネルが読むのは、ここまで
const MAX_WORDS = 256;
const MAX_FIELD = 96; // 変換の候補として受け取れる長さ（byte）
const t = (key: string): string => kingy.t(key);
const $ = (id: string): HTMLElement => document.getElementById(id) as HTMLElement;
const bytes = (text: string): number => new TextEncoder().encode(text).length;

const toggle = $("toggle") as HTMLElement & { value: string };
const reading = $("reading") as Field;
const word = $("word") as Field;
let list = $("words") as List;
const remove = $("delete") as Button;
let entries: string[] = []; // 新しい順。ファイルには古い順に書く
let busy = false;

async function warn(key: string, focus: HTMLElement): Promise<void> {
  busy = true;
  await kingy.dialog({ title: t("title"), text: t(key), icon: "warning", buttons: [{ label: t("ok"), value: "" }] });
  busy = false;
  focus.focus();
}

function save(path: string, text: string): boolean {
  kingy.createDir("system"); // すでにあれば何も起きない
  kingy.createDir("system/config");
  if (!kingy.writeFile(path, text)) return false;
  kingy.applyIme();
  return true;
}

function savedKey(): string {
  const line = (kingy.readFile(CONFIG) ?? "").split("\n").find(line => line.split("=")[0].trim() === "toggle");
  const key = line?.slice(line.indexOf("=") + 1).trim() ?? "";
  return KEYS.includes(key) ? key : KEYS[0];
}

function show(selected: number): void {
  list.replaceChildren(...entries.map(entry => {
    const item = document.createElement("k-item");
    item.textContent = entry;
    return item;
  }));
  list.selected = Math.min(selected, entries.length - 1);
  remove.disabled = list.selected < 0;
}

// 書けなかったら、今の中身のままにする
function change(next: string[], selected: number): boolean {
  if (!save(WORDS, next.map(entry => entry + "\n").reverse().join(""))) return false;
  entries = next;
  show(selected);
  return true;
}

function add(): void {
  if (busy) return;
  const [from, to] = [reading.value.trim(), word.value.trim()];
  const next = [`${from} ${to}`, ...entries];
  if (!/^[ぁ-ゖー]+$/.test(from)) void warn("badReading", reading);
  else if (to === "") void warn("noWord", word);
  else if (Math.max(bytes(from), bytes(to)) > MAX_FIELD) void warn("tooLong", bytes(from) > MAX_FIELD ? reading : word);
  else if (next.length > MAX_WORDS || bytes(next.join("\n")) + 1 > MAX_BYTES) void warn("full", word);
  else if (!change(next, 0)) void warn("saveFailed", word);
  else {
    // k-list は選んだ行までスクロールしないので、作り直して先頭に戻す
    const fresh = list.cloneNode(true) as List;
    list.replaceWith(fresh);
    list = fresh;
    listen();
    reading.value = word.value = "";
    reading.focus();
  }
}

function erase(): void {
  const at = list.selected;
  if (busy || at < 0) return;
  if (change(entries.filter((_, i) => i !== at), at)) list.focus();
  else void warn("saveFailed", list);
}

function listen(): void {
  list.addEventListener("change", () => {
    remove.disabled = list.selected < 0; // 空いている所を押すと、選択が外れる
  });
  list.addEventListener("keydown", (e: KeyboardEvent) => {
    if (e.key === "Delete") erase();
  });
}

document.title = t("title");
window.resizeTo(360 + window.outerWidth - window.innerWidth, 340 + window.outerHeight - window.innerHeight);
$("toggle-label").textContent = t("toggle");
$("dictionary").textContent = t("dictionary");
$("reading-label").textContent = t("reading");
$("word-label").textContent = t("word");
$("add").textContent = t("add");
remove.textContent = t("delete");
for (const key of KEYS) {
  const option = document.createElement("option");
  option.value = key;
  option.textContent = t(key);
  toggle.append(option);
}
toggle.value = savedKey();
entries = (kingy.readFile(WORDS) ?? "").split("\n").map(line => line.trim()).filter(line => line !== "").reverse();
show(0);
listen();

toggle.addEventListener("change", () => {
  if (save(CONFIG, `toggle=${toggle.value}\n`)) return;
  toggle.value = savedKey();
  void warn("saveFailed", toggle);
});
reading.addEventListener("submit", () => word.focus());
word.addEventListener("submit", add);
$("add").addEventListener("click", add);
remove.addEventListener("click", erase);
document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (!busy && e.key === "Escape") kingy.exit();
});
reading.focus();
