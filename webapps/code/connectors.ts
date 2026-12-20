// AI がツールとして呼ぶコネクタ。引数の JSON をもらって、テキストを返す。失敗は "error: ..." で返す
import { format } from "./format.ts";
import { langOf } from "./lex.ts";
import { APP_NAME, appFiles, guessUnit } from "./project.ts";

declare const kingy: {
  connector(name: string, fn: (request: string) => unknown): void;
  readFile(path: string): string | null;
  writeFile(path: string, text: string): boolean;
  readDir(path: string): { name: string; dir: boolean }[] | null;
  createDir(path: string): boolean;
  size(path: string): number | null;
  pack(dir: string, out: string): string | null;
};

// AI に見せない場所。system/ には API キーがある
function protectedPath(path: string): boolean {
  return path.split("/")[0].toLowerCase() === "system";
}

// 引数の道すじ。見せない場所なら null
function pathOf(request: string, key: string): string | null {
  let value: unknown;
  try {
    value = (JSON.parse(request) as Record<string, unknown>)[key];
  } catch {
    value = "";
  }
  const path = (typeof value === "string" ? value : "").replace(/^\/+|\/+$/g, "");
  return protectedPath(path) ? null : path;
}

const exists = (path: string): boolean => kingy.size(path) !== null || kingy.readDir(path) !== null;

kingy.connector("format", (request: string) => {
  const path = pathOf(request, "path");
  if (!path) return "error: not allowed";
  const lang = langOf(path);
  if (lang === "text") return "error: only JS, TS, HTML, CSS and JSON files can be formatted";
  const source = kingy.readFile(path);
  if (source === null) return "error: no such file";
  const formatted = format(source, lang, guessUnit(source));
  if (formatted === source) return "already formatted";
  return kingy.writeFile(path, formatted) ? "formatted" : "error: could not write";
});

kingy.connector("new_app", (request: string) => {
  const dir = pathOf(request, "path");
  if (!dir) return "error: not allowed";
  const name = dir.slice(dir.lastIndexOf("/") + 1);
  if (!APP_NAME.test(name)) return "error: the name must be up to 32 letters, digits, - or _";
  if (exists(dir)) return "error: already exists";
  const made = kingy.createDir(dir) && kingy.createDir(`${dir}/strings`) && appFiles(name).every(([file, body]) => kingy.writeFile(`${dir}/${file}`, body));
  return made ? `created ${appFiles(name).map(([file]) => `${dir}/${file}`).join(", ")}` : "error: could not create";
});

kingy.connector("pack", (request: string) => {
  const dir = pathOf(request, "path");
  const out = pathOf(request, "out");
  if (!dir || !out) return "error: not allowed";
  if (!out.toLowerCase().endsWith(".kpkg")) return "error: out must end with .kpkg";
  if (kingy.size(`${dir}/app.json`) === null) return "error: app.json is missing";
  const reason = kingy.pack(dir, out);
  return reason === null ? `created ${out}` : `error: ${reason}`;
});
