import { type Kind, type Lang, type State, COMMENT, NAME, SCRIPT, STYLE, TAG, TEXT, VAL, VALUE, langOf, lex, paint, same, start } from "./lex.ts";
import { format } from "./format.ts";
import { CSS_PROPS, HTML_TAGS, JS_WORDS, TS_WORDS, VOID_TAGS, cssValues, htmlAttrs } from "./words.ts";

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
  runFolder(dir: string): string | null;
  pack(dir: string, out: string): string | null;
  dialog(options: { title?: string; text: string; icon?: string; field?: string; buttons: Choice[]; default?: number }): Promise<{ button: string; text: string }>;
};

const t = (key: string, vars?: Vars): string => kingy.t(key, vars);
const HOME = "code"; // 初めて保存するときのフォルダ
const SETTINGS = "appdata/code/settings.json"; // 配色・ツリー・開いたフォルダー
const NAME_MAX = 32; // ファイル名は ASCII で 32 文字まで
const LINE = 18; // 行の高さ（style.css と同じ）
const PAD = 4; // 本文の上の余白（style.css と同じ）
const SHOWN = 10; // 候補を一度に見せる数
const BAR = 12; // 横のスクロールバーに隠れないように空ける高さ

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
let text: HTMLTextAreaElement; // 前に出ているタブの入力欄
const hl = $("hl");
const nums = $("nums");
const scroller = $("scroll");
const measure = $("measure");
const rowsBox = $("rows");
let path: string | null = null; // 開いているファイル。無題なら null
let dirty = false;
let busy = false; // ダイアログが開いている
let lang: Lang = "text";
let unit = "  "; // 1 段のインデント

// 行ごとの字・行頭の状態（行の数 + 1 個。最後は文末の状態）・行頭の位置・色を付けた HTML・幅（字の数）
let lines: string[] = [""];
let starts: State[] = [start(), start()];
let heads: number[] = [0];
let painted: (string | null)[] = [null];
let widths: number[] = [0];
let widest = 0;
// 描いている行の範囲。見えている行の前後 MARGIN 行だけを描く
const MARGIN = 40;
let first = 0;
let last = 0;

// ---- タブ ----
// 前に出ているタブの状態は上の変数にあり、切り替えるときに Tab へしまう
interface Tab {
  area: HTMLTextAreaElement;
  path: string | null;
  dirty: boolean;
  lang: Lang;
  unit: string;
  lines: string[];
  starts: State[];
  heads: number[];
  painted: (string | null)[];
  widths: number[];
  widest: number;
  top: number;
  left: number;
  tidy: string | null; // 保存のときの整形。前に出たときに入力欄に入れる
}
const tabs: Tab[] = [];
let active: Tab | null = null;

function name(file: string | null = path): string {
  return file === null ? t("untitled") : baseName(file);
}

function renderName(): void {
  $("s-name").textContent = dirty ? `${name()} *` : name();
  renderTabs();
}

function stash(): void {
  if (active) Object.assign(active, { path, dirty, lang, unit, lines, starts, heads, painted, widths, widest, top: scroller.scrollTop, left: scroller.scrollLeft });
}

function activate(tab: Tab): void {
  if (tab === active) return;
  stash();
  closeSuggest();
  if (active) active.area.style.display = "none";
  active = tab;
  ({ path, dirty, lang, unit, lines, starts, heads, painted, widths, widest } = tab);
  text = tab.area;
  text.style.display = "";
  (after = null), (ours = false), (words = null);
  resize();
  scroller.scrollTop = tab.top;
  scroller.scrollLeft = tab.left;
  renderRows(true);
  $("s-lang").textContent = t(`lang_${lang}`);
  renderName();
  renderPos();
  renderTree();
  text.focus();
  applyTidy();
}

function addTab(): Tab {
  const area = document.createElement("textarea");
  area.className = "text";
  area.spellcheck = false;
  area.setAttribute("wrap", "off");
  area.setAttribute("autocomplete", "off");
  area.style.display = "none";
  $("doc").append(area);
  wire(area);
  const tab: Tab = { area, path: null, dirty: false, lang: "text", unit: "  ", lines: [""], starts: [start(), start()], heads: [0], painted: [null], widths: [0], widest: 0, top: 0, left: 0, tidy: null };
  tabs.push(tab);
  activate(tab);
  return tab;
}

// 前のタブが、何も書いていない無題なら使い回す
function freshTab(): void {
  if (path !== null || dirty || text.value !== "") addTab();
}

async function closeTab(tab: Tab): Promise<void> {
  activate(tab);
  if (!(await settle())) return;
  const at = tabs.indexOf(tab);
  tabs.splice(at, 1);
  tab.area.remove();
  active = null;
  if (tabs.length === 0) {
    addTab();
    show("", null);
  } else {
    activate(tabs[Math.min(at, tabs.length - 1)]);
  }
}

function step(by: number): void {
  if (!active || tabs.length < 2) return;
  activate(tabs[(tabs.indexOf(active) + by + tabs.length) % tabs.length]);
}

function renderTabs(): void {
  stash();
  $("tabs").replaceChildren(...tabs.map((tab: Tab): HTMLElement => {
    const el = make("div", tab === active ? "tab on" : "tab");
    el.append(make("span", "tab-name", tab.dirty ? `${name(tab.path)} *` : name(tab.path)));
    const x = make("span", "tab-x", "×");
    x.addEventListener("mousedown", (e: MouseEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (!busy) void closeTab(tab);
    });
    // 押しても入力欄からフォーカスを外さない
    el.addEventListener("mousedown", (e: MouseEvent) => {
      e.preventDefault();
      if (!busy) activate(tab);
    });
    el.append(x);
    return el;
  }));
}

function renderPos(): void {
  const at = text.selectionEnd ?? 0;
  const line = lineOf(at);
  $("s-pos").textContent = t("pos", { line: line + 1, col: at - heads[line] + 1 });
}

function setDirty(value: boolean): void {
  dirty = value;
  renderName();
}

// 入力欄が受け付けない字（\r と制御文字）を落とす
function clean(s: string): string {
  return s.replace(/\r\n?/g, "\n").replace(/[\u0000-\u0008\u000b-\u001f\u007f-\u009f]/g, "");
}

