import { type Alarm, load, next, parseTime, save } from "./alarms.ts";
import * as bell from "./bell.ts";
import { draw } from "./face.ts";

type Vars = Record<string, string | number>;
interface Field extends HTMLElement { value: string }
interface Check extends HTMLElement { checked: boolean }
interface Button extends HTMLElement { disabled: boolean }
interface Progress extends HTMLElement { value: number }
interface Choice { label: string; value: string }

declare const kingy: {
  t(key: string, vars?: Vars): string;
  exit(): void;
  dialog(options: { title?: string; text: string; icon?: string; buttons: Choice[]; default?: number; cancel?: number }): Promise<{ button: string; text: string }>;
};

const t = (key: string, vars?: Vars): string => kingy.t(key, vars);
const WIDTH = 400;
const HEIGHT = 320;
const SNOOZE = 5 * 60 * 1000;
const CLOCK_JUMP = 60 * 60 * 1000; // 時計がこれより大きく進められたら、間のアラームは鳴らさない
const DAYS = t("days").split(" ");

function $(id: string): HTMLElement {
  return document.getElementById(id) as HTMLElement;
}

function make(tag: string, cls: string, text = ""): HTMLElement {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  e.textContent = text;
  return e;
}

function text(id: string, value: string): void {
  const e = $(id);
  if (e.textContent !== value) e.textContent = value;
}

const two = (n: number): string => String(n).padStart(2, "0");

function warn(key: string): void {
  void kingy.dialog({ title: t("clock"), text: t(key), icon: "warning", buttons: [{ label: t("ok"), value: "" }] });
}

for (const e of Array.from(document.querySelectorAll("[data-t]")) as HTMLElement[]) e.textContent = t(e.dataset.t as string);

// ---- 時計 ----
let shownSecond = -1;

function renderClock(): void {
  const now = new Date();
  const second = Math.floor(now.getTime() / 1000);
  if (second === shownSecond) return;
  shownSecond = second;
  draw($("face") as HTMLCanvasElement, now);
  text("time", `${two(now.getHours())}:${two(now.getMinutes())}:${two(now.getSeconds())}`);
  text("date", t("date", { y: now.getFullYear(), m: now.getMonth() + 1, d: now.getDate(), w: DAYS[now.getDay()] }));
}

// ---- 知らせる ----
let ringing = 0; // 出ている知らせの数

async function ring(title: string, body: string, snooze: boolean): Promise<boolean> {
  if (ringing++ === 0) bell.start();
  const buttons = [{ label: t("stop"), value: "stop" }];
  if (snooze) buttons.push({ label: t("snooze"), value: "snooze" });
  const { button } = await kingy.dialog({ title, text: body, buttons, default: 0, cancel: 0 });
  if (--ringing === 0) bell.stop();
  return button === "snooze";
}

// ---- アラーム ----
let alarms = load();
let snoozes: { at: number; alarm: Alarm }[] = []; // at は performance.now
let checked = Date.now(); // ここまでの時刻のアラームは鳴らした
let checkedAt = performance.now(); // それを調べたとき
let editing: Alarm | null = null; // 編集しているアラーム。追加なら null

function repeat(days: number[]): string {
  const key = [...days].sort().join("");
  const names: Record<string, string> = { "": "once", "0123456": "everyday", "12345": "weekdays", "06": "weekend" };
  return names[key] ? t(names[key]) : days.map((day: number): string => DAYS[day]).join(" ");
}

// 保存できなければ、元に戻す
function store(list: Alarm[]): boolean {
  const ok = save(list);
  if (ok) alarms = list;
  else warn("saveFailed");
  renderAlarms();
  return ok;
}

function renderAlarms(): void {
  $("alarms").replaceChildren(...alarms.map((alarm: Alarm): HTMLElement => {
    const row = make("div", alarm.on ? "alarm" : "alarm off");
    const on = make("k-checkbox", "") as Check;
    on.checked = alarm.on;
    on.addEventListener("change", () => store(alarms.map(a => a === alarm ? { ...a, on: on.checked } : a)));
    const about = make("div", "about");
    if (alarm.name) about.append(make("div", "", alarm.name));
    about.append(make("div", "days", repeat(alarm.days)));
    const edit = make("k-button", "", t("edit"));
    edit.addEventListener("click", () => openEditor(alarm));
    const remove = make("k-button", "", t("delete"));
    remove.addEventListener("click", () => store(alarms.filter(a => a !== alarm)));
    row.append(on, make("div", "at", alarm.time), about, edit, remove);
    return row;
  }));
}

