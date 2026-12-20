// 保存のときの整形。括弧・タグの入れ子に合わせて字下げを付け直し、行末の空白を消し、最後に改行を 1 つ付ける。
// 行の分け方は変えない。式の続きの行・case の中・タグの属性の行は 1 段深くし、コメントの続きの行は始まりの行からの深さを残す
import { type Kind, type Lang, type State, BLOCK, COMMENT, SCRIPT, STYLE, TAG, TEMPLATE, VALUE, lex, start } from "./lex.ts";

const VOID = new Set("area base br col embed hr img input link meta source track wbr".split(" "));
// 閉じタグを省ける要素。キーの要素が始まると、値の要素を閉じる
const IMPLIED: Record<string, string[]> = {
  li: ["li"], dt: ["dt", "dd"], dd: ["dt", "dd"], p: ["p"], option: ["option"],
  tr: ["tr", "td", "th"], td: ["td", "th"], th: ["td", "th"],
};
const KEEP = new Set(["pre", "textarea"]); // 中身を書いたままにする要素
const OPEN = "([{", CLOSE = ")]}";
// 前の行がこれで終わるか、行がこれで始まれば、式の続き
const ENDS = /[=+\-*/%&|^?:<>!~.]$/;
const ENDS_NOT = /(?:\+\+|--)$/;
const BEGINS = /^(?:\.(?!\.\.)|\?|:|&&|\|\||[+*/%=|&^<>-](?![+-]))/;

interface Frame {
  tag: string; // タグなら名前、括弧なら ""
  bracket: string; // 括弧なら開き括弧
  owner: number; // 開いた行の深さ
  inCase: boolean; // switch の case の後
}

