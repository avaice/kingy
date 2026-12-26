import { findRelease, type Release } from "./releases.ts";

type Vars = Record<string, string | number>;
interface Usage { used: number; total: number } // KB
interface System { arch: string; cpu: string; usb: string; sound: string; network: string; ip: string; build: string; version: string; storage: Usage | null }

interface Button { label: string; value: number }

declare const kingy: {
  t(key: string, vars?: Vars): string;
  memory(): Usage;
  system(): System;
  update(server: string, onProgress: (received: number, total: number) => void): Promise<string>;
  cancelUpdate(): void;
  updateServer(): string;
  restartInstaller(): string;
  dialog(options: { title?: string; text: string; icon?: string; buttons: Button[] }): Promise<{ button: number }>;
  exit(): void;
};

const t = (key: string, vars?: Vars): string => kingy.t(key, vars);

function $(id: string): HTMLElement {
  return document.getElementById(id) as HTMLElement;
}

const tabs = Array.from(document.querySelectorAll(".tab")) as HTMLElement[];

document.title = t("title");
for (const e of Array.from(document.querySelectorAll("[data-t]")) as HTMLElement[]) e.textContent = t(e.dataset.t as string);
for (const tab of tabs) tab.textContent = t(tab.dataset.tab as string);
$("ok").textContent = t("ok");
$("check").textContent = t("check");
$("upgrade").textContent = t("run");
$("update").textContent = t("run");
$("install").textContent = t("install");

// KB を読みやすい単位にする
function size(kb: number): string {
  if (kb >= 1024 * 1024) return `${(kb / 1024 / 1024).toFixed(1)} GB`;
  if (kb >= 1024) return `${Math.round(kb / 1024)} MB`;
  return `${kb} KB`;
}

function usage(u: Usage): string {
  return t("usage", { used: size(u.used), total: size(u.total) });
}

const system = kingy.system();
$("arch").textContent = system.arch;
$("cpu").textContent = system.cpu || t("unknown_cpu");
$("memory").textContent = usage(kingy.memory());
$("storage").textContent = system.storage ? usage(system.storage) : "";
$("usb").textContent = system.usb;
$("sound").textContent = system.sound || t("none");
$("network").textContent = system.network || t("none");
if (system.ip) $("ip").textContent = system.ip;
else $("ip-row").remove();
$("version").textContent = system.version ? t("version", { version: system.version }) : t("candidate");
if (system.build) $("build").textContent = t("build", { build: system.build });
else $("build").remove();

// ---- アップデート ----
type Control = HTMLElement & { value: string; disabled: boolean };
const server = $("server") as Control;
const [check, upgrade, update, installer] = ["check", "upgrade", "update", "install"].map(id => $(id) as Control);
const progress = $("progress") as HTMLElement & { value: number; max: number };
let release: Release | null = null;
let checking = false;
let running = false;
server.value = kingy.updateServer();
$("latest").textContent = $("version").textContent;

async function find(): Promise<void> {
  if (checking) return;
  checking = true;
  release = null;
  $("release").className = "";
  $("latest").textContent = t("checking");
  try {
    release = await findRelease(system.version, system.arch);
    $("latest").textContent = release === null ? t("up_to_date") : t(release.url === "" ? "not_ready" : "available", { version: release.version });
  } catch {
    $("latest").textContent = t("check_failed");
  }
  if (release !== null && release.url !== "") {
    $("notes").textContent = release.notes;
    $("notes").scrollTop = 0;
    $("release").className = "on";
  }
  checking = false;
}

// from は配信サーバーかパッケージの URL。入れられたら再起動するので、戻ってくるのは入れられなかったときだけ
async function run(from: string, button: Control): Promise<void> {
  if (running) return;
  running = true;
  const label = button.textContent;
  const others = [server, check, upgrade, update, installer].filter(control => control !== button);
  for (const control of others) control.disabled = true;
  button.textContent = t("cancel");
  progress.value = 0;
  $("received").textContent = t("connecting");
  $("download").className = "row on";
  const reason = await kingy.update(from, (received: number, total: number): void => {
    progress.max = total;
    progress.value = received;
    $("received").textContent = `${Math.round(received / 1024 / 1024)} / ${Math.round(total / 1024 / 1024)} MB`;
  });
  running = false;
  for (const control of others) control.disabled = false;
  button.textContent = label;
  $("download").className = "row";
  if (reason !== "cancelled") await fail(reason);
}

async function fail(reason: string): Promise<void> {
  await kingy.dialog({ text: t(reason === "memory" ? "memory_short" : reason), icon: "warning", buttons: [{ label: t("ok"), value: 0 }] });
}

async function runServer(): Promise<void> {
  if (server.value.includes("://")) await fail("address"); // kingy.update は URL も受け付ける
  else await run(server.value, update);
}

check.addEventListener("click", () => void find());
upgrade.addEventListener("click", () => {
  if (running) kingy.cancelUpdate();
  else if (release !== null) void run(release.url, upgrade);
});
update.addEventListener("click", () => {
  if (running) kingy.cancelUpdate();
  else void runServer();
});
server.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.key === "Enter") void runServer();
});

// ---- インストール ----
// 再起動できたら戻らない
async function install(): Promise<void> {
  const { button } = await kingy.dialog({ text: t("install_confirm"), buttons: [{ label: t("restart"), value: 1 }, { label: t("cancel"), value: 0 }] });
  if (button !== 1) return;
  const reason = kingy.restartInstaller();
  await kingy.dialog({ text: t(`install_${reason}`), icon: "warning", buttons: [{ label: t("ok"), value: 0 }] });
}

installer.addEventListener("click", () => void install());

// ---- タブ ----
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

$("ok").addEventListener("click", () => kingy.exit());
document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.key === "Escape") kingy.exit();
  if (e.ctrlKey && e.key === "Tab") {
    step(e.shiftKey ? -1 : 1);
    e.preventDefault();
  }
});

window.resizeTo(420 + window.outerWidth - window.innerWidth, 476 + window.outerHeight - window.innerHeight);
