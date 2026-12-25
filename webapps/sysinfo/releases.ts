// GitHub のリリースから、入れられる新しい Kingy を探す
const RELEASES = "https://api.github.com/repos/avaice/kingy/releases";
const TIMEOUT_MS = 15000;

export interface Release { version: string; notes: string; url: string } // url が空なら、更新データがまだない
interface Asset { name: string; browser_download_url: string }
interface Entry { tag_name: string; prerelease: boolean; body: string | null; assets: Asset[] }

// "2.0-beta1" → [[2, 0], ["beta", 1]]。"-" の後ろは、正式版になる前の名前
function parse(version: string): [number[], (string | number)[]] {
  const [numbers, ...rest] = version.split("-");
  const name = rest.join("-").match(/\d+|\D+/g) ?? [];
  return [numbers.split(".").map(n => parseInt(n, 10) || 0), name.map(part => (/^\d/.test(part) ? Number(part) : part))];
}

// a が b より新しいバージョンか
function newer(a: string, b: string): boolean {
  const [[x, xName], [y, yName]] = [parse(a), parse(b)];
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    if ((x[i] ?? 0) !== (y[i] ?? 0)) return (x[i] ?? 0) > (y[i] ?? 0);
  }
  if (xName.length === 0 || yName.length === 0) return xName.length === 0 && yName.length > 0;
  for (let i = 0; i < Math.max(xName.length, yName.length); i++) {
    const [p, q] = [xName[i], yName[i]];
    if (p === q) continue;
    if (p === undefined || q === undefined) return q === undefined;
    return typeof p === typeof q ? p > q : typeof p === "string";
  }
  return false;
}

// 更新内容から、Markdown の記号と、表示できない絵文字を外す
function plain(notes: string): string {
  return notes.replace(/\r/g, "").replace(/\p{Extended_Pictographic}[\p{Extended_Pictographic}\u200d\ufe0f]* */gu, "").replace(/^#+ +/gm, "").replace(/^( *)[-*] +/gm, "$1• ").replace(/\*\*|`/g, "").trim();
}

// version（空ならリリースではないビルド）より新しいもののうち、いちばん新しいもの。なければ null、調べられなければ例外。
// プレリリースは、プレリリースかリリースではないビルドを使っているときだけ選ぶ
export async function findRelease(version: string, arch: string): Promise<Release | null> {
  const response = await fetch(RELEASES, { cache: "no-store", signal: AbortSignal.timeout(TIMEOUT_MS) });
  if (!response.ok) throw new Error(`HTTP ${response.status}`);
  const stable = version !== "" && !version.includes("-");
  let found: Release | null = null;
  let waiting: Release | null = null;
  for (const entry of await response.json() as Entry[]) {
    const name = entry.tag_name.replace(/^v/, "");
    const asset = entry.assets.find(asset => asset.name === `kingy_${name}_${arch}.upd.gz`);
    if (stable && entry.prerelease || !newer(name, version)) continue;
    const release = { version: name, notes: plain(entry.body ?? ""), url: asset?.browser_download_url ?? "" };
    if (asset === undefined) {
      if (waiting === null || newer(name, waiting.version)) waiting = release;
    } else if (found === null || newer(name, found.version)) {
      found = release;
    }
  }
  return found ?? waiting;
}
