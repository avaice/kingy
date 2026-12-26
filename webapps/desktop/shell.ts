// シェル：画面の下のバー、スタートメニュー、アプリの右クリックのメニュー、バッテリー・通信・音量の表示。
// バーとメニューは、ほかのウィンドウより前に出す（overlay）。その上のポインターは、前面でなくてもここに届く
import { isDialogOpen, showDialog } from "./dialog.ts";
import { setOverlay } from "./overlay.ts";
import { type Shot, cancelPick, copyScreen, isPicking, pick } from "./shot.ts";
import { appearance, desktopIcon, updateFrames } from "./frames.ts";
import { split } from "./fs.ts";
import { type Found, closeSearch, searchFiles, stopSearch } from "./search.ts";

type Vars = Record<string, string | number>;
interface Win { task: number; app: string; foreground: boolean; minimized: boolean; top: boolean; fixed: boolean; maximized: boolean; width: number }
interface Connection { app: string; localPort: number; address: string; port: number } // address と port は相手
interface App { name: string; title: string }

declare const kingy: {
  t(key: string, vars?: Vars): string;
  launch(app: string, argument?: string): boolean;
  open(path: string): number; // 0 開いた、1 アプリがない、2 開けなかった、3 開くアプリの権限がない
  readFile(path: string): string | null;
  appTitle(path: string): string | null;
  writeFile(path: string, text: string): boolean;
  memory(): { used: number; total: number };
  revision(): string;
  audio: { volume(): { value: number; max: number; muted: boolean } };
  shell: {
    windows(): Win[];
    focus(task: number): boolean;
    minimize(task: number): boolean;
    close(task: number): boolean;
    apps(): App[];
    reserve(height: number): boolean;
    netLights(): number[];
    connections(): Connection[];
    battery(): { ac: boolean; percent: number; minutes: number | null } | null; // minutes は使える残り時間
    power(restart: boolean): void;
    sleep(): void;
    screenshot(): Shot | null; // キーが押されていれば、そのときの画面
  };
};

const t = (key: string, vars?: Vars): string => kingy.t(key, vars);
const $ = (id: string): HTMLElement => document.getElementById(id) as HTMLElement;

const BAR = 28; // バーの高さ。窓はその上に置かれる
const START_INI = "system/config/start.ini"; // pinned=browser,explorer と recent=memo,player
const DEFAULT_PINNED = ["webtraveler", "explorer", "chat"];
const MAX_PINNED = 8;
const MAX_RECENT = 8;
const VOLUME_MS = 2000;

const bar = $("bar");
const startButton = $("start-button");
const pinsBox = $("pins");
const pinLine = $("pin-line");
const tasksBox = $("tasks");
const netBox = $("net");
const lightsBox = $("lights");
const netInfo = $("net-info");
const memBox = $("mem");
const memFill = $("mem-fill");
const batteryBox = $("battery");
const batteryFill = $("battery-fill");
const batteryInfo = $("battery-info");
const batteryPercent = $("battery-percent");
const batteryTime = $("battery-time");
const clock = $("clock");
const startMenu = $("start");
const startLeft = $("start-left");
const listBox = $("start-list");
const allRow = $("start-all");
const search = $("start-search") as HTMLInputElement;
const picture = $("start-picture") as HTMLImageElement;
const placesBox = $("start-places");
const shutdown = $("shutdown");
const more = $("more");
const restart = $("restart");
const sleep = $("sleep");
const appMenu = $("app-menu");
const volumeBox = $("volume");

let apps: App[] = [];
let windows: Win[] = [];
let shownWindows = "";
let pinned: string[] = [];
let recent: string[] = [];
const icons = new Map<string, string | null>();

function icon(name: string, size: number): string | null {
  const key = `${name}/${size}`;
  if (!icons.has(key)) icons.set(key, desktopIcon(name, size));
  return icons.get(key) ?? null;
}

// 一覧に出ないアプリ（インストーラーなど）の名前は、アプリのファイルから読む
const hiddenTitles = new Map<string, string>();
function title(name: string): string {
  const listed = apps.find(a => a.name === name)?.title;
  if (listed !== undefined) return listed;
  if (!hiddenTitles.has(name)) hiddenTitles.set(name, kingy.appTitle(`apps/${name}`) ?? name);
  return hiddenTitles.get(name) as string;
}
const exists = (name: string): boolean => apps.some(a => a.name === name);

