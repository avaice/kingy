import { Cancelled, Canceller, HttpError, type Address } from "./http.ts";
import { fits, imageBook, loadImage, pdfBook, textBook, type Book, type Paper } from "./pages.ts";
import { IppError, abilities, cancelJob, follow, parseAddress, printPages, printPdf, printerReasons, showAddress, type Abilities, type Job, type Media, type Printer, type Settings, type Typed } from "./printer.ts";
import type { Side } from "./raster.ts";

type Vars = Record<string, string | number>;
interface Control extends HTMLElement { value: string; disabled: boolean; checked: boolean }
interface List extends HTMLElement { selected: number }
interface Entry { name: string; dir: boolean }
interface Service { name: string; address: string; port: number; text: Record<string, string> }
interface Choice { label: string; value: string }

declare const kingy: {
  t(key: string, vars?: Vars): string;
  language: string;
  argument: string | null;
  readFile(path: string): string | null;
  readBytes(path: string): Uint8Array | null;
  drives(): { path: string; label: string }[];
  writeFile(path: string, text: string): boolean;
  readDir(path: string): Entry[] | null;
  createDir(path: string): boolean;
  dialog(options: { text: string; icon?: string; field?: string; buttons: Choice[] }): Promise<{ button: string; text: string }>;
  pdf: {
    open(path: string, password?: string): "read" | "password" | "unsupported" | "format" | null;
    pages(): { width: number; height: number }[] | null;
  };
  findServices(type: string): Promise<Service[] | null>;
  exit(): void;
};

// 開いたファイル。count は、用紙によって変わるとき null
type Source =
  | { kind: "pdf"; path: string; locked: boolean; count: number }
  | { kind: "image"; path: string; image: HTMLImageElement; count: number }
  | { kind: "text"; path: string; text: string; count: null };

const WIDTH = 440;
const HEIGHT = 340;
const HOME = "appdata/print";
const SAVED = `${HOME}/printers.json`;
const IMAGES = ["png", "jpg", "jpeg", "gif", "webp", "svg"];
const TROUBLES = ["media-empty", "media-needed", "media-jam", "marker-supply-empty", "toner-empty", "cover-open", "door-open", "input-tray-missing", "output-area-full", "paused", "shutdown", "offline"];
const POLL_MS = 2000;
const SENDING_POLL_MS = 5000;
const RETRY_MS = 5000; // つながらないプリンターに、つなぎ直すまでの時間
const MAX_COPIES = 99;
const PENDING = 3;
const HELD = 4;
const CANCELED = 7;
const ABORTED = 8;
const COMPLETED = 9;
const STOPPED = 5; // プリンターの状態
const BUSY = 4;
const NOT_ACCEPTING = 0x506;
const OCCUPIED = 0x507;

const t = (key: string, vars?: Vars): string => kingy.t(key, vars);
const $ = (id: string): Control => document.getElementById(id) as Control;
const baseName = (path: string): string => path.slice(path.lastIndexOf("/") + 1);
// ダイアログの幅に収める
const short = (name: string): string => {
  const line = name.replace(/\s+/g, " ");
  return line.length > 28 ? `${line.slice(0, 17)}…${line.slice(-10)}` : line;
};
const parent = (path: string): string => path.slice(0, Math.max(0, path.lastIndexOf("/")));
const join = (dir: string, name: string): string => (dir === "" ? name : `${dir}/${name}`);

let printers: Printer[] = [];
let current: Printer | null = null;
let able: Abilities | null = null;
let source: Source | null = null;
let asked = 0; // 最後に状態を聞いた番号。古い返事を捨てる
let working: { canceller: Canceller; job: number; stopping: boolean; stopped: boolean } | null = null;

// ---- 表示 ----
async function message(text: string): Promise<void> {
  await kingy.dialog({ text, icon: "warning", buttons: [{ label: t("ok"), value: "" }] });
}

