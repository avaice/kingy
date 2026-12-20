// .kpkg を開くと、中のアプリを apps/ に、データを appdata/<名前>/ に入れる（kingy.unpack）
type Vars = Record<string, string | number>;
interface Info { name: string; size: number; files: number; need: number; free: number | null }
interface Button { label: string; value: number }

declare const kingy: {
  t(key: string, vars?: Vars): string;
  argument: string | null;
  packageInfo(path: string): Info | null;
  unpack(path: string, onProgress: (done: number, total: number) => void): Promise<string | null>;
  launch(app: string, argument: string): boolean;
  dialog(options: { title?: string; text: string; icon?: string; buttons: Button[] }): Promise<unknown>;
  exit(): void;
};

const t = (key: string, vars?: Vars): string => kingy.t(key, vars);

function $(id: string): HTMLElement {
  return document.getElementById(id) as HTMLElement;
}

const mb = (bytes: number): string => `${Math.ceil(bytes / 1024 / 1024)} MB`;

async function fail(reason: string, vars?: Vars): Promise<void> {
  await kingy.dialog({ text: t(reason, vars), icon: "warning", buttons: [{ label: t("ok"), value: 0 }] });
}

// 空きが足りないときは、あとどれだけ要るかを添える
function shortage(): Vars {
  const now = path === null ? null : kingy.packageInfo(path);
  return { size: mb(now === null || now.free === null ? 0 : Math.max(now.need - now.free, 0)) };
}

document.title = t("title");
for (const e of Array.from(document.querySelectorAll("[data-t]")) as HTMLElement[]) e.textContent = t(e.dataset.t as string);
window.resizeTo(360 + window.outerWidth - window.innerWidth, 150 + window.outerHeight - window.innerHeight);

const path = kingy.argument;
const info = path === null ? null : kingy.packageInfo(path);
const primary = $("primary") as HTMLElement & { disabled: boolean };
const secondary = $("secondary") as HTMLElement & { disabled: boolean };
const progress = $("progress") as HTMLElement & { value: number; max: number };
let state: "ready" | "running" | "installed" = "ready";

function show(next: typeof state): void {
  state = next;
  primary.textContent = t(state === "installed" ? "open" : "install");
  secondary.textContent = t(state === "installed" ? "close" : "cancel");
  primary.disabled = secondary.disabled = state === "running";
  $("progress-row").className = state === "running" ? "row on" : "row";
}

async function install(): Promise<void> {
  if (info === null || path === null || state !== "ready") return;
  show("running");
  progress.max = info.size;
  progress.value = 0;
  $("done").textContent = `0 / ${mb(info.size)}`;
  const reason = await kingy.unpack(path, (done: number, total: number): void => {
    progress.value = done;
    $("done").textContent = `${mb(done)} / ${mb(total)}`;
  });
  if (reason === null) {
    show("installed");
    return;
  }
  show("ready");
  if (reason !== "cancelled") await fail(reason, reason === "space" ? shortage() : undefined);
}

primary.addEventListener("click", () => {
  if (state === "installed" && info !== null) {
    kingy.launch(info.name, "");
    kingy.exit();
  } else {
    void install();
  }
});
secondary.addEventListener("click", () => {
  if (state !== "running") kingy.exit();
});
document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.key === "Escape" && state !== "running") kingy.exit();
});

if (info === null) {
  void fail("package").then(() => kingy.exit());
} else {
  $("name").textContent = info.name;
  $("size").textContent = mb(info.size);
  show("ready");
  primary.focus();
}
