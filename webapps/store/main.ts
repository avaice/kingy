// kingy-apps のカタログを見せて、アプリを入れる。入れる処理と確認はインストーラーと同じ（kingy.unpack）
import { type App, CATALOG, older, parseCatalog, PUBLIC_KEY, SIGNATURE } from "./catalog.ts";
import { DIR, newRun, packagePath, runOf } from "./files.ts";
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
  system(): { arch: string; version: string; storage: { used: number; total: number } | null };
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
function installedBuild(id: string, records: Records): number | null {
  const size = kingy.size(`apps/${id}`);
  if (size === null) return null;
  const record = records[id];
  return record?.size === size ? record.build : 0;
}

function record(app: App): boolean {
  const records = loadRecords();
  records[app.id] = { build: app.build, size: kingy.size(`apps/${app.id}`) ?? 0 };
  return kingy.writeFile(INSTALLED, JSON.stringify(records));
}

// ---- 状態 ----
type State = "none" | "update" | "installed";
interface Job { app: App; run: string; step: "downloading" | "installing"; done: number; total: number; cancelled: boolean }

const HEADER_FORMAT = 4; // アプリのファイルで、形式の番号がある位置（crates/package）
const packageFormat = kingy.readBytes("apps/store")?.[HEADER_FORMAT];
const { arch, version } = kingy.system();

let apps: App[] = [];
let builds = new Map<string, number | null>(); // installedBuild
let states = new Map<string, State>();
let selected = "";
let job: Job | null = null;

function supported(app: App): boolean {
  return (packageFormat === undefined || app.package.format === packageFormat) && (version === "" || !older(version, app.minKingy));
}

function stateOf(app: App): State {
  const build = builds.get(app.id) ?? null;
  return build === null ? "none" : build < app.build && supported(app) ? "update" : "installed";
}