function reasonOf(error: unknown): string {
  if (error instanceof HttpError) return t(error.status === 401 || error.status === 403 ? "locked" : "http");
  if (error instanceof IppError) return t(error.status === NOT_ACCEPTING ? "notAccepting" : error.status === OCCUPIED ? "busy" : "refused");
  const key = error instanceof Error ? error.message : "";
  return t(["address", "connection", "certificate", "tls", "read", "unsupported", "noGray", "badPages"].includes(key) ? key : "failed");
}

// 印刷を止めている理由。知らないものと、注意だけのものは出さない
function trouble(reasons: string[]): string | null {
  const found = reasons.map(reason => reason.replace(/-error$/, "")).find(reason => TROUBLES.includes(reason));
  return found === undefined ? null : t(found);
}

function setState(text: string, error = false): void {
  $("state").textContent = text;
  $("state").classList.toggle("error", error);
}

function options(id: string, items: [string, string][], chosen: string): void {
  $(id).replaceChildren(...items.map(([value, label]) => {
    const option = document.createElement("option");
    option.setAttribute("value", value);
    option.textContent = label;
    return option;
  }));
  $(id).value = items.some(([value]) => value === chosen) ? chosen : items[0]?.[0] ?? "";
}

function mediaLabel(media: Media): string {
  if (t(media.name) !== media.name) return t(media.name);
  const known = /^(?:iso|jis)_([ab]\d+)_/.exec(media.name);
  const size = [media.width, media.height].map(value => Math.round(value / 100)).join(" × ");
  if (!known) return `${size} mm`;
  return media.name.startsWith("jis") ? `${known[1].toUpperCase()} (JIS)` : `${known[1].toUpperCase()}${known[1][0] === "b" ? " (ISO)" : ""}`;
}

function renderPrinters(): void {
  options("printer", printers.length === 0 ? [["", t("none")]] : printers.map((p, i) => [String(i), p.name]), String(current === null ? 0 : printers.indexOf(current)));
}

// keep なら、選んだものを残す
function renderAbilities(keep: boolean): void {
  options("media", (able?.media ?? []).map(m => [m.name, mediaLabel(m)]), keep ? $("media").value : able?.defaultMedia ?? "");
  options("color", [...(able?.color ? [["color", t("colorOn")] as [string, string]] : []), ["gray", t("colorOff")]], keep ? $("color").value : "color");
  options("sides", (able?.sides ?? ["one-sided"]).map(side => [side, t(side)]), keep ? $("sides").value : "one-sided");
}

function render(): void {
  const busy = working !== null;
  const ready = !busy && able !== null;
  $("file").textContent = source === null ? "" : baseName(source.path);
  $("count").textContent = source?.count == null ? "" : t("pageCount", { n: source.count });
  $("browse").disabled = $("add").disabled = busy;
  $("printer").disabled = $("remove").disabled = busy || printers.length === 0;
  for (const id of ["media", "color", "sides", "copies", "all", "some"]) $(id).disabled = !ready;
  $("range").disabled = !ready || !$("some").checked;
  $("primary").textContent = t("print");
  $("primary").disabled = !ready || source === null;
  $("secondary").textContent = t(busy ? "stop" : "close");
  $("secondary").disabled = working?.stopping ?? false;
}

// ---- プリンター ----
function load(): Printer[] {
  try {
    const list = JSON.parse(kingy.readFile(SAVED) ?? "[]");
    const right = (p: Printer): boolean => [p?.name, p?.host, p?.path, p?.certificate].every(v => typeof v === "string") && typeof p.port === "number" && typeof p.tls === "boolean";
    return Array.isArray(list) ? list.filter(right) : [];
  } catch {
    return [];
  }
}

function save(): void {
  const made = kingy.readDir(HOME) !== null || kingy.createDir(HOME);
  if (!made || !kingy.writeFile(SAVED, JSON.stringify(printers))) void message(t("saveFailed"));
}

const certificateOf = (error: unknown): string | null => (error as { certificate?: string } | null)?.certificate ?? null;

