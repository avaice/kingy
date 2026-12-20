// 色分けのための字句解析。1 行ずつ、行頭の状態から読んで、字の種類と行末の状態を出す
export type Lang = "js" | "ts" | "html" | "css" | "json" | "text";

// 字の種類（CSS のクラス名）
export type Kind = "" | "com" | "str" | "num" | "kw" | "lit" | "type" | "fn" | "re" | "tag" | "attr" | "prop" | "sel" | "at" | "ent" | "val";

// HTML の中の場所
export const TEXT = 0, TAG = 1, VALUE = 2, COMMENT = 3, SCRIPT = 4, STYLE = 5;
// JS の中の場所
const CODE = 0;
export const BLOCK = 1, TEMPLATE = 2;
// CSS の中の場所
export const SEL = 0, NAME = 1, VAL = 2;

export interface State {
  html: number;
  tag: string; // 読んでいるタグの名前（閉じタグは / から）
  quote: string; // 行をまたぐ属性値の引用符
  js: number;
  tpl: number[]; // テンプレート文字列の ${ を開いたときの { の深さ
  brace: number;
  regex: boolean; // 次の / が正規表現の始まり
  css: number;
  cssCom: boolean;
  depth: number;
  prop: string; // CSS で値を書いているプロパティ
}

export function start(): State {
  return { html: TEXT, tag: "", quote: "", js: CODE, tpl: [], brace: 0, regex: true, css: SEL, cssCom: false, depth: 0, prop: "" };
}

export function copy(s: State): State {
  return { ...s, tpl: s.tpl.slice() };
}

export function same(a: State, b: State): boolean {
  return a.html === b.html && a.tag === b.tag && a.quote === b.quote && a.js === b.js && a.brace === b.brace && a.regex === b.regex
    && a.css === b.css && a.cssCom === b.cssCom && a.depth === b.depth && a.prop === b.prop && a.tpl.join() === b.tpl.join();
}

// 1 行を読んだ結果。tokens は (始まり, 終わり, 種類) の並び。open は行末で閉じていない文字列・コメント
export interface Lexed {
  tokens: (number | Kind)[];
  end: State;
  open: Kind;
}

const JS_KEYWORDS = new Set(("break case catch class const continue debugger default delete do else export extends finally for function if import in instanceof let new of return static super switch throw try typeof var void while with yield async await get set from as").split(" "));
const TS_KEYWORDS = new Set(("type interface enum implements declare namespace module abstract readonly private public protected keyof infer is satisfies override unique asserts").split(" "));
const LITERALS = new Set("true false null undefined this NaN Infinity".split(" "));
const TS_TYPES = new Set("string number boolean any unknown never void object symbol bigint".split(" "));
// この後の / は割り算ではなく正規表現
const BEFORE_REGEX = new Set("return typeof case do else in of new delete void throw instanceof yield await".split(" "));

const ID_START = /[A-Za-z_$\u0080-\uffff]/;
const ID = /[\w$\u0080-\uffff]/;
const NUMBER = /^(?:0[xob][\da-f_]+n?|(?:\d[\d_]*\.?[\d_]*|\.\d[\d_]*)(?:e[+-]?\d+)?n?)/i;

class Reader {
  tokens: (number | Kind)[] = [];
  open: Kind = "";
  s: string;
  st: State;
  lang: Lang;
  constructor(s: string, st: State, lang: Lang) {
    this.s = s;
    this.st = st;
    this.lang = lang;
  }

  put(from: number, to: number, kind: Kind): void {
    if (to <= from) return;
    const t = this.tokens;
    const n = t.length;
    if (n > 0 && t[n - 1] === kind && t[n - 2] === from) t[n - 2] = to;
    else t.push(from, to, kind);
  }

  // 引用符 q で閉じる文字列。閉じたら閉じた後の位置、行末までなら -1
  quoted(i: number, end: number, q: string): number {
    for (let j = i + 1; j < end; j++) {
      if (this.s[j] === "\\") j++;
      else if (this.s[j] === q) return j + 1;
    }
    return -1;
  }

