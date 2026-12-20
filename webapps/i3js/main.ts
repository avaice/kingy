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

// ---- 値を Node の REPL のように文字にする ----

// 色の付いた文字のかけら
interface Piece { text: string; kind?: string }
type Out = Piece[];

const WIDTH = 72; // これより長くなったら、中身を 1 行ずつに分ける
const DEPTH = 2; // これより深い入れ物は [Object] のように略す
const MAX_ITEMS = 100;

function plain(out: Out): string {
  return out.map(p => p.text).join("");
}

function quote(s: string): string {
  const q = !s.includes("'") ? "'" : !s.includes('"') ? '"' : !s.includes("`") ? "`" : "'";
  let r = "";
  for (const ch of s) {
    const code = ch.codePointAt(0) as number;
    if (ch === q || ch === "\\") r += "\\" + ch;
    else if (ch === "\n") r += "\\n";
    else if (ch === "\t") r += "\\t";
    else if (ch === "\r") r += "\\r";
    else if (code < 0x20 || code === 0x7f) r += "\\x" + code.toString(16).padStart(2, "0").toUpperCase();
    else r += ch;
  }
  return q + r + q;
}

function key(k: string | symbol): Out {
  if (typeof k === "symbol") return [{ text: "[" + k.toString() + "]", kind: "string" }];
  if (/^[A-Za-z_$][\w$]*$/.test(k)) return [{ text: k }];
  return [{ text: quote(k), kind: "string" }];
}

function fnName(f: Function): string {
  let src = "";
  try { src = Function.prototype.toString.call(f); } catch { /* 読めない関数 */ }
  const cls = /^class\b/.test(src);
  const name = f.name;
  const kind = cls ? "class" : /^async\s*(function\s*)?\*/.test(src) ? "AsyncGeneratorFunction"
    : /^async\b/.test(src) ? "AsyncFunction" : /^function\s*\*/.test(src) ? "GeneratorFunction" : "Function";
  if (cls) {
    const parent = Object.getPrototypeOf(f);
    const ext = typeof parent === "function" && parent !== Function.prototype && parent.name ? ` extends ${parent.name}` : "";
    return `[class ${name || "(anonymous)"}${ext}]`;
  }
  return name ? `[${kind}: ${name}]` : `[${kind} (anonymous)]`;
}

// コンストラクタの名前。Object なら空
function ctorName(o: object): string | null {
  let proto: object | null;
  try { proto = Object.getPrototypeOf(o); } catch { return ""; }
  if (proto === null) return null;
  const c = (proto as { constructor?: unknown }).constructor;
  return typeof c === "function" && c.name ? c.name : "";
}

function tagOf(o: object): string {
  const tag = (o as { [Symbol.toStringTag]?: unknown })[Symbol.toStringTag];
  return typeof tag === "string" ? tag : "";
}

// 入れ物の中身を、短ければ 1 行、長ければ 1 つずつ改行して並べる
function wrap(prefix: string, open: string, close: string, items: Out[], indent: string): Out {
  const head: Out = prefix ? [{ text: prefix + " " }] : [];
  if (items.length === 0) return [...head, { text: open + close }];
  const joined = items.map(plain);
  const flat = joined.every(s => !s.includes("\n")) && prefix.length + joined.reduce((n, s) => n + s.length + 2, 0) + 4 <= WIDTH;
  const out: Out = [...head, { text: open + (flat ? " " : "\n") }];
  items.forEach((item, i) => {
    if (!flat) out.push({ text: indent + "  " });
    out.push(...item);
    if (i < items.length - 1) out.push({ text: flat ? ", " : ",\n" });
  });
  out.push({ text: flat ? " " + close : "\n" + indent + close });
  return out;
}