function img(src: string | null, size: number): HTMLImageElement {
  const node = document.createElement("img");
  node.setAttribute("alt", "");
  node.setAttribute("width", String(size));
  node.setAttribute("height", String(size));
  if (src !== null) node.setAttribute("src", src);
  return node;
}

// ---- 重ねる矩形 ----
// スタートメニューは透かし、左の一覧だけ透かさずに上に重ねる
function syncOverlay(): void {
  const area = (box: HTMLElement, glass = false) => {
    const { x, y, width, height } = box.getBoundingClientRect();
    return { x, y, width, height, glass };
  };
  const areas = [area(bar)];
  if (isStartOpen()) areas.push(area(startMenu, true), area(startLeft));
  for (const box of [appMenu, batteryInfo, netInfo, volumeBox]) if (box.classList.contains("open")) areas.push(area(box));
  setOverlay("shell", areas);
}

// ---- 固定したアプリと最近開いたアプリ ----
function loadStart(): void {
  const text = kingy.readFile(START_INI);
  const value = (key: string): string[] | null => {
    const line = text?.split("\n").find(l => l.trim().startsWith(`${key}=`));
    return line === undefined ? null : line.slice(line.indexOf("=") + 1).split(",").map(s => s.trim()).filter(exists);
  };
  pinned = (value("pinned") ?? DEFAULT_PINNED.filter(exists)).slice(0, MAX_PINNED);
  recent = (value("recent") ?? []).slice(0, MAX_RECENT);
}

function saveStart(): void {
  kingy.writeFile(START_INI, `pinned=${pinned.join(",")}\nrecent=${recent.join(",")}\n`);
}

function togglePin(name: string): void {
  if (pinned.includes(name)) pinned = pinned.filter(n => n !== name);
  else if (pinned.length < MAX_PINNED) pinned.push(name);
  saveStart();
  renderBar();
  if (startMenu.classList.contains("open")) fillRows();
}

// 開いたアプリを、最近開いたアプリの先頭にする
function remember(name: string): void {
  if (pinned.includes(name) || recent[0] === name) return;
  recent = [name, ...recent.filter(n => n !== name)].slice(0, MAX_RECENT);
  saveStart();
}

// ---- フォーカス ----
// メニューを開いている間は、キーを受け取るためにシェルが前に出る。閉じたら前にいた窓に戻す
let back: number | null = null;
let holding = false;

function hold(): void {
  if (holding) return;
  holding = true;
  back = windows.find(w => w.top)?.task ?? null;
  kingy.shell.focus(0);
}

function release(restore: boolean): void {
  if (!holding || startMenu.classList.contains("open") || appMenu.classList.contains("open") || info !== null || isPicking()) return;
  holding = false;
  if (restore && back !== null) kingy.shell.focus(back);
  back = null;
}

// ---- バー ----
function button(className: string, children: Node[], run: () => void, menu: (x: number) => void): HTMLElement {
  const node = document.createElement("div");
  node.className = className;
  node.append(...children);
  node.addEventListener("click", run);
  node.addEventListener("contextmenu", (e: MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    menu(e.clientX);
  });
  return node;
}

function renderBar(): void {
  pinsBox.textContent = "";
  for (const name of pinned) {
    pinsBox.append(button("pin", [img(icon(name, 16), 16)], () => launch(name), x => openAppMenu(name, x, bar.offsetTop)));
  }
  pinLine.classList.toggle("open", pinned.length > 0);
  tasksBox.textContent = "";
  for (const w of windows) {
    const label = document.createElement("span");
    label.textContent = title(w.app);
    const front = w.foreground && !w.minimized;
    const run = (): void => void (front ? kingy.shell.minimize(w.task) : kingy.shell.focus(w.task));
    const task = button(front ? "task front" : "task", [img(icon(w.app, 16), 16), label], run, x => openAppMenu(w.app, x, bar.offsetTop));
    task.id = "task-" + w.task;
    tasksBox.append(task);
  }
}

startButton.addEventListener("click", () => toggleStart());
memBox.addEventListener("click", () => {
  const open = windows.find(w => w.app === "taskmgr");
  if (open) kingy.shell.focus(open.task);
  else kingy.launch("taskmgr", "");
});

// 通信のランプ（上の段が 0〜3 番、下の段が 4〜7 番）
const lights = Array.from({ length: 8 }, () => {
  const node = document.createElement("i");
  lightsBox.append(node);
  return node;
});