// 字下げの単位を、行頭の空白から決める
function guessUnit(s: string): string {
  let tabs = 0, least = 0;
  for (const m of s.matchAll(/^([ \t]+)\S/gm)) {
    if (m[1][0] === "\t") tabs++;
    else if (least === 0 || m[1].length < least) least = m[1].length;
  }
  if (tabs > 0 && (least === 0 || tabs > 2)) return "\t";
  return " ".repeat(least >= 2 && least <= 8 ? least : 2);
}

function show(content: string, file: string | null): void {
  path = file;
  lang = langOf(file ?? "");
  unit = guessUnit(content);
  $("s-lang").textContent = t(`lang_${lang}`);
  text.value = content;
  text.setSelectionRange(0, 0);
  rebuild();
  scroller.scrollTop = 0;
  scroller.scrollLeft = 0;
  setDirty(false);
  renderPos();
  renderTree();
  text.focus();
}

// ---- 色付け ----
function rebuild(): void {
  lines = text.value.split("\n");
  starts = [start()];
  for (let i = 0; i < lines.length; i++) starts.push(lex(lines[i], starts[i], lang).end);
  painted = lines.map(() => null);
  widths = lines.map(columns);
  widest = Math.max(...widths);
  measureHeads(0);
  resize();
  renderRows(true);
  words = null;
}

// 変わった行だけ読み直す。行末の状態が前と同じになったら、その先は読まない
function update(): void {
  const next = text.value.split("\n");
  let a = 0;
  const shorter = Math.min(lines.length, next.length);
  while (a < shorter && lines[a] === next[a]) a++;
  let oldEnd = lines.length, newEnd = next.length;
  while (oldEnd > a && newEnd > a && lines[oldEnd - 1] === next[newEnd - 1]) {
    oldEnd--;
    newEnd--;
  }
  const fresh = next.slice(a, newEnd);
  starts.splice(a + 1, oldEnd - a, ...fresh.map(() => starts[a]));
  painted.splice(a, oldEnd - a, ...fresh.map(() => null));
  const gone = widths.splice(a, oldEnd - a, ...fresh.map(columns));
  for (let i = a; i < newEnd; i++) widest = Math.max(widest, widths[i]);
  if (gone.includes(widest)) widest = Math.max(...widths);
  const count = lines.length;
  lines = next;
  let i = a;
  for (; i < lines.length; i++) {
    const r = lex(lines[i], starts[i], lang);
    painted[i] = null;
    const settled = i >= newEnd && same(r.end, starts[i + 1]);
    starts[i + 1] = r.end;
    if (settled) break;
  }
  measureHeads(a);
  resize();
  if (lines.length !== count) renderRows(true);
  else repaint(a, i + 1);
  if (a !== caretLine() || newEnd - a !== 1 || oldEnd - a !== 1) words = null;
}

function measureHeads(from: number): void {
  heads.length = lines.length;
  for (let i = from; i < lines.length; i++) heads[i] = i === 0 ? 0 : heads[i - 1] + lines[i - 1].length + 1;
}

// 行の幅（字の数。タブは 4 字ごと、ASCII でない字は 2 字に数える）
function columns(line: string): number {
  let col = 0;
  for (const c of line) col = c === "\t" ? col - col % 4 + 4 : col + (c < "\u0080" ? 1 : 2);
  return col;
}

// 文書の大きさ。入力欄と色付きの層はこの大きさに広げる
function resize(): void {
  hl.style.width = `${8 + (widest + 2) * charWidth() + 24}px`;
  hl.style.height = `${PAD * 2 + lines.length * LINE}px`;
  const width = Math.max(3, String(lines.length).length) * charWidth() + 20;
  $("gutter").style.width = `${width}px`;
  scroller.style.left = `${width}px`;
}

function rowHtml(i: number): string {
  let html = painted[i];
  if (html == null) {
    html = paint(lines[i], lex(lines[i], starts[i], lang).tokens);
    painted[i] = html;
  }
  return html;
}

// 見えている行が描いた範囲から出たら、描き直す
function renderRows(force: boolean): void {
  const top = scroller.scrollTop, height = scroller.clientHeight;
  const from = Math.max(0, Math.floor((top - PAD) / LINE));
  const to = Math.min(lines.length, Math.ceil((top + height - PAD) / LINE) + 1);
  if (force || from < first || to > last) {
    first = Math.max(0, from - MARGIN);
    last = Math.min(lines.length, to + MARGIN);
    const html: string[] = [];
    const numbers: string[] = [];
    for (let i = first; i < last; i++) {
      html.push(`<div>${rowHtml(i)}</div>`);
      numbers.push(String(i + 1));
    }
    rowsBox.style.top = `${PAD + first * LINE}px`;
    rowsBox.innerHTML = html.join("");
    nums.textContent = numbers.join("\n");
  }
  nums.style.top = `${PAD + first * LINE - top}px`;
}

// 行の数が変わらないとき、[from, to) のうち描いている行だけ描き直す
function repaint(from: number, to: number): void {
  const rows = rowsBox.children;
  for (let i = Math.max(from, first); i < Math.min(to, last); i++) (rows[i - first] as HTMLElement).innerHTML = rowHtml(i);
}

let char = 0;
function charWidth(): number {
  if (char === 0) {
    measure.textContent = "0000000000";
    char = Math.max(1, measure.getBoundingClientRect().width / 10);
  }
  return char;
}

// 文書の左上からの、pos の境目の位置
function caretXY(pos: number): { x: number; y: number } {
  const line = lineOf(pos);
  const head = lines[line].slice(0, pos - heads[line]);
  let x = 0;
  if (/^[\t\x20-\x7e]*$/.test(head)) {
    // ASCII だけなら字の数から決める（タブは 4 字ごと）
    let col = 0;
    for (const c of head) col = c === "\t" ? col - col % 4 + 4 : col + 1;
    x = col * charWidth();
  } else {
    measure.textContent = head;
    x = measure.getBoundingClientRect().width;
  }
  return { x: 8 + x, y: PAD + line * LINE };
}

function lineOf(pos: number): number {
  let lo = 0, hi = heads.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (heads[mid] <= pos) lo = mid;
    else hi = mid - 1;
  }
  return lo;
}

function caretLine(): number {
  return lineOf(text.selectionEnd ?? 0);
}

