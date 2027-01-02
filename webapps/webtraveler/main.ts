import { BOOKMARKS, type Bookmark, formatBookmarks, parseBookmarks } from "./bookmarks.ts";
import { SITES, formatSites, parseSites, siteOf } from "./sites.ts";

type Vars = Record<string, string | number>;
interface Field extends HTMLElement { value: string }
interface Progress extends HTMLElement { value: number }
interface Button extends HTMLElement { disabled: boolean }
interface Webview extends HTMLElement {
  src: string; url: string; site: string; pageTitle: string; loading: boolean; progress: number;
  canGoBack: boolean; canGoForward: boolean; secure: string; link: string;
  download: string; downloaded: number; downloadSize: number; downloadRate: number;
  canFind: boolean; found: string; blocked: boolean;
  passkey: string; passkeySite: string; passkeyCode: string;
  navigate(url: string): void; back(): void; forward(): void; reload(): void; stop(): void; cancelDownload(): void; cancelPasskey(): void; clearData(url: string): void;
  edit(command: string): void; find(text: string): void; findNext(text: string): void; findPrevious(text: string): void;
  history(): { url: string; title: string; current: boolean }[];
}
type MenuItem = { label: string; key?: string; off?: boolean; on?: boolean; icon?: string; run?: () => void } | "-";

declare const kingy: {
  t(key: string, vars?: Vars): string;
  exit(): void;
  argument: string | null;
  readFile(path: string): string | null;
  size(path: string): number | null;
  writeFile(path: string, text: string): boolean;
  revision(): string;
  dialog(options: { title?: string; text: string; icon?: string; field?: string; buttons: { label: string; value: string }[] }): Promise<{ button: string; text: string }>;
};

const t = (key: string, vars?: Vars): string => kingy.t(key, vars);
const HOME = new URL("home.html", location.href).href; // 既定のホーム
const HOME_FILE = "system/config/home.txt"; // 変えたホームの URL。既定なら空
const SEARCH = "https://lite.duckduckgo.com/lite/?q=";

function $(id: string): HTMLElement {
  return document.getElementById(id) as HTMLElement;
}