// 暗号化してつなげれば、そうする。証明書は、ふつう自分で署名したものなので、最初に見たものを覚える
// secure（ipps:// などを付けて入力した）か、証明書を受け取った後なら、暗号化しない接続には切り替えない
async function meet({ host, port, path, secure }: Typed): Promise<{ to: Address; able: Abilities }> {
  let to: Address = { host, port, path, tls: true, certificate: "" };
  for (;;) {
    try {
      return { to, able: await abilities(to) };
    } catch (error) {
      const hash = certificateOf(error);
      if (to.tls && to.certificate === "" && hash !== null) to = { ...to, certificate: hash };
      else if (to.tls && !secure && to.certificate === "" && error instanceof Error && ["tls", "connection"].includes(error.message)) to = { ...to, tls: false, certificate: "" };
      else throw error;
    }
  }
}

// 覚えた証明書と違えば、つないでよいか聞く。断られたら false
async function trust(printer: Printer, error: unknown): Promise<boolean> {
  const hash = certificateOf(error);
  if (hash === null || hash === printer.certificate) return false;
  const answer = await kingy.dialog({
    text: t("certificateChanged", { name: short(printer.name) }), icon: "warning",
    buttons: [{ label: t("connect"), value: "yes" }, { label: t("cancel"), value: "" }],
  });
  if (answer.button !== "yes") return false;
  printer.certificate = hash;
  save();
  return true;
}

// 登録してあるプリンターに、覚えた証明書でつなぐ
async function meetAgain(printer: Printer): Promise<{ to: Address; able: Abilities }> {
  for (;;) {
    try {
      const able = await abilities(printer);
      return { to: printer, able };
    } catch (error) {
      if (!(await trust(printer, error))) throw error;
    }
  }
}

function showAbilities(got: Abilities, keep = false): void {
  if (!got.pdf && got.raster === null || got.media.length === 0) {
    able = null;
    setState(t("unsupported"), true);
  } else {
    able = got;
    const stuck = trouble(got.reasons);
    if (stuck !== null) setState(stuck, true);
    else setState(t(got.state === STOPPED ? "stopped" : got.state === BUSY ? "busy" : "ready"), got.state === STOPPED);
  }
  renderAbilities(keep);
  render();
}

async function connect(printer: Printer | null): Promise<void> {
  const turn = ++asked;
  current = printer;
  able = null;
  setState(printer === null ? "" : t("connecting"));
  render();
  while (printer !== null) {
    try {
      const got = await abilities(printer);
      if (turn === asked) showAbilities(got);
      return;
    } catch (error) {
      if (turn !== asked) return;
      setState(reasonOf(error), true);
      if (await trust(printer, error)) setState(t("connecting"));
      else if (certificateOf(error) !== null) return;
      else await pause(RETRY_MS); // 電源が入るまで待つ
      if (turn !== asked) return;
    }
  }
}

// ---- プリンターを探して選ぶダイアログ ----
const foundList = document.getElementById("found") as List;
let found: string[] = []; // 一覧の行のアドレス
let answerAddress: ((text: string | null) => void) | null = null;

async function search(): Promise<void> {
  const mine = answerAddress;
  found = [];
  foundList.replaceChildren();
  foundList.selected = -1;
  $("searching").textContent = t("searching");
  const services = await kingy.findServices("_ipp._tcp") ?? [];
  if (mine !== answerAddress) return;
  services.sort((a, b) => a.name.localeCompare(b.name));
  found = services.map(s => showAddress(s.address, s.port, s.text.rp));
  foundList.replaceChildren(...services.map((s, i) => {
    const item = document.createElement("k-item");
    item.textContent = `${s.name} (${found[i]})`;
    return item;
  }));
  $("searching").textContent = services.length === 0 ? t("notFound") : "";
}

// 選んだか入力したアドレス。やめたら null
function askAddress(typed: string): Promise<string | null> {
  return new Promise(resolve => {
    answerAddress = resolve;
    $("address").value = typed;
    $("add-veil").classList.add("open");
    $("address").focus();
    void search();
  });
}