// カーソルが見えるように、外側をスクロールする
function follow(): void {
  const { x, y } = caretXY(text.selectionEnd ?? 0);
  const h = scroller.clientHeight, w = scroller.clientWidth;
  if (y < scroller.scrollTop) scroller.scrollTop = Math.max(0, y - PAD);
  else if (y + LINE + BAR > scroller.scrollTop + h) scroller.scrollTop = y + LINE + BAR - h;
  if (x < scroller.scrollLeft + 8) scroller.scrollLeft = Math.max(0, x - 40);
  else if (x + 2 > scroller.scrollLeft + w) scroller.scrollLeft = x + 40 - w;
  renderRows(false);
}

// ---- 文脈 ----
interface Ctx {
  sub: Lang; // その場所の言語（HTML の中の script は js）
  st: State; // 行頭から pos までを読んだ状態
  open: Kind; // pos が閉じていない文字列・コメントの中
  last: (number | Kind)[]; // pos の直前の字（始まり, 終わり, 種類）。行頭からの位置
  ls: number; // 行の始まり
}

function ctxAt(pos: number): Ctx {
  const v = text.value;
  const ls = v.lastIndexOf("\n", pos - 1) + 1;
  const r = lex(v.slice(ls, pos), starts[lineOf(pos)] ?? start(), lang);
  let sub: Lang = lang;
  if (lang === "html") sub = r.end.html === SCRIPT ? "js" : r.end.html === STYLE ? "css" : "html";
  const open: Kind = r.open || (lang === "html" && sub === "html" && (r.end.html === VALUE || r.end.html === COMMENT) ? "str" : "");
  return { sub, st: r.end, open, last: r.tokens.slice(-3), ls };
}

function code(c: Ctx): boolean {
  return c.sub !== "text" && c.open === "";
}

// ---- 編集 ----
// [from, to) を s で置き換える。caret があれば、置き換えた後にそこを選ぶ
let after: [number, number] | null = null;
let ours = false;
function replace(from: number, to: number, s: string, caret?: number, caretEnd?: number): void {
  text.setSelectionRange(from, to);
  kingy.edit(text, "insert", s);
  ours = true;
  if (caret !== undefined) after = [caret, caretEnd ?? caret];
}

function indentOf(line: string): string {
  return /^[ \t]*/.exec(line)?.[0] ?? "";
}

// 1 段浅くした字下げ
function outdent(indent: string): string {
  if (indent.endsWith("\t")) return indent.slice(0, -1);
  const size = unit === "\t" ? 4 : unit.length;
  const spaces = indent.length - indent.trimEnd().length;
  return indent.slice(0, indent.length - Math.min(spaces, (spaces - 1) % size + 1));
}

const PAIRS: Record<string, string> = { "(": ")", "[": "]", "{": "}" };

// 改行。字下げを引き継ぎ、開いた括弧・タグの後は 1 段深くする
function newline(): boolean {
  const v = text.value;
  const s = text.selectionStart ?? 0, e = text.selectionEnd ?? 0;
  const ls = v.lastIndexOf("\n", s - 1) + 1;
  const head = v.slice(ls, s);
  const indent = indentOf(head);
  const c = ctxAt(s);
  const before = head.trimEnd();
  const tail = v.slice(e);
  let deeper = false, between = false;
  if (code(c)) {
    const last = before.slice(-1);
    if (PAIRS[last]) {
      deeper = true;
      between = tail.slice(indentOf(tail).length)[0] === PAIRS[last];
    } else if (c.sub === "html" && last === ">") {
      const m = /<([A-Za-z][\w-]*)(?:[^<>]*[^/<>])?>$/.exec(before);
      const tag = m?.[1].toLowerCase();
      if (tag && !VOID_TAGS.has(tag) && !before.slice(m!.index).includes(`</${tag}`)) {
        deeper = true;
        between = new RegExp(`^[ \\t]*</${tag}\\s*>`, "i").test(tail);
      }
    }
  }
  if (between) {
    const inner = `\n${indent}${unit}`;
    replace(s, e + indentOf(tail).length, `${inner}\n${indent}`, s + inner.length);
  } else {
    replace(s, e, `\n${indent}${deeper ? unit : ""}`);
  }
  return true;
}

// Tab・Shift+Tab。複数行を選んでいれば、行ごとにずらす
function tab(back: boolean): boolean {
  const v = text.value;
  const s = text.selectionStart ?? 0, e = text.selectionEnd ?? 0;
  const ls = v.lastIndexOf("\n", s - 1) + 1;
  const multi = v.slice(s, e).includes("\n");
  if (!multi && !back) {
    if (unit === "\t") replace(s, e, "\t");
    else replace(s, e, " ".repeat(unit.length - (s - ls) % unit.length));
    return true;
  }
  const last = e > s && v[e - 1] === "\n" ? e - 1 : e;
  let le = v.indexOf("\n", last);
  if (le < 0) le = v.length;
  const block = v.slice(ls, le).split("\n");
  const changed = block.map((line: string): string => {
    if (!back) return line.trim() === "" ? line : unit + line;
    const indent = indentOf(line);
    return outdent(indent) + line.slice(indent.length);
  }).join("\n");
  if (changed === v.slice(ls, le)) return true;
  if (multi) replace(ls, le, changed, ls, ls + changed.length);
  else replace(ls, le, changed, Math.max(ls, s - (le - ls - changed.length)));
  return true;
}

// 空の括弧・引用符の間なら、両方を消す。字下げだけの行なら 1 段ずつ消す
function backspace(): boolean {
  const v = text.value;
  const s = text.selectionStart ?? 0, e = text.selectionEnd ?? 0;
  if (s !== e || s === 0) return false;
  const two = v.slice(s - 1, s + 1);
  if (["()", "[]", "{}", '""', "''", "``"].includes(two) && code(ctxAt(s - 1))) {
    replace(s - 1, s + 1, "");
    return true;
  }
  const ls = v.lastIndexOf("\n", s - 1) + 1;
  const head = v.slice(ls, s);
  if (unit !== "\t" && head.length > 0 && /^ +$/.test(head)) {
    replace(ls, s, outdent(head));
    return true;
  }
  return false;
}

// 開き括弧。選んでいれば囲み、なければ閉じ括弧も入れる
function opener(c: string): boolean {
  const v = text.value;
  const s = text.selectionStart ?? 0, e = text.selectionEnd ?? 0;
  const ctx = ctxAt(s);
  if (!code(ctx) || ctx.sub === "html" && ctx.st.html === TEXT) return false;
  if (s !== e) {
    replace(s, e, c + v.slice(s, e) + PAIRS[c], s + 1, e + 1);
    return true;
  }
  const next = v[s] ?? "";
  if (next !== "" && !/[\s)\]};,]/.test(next)) return false;
  replace(s, s, c + PAIRS[c], s + 1);
  return true;
}

