// サイトごとに変えた権限（読むのは apps/webview/src/sites.rs。書式もそこにある）
export const SITES = "system/config/sites.txt";

export type Rules = Map<string, string>; // 名前 → 値。既定のものは入れない

// 設定の上での、url のサイトの名前。設定を変えられないものは ""
export function siteOf(url: string): string {
  try {
    const { protocol, origin } = new URL(url);
    if (protocol === "file:") return "file://";
    return protocol === "http:" || protocol === "https:" ? origin : "";
  } catch {
    return "";
  }
}

export function parseSites(text: string): Map<string, Rules> {
  const sites = new Map<string, Rules>();
  for (const line of text.split("\n")) {
    const [site, ...fields] = line.trimEnd().split("\t");
    if (!site) continue;
    const rules = sites.get(site) ?? new Map<string, string>();
    for (const field of fields) {
      const at = field.indexOf("=");
      if (at > 0) rules.set(field.slice(0, at), field.slice(at + 1));
    }
    sites.set(site, rules);
  }
  return sites;
}

export function formatSites(sites: Map<string, Rules>): string {
  return Array.from(sites).filter(([, rules]) => rules.size > 0)
    .map(([site, rules]) => `${[site, ...Array.from(rules, ([name, value]) => `${name}=${value}`)].join("\t")}\n`).join("");
}