  // ---- JS・TS ----
  js(i: number, end: number): number {
    const s = this.s, st = this.st, ts = this.lang === "ts";
    while (i < end) {
      if (st.js === BLOCK) {
        const close = s.indexOf("*/", i);
        const to = close < 0 || close + 2 > end ? end : close + 2;
        this.put(i, to, "com");
        if (to === end && (close < 0 || close + 2 > end)) this.open = "com";
        else st.js = CODE;
        i = to;
        continue;
      }
      if (st.js === TEMPLATE) {
        let j = i;
        while (j < end && s[j] !== "`" && !(s[j] === "$" && s[j + 1] === "{")) j += s[j] === "\\" ? 2 : 1;
        j = Math.min(j, end);
        if (j >= end) {
          this.put(i, end, "str");
          this.open = "str";
          return end;
        }
        if (s[j] === "`") {
          this.put(i, j + 1, "str");
          st.js = CODE;
          st.regex = false;
        } else {
          this.put(i, j + 2, "str");
          st.tpl.push(st.brace);
          st.brace++;
          st.js = CODE;
          st.regex = true;
        }
        i = s[j] === "`" ? j + 1 : j + 2;
        continue;
      }
      const c = s[i];
      if (c === " " || c === "\t") {
        i++;
        continue;
      }
      if (c === "/" && s[i + 1] === "/") {
        this.put(i, end, "com");
        this.open = "com";
        return end;
      }
      if (c === "/" && s[i + 1] === "*") {
        st.js = BLOCK;
        this.put(i, i + 2, "com");
        i += 2;
        continue;
      }
      if (c === '"' || c === "'") {
        const to = this.quoted(i, end, c);
        this.put(i, to < 0 ? end : to, "str");
        if (to < 0) {
          this.open = "str";
          return end;
        }
        i = to;
        st.regex = false;
        continue;
      }
      if (c === "`") {
        st.js = TEMPLATE;
        this.put(i, i + 1, "str");
        i++;
        continue;
      }
      if (c >= "0" && c <= "9" || c === "." && s[i + 1] >= "0" && s[i + 1] <= "9") {
        const m = NUMBER.exec(s.slice(i, end));
        const to = i + (m ? m[0].length : 1);
        this.put(i, to, "num");
        i = to;
        st.regex = false;
        continue;
      }
      if (ID_START.test(c) || (c === "#" || c === "@") && ID_START.test(s[i + 1] ?? "")) {
        let j = i + 1;
        while (j < end && ID.test(s[j])) j++;
        const word = s.slice(i, j);
        let k = j;
        while (k < end && (s[k] === " " || s[k] === "\t")) k++;
        const member = s[i - 1] === "." && s[i - 2] !== ".";
        let kind: Kind = "";
        if (!member && (JS_KEYWORDS.has(word) || ts && TS_KEYWORDS.has(word))) kind = "kw";
        else if (!member && LITERALS.has(word)) kind = "lit";
        else if (s[k] === "(") kind = "fn";
        else if (ts && TS_TYPES.has(word) || /^[A-Z]/.test(word) && /[a-z]/.test(word)) kind = "type";
        else if (c === "@") kind = "kw";
        this.put(i, j, kind);
        st.regex = kind === "kw" && BEFORE_REGEX.has(word);
        i = j;
        continue;
      }
      if (c === "/" && st.regex) {
        let j = i + 1, cls = false, done = false;
        for (; j < end; j++) {
          if (s[j] === "\\") j++;
          else if (s[j] === "[") cls = true;
          else if (s[j] === "]") cls = false;
          else if (s[j] === "/" && !cls) {
            done = true;
            break;
          }
        }
        if (done) {
          j++;
          while (j < end && /[a-z]/i.test(s[j])) j++;
          this.put(i, j, "re");
          i = j;
          st.regex = false;
          continue;
        }
      }
      if (c === "{") st.brace++;
      else if (c === "}") {
        st.brace = Math.max(0, st.brace - 1);
        if (st.tpl.length > 0 && st.brace === st.tpl[st.tpl.length - 1]) {
          st.tpl.pop();
          st.js = TEMPLATE;
          this.put(i, i + 1, "str");
          i++;
          continue;
        }
      }
      st.regex = !(c === ")" || c === "]" || c === "}");
      i++;
    }
    return i;
  }