// 閉じ括弧。すぐ後ろに同じ字があれば飛び越す。字下げだけの行なら 1 段戻す
function closer(c: string): boolean {
  const v = text.value;
  const s = text.selectionStart ?? 0, e = text.selectionEnd ?? 0;
  if (s !== e) return false;
  const ctx = ctxAt(s);
  if (!code(ctx)) return false;
  if (v[s] === c) {
    text.setSelectionRange(s + 1, s + 1);
    return true;
  }
  const head = v.slice(ctx.ls, s);
  if (head.length > 0 && /^[ \t]+$/.test(head)) {
    replace(ctx.ls, s, outdent(head) + c);
    return true;
  }
  return false;
}

// 引用符。対で入れ、閉じる側を打ったら飛び越す
function quote(q: string): boolean {
  const v = text.value;
  const s = text.selectionStart ?? 0, e = text.selectionEnd ?? 0;
  const ctx = ctxAt(s);
  if (ctx.sub === "text" || ctx.sub === "html" && ctx.st.html !== TAG && ctx.open === "") return false;
  if (s !== e) {
    if (ctx.open !== "") return false;
    replace(s, e, q + v.slice(s, e) + q, s + 1, e + 1);
    return true;
  }
  if (v[s] === q && (ctx.open === "str" || v[s - 1] === q)) {
    text.setSelectionRange(s + 1, s + 1);
    return true;
  }
  if (ctx.open !== "") return false;
  if (/[\w$]/.test(v[s - 1] ?? "") || /[\w$]/.test(v[s] ?? "")) return false;
  replace(s, s, q + q, s + 1);
  return true;
}

// 開きタグの > を打ったら、閉じタグを入れる
function tagEnd(): boolean {
  const v = text.value;
  const s = text.selectionStart ?? 0, e = text.selectionEnd ?? 0;
  if (s !== e) return false;
  const ctx = ctxAt(s);
  if (ctx.sub !== "html" || ctx.st.html !== TAG) return false;
  const tag = ctx.st.tag;
  if (tag === "" || tag[0] === "/" || tag[0] === "!" || VOID_TAGS.has(tag) || v[s - 1] === "/") return false;
  if (v.slice(s).startsWith(`</${tag}>`)) return false;
  replace(s, s, `></${tag}>`, s + 1);
  return true;
}

// < の後に / を打ったら、閉じていないいちばん内側のタグを閉じる
function slash(): boolean {
  const v = text.value;
  const s = text.selectionStart ?? 0, e = text.selectionEnd ?? 0;
  if (s !== e || v[s - 1] !== "<") return false;
  const ctx = ctxAt(s - 1);
  if (ctx.sub !== "html" || ctx.st.html !== TEXT || ctx.open !== "") return false;
  const tag = unclosed(v.slice(0, s - 1));
  if (tag === null) return false;
  const head = v.slice(ctx.ls, s - 1);
  if (/^[ \t]+$/.test(head)) replace(ctx.ls, s, `${outdent(head)}</${tag}>`);
  else replace(s, s, `/${tag}>`);
  return true;
}

function unclosed(html: string): string | null {
  const stack: string[] = [];
  const body = html.replace(/<!--[\s\S]*?(-->|$)/g, "").replace(/(<(script|style)\b[^>]*>)[\s\S]*?(<\/\2\s*>|$)/gi, "$1$3");
  for (const m of body.matchAll(/<(\/?)([A-Za-z][\w-]*)[^<>]*?(\/?)>/g)) {
    const tag = m[2].toLowerCase();
    if (m[1]) {
      const at = stack.lastIndexOf(tag);
      if (at >= 0) stack.length = at;
    } else if (!m[3] && !VOID_TAGS.has(tag)) {
      stack.push(tag);
    }
  }
  return stack.pop() ?? null;
}

// ---- 補完 ----
interface Cand { word: string; insert: string; back: number } // back: 入れた後、カーソルを後ろから何字戻すか
const box = $("suggest");
let cands: Cand[] = [];
let pick = 0;
let top = 0;
let from = -1; // 置き換える語の始まり。-1 は閉じている
let words: Set<string> | null = null; // ファイルの中の語（カーソルの行を除く）
let wordsLine = -1;

function fileWords(): Set<string> {
  const line = caretLine();
  if (words === null || wordsLine !== line) {
    words = new Set();
    wordsLine = line;
    lines.forEach((s: string, i: number) => {
      if (i === line) return;
      for (const m of s.matchAll(/[A-Za-z_$][\w$]*/g)) if (m[0].length > 2) words!.add(m[0]);
    });
  }
  return words;
}

// キーワードとファイルの中の語。ファイルの語が変わるまで使い回す
let pool: string[] = [];
let poolSet = new Set<string>();
let poolLow: string[] = [];
let poolOf: Set<string> | null = null;
let poolTs = false;
function jsPool(ts: boolean): string[] {
  const own = fileWords();
  if (poolOf !== own || poolTs !== ts) {
    poolOf = own;
    poolTs = ts;
    poolSet = new Set([...(ts ? TS_WORDS : []), ...JS_WORDS, ...own]);
    pool = [...poolSet];
    poolLow = pool.map((w: string) => w.toLowerCase());
  }
  return pool;
}

// pos の前にある、字 char が続く部分
function wordBefore(pos: number, char: RegExp): string {
  const v = text.value;
  let i = pos;
  while (i > 0 && char.test(v[i - 1])) i--;
  return v.slice(i, pos);
}

function closeSuggest(): void {
  if (from < 0) return;
  from = -1;
  box.className = "";
}