function closeAdd(text: string | null): void {
  $("add-veil").classList.remove("open");
  $("add").focus();
  answerAddress?.(text);
  answerAddress = null;
}

const pick = (): void => { $("address").value = found[foundList.selected] ?? $("address").value; };
const confirmAddress = (): void => {
  if ($("address").value.trim() !== "") closeAdd($("address").value.trim());
};
foundList.addEventListener("change", pick);
foundList.addEventListener("open", () => { pick(); confirmAddress(); });
$("address").addEventListener("submit", confirmAddress);
$("add-ok").addEventListener("click", confirmAddress);
$("add-cancel").addEventListener("click", () => closeAdd(null));
$("add-x").addEventListener("click", () => closeAdd(null));

async function add(): Promise<void> {
  let typed = "";
  for (;;) {
    const answer = await askAddress(typed);
    if (answer === null) return;
    typed = answer;
    const parsed = parseAddress(typed);
    if (parsed === null) {
      await message(t("badAddress"));
      continue;
    }
    const turn = ++asked;
    const before = current;
    setState(t("connecting"));
    able = null;
    render();
    try {
      const known = printers.find(p => p.tls && p.host === parsed.host && p.port === parsed.port && p.path === parsed.path);
      const got = known ? await meetAgain(known) : await meet(parsed);
      if (turn !== asked) return;
      current = { ...got.to, name: got.able.name };
      printers = printers.filter(p => p.host !== parsed.host || p.port !== parsed.port || p.path !== parsed.path).concat(current);
      save();
      renderPrinters();
      showAbilities(got.able);
      return;
    } catch (error) {
      if (turn !== asked) return;
      setState("");
      await message(reasonOf(error));
      void connect(before);
    }
  }
}

async function remove(): Promise<void> {
  const target = current;
  if (target === null) return;
  const answer = await kingy.dialog({ text: t("removeText", { name: short(target.name) }), icon: "warning", buttons: [{ label: t("remove"), value: "yes" }, { label: t("cancel"), value: "" }] });
  if (answer.button !== "yes") return;
  printers = printers.filter(p => p !== target);
  save();
  current = printers[0] ?? null;
  renderPrinters();
  void connect(current);
}

// ---- ファイル ----
async function openPdf(path: string): Promise<Source | string | null> {
  let password = "";
  for (;;) {
    const error = kingy.pdf.open(path, password);
    if (error === null) return { kind: "pdf", path, locked: password !== "", count: kingy.pdf.pages()?.length ?? 0 };
    if (error !== "password") return t(error === "unsupported" ? "encrypted" : error);
    if (password !== "") await message(t("wrongPassword"));
    const answer = await kingy.dialog({ text: t("password"), field: "", buttons: [{ label: t("ok"), value: "ok" }, { label: t("cancel"), value: "" }] });
    if (answer.button !== "ok") return null;
    password = answer.text;
  }
}

function decodeText(data: Uint8Array): string | null {
  const utf16 = data[0] === 0xff && data[1] === 0xfe ? "utf-16le" : data[0] === 0xfe && data[1] === 0xff ? "utf-16be" : null;
  for (const label of utf16 !== null ? [utf16] : ["utf-8", "shift_jis"]) {
    try {
      return new TextDecoder(label, { fatal: true }).decode(data);
    } catch {
      // 次の文字コードで読む
    }
  }
  return null;
}

async function read(path: string): Promise<Source | string | null> {
  const type = path.slice(path.lastIndexOf(".") + 1).toLowerCase();
  if (type === "pdf") return openPdf(path);
  if (IMAGES.includes(type)) {
    const image = await loadImage(path);
    return image === null ? t("format") : { kind: "image", path, image, count: 1 };
  }
  const data = kingy.readBytes(path);
  if (data === null) return t("read");
  const text = decodeText(data);
  return text === null || text.includes("\0") ? t("format") : { kind: "text", path, text, count: null };
}