function updateTray(): void {
  kingy.shell.netLights().forEach((light, i) => {
    lights[i].className = ["", "open", "busy"][light] ?? "";
  });
  if (info?.box === netInfo) updateConnections();
}

function updateSlow(): void {
  const { used, total } = kingy.memory();
  memFill.style.width = `${total > 0 ? Math.round((used / total) * 100) : 0}%`;
  updateBattery();
  const now = new Date();
  clock.textContent = `${String(now.getHours()).padStart(2, "0")}:${String(now.getMinutes()).padStart(2, "0")}`;
}

// ---- バーの表示を押すと出る、くわしい内容 ----
interface Info { button: HTMLElement; box: HTMLElement }
let info: Info | null = null; // 開いているもの

function closeInfo(restore = true): void {
  if (info === null) return;
  info.box.classList.remove("open");
  info.button.classList.remove("on");
  info = null;
  syncOverlay();
  release(restore);
}

function addInfo(button: HTMLElement, box: HTMLElement, update: () => void): void {
  button.addEventListener("click", () => {
    if (info?.box === box) return closeInfo();
    hold();
    update();
    info = { button, box };
    box.classList.add("open");
    button.classList.add("on");
    box.style.right = `${document.body.clientWidth - button.getBoundingClientRect().right}px`;
    syncOverlay();
  });
}

// ---- 通信 ----
let shownConnections = "";

function updateConnections(): void {
  const list = kingy.shell.connections();
  const key = JSON.stringify(list);
  if (key === shownConnections) return;
  shownConnections = key;
  const row = (className: string, app: Node[], port: string, remote: string): HTMLElement => {
    const node = document.createElement("div");
    node.className = className;
    const name = span("", "net-app");
    name.append(...app);
    node.append(name, span(port, "net-port"), span(remote, "net-remote"));
    return node;
  };
  netInfo.textContent = list.length ? "" : t("netNone");
  if (list.length) netInfo.append(row("net-row head", [span(t("netApp"))], t("netPort"), t("netRemote")));
  for (const c of list) netInfo.append(row("net-row", [img(icon(c.app, 16), 16), span(title(c.app))], String(c.localPort), `${c.address}:${c.port}`));
  if (info?.box === netInfo) syncOverlay(); // 大きさが変わる
}

addInfo(netBox, netInfo, updateConnections);
netInfo.addEventListener("mousedown", (e: MouseEvent) => e.stopPropagation()); // 接続先を選ぶドラッグで、デスクトップの範囲選択を始めない

// ---- バッテリー ----
function updateBattery(): void {
  const battery = kingy.shell.battery();
  batteryBox.classList.toggle("open", battery !== null);
  if (battery === null) {
    if (info?.box === batteryInfo) closeInfo();
  } else {
    const percent = battery.percent;
    batteryFill.style.width = `${percent}%`;
    batteryBox.classList.toggle("low", !battery.ac && percent <= 15);
    batteryBox.classList.toggle("ac", battery.ac);
    batteryPercent.textContent = `${percent}%`;
    batteryTime.textContent = battery.ac ? t("batteryAc") : battery.minutes === null ? t("batteryCalculating") : timeLeft(battery.minutes);
    if (info?.box === batteryInfo) syncOverlay(); // 文字の幅が変わる
  }
}

function timeLeft(minutes: number): string {
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  if (h === 0) return t("batteryMinutes", { m });
  return m === 0 ? t("batteryWholeHours", { h }) : t("batteryHours", { h, m });
}

addInfo(batteryBox, batteryInfo, updateBattery);

// ---- 窓の一覧 ----
function updateWindows(): void {
  windows = kingy.shell.windows();
  const key = JSON.stringify(windows);
  if (key !== shownWindows) {
    shownWindows = key;
    renderBar();
  }
  updateFrames(windows, title, updateWindows);
}

// ---- 音量 ----
let volumeSeen = "";
let volumeTimer = 0;

function checkVolume(): void {
  const volume = kingy.audio.volume();
  const key = `${volume.value}/${volume.max}/${volume.muted}`;
  if (volumeSeen === "") volumeSeen = key;
  if (key === volumeSeen) return;
  volumeSeen = key;
  if (startMenu.classList.contains("open")) return;
  const pad = (n: number): string => String(n).padStart(2, "0");
  volumeBox.textContent = volume.muted ? "VOL: MUTE" : `VOL: ${pad(volume.value)}/${pad(volume.max)}`;
  volumeBox.classList.add("open");
  syncOverlay();
  clearTimeout(volumeTimer);
  volumeTimer = setTimeout(() => {
    volumeBox.classList.remove("open");
    syncOverlay();
  }, VOLUME_MS);
}