function suggest(force: boolean): void {
  const v = text.value;
  const s = text.selectionStart ?? 0;
  if (s !== text.selectionEnd) return closeSuggest();
  const ctx = ctxAt(s);
  if (ctx.open !== "" || ctx.sub === "text" || ctx.sub === "json") return closeSuggest();
  let list: string[] = [];
  let pooled: string[] = []; // JS のキーワードとファイルの語（poolLow と同じ並び）
  let word = /[\w$]/;
  const plain = (w: string): Cand => ({ word: w, insert: w, back: 0 });
  let out: (w: string) => Cand = plain;
  if (ctx.sub === "html") {
    word = /[\w-]/;
    const typingTag = /<\/?[\w-]*$/.test(v.slice(ctx.ls, s))
      && (ctx.st.html === TEXT || ctx.st.html === TAG && ctx.last[2] === "tag" && ctx.last[1] === s - ctx.ls);
    if (typingTag) {
      list = HTML_TAGS;
    } else if (ctx.st.html === TAG) {
      list = htmlAttrs(ctx.st.tag);
      out = (w: string): Cand => ({ word: w, insert: `${w}=""`, back: 1 });
      if (v[s] === "=") out = plain;
    } else {
      return closeSuggest();
    }
  } else if (ctx.sub === "css") {
    word = /[\w-]/;
    if (ctx.st.css === VAL) list = cssValues(ctx.st.prop);
    else if (ctx.st.css === NAME) {
      list = CSS_PROPS;
      out = (w: string): Cand => ({ word: w, insert: `${w}: `, back: 0 });
    } else return closeSuggest();
  } else {
    pooled = jsPool(ctx.sub === "ts");
    // カーソルのある語そのものは出さない
    let end = s;
    while (end < v.length && word.test(v[end])) end++;
    const here = wordBefore(s, word) + v.slice(s, end);
    list = (lines[caretLine()].match(/[A-Za-z_$][\w$]*/g) ?? []).filter((w: string) => w !== here && !poolSet.has(w));
  }
  const prefix = wordBefore(s, word);
  const tagStart = ctx.sub === "html" && list === HTML_TAGS;
  if (prefix === "" && !force && !tagStart) return closeSuggest();
  const low = prefix.toLowerCase();
  const hits = list.filter((w: string) => w !== prefix && w.toLowerCase().startsWith(low));
  pooled.forEach((w: string, i: number) => {
    if (w !== prefix && poolLow[i].startsWith(low)) hits.push(w);
  });
  hits.sort((a: string, b: string): number => {
    const ea = a.startsWith(prefix) ? 0 : 1, eb = b.startsWith(prefix) ? 0 : 1;
    return ea - eb || a.length - b.length || (a < b ? -1 : a > b ? 1 : 0);
  });
  const unique = [...new Set(hits)].slice(0, 200);
  if (unique.length === 0) return closeSuggest();
  const keep = from === s - prefix.length && cands[pick] ? cands[pick].word : "";
  cands = unique.map(out);
  pick = Math.max(0, cands.findIndex(c => c.word === keep));
  top = Math.max(0, Math.min(top, pick, cands.length - SHOWN));
  if (pick >= top + SHOWN) top = pick - SHOWN + 1;
  from = s - prefix.length;
  renderSuggest();
}

function renderSuggest(): void {
  box.replaceChildren(...cands.slice(top, top + SHOWN).map((c: Cand, i: number) => {
    const row = make("div", top + i === pick ? "on" : "", c.word);
    row.addEventListener("mousedown", (e: MouseEvent) => {
      e.preventDefault();
      pick = top + i;
      accept();
    });
    return row;
  }));
  box.className = "open";
  const { x, y } = caretXY(from);
  const area = scroller.getBoundingClientRect();
  const left = area.left + x - scroller.scrollLeft - 9;
  const below = area.top + y - scroller.scrollTop + LINE;
  const height = box.offsetHeight;
  box.style.left = `${Math.max(0, Math.min(left, window.innerWidth - box.offsetWidth))}px`;
  box.style.top = `${below + height > area.bottom ? below - LINE - height : below}px`;
}

function movePick(by: number): void {
  pick = Math.max(0, Math.min(cands.length - 1, pick + by));
  if (pick < top) top = pick;
  if (pick >= top + SHOWN) top = pick - SHOWN + 1;
  renderSuggest();
}

function accept(): void {
  const c = cands[pick];
  const s = text.selectionStart ?? 0;
  if (!c || from < 0) return closeSuggest();
  // 候補の続きに同じ字があれば、二重にしない（属性の =""、CSS の : ）
  let end = s;
  const v = text.value;
  let insert = c.insert;
  while (end < v.length && /[\w$-]/.test(v[end])) end++;
  if (insert !== c.word && v.slice(end).startsWith(insert.slice(c.word.length).trimEnd())) insert = c.word;
  const start = from;
  closeSuggest();
  replace(start, end, insert, start + insert.length - (insert === c.insert ? c.back : 0));
}

function suggestKey(e: KeyboardEvent): boolean {
  if (from < 0) return false;
  switch (e.key) {
    case "ArrowDown": movePick(1); return true;
    case "ArrowUp": movePick(-1); return true;
    case "PageDown": movePick(SHOWN); return true;
    case "PageUp": movePick(-SHOWN); return true;
    case "Enter": case "Tab": accept(); return true;
    case "Escape": closeSuggest(); return true;
    case "ArrowLeft": case "ArrowRight": case "Home": case "End": closeSuggest(); return false;
  }
  return false;
}

// ---- ファイル ----
// 開いていればそのタブへ、なければ新しいタブで開く
function load(file: string): boolean {
  const open = tabs.find((tab: Tab) => tab === active ? path === file : tab.path === file);
  if (open) {
    activate(open);
    return true;
  }
  const content = kingy.readFile(file);
  if (content === null) {
    void message(t("loadFailed"));
    return false;
  }
  if (content.includes("�")) {
    void message(t("notText"));
    return false;
  }
  freshTab();
  show(clean(content), file);
  return true;
}

function write(file: string): boolean {
  const content = formatOnSave ? format(text.value, langOf(file), unit) : text.value;
  if (!kingy.writeFile(file, content)) {
    void message(t("saveFailed"));
    return false;
  }
  if (content !== text.value) {
    active!.tidy = content;
    if (!later) applyTidy();
  }
  const relang = langOf(file) !== lang;
  path = file;
  if (relang) {
    lang = langOf(file);
    $("s-lang").textContent = t(`lang_${lang}`);
    rebuild();
  }
  setDirty(false);
  refreshTree();
  return true;
}

async function save(): Promise<boolean> {
  return path === null ? saveAs() : write(path);
}

async function saveAs(): Promise<boolean> {
  const file = await fileDialog("save");
  return file !== null && write(file);
}