async function openFile(path: string): Promise<void> {
  const got = await read(path);
  if (typeof got === "string") await message(got);
  // 開き直しに失敗すると、前の PDF も閉じている
  if (typeof got === "object" && got !== null) source = got;
  else if (source?.kind === "pdf") source = null;
  $("progress").textContent = "";
  render();
}

async function bookOf(from: Source, paper: Paper, canceller: Canceller): Promise<Book | null> {
  if (from.kind === "pdf") return pdfBook(paper);
  return from.kind === "image" ? imageBook(from.image, paper) : textBook(from.text, paper, canceller);
}

// ---- 印刷 ----
// 「1-3, 5」。重なりを除いて、小さい順にする。正しくなければ null
function parseRange(text: string, count: number): [number, number][] | null {
  const out: [number, number][] = [];
  const parts = text.split(/[,、]/).map(part => /^\s*(\d+)\s*(?:-\s*(\d+)\s*)?$/.exec(part));
  for (const part of parts) {
    if (!part) return null;
    const [from, to] = [Number(part[1]), Number(part[2] ?? part[1])];
    if (from < 1 || to < from || to > count) return null;
    out.push([from, to]);
  }
  out.sort((a, b) => a[0] - b[0]);
  return out.reduce((all: [number, number][], [from, to]) => {
    const last = all[all.length - 1];
    if (last && from <= last[1] + 1) last[1] = Math.max(last[1], to);
    else all.push([from, to]);
    return all;
  }, []);
}

const pause = (ms: number): Promise<void> => new Promise(resolve => setTimeout(resolve, ms));

async function start(): Promise<void> {
  if (working !== null || able === null || current === null || source === null) return;
  const [printer, now, from] = [current, able, source];
  const copies = Number($("copies").value);
  if (!(Number.isInteger(copies) && copies >= 1 && copies <= MAX_COPIES)) return message(t("badCopies"));
  const media = now.media.find(m => m.name === $("media").value);
  if (!media) return;
  const settings: Settings = { title: baseName(from.path), media, copies, gray: $("color").value === "gray", side: $("sides").value as Side };
  const size = (value: number): number => Math.round((value * now.dpi) / 2540);
  const paper = { width: size(media.width), height: size(media.height), dpi: now.dpi, margin: size(now.margin) };

  const ranges = $("some").checked;
  const range = $("range").value;
  if (ranges && from.count !== null && parseRange(range, from.count) === null) return message(t("badPages"));

  const canceller = new Canceller();
  const mine = { canceller, job: 0, stopping: false, stopped: false };
  working = mine;
  $("progress").textContent = t("sendingFile");
  render();
  let result = "";
  let stuck: string | null = null;
  let sending = t("sendingFile");
  const show = (): void => { $("progress").textContent = stuck ?? sending; };
  const watcher = watchPrinter(printer, reason => {
    stuck = reason;
    show();
  });
  try {
    // PDF を受け取れるプリンターには、そのまま送る。パスワードの要るものは、開けたページを画素にして送る
    const gray = !settings.gray || !now.color || now.modes.includes("monochrome"); // 白黒を頼める
    const whole = from.kind === "pdf" && !from.locked && now.pdf && (!ranges || now.ranges) && (copies === 1 || copies <= now.copies);
    let job: Job;
    let flaw: string | null = null;
    if (whole && gray) {
      const chosen = ranges ? parseRange(range, from.count ?? 0) : null;
      job = await printPdf(printer, now, settings, from.path, chosen, fits({ width: (media.width * 72) / 2540, height: (media.height * 72) / 2540 }, chosen), canceller);
    } else if (now.raster !== null) {
      const book = await bookOf(from, paper, canceller);
      if (book === null) throw new Error("read");
      const chosen = ranges ? parseRange(range, book.pages) : [[1, book.pages]];
      if (chosen === null) throw new Error("badPages");
      const pages = chosen.flatMap(([first, last]) => Array.from({ length: last - first + 1 }, (_, i) => first - 1 + i));
      job = await printPages(printer, now, settings, book, pages, paper, canceller, (n, all) => {
        sending = t("sending", { n, all });
        show();
      });
      flaw = book.missing ? "missing" : book.rough ? "rough" : null;
    } else {
      throw new Error(whole ? "noGray" : "unsupported");
    }
    watcher.stop();
    mine.job = job.id;
    result = await watch(printer, job, mine);
    if (flaw !== null && result === t("done")) await message(t(flaw));
  } catch (error) {
    result = t("cancelled");
    if (!(error instanceof Cancelled)) {
      result = "";
      await message(reasonOf(error));
    }
  } finally {
    watcher.stop();
  }
  working = null;
  $("progress").textContent = result;
  render();
  void refresh();
}