// ---- アプリの右クリックのメニュー ----
let menuApp = "";

function openAppMenu(name: string, x: number, bottom: number): void {
  hold();
  menuApp = name;
  const entry = appMenu.firstElementChild as HTMLElement;
  const on = pinned.includes(name);
  entry.textContent = t(on ? "unpin" : "pin");
  entry.classList.toggle("off", !on && pinned.length >= MAX_PINNED);
  appMenu.classList.add("open");
  appMenu.style.left = `${Math.max(0, Math.min(x, document.body.clientWidth - appMenu.offsetWidth))}px`;
  appMenu.style.top = `${Math.max(0, bottom - appMenu.offsetHeight)}px`;
  syncOverlay();
}

function closeAppMenu(restore = true): void {
  if (!appMenu.classList.contains("open")) return;
  appMenu.classList.remove("open");
  syncOverlay();
  release(restore);
}

(appMenu.firstElementChild as HTMLElement).addEventListener("click", () => {
  if ((appMenu.firstElementChild as HTMLElement).classList.contains("off")) return;
  closeAppMenu();
  togglePin(menuApp);
});

// ---- スタートメニュー ----
let showAll = false;
interface Row { run: () => void; app?: string }
let rows: (Row | null)[] = []; // 左の列のアプリとファイル（null は区切りと見出し）
let section = ""; // 検索の結果の、最後の見出し
let hot = -1; // キーで選んでいる行
let powerHot = 0; // キーで選んでいる電源のボタン（1 がシャットダウン、2 が再起動、3 がスリープ）

export function isStartOpen(): boolean {
  return startMenu.classList.contains("open");
}

function toggleStart(): void {
  if (isStartOpen()) closeStart();
  else openStart();
}

function openStart(): void {
  closeAppMenu(false);
  closeInfo(false);
  hold();
  apps = kingy.shell.apps();
  hiddenTitles.clear();
  loadStart();
  showAll = false;
  search.value = "";
  openMore(false);
  fillRows();
  fillPlaces();
  startMenu.classList.add("open");
  startButton.classList.add("on");
  syncOverlay();
  search.focus();
}

function closeStart(restore = true): void {
  if (!isStartOpen()) return;
  closeAppMenu(false);
  closeSearch();
  search.blur(); // 次に開いたときの focus で、また入力できるようにする
  startMenu.classList.remove("open");
  startButton.classList.remove("on");
  syncOverlay();
  release(restore);
}

// 大文字と小文字、ひらがなとカタカナを区別しない
function fold(text: string): string {
  return text.toLowerCase().replace(/[\u30a1-\u30f6]/g, c => String.fromCharCode(c.charCodeAt(0) - 0x60));
}

function addRow(node: HTMLElement, row: Row | null): void {
  const i = rows.length;
  rows.push(row);
  if (row !== null) {
    node.className = "row";
    node.addEventListener("mouseover", () => setHot(i));
    node.addEventListener("click", row.run);
  }
  listBox.append(node);
}

function addLine(className: string, text = ""): void {
  const node = document.createElement("div");
  node.className = className;
  node.textContent = text;
  addRow(node, null);
}

function addHead(key: string): void {
  if (section === key) return;
  section = key;
  addLine("head", t(key));
}

function span(text: string, className = ""): HTMLElement {
  const node = document.createElement("span");
  node.className = className;
  node.textContent = text;
  return node;
}

function addApp(name: string, size: number): void {
  const node = document.createElement("div");
  node.append(img(icon(name, size), size), span(title(name)));
  node.addEventListener("contextmenu", (e: MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    openAppMenu(name, e.clientX, e.clientY);
  });
  addRow(node, { run: () => launch(name, "", true), app: name });
}

function addFile(file: Found): void {
  addHead(file.inside ? "contents" : "files");
  const node = document.createElement("div");
  const kind = file.dir ? "folder" : /\.(txt|ini|json|md|log|html?)$/i.test(file.name) ? "text-file" : "file";
  node.setAttribute("title", file.path);
  node.append(img(`icons/${kind}-16.png`, 16), span(file.name), span(split(file.path)[0], "where"));
  addRow(node, { run: () => openFile(file) });
  if (hot < 0 && powerHot === 0) setHot(rows.length - 1);
}

