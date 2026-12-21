import { type Out, errorText, format, inspect } from "./inspect.ts";

type Vars = Record<string, string | number>;

declare const kingy: {
  t(key: string, vars?: Vars): string;
  exit(): void;
};

const t = (key: string, vars?: Vars): string => kingy.t(key, vars);

const log = document.getElementById("log") as HTMLElement;
const mark = document.getElementById("mark") as HTMLElement;
const line = document.getElementById("line") as HTMLInputElement;

document.title = t("title");

// ---- 画面 ----

function print(out: Out, kind?: string): void {
  const div = document.createElement("div");
  if (kind) div.className = kind;
  for (const p of out) {
    if (!p.kind || kind) {
      div.append(p.text);
    } else {
      const span = document.createElement("span");
      span.className = p.kind;
      span.textContent = p.text;
      div.append(span);
    }
  }
  log.append(div);
  log.scrollTop = log.scrollHeight;
}

for (const [name, kind] of [["log", ""], ["info", ""], ["debug", ""], ["warn", "warn"], ["error", "error"]] as const) {
  const original = console[name];
  console[name] = (...args: unknown[]): void => {
    original.apply(console, args);
    print(format(args), kind || undefined);
  };
}

// ---- 実行 ----

let pending = ""; // 続きの行を待っている入力
const history: string[] = [];
let back = -1; // 履歴をさかのぼっている位置。-1 は今の入力
let draft = "";

// 入力が途中で終わっていて、続きを待つべき構文エラー
function incomplete(e: unknown): boolean {
  return e instanceof SyntaxError && /Unexpected end of input|Unterminated (template literal|comment)/.test(e.message);
}

const indirect = eval;

function run(code: string): void {
  let value: unknown;
  try {
    // { で始まる入力はオブジェクトとして読む（Node と同じ）
    if (/^\s*\{/.test(code) && !/;\s*$/.test(code)) {
      try {
        value = indirect(`(${code}\n)`);
      } catch (e) {
        if (!(e instanceof SyntaxError)) throw e;
        value = indirect(code);
      }
    } else {
      value = indirect(code);
    }
  } catch (e) {
    if (incomplete(e)) {
      pending = code + "\n";
      mark.textContent = "...";
      return;
    }
    print([{ text: "Uncaught " }, ...(e instanceof Error ? errorText(e) : inspect(e))], "error");
    (globalThis as Record<string, unknown>)._error = e;
    return;
  }
  (globalThis as Record<string, unknown>)._ = value;
  print(inspect(value));
}

function command(text: string): boolean {
  if (!/^\.[a-z]+$/.test(text.trim())) return false;
  switch (text.trim()) {
    case ".clear": log.textContent = ""; break;
    case ".exit": kingy.exit(); break;
    case ".help": print([{ text: t("help") }]); break;
    default: print([{ text: t("unknown") }], "error");
  }
  return true;
}

function submit(): void {
  const text = line.value;
  line.value = "";
  print([{ text: `${mark.textContent} ${text}` }], "in");
  if (text.trim() && history[0] !== text) history.unshift(text);
  back = -1;
  if (!pending && command(text)) return;
  const code = pending + text;
  pending = "";
  mark.textContent = ">";
  if (!code.trim()) return;
  run(code);
}

function browse(step: number): void {
  const next = back + step;
  if (next < -1 || next >= history.length) return;
  if (back === -1) draft = line.value;
  back = next;
  line.value = back === -1 ? draft : history[back];
}

// ---- 補完（行の終わりにある名前を補う） ----

function names(o: unknown): string[] {
  const out = new Set<string>();
  for (let p: unknown = o; p !== null && p !== undefined; p = Object.getPrototypeOf(p)) {
    for (const k of Object.getOwnPropertyNames(p)) out.add(k);
  }
  return [...out].filter(k => /^[A-Za-z_$][\w$]*$/.test(k)).sort();
}

function complete(): void {
  const before = line.value;
  const m = /((?:[A-Za-z_$][\w$]*\.)*)([A-Za-z_$][\w$]*)?$/.exec(before);
  if (!m) return;
  const path = m[1].slice(0, -1);
  const word = m[2] ?? "";
  if (!path && !word) return;
  let base: unknown = globalThis;
  if (path) {
    try { base = indirect(path); } catch { return; }
    if (base === null || base === undefined) return;
    base = Object(base);
  }
  const all = path ? names(base) : [...new Set([...names(globalThis), ...KEYWORDS])].sort();
  const hits = all.filter(k => k.startsWith(word));
  if (hits.length === 0) return;
  let common = hits[0];
  for (const h of hits) while (!h.startsWith(common)) common = common.slice(0, -1);
  if (common.length > word.length) {
    line.value = before + common.slice(word.length);
  } else if (hits.length > 1) {
    print([{ text: `${mark.textContent} ${line.value}` }], "in");
    print([{ text: hits.join("  ") }]);
  }
}

const KEYWORDS = ["async", "await", "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do", "else", "export", "extends", "false", "finally", "for", "function", "if", "import", "in", "instanceof", "let", "new", "null", "return", "static", "super", "switch", "this", "throw", "true", "try", "typeof", "var", "void", "while", "with", "yield"];

line.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.key === "Enter") submit();
  else if (e.key === "ArrowUp") browse(1);
  else if (e.key === "ArrowDown") browse(-1);
  else if (e.key === "Tab" && !e.shiftKey) complete();
  else if (e.ctrlKey && e.key === "l") log.textContent = "";
  else if (e.ctrlKey && e.key === "d" && line.value === "" && !pending) kingy.exit();
  else return;
  e.preventDefault();
});

log.addEventListener("mouseup", () => {
  if (!String(getSelection() ?? "")) line.focus();
});

line.focus();
