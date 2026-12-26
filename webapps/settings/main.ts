import { GLASS, configValue, glassText, readGlass as parseGlass } from "./config.ts";

type Vars = Record<string, string | number>;
interface Size { width: number; height: number }
interface Display extends Size { scale: number }
interface Value extends HTMLElement { value: string }
interface Slider extends HTMLElement { value: number; min: number; max: number }
interface List extends HTMLElement { selected: number }
interface Choice { label: string; value: string }
interface Entry { name: string; dir: boolean }
interface Zone { id: string; offset: number }
interface Network { ssid: string; signal: number; security: string }
interface Touchpad { speed: number; max: number; tap: boolean }
interface Keyboard { layout: string; swap: boolean }
interface Wifi { state: string; error: string; ssid: string; scanning: boolean; scanError: string; networks: Network[] }

declare const kingy: {
  argument: string | null;
  t(key: string, vars?: Vars): string;
  readFile(path: string): string | null;
  writeFile(path: string, text: string): boolean;
  createDir(path: string): boolean;
  display(): Display;
  resolutions(): Size[];
  applyDisplay(): boolean;
  applyLanguage(): boolean;
  restartShell(): void;
  timeZone: string;
  timeZones(): Zone[];
  setTimeZone(id: string): boolean;
  setTime(ms: number): boolean;
  networkTime(server: string): Promise<number | null>;
  touchpad: { settings(): Touchpad | null; set(changes: { speed?: number; tap?: boolean }): boolean };
  keyboard: { settings(): Keyboard; set(changes: Partial<Keyboard>): boolean };
  wifi: { status(): Wifi; scan(): boolean; connect(ssid: string, password: string): boolean; disconnect(): boolean };
  wallpaper(): string | null;
  applyWallpaper(path: string | null): boolean;
  readDir(path: string): Entry[] | null;
  language: string;
  exit(): void;
  audio: { volume(): { value: number; max: number }; setVolume(value: number): void };
  dialog(options: { title?: string; text: string; icon?: string; buttons: Choice[]; default?: number }): Promise<{ button: string; text: string }>;
};

const t = (key: string, vars?: Vars): string => kingy.t(key, vars);
const CONFIG = "system/config";
const DISPLAY = `${CONFIG}/display.ini`;
const LANGUAGE = `${CONFIG}/language.ini`;
const AI = `${CONFIG}/ai.ini`;
const PROMPT = `${CONFIG}/ai_prompt.txt`;
const TOOLS = `${CONFIG}/ai_tools.ini`; // 権限ごとに always / ask / restrict
const ACCESS = ["always", "ask", "restrict"];
const NTP_SERVER = "time.cloudflare.com";
const WALLPAPERS = "system/wallpapers";
const IMAGE = /\.(png|jpe?g|gif|webp)$/i;
const DEFAULT_ACCESS: Record<string, string> = { read: "always", write: "ask", external: "ask", settings: "ask" }; // apps/kingy の default_access と同じ

function $(id: string): HTMLElement {
  return document.getElementById(id) as HTMLElement;
}

function all<T extends HTMLElement>(selector: string): T[] {
  return Array.from(document.querySelectorAll(selector)) as T[];
}

function save(path: string, text: string): boolean {
  kingy.createDir("system"); // すでにあれば何も起きない
  kingy.createDir(CONFIG);
  return kingy.writeFile(path, text);
}

// ---- 部品 ----
if (kingy.wifi.status().state === "none") $("tabs").querySelector("[data-tab=wifi]")?.remove();
const tabs = all<HTMLElement>(".tab");
const resolution = $("resolution") as List;
const scale = $("scale") as Value;
const lang = $("lang") as Value;
const volume = $("volume") as Slider;
const wallpaper = $("wallpaper") as List;
const timezone = $("timezone") as List;
const dateField = $("date") as Value;
const timeField = $("time") as Value;
const networkTime = $("network-time");
const network = $("network") as List;
const password = $("password") as Value & { disabled: boolean };
const aiFields = all<Value>(".ai");
const prompt = $("prompt") as Value;
const access = all<Value>(".access");
const apply = $("apply") as Value & { disabled: boolean };

