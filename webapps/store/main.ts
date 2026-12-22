// kingy-apps のカタログを見せて、アプリを入れる。入れる処理と確認はインストーラーと同じ（kingy.unpack）
import { type App, CATALOG, older, parseCatalog, PUBLIC_KEY, SIGNATURE } from "./catalog.ts";
import { DIR, packagePath } from "./files.ts";
import { verify } from "./signature.ts";

type Vars = Record<string, string | number>;
interface Field extends HTMLElement { value: string }
interface Button extends HTMLElement { disabled: boolean }
interface Progress extends HTMLElement { value: number; max: number }

declare const kingy: {
  language: string;
  t(key: string, vars?: Vars): string;
  readFile(path: string): string | null;
  readBytes(path: string): Uint8Array | null;
  writeFile(path: string, text: string): boolean;
  createDir(path: string): boolean;
  readDir(path: string): { name: string; dir: boolean }[] | null;
  remove(path: string): boolean;
  size(path: string): number | null;
  system(): { version: string; storage: { used: number; total: number } | null };
  call(name: string, request: unknown): string | null;
  packageInfo(path: string): { name: string; need: number; free: number | null } | null;
  unpack(path: string, onProgress: (done: number, total: number) => void): Promise<string | null>;
  launch(app: string, argument: string): boolean;
  dialog(options: { text: string; icon?: string; buttons: { label: string; value: number }[] }): Promise<unknown>;
};

const t = (key: string, vars?: Vars): string => kingy.t(key, vars);
const text = (texts: { en: string; ja: string }): string => (kingy.language === "ja" ? texts.ja : texts.en);
const TIMEOUT_MS = 15000;

function $(id: string): HTMLElement {
  return document.getElementById(id) as HTMLElement;
}

function make(tag: string, props: Record<string, string>, ...children: (Node | string)[]): HTMLElement {
  const e = document.createElement(tag);
  for (const [name, value] of Object.entries(props)) e.setAttribute(name, value);
  e.append(...children);
  return e;
}

// ---- 入れたアプリの記録 ----
// .kpkg にはビルド番号が入らないので、ここで覚える。ほかの方法で入れ直されたら apps/ の大きさが変わるので、記録を使わない
const INSTALLED = `${DIR}/installed.json`;
type Records = Record<string, { build: number; size: number }>;

function loadRecords(): Records {
  try {
    const value = JSON.parse(kingy.readFile(INSTALLED) ?? "{}");
    return typeof value === "object" && value !== null ? value : {};
  } catch {
    return {};
  }
}

// 入っているビルド番号。入っていなければ null、わからなければ 0
function installedBuild(id: string): number | null {
  const size = kingy.size(`apps/${id}`);
  if (size === null) return null;
  const record = loadRecords()[id];
  return record?.size === size ? record.build : 0;
}

function record(app: App): boolean {
  const records = loadRecords();
  records[app.id] = { build: app.build, size: kingy.size(`apps/${app.id}`) ?? 0 };
  return kingy.writeFile(INSTALLED, JSON.stringify(records));
}

// ---- 状態 ----
type State = "none" | "update" | "installed";
interface Job { app: App; step: "downloading" | "installing"; done: number; total: number; cancelled: boolean }

const HEADER_FORMAT = 4; // アプリのファイルで、形式の番号がある位置（crates/package）
const packageFormat = kingy.readBytes("apps/store")?.[HEADER_FORMAT];
const version = kingy.system().version;

let apps: App[] = [];
let states = new Map<string, State>();
let selected = "";
let job: Job | null = null;

function supported(app: App): boolean {
  return (packageFormat === undefined || app.package.format === packageFormat) && (version === "" || !older(version, app.minKingy));
}

function stateOf(app: App): State {
  const build = installedBuild(app.id);
  return build === null ? "none" : build < app.build && supported(app) ? "update" : "installed";
}

function refreshStates(): void {
  states = new Map(apps.map(app => [app.id, stateOf(app)]));
}

function shownApps(): App[] {
  const filter = ($("filter") as Field).value || "all";
  const query = ($("query") as Field).value.trim().toLowerCase();
  return apps.filter(app => {
    const state = states.get(app.id);
    if (filter === "update" ? state !== "update" : filter === "installed" ? state === "none" : filter !== "all" && app.category !== filter) return false;
    return [app.id, app.name.en, app.name.ja, app.description.en, app.description.ja].some(s => s.toLowerCase().includes(query));
  });
}