async function ringAlarm(alarm: Alarm): Promise<void> {
  if (await ring(alarm.name || t("alarm"), alarm.time, true)) snoozes.push({ at: performance.now() + SNOOZE, alarm });
}

function checkAlarms(): void {
  const now = Date.now();
  const at = performance.now();
  const jumped = now - checked - (at - checkedAt) > CLOCK_JUMP;
  const from = jumped ? now : Math.min(checked, now); // 時計が戻されたら、そこから数え直す
  checked = now;
  checkedAt = at;
  const due = alarms.filter(a => a.on && next(a, from) <= now);
  if (due.some(a => a.days.length === 0)) store(alarms.map(a => due.includes(a) && a.days.length === 0 ? { ...a, on: false } : a));
  const again = snoozes.filter(s => s.at <= at);
  if (again.length > 0) snoozes = snoozes.filter(s => s.at > at);
  for (const alarm of [...due, ...again.map(s => s.alarm)]) void ringAlarm(alarm);
}

const dayBoxes = DAYS.map((day: string): Check => make("k-checkbox", "", day) as Check);
$("days").append(...dayBoxes);

function showEditor(on: boolean): void {
  $("editor").hidden = !on;
  $("alarms").hidden = on;
  ($("add").parentElement as HTMLElement).hidden = on;
}

function openEditor(alarm: Alarm | null): void {
  editing = alarm;
  const now = new Date();
  ($("at") as Field).value = alarm?.time ?? `${two(now.getHours())}:${two(now.getMinutes())}`;
  ($("name") as Field).value = alarm?.name ?? "";
  dayBoxes.forEach((box: Check, day: number) => { box.checked = alarm?.days.includes(day) ?? false; });
  showEditor(true);
  $("at").focus();
}

function saveEditor(): void {
  const time = parseTime(($("at") as Field).value);
  if (time === null) return warn("badTime");
  const days = DAYS.map((_: string, day: number): number => day).filter((day: number): boolean => dayBoxes[day].checked);
  const alarm: Alarm = { time, days, name: ($("name") as Field).value.trim(), on: true };
  const rest = alarms.filter(a => a !== editing);
  const list = [...rest, alarm].sort((a: Alarm, b: Alarm): number => (a.time < b.time ? -1 : a.time > b.time ? 1 : 0));
  if (store(list)) showEditor(false);
}

$("add").addEventListener("click", () => openEditor(null));
$("save").addEventListener("click", saveEditor);
$("cancel").addEventListener("click", () => showEditor(false));
$("at").addEventListener("submit", saveEditor);
$("name").addEventListener("submit", saveEditor);
renderAlarms();

// ---- タイマー ----
let total = 0;     // 計る長さ（ms）。0 なら始めていない
let left = 0;      // 止めている間の残り
let timerEnd = 0;  // 動いている間の、終わる時刻（performance.now）。0 なら止まっている

function amount(id: string): number {
  const value = ($(id) as Field).value.normalize("NFKC").trim();
  return /^\d{1,4}$/.test(value) ? Number(value) : 0;
}

function renderTimer(): void {
  const rest = timerEnd > 0 ? Math.max(0, timerEnd - performance.now()) : left;
  const s = Math.ceil(rest / 1000);
  $("length").hidden = total > 0;
  $("left").hidden = total === 0;
  text("left", `${two(Math.floor(s / 3600))}:${two(Math.floor(s / 60) % 60)}:${two(s % 60)}`);
  const done = total > 0 ? Math.floor((total - rest) * 1000 / total) : 0;
  const progress = $("progress") as Progress;
  if (progress.value !== done) progress.value = done;
  text("timer-run", t(timerEnd > 0 ? "pause" : total > 0 ? "resume" : "start"));
  ($("timer-reset") as Button).disabled = total === 0;
}

function resetTimer(): void {
  total = left = timerEnd = 0;
  renderTimer();
}

function runTimer(): void {
  if (timerEnd > 0) {
    left = Math.max(0, timerEnd - performance.now());
    timerEnd = 0;
  } else {
    if (total === 0) total = left = ((amount("hours") * 60 + amount("minutes")) * 60 + amount("seconds")) * 1000;
    if (total > 0) timerEnd = performance.now() + left;
  }
  renderTimer();
}