// 変更を捨ててよいか。保存するか聞く。続けてよければ true
async function settle(): Promise<boolean> {
  if (!dirty) return true;
  const answer = await message(t("askSave", { name: name() }), [
    { label: t("doSave"), value: "save" },
    { label: t("dontSave"), value: "discard" },
    { label: t("cancel"), value: "" },
  ]);
  if (answer === "save") return save();
  return answer === "discard";
}

function newFile(): void {
  freshTab();
  show("", null);
}

async function openFile(): Promise<void> {
  const file = await fileDialog("open");
  if (file !== null) load(file);
}

async function openFolder(): Promise<void> {
  const dir = await fileDialog("folder");
  if (dir === null) return;
  root = dir;
  expanded.clear();
  refreshTree();
  renderMenus();
  saveSettings();
}

// 変更のあるタブを順に聞いてから閉じる
async function exit(): Promise<void> {
  later = true;
  for (const tab of tabs.slice()) {
    if (tab === active ? !dirty : !tab.dirty) continue;
    activate(tab);
    if (!(await settle())) {
      later = false;
      applyTidy();
      return;
    }
  }
  kingy.exit();
}

// ---- ファイルツリー ----
let root = HOME;
const expanded = new Set<string>();
const listed = new Map<string, Entry[]>();

function children(dir: string): Entry[] {
  let list = listed.get(dir);
  if (!list) {
    list = listDir(dir) ?? [];
    listed.set(dir, list);
  }
  return list;
}

function renderTree(): void {
  $("tree-head").textContent = root === "" ? t("userSpace") : baseName(root);
  const rows: HTMLElement[] = [];
  const walk = (dir: string, depth: number): void => {
    for (const e of children(dir)) {
      const full = join(dir, e.name);
      const open = e.dir && expanded.has(full);
      const row = make("div", `node${e.dir ? " dir" : ""}${open ? " open" : ""}${full === path ? " on" : ""}`, e.name);
      row.style.paddingLeft = `${8 + depth * 14}px`;
      row.addEventListener("mousedown", (ev: MouseEvent) => {
        ev.preventDefault();
        if (busy) return;
        if (!e.dir) {
          load(full);
          return;
        }
        if (open) expanded.delete(full);
        else expanded.add(full);
        renderTree();
      });
      rows.push(row);
      if (open) walk(full, depth + 1);
    }
  };
  walk(root, 0);
  $("tree").replaceChildren(...rows);
}

function refreshTree(): void {
  listed.clear();
  renderTree();
}

// ツリーの幅。境目をドラッグして変える
const SIDE_MIN = 120;
let sideWidth = 200;

function setSide(width: number): void {
  sideWidth = Math.round(Math.max(SIDE_MIN, Math.min(width, window.innerWidth - 200)));
  $("side").style.width = `${sideWidth}px`;
  $("split").style.left = `${sideWidth - 3}px`;
  $("main").style.left = $("app").classList.contains("notree") ? "" : `${sideWidth}px`;
}

let dragging = false;
$("split").addEventListener("mousedown", (e: MouseEvent) => {
  e.preventDefault();
  if (!busy) dragging = true;
});
document.addEventListener("mousemove", (e: MouseEvent) => {
  if (!dragging) return;
  setSide(e.clientX);
  renderRows(false);
});
document.addEventListener("mouseup", () => {
  if (!dragging) return;
  dragging = false;
  saveSettings();
  text.focus();
});

function toggleTree(): void {
  $("app").classList.toggle("notree");
  setSide(sideWidth);
  saveSettings();
  text.focus();
}

// ---- 設定 ----
interface Settings { dark?: boolean; tree?: boolean; width?: number; folder?: string; format?: boolean }

function readSettings(): Settings {
  try {
    return JSON.parse(kingy.readFile(SETTINGS) ?? "{}") as Settings;
  } catch {
    return {};
  }
}

function saveSettings(): void {
  const data: Settings = { dark: document.body.classList.contains("dark"), tree: !$("app").classList.contains("notree"), width: sideWidth, folder: root, format: formatOnSave };
  const dir = (p: string): boolean => kingy.readDir(p) !== null || kingy.createDir(p);
  if (!(dir("appdata") && dir("appdata/code") && kingy.writeFile(SETTINGS, `${JSON.stringify(data)}\n`))) void message(t("saveFailed"));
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
  closeSuggest();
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
  const edit = (command: string) => (): void => {
    text.focus();
    kingy.edit(text, command);
  };
  if (menu === "file") {
    return [
      { label: t("new"), key: "Ctrl+N", run: () => void newFile() },
      { label: t("open"), key: "Ctrl+O", run: () => void openFile() },
      { label: t("openFolder"), run: () => void openFolder() },
      { label: t("newApp"), run: () => void newApp() },
      { label: t("save"), key: "Ctrl+S", run: () => void save() },
      { label: t("saveAs"), key: "Ctrl+Shift+S", run: () => void saveAs() },
      "-",
      { label: t("closeTab"), key: "Ctrl+W", run: () => active && void closeTab(active) },
      { label: t("exit"), run: () => void exit() },
    ];
  }
  if (menu === "dev") {
    return [
      { label: t("run"), key: "F5", run },
      { label: t("pack"), run: () => void packProject() },
    ];
  }
  if (menu === "view") {
    const dark = document.body.classList.contains("dark");
    return [
      { label: t("tree"), on: !$("app").classList.contains("notree"), run: toggleTree },
      "-",
      { label: t("light"), on: !dark, run: () => setTheme(false) },
      { label: t("dark"), on: dark, run: () => setTheme(true) },
    ];
  }
  return [
    { label: t("undo"), key: "Ctrl+Z", run: edit("undo") },
    { label: t("redo"), key: "Ctrl+Y", run: edit("redo") },
    "-",
    { label: t("cut"), key: "Ctrl+X", off: !selected, run: edit("cut") },
    { label: t("copy"), key: "Ctrl+C", off: !selected, run: edit("copy") },
    { label: t("paste"), key: "Ctrl+V", run: edit("paste") },
    { label: t("delete"), key: "Del", off: !selected, run: () => kingy.edit(text, "insert", "") },
    "-",
    { label: t("selectAll"), key: "Ctrl+A", run: edit("selectAll") },
    { label: t("suggest"), key: "Ctrl+Space", run: () => { text.focus(); suggest(true); } },
    "-",
    { label: t("formatOnSave"), on: formatOnSave, run: toggleFormat },
  ];
}

