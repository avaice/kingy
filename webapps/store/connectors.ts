// main.ts が呼ぶコネクタ。GitHub Releases は CORS を許可しないので、画面の fetch では .kpkg を取れない。
// 呼んでいる間は画面が止まるので、download は少しずつ受け取って書き足し、verify で少しずつ確かめる
import { RELEASES, validId } from "./catalog.ts";
import { DIR, packagePath, validRun } from "./files.ts";

declare const kingy: {
  connector(name: string, fn: (request: string) => unknown): void;
  readBytes(path: string, offset: number, length: number): Uint8Array | null;
  writeFile(path: string, data: Uint8Array): boolean;
  appendFile(path: string, data: Uint8Array): boolean;
  createDir(path: string): boolean;
};

const PART_SIZE = 4 << 20;
const PART_MS = 2000; // 1 回に受け取り続ける時間の目安
const TIMEOUT_MS = 15000;

// { id, run, url, size, from }: from バイト目から受け取り、ファイルに書き足す。受け取った量を返す
kingy.connector("download", async (request: string) => {
  const { id, run, url, size, from } = JSON.parse(request);
  if (!validId(id) || !validRun(run) || !String(url).startsWith(RELEASES) || !Number.isSafeInteger(from)) return "error: request";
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
  const path = packagePath(id, run);
  const bytes = data.subarray(0, received);
  if (from > 0) return kingy.appendFile(path, bytes) ? String(received) : "error: write";
  kingy.createDir("appdata");
  kingy.createDir(DIR);
  return kingy.writeFile(path, bytes) ? String(received) : "error: write";
});

// { id, run, from, length, sha256 }: 書いたファイルの from バイト目からの SHA-256 を確かめる
kingy.connector("verify", async (request: string) => {
  const { id, run, from, length, sha256 } = JSON.parse(request);
  if (!validId(id) || !validRun(run)) return "error: request";
  const data = kingy.readBytes(packagePath(id, run), from, length);
  if (data === null) return "error: read";
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", data));
  const hex = Array.from(digest, b => b.toString(16).padStart(2, "0")).join("");
  return data.length === length && hex === sha256 ? "ok" : "error: verify";
});
