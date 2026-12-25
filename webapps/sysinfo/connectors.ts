// AI がツールとして呼ぶコネクタ。引数の JSON をもらって、テキストを返す
interface Usage { used: number; total: number } // KB

declare const kingy: {
  connector(name: string, fn: (request: string) => unknown): void;
  system(): { arch: string; cpu: string; usb: string; sound: string; network: string; ip: string; build: string; version: string; storage: Usage | null };
  memory(): Usage;
  display(): { width: number; height: number; scale: number };
};

const usage = (u: Usage): string => `${Math.round(u.used / 1024)} MB used of ${Math.round(u.total / 1024)} MB`;

kingy.connector("get_info", () => {
  const s = kingy.system();
  const d = kingy.display();
  return [
    `Kingy: ${s.version ? `version ${s.version}` : "candidate"}${s.build ? `, build ${s.build}` : ""}`,
    `architecture: ${s.arch}`,
    `CPU: ${s.cpu || "unknown"}`,
    `memory: ${usage(kingy.memory())}`,
    `storage: ${s.storage ? usage(s.storage) : "unknown"}`,
    `display: ${d.width}x${d.height}, scale ${d.scale}`,
    `Boot disk: ${s.usb}`,
    `sound: ${s.sound || "none"}`,
    `network: ${s.network || "none"}${s.ip ? `, IP ${s.ip}` : ""}`,
  ].join("\n");
});