function fillRows(): void {
  const query = search.value.trim();
  const small = showAll || query !== "";
  stopSearch();
  rows = [];
  section = "";
  listBox.classList.toggle("small", small);
  listBox.textContent = "";
  if (small) {
    const key = fold(query);
    const found = apps.filter(a => key === "" || fold(a.title).includes(key) || fold(a.name).includes(key)).sort((a, b) => (a.title < b.title ? -1 : a.title > b.title ? 1 : 0));
    if (query !== "" && found.length) addHead("apps");
    for (const app of found) addApp(app.name, 16);
  } else {
    const later = recent.filter(n => !pinned.includes(n));
    for (const name of pinned) addApp(name, 32);
    if (later.length && pinned.length) addLine("sep");
    for (const name of later) addApp(name, 32);
  }
  allRow.lastElementChild!.textContent = t(showAll && query === "" ? "back" : "allApps");
  allRow.classList.toggle("back", showAll && query === "");
  setHot(query === "" ? -1 : rows.findIndex(row => row !== null));
  if (query !== "") searchFiles(query, addFile);
}

function setHot(i: number): void {
  setPowerHot(0);
  hot = i;
  Array.from(listBox.children).forEach((node, n) => node.classList.toggle("hot", n === i));
  showPicture(rows[i]?.app ?? null);
  if (i < 0) return;
  // 見出しのすぐ下の行なら、見出しも見せる
  if (rows[i - 1] === null) listBox.children[i - 1].scrollIntoView({ block: "nearest" });
  listBox.children[i]?.scrollIntoView({ block: "nearest" });
}

// シャットダウンの上に、再起動とスリープを出す
function openMore(open: boolean): void {
  for (const node of [restart, sleep]) node.classList.toggle("open", open);
  more.classList.toggle("on", open);
}

function runSleep(): void {
  closeStart();
  kingy.shell.sleep();
}

function setPowerHot(n: number): void {
  powerHot = n;
  if (n >= 2) openMore(true);
  shutdown.classList.toggle("hot", n === 1);
  restart.classList.toggle("hot", n === 2);
  sleep.classList.toggle("hot", n === 3);
}

function showPicture(name: string | null): void {
  const src = name === null ? null : icon(name, 32);
  picture.setAttribute("src", src ?? "icons/kingy.png");
  picture.classList.toggle("app", src !== null);
}

// ユーザースペース・ダウンロード（エクスプローラーで開く）、区切り、設定・タスクマネージャー・システム
function fillPlaces(): void {
  placesBox.textContent = "";
  const add = (label: string, name: string, argument: string): void => {
    const node = document.createElement("div");
    node.className = "place";
    node.textContent = label;
    node.addEventListener("mouseover", () => showPicture(name));
    node.addEventListener("mouseout", () => showPicture(null));
    node.addEventListener("click", () => launch(name, argument, true));
    placesBox.append(node);
  };
  const hasExplorer = exists("explorer");
  if (hasExplorer) {
    add(t("userSpace"), "explorer", "");
    add(t("downloads"), "explorer", "downloads");
  }
  const system = ["settings", "taskmgr", "sysinfo"].filter(exists);
  if (hasExplorer && system.length) {
    const sep = document.createElement("div");
    sep.className = "sep";
    placesBox.append(sep);
  }
  for (const name of system) add(title(name), name, "");
}

function launch(name: string, argument = "", fromStart = false): void {
  closeStart(false);
  closeAppMenu(false);
  release(false);
  if (fromStart) remember(name);
  kingy.launch(name, argument);
}

function openFile({ path, dir }: Found): void {
  closeStart(false);
  release(false);
  const result = dir ? (kingy.launch("explorer", path) ? 0 : 2) : kingy.open(path);
  if (result !== 0) void showDialog({ title: t("title"), text: t(result === 1 ? "noApp" : "openFailed"), icon: "warning", buttons: [{ label: t("ok"), value: "" }] });
}

allRow.addEventListener("click", () => {
  // 検索中なら、検索をやめてすべてのアプリを出す
  showAll = !showAll || search.value !== "";
  search.value = "";
  fillRows();
  search.focus();
});
search.addEventListener("input", fillRows);
shutdown.addEventListener("click", () => kingy.shell.power(false));
restart.addEventListener("click", () => kingy.shell.power(true));
sleep.addEventListener("click", runSleep);
more.addEventListener("click", () => openMore(!restart.classList.contains("open")));

