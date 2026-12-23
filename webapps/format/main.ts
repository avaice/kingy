// USB メモリの中身をすべて消して、空の FAT32 にする（kingy.format。消してよいかはカーネルが聞く）
interface Disk { path: string; label: string; model: string; size: number }
interface Control extends HTMLElement { value: string; disabled: boolean }
interface Button { label: string; value: number }

declare const kingy: {
  t(key: string): string;
  disks(): Disk[];
  format(path: string, label: string): "drive" | "size" | "cancelled" | "write" | "same" | "large" | null;
  dialog(options: { text: string; icon?: string; buttons: Button[] }): Promise<unknown>;
  exit(): void;
};

const t = (key: string): string => kingy.t(key);

function $(id: string): Control {
  return document.getElementById(id) as Control;
}

const WIDTH = 360;
const HEIGHT = 130;
const MB = 1024 * 1024;
const NAME = /^(?! )[A-Za-z0-9 _-]{0,11}$/;

let disks: Disk[] = [];
let done = false;

// カーネルの確認と同じ書き方
function size(bytes: number): string {
  if (bytes >= 2 ** 41) return "2 TB+";
  const mb = Math.ceil(bytes / MB);
  return mb < 1024 ? `${mb} MB` : `${Math.round(mb / 1024)} GB`;
}

function show(): void {
  $("done").textContent = done ? t("done") : "";
  $("primary").textContent = t("format");
  $("secondary").textContent = t(done ? "close" : "cancel");
  $("primary").disabled = $("name").disabled = disks.length === 0;
  $("disk").disabled = disks.length === 0;
}

// 選んでいる USB メモリの、今の名前を入れておく（使えない文字があれば空）
function choose(): void {
  const label = disks.find(d => d.path === $("disk").value)?.label ?? "";
  $("name").value = NAME.test(label) ? label : "";
}

function refresh(): void {
  const now = kingy.disks();
  if (JSON.stringify(now) === JSON.stringify(disks)) return;
  const same = (d: Disk): boolean => now.some(n => n.path === d.path && n.size === d.size && n.label === d.label);
  const kept = disks.find(d => d.path === $("disk").value && same(d));
  disks = now;
  done = false;
  render(kept?.path ?? disks[0]?.path ?? "");
  if (kept === undefined) choose();
}

function render(path: string): void {
  const items = disks.length === 0 ? [["", t("none")]] : disks.map(d => [d.path, `${d.label || d.model || t("usbDrive")} (${size(d.size)})`]);
  $("disk").replaceChildren(...items.map(([value, label]) => {
    const option = document.createElement("option");
    option.setAttribute("value", value);
    option.textContent = label;
    return option;
  }));
  $("disk").value = path;
  show();
}

async function fail(reason: string): Promise<void> {
  await kingy.dialog({ text: t(reason), icon: "warning", buttons: [{ label: t("ok"), value: 0 }] });
}

function run(): void {
  const path = $("disk").value;
  if (path === "") return;
  if (!NAME.test($("name").value)) {
    void fail("badName");
    return;
  }
  const reason = kingy.format(path, $("name").value);
  if (reason === "cancelled") return;
  disks = kingy.disks();
  done = reason === null;
  render(disks.some(d => d.path === path) ? path : disks[0]?.path ?? "");
  choose();
  if (reason !== null) void fail(reason);
}

document.title = t("title");
for (const e of Array.from(document.querySelectorAll("[data-t]")) as HTMLElement[]) e.textContent = t(e.dataset.t as string);
window.resizeTo(WIDTH + window.outerWidth - window.innerWidth, HEIGHT + window.outerHeight - window.innerHeight);

$("disk").addEventListener("change", () => {
  done = false;
  show();
  choose();
});
$("name").addEventListener("input", () => {
  done = false;
  show();
});
$("name").addEventListener("submit", run);
$("primary").addEventListener("click", run);
$("secondary").addEventListener("click", () => kingy.exit());
document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.key === "Escape") kingy.exit();
});

render("");
refresh();
setInterval(refresh, 2000);
$("name").focus();
