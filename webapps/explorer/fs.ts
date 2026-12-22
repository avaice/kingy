// ファイル操作（画面とコネクタで共有する）
export interface Entry {
  name: string;
  dir: boolean;
}

declare const kingy: {
  readDir(path: string): Entry[] | null;
  size(path: string): number | null;
  createDir(path: string): boolean;
  remove(path: string): boolean;
  copy(from: string, to: string): boolean;
  readBytes(path: string, offset: number, length: number): Uint8Array | null;
  writeFile(path: string, data: Uint8Array): boolean;
  appendFile(path: string, data: Uint8Array): boolean;
};

const CHUNK = 1 << 18; // まとめて読み書きする大きさ

// 進んだバイト数を受け取り、画面に処理を譲る。中止なら例外を投げる
export type Tick = (bytes: number) => Promise<void>;

export function join(dir: string, name: string): string {
  return dir === "" ? name : `${dir}/${name}`;
}

// 道すじを [フォルダ, 名前] に分ける
export function split(path: string): [string, string] {
  const at = path.lastIndexOf("/");
  return at < 0 ? ["", path] : [path.slice(0, at), path.slice(at + 1)];
}

// フォルダを先に、名前の順で並べた中身。読めなければ null
export function list(dir: string): Entry[] | null {
  const entries = kingy.readDir(dir);
  if (entries === null) return null;
  const key = (e: Entry): string => (e.dir ? "0" : "1") + e.name.toLowerCase();
  return entries.sort((a: Entry, b: Entry): number => (key(a) < key(b) ? -1 : key(a) > key(b) ? 1 : 0));
}

export function exists(path: string): boolean {
  return kingy.size(path) !== null || kingy.readDir(path) !== null;
}

// 大きいファイルは、メモリに載せきらずに少しずつ写す。apps/ には kingy.copy でしか置けない
async function copyFile(source: string, target: string, tick: Tick): Promise<boolean> {
  const size = kingy.size(source);
  if (size === null) return false;
  if (size <= CHUNK || split(target)[0].toLowerCase() === "apps") {
    if (!kingy.copy(source, target)) return false;
    await tick(size);
    return true;
  }
  if (!kingy.writeFile(target, new Uint8Array(0))) return false;
  for (let at = 0; at < size; at += CHUNK) {
    const length = Math.min(CHUNK, size - at);
    const data = kingy.readBytes(source, at, length);
    if (data?.length !== length || !kingy.appendFile(target, data)) return false;
    await tick(length);
  }
  return true;
}

// source を target に写す。フォルダなら中身ごと
export async function copyAll(source: string, target: string, dir: boolean, tick: Tick): Promise<boolean> {
  if (!dir) return copyFile(source, target, tick);
  if (!kingy.createDir(target)) return false;
  for (const entry of kingy.readDir(source) ?? []) {
    if (!await copyAll(join(source, entry.name), join(target, entry.name), entry.dir, tick)) return false;
  }
  return true;
}

// path を消す。フォルダなら中身ごと
export function deleteAll(path: string, dir: boolean): boolean {
  if (dir) {
    for (const entry of kingy.readDir(path) ?? []) {
      if (!deleteAll(join(path, entry.name), entry.dir)) return false;
    }
  }
  return kingy.remove(path);
}

// source の中身が、すべて target に写っているか
function copied(source: string, target: string, dir: boolean): boolean {
  if (!dir) {
    const size = kingy.size(source);
    return size !== null && size === kingy.size(target);
  }
  const entries = kingy.readDir(source);
  return entries !== null && kingy.readDir(target) !== null && entries.every(e => copied(join(source, e.name), join(target, e.name), e.dir));
}

// target に写し終えた source を消す。写している間に source が変わっていれば、消さずに target を片付ける
export function deleteSource(source: string, target: string, dir: boolean): boolean {
  if (!copied(source, target, dir)) {
    deleteAll(target, dir);
    return false;
  }
  if (deleteAll(source, dir)) return true;
  if (!dir) deleteAll(target, dir); // フォルダは中身の一部がもう消えているかもしれないので、写したものを残す
  return false;
}