document.title = t("title");
for (const e of all<HTMLElement>("[data-t]")) e.textContent = t(e.dataset.t as string);
for (const tab of tabs) tab.textContent = t(tab.dataset.tab as string);
apply.textContent = t("apply");
$("ok").textContent = t("ok");
$("cancel").textContent = t("cancel");
$("browse").textContent = t("browse");
$("file-ok").textContent = t("ok");
$("file-cancel").textContent = t("cancel");
for (const select of access) {
  for (const name of ACCESS) {
    const option = document.createElement("option");
    option.value = name;
    option.textContent = t(name);
    select.append(option);
  }
}

const sizes = kingy.resolutions().sort((a: Size, b: Size): number => b.width - a.width || b.height - a.height);
for (const size of sizes) {
  const item = document.createElement("k-item");
  item.textContent = `${size.width} x ${size.height}`;
  resolution.append(item);
}

// 背景の候補。null は画像なし。今の背景が候補になければ足す
const wallpapers: (string | null)[] = [null];
for (const entry of kingy.readDir(WALLPAPERS) ?? []) {
  if (!entry.dir && IMAGE.test(entry.name)) wallpapers.push(`${WALLPAPERS}/${entry.name}`);
}
for (const path of wallpapers) showWallpaper(path);
const current = kingy.wallpaper();
if (current !== null) addWallpaper(current);

function showWallpaper(path: string | null): void {
  const item = document.createElement("k-item");
  item.textContent = path === null ? t("none") : (path.split("/").pop() as string).replace(IMAGE, "");
  wallpaper.append(item);
}

// 候補になければ足して、その番号を返す
function addWallpaper(path: string): number {
  if (!wallpapers.includes(path)) {
    wallpapers.push(path);
    showWallpaper(path);
  }
  return wallpapers.indexOf(path);
}

// タイムゾーン。UTC からのオフセット、名前の順
const zones = kingy.timeZones().filter((zone: Zone): boolean => !zone.id.startsWith("Etc/")).sort((a: Zone, b: Zone): number => a.offset - b.offset || (a.id < b.id ? -1 : 1));
for (const zone of zones) {
  const item = document.createElement("k-item");
  const minutes = Math.abs(zone.offset);
  const clock = `${String(Math.floor(minutes / 60)).padStart(2, "0")}:${String(minutes % 60).padStart(2, "0")}`;
  item.textContent = `(UTC${zone.offset < 0 ? "-" : "+"}${clock}) ${zone.id}`;
  timezone.append(item);
}

// ---- 保存してある設定 ----
const accent = $("accent") as Value;
const flat = $("flat") as HTMLElement & { checked:boolean };
const raised = $("raised") as HTMLElement & { checked:boolean };
const quality = $("quality") as Value;
const tint = $("tint") as Slider;
const switches = ["shadow","gloss","motion"].map(id => $(id) as HTMLElement & { checked: boolean; disabled: boolean });
function readGlass(text: string): string {
  return parseGlass(text).join("/");
}

function showGlass(settings: string): void {
  const values = settings.split("/");
  quality.value = values[0];
  tint.value = Number(values[1]);
  accent.value = values[2];
  flat.checked = values[3] === "1";
  raised.checked = !flat.checked;
  switches.forEach((s,i) => { s.checked = values[i+4] === "1"; });
}

function glassValues(): string {
  return [quality.value, String(tint.value), accent.value, flat.checked ? "1" : "0", ...switches.map(s => s.checked ? "1" : "0")].join("/");
}

function applyGlass(): string | null {
  return save(GLASS, glassText(glassValues().split("/"))) ? null : t("saveFailed");
}

$("defaults").addEventListener("click", () => { showGlass(readGlass("")); update(); });
for (const e of [quality,tint,accent,flat,raised,...switches]) e.addEventListener("change", update);
tint.addEventListener("input", update);

interface Saved { glass: string; display: Display; wallpaper: string | null; language: string; timeZone: string; api: string; ai: string[]; prompt: string; access: string[] }
let saved: Saved;

function load(): Saved {
  const ai = kingy.readFile(AI) ?? "";
  const tools = kingy.readFile(TOOLS) ?? "";
  return {
    glass: readGlass(kingy.readFile(GLASS) ?? ""),
    display: kingy.display(),
    wallpaper: kingy.wallpaper(),
    language: kingy.language,
    timeZone: kingy.timeZone,
    api: configValue(ai, "api") === "claude" ? "claude" : "openai",
    ai: aiFields.map((field: Value): string => configValue(ai, field.dataset.key as string) ?? ""),
    prompt: (kingy.readFile(PROMPT) ?? "").replace(/\r/g, ""),
    access: access.map((select: Value): string => {
      const key = select.dataset.key as string;
      const value = configValue(tools, key);
      return value !== null && ACCESS.includes(value) ? value : DEFAULT_ACCESS[key];
    }),
  };
}

