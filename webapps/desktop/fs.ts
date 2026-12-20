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
};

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

// source を target に写す。フォルダなら中身ごと
export function copyAll(source: string, target: string, dir: boolean): boolean {
  if (!dir) return kingy.copy(source, target);
  if (!kingy.createDir(target)) return false;
  for (const entry of kingy.readDir(source) ?? []) {
    if (!copyAll(join(source, entry.name), join(target, entry.name), entry.dir)) return false;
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
