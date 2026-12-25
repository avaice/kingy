// 設定・戦績・途中の対局を appdata/reversi/ に JSON で保存する
declare const kingy: {
  readFile(path: string): string | null;
  writeFile(path: string, text: string): boolean;
  createDir(path: string): boolean;
};

export type PlayerKind = "human" | "ai";

export interface Settings {
  black: PlayerKind;
  white: PlayerKind;
  level: number; // 1〜4
  moves: boolean; // 打てる場所を表示
  eval: boolean;  // 評価値を表示
}

export interface Game {
  moves: number[]; // 打ったマス。パスは含まない
  rated: boolean;  // 終局したら戦績に数える
}

export interface Stats {
  w: number;
  l: number;
  d: number;
}

const DIR = "appdata/reversi";

function load(name: string): Record<string, unknown> {
  try {
    const value: unknown = JSON.parse(kingy.readFile(`${DIR}/${name}.json`) ?? "{}");
    return typeof value === "object" && value !== null ? value as Record<string, unknown> : {};
  } catch {
    return {};
  }
}

function save(name: string, value: unknown): void {
  const text = JSON.stringify(value);
  if (kingy.writeFile(`${DIR}/${name}.json`, text)) return;
  kingy.createDir("appdata");
  kingy.createDir(DIR);
  kingy.writeFile(`${DIR}/${name}.json`, text);
}

function count(value: unknown): number {
  return Number.isSafeInteger(value) && (value as number) > 0 ? value as number : 0;
}

export function loadSettings(): Settings {
  const s = load("settings");
  const level = count(s.level);
  return {
    black: s.black === "ai" ? "ai" : "human",
    white: s.white === "human" ? "human" : "ai",
    level: level >= 1 && level <= 4 ? level : 4,
    moves: s.moves !== false,
    eval: s.eval !== false,
  };
}

export function saveSettings(settings: Settings): void {
  save("settings", settings);
}

export function loadGame(): Game {
  const g = load("game");
  return { moves: Array.isArray(g.moves) ? g.moves : [], rated: g.rated !== false };
}

export function saveGame(game: Game): void {
  save("game", game);
}

export function loadStats(level: number): Stats {
  const s = (load("stats")[level] ?? {}) as Partial<Stats>;
  return { w: count(s.w), l: count(s.l), d: count(s.d) };
}

// ほかのウィンドウの結果を消さないように、読み直してから足す
export function addResult(level: number, result: keyof Stats): void {
  const stats = loadStats(level);
  stats[result]++;
  save("stats", { ...load("stats"), [level]: stats });
}