function inspect(v: unknown, depth = 0, seen: object[] = [], indent = ""): Out {
  switch (typeof v) {
    case "string": return [{ text: quote(v), kind: "string" }];
    case "number": return [{ text: Object.is(v, -0) ? "-0" : String(v), kind: "number" }];
    case "bigint": return [{ text: v + "n", kind: "number" }];
    case "boolean": return [{ text: String(v), kind: "number" }];
    case "undefined": return [{ text: "undefined", kind: "undefined" }];
    case "symbol": return [{ text: v.toString(), kind: "string" }];
  }
  if (v === null) return [{ text: "null", kind: "null" }];
  const o = v as object;
  if (seen.includes(o)) return [{ text: "[Circular]", kind: "special" }];

  if (typeof o === "function") {
    const name: Out = [{ text: fnName(o), kind: "special" }];
    const keys = Object.keys(o);
    if (keys.length === 0 || depth > DEPTH) return name;
    return members(o, keys, plain(name), depth, seen, indent, name);
  }
  if (o instanceof Error) return errorText(o);
  if (o instanceof Date) return [{ text: isNaN(o.getTime()) ? "Invalid Date" : o.toISOString(), kind: "date" }];
  if (o instanceof RegExp) return [{ text: String(o), kind: "regexp" }];
  if (o instanceof Promise) return [{ text: "Promise {" + " <pending> " + "}" }];
  if (o instanceof WeakMap || o instanceof WeakSet) return [{ text: `${ctorName(o)} { <items unknown> }` }];

  const name = ctorName(o);
  const tag = tagOf(o);
  const label = name === null ? "[Object: null prototype]" : name === "Object" ? (tag ? `Object [${tag}]` : "") : name + (tag && tag !== name ? ` [${tag}]` : "");

  if (depth > DEPTH) {
    const short = Array.isArray(o) ? "Array" : name === "Object" || !name ? "Object" : name;
    return [{ text: `[${short}]`, kind: "special" }];
  }

  const inner = [...seen, o];
  const nest = indent + "  ";

  if (Array.isArray(o) || ArrayBuffer.isView(o)) {
    const list = o as ArrayLike<unknown>;
    const items: Out[] = [];
    let holes = 0;
    const flush = (): void => {
      if (holes) items.push([{ text: `<${holes} empty item${holes > 1 ? "s" : ""}>`, kind: "undefined" }]);
      holes = 0;
    };
    const n = Math.min(list.length, MAX_ITEMS);
    for (let i = 0; i < n; i++) {
      if (!(i in list)) { holes++; continue; }
      flush();
      items.push(inspect(list[i], depth + 1, inner, nest));
    }
    flush();
    if (list.length > MAX_ITEMS) items.push([{ text: `... ${list.length - MAX_ITEMS} more items` }]);
    for (const k of Object.keys(o).filter(k => !/^\d+$/.test(k))) items.push(entry(o, k, depth, inner, nest));
    const prefix = Array.isArray(o) ? (name === "Array" ? "" : `${name}(${list.length})`) : `${name}(${list.length})`;
    return wrap(prefix, "[", "]", items, indent);
  }
  if (o instanceof Map) {
    const items: Out[] = [];
    for (const [k, val] of o) items.push([...inspect(k, depth + 1, inner, nest), { text: " => " }, ...inspect(val, depth + 1, inner, nest)]);
    return wrap(`${name}(${o.size})`, "{", "}", items, indent);
  }
  if (o instanceof Set) {
    const items: Out[] = [];
    for (const val of o) items.push(inspect(val, depth + 1, inner, nest));
    return wrap(`${name}(${o.size})`, "{", "}", items, indent);
  }
  for (const [box, kind] of [[Number, "number"], [String, "string"], [Boolean, "number"]] as const) {
    if (o instanceof box) return [{ text: `[${box.name}: `, kind: "special" }, ...inspect(o.valueOf(), depth + 1, inner), { text: "]", kind: "special" }];
  }
  if (o instanceof Node) {
    const nodeName = o.nodeType === 1 ? (o as Element).outerHTML.slice(0, 60) : o.nodeName;
    if (depth > 0) return [{ text: name || "Node", kind: "special" }];
    return [{ text: `${name} `, kind: "special" }, { text: nodeName }];
  }
  return members(o, Object.keys(o), label, depth, seen, indent);
}

function entry(o: object, k: string | symbol, depth: number, seen: object[], indent: string): Out {
  const desc = Object.getOwnPropertyDescriptor(o, k);
  let val: Out;
  if (desc && !("value" in desc)) val = [{ text: desc.get && desc.set ? "[Getter/Setter]" : desc.get ? "[Getter]" : "[Setter]", kind: "special" }];
  else val = inspect((o as Record<string | symbol, unknown>)[k], depth + 1, seen, indent);
  return [...key(k), { text: ": " }, ...val];
}

function members(o: object, keys: string[], label: string, depth: number, seen: object[], indent: string, head?: Out): Out {
  const inner = [...seen, o];
  const nest = indent + "  ";
  const all: (string | symbol)[] = [...keys, ...Object.getOwnPropertySymbols(o).filter(s => Object.prototype.propertyIsEnumerable.call(o, s))];
  const items = all.slice(0, MAX_ITEMS).map(k => entry(o, k, depth, inner, nest));
  if (all.length > MAX_ITEMS) items.push([{ text: `... ${all.length - MAX_ITEMS} more items` }]);
  const out = wrap(label, "{", "}", items, indent);
  if (head) out.splice(0, 1, ...head, { text: " " });
  return out;
}

// スタックの、この REPL 自身の行より前だけ
function errorText(e: Error): Out {
  const lines = typeof e.stack === "string" ? e.stack.split("\n") : [];
  const own = lines.findIndex(l => l.includes(location.href.replace(/[^/]*$/, "")));
  const stack = (own < 0 ? lines : lines.slice(0, own)).join("\n");
  const head = e.message ? `${e.name}: ${e.message}` : e.name;
  return [{ text: stack.startsWith(head) ? stack : stack ? head + "\n" + stack : head, kind: "error" }];
}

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

// console.log などは引数を空白でつなぐ。文字列はそのまま、ほかは inspect と同じ
function format(args: unknown[]): Out {
  const out: Out = [];
  args.forEach((a, i) => {
    if (i) out.push({ text: " " });
    out.push(...(typeof a === "string" ? [{ text: a }] : inspect(a)));
  });
  return out;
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