  // ---- CSS ----
  css(i: number, end: number): number {
    const s = this.s, st = this.st;
    while (i < end) {
      if (st.cssCom) {
        const close = s.indexOf("*/", i);
        const to = close < 0 || close + 2 > end ? end : close + 2;
        this.put(i, to, "com");
        if (to === end && (close < 0 || close + 2 > end)) this.open = "com";
        else st.cssCom = false;
        i = to;
        continue;
      }
      const c = s[i];
      if (c === " " || c === "\t") {
        i++;
        continue;
      }
      if (c === "/" && s[i + 1] === "*") {
        st.cssCom = true;
        this.put(i, i + 2, "com");
        i += 2;
        continue;
      }
      if (c === '"' || c === "'") {
        const to = this.quoted(i, end, c);
        this.put(i, to < 0 ? end : to, "str");
        if (to < 0) {
          this.open = "str";
          return end;
        }
        i = to;
        continue;
      }
      if (c === "{") {
        st.depth++;
        st.css = NAME;
        i++;
        continue;
      }
      if (c === "}") {
        st.depth = Math.max(0, st.depth - 1);
        st.css = st.depth > 0 ? NAME : SEL;
        i++;
        continue;
      }
      if (c === "@") {
        let j = i + 1;
        while (j < end && /[\w-]/.test(s[j])) j++;
        this.put(i, j, "at");
        st.css = SEL;
        i = j;
        continue;
      }
      if (st.css === VAL) {
        if (c === ";") {
          st.css = NAME;
          i++;
          continue;
        }
        if (c === "!") {
          let j = i + 1;
          while (j < end && /\w/.test(s[j])) j++;
          this.put(i, j, "kw");
          i = j;
          continue;
        }
        const m = /^(?:#[\da-f]+|[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?(?:%|[a-z]+)?)/i.exec(s.slice(i, end));
        if (m && (c !== "-" && c !== "+" || /[\d.]/.test(s[i + 1] ?? ""))) {
          this.put(i, i + m[0].length, "num");
          i += m[0].length;
          continue;
        }
        if (/[\w-]/.test(c)) {
          let j = i + 1;
          while (j < end && /[\w-]/.test(s[j])) j++;
          this.put(i, j, s[j] === "(" ? "fn" : "val");
          i = j;
          continue;
        }
        i++;
        continue;
      }
      if (st.css === NAME) {
        // 名前の後に : があり、{ より ; か行末が先なら宣言。ほかは入れ子の規則のセレクタ
        const m = /^(?:--)?[\w-]+/.exec(s.slice(i, end));
        if (m) {
          const j = i + m[0].length;
          const rest = s.slice(j, end);
          const colon = /^\s*:/.test(rest);
          const brace = rest.indexOf("{"), semi = rest.indexOf(";");
          if (colon && (brace < 0 || semi >= 0 && semi < brace)) {
            this.put(i, j, "prop");
            st.prop = m[0].toLowerCase();
            st.css = VAL;
            i = s.indexOf(":", j) + 1;
            continue;
          }
        }
      }
      // セレクタ
      let j = i + 1;
      if (/[\w.#:*\[\]="'>+~-]/.test(c)) {
        while (j < end && /[\w-]/.test(s[j])) j++;
        this.put(i, j, c === ">" || c === "+" || c === "~" ? "" : "sel");
      }
      i = j;
    }
    return i;
  }

  // ---- JSON ----（文字列は行をまたがない。: の前の文字列はキー）
  json(i: number, end: number): void {
    const s = this.s;
    while (i < end) {
      const c = s[i];
      if (c === '"') {
        const to = this.quoted(i, end, c);
        if (to < 0) {
          this.put(i, end, "str");
          this.open = "str";
          return;
        }
        let k = to;
        while (k < end && (s[k] === " " || s[k] === "\t")) k++;
        this.put(i, to, s[k] === ":" ? "prop" : "str");
        i = to;
        continue;
      }
      const m = /^(?:-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?|true|false|null)/.exec(s.slice(i, end));
      if (m && !/\w/.test(s[i - 1] ?? "")) {
        this.put(i, i + m[0].length, /^[tfn]/.test(m[0]) ? "lit" : "num");
        i += m[0].length;
        continue;
      }
      i++;
    }
  }

  // ---- HTML ----
  html(i: number, end: number): void {
    const s = this.s, st = this.st;
    const lower = s.toLowerCase();
    while (i < end) {
      if (st.html === SCRIPT || st.html === STYLE) {
        const close = lower.indexOf(st.html === SCRIPT ? "</script" : "</style", i);
        const stop = close < 0 ? end : close;
        i = st.html === SCRIPT ? this.js(i, stop) : this.css(i, stop);
        if (close >= 0) {
          this.open = "";
          st.html = TEXT;
          // 中で閉じていない文字列やコメントは、ここで終わる
          Object.assign(st, { js: CODE, tpl: [], brace: 0, regex: true, css: SEL, cssCom: false, depth: 0, prop: "" });
          i = close;
        }
        continue;
      }
      if (st.html === COMMENT) {
        const close = s.indexOf("-->", i);
        const to = close < 0 ? end : close + 3;
        this.put(i, to, "com");
        if (close < 0) this.open = "com";
        else st.html = TEXT;
        i = to;
        continue;
      }
      if (st.html === VALUE) {
        const close = s.indexOf(st.quote, i);
        const to = close < 0 ? end : close + 1;
        this.put(i, to, "str");
        if (close < 0) this.open = "str";
        else st.html = TAG;
        i = to;
        continue;
      }
      const c = s[i];
      if (st.html === TAG) {
        if (c === " " || c === "\t") {
          i++;
          continue;
        }
        if (c === ">" || c === "/" && s[i + 1] === ">") {
          const to = c === ">" ? i + 1 : i + 2;
          this.put(i, to, "tag");
          const name = st.tag;
          st.html = TEXT;
          st.tag = "";
          if (c === ">" && name === "script") st.html = SCRIPT;
          if (c === ">" && name === "style") st.html = STYLE;
          i = to;
          continue;
        }
        if (c === '"' || c === "'") {
          const close = s.indexOf(c, i + 1);
          this.put(i, close < 0 ? end : close + 1, "str");
          if (close < 0) {
            st.html = VALUE;
            st.quote = c;
            this.open = "str";
            return;
          }
          i = close + 1;
          continue;
        }
        if (c === "=") {
          i++;
          // 引用符のない値
          if (i < end && !/[\s"'>]/.test(s[i])) {
            let j = i;
            while (j < end && !/[\s>]/.test(s[j])) j++;
            this.put(i, j, "str");
            i = j;
          }
          continue;
        }
        let j = i + 1;
        while (j < end && !/[\s"'>\/=]/.test(s[j])) j++;
        this.put(i, j, "attr");
        i = j;
        continue;
      }
      // 本文
      if (c === "<") {
        if (s.startsWith("<!--", i)) {
          st.html = COMMENT;
          this.put(i, i + 4, "com");
          i += 4;
          continue;
        }
        const m = /^<(\/?)([A-Za-z][\w-]*|!doctype)/i.exec(s.slice(i, end));
        if (m) {
          const to = i + m[0].length;
          this.put(i, to, "tag");
          st.html = TAG;
          st.tag = m[1] + m[2].toLowerCase();
          i = to;
          continue;
        }
      }
      if (c === "&") {
        const m = /^&(?:#\d+|#x[\da-f]+|\w+);/i.exec(s.slice(i, end));
        if (m) {
          this.put(i, i + m[0].length, "ent");
          i += m[0].length;
          continue;
        }
      }
      i++;
    }
  }
}

// line を、行頭の状態 state から読む（state は書き換えない）
export function lex(line: string, state: State, lang: Lang): Lexed {
  const r = new Reader(line, copy(state), lang);
  if (lang === "html") r.html(0, line.length);
  else if (lang === "css") r.css(0, line.length);
  else if (lang === "json") r.json(0, line.length);
  else if (lang === "js" || lang === "ts") r.js(0, line.length);
  return { tokens: r.tokens, end: r.st, open: r.open };
}

// 行の HTML（色を付けた span の並び）
export function paint(line: string, tokens: (number | Kind)[]): string {
  let out = "", at = 0;
  for (let n = 0; n < tokens.length; n += 3) {
    const from = tokens[n] as number, to = tokens[n + 1] as number, kind = tokens[n + 2] as Kind;
    if (from > at) out += escape(line.slice(at, from));
    out += kind ? `<span class="${kind}">${escape(line.slice(from, to))}</span>` : escape(line.slice(from, to));
    at = to;
  }
  return out + escape(line.slice(at));
}

function escape(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;");
}

// ファイル名から言語を決める
export function langOf(name: string): Lang {
  const ext = name.slice(name.lastIndexOf(".") + 1).toLowerCase();
  if (ext === "js" || ext === "mjs" || ext === "cjs") return "js";
  if (ext === "json") return "json";
  if (ext === "ts" || ext === "mts" || ext === "cts") return "ts";
  if (ext === "html" || ext === "htm") return "html";
  if (ext === "css") return "css";
  return "text";
}
