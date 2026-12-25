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
const server = $("server") as HTMLElement & { value: string; disabled: boolean };
const update = $("update");
const installer = $("install") as HTMLElement & { disabled: boolean };
const progress = $("progress") as HTMLElement & { value: number; max: number };
let running = false;
server.value = kingy.updateServer();

// 入れられたら再起動するので、戻ってくるのは入れられなかったときだけ
async function run(): Promise<void> {
  if (running) return;
  running = true;
  server.disabled = true;
  installer.disabled = true;
  update.textContent = t("cancel");
  progress.value = 0;
  $("received").textContent = t("connecting");
  $("download").className = "row on";
  const reason = await kingy.update(server.value, (received: number, total: number): void => {
    progress.max = total;
    progress.value = received;
    $("received").textContent = `${Math.round(received / 1024 / 1024)} / ${Math.round(total / 1024 / 1024)} MB`;
  });
  running = false;
  server.disabled = false;
  installer.disabled = false;
  update.textContent = t("run");
  $("download").className = "row";
  if (reason === "cancelled") return;
  await kingy.dialog({ text: t(reason === "memory" ? "memory_short" : reason), icon: "warning", buttons: [{ label: t("ok"), value: 0 }] });
}

update.addEventListener("click", () => {
  if (running) kingy.cancelUpdate();
  else void run();
});
server.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.key === "Enter") void run();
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
    if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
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