// ---- 描く ----
function size(bytes: number): string {
  return bytes < 1024 * 1024 ? `${Math.ceil(bytes / 1024)} KB` : `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

function image(src: string, attributes: Record<string, string>): HTMLElement {
  return make("img", { src, alt: "", ...attributes });
}

function subtitle(app: App): string {
  if (job?.app === app) return t(job.step);
  const state = states.get(app.id);
  return state === "none" ? t(app.category) : t(state === "update" ? "updatable" : "installed");
}

function renderList(): void {
  const shown = shownApps();
  if (!shown.some(app => app.id === selected)) selected = shown[0]?.id ?? "";
  $("list").replaceChildren(...shown.map(app => {
    const row = make("div", { class: app.id === selected ? "app on" : "app", "data-id": app.id },
      image(app.icon, { width: "32", height: "32" }),
      make("div", { class: "about" }, make("div", {}, text(app.name)), make("div", { class: "sub" }, subtitle(app))));
    row.addEventListener("mousedown", () => select(app.id));
    return row;
  }));
  if (shown.length === 0) $("list").append(make("div", { class: "empty" }, t("none")));
  const updates = [...states.values()].filter(state => state === "update").length;
  $("count").textContent = t("count", { count: shown.length });
  $("updates").textContent = updates > 0 ? t("updateCount", { count: updates }) : "";
}

function renderDetail(): void {
  const app = apps.find(app => app.id === selected);
  const focused = $("detail").contains(document.activeElement);
  $("detail").replaceChildren();
  if (app === undefined) return;
  const state = states.get(app.id) as State;
  const busy = job?.app === app ? job : null;
  const row = (label: string, value: string): HTMLElement => make("div", { class: "row" }, make("label", {}, t(label)), make("span", {}, value));

  const button = (id: string, label: string, disabled: boolean, run: () => void): Button => {
    const e = make("k-button", { id }, t(label)) as Button;
    e.disabled = disabled;
    e.addEventListener("click", run);
    return e;
  };
  const head = make("div", { id: "head" }, image(app.icon, { width: "32", height: "32" }), make("div", { class: "about" }, make("div", { id: "name" }, text(app.name)), make("div", { class: "sub" }, t(app.category))));
  if (busy !== null) {
    head.append(button("action", "cancel", busy.step === "installing" || busy.cancelled, () => {
      busy.cancelled = true;
      renderDetail();
    }));
  } else {
    if (state !== "installed") head.append(button("action", state === "update" ? "update" : "install", job !== null || !supported(app), () => void install(app)));
    if (state !== "none") head.append(button("open", "open", false, () => open(app)));
  }
  $("detail").append(head);
  if (busy !== null) {
    $("detail").append(make("div", { id: "progress-row" }, make("k-progress", { id: "progress" }), make("span", { id: "done" })));
    renderProgress();
  }
  if (!supported(app)) $("detail").append(make("div", { id: "unsupported" }, t("unsupported")));
  $("detail").append(
    make("div", { id: "description" }, text(app.description)),
    row("version", app.version),
    row("size", size(app.package.size)),
    row("permissions", app.permissions.map(p => t(p)).join(t("separator")) || t("noPermissions")),
    ...app.screenshots.map(src => image(src, { class: "shot" })),
  );
  if (focused) ($("detail").querySelector("k-button") as HTMLElement | null)?.focus(); // 作り直してもボタンに残す
}

function renderProgress(): void {
  if (job === null || job.app.id !== selected) return;
  const bar = $("progress") as Progress;
  bar.max = job.total;
  bar.value = job.done;
  $("done").textContent = `${size(job.done)} / ${size(job.total)}`;
}

function render(): void {
  renderList();
  renderDetail();
}

function select(id: string): void {
  if (id === selected) return;
  selected = id;
  for (const row of Array.from($("list").children) as HTMLElement[]) row.className = row.dataset.id === id ? "app on" : "app";
  renderDetail();
}

// 一覧の代わりに出す。reason がなければ一覧を出す
function notice(reason: string | null): void {
  $("body").hidden = reason !== null;
  $("notice").hidden = reason === null;
  if (reason !== null) $("notice-text").textContent = t(reason);
}

// ---- カタログ ----
let loading = false;

// 署名を確かめたカタログ。だめなら理由（strings のキー）
async function fetchCatalog(): Promise<ReturnType<typeof parseCatalog> | "offline" | "signature"> {
  let files: Response[];
  let catalog: Uint8Array;
  let signature: Uint8Array;
  try {
    files = await Promise.all([CATALOG, SIGNATURE].map(url => fetch(url, { cache: "no-cache", signal: AbortSignal.timeout(TIMEOUT_MS) })));
    [catalog, signature] = await Promise.all(files.map(async file => new Uint8Array(await file.arrayBuffer())));
  } catch {
    return "offline";
  }
  if (!files[0].ok) return "offline";
  const key = Uint8Array.from(PUBLIC_KEY.match(/../g) ?? [], hex => parseInt(hex, 16));
  if (!files[1].ok || !await verify(key, catalog, signature)) return "signature";
  return parseCatalog(new TextDecoder().decode(catalog));
}

async function load(): Promise<void> {
  if (loading || job !== null) return;
  loading = true;
  $("count").textContent = t("loading");
  $("updates").textContent = "";
  const result = await fetchCatalog();
  loading = false;
  if (typeof result === "string") {
    apps = [];
    $("count").textContent = "";
    notice(result);
    return;
  }
  apps = result.sort((a, b) => text(a.name).localeCompare(text(b.name)));
  notice(null);
  refreshStates();
  render();
}

// ---- 入れる ----
class Failure extends Error {
  reason: string;
  vars?: Vars;
  constructor(reason: string, vars?: Vars) {
    super(reason);
    this.reason = reason;
    this.vars = vars;
  }
}

const pause = (): Promise<void> => new Promise(done => setTimeout(done, 20));

// コネクタの返事。"error: 理由" なら例外
function call(connector: string, request: unknown, fallback: string): string {
  const reply = kingy.call(`store.${connector}`, request);
  if (reply !== null && !reply.startsWith("error: ")) return reply;
  const reason = reply?.slice("error: ".length) ?? "";
  throw new Failure(["download", "verify", "memory", "read", "write"].includes(reason) ? reason : fallback);
}

function needSpace(need: number, free: number | null | undefined): void {
  if (free !== null && free !== undefined && free < need) throw new Failure("space", { size: size(need - free) });
}

// 終わったら null、やめたら "cancelled"
async function run(job: Job): Promise<string | null> {
  const { app } = job;
  const storage = kingy.system().storage;
  // .kpkg と、入れたアプリの分
  needSpace(app.package.size * 2, storage && (storage.total - storage.used) * 1024);
  const { url, sha256 } = app.package;
  let parts = 0;
  while (job.done < job.total) {
    await pause(); // 進み具合を描き、キャンセルを受ける
    if (job.cancelled) return "cancelled";
    job.done += Number(call("download", { id: app.id, url, size: job.total, part: parts, from: job.done }, "download"));
    parts++;
    renderProgress();
  }
  job.step = "installing";
  render();
  await pause();
  call("join", { id: app.id, parts, size: job.total, sha256 }, "verify");

  const path = packagePath(app.id);
  const info = kingy.packageInfo(path);
  if (info === null || info.name !== app.id) throw new Failure("package");
  needSpace(info.need, info.free);
  const reason = await kingy.unpack(path, (done, total) => {
    [job.done, job.total] = [done, total];
    renderProgress();
  });
  if (reason === "cancelled") return reason;
  if (reason !== null) throw new Failure(reason);
  if (!record(app)) throw new Failure("write");
  return null;
}

async function install(app: App): Promise<void> {
  if (job !== null) return;
  job = { app, step: "downloading", done: 0, total: app.package.size, cancelled: false };
  render();
  let failure: Failure | null = null;
  try {
    await run(job);
  } catch (e) {
    if (!(e instanceof Failure)) throw e;
    failure = e;
  } finally {
    clean();
    job = null;
    refreshStates();
    render();
  }
  if (failure !== null) await fail(failure.reason, failure.vars);
}

// 途中のファイルを消す（前に途中で閉じたときのものも）
function clean(): void {
  for (const { name, dir } of kingy.readDir(DIR) ?? []) {
    if (!dir && /\.(part|kpkg)$/.test(name)) kingy.remove(`${DIR}/${name}`);
  }
}

async function fail(reason: string, vars?: Vars): Promise<void> {
  await kingy.dialog({ text: t(reason, vars), icon: "warning", buttons: [{ label: t("ok"), value: 0 }] });
}

function open(app: App): void {
  if (!kingy.launch(app.id, "")) void fail("launch");
}

// ---- 操作 ----
document.title = t("title");
for (const e of Array.from(document.querySelectorAll("[data-t]")) as HTMLElement[]) e.textContent = t(e.dataset.t as string);
$("retry").textContent = t("reload");
$("reload").setAttribute("title", t("reload"));
$("filter").addEventListener("change", render);
$("query").addEventListener("input", render);
$("retry").addEventListener("click", () => void load());
$("reload").addEventListener("click", () => void load());
document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.key === "F5") void load();
  if (document.activeElement === $("filter")) return; // 上下キーは選択肢を選ぶ
  const shown = shownApps();
  const at = shown.findIndex(app => app.id === selected);
  const next = { ArrowUp: at - 1, ArrowDown: at + 1 }[e.key];
  if (next === undefined || shown[next] === undefined) return;
  e.preventDefault();
  select(shown[next].id);
  $("list").children[next].scrollIntoView({ block: "nearest" });
});
window.addEventListener("focus", () => {
  // ほかのアプリで入れたり消したりしたもの
  if (job !== null || apps.length === 0) return;
  const before = JSON.stringify([...states]);
  refreshStates();
  if (JSON.stringify([...states]) !== before) render();
});

clean();
void load();