// 開いたフォルダーが Kingy のアプリ（app.json がある）なら「開発」も出す
const menubar = $("menubar");
function renderMenus(): void {
  menubar.replaceChildren();
  for (const menuName of project() ? ["file", "edit", "view", "dev"] : ["file", "edit", "view"]) addMenu(menuName);
}

function addMenu(menuName: string): void {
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

// ---- 保存のときの整形 ----
let formatOnSave = true;
// 続けて何枚も保存するときは true。kingy.edit はフォーカスのある欄に効くので、入力欄の整形はそのタブが前に出てからにする
let later = false;
let tidying = false; // 次の input は整形（変更ありにしない）

function applyTidy(): void {
  const next = active?.tidy ?? null;
  if (next === null || later) return;
  active!.tidy = null;
  if (next !== text.value) reformat(next);
}

// 入力欄を next に変える。変わった所だけを 1 回の編集で置き換え、カーソルは同じ行の同じ字に置く
function reformat(next: string): void {
  const v = text.value;
  let p = 0;
  while (p < v.length && p < next.length && v[p] === next[p]) p++;
  let q = 0;
  while (q < v.length - p && q < next.length - p && v[v.length - 1 - q] === next[next.length - 1 - q]) q++;
  const old = v.split("\n"), now = next.split("\n");
  const begins: number[] = [];
  for (let i = 0, at = 0; i < now.length; at += now[i].length + 1, i++) begins.push(at);
  const map = (pos: number): number => {
    const line = v.slice(0, pos).split("\n").length - 1;
    if (line >= now.length) return next.length;
    const col = pos - (v.lastIndexOf("\n", pos - 1) + 1);
    const was = indentOf(old[line]).length, is = indentOf(now[line]).length;
    return begins[line] + Math.min(col < was ? Math.min(col, is) : col - was + is, now[line].length);
  };
  tidying = true;
  replace(p, v.length - q, next.slice(p, next.length - q), map(text.selectionStart ?? 0), map(text.selectionEnd ?? 0));
}

function toggleFormat(): void {
  formatOnSave = !formatOnSave;
  saveSettings();
}

// ---- 開発 ----
function project(): boolean {
  return kingy.readFile(join(root, "app.json")) !== null;
}

// 変更のあるフォルダーの中のファイルを保存する。保存できなければ false
function saveProject(): boolean {
  stash();
  const inside = (file: string | null): boolean => file !== null && (root === "" || file.startsWith(`${root}/`));
  const front = active;
  later = true;
  let ok = true;
  for (const tab of tabs) {
    if (!tab.dirty || !inside(tab.path)) continue;
    activate(tab);
    if (!(ok = write(path!))) break;
  }
  later = false;
  if (ok && front) activate(front);
  applyTidy();
  return ok;
}

function run(): void {
  if (!project() || !saveProject()) return;
  const reason = kingy.runFolder(root);
  // 確認で断ったときは、何も出さない
  if (reason !== null && reason !== "not started") void message(t("runFailed", { reason }));
}

async function packProject(): Promise<void> {
  if (!project() || !saveProject()) return;
  const out = await fileDialog("save", parent(root), `${baseName(root)}.kpkg`);
  if (out === null) return;
  const reason = kingy.pack(root, out);
  if (reason !== null) void message(t("packFailed", { reason }));
  refreshTree();
}

// 新しい Kingy アプリの雛形を作って、そのフォルダーを開く
async function newApp(): Promise<void> {
  const dir = await fileDialog("app", project() ? parent(root) : root, "");
  if (dir === null) return;
  const name = baseName(dir);
  const files: [string, string][] = [
    ["app.json", `{\n  "name": { "en": "${name}", "ja": "${name}" },\n  "permissions": []\n}\n`],
    ["index.html", `<!doctype html>\n<meta charset="utf-8">\n<title>${name}</title>\n<link rel="stylesheet" href="style.css">\n<h1 id="hello"></h1>\n<script type="module" src="main.ts"></script>\n`],
    ["main.ts", `declare const kingy: { t(key: string): string };\n\ndocument.getElementById("hello")!.textContent = kingy.t("hello");\n`],
    ["style.css", `body { margin: 0; padding: 16px; font: 14px sans-serif; }\n`],
    ["strings/en.json", `{ "hello": "Hello, Kingy!" }\n`],
    ["strings/ja.json", `{ "hello": "こんにちは、Kingy！" }\n`],
  ];
  const made = kingy.createDir(dir) && kingy.createDir(join(dir, "strings")) && files.every(([file, body]) => kingy.writeFile(join(dir, file), body));
  if (!made) return void message(t("saveFailed"));
  root = dir;
  expanded.clear();
  refreshTree();
  renderMenus();
  saveSettings();
  load(join(dir, "main.ts"));
}

// ---- 配色 ----
function setTheme(dark: boolean): void {
  document.body.classList.toggle("dark", dark);
  saveSettings();
  text.focus();
}

// ---- メッセージ ----
// buttons の最後は、閉じたときの答え（キャンセル）
async function message(body: string, buttons: Choice[] = [{ label: t("ok"), value: "" }]): Promise<string> {
  closeMenu();
  closeSuggest();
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
type Mode = "open" | "save" | "folder" | "app";
let mode: Mode = "open";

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

// start・name は最初に見せるフォルダーと名前（なければ開いているファイルから決める）
function fileDialog(kind: Mode, start?: string, name?: string): Promise<string | null> {
  return new Promise((resolve: (file: string | null) => void) => {
    closeMenu();
    closeSuggest();
    busy = true;
    mode = kind;
    $("file-dlg").className = kind === "folder" ? "dialog folder" : "dialog";
    $("file-cap").textContent = t(`${kind}Title`);
    $("file-ok").textContent = t(`${kind}Button`);
    $("file-label").textContent = t(kind === "app" ? "appName" : "fileName");
    const first = start ?? (kind === "folder" ? root : path !== null ? parent(path) : root);
    if (!enter(first)) enter("");
    fileField.value = name ?? (kind === "save" && path !== null ? baseName(path) : "");
    answerFile = (file: string | null): void => {
      $("file-veil").className = "veil";
      answerFile = null;
      busy = false;
      text.focus();
      resolve(file);
    };
    $("file-veil").className = "veil open";
    if (kind === "folder") fileList.focus();
    else fileField.focus();
  });
}

function goUp(): void {
  if (dialogDir !== "") enter(parent(dialogDir));
}

function validName(file: string): boolean {
  return file.length > 0 && file.length <= NAME_MAX && /^[\x21-\x7e][\x20-\x7e]*$/.test(file) && !/[\\/:*?"<>|]/.test(file);
}

// ファイル名の欄で決めた
async function confirmFile(): Promise<void> {
  if (mode === "app") {
    const typed = fileField.value.trim();
    if (!/^[A-Za-z0-9_-]{1,32}$/.test(typed)) return void message(t("badAppName"));
    if (entries.some(e => e.name.toLowerCase() === typed.toLowerCase())) return void message(t("appExists", { name: typed }));
    return answerFile?.(join(dialogDir, typed));
  }
  if (mode === "folder") {
    const entry = entries[fileList.selected];
    return answerFile?.(entry?.dir ? join(dialogDir, entry.name) : dialogDir);
  }
  const typed = fileField.value.trim();
  if (typed === "") return;
  const hit = entries.find(e => e.name.toLowerCase() === typed.toLowerCase());
  if (hit?.dir) {
    enter(join(dialogDir, hit.name));
    fileField.value = "";
    return;
  }
  if (mode === "open") {
    if (!hit) return void message(t("noFile"));
    return answerFile?.(join(dialogDir, hit.name));
  }
  if (!validName(typed)) return void message(t("badName"));
  const target = join(dialogDir, hit ? hit.name : typed);
  if (kingy.size(target) !== null) {
    const answer = await message(t("overwrite", { name: baseName(target) }), [
      { label: t("ok"), value: "yes" },
      { label: t("cancel"), value: "" },
    ]);
    if (answer !== "yes") return;
  }
  answerFile?.(target);
}

fileList.addEventListener("change", () => {
  const entry = entries[fileList.selected];
  if (entry && !entry.dir && (mode === "open" || mode === "save")) fileField.value = entry.name;
});
fileList.addEventListener("open", () => {
  const entry = entries[fileList.selected];
  if (!entry) return;
  if (entry.dir) {
    enter(join(dialogDir, entry.name));
    return;
  }
  if (mode === "folder" || mode === "app") return;
  fileField.value = entry.name;
  void confirmFile();
});
fileField.addEventListener("submit", () => void confirmFile());
$("file-ok").addEventListener("click", () => void confirmFile());
$("file-cancel").addEventListener("click", () => answerFile?.(null));
$("file-x").addEventListener("click", () => answerFile?.(null));
$("file-up").addEventListener("click", goUp);

// ---- 入力 ----
// タブの入力欄に、入力の処理をつなぐ（前に出ている入力欄が text）
function wire(area: HTMLTextAreaElement): void {
  area.addEventListener("keydown", onKey);
  area.addEventListener("input", onInput);
  area.addEventListener("selectionchange", onSelect);
}

function onKey(e: KeyboardEvent): void {
  if (busy || e.isComposing) return;
  if (suggestKey(e)) {
    e.preventDefault();
    return;
  }
  if (e.ctrlKey && e.key === " ") {
    e.preventDefault();
    suggest(true);
    return;
  }
  if (e.ctrlKey || e.altKey || e.metaKey) return;
  let done = false;
  switch (e.key) {
    case "Enter": done = newline(); break;
    case "Tab": done = tab(e.shiftKey); break;
    case "Backspace": done = backspace(); break;
    case "(": case "[": case "{": done = opener(e.key); break;
    case ")": case "]": case "}": done = closer(e.key); break;
    case '"': case "'": case "`": done = quote(e.key); break;
    case ">": done = lang === "html" && tagEnd(); break;
    case "/": done = lang === "html" && slash(); break;
  }
  if (done) e.preventDefault();
}

function onInput(e: Event): void {
  const clean = tidying;
  tidying = false;
  update();
  if (!dirty && !clean) setDirty(true);
  if (after) {
    const [a, b] = after;
    after = null;
    text.setSelectionRange(a, b);
  }
  const mine = ours;
  ours = false;
  follow();
  renderPos();
  const type = (e as InputEvent).inputType;
  const s = text.selectionStart ?? 0;
  const typed = text.value[s - 1] ?? "";
  if (mine || type !== "insertText" && type !== "deleteContentBackward") {
    closeSuggest();
  } else if (/[\w$-]/.test(typed) || typed === "<" && lang === "html") {
    suggest(false);
  } else if (type === "deleteContentBackward" && from >= 0) {
    suggest(false);
  } else {
    closeSuggest();
  }
}

function onSelect(): void {
  renderPos();
  follow();
  if (from >= 0) {
    const s = text.selectionStart ?? 0;
    if (s < from || text.value.slice(from, s).includes("\n")) closeSuggest();
  }
}

scroller.addEventListener("scroll", () => {
  renderRows(false);
  if (from >= 0) renderSuggest();
});

// 文の下の余白を押しても、入力欄に入る
scroller.addEventListener("mousedown", () => {
  closeSuggest();
  text.focus();
});

document.addEventListener("mousedown", (e: MouseEvent) => {
  if (!popup.contains(e.target as Node)) closeMenu();
  if (!box.contains(e.target as Node)) closeSuggest();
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
  if (e.key === "F5" && !busy) {
    e.preventDefault();
    run();
    return;
  }
  if (busy || !e.ctrlKey) return;
  const key = e.key.toLowerCase();
  if (key === "n") newFile();
  else if (key === "o") void openFile();
  else if (key === "w" && active) void closeTab(active);
  else if (key === "tab") step(e.shiftKey ? -1 : 1);
  else if (key === "s") void (e.shiftKey ? saveAs() : save());
  else return;
  e.preventDefault();
});

// 閉じるボタン。変更があれば聞いてから閉じる
window.addEventListener("beforeunload", (e: Event) => {
  stash();
  if (!tabs.some((tab: Tab) => tab.dirty)) return;
  e.preventDefault();
  if (!busy) void exit();
});

const saved = readSettings();
document.body.classList.toggle("dark", saved.dark === true);
$("app").classList.toggle("notree", saved.tree === false);
setSide(saved.width ?? sideWidth);
formatOnSave = saved.format !== false;
if (kingy.argument !== null) root = parent(kingy.argument);
else if (saved.folder !== undefined && kingy.readDir(saved.folder) !== null) root = saved.folder;
else if (kingy.readDir(HOME) === null && !kingy.createDir(HOME)) root = "";
renderMenus();
addTab();
show("", null);
if (kingy.argument !== null) load(kingy.argument);
