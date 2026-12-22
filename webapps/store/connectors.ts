// main.ts が呼ぶコネクタ。GitHub Releases は CORS を許可しないので、画面の fetch では .kpkg を取れない。
// 呼んでいる間は画面が止まるので、download は少しずつ受け取って分けて書き、join でまとめて確かめる
import { RELEASES, validId } from "./catalog.ts";
import { DIR, packagePath, partPath, validRun } from "./files.ts";

declare const kingy: {
  connector(name: string, fn: (request: string) => unknown): void;
  readBytes(path: string): Uint8Array | null;
  writeFile(path: string, data: Uint8Array): boolean;
  createDir(path: string): boolean;
  remove(path: string): boolean;
};

const PART_SIZE = 1 << 20;
const PART_MS = 2000; // 1 回に受け取り続ける時間の目安
const TIMEOUT_MS = 15000;

// { id, run, url, size, part, from }: from バイト目から受け取り、part 番目のファイルに書く。受け取った量を返す
kingy.connector("download", async (request: string) => {
  const { id, run, url, size, part, from } = JSON.parse(request);
  if (!validId(id) || !validRun(run) || !String(url).startsWith(RELEASES) || !Number.isSafeInteger(part)) return "error: request";
  const length = Math.min(PART_SIZE, size - from);
  const response = await fetch(url, {
    headers: { Range: `bytes=${from}-${from + length - 1}` }, cache: "no-store", signal: AbortSignal.timeout(TIMEOUT_MS),
  });
  if (response.body === null || response.status !== 206 && !(response.status === 200 && from === 0)) return "error: download";

  const data = new Uint8Array(length);
  const reader = response.body.getReader();
  const start = performance.now();
  let received = 0;
  while (received < length && (received === 0 || performance.now() - start < PART_MS)) {
    const { done, value } = await reader.read();
    if (done) break;
    const chunk = value.subarray(0, length - received);
    data.set(chunk, received);
    received += chunk.length;
  }
  void reader.cancel().catch(() => {});
  if (received === 0) return "error: download";
  kingy.createDir("appdata");
  kingy.createDir(DIR);
  return kingy.writeFile(partPath(id, run, part), data.subarray(0, received)) ? String(received) : "error: write";
});

// { id, run, parts, size, sha256 }: 分けたファイルをまとめ、大きさと SHA-256 が合えば .kpkg にする
kingy.connector("join", async (request: string) => {
  const { id, run, parts, size, sha256 } = JSON.parse(request);
  if (!validId(id) || !validRun(run)) return "error: request";
  let data: Uint8Array;
  try {
    data = new Uint8Array(size);
  } catch {
    return "error: memory";
  }
  let at = 0;
  for (let part = 0; part < parts; part++) {
    const bytes = kingy.readBytes(partPath(id, run, part));
    if (bytes === null) return "error: read";
    if (at + bytes.length > size) return "error: verify";
    data.set(bytes, at);
    at += bytes.length;
    kingy.remove(partPath(id, run, part));
  }
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", data));
  const hex = Array.from(digest, b => b.toString(16).padStart(2, "0")).join("");
  if (at !== size || hex !== sha256) return "error: verify";
  return kingy.writeFile(packagePath(id, run), data) ? "ok" : "error: write";
});