function chosenSize(): Size | null {
  return sizes[resolution.selected] ?? null;
}

// 部品を、保存してある設定に合わせる
function show(): void {
  showGlass(saved.glass);
  const d = saved.display;
  resolution.selected = sizes.findIndex((s: Size): boolean => s.width === d.width && s.height === d.height);
  scale.value = String(d.scale);
  wallpaper.selected = Math.max(0, wallpapers.indexOf(saved.wallpaper));
  lang.value = saved.language;
  timezone.selected = zones.findIndex((zone: Zone): boolean => zone.id === saved.timeZone);
  clockEdits.clear();
  showClock();
  apiClaude.checked = saved.api === "claude";
  apiOpenai.checked = !apiClaude.checked;
  aiFields.forEach((field: Value, i: number) => (field.value = saved.ai[i]));
  showModel(false);
  prompt.value = saved.prompt;
  access.forEach((select: Value, i: number) => (select.value = saved.access[i]));
  update();
}

function displayChanged(): boolean {
  const size = chosenSize();
  const d = saved.display;
  return size !== null && (size.width !== d.width || size.height !== d.height || Number(scale.value) !== d.scale);
}

function chosenWallpaper(): string | null {
  return wallpapers[wallpaper.selected] ?? null;
}

function wallpaperChanged(): boolean {
  return chosenWallpaper() !== saved.wallpaper;
}

function chosenZone(): string | null {
  return zones[timezone.selected]?.id ?? null;
}

function timeZoneChanged(): boolean {
  const id = chosenZone();
  return id !== null && id !== saved.timeZone;
}

// ---- 時計 ----
const clockEdits = new Set<Value>(); // 書き換えた欄。ほかは今の日時を出し続ける
let clockTimer = 0;

function two(n: number): string {
  return String(n).padStart(2, "0");
}

// typing: 入力中の欄は、カーソルが動かないようにそのままにする
function showClock(typing = false): void {
  const now = new Date();
  const shown: [Value, string][] = [
    [dateField, `${now.getFullYear()}/${two(now.getMonth() + 1)}/${two(now.getDate())}`],
    [timeField, `${two(now.getHours())}:${two(now.getMinutes())}:${two(now.getSeconds())}`],
  ];
  for (const [field, text] of shown) {
    if (!clockEdits.has(field) && field.value !== text && !(typing && document.activeElement === field)) field.value = text;
  }
}

// タブを開いている間は、秒が変わるたびに出し直す
function watchClock(on: boolean): void {
  clearTimeout(clockTimer);
  if (!on) return;
  showClock(true);
  clockTimer = setTimeout(() => watchClock(true), 1000 - (Date.now() % 1000));
}

// 欄に出ている日時。正しくなければ null
function chosenTime(): number | null {
  const read = (field: Value, form: RegExp): number[] => form.exec(field.value.normalize("NFKC").trim())?.slice(1).map((n: string | undefined): number => Number(n ?? 0)) ?? [NaN, NaN, NaN];
  const [year, month, date] = read(dateField, /^(\d{4})[/.-](\d{1,2})[/.-](\d{1,2})$/);
  const [hour, minute, second] = read(timeField, /^(\d{1,2}):(\d{1,2})(?::(\d{1,2}))?$/);
  const days = new Date(year, month, 0).getDate();
  const valid = year >= 2000 && year <= 2099 && month >= 1 && month <= 12 && date >= 1 && date <= days && hour <= 23 && minute <= 59 && second <= 59;
  return valid ? new Date(year, month - 1, date, hour, minute, second).getTime() : null;
}

function applyTime(): string | null {
  const time = chosenTime();
  fetching = null; // 取得中の時刻で上書きしない
  networkTime.textContent = t("networkTime");
  return time !== null && kingy.setTime(time) ? null : t("applyFailed");
}

for (const field of [dateField, timeField]) {
  field.addEventListener("input", () => {
    clockEdits.add(field);
    update();
  });
}

let fetches = 0;
let fetching: Promise<boolean> | null = null; // NTP サーバーからの取得。時計を合わせられたら true