// ---- キーとポインター ----
// メニューを開いている間のキーは、デスクトップのキー操作より先に受け取る
document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.key === "Meta") {
    e.stopPropagation();
    e.preventDefault();
    return toggleStart();
  }
  if (appMenu.classList.contains("open")) {
    e.stopPropagation();
    if (e.key === "Escape") closeAppMenu();
    return;
  }
  if (info !== null) {
    e.stopPropagation();
    if (e.key === "Escape") closeInfo();
    return;
  }
  if (!isStartOpen()) return;
  e.stopPropagation();
  const real = rows.map((row, i) => (row === null ? -1 : i)).filter(i => i >= 0);
  const step = (by: number): void => {
    e.preventDefault();
    if (!real.length) return;
    const at = real.indexOf(hot);
    setHot(real[at < 0 ? (by > 0 ? 0 : real.length - 1) : Math.max(0, Math.min(real.length - 1, at + by))]);
  };
  switch (e.key) {
    case "Escape": return closeStart();
    case "ArrowDown": return step(1);
    case "ArrowUp": return step(-1);
    case "ArrowRight":
      // 検索の欄で文字の間を動けるうちは、欄に任せる
      if (powerHot === 0 && (search.selectionStart !== search.value.length || search.selectionEnd !== search.value.length)) return;
      e.preventDefault();
      if (powerHot === 0) {
        hot = -1;
        Array.from(listBox.children).forEach(node => node.classList.remove("hot"));
        showPicture(null);
      }
      return setPowerHot(Math.min(3, powerHot + 1));
    case "ArrowLeft":
      if (powerHot === 0) return;
      e.preventDefault();
      return setPowerHot(powerHot - 1);
    case "Enter":
      e.preventDefault();
      if (powerHot === 3) runSleep();
      else if (powerHot) kingy.shell.power(powerHot === 2);
      else rows[hot]?.run();
      return;
  }
}, true);

// シェルの外（デスクトップの地）を押したら、メニューを閉じる。ほかの窓を押したときは blur で閉じる
document.addEventListener("mousedown", (e: MouseEvent) => {
  const inside = (box: HTMLElement): boolean => box.contains(e.target as Node);
  if (isStartOpen() && !inside(startMenu) && !inside(startButton) && !inside(appMenu)) closeStart(false);
  if (appMenu.classList.contains("open") && !inside(appMenu)) closeAppMenu(false);
  if (info !== null && !inside(info.box) && !inside(info.button)) closeInfo(false);
}, true);

// バーとメニューの上の右クリックは、デスクトップのメニューにしない
for (const box of [bar, startMenu, appMenu, batteryInfo, netInfo]) {
  box.addEventListener("contextmenu", (e: MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
  });
}

window.addEventListener("blur", () => {
  holding = false;
  closeStart(false);
  closeAppMenu(false);
  closeInfo(false);
  cancelPick(false);
});

// ---- スクリーンショット ----
function checkScreenshot(): void {
  const shot = kingy.shell.screenshot();
  if (shot === null) return;
  if (!shot.select) return copyScreen(shot);
  if (isPicking() || isDialogOpen()) return;
  closeStart(false);
  closeAppMenu(false);
  closeInfo(false);
  hold();
  pick(shot, release);
}

// ---- 始める ----
for (const node of Array.from(document.querySelectorAll("[data-text]"))) node.textContent = t(node.getAttribute("data-text") ?? "");
startButton.prepend(img("icons/kingy-start-16.png", 16));
search.setAttribute("placeholder", t("search"));
const loadAppearance = (): void => appearance(kingy.readFile("system/config/glass.ini") ?? "");
loadAppearance();
kingy.shell.reserve(BAR);
apps = kingy.shell.apps();
loadStart();
updateWindows();
updateTray();
updateSlow();
syncOverlay();

let tick = 0;
let revision = kingy.revision();
setInterval(() => {
  updateWindows();
  checkScreenshot();
  if (++tick % 3 === 0) updateTray();
  const now = kingy.revision();
  if (now !== revision) {
    revision = now;
    loadAppearance();
    checkVolume();
    // ほかのアプリ（AI のコネクタなど）が固定を変えたとき
    const before = `${pinned}/${recent}`;
    loadStart();
    if (`${pinned}/${recent}` !== before) {
      renderBar();
      if (startMenu.classList.contains("open")) fillRows();
    }
  }
  if (tick % 10 === 0) updateSlow();
}, 100);