// 送っている間も、プリンターが止まった理由を調べる
function watchPrinter(printer: Printer, change: (reason: string | null) => void): { stop: () => void } {
  let stopped = false;
  void (async () => {
    for (;;) {
      await pause(SENDING_POLL_MS);
      if (stopped) return;
      const got = await printerReasons(printer).catch(() => null);
      if (stopped) return;
      if (got !== null) change(trouble(got));
    }
  })();
  return { stop: () => { stopped = true; } };
}

// 印刷が終わるまで、様子を見る
async function watch(printer: Printer, job: Job, mine: { stopping: boolean; stopped: boolean }): Promise<string> {
  let misses = 0;
  for (;;) {
    if (job.state === COMPLETED) return t("done");
    if (job.state === CANCELED) return t("cancelled");
    if (job.state === ABORTED) {
      await message(trouble(job.printer) ?? t("failed"));
      return "";
    }
    if (!mine.stopping) $("progress").textContent = trouble(job.printer) ?? t(job.state === PENDING || job.state === HELD ? "waiting" : "printing");
    await pause(POLL_MS);
    // 中止を受け付けても、刷りかけの紙を出し終えるまで終わらないプリンターがある
    if (mine.stopped) return t("cancelled");
    try {
      job = await follow(printer, job.id);
      misses = 0;
    } catch (error) {
      // 終わった印刷を、すぐに忘れるプリンターがある
      if (error instanceof IppError && error.status === 0x406) return t("done");
      if (++misses >= 5) throw error;
    }
  }
}

// 中止できたら true
async function stop(): Promise<boolean> {
  if (working === null || current === null || working.stopping) return true;
  const mine = working;
  if (mine.job === 0) {
    mine.canceller.cancel();
    return true;
  }
  mine.stopping = true;
  render();
  try {
    await cancelJob(current, mine.job);
    mine.stopped = true;
  } catch {
    mine.stopping = false;
    render();
    if (working === mine) {
      await message(t("cancelFailed"));
      return false;
    }
  }
  return true;
}

let asking = false;

async function askClose(): Promise<void> {
  if (asking) return;
  asking = true;
  const answer = await kingy.dialog({ text: t("closeText"), icon: "warning", buttons: [{ label: t("stop"), value: "yes" }, { label: t("cancel"), value: "" }] });
  asking = false;
  // 答える前に、プリンターが受け付けていることがある
  if (answer.button === "yes" && await stop()) kingy.exit();
}

// 選んだ設定を残したまま、状態だけを新しくする
async function refresh(): Promise<void> {
  const printer = current;
  if (printer === null) return;
  const turn = ++asked;
  const got = await abilities(printer).catch(() => null);
  if (got !== null && turn === asked && working === null) showAbilities(got, true);
}

// ---- ファイルを選ぶダイアログ ----
const fileList = document.getElementById("file-list") as List;
let dialogDir = "";
let entries: Entry[] = [];
let drives: { path: string; label: string }[] = [];

