// 画面とコネクタで共有する、コードとアプリの雛形

// 1 段のインデント（タブか空白いくつか）を、中身から推し量る
export function guessUnit(s: string): string {
  let tabs = 0, least = 0;
  for (const m of s.matchAll(/^([ \t]+)\S/gm)) {
    if (m[1][0] === "\t") tabs++;
    else if (least === 0 || m[1].length < least) least = m[1].length;
  }
  if (tabs > 0 && (least === 0 || tabs > 2)) return "\t";
  return " ".repeat(least >= 2 && least <= 8 ? least : 2);
}

// Kingy アプリの名前（フォルダーの名前）
export const APP_NAME = /^[A-Za-z0-9_-]{1,32}$/;

// 新しい Kingy アプリの雛形。[フォルダーの中の道すじ, 中身]
export function appFiles(name: string): [string, string][] {
  return [
    ["app.json", `{\n  "name": { "en": "${name}", "ja": "${name}" },\n  "permissions": []\n}\n`],
    ["index.html", `<!doctype html>\n<meta charset="utf-8">\n<title>${name}</title>\n<link rel="stylesheet" href="style.css">\n<h1 id="hello"></h1>\n<script type="module" src="main.ts"></script>\n`],
    ["main.ts", `declare const kingy: { t(key: string): string };\n\ndocument.getElementById("hello")!.textContent = kingy.t("hello");\n`],
    ["style.css", `body { margin: 0; padding: 16px; font: 14px sans-serif; }\n`],
    ["strings/en.json", `{ "hello": "Hello, Kingy!" }\n`],
    ["strings/ja.json", `{ "hello": "こんにちは、Kingy！" }\n`],
  ];
}