async function fetchTime(): Promise<boolean> {
  const id = ++fetches;
  const time = await kingy.networkTime(NTP_SERVER);
  if (fetching === null || id !== fetches) return true; // 待っている間に、手動で合わせた
  fetching = null;
  networkTime.textContent = t("networkTime");
  if (time !== null && kingy.setTime(time)) {
    showClock();
    return true;
  }
  if (!answering) await message(t(time === null ? "networkTimeFailed" : "applyFailed"));
  return false;
}

networkTime.addEventListener("click", () => {
  if (fetching !== null) return;
  networkTime.textContent = t("fetching");
  clockEdits.clear();
  showClock();
  update();
  fetching = fetchTime();
});

// パスワードを入れ直したときも、同じネットワークにつなぎ直す
function wifiChanged(): boolean {
  const chosen = networks[network.selected];
  return chosen !== undefined && chosen.security !== "unsupported" && (chosen.ssid !== kingy.wifi.status().ssid || password.value !== "");
}

function aiChanged(): boolean {
  return apiValue() !== saved.api || aiFields.some((field: Value, i: number): boolean => field.value !== saved.ai[i]) || prompt.value !== saved.prompt;
}

function toolsChanged(): boolean {
  return access.some((select: Value, i: number): boolean => select.value !== saved.access[i]);
}

function update(): void {
  $("tint-value").textContent = tint.value + "%";
  switches[2].disabled = quality.value === "basic";
  $("quality-note").textContent = switches[2].disabled ? t("basicNote") : "";
  apply.disabled = !(glassValues() !== saved.glass || displayChanged() || wallpaperChanged() || lang.value !== saved.language || timeZoneChanged() || clockEdits.size > 0 || wifiChanged() || aiChanged() || toolsChanged());
}

for (const e of [resolution, scale, wallpaper, lang, timezone, ...access]) e.addEventListener("change", update);
for (const e of [...aiFields, prompt, password]) e.addEventListener("input", update);

// Claude の API のときは、モデルを一覧から選ぶ（選んだものは model の欄に入れて保存する）。Effort と Gateway は使わない
const apiOpenai = $("api-openai") as HTMLElement & { checked: boolean };
const apiClaude = $("api-claude") as HTMLElement & { checked: boolean };
function apiValue(): string {
  return apiClaude.checked ? "claude" : "openai";
}
const model = $("model") as Value;
const claudeModel = $("claude-model") as Value;
const DEFAULT_CLAUDE_MODEL = "claude-opus-5-5";

// switched: API を Claude に切り替えた。一覧にないモデルなら、既定のモデルにする
function showModel(switched: boolean): void {
  const claude = apiValue() === "claude";
  model.style.display = claude ? "none" : "";
  claudeModel.style.display = claude ? "" : "none";
  $("effort-row").style.display = claude ? "none" : "";
  $("gateway-row").style.display = claude ? "none" : "";
  if (!claude) return;
  const known = Array.from(claudeModel.querySelectorAll("option")).some((option: HTMLOptionElement): boolean => option.value === model.value);
  if (!known && (switched || model.value === "")) model.value = DEFAULT_CLAUDE_MODEL;
  else if (!known) {
    const option = document.createElement("option");
    option.value = option.textContent = model.value;
    claudeModel.append(option);
  }
  claudeModel.value = model.value;
}
for (const e of [apiOpenai, apiClaude]) e.addEventListener("change", () => { showModel(true); update(); });
claudeModel.addEventListener("change", () => { model.value = claudeModel.value; update(); });

// ---- 音量（動かすとすぐ変わる） ----
function showVolume(): void {
  const { value, max } = kingy.audio.volume();
  volume.max = max;
  volume.value = value;
  $("volume-value").textContent = String(value);
}

volume.addEventListener("input", () => {
  kingy.audio.setVolume(volume.value);
  $("volume-value").textContent = String(volume.value);
});

// ---- キーボード（変えるとすぐ効く） ----
const layout = $("layout") as Value;
const swap = $("swap") as HTMLElement & { checked: boolean };

function showKeyboard(): void {
  const keyboard = kingy.keyboard.settings();
  layout.value = keyboard.layout;
  swap.checked = keyboard.swap;
}

async function setKeyboard(changes: Partial<Keyboard>): Promise<void> {
  const done = kingy.keyboard.set(changes);
  showKeyboard();
  if (!done && !answering) await message(t("saveFailed"));
}

layout.addEventListener("change", () => void setKeyboard({ layout: layout.value }));
swap.addEventListener("change", () => void setKeyboard({ swap: swap.checked }));

