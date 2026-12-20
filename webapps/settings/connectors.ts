// AI がツールとして呼ぶコネクタ。引数の JSON をもらって、テキストを返す。失敗は "error: ..." で返す
import { ACCENTS, GLASS, GLASS_KEYS, QUALITIES, glassText, readGlass } from "./config.ts";

interface Zone { id: string; offset: number }
interface Network { ssid: string; signal: number; security: string }

declare const kingy: {
  connector(name: string, fn: (request: string) => unknown): void;
  readFile(path: string): string | null;
  writeFile(path: string, text: string): boolean;
  readDir(path: string): { name: string; dir: boolean }[] | null;
  createDir(path: string): boolean;
  size(path: string): number | null;
  language: string;
  display(): { width: number; height: number; scale: number };
  timeZone: string;
  timeZones(): Zone[];
  setTimeZone(id: string): boolean;
  wallpaper(): string | null;
  applyWallpaper(path: string | null): boolean;
  wifi: {
    status(): { state: string; error: string; ssid: string; scanning: boolean; scanError: string; networks: Network[] };
    scan(): boolean;
    disconnect(): boolean;
  };
};

const WALLPAPERS = "system/wallpapers";
const IMAGE = /\.(png|jpe?g|gif|webp)$/i;

function args(request: string): Record<string, unknown> {
  try {
    const value = JSON.parse(request);
    return value && typeof value === "object" ? value : {};
  } catch {
    return {};
  }
}

function utc(offset: number): string {
  const m = Math.abs(offset);
  return `UTC${offset < 0 ? "-" : "+"}${String(Math.floor(m / 60)).padStart(2, "0")}:${String(m % 60).padStart(2, "0")}`;
}

function wallpapers(): string[] {
  return (kingy.readDir(WALLPAPERS) ?? []).filter(e => !e.dir && IMAGE.test(e.name)).map(e => `${WALLPAPERS}/${e.name}`);
}

function appearance(): Record<string, string | number | boolean> {
  const [quality, tint, accent, flat, shadow, gloss, motion] = readGlass(kingy.readFile(GLASS) ?? "");
  return { accent, buttons: flat === "1" ? "flat" : "raised", glass: Number(tint), shadow: shadow === "1", gloss: gloss === "1", motion: motion === "1", quality };
}

kingy.connector("get_settings", () => {
  const display = kingy.display();
  return JSON.stringify({
    language: kingy.language,
    timeZone: kingy.timeZone,
    display: `${display.width}x${display.height}, scale ${display.scale}`,
    wallpaper: kingy.wallpaper() ?? "none",
    wallpapers: wallpapers(),
    appearance: appearance(),
  });
});

kingy.connector("list_time_zones", () => {
  const zones = kingy.timeZones().filter(z => !z.id.startsWith("Etc/")).sort((a, b) => a.offset - b.offset || (a.id < b.id ? -1 : 1));
  return zones.map(z => `${utc(z.offset)} ${z.id}`).join("\n");
});

kingy.connector("set_time_zone", (request: string) => {
  const id = String(args(request).id ?? "").trim();
  if (!kingy.timeZones().some(z => z.id === id)) return "error: unknown time zone (see list_time_zones)";
  return kingy.setTimeZone(id) ? "ok" : "error: could not set";
});

kingy.connector("set_wallpaper", (request: string) => {
  const path = String(args(request).path ?? "").replace(/^\/+/, "");
  if (path === "") return kingy.applyWallpaper(null) ? "ok" : "error: could not set";
  // system/ のうち、使えるのは背景の画像だけ
  if (path.split("/")[0].toLowerCase() === "system" && !wallpapers().includes(path)) return "error: not allowed";
  if (!IMAGE.test(path)) return "error: not a PNG, JPEG, GIF or WebP file";
  if (kingy.size(path) === null) return "error: no such file";
  return kingy.applyWallpaper(path) ? "ok" : "error: could not set";
});

kingy.connector("set_appearance", (request: string) => {
  const given = args(request);
  const values = readGlass(kingy.readFile(GLASS) ?? "");
  const set = (key: string, value: string): void => {
    values[GLASS_KEYS.indexOf(key)] = value;
  };
  if ("accent" in given) {
    if (!ACCENTS.includes(String(given.accent))) return `error: accent must be one of ${ACCENTS.join(", ")}`;
    set("accent", String(given.accent));
  }
  if ("quality" in given) {
    if (!QUALITIES.includes(String(given.quality))) return `error: quality must be one of ${QUALITIES.join(", ")}`;
    set("quality", String(given.quality));
  }
  if ("buttons" in given) {
    if (given.buttons !== "flat" && given.buttons !== "raised") return "error: buttons must be flat or raised";
    set("flat", given.buttons === "flat" ? "1" : "0");
  }
  if ("glass" in given) {
    const n = Number(given.glass);
    if (!Number.isFinite(n) || n < 0 || n > 100) return "error: glass must be 0 to 100";
    set("tint", String(Math.round(n)));
  }
  for (const key of ["shadow", "gloss", "motion"]) {
    if (key in given) set(key, given[key] ? "1" : "0");
  }
  kingy.createDir("system"); // すでにあれば何も起きない
  kingy.createDir("system/config");
  return kingy.writeFile(GLASS, glassText(values)) ? JSON.stringify(appearance()) : "error: could not save";
});

kingy.connector("wifi_status", () => {
  const s = kingy.wifi.status();
  if (s.state === "none") return "no Wi-Fi device";
  const lines = [`state: ${s.state}${s.ssid ? ` (${s.ssid})` : ""}${s.error ? `, error: ${s.error}` : ""}`];
  if (s.scanning) lines.push("scanning...");
  if (s.scanError) lines.push(`scan error: ${s.scanError}`);
  for (const n of s.networks) lines.push(`${n.ssid}: signal ${n.signal}, ${n.security}`);
  return lines.join("\n");
});

kingy.connector("wifi_scan", () => (kingy.wifi.scan() ? "started. Call wifi_status to see the networks." : "error: could not scan"));

kingy.connector("wifi_disconnect", () => (kingy.wifi.disconnect() ? "ok" : "error: could not disconnect"));
