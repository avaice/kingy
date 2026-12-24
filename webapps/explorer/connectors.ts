// AI がツールとして呼ぶコネクタ。引数の JSON をもらって、テキストを返す。失敗は "error: ..." で返す
import { copyAll, deleteAll, deleteSource, exists, join, list, split } from "./fs.ts";

declare const kingy: {
  connector(name: string, fn: (request: string) => unknown): void;
  readFile(path: string): string | null;
  writeFile(path: string, text: string): boolean;
  readDir(path: string): { name: string; dir: boolean }[] | null;
  createDir(path: string): boolean;
  size(path: string): number | null;
  drives(): { path: string; label: string }[];
  appTitle(path: string): string | null;
};

const MAX_TEXT = 16 * 1024; // read_text で返す大きさ
const MAX_FOUND = 200; // find_files・grep で返す数
const MAX_SEARCHED = 2000; // find_files・grep で見るファイルの数
const MAX_GREP_FILE = 1 << 20; // grep で読むファイルの大きさ
const MAX_IMAGE = 256 * 1024; // AI に送れる画像の大きさ（apps/webview の ai.rs と同じ）
const NAME_MAX = 255;
const FAVORITES = "system/config/favorites.txt"; // 1 行に 1 フォルダー
const LINK = ".link"; // ○○.link の 1 行目が指し先
const IMAGE = /\.(png|jpe?g|gif|webp)$/i;

// AI に見せない場所。system/ には API キーがある
function protectedPath(path: string): boolean {
  return path.split("/")[0].toLowerCase() === "system";
}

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
  return typeof value === "string" ? value : "";
}

function clean(path: string): string {
  return path.replace(/^\/+|\/+$/g, "");
}

// 引数の道すじ。見せない場所なら null
function pathOf(request: string, key = "path"): string | null {
  const path = clean(text(request, key));
  return protectedPath(path) ? null : path;
}

const isDir = (path: string): boolean => kingy.readDir(path) !== null;

function badName(name: string): boolean {
  return name === "" || name === "." || name === ".." || name.includes("\\") || name.length > NAME_MAX;
}

// 見せてよいファイルを、下のフォルダーまでたどる。each が false を返したら止める
function walk(dir: string, each: (path: string, dir: boolean) => boolean): void {
  let seen = 0;
  const go = (at: string): boolean => {
    for (const e of list(at) ?? []) {
      const path = join(at, e.name);
      if (protectedPath(path)) continue;
      if (++seen > MAX_SEARCHED || !each(path, e.dir)) return false;
      if (e.dir && !go(path)) return false;
    }
    return true;
  };
  go(dir);
}

// * と ? を使える名前の型。なければ名前に含まれるか
function matcher(pattern: string): (name: string) => boolean {
  const lower = pattern.toLowerCase();
  if (!/[*?]/.test(pattern)) return name => name.toLowerCase().includes(lower);
  const re = new RegExp(`^${lower.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, ".")}$`);
  return name => re.test(name.toLowerCase());
}

kingy.connector("list_dir", (request: string) => {
  const path = pathOf(request);
  const entries = path === null ? null : list(path);
  if (entries === null) return "error: no such folder";
  return entries.map(e => `${e.name}${e.dir ? "/" : ""}\n`).join("");
});

kingy.connector("read_text", (request: string) => {
  const path = pathOf(request);
  const content = path === null ? null : kingy.readFile(path);
  if (content === null) return "error: no such file";
  if (content.includes("�")) return "error: not a text file";
  const offset = args(request).offset ?? 0;
  if (!Number.isInteger(offset) || (offset as number) < 0) return "error: invalid offset";
  return content.slice(offset as number, (offset as number) + MAX_TEXT);
});

// apps/ の中はカーネルが書かせない（パッケージのインストールだけが書く）
const IN_APPS = "error: apps/ holds the installed apps and cannot be written. Use another folder, like projects/";
const inApps = (path: string): boolean => path.split("/")[0].toLowerCase() === "apps";

kingy.connector("write_text", (request: string) => {
  const path = pathOf(request);
  if (!path) return "error: not allowed";
  if (inApps(path)) return IN_APPS;
  // 途中のフォルダーがなければ作る（すでにあれば何も起きない）
  const parts = path.split("/");
  for (let i = 1; i < parts.length; i++) kingy.createDir(parts.slice(0, i).join("/"));
  return kingy.writeFile(path, text(request, "content")) ? "ok" : "error: could not write";
});

kingy.connector("edit_text", (request: string) => {
  const path = pathOf(request);
  if (!path) return "error: not allowed";
  const content = kingy.readFile(path);
  if (content === null) return "error: no such file";
  if (content.includes("�")) return "error: not a text file";
  const old = text(request, "old");
  if (old === "") return "error: old is empty";
  const at = content.indexOf(old);
  if (at < 0) return "error: old was not found";
  if (content.indexOf(old, at + 1) >= 0) return "error: old appears more than once";
  const next = content.slice(0, at) + text(request, "new") + content.slice(at + old.length);
  return kingy.writeFile(path, next) ? "ok" : "error: could not write";
});

kingy.connector("create_dir", (request: string) => {
  const path = pathOf(request);
  if (!path) return "error: not allowed";
  if (inApps(path)) return IN_APPS;
  const parts = path.split("/");
  if (parts.some(badName)) return "error: bad name";
  for (let i = 1; i <= parts.length; i++) {
    const at = parts.slice(0, i).join("/");
    if (!isDir(at) && !kingy.createDir(at)) return "error: could not create";
  }
  return "ok";
});

kingy.connector("delete", (request: string) => {
  const path = pathOf(request);
  if (!path) return "error: not allowed";
  if (!exists(path)) return "error: not found";
  return deleteAll(path, isDir(path)) ? "ok" : "error: could not delete";
});

