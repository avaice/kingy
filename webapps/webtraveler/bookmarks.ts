// ブックマーク（画面とコネクタで共有する）
export const BOOKMARKS = "system/config/bookmarks.txt"; // 1 行に 1 つ。URL、タブ、題名（題名はなくてもよい）

export interface Bookmark { url: string; title: string }

export function parseBookmarks(text: string): Bookmark[] {
  return text.split("\n").map(line => line.trim()).filter(Boolean).map(line => {
    const [url, ...title] = line.split("\t");
    return { url, title: title.join(" ") || url };
  });
}

export function formatBookmarks(list: Bookmark[]): string {
  return list.map(b => `${b.url}\t${b.title.replace(/[\t\n]/g, " ")}\n`).join("");
}