// ---- トラックパッド（変えるとすぐ効く） ----
const pointerSpeed = $("pointer-speed") as Slider;
const tap = $("tap") as HTMLElement & { checked: boolean };

function showTouchpad(): void {
  const pad = kingy.touchpad.settings();
  $("trackpad").hidden = pad === null;
  if (pad === null) return;
  pointerSpeed.max = pad.max;
  pointerSpeed.value = pad.speed;
  $("pointer-speed-value").textContent = String(pad.speed);
  tap.checked = pad.tap;
}

async function setTouchpad(changes: { speed?: number; tap?: boolean }): Promise<void> {
  const done = kingy.touchpad.set(changes);
  showTouchpad();
  if (!done && !answering) await message(t("saveFailed"));
}

pointerSpeed.addEventListener("input", () => void setTouchpad({ speed: pointerSpeed.value }));
tap.addEventListener("change", () => void setTouchpad({ tap: tap.checked }));

// ---- Wi-Fi ----
const OFF: Network = { ssid: "", signal: 0, security: "open" }; // 一覧の先頭。つながない
let networks: Network[] = [OFF];
let shownNetworks = "";
let watching = 0;

// 一覧を今の様子に合わせる。選んでいたものは選んだままにする
function showNetworks(status: Wifi): void {
  const found = status.networks.map((n: Network): Network => ({ ...n, signal: 0 }));
  if (status.ssid !== "" && !found.some((n: Network): boolean => n.ssid === status.ssid)) found.unshift({ ssid: status.ssid, signal: 0, security: "password" });
  const key = JSON.stringify(found);
  if (key === shownNetworks) return;
  const chosen = shownNetworks === "" ? status.ssid : (networks[network.selected]?.ssid ?? "");
  shownNetworks = key;
  networks = [OFF, ...found];
  network.replaceChildren(...networks.map((n: Network): HTMLElement => {
    const item = document.createElement("k-item");
    item.textContent = n === OFF ? t("none") : n.security === "unsupported" ? t("unsupported", { ssid: n.ssid }) : n.ssid;
    return item;
  }));
  network.selected = Math.max(0, networks.findIndex((n: Network): boolean => n.ssid === chosen));
}

function showWifi(): void {
  const status = kingy.wifi.status();
  const missing = status.error === "firmware" || status.scanError === "firmware";
  $("wifi-error").hidden = !missing;
  $("wifi-form").hidden = missing;
  const reasons: Record<string, string> = { password: "wrongPassword", notFound: "notFound" };
  const key = status.state === "failed" ? (reasons[status.error] ?? "failed") : status.state !== "off" ? status.state : status.scanning ? "scanning" : status.scanError !== "" ? "scanFailed" : "off";
  $("wifi-state").textContent = t(key, { ssid: status.ssid });
  showNetworks(status);
  password.disabled = networks[network.selected]?.security !== "password";
  update();
}

// タブを開いている間は、様子を見続ける
function watchWifi(on: boolean): void {
  clearInterval(watching);
  if (!on) return;
  kingy.wifi.scan();
  showWifi();
  watching = setInterval(showWifi, 500);
}

network.addEventListener("change", () => {
  password.value = "";
  showWifi();
});

function applyWifi(): string | null {
  const chosen = networks[network.selected];
  if (chosen === OFF) return kingy.wifi.disconnect() ? null : t("saveFailed");
  if (chosen.security === "password" && password.value.length < 8) return t("passwordLength");
  if (!kingy.wifi.connect(chosen.ssid, password.value)) return t("saveFailed");
  password.value = "";
  return null;
}

// ---- タブ ----
function select(tab: HTMLElement): void {
  for (const other of tabs) {
    const on = other === tab;
    other.className = on ? "tab on" : "tab";
    other.tabIndex = on ? 0 : -1;
  }
  for (const panel of all<HTMLElement>(".panel")) panel.className = panel.dataset.panel === tab.dataset.tab ? "panel on" : "panel";
  if (tab.dataset.tab === "sound") showVolume(); // 開いている間に、音量キーで変わっているかもしれない
  watchWifi(tab.dataset.tab === "wifi");
  watchClock(tab.dataset.tab === "language");
}

function step(by: number): void {
  const at = tabs.findIndex((tab: HTMLElement): boolean => tab.classList.contains("on"));
  const next = tabs[(at + by + tabs.length) % tabs.length];
  select(next);
  if (tabs.includes(document.activeElement as HTMLElement)) next.focus();
}