// from を to に写す（move なら移す）
async function transfer(request: string, move: boolean): Promise<string> {
  const from = pathOf(request, "from");
  const to = pathOf(request, "to");
  if (!from || !to) return "error: not allowed";
  if (!exists(from)) return "error: not found";
  if (exists(to)) return "error: to already exists";
  const dir = isDir(from);
  if (dir && `${to}/`.startsWith(`${from}/`)) return "error: cannot put a folder inside itself";
  if (badName(split(to)[1])) return "error: bad name";
  if (!await copyAll(from, to, dir, async () => {})) {
    deleteAll(to, dir); // 途中まで写した分を片付ける
    return "error: could not copy";
  }
  if (move && !deleteSource(from, to, dir)) return "error: could not delete the original";
  return "ok";
}

kingy.connector("move", (request: string) => transfer(request, true));
kingy.connector("copy", (request: string) => transfer(request, false));

kingy.connector("file_info", (request: string) => {
  const path = pathOf(request);
  if (path === null) return "error: not allowed";
  if (isDir(path)) return `folder, ${(list(path) ?? []).length} items`;
  const size = kingy.size(path);
  return size === null ? "error: not found" : `file, ${size} bytes`;
});

kingy.connector("list_drives", () => {
  const drives = kingy.drives();
  return ["(main drive) path: \"\"", ...drives.map(d => `${d.label || "USB"} path: ${d.path}/`)].join("\n");
});

kingy.connector("find_files", (request: string) => {
  const path = pathOf(request);
  if (path === null || !isDir(path)) return "error: no such folder";
  const match = matcher(text(request, "name"));
  const found: string[] = [];
  walk(path, (p, dir) => {
    if (match(split(p)[1])) found.push(dir ? `${p}/` : p);
    return found.length < MAX_FOUND;
  });
  return found.length ? found.join("\n") : "nothing found";
});

kingy.connector("grep", (request: string) => {
  const path = pathOf(request);
  if (path === null || !isDir(path)) return "error: no such folder";
  const needle = text(request, "text").toLowerCase();
  if (needle === "") return "error: text is empty";
  const found: string[] = [];
  walk(path, (p, dir) => {
    if (dir || (kingy.size(p) ?? MAX_GREP_FILE + 1) > MAX_GREP_FILE) return true;
    const content = kingy.readFile(p);
    if (content === null || content.includes("�")) return true;
    content.split("\n").forEach((line, i) => {
      if (found.length < MAX_FOUND && line.toLowerCase().includes(needle)) found.push(`${p}:${i + 1}: ${line.trim().slice(0, 200)}`);
    });
    return found.length < MAX_FOUND;
  });
  return found.length ? found.join("\n") : "nothing found";
});

kingy.connector("view_image", (request: string) => {
  const path = pathOf(request);
  if (!path) return "error: not allowed";
  if (!IMAGE.test(path)) return "error: not a PNG, JPEG, GIF or WebP file";
  const size = kingy.size(path);
  if (size === null) return "error: no such file";
  if (size > MAX_IMAGE) return "error: the image is larger than 256 KB";
  return `image: ${path}`; // チャットが、次に AI へ送るときに画像を付ける
});

// ---- お気に入り ----
function favorites(): string[] {
  return (kingy.readFile(FAVORITES) ?? "").split("\n").filter(Boolean);
}

function setFavorites(next: string[]): boolean {
  const content = next.join("\n");
  if (kingy.writeFile(FAVORITES, content)) return true;
  kingy.createDir("system");
  kingy.createDir("system/config");
  return kingy.writeFile(FAVORITES, content);
}

kingy.connector("list_favorites", () => favorites().join("\n") || "no favorites");

kingy.connector("add_favorite", (request: string) => {
  const path = pathOf(request);
  if (!path) return "error: not allowed";
  if (!isDir(path)) return "error: not a folder";
  const now = favorites();
  if (now.includes(path)) return "ok";
  return setFavorites([...now, path]) ? "ok" : "error: could not save";
});

kingy.connector("remove_favorite", (request: string) => {
  const path = clean(text(request, "path"));
  const now = favorites();
  if (!now.includes(path)) return "error: not a favorite";
  return setFavorites(now.filter(p => p !== path)) ? "ok" : "error: could not save";
});

// ---- ショートカット ----
kingy.connector("create_link", (request: string) => {
  const given = pathOf(request, "target");
  const folder = pathOf(request, "folder");
  if (!given || folder === null) return "error: not allowed";
  if (!exists(given)) return "error: target not found";
  // ショートカットへのショートカットは、指し先を写す
  const target = (given.toLowerCase().endsWith(LINK) && !isDir(given) ? kingy.readFile(given)?.split("\n")[0].trim() : null) || given;
  if (folder === "desktop" && !isDir(folder)) kingy.createDir(folder);
  if (!isDir(folder)) return "error: no such folder";
  // アプリへのショートカットは、アプリの名前にする
  const app = target.startsWith("apps/") ? kingy.appTitle(target)?.replace(/[/\\]/g, " ") : null;
  const name = split(target)[1];
  const base = app || (name.toLowerCase().endsWith(LINK) ? name.slice(0, -LINK.length) : name);
  let file = "";
  for (let n = 1; file === "" || exists(join(folder, file)); n++) {
    const suffix = n === 1 ? "" : ` ${n}`;
    file = `${base.slice(0, NAME_MAX - LINK.length - suffix.length)}${suffix}${LINK}`;
  }
  return kingy.writeFile(join(folder, file), target) ? `created ${join(folder, file)}` : "error: could not create";
});
