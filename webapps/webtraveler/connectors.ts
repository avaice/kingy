// AI がツールとして呼ぶコネクタ。引数の JSON をもらって、テキストを返す。失敗は "error: ..." で返す
import { BOOKMARKS, type Bookmark, formatBookmarks, parseBookmarks } from "./bookmarks.ts";

declare const kingy: {
  connector(name: string, fn: (request: string) => unknown): void;
  readFile(path: string): string | null;
  writeFile(path: string, text: string): boolean;
  readPage(url: string): { url: string; title: string; text: string };
};

const SEARCH = "https://lite.duckduckgo.com/lite/?q="; // main.ts と同じ
const MAX_TEXT = 16 * 1024; // 1 回に返す文字の数

function args(request: string): Record<string, unknown> {
  try {
    const value = JSON.parse(request);
    return value && typeof value === "object" ? value : {};
  } catch {
    return {};
  }
}

function text(request: string, key: string): string {
  const value = args(request)[key];
  return typeof value === "string" ? value.trim() : "";
}

function read(url: string): { url: string; title: string; text: string } | string {
  try {
    return kingy.readPage(url);
  } catch (e) {
    return `error: ${e instanceof Error ? e.message : String(e)}`;
  }
}

kingy.connector("web_fetch", (request: string) => {
  const page = read(text(request, "url"));
  if (typeof page === "string") return page;
  const start = Math.max(0, Math.floor(Number(args(request).start) || 0));
  const part = page.text.slice(start, start + MAX_TEXT);
  const rest = page.text.length - start - part.length;
  const head = start === 0 ? `Title: ${page.title}\nURL: ${page.url}\n\n` : "";
  return head + part + (rest > 0 ? `\n\n(${rest} more characters. Call again with start ${start + part.length}.)` : "");
});

kingy.connector("web_search", (request: string) => {
  const query = text(request, "query");
  if (query === "") return "error: query is empty";
  const page = read(SEARCH + encodeURIComponent(query));
  if (typeof page === "string") return page;
  // 結果のリンクは DuckDuckGo を経由する。行き先の URL に直す
  const found = page.text.replace(/https?:\/\/(?:lite\.)?duckduckgo\.com\/l\/\?uddg=([^&\s)]+)[^\s)]*/g, (all: string, to: string) => {
    try {
      return decodeURIComponent(to);
    } catch {
      return all;
    }
  });
  return found.slice(0, MAX_TEXT);
});

// ---- ブックマーク ----
function bookmarks(): Bookmark[] {
  return parseBookmarks(kingy.readFile(BOOKMARKS) ?? "");
}

function save(list: Bookmark[]): string {
  return kingy.writeFile(BOOKMARKS, formatBookmarks(list)) ? "ok" : "error: could not save";
}

kingy.connector("list_bookmarks", () => bookmarks().map(b => `${b.title}\t${b.url}`).join("\n") || "no bookmarks");

kingy.connector("add_bookmark", (request: string) => {
  const url = text(request, "url");
  if (!/^https?:\/\/\S+$/.test(url)) return "error: url must start with http:// or https://";
  const list = bookmarks();
  if (list.some(b => b.url === url)) return "ok";
  return save([...list, { url, title: text(request, "title") || url }]);
});

kingy.connector("remove_bookmark", (request: string) => {
  const url = text(request, "url");
  const list = bookmarks();
  if (!list.some(b => b.url === url)) return "error: not bookmarked";
  return save(list.filter(b => b.url !== url));
});