for (const tab of tabs) {
  tab.addEventListener("mousedown", () => select(tab));
  tab.addEventListener("keydown", (e: KeyboardEvent) => {
    if (!e.altKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
      step(e.key === "ArrowLeft" ? -1 : 1);
      e.preventDefault();
    }
  });
}

// ---- メッセージ ----
let answering = false;

// buttons の最後は、閉じたときの答え。focus は初めにフォーカスを置くボタン。ask なら注意の絵を出さない
async function message(body: string, buttons: Choice[] = [{ label: t("ok"), value: "" }], focus = 0, ask = false): Promise<string> {
  answering = true;
  const answer = await kingy.dialog({ title: t("title"), text: body, icon: ask ? undefined : "warning", buttons, default: focus });
  answering = false;
  return answer.button;
}

// ---- 適用 ----
function writeDisplay(d: Display): boolean {
  return save(DISPLAY, `width=${d.width}\nheight=${d.height}\nscale=${d.scale}\n`);
}

// 選んだ画面にして、そのまま使うかを尋ねる。うまくいかなければ理由、元に戻したら ""
async function applyDisplay(): Promise<string | null> {
  const size = chosenSize();
  if (size === null) return null;
  const previous = kingy.display();
  const chosen = { ...size, scale: Number(scale.value) };
  if (!writeDisplay(chosen)) return t("saveFailed");
  if (!kingy.applyDisplay()) {
    writeDisplay(previous); // 次に起動したときに同じ失敗をしないように、元の設定を書いておく
    return t("applyFailed");
  }
  if (kingy.display().scale !== chosen.scale) await message(t("scaleUnavailable"));
  const keep = await message(t("keepDisplay"), [{ label: t("keep"), value: "keep" }, { label: t("revert"), value: "" }], 1, true);
  if (keep === "keep") return null;
  return writeDisplay(previous) && kingy.applyDisplay() ? "" : t("applyFailed");
}

function applyWallpaper(): string | null {
  return kingy.applyWallpaper(chosenWallpaper()) ? null : t("applyFailed");
}

function applyLanguage(): string | null {
  if (!save(LANGUAGE, `language=${lang.value}\n`)) return t("saveFailed");
  return kingy.applyLanguage() ? null : t("applyFailed");
}

function applyTimeZone(): string | null {
  return kingy.setTimeZone(chosenZone() as string) ? null : t("applyFailed");
}

// AI を呼ぶアプリは呼ぶたびに読むので、反映はいらない
function applyAi(): string | null {
  const config = `api=${apiValue()}\n` + aiFields.map((field: Value): string => `${field.dataset.key}=${field.value.trim()}\n`).join("");
  return save(AI, config) && save(PROMPT, prompt.value) ? null : t("saveFailed");
}

function applyTools(): string | null {
  const config = access.map((select: Value): string => `${select.dataset.key}=${select.value}\n`).join("");
  return save(TOOLS, config) ? null : t("saveFailed");
}

let busy = false;

// 変更を反映する。全部そのとおりになれば true
async function run(): Promise<boolean> {
  if (apply.disabled) return true;
  busy = true;
  if (clockEdits.size > 0 && chosenTime() === null) {
    await message(t("badTime"));
    busy = false;
    return false;
  }
  if (lang.value !== saved.language || Number(scale.value) !== saved.display.scale) {
    const answer = await message(t("restartWarning"), [{ label: t("apply"), value: "apply" }, { label: t("cancel"), value: "" }]);
    if (answer !== "apply") {
      busy = false;
      return false;
    }
  }
  showClock(); // 書き換えていない欄は、ダイアログに答えた後の今の日時にする
  const errors: (string | null)[] = [];
  const scaleBefore = kingy.display().scale;
  const language = lang.value !== saved.language ? applyLanguage() : undefined;
  if (language !== undefined) errors.push(language);
  if (timeZoneChanged()) errors.push(applyTimeZone());
  if (clockEdits.size > 0) errors.push(applyTime()); // 選んだタイムゾーンでの日時
  if (wifiChanged()) errors.push(applyWifi());
  if (aiChanged()) errors.push(applyAi());
  if (toolsChanged()) errors.push(applyTools());
  if (displayChanged()) {
    errors.push(await applyDisplay());
  }
  if (glassValues() !== saved.glass) errors.push(applyGlass());
  if (wallpaperChanged()) errors.push(applyWallpaper());
  const error = errors.find((e: string | null): boolean => e !== null);
  if (error) await message(error);
  // 言語と倍率は、アプリをすべて終わらせてシェルを起動し直して反映する
  if (language === null || kingy.display().scale !== scaleBefore) kingy.restartShell();
  const done = errors.every((e: string | null): boolean => e === null);
  saved = load();
  show();
  if (document.activeElement === apply) tabs.find((tab: HTMLElement): boolean => tab.classList.contains("on"))?.focus(); // 押せなくなったボタンに残さない
  busy = false;
  return done;
}

