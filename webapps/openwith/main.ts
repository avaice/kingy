// kingy.argument のファイルを開くアプリを選ぶ。開けるアプリが 2 つ以上あって選んでいないとき（apps/kingy の open）と、
// エクスプローラーとデスクトップの「プログラムから開く」から開く
type Vars = Record<string, string | number>;
interface App { name: string; title: string; chosen: boolean }
interface List extends HTMLElement { selected: number }
interface Check extends HTMLElement { checked: boolean }

declare const kingy: {
  t(key: string, vars?: Vars): string;
  argument: string | null;
  openers(path: string): App[];
  readFile(path: string): string | null;
  writeFile(path: string, text: string): boolean;
  launch(app: string, argument: string): boolean;
  dialog(options: { title?: string; text: string; icon?: string; buttons: { label: string; value: string }[] }): Promise<unknown>;
  exit(): void;
};

const ASSOCIATIONS = "system/config/associations.ini"; // 拡張子=apps/ の名前
const t = (key: string, vars?: Vars): string => kingy.t(key, vars);
const $ = (id: string): HTMLElement => document.getElementById(id) as HTMLElement;

const path = kingy.argument ?? "";
const file = path.slice(path.lastIndexOf("/") + 1);
const extension = file.slice(file.lastIndexOf(".") + 1).toLowerCase();
const apps = kingy.openers(path);
const list = $("apps") as List;
const always = $("always") as Check;
const openButton = $("open") as HTMLElement & { disabled: boolean };
let busy = false;

async function warn(key: string): Promise<void> {
  busy = true;
  await kingy.dialog({ title: t("title"), text: t(key), icon: "warning", buttons: [{ label: t("ok"), value: "" }] });
  busy = false;
}

function save(app: string): boolean {
  const lines = (kingy.readFile(ASSOCIATIONS) ?? "").split("\n").filter(line => line.trim() !== "" && line.split("=")[0].trim() !== extension);
  return kingy.writeFile(ASSOCIATIONS, [...lines, `${extension}=${app}`].join("\n") + "\n");
}

async function open(): Promise<void> {
  const app = apps[list.selected];
  if (busy || app === undefined) return;
  if (always.checked && !app.chosen && !save(app.name)) await warn("saveFailed");
  if (kingy.launch(app.name, path)) kingy.exit();
  else await warn("openFailed");
}

document.title = t("title");
window.resizeTo(320 + window.outerWidth - window.innerWidth, 240 + window.outerHeight - window.innerHeight);
$("name").textContent = file;
openButton.textContent = t("open");
$("cancel").textContent = t("cancel");
always.textContent = t("always", { extension });
for (const app of apps) {
  const item = document.createElement("k-item");
  item.textContent = app.title;
  list.append(item);
}
const chosen = apps.findIndex(app => app.chosen);
list.selected = Math.max(chosen, 0);
// 選んでいない種類は、聞くのを 1 回だけにする
always.checked = chosen < 0 && apps.length > 1;

openButton.addEventListener("click", () => void open());
$("cancel").addEventListener("click", () => kingy.exit());
list.addEventListener("open", () => void open());
list.addEventListener("change", () => {
  openButton.disabled = list.selected < 0; // 空いている所を押すと、選択が外れる
});
always.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.key === "Enter") void open();
});
document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (!busy && e.key === "Escape") kingy.exit();
});

if (apps.length === 0) void warn("noApp").then(() => kingy.exit());
else list.focus();
