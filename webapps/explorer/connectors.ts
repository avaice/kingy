// AI がツールとして呼ぶコネクタ。引数の JSON をもらって、テキストを返す。失敗は "error: ..." で返す
import { list } from "./fs.ts";

declare const kingy: {
  connector(name: string, fn: (request: string) => unknown): void;
  readFile(path: string): string | null;
  writeFile(path: string, text: string): boolean;
};

const MAX_TEXT = 16 * 1024; // read_text で返す大きさ

// AI に見せない場所。system/ には API キーがある。apps/ を書き換えられると、アプリを差し替えられる
function protectedPath(path: string, write: boolean): boolean {
  const first = path.split("/")[0].toLowerCase();
  return first === "system" || (write && first === "apps");
}

function field(request: string, key: string): string {
  try {
    const value = (JSON.parse(request) as Record<string, unknown>)[key];
    return typeof value === "string" ? value : "";
  } catch {
    return "";
  }
}

function clean(path: string): string {
  return path.replace(/^\/+|\/+$/g, "");
}

kingy.connector("list_dir", (request: string) => {
  const path = clean(field(request, "path"));
  const entries = protectedPath(path, false) ? null : list(path);
  if (entries === null) return "error: no such folder";
  return entries.map(e => `${e.name}${e.dir ? "/" : ""}\n`).join("");
});

kingy.connector("read_text", (request: string) => {
  const path = clean(field(request, "path"));
  const text = protectedPath(path, false) ? null : kingy.readFile(path);
  if (text === null) return "error: no such file";
  if (text.includes("�")) return "error: not a text file";
  return text.slice(0, MAX_TEXT);
});

kingy.connector("write_text", (request: string) => {
  const path = clean(field(request, "path"));
  if (path === "" || protectedPath(path, true)) return "error: not allowed";
  return kingy.writeFile(path, field(request, "content")) ? "ok" : "error: could not write";
});