function enter(dir: string): boolean {
  const list = kingy.readDir(dir);
  if (list === null) return false;
  drives = dir === "" ? kingy.drives() : [];
  const key = (e: Entry): string => (e.dir ? "0" : "1") + e.name.toLowerCase();
  dialogDir = dir;
  entries = list.sort((a, b) => (key(a) < key(b) ? -1 : key(a) > key(b) ? 1 : 0));
  const onDrive = /^usb\d+:/.test(dir);
  $("file-path").textContent = [...(onDrive ? [] : [t("userSpace")]), ...dir.split("/").filter(Boolean)].join("\\");
  $("file-up").className = dir === "" ? "tool off" : "tool";
  // 一番上には、外付けの USB ドライブも並べる
  const rows = drives.map(d => `${d.label || t("usbDrive")} (${d.path})`).concat(entries.map(e => (e.dir ? `${e.name}/` : e.name)));
  fileList.replaceChildren(...rows.map(row => {
    const item = document.createElement("k-item");
    item.textContent = row;
    return item;
  }));
  fileList.selected = -1;
  return true;
}

const choosing = (): boolean => $("file-veil").classList.contains("open");

function choose(open: boolean): void {
  if (open) {
    if (!enter(source === null ? "" : parent(source.path))) enter("");
    $("file-field").value = "";
  }
  $("file-veil").classList.toggle("open", open);
  $(open ? "file-field" : "browse").focus();
}

function confirmFile(): void {
  const typed = $("file-field").value.trim().toLowerCase();
  if (typed === "") return;
  const hit = entries.find(e => e.name.toLowerCase() === typed);
  if (!hit) return void message(t("noFile"));
  if (hit.dir) {
    enter(join(dialogDir, hit.name));
    $("file-field").value = "";
    return;
  }
  choose(false);
  void openFile(join(dialogDir, hit.name));
}

fileList.addEventListener("change", () => {
  const entry = entries[fileList.selected - drives.length];
  if (entry && !entry.dir) $("file-field").value = entry.name;
});
fileList.addEventListener("open", () => {
  const drive = drives[fileList.selected];
  if (drive) return void enter(drive.path);
  const entry = entries[fileList.selected - drives.length];
  if (!entry) return;
  $("file-field").value = entry.name;
  confirmFile();
});
$("file-field").addEventListener("submit", confirmFile);
$("file-ok").addEventListener("click", confirmFile);
$("file-cancel").addEventListener("click", () => choose(false));
$("file-x").addEventListener("click", () => choose(false));
$("file-up").addEventListener("click", () => { if (dialogDir !== "") enter(parent(dialogDir)); });

// ---- 操作 ----
$("browse").addEventListener("click", () => choose(true));
$("add").addEventListener("click", () => void add());
$("remove").addEventListener("click", () => void remove());
$("printer").addEventListener("change", () => void connect(printers[Number($("printer").value)] ?? null));
for (const id of ["all", "some"]) {
  $(id).addEventListener("change", () => {
    render();
    if ($("some").checked) $("range").focus();
  });
}
for (const id of ["copies", "range"]) $(id).addEventListener("submit", () => void start());
$("primary").addEventListener("click", () => void start());
$("secondary").addEventListener("click", () => (working === null ? kingy.exit() : void stop()));
document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.key !== "Escape") return;
  if (answerAddress) closeAdd(null);
  else if (choosing()) choose(false);
  else if (working === null) kingy.exit();
});
// 送っている途中で閉じると、残りのページが印刷されない
window.addEventListener("beforeunload", (e: Event) => {
  if (working === null || working.job !== 0) return;
  e.preventDefault();
  void askClose();
});

document.title = t("title");
for (const e of Array.from(document.querySelectorAll("[data-t]")) as HTMLElement[]) e.textContent = t(e.dataset.t as string);
window.resizeTo(WIDTH + window.outerWidth - window.innerWidth, HEIGHT + window.outerHeight - window.innerHeight);
printers = load();
current = printers[0] ?? null;
renderPrinters();
renderAbilities(false);
void connect(current);
if (kingy.argument !== null) void openFile(kingy.argument);
