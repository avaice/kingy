// アプリのカタログ（形式は kingy-apps の docs/catalog.md）
export const CATALOG = "https://avaice.github.io/kingy-apps/catalog.json";
export const RELEASES = "https://github.com/avaice/kingy-apps/releases/download/";
export const SIGNATURE = `${CATALOG}.sig`;
export const PUBLIC_KEY = "535ee1669abe25904aef666c11005e9458233a9f36d6a4abfb3d3bce6b2e2050"; // カタログの署名の公開鍵（Ed25519、16 進）。秘密鍵は kingy-apps の GitHub Actions が持つ
const FORMAT = 1;

type Texts = { en: string; ja: string };
export interface App {
  id: string;
  build: number;
  version: string;
  name: Texts;
  description: Texts;
  category: string;
  permissions: string[];
  icon: string;
  screenshots: string[];
  minKingy: string;
  package: { url: string; size: number; sha256: string; format: number };
}

type Json = Record<string, unknown>;
const object = (v: unknown): Json => (typeof v === "object" && v !== null ? v as Json : {});
const string = (v: unknown): string => (typeof v === "string" ? v : "");
const strings = (v: unknown): string[] => (Array.isArray(v) ? v.filter(s => typeof s === "string") : []);
const count = (v: unknown): number => (Number.isSafeInteger(v) && (v as number) > 0 ? v as number : 0);

export const validId = (id: string): boolean => /^[a-z0-9][a-z0-9_-]{0,31}$/.test(id);

function texts(v: unknown): Texts {
  const { en, ja } = object(v);
  return { en: string(en), ja: string(ja) || string(en) };
}

// カタログからの相対パスを URL にする。できなければ null
function local(path: string): string | null {
  try {
    return new URL(path, CATALOG).href;
  } catch {
    return null;
  }
}

// カタログの 1 件。使えないものは null
function app(v: unknown): App | null {
  const o = object(v);
  const p = object(o.package);
  const icon = local(string(o.icon));
  const screenshots = strings(o.screenshots).map(local);
  if (icon === null || !screenshots.every(s => s !== null)) return null;
  const a: App = {
    id: string(o.id), build: count(o.build), version: string(o.version), name: texts(o.name), description: texts(o.description),
    category: string(o.category), permissions: strings(o.permissions), icon, screenshots,
    minKingy: string(o.min_kingy),
    package: { url: string(p.url), size: count(p.size), sha256: string(p.sha256).toLowerCase(), format: count(p.format) },
  };
  const ok = validId(a.id) && a.build > 0 && a.name.en !== "" && a.package.size > 0 && a.package.format > 0
    && a.package.url.startsWith(RELEASES) && /^[0-9a-f]{64}$/.test(a.package.sha256);
  return ok ? a : null;
}

// 読めなければ理由（strings のキー）
export function parseCatalog(text: string): App[] | "broken" | "format" {
  let root: Json;
  try {
    root = object(JSON.parse(text));
  } catch {
    return "broken";
  }
  if (typeof root.format !== "number") return "broken";
  if (root.format !== FORMAT) return "format";
  if (!Array.isArray(root.apps)) return "broken";
  const apps: App[] = [];
  for (const item of root.apps) {
    const a = app(item);
    if (a === null || apps.some(other => other.id === a.id)) return "broken";
    apps.push(a);
  }
  return apps;
}

// a が b より古いバージョンか（"1.2" のような数の並び）
export function older(a: string, b: string): boolean {
  const [x, y] = [a, b].map(s => s.split(".").map(n => parseInt(n, 10) || 0));
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    if ((x[i] ?? 0) !== (y[i] ?? 0)) return (x[i] ?? 0) < (y[i] ?? 0);
  }
  return false;
}