apply.addEventListener("click", () => {
  if (!busy) void run();
});
$("ok").addEventListener("click", async () => {
  if (busy || (fetching !== null && !(await fetching)) || busy) return;
  if (await run()) kingy.exit();
});
$("cancel").addEventListener("click", () => {
  if (!busy) kingy.exit();
});

// ---- 背景の画像を選ぶ ----
const fileList = $("file-list") as List;
let dialogDir = "";
let entries: Entry[] = [];
let answerFile: ((file: string | null) => void) | null = null;

function join(dir: string, name: string): string {
  return dir === "" ? name : `${dir}/${name}`;
}

function parent(path: string): string {
  const at = path.lastIndexOf("/");
  return at < 0 ? "" : path.slice(0, at);
}

// フォルダと画像だけを出す
function enter(dir: string): boolean {
  const list = kingy.readDir(dir);
  if (list === null) return false;
  const key = (e: Entry): string => (e.dir ? "0" : "1") + e.name.toLowerCase();
  entries = list.filter((e: Entry): boolean => e.dir || IMAGE.test(e.name)).sort((a: Entry, b: Entry): number => (key(a) < key(b) ? -1 : key(a) > key(b) ? 1 : 0));
  dialogDir = dir;
  $("file-path").textContent = [t("userSpace"), ...dir.split("/").filter(Boolean)].join("\\");
  $("file-up").className = dir === "" ? "tool off" : "tool";
  fileList.replaceChildren(...entries.map((e: Entry): HTMLElement => {
    const item = document.createElement("k-item");
    item.textContent = e.dir ? `${e.name}/` : e.name;
    return item;
  }));
  fileList.selected = -1;
  return true;
}

function fileDialog(): Promise<string | null> {
  return new Promise((resolve: (file: string | null) => void) => {
    busy = true;
    const chosen = chosenWallpaper();
    if (!enter(chosen !== null ? parent(chosen) : WALLPAPERS)) enter("");
    answerFile = (file: string | null): void => {
      $("file-veil").className = "veil";
      answerFile = null;
      busy = false;
      $("browse").focus();
      resolve(file);
    };
    $("file-veil").className = "veil open";
    fileList.focus();
  });
}

// 選んだ項目がフォルダなら入り、画像なら決める
function pick(): void {
  const entry = entries[fileList.selected];
  if (!entry) return;
  if (entry.dir) enter(join(dialogDir, entry.name));
  else answerFile?.(join(dialogDir, entry.name));
}

fileList.addEventListener("open", pick);
$("file-ok").addEventListener("click", pick);
$("file-cancel").addEventListener("click", () => answerFile?.(null));
$("file-x").addEventListener("click", () => answerFile?.(null));
$("file-up").addEventListener("click", () => {
  if (dialogDir !== "") enter(parent(dialogDir));
});
$("browse").addEventListener("click", async () => {
  if (busy) return;
  const file = await fileDialog();
  if (file === null) return;
  wallpaper.selected = addWallpaper(file);
  update();
});

document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.key === "Escape") {
    if (answerFile) answerFile(null);
    else if (!busy) kingy.exit();
    return;
  }
  if (answering || busy) return;
  if (e.ctrlKey && e.key === "Tab") {
    step(e.shiftKey ? -1 : 1);
    e.preventDefault();
  }
});

// ウィンドウの中身を width × height にする。幅はタブがすべて入るだけ
window.resizeTo(480 + window.outerWidth - window.innerWidth, 506 + window.outerHeight - window.innerHeight);
saved = load();
show();
showVolume();
showKeyboard();
showTouchpad();
// 引数があれば、そのタブを開く
const first = tabs.find((tab: HTMLElement): boolean => tab.dataset.tab === kingy.argument) ?? tabs[0];
select(first);
first.focus();
