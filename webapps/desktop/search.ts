// ファイルの検索。浅いフォルダーから順に名前を調べ、終わったらテキストの中身を調べる。
// 入力と描画を止めないように、短く区切って進める
import { join, list } from "./fs.ts";

export interface Found { path: string; name: string; dir: boolean; inside: boolean } // inside は中身で見つけたもの

declare const kingy: {
  readFile(path: string): string | null;
  size(path: string): number | null;
  drives(): { path: string; label: string }[];
};

const SLICE_MS = 20; // 続けて調べる長さ
const PAUSE_MS = 4; // 区切りごとに空ける長さ
const TEXT_DELAY_MS = 300; // 入力が止まってから中身を調べるまで
const BATCH = 50; // 時計を見ずに続けて調べる名前の数
const MAX_FOUND = 50; // 名前と中身のそれぞれで出す数
const MAX_ENTRIES = 20000;
const MAX_TEXT = 256 << 10; // 中身を調べるファイルの大きさ
const TEXT = /\.(txt|md|log|csv|ini|json|html?|css|js|ts)$/i;
const LINK = /\.link$/i;

interface Item { path: string; name: string; dir: boolean }

// メニューを開いている間は、読んだフォルダーを覚えておく
let items: Item[] = [];
let folders: string[] | null = null; // まだ読んでいないフォルダー
let timer = 0;

// 大文字と小文字、ひらがなとカタカナを区別せずに、query を含むか
function matcher(query: string): (text: string) => boolean {
  const lower = query.toLowerCase();
  if (!/[\u3041-\u3096\u30a1-\u30f6]/.test(lower)) return text => text.toLowerCase().includes(lower);
  const pattern = Array.from(lower, c => {
    const code = c.charCodeAt(0);
    if (code >= 0x3041 && code <= 0x3096) return `[${c}${String.fromCharCode(code + 0x60)}]`;
    if (code >= 0x30a1 && code <= 0x30f6) return `[${String.fromCharCode(code - 0x60)}${c}]`;
    return c.replace(/[.*+?^${}()|[\]\\]/, "\\$&");
  }).join("");
  const re = new RegExp(pattern);
  return text => re.test(text.toLowerCase());
}

// アプリは一覧から探せるので、apps/ の中は見ない
function read(folder: string): void {
  for (const e of list(folder) ?? []) {
    if (items.length >= MAX_ENTRIES) return;
    if (!e.dir && LINK.test(e.name)) continue;
    const path = join(folder, e.name);
    items.push({ path, name: e.name, dir: e.dir });
    if (e.dir && path.toLowerCase() !== "apps") folders?.push(path);
  }
}

// 設定（API キーがある）とアプリのデータは、中身を調べない
function readable(item: Item): boolean {
  return !item.dir && TEXT.test(item.name) && !/^(system|appdata)\//i.test(item.path) && (kingy.size(item.path) ?? Infinity) <= MAX_TEXT;
}

export function stopSearch(): void {
  clearTimeout(timer);
}

export function closeSearch(): void {
  stopSearch();
  items = [];
  folders = null;
}

export function searchFiles(query: string, found: (file: Found) => void): void {
  stopSearch();
  folders ??= ["", ...kingy.drives().map(d => d.path)];
  const matches = matcher(query);
  const textFrom = performance.now() + TEXT_DELAY_MS;
  let nameAt = 0, names = 0;
  let textAt = 0, texts = 0;

  // 1 つ進める。名前がすべて終わったら false
  const stepName = (): boolean => {
    if (nameAt < items.length) {
      for (const end = Math.min(items.length, nameAt + BATCH); nameAt < end; nameAt++) {
        const item = items[nameAt];
        if (names >= MAX_FOUND || !matches(item.name)) continue;
        names++;
        found({ ...item, inside: false });
      }
      return true;
    }
    const folder = folders?.shift();
    if (folder === undefined) return false;
    read(folder);
    return true;
  };
  const stepText = (): boolean => {
    if (textAt >= items.length || texts >= MAX_FOUND) return false;
    const item = items[textAt++];
    if (matches(item.name) || !readable(item)) return true;
    const text = kingy.readFile(item.path);
    if (text !== null && matches(text)) {
      texts++;
      found({ ...item, inside: true });
    }
    return true;
  };

  let step = stepName;
  const run = (): void => {
    const end = performance.now() + SLICE_MS;
    do {
      if (step()) continue;
      if (step === stepText) return;
      step = stepText;
      timer = setTimeout(run, Math.max(PAUSE_MS, textFrom - performance.now()));
      return;
    } while (performance.now() < end);
    timer = setTimeout(run, PAUSE_MS);
  };
  timer = setTimeout(run, 0);
}