function refreshStates(): void {
  const records = loadRecords();
  builds = new Map(apps.map(app => [app.id, installedBuild(app.id, records)]));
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

let rows = new Map<string, HTMLElement>(); // 一覧の行。絞り込みでは隠すだけで、作り直さない
const empty = make("div", { class: "empty" }, t("none"));

function makeRows(): void {
  rows = new Map(apps.map(app => {
    const row = make("div", { class: "app", "data-id": app.id },
      image(app.icon, { width: "32", height: "32" }),
      make("div", { class: "about" }, make("div", {}, text(app.name)), make("div", { class: "sub" })));
    row.addEventListener("mousedown", () => select(app.id));
    return [app.id, row];
  }));
  $("list").replaceChildren(...rows.values(), empty);
}

function renderSelected(): void {
  for (const [id, row] of rows) row.className = id === selected ? "app on" : "app";
}

function renderList(): void {
  const shown = new Set(shownApps().map(app => app.id));
  if (!shown.has(selected)) selected = [...shown][0] ?? "";
  for (const app of apps) {
    const row = rows.get(app.id) as HTMLElement;
    row.hidden = !shown.has(app.id);
    (row.querySelector(".sub") as HTMLElement).textContent = subtitle(app);
  }
  empty.hidden = shown.size > 0;
  renderSelected();
  renderStatus();
}

function renderStatus(): void {
  const listed = !loading && !$("body").hidden;
  const updates = [...states.values()].filter(state => state === "update").length;
  $("count").textContent = loading ? t("loading") : listed ? t("count", { count: [...rows.values()].filter(row => !row.hidden).length }) : "";
  $("updates").textContent = listed && updates > 0 ? t("updateCount", { count: updates }) : "";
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
  if (!supported(app)) {
    const build = builds.get(app.id) ?? null;
    $("detail").append(make("div", { id: "unsupported" }, t(build !== null && build < app.build ? "updateUnsupported" : "unsupported")));
  }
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

function filterList(): void {
  if (rows.size === 0) return;
  const before = selected;
  renderList();
  if (selected !== before) renderDetail();
}

function select(id: string): void {
  if (id === selected) return;
  selected = id;
  renderSelected();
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
  return parseCatalog(new TextDecoder().decode(catalog), arch);
}

async function load(): Promise<void> {
  if (loading || job !== null) return;
  loading = true;
  renderStatus();
  try {
    const result = await fetchCatalog();
    if (job !== null) return; // 待つ間に入れ始めたら、今の一覧のまま続ける
    apps = typeof result === "string" ? [] : result.sort((a, b) => text(a.name).localeCompare(text(b.name)));
    notice(typeof result === "string" ? result : null);
    refreshStates();
    makeRows();
  } finally {
    loading = false;
    renderStatus();
  }
  if (!$("body").hidden) render();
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

const DAY_MS = 24 * 60 * 60 * 1000;

const RETRY_MS = [1000, 2000, 4000, 8000, 16000]; // 受け取れなかったときに、次に頼むまで待つ時間

const pause = (ms = 20): Promise<void> => new Promise(done => setTimeout(done, ms));

// コネクタの返事。"error: 理由" なら例外
function call(connector: string, request: unknown, fallback: string): string {
  const reply = kingy.call(`store.${connector}`, request);
  if (reply !== null && !reply.startsWith("error: ")) return reply;
  const reason = reply?.slice("error: ".length) ?? "";
  throw new Failure(["download", "verify", "read", "write"].includes(reason) ? reason : fallback);
}

function needSpace(need: number, free: number | null | undefined): void {
  if (free !== null && free !== undefined && free < need) throw new Failure("space", { size: size(need - free) });
}

// job.done から受け取った量。通信の失敗なら、もう一度頼む
async function download(job: Job): Promise<number> {
  const request = { id: job.app.id, run: job.run, url: job.app.package.url, size: job.total, from: job.done };
  for (const wait of [...RETRY_MS, null]) {
    try {
      return Number(call("download", request, "download"));
    } catch (e) {
      if (!(e instanceof Failure) || e.reason !== "download" || wait === null) throw e;
      for (let left = wait; left > 0 && !job.cancelled; left -= 200) await pause(200);
      if (job.cancelled) return 0;
    }
  }
  return 0;
}

// 終わったら null、やめたら "cancelled"
async function run(job: Job): Promise<string | null> {
  const { app } = job;
  const storage = kingy.system().storage;
  // .kpkg と、入れたアプリの分
  needSpace(app.package.size * 2, storage && (storage.total - storage.used) * 1024);
  const { chunk, chunks } = app.package;
  let verified = 0;
  while (job.done < job.total) {
    await pause(); // 進み具合を描き、キャンセルを受ける
    if (job.cancelled) return "cancelled";
    job.done += await download(job);
    renderProgress();
    for (; verified < chunks.length && Math.min((verified + 1) * chunk, job.total) <= job.done; verified++) {
      const from = verified * chunk;
      call("verify", { id: app.id, run: job.run, from, length: Math.min(chunk, job.total - from), sha256: chunks[verified] }, "verify");
    }
  }
  job.step = "installing";
  render();
  await pause();

  const path = packagePath(app.id, job.run);
  const info = kingy.packageInfo(path);
  if (info === null || info.name !== app.id) throw new Failure("package");
  needSpace(info.need, info.free);
  const reason = await kingy.unpack(path, (done, total) => {
    [job.done, job.total] = [done, total];
    renderProgress();
  });
  if (reason === "cancelled") return reason;
  if (reason === "space") {
    const now = kingy.packageInfo(path) ?? info;
    throw new Failure("space", { size: size(Math.max(now.need - (now.free ?? now.need), 0)) });
  }
  if (reason !== null) throw new Failure(reason);
  if (!record(app)) throw new Failure("write");
  return null;
}

async function install(app: App): Promise<void> {
  if (job !== null) return;
  job = { app, run: newRun(), step: "downloading", done: 0, total: app.package.size, cancelled: false };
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

// 今のインストールの途中のファイルを消す。ほかのものは、別のストアが使っているかもしれないので、1 日たつまで消さない
function clean(): void {
  for (const { name } of kingy.readDir(DIR) ?? []) {
    const run = runOf(name);
    if (run !== null && (run === job?.run || Math.abs(Date.now() - parseInt(run, 10)) > DAY_MS)) kingy.remove(`${DIR}/${name}`);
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
$("filter").addEventListener("change", filterList);
$("query").addEventListener("input", filterList);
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
  rows.get(shown[next].id)?.scrollIntoView({ block: "nearest" });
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