function checkTimer(): void {
  if (timerEnd === 0) return;
  if (performance.now() < timerEnd) return renderTimer();
  resetTimer();
  void ring(t("timer"), t("timeUp"), false);
}

$("timer-run").addEventListener("click", runTimer);
$("timer-reset").addEventListener("click", resetTimer);
for (const id of ["hours", "minutes", "seconds"]) $(id).addEventListener("submit", runTimer);
renderTimer();

// ---- ストップウォッチ ----
let measured = 0;   // 前に止めたときまでの時間（ms）
let watchStart = 0; // 動き始めた時刻（performance.now）。0 なら止まっている
let watchTimer = 0;
let laps: number[] = []; // ラップを取ったときの時間

const elapsed = (): number => measured + (watchStart > 0 ? performance.now() - watchStart : 0);

function precise(ms: number): string {
  const c = Math.floor(ms / 10);
  return `${two(Math.floor(c / 360000))}:${two(Math.floor(c / 6000) % 60)}:${two(Math.floor(c / 100) % 60)}.${two(c % 100)}`;
}

function renderWatch(): void {
  const ms = elapsed();
  text("elapsed", precise(ms));
  text("watch-run", t(watchStart > 0 ? "pause" : ms > 0 ? "resume" : "start"));
  ($("lap") as Button).disabled = watchStart === 0;
  ($("watch-reset") as Button).disabled = ms === 0;
}

$("watch-run").addEventListener("click", () => {
  if (watchStart > 0) {
    measured = elapsed();
    watchStart = 0;
    clearInterval(watchTimer);
  } else {
    watchStart = performance.now();
    watchTimer = setInterval(renderWatch, 50);
  }
  renderWatch();
});

$("lap").addEventListener("click", () => {
  const at = elapsed();
  const row = make("div", "lap");
  row.append(make("span", "", String(laps.length + 1)), make("span", "", precise(at - (laps.at(-1) ?? 0))), make("span", "", precise(at)));
  laps.push(at);
  $("laps").prepend(row);
});

$("watch-reset").addEventListener("click", () => {
  clearInterval(watchTimer);
  measured = watchStart = 0;
  laps = [];
  $("laps").replaceChildren();
  renderWatch();
});
renderWatch();

// ---- タブ ----
const tabs = Array.from(document.querySelectorAll(".tab")) as HTMLElement[];

function select(tab: HTMLElement): void {
  for (const other of tabs) {
    const on = other === tab;
    other.className = on ? "tab on" : "tab";
    other.tabIndex = on ? 0 : -1;
  }
  for (const panel of Array.from(document.querySelectorAll(".panel")) as HTMLElement[]) {
    panel.className = panel.dataset.panel === tab.dataset.tab ? "panel on" : "panel";
  }
}

function step(by: number): void {
  const at = tabs.findIndex((tab: HTMLElement): boolean => tab.classList.contains("on"));
  const to = tabs[(at + by + tabs.length) % tabs.length];
  select(to);
  if (tabs.includes(document.activeElement as HTMLElement)) to.focus();
}

for (const tab of tabs) {
  tab.textContent = t(tab.dataset.tab as string);
  tab.addEventListener("mousedown", () => select(tab));
  tab.addEventListener("keydown", (e: KeyboardEvent) => {
    if (!e.altKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
      step(e.key === "ArrowLeft" ? -1 : 1);
      e.preventDefault();
    }
  });
}

document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.ctrlKey && e.key === "Tab") {
    step(e.shiftKey ? -1 : 1);
    e.preventDefault();
  }
});

// ---- 閉じる ----
let asking = false;

async function askClose(): Promise<void> {
  asking = true;
  const { button } = await kingy.dialog({
    title: t("clock"), text: t("askClose"), icon: "warning",
    buttons: [{ label: t("close"), value: "close" }, { label: t("cancel"), value: "" }],
  });
  asking = false;
  if (button === "close") kingy.exit();
}

window.addEventListener("beforeunload", (e: Event) => {
  if (timerEnd === 0 && snoozes.length === 0) return;
  e.preventDefault();
  if (!asking) void askClose();
});

function tick(): void {
  renderClock();
  checkAlarms();
  checkTimer();
}

window.resizeTo(WIDTH + window.outerWidth - window.innerWidth, HEIGHT + window.outerHeight - window.innerHeight);
tick();
setInterval(tick, 100);
