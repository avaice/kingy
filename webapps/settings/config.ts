// 設定ファイルの読み書き（画面とコネクタで共有する）

// 「key=値」を 1 行ずつ書いた設定ファイルから、key の値を取り出す（apps/kingy の config_value と同じ）
export function configValue(text: string, key: string): string | null {
  for (const line of text.split("\n")) {
    const rest = line.trim();
    if (!rest.startsWith(key)) continue;
    const after = rest.slice(key.length).trimStart();
    if (after.startsWith("=")) return after.slice(1).trim();
  }
  return null;
}

// 外観
export const GLASS = "system/config/glass.ini";
export const GLASS_KEYS = ["quality", "tint", "accent", "flat", "shadow", "gloss", "motion"];
export const QUALITIES = ["auto", "basic", "standard", "full"];
export const ACCENTS = ["blue", "green", "violet", "gray"];

// GLASS_KEYS の順の値。ないものや使えないものは標準にする
export function readGlass(text: string): string[] {
  const q = configValue(text, "quality") ?? "auto";
  const n = Number(configValue(text, "tint") ?? "62");
  const color = configValue(text, "accent") ?? "blue";
  return [
    QUALITIES.includes(q) ? q : "auto",
    String(Number.isFinite(n) ? Math.max(0, Math.min(100, Math.round(n))) : 62),
    ACCENTS.includes(color) ? color : "blue",
    configValue(text, "flat") === "1" ? "1" : "0",
    ...["shadow", "gloss", "motion"].map(key => (configValue(text, key) === "0" ? "0" : "1")),
  ];
}

export function glassText(values: string[]): string {
  return GLASS_KEYS.map((key, i) => `${key}=${values[i]}`).join("\n") + "\n";
}