export function format(source: string, lang: Lang, unit: string): string {
  if (lang === "text") return source;
  const tabWidth = unit === "\t" ? 4 : unit.length;
  const width = (indent: string): number => {
    let w = 0;
    for (const c of indent) w = c === "\t" ? w + tabWidth - w % tabWidth : w + 1;
    return w;
  };
  const extraOf = (n: number): string => unit === "\t" ? "\t".repeat(Math.floor(n / 4)) + " ".repeat(n % 4) : " ".repeat(n);

  const root: Frame = { tag: "", bracket: "", owner: -1, inCase: false };
  const stack: Frame[] = [];
  const top = (): Frame => stack[stack.length - 1] ?? root;
  let pending: string | null = null, pendingLevel = 0; // > を待っている開きタグと、それを書いた行の深さ
  let prev = "", prevFrame: Frame | null = null; // 前のコードの行（文字列・コメントを除く）と、その入れ子
  let comment: [number, string] | null = null; // 続いているコメントの、始まりの行の元の幅と新しい字下げ

  const closeTag = (name: string): Frame | null => {
    for (let i = stack.length - 1; i >= 0; i--) {
      if (stack[i].tag === name) {
        const frame = stack[i];
        stack.length = i;
        return frame;
      }
    }
    return null;
  };
  const implied = (name: string): void => {
    const closes = IMPLIED[name];
    while (closes && closes.includes(top().tag)) stack.pop();
  };
  const closeBracket = (): Frame | null => (top().bracket !== "" ? stack.pop()! : null);

  const out: string[] = [];
  let state: State = start();
  for (const line of source.split("\n")) {
    const st = state;
    const r = lex(line, st, lang);
    state = r.end;
    // 文字列・コメントを空白にした行
    const masked = mask(line, r.tokens, lang);
    const js = lang === "js" || lang === "ts" || lang === "html" && st.html === SCRIPT;
    const css = lang === "css" || lang === "html" && st.html === STYLE;
    const keep = js && st.js === TEMPLATE || lang === "html" && st.html === VALUE || stack.some(f => KEEP.has(f.tag));
    const inComment = js && st.js === BLOCK || css && st.cssCom || lang === "html" && st.html === COMMENT;
    const indent = /^[ \t]*/.exec(line)![0];
    const body = masked.slice(indent.length).trim();
    const code = lang !== "html" || (js || css) && !/^<\//.test(body);

    // 行頭の閉じ括弧・閉じタグ
    let at = indent.length;
    let closed: Frame | null = null;
    if (code) {
      while (at < masked.length && (CLOSE.includes(masked[at]) || masked[at] === " " && closed)) {
        if (masked[at] !== " ") closed = closeBracket() ?? closed;
        at++;
      }
    } else if (!inComment) {
      for (let m; (m = /^<\/([A-Za-z][\w-]*)[^>]*>?\s*/.exec(masked.slice(at))); at += m[0].length) {
        closed = closeTag(m[1].toLowerCase()) ?? closed;
      }
      const m = /^<([A-Za-z][\w-]*)/.exec(masked.slice(at));
      if (!closed && m) implied(m[1].toLowerCase());
    }
    let level = closed ? closed.owner : top().owner + 1;
    let lead = unit.repeat(Math.max(0, level));
    if (!closed && !keep && body !== "" || inComment) {
      const frame = top();
      if (inComment) {
        if (comment) lead = comment[1] + extraOf(Math.max(0, width(indent) - comment[0]));
      } else if (lang === "html" && st.html === TAG) {
        level++; // タグの属性を並べた行
      } else if (js) {
        const isCase = /^(?:case\b|default\s*:)/.test(body);
        if (isCase) frame.inCase = true;
        else if (frame.inCase) level++;
        // 文の並ぶところ（{} の中・一番外）でだけ。() と [] の中は、もともと式の続き
        const statements = frame.bracket === "{" || frame.bracket === "";
        const after = ENDS.test(prev) && !ENDS_NOT.test(prev) && !/^\s*(?:case\b|default\b)/.test(prev);
        // 行頭が文字列・コメントなら、演算子で始まる行ではない
        const begins = masked[indent.length] === line[indent.length] && BEGINS.test(line.slice(indent.length));
        if (statements && prevFrame === frame && !isCase && (after || begins)) level++;
      }
      if (!inComment) lead = unit.repeat(Math.max(0, level));
    }
    if (!inComment && r.open === "com") comment = [width(indent), lead];
    if (js && body !== "" && !inComment) {
      prev = masked.trimEnd();
      prevFrame = top();
    }

    // 行の残りの括弧・タグ
    const rest = masked.slice(at);
    if (code) {
      for (let i = 0; i < rest.length; i++) {
        const c = rest[i];
        if (OPEN.includes(c)) stack.push({ tag: "", bracket: c, owner: level, inCase: false });
        else if (CLOSE.includes(c)) closeBracket();
        else if (c === "<" && rest[i + 1] === "/") {
          const m = /^<\/(script|style)\b/i.exec(rest.slice(i));
          if (m) closeTag(m[1].toLowerCase());
        }
      }
    } else {
      for (const m of rest.matchAll(/<\/([A-Za-z][\w-]*)|<([A-Za-z][\w-]*)|\/>|>/g)) {
        if (m[1]) closeTag(m[1].toLowerCase());
        else if (m[2]) {
          pending = m[2].toLowerCase();
          pendingLevel = level;
        }
        else if (m[0] === "/>") pending = null;
        else if (pending) {
          implied(pending);
          if (!VOID.has(pending)) stack.push({ tag: pending, bracket: "", owner: pendingLevel, inCase: false });
          pending = null;
        }
      }
    }

    if (keep) out.push(line);
    else if (line.trim() === "") out.push("");
    else {
      const trimmed = r.open === "str" ? line.slice(indent.length) : line.slice(indent.length).trimEnd();
      out.push(lead + trimmed);
    }
  }
  while (out.length > 0 && out[out.length - 1] === "") out.pop();
  return out.length === 0 ? "" : `${out.join("\n")}\n`;
}

// 文字列・コメント・正規表現（JSON はキーも）を空白にする
function mask(line: string, tokens: (number | Kind)[], lang: Lang): string {
  let out = "", at = 0;
  for (let n = 0; n < tokens.length; n += 3) {
    const from = tokens[n] as number, to = tokens[n + 1] as number, kind = tokens[n + 2] as Kind;
    if (kind === "str" || kind === "com" || kind === "re" || kind === "prop" && lang === "json") {
      out += line.slice(at, from) + " ".repeat(to - from);
      at = to;
    }
  }
  return out + line.slice(at);
}
