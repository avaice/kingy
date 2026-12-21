// AI がツールとして呼ぶコネクタ。引数の JSON をもらって、テキストを返す。失敗は "error: ..." で返す
declare const kingy: {
  connector(name: string, fn: (request: string) => unknown): void;
  readFile(path: string): string | null;
  writeFile(path: string, text: string): boolean;
  readDir(path: string): { name: string; dir: boolean }[] | null;
  createDir(path: string): boolean;
  appTitle(path: string): string | null;
};

// shell.ts と同じ
const START_INI = "system/config/start.ini"; // pinned=browser,explorer と recent=memo,player
const DEFAULT_PINNED = ["webtraveler", "explorer", "chat"];
const MAX_PINNED = 8;

function appName(request: string): string {
  try {
    const value = (JSON.parse(request) as Record<string, unknown>).name;
    return typeof value === "string" ? value.trim() : "";
  } catch {
    return "";
  }
}

// 名前と題。開けるアプリ（題のあるもの）だけ
function apps(): { name: string; title: string }[] {
  return (kingy.readDir("apps") ?? []).filter(e => !e.dir).map(e => ({ name: e.name, title: kingy.appTitle(`apps/${e.name}`) ?? "" })).filter(a => a.title !== "");
}

function start(): { pinned: string[]; recent: string[] } {
  const text = kingy.readFile(START_INI);
  const value = (key: string): string[] | null => {
    const line = text?.split("\n").find(l => l.trim().startsWith(`${key}=`));
    return line === undefined ? null : line.slice(line.indexOf("=") + 1).split(",").map(s => s.trim()).filter(Boolean);
  };
  const installed = apps().map(a => a.name);
  return { pinned: value("pinned") ?? DEFAULT_PINNED.filter(n => installed.includes(n)), recent: value("recent") ?? [] };
}

function save(pinned: string[], recent: string[]): string {
  kingy.createDir("system"); // すでにあれば何も起きない
  kingy.createDir("system/config");
  return kingy.writeFile(START_INI, `pinned=${pinned.join(",")}\nrecent=${recent.join(",")}\n`) ? "ok" : "error: could not save";
}

kingy.connector("list_apps", () => {
  const { pinned } = start();
  return apps().map(a => `${a.name}: ${a.title}${pinned.includes(a.name) ? " (pinned)" : ""}`).join("\n");
});

kingy.connector("pin_app", (request: string) => {
  const app = appName(request);
  if (!apps().some(a => a.name === app)) return "error: no such app";
  const { pinned, recent } = start();
  if (pinned.includes(app)) return "ok";
  if (pinned.length >= MAX_PINNED) return `error: up to ${MAX_PINNED} apps can be pinned`;
  return save([...pinned, app], recent);
});

kingy.connector("unpin_app", (request: string) => {
  const app = appName(request);
  const { pinned, recent } = start();
  if (!pinned.includes(app)) return "error: not pinned";
  return save(pinned.filter(n => n !== app), recent);
});