function make(tag: string, cls: string, text?: string): HTMLElement {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

function icon(src: string): HTMLElement {
  const e = make("img", "icon");
  e.setAttribute("src", `icons/${src}-16.png`);
  e.setAttribute("width", "16");
  e.setAttribute("height", "16");
  e.setAttribute("alt", "");
  return e;
}

// 打った字の URL。URL らしくなければ ""
function typedUrl(text: string): string {
  const s = text.trim();
  if (/^(localhost|[^\s/:]*\.[^\s/:]*):\d+([/?#]|$)/i.test(s)) return `https://${s}`; // ポート付きのホスト
  if (/^[a-z][a-z0-9+.-]*:/i.test(s)) return s;
  return !/\s/.test(s) && (s.includes(".") || s.startsWith("localhost")) ? `https://${s}` : "";
}

// アドレス欄の字の行き先。URL らしくなければ検索
function toUrl(text: string): string {
  if (text.trim() === "") return homeUrl();
  return typedUrl(text) || SEARCH + encodeURIComponent(text.trim()).replace(/%20/g, "+");
}

// 引数はエクスプローラーから渡されたファイルの道すじ（"docs/a.html"・"usb1:/a.html"）か、URL
function argumentUrl(text: string): string {
  if (/^https?:/i.test(text)) return text.split("\n")[0]; // 2 行目からは、頼んだページのこと（webview の Visiting::encode）
  const path = text.replace(/^\/+/, "");
  if (path !== "" && kingy.size(path) !== null) {
    return `file:///${path.split("/").map(encodeURIComponent).join("/")}`;
  }
  return toUrl(text);
}

// 見せる URL。ホストと見間違えないように、ユーザー名とパスワードを除く
function shownUrl(url: string): string {
  return url.replace(/^([a-z][a-z0-9+.-]*:\/\/)[^/?#]*@/i, "$1");
}

function hostOf(url: string): string {
  const m = /^[a-z]+:\/\/([^/?#]+)/.exec(shownUrl(url));
  return m ? m[1] : url;
}

// ---- 状態 ----
// ホームにできる URL を整えたもの。http(s) と file のほかは ""
function homeFrom(url: string): string {
  return siteOf(url) ? new URL(url).href : "";
}

function homeUrl(): string {
  return homeFrom(kingy.readFile(HOME_FILE) ?? "") || HOME;
}

function loadBookmarks(): Bookmark[] {
  return parseBookmarks(kingy.readFile(BOOKMARKS) ?? "");
}

function saveBookmarks(): void {
  if (!kingy.writeFile(BOOKMARKS, formatBookmarks(bookmarks))) void kingy.dialog({ text: t("saveFailed"), icon: "warning", buttons: [{ label: "OK", value: "" }] });
}

let bookmarks: Bookmark[] = loadBookmarks();
let barShown = true;

const page = $("page") as Webview;
const urlField = $("url") as Field;
const progress = $("s-progress") as Progress;
const query = $("query") as Field;

const isHome = (): boolean => page.url === HOME;
const site = (): string => isHome() ? "" : siteOf(page.url); // 設定を変えられるページでなければ ""
const siteName = (name: string): string => name === "file://" ? t("localFiles") : name;
const marked = (): boolean => bookmarks.some(b => b.url === page.url);

// ---- 描く ----
function tool(id: string, on: boolean, img?: string): void {
  $(id).className = on ? "tool" : "tool off";
  if (img) $(`${id}-i`).setAttribute("src", `icons/${img}-16.png`);
}

function renderToolbar(): void {
  tool("back", page.canGoBack, page.canGoBack ? "back" : "back-off");
  tool("forward", page.canGoForward, page.canGoForward ? "forward" : "forward-off");
  $("reload-i").setAttribute("src", `icons/${page.loading ? "stop" : "reload"}-16.png`);
  $("reload").setAttribute("title", t(page.loading ? "stop" : "reload"));
  $("site-i").setAttribute("src", `icons/${page.secure === "secure" ? "lock" : "globe"}-16.png`);
  tool("site", site() !== "");
  $("blocked").className = page.blocked ? "tool" : "tool hide";
  if (document.activeElement !== urlField) urlField.value = isHome() ? "" : shownUrl(page.url);
  $("star-i").setAttribute("src", `icons/${marked() ? "star-on" : "star"}-16.png`);
  $("star").setAttribute("title", t(marked() ? "removeBookmark" : "addBookmark"));
  document.title = page.pageTitle || hostOf(page.url) || t("home");
}

function renderBookmarks(): void {
  const bar = $("bookmarks");
  bar.className = barShown ? "" : "hide";
  bar.replaceChildren(...bookmarks.map(b => {
    const el = make("div", "bm");
    el.append(icon("globe"), make("span", "t", b.title));
    el.setAttribute("title", shownUrl(b.url));
    el.addEventListener("click", () => go(b.url));
    el.addEventListener("mouseover", () => setStatus(b.url));
    el.addEventListener("mouseout", () => setStatus(""));
    return el;
  }));
}

let hint = "";
function setStatus(text: string): void {
  hint = text;
  renderStatus();
}

function renderStatus(): void {
  $("s-text").textContent = shownUrl(hint || page.link) || (page.loading ? t("loading", { host: hostOf(page.url) }) : "");
  progress.className = page.loading ? "" : "hide";
  progress.value = page.progress;
}

// 1.2 MB のような大きさ
function bytes(n: number): string {
  const units = ["B", "KB", "MB", "GB"];
  let unit = 0;
  while (n >= 1024 && unit < units.length - 1) {
    n /= 1024;
    unit++;
  }
  return `${unit < 2 ? Math.floor(n) : n.toFixed(1)} ${units[unit]}`;
}

function renderDownload(): void {
  const shown = page.download !== "";
  $("download").className = shown ? "" : "hide";
  if (!shown) return;
  const size = page.downloadSize;
  const amount = size > 0 ? `${bytes(page.downloaded)} / ${bytes(size)}` : bytes(page.downloaded);
  $("d-text").textContent = `${page.download}  ${amount}  ${bytes(page.downloadRate)}/s`;
  const bar = $("d-progress") as Progress;
  bar.className = size > 0 ? "" : "hide";
  bar.value = size > 0 ? Math.floor(page.downloaded * 100 / size) : 0;
}

function renderAll(): void {
  renderToolbar();
  renderBookmarks();
  renderStatus();
  renderDownload();
  renderFind();
  renderPasskey();
}

function renderFind(): void {
  if (!page.canFind && finding()) closeFind();
  $("found").textContent = page.found;
  const on = page.found !== "" && !page.found.startsWith("0/");
  tool("previous", on, on ? "up" : "up-off");
  tool("next", on, on ? "down" : "down-off");
}

// ---- 操作 ----
const finding = (): boolean => !$("findbar").className;

function openFind(): void {
  if (!page.canFind) return;
  $("findbar").className = "";
  query.focus();
  page.find(query.value);
}

function closeFind(): void {
  $("findbar").className = "hide";
  page.find("");
  page.focus();
}

function edit(command: string): void {
  page.focus();
  page.edit(command);
}

function go(url: string): void {
  page.navigate(url);
  page.focus();
}

function reloadOrStop(stop: boolean): void {
  if (stop) page.stop();
  else page.reload();
}

function toggleBookmark(): void {
  if (isHome() || !page.url) return;
  if (marked()) bookmarks = bookmarks.filter(b => b.url !== page.url);
  else bookmarks.push({ url: page.url, title: page.pageTitle || hostOf(page.url) });
  saveBookmarks();
  renderToolbar();
  renderBookmarks();
}

// ダイアログは折り返さないので、幅に収まらないサイト名は先頭を省く（本当のドメインは末尾にある）
function fitEnd(name: string): string {
  const context = document.createElement("canvas").getContext("2d")!;
  context.font = "12px sans-serif"; // ダイアログの字
  const room = Math.min(window.innerWidth - 64, 400);
  if (context.measureText(name).width <= room) return name;
  let start = 1;
  while (start < name.length && context.measureText(`…${name.slice(start)}`).width > room) start++;
  return `…${name.slice(start)}`;
}

async function setHome(): Promise<void> {
  const current = homeUrl();
  let field = current === HOME ? "" : current;
  let name = ""; // 欄に入れた今のページのサイト。長い URL は、欄に末尾しか見えない
  for (;;) {
    const answer = await kingy.dialog({ title: t("setHome"), text: name ? `${name}\n${t("homeUrl")}` : t("homeUrl"), field, buttons: [
      { label: "OK", value: "ok" },
      ...(site() ? [{ label: t("useCurrentPage"), value: "here" }] : []),
      { label: t("cancel"), value: "" },
    ] });
    if (!answer.button) return;
    field = answer.text.trim();
    name = "";
    if (answer.button === "here") { // 出している間にページが移れるので、入れる URL を見せてから決めてもらう
      name = fitEnd(siteName(site()));
      if (name) field = shownUrl(page.url);
      continue;
    }
    const url = homeFrom(typedUrl(field));
    if (url || !field) {
      if (!kingy.writeFile(HOME_FILE, url)) await kingy.dialog({ title: t("setHome"), text: t("settingsFailed"), icon: "warning", buttons: [{ label: "OK", value: "" }] });
      return;
    }
    await kingy.dialog({ title: t("setHome"), text: t("badUrl"), icon: "warning", buttons: [{ label: "OK", value: "" }] });
  }
}

function toggleBar(): void {
  barShown = !barShown;
  renderBookmarks();
}

// ---- サイトの設定 ----
const panel = $("panel");
const selects = Array.from(panel.querySelectorAll("k-select")) as Field[];
let panelSite = ""; // 開いているパネルのサイト
let opened = { name: "", rules: "" }; // パネルか一覧を開いたときの、ページのサイトと、文書を開くときに決まる設定

const loadSites = (): ReturnType<typeof parseSites> => parseSites(kingy.readFile(SITES) ?? "");

function renderSecure(): void {
  $("site-secure").textContent = panelSite === "file://" || page.loading ? "" : t(page.secure === "secure" ? "encrypted" : "notEncrypted");
}

function renderPanel(): void {
  const rules = loadSites().get(panelSite);
  $("site-name").textContent = siteName(panelSite);
  renderSecure();
  for (const select of selects) select.value = rules?.get(select.dataset.rule!) ?? "";
  ($("site-reset") as Button).disabled = !rules?.size;
  ($("site-clear") as Button).disabled = panelSite === "file://";
}

function remember(): void {
  const rules = loadSites().get(site());
  opened = { name: site(), rules: `${rules?.get("storage")} ${rules?.get("scripts")}` };
}

// 保存データの範囲と JavaScript は、文書を開くときに決まる。変えたら、閉じたときに読み込み直す
function applyRules(): void {
  const { name, rules } = opened;
  remember();
  if (name && name === opened.name && rules !== opened.rules) page.reload();
}

function openPanel(): void {
  if (!site()) return;
  closeMenu();
  panelSite = site();
  remember();
  renderPanel();
  const rect = $("site").getBoundingClientRect();
  panel.className = "open";
  panel.style.left = `${Math.max(0, Math.min(rect.left, window.innerWidth - panel.offsetWidth))}px`;
  panel.style.top = `${rect.bottom}px`;
  selects[0].focus();
}

function closePanel(): void {
  if (!panelSite) return;
  panel.className = "";
  panelSite = "";
  applyRules();
}

function togglePanel(): void {
  if (!panelSite) return openPanel();
  closePanel();
  page.focus();
}

// ほかのウィンドウが書いたものを消さないように、読み直してから書く
function changeSite(name: string, change: (rules: Map<string, string>) => void): void {
  const sites = loadSites();
  const rules = sites.get(name) ?? new Map<string, string>();
  change(rules);
  sites.set(name, rules);
  if (!kingy.writeFile(SITES, formatSites(sites))) void kingy.dialog({ text: t("settingsFailed"), icon: "warning", buttons: [{ label: "OK", value: "" }] });
}

for (const select of selects) {
  const name = select.dataset.rule!;
  select.addEventListener("change", () => {
    changeSite(panelSite, rules => { if (select.value) rules.set(name, select.value); else rules.delete(name); });
    renderPanel();
  });
}
$("site-reset").addEventListener("click", () => { changeSite(panelSite, rules => rules.clear()); renderPanel(); });
$("site-clear").addEventListener("click", async () => {
  const name = panelSite;
  const answer = await kingy.dialog({ text: t("clearConfirm", { site: page.site }), icon: "warning", buttons: [{ label: t("clear"), value: "clear" }, { label: t("cancel"), value: "" }] });
  if (answer.button !== "clear") return;
  remember();
  page.clearData(name);
});

// 設定を変えたサイトの一覧
const sitesList = $("sites-list") as HTMLElement & { selected: number };
let changed: [string, Map<string, string>][] = [];

function renderSites(): void {
  const old = changed[sitesList.selected]?.[0];
  changed = Array.from(loadSites()).filter(([, rules]) => rules.size > 0);
  sitesList.replaceChildren(...changed.map(([name]) => make("k-item", "", name === "file://" ? t("localFiles") : name)));
  sitesList.selected = Math.min(Math.max(changed.findIndex(([name]) => name === old), 0), changed.length - 1);
  renderRules();
}

function renderRules(): void {
  const rules = changed[sitesList.selected]?.[1];
  $("sites-rules").textContent = selects.filter(select => rules?.has(select.dataset.rule!)).map(select => {
    const option = Array.from(select.querySelectorAll("option")).find(o => o.getAttribute("value") === rules!.get(select.dataset.rule!));
    return `${t(select.dataset.rule!)} ${option?.textContent ?? ""}`;
  }).join("\n");
  ($("sites-reset") as Button).disabled = !rules;
}

const sitesOpen = (): boolean => $("sites").className === "veil open";

function openSites(): void {
  closePanel();
  remember();
  renderSites();
  $("sites").className = "veil open";
  sitesList.focus();
}

function closeSites(): void {
  if (!sitesOpen()) return;
  $("sites").className = "veil";
  page.focus();
  applyRules();
}

sitesList.addEventListener("change", renderRules);
$("sites-reset").addEventListener("click", () => { changeSite(changed[sitesList.selected][0], rules => rules.clear()); renderSites(); });
for (const id of ["sites-x", "sites-close"]) $(id).addEventListener("click", closeSites);
for (const e of Array.from(document.querySelectorAll("#panel [data-t], .veil [data-t]")) as HTMLElement[]) e.textContent = t(e.dataset.t!);

// ---- スマートフォンのパスキー ----
const CELL = 4; // QR コードの 1 マス
const QUIET = 4; // 周りに要る余白（マス）
const PASSKEY: Record<string, string> = { scan: "passkeyScan", connect: "passkeyConnect", confirm: "passkeyConfirm", unavailable: "passkeyUnavailable", failed: "passkeyFailed" };
let passkeyOpen = false;
let code = "";

function drawCode(): void {
  const canvas = $("passkey-code") as HTMLCanvasElement;
  canvas.className = page.passkey === "scan" ? "" : "hide";
  if (page.passkeyCode === code) return;
  code = page.passkeyCode;
  const rows = code.split("\n");
  canvas.width = canvas.height = (rows.length + QUIET * 2) * CELL;
  const context = canvas.getContext("2d")!;
  context.fillStyle = "#ffffff";
  context.fillRect(0, 0, canvas.width, canvas.height);
  context.fillStyle = "#000000";
  rows.forEach((row, y) => Array.from(row).forEach((cell, x) => {
    if (cell === "1") context.fillRect((x + QUIET) * CELL, (y + QUIET) * CELL, CELL, CELL);
  }));
}

function renderPasskey(): void {
  const open = page.passkey !== "";
  if (open) {
    $("passkey-site").textContent = page.passkeySite;
    $("passkey-text").textContent = t(PASSKEY[page.passkey]);
    drawCode();
  }
  if (open === passkeyOpen) return;
  passkeyOpen = open;
  if (open) {
    closeMenu();
    closePanel();
    closeSites();
  }
  $("passkey").className = open ? "veil open" : "veil";
  (open ? $("passkey-cancel") : page).focus();
}

for (const id of ["passkey-x", "passkey-cancel"]) $(id).addEventListener("click", () => page.cancelPasskey());

// ---- メニュー ----
const popup = $("popup");
let menuOpen = "";
let inField = false; // メニューを開く前に、アドレス欄か検索欄にいた

function closeMenu(): void {
  popup.className = "";
  menuOpen = "";
  for (const m of Array.from(document.querySelectorAll(".menu"))) m.className = "menu";
}

function showMenu(x: number, y: number, entries: MenuItem[], owner = ""): void {
  closeMenu();
  menuOpen = owner;
  const nodes = entries.map((entry: MenuItem): HTMLElement => {
    if (entry === "-") return make("div", "line");
    const item = make("div", `item${entry.off ? " off" : ""}${entry.on ? " on" : ""}`);
    if (entry.icon) item.append(icon(entry.icon));
    item.append(make("span", "t", entry.label));
    if (entry.key) item.append(make("kbd", "", entry.key));
    item.addEventListener("click", () => {
      if (entry.off) return;
      closeMenu();
      entry.run?.();
    });
    return item;
  });
  popup.replaceChildren(...nodes);
  popup.className = "open";
  popup.style.left = "0px";
  popup.style.top = "0px";
  const w = popup.offsetWidth;
  const h = popup.offsetHeight;
  popup.style.left = `${Math.max(0, Math.min(x, window.innerWidth - w))}px`;
  popup.style.top = `${Math.max(0, Math.min(y, window.innerHeight - h))}px`;
}

function menuItems(name: string): MenuItem[] {
  if (name === "file") {
    return [
      { label: t("newWindow"), key: "Ctrl+N", off: true },
      "-",
      { label: t("close"), key: "Ctrl+W", run: () => kingy.exit() },
    ];
  }
  if (name === "edit") {
    return [
      { label: t("cut"), key: "Ctrl+X", off: inField, run: () => edit("cut") },
      { label: t("copy"), key: "Ctrl+C", off: inField, run: () => edit("copy") },
      { label: t("paste"), key: "Ctrl+V", off: inField, run: () => edit("paste") },
      { label: t("selectAll"), key: "Ctrl+A", off: inField, run: () => edit("selectAll") },
      "-",
      { label: t("find"), key: "Ctrl+F", off: !page.canFind, run: openFind },
    ];
  }
  if (name === "view") {
    return [
      { label: t("bookmarkBar"), key: "Ctrl+Shift+B", on: barShown, run: toggleBar },
      "-",
      { label: page.loading ? t("stop") : t("reload"), key: page.loading ? "Esc" : "F5", run: reloadOrStop.bind(null, page.loading) },
      "-",
      { label: t("siteSettings"), key: "Ctrl+I", off: site() === "", run: openPanel },
      { label: `${t("changedSites")}...`, run: openSites },
    ];
  }
  if (name === "go") {
    const recent = page.history().filter(e => !e.current).slice(-10).reverse()
      .map((e): MenuItem => ({ label: e.url === HOME ? t("home") : e.title || shownUrl(e.url), icon: "globe", run: () => go(e.url) }));
    return [
      { label: t("back"), key: "Alt+←", off: !page.canGoBack, run: () => page.back() },
      { label: t("forward"), key: "Alt+→", off: !page.canGoForward, run: () => page.forward() },
      { label: t("home"), key: "Alt+Home", run: () => go(homeUrl()) },
      { label: `${t("setHome")}...`, run: () => void setHome() },
      ...(recent.length ? ["-" as MenuItem, ...recent] : []),
    ];
  }
  return [
    { label: marked() ? t("removeBookmark") : t("addBookmark"), key: "Ctrl+D", off: isHome(), run: toggleBookmark },
    ...(bookmarks.length ? ["-" as MenuItem] : []),
    ...bookmarks.map((b): MenuItem => ({ label: b.title, icon: "globe", run: () => go(b.url) })),
  ];
}

const menubar = $("menubar");
for (const name of ["file", "edit", "view", "go", "bookmarksMenu"]) {
  const menu = make("div", "menu", t(name));
  const open = (): void => {
    const rect = menu.getBoundingClientRect();
    showMenu(rect.left, rect.bottom, menuItems(name), name);
    menu.className = "menu open";
  };
  menu.addEventListener("mousedown", (e: MouseEvent) => {
    e.stopPropagation();
    if (menuOpen === name) return closeMenu();
    inField = document.activeElement === urlField || document.activeElement === query;
    open();
  });
  menu.addEventListener("mouseover", () => {
    if (menuOpen && menuOpen !== name) open();
  });
  menubar.append(menu);
}

// ---- 入力 ----
$("back").addEventListener("click", () => page.back());
$("forward").addEventListener("click", () => page.forward());
let stopping = false; // 押したときの絵。押すとパネルが閉じて、読み込みが始まることがある
$("reload").addEventListener("mousedown", () => stopping = page.loading);
$("reload").addEventListener("click", () => reloadOrStop(stopping));
$("home").addEventListener("click", () => go(homeUrl()));
$("star").addEventListener("click", toggleBookmark);
for (const [id, label] of [["site", "siteSettings"], ["blocked", "popupBlocked"]]) {
  $(id).addEventListener("click", togglePanel);
  $(id).setAttribute("title", t(label));
}
$("d-cancel").addEventListener("click", () => page.cancelDownload());
$("previous").addEventListener("click", () => page.findPrevious(query.value));
$("next").addEventListener("click", () => page.findNext(query.value));
$("find-close").addEventListener("click", closeFind);
query.addEventListener("input", () => page.find(query.value));
for (const id of ["back", "forward", "home", "previous", "next"]) $(id).setAttribute("title", t(id));
$("find-close").setAttribute("title", t("close"));
$("d-cancel").setAttribute("title", t("cancelDownload"));
urlField.addEventListener("submit", () => go(toUrl(urlField.value)));

page.addEventListener("change", renderAll);
page.addEventListener("linkhover", renderStatus);
page.addEventListener("change", () => {
  if (panelSite && site() !== panelSite) closePanel();
  else renderSecure();
});
page.addEventListener("focus", () => { closeMenu(); closePanel(); closeSites(); });
page.addEventListener("crash", async () => {
  const answer = await kingy.dialog({ text: t("crashed"), icon: "warning", buttons: [{ label: t("reload"), value: "reload" }, { label: t("cancel"), value: "" }] });
  if (answer.button === "reload") page.reload();
});

document.addEventListener("mousedown", (e: MouseEvent) => {
  const target = e.target as Node;
  if (!popup.contains(target)) closeMenu();
  if (target === $("sites")) closeSites();
  if (![panel, $("site"), $("blocked")].some(part => part.contains(target))) closePanel();
});

document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (passkeyOpen) {
    if (e.key === "Escape") page.cancelPasskey();
    return;
  }
  if (sitesOpen()) {
    if (e.key === "Escape") closeSites();
    return;
  }
  const key = e.key.toLowerCase();
  const done = (): void => e.preventDefault();
  if (e.ctrlKey) {
    if (key === "w") kingy.exit();
    else if (key === "l") urlField.focus();
    else if (key === "f") openFind();
    else if (key === "i") togglePanel();
    else if (key === "d") toggleBookmark();
    else if (key === "b" && e.shiftKey) toggleBar();
    else return;
    return done();
  }
  if (e.altKey) {
    if (e.key === "ArrowLeft") page.back();
    else if (e.key === "ArrowRight") page.forward();
    else if (e.key === "Home") go(homeUrl());
    else return;
    return done();
  }
  if (e.key === "Escape") {
    if (popup.className) return closeMenu();
    if (panelSite) return closePanel(), page.focus();
    if (finding()) return closeFind();
    if (page.loading) return page.stop();
    return;
  }
  if (e.key === "Enter" && document.activeElement === query || e.key === "F3" && query.value && page.canFind) {
    $("findbar").className = "";
    if (e.shiftKey) page.findPrevious(query.value);
    else page.findNext(query.value);
    return done();
  }
  if (e.key === "F5") return done(), page.reload();
  if (e.key === "Backspace" && document.activeElement === page) return done(), page.back();
});

renderAll();
page.src = kingy.argument ? argumentUrl(kingy.argument) : homeUrl();
page.focus();

// ほかのアプリ（AI のコネクタなど）がブックマークを変えたら映す
let revision = kingy.revision();
setInterval(() => {
  const now = kingy.revision();
  if (now === revision) return;
  revision = now;
  const next = loadBookmarks();
  if (JSON.stringify(next) === JSON.stringify(bookmarks)) return;
  bookmarks = next;
  renderAll();
}, 1000);
