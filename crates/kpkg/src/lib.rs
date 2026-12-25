//! アプリのパッケージ（.kpkg）。アプリ 1 つと、appdata/<名前>/ に置くデータを 1 ファイルにまとめる。
//! 中身は圧縮しない。インストーラーは表だけを読んで検査し、中身は位置を指定して少しずつ写す。
//!
//! 並び（数は little endian）:
//!   "KPKG"、版（u8）、名前の長さ（u8）、表の大きさ（u32。中身の始まり）、ファイル全体の大きさ（u32）、項目の数（u32）、名前
//!   項目 × 数: 種類（u8。0 アプリ、1 データ）、パスの長さ（u16）、位置（u32。ファイルの先頭から）、大きさ（u32）、パス
//!   中身
//!
//! アプリの項目はちょうど 1 つで、パスは空。データのパスは appdata/<名前>/ からの道すじ。
#![no_std]

extern crate alloc;

use alloc::vec::Vec;

pub const MAGIC: &[u8; 4] = b"KPKG";
pub const VERSION: u8 = 1;
/// 表の大きさを知るために、先に読む分
pub const HEAD_SIZE: usize = 18;
/// 名前の長さの上限（カーネルの INSTALL_APP と同じ）
pub const NAME_MAX: usize = 32;
/// アプリの大きさの上限（前のカーネルでも読み込める大きさ。今のカーネルの user::APP_SIZE は 16MB）
pub const APP_MAX: u32 = 12 << 20;
/// パスの長さの上限。"appdata/" + 名前 + "/" + パスが、カーネルのパスの上限 256 バイトに収まる
pub const PATH_MAX: usize = 256 - "appdata/".len() - NAME_MAX - 1;
const ENTRY_FIXED: usize = 11;
const APP_MAGIC: &[u8; 4] = b"KNGY";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// 並びが壊れている
    Format,
    /// 版が違う
    Version,
    /// 名前が使えない
    Name,
    /// データのパスが使えない、または重なっている
    Path,
    /// アプリの項目がない・2 つある・大きすぎる・ヘッダがない
    App,
    /// 4GB を超える
    TooLarge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    App,
    Data,
}

#[derive(Clone, Copy, Debug)]
pub struct Entry<'a> {
    pub kind: Kind,
    pub path: &'a str,
    pub offset: u32,
    pub size: u32,
}

#[derive(Debug)]
pub struct Package<'a> {
    pub name: &'a str,
    /// ファイル全体の大きさ
    pub size: u32,
    pub entries: Vec<Entry<'a>>,
}

impl Package<'_> {
    pub fn app(&self) -> &Entry<'_> {
        self.entries.iter().find(|entry| entry.kind == Kind::App).unwrap()
    }

    pub fn data(&self) -> impl Iterator<Item = &Entry<'_>> {
        self.entries.iter().filter(|entry| entry.kind == Kind::Data)
    }
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

/// 先頭の HEAD_SIZE バイトから、表の大きさ（parse に渡す分）を返す
pub fn table_size(head: &[u8]) -> Result<usize, Error> {
    let head = head.get(..HEAD_SIZE).ok_or(Error::Format)?;
    if &head[..4] != MAGIC {
        return Err(Error::Format);
    }
    if head[4] != VERSION {
        return Err(Error::Version);
    }
    Ok(u32_at(head, 6) as usize)
}

/// 表を読んで検査する。table はファイルの先頭から table_size の分
pub fn parse(table: &[u8]) -> Result<Package<'_>, Error> {
    let size = table_size(table)?;
    if table.len() < size {
        return Err(Error::Format);
    }
    let table = &table[..size];
    let name_len = table[5] as usize;
    let total = u32_at(table, 10);
    let count = u32_at(table, 14) as usize;
    let name = table.get(HEAD_SIZE..HEAD_SIZE + name_len).ok_or(Error::Format)?;
    let name = core::str::from_utf8(name).map_err(|_| Error::Name)?;
    if !valid_name(name) {
        return Err(Error::Name);
    }
    if (total as usize) < size {
        return Err(Error::Format);
    }
    let mut at = HEAD_SIZE + name_len;
    let mut entries = Vec::new();
    for _ in 0..count {
        let fixed = table.get(at..at + ENTRY_FIXED).ok_or(Error::Format)?;
        let kind = match fixed[0] {
            0 => Kind::App,
            1 => Kind::Data,
            _ => return Err(Error::Format),
        };
        let path_len = u16_at(fixed, 1) as usize;
        let offset = u32_at(fixed, 3);
        let len = u32_at(fixed, 7);
        let path = table.get(at + ENTRY_FIXED..at + ENTRY_FIXED + path_len).ok_or(Error::Format)?;
        let path = core::str::from_utf8(path).map_err(|_| Error::Path)?;
        at += ENTRY_FIXED + path_len;
        if (offset as usize) < size || offset.checked_add(len).is_none_or(|end| end > total) {
            return Err(Error::Format);
        }
        entries.push(Entry { kind, path, offset, size: len });
    }
    if at != size {
        return Err(Error::Format);
    }
    let mut apps = entries.iter().filter(|entry| entry.kind == Kind::App);
    match (apps.next(), apps.next()) {
        (Some(app), None) if app.path.is_empty() && app.size <= APP_MAX && app.size as usize >= APP_MAGIC.len() => {}
        _ => return Err(Error::App),
    }
    check_paths(&entries)?;
    Ok(Package { name, size: total, entries })
}

/// アプリの中身の先頭を確かめる（インストーラーは中身を読んだあとに使う）
pub fn is_app(data: &[u8]) -> bool {
    data.starts_with(APP_MAGIC)
}

/// 名前は英数字・_・- で NAME_MAX バイトまで（INSTALL_APP と同じ）
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= NAME_MAX && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// データのパス。/ で区切り、空の部分や . で始まる部分（. と .. を含む）、\・:・制御文字を含まない。
/// . で始まる名前は、インストーラーが入れたファイルの一覧（appdata/<名前>/.kpkg）に使う
pub fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= PATH_MAX
        && path.split('/').all(|part| !part.is_empty() && !part.starts_with('.'))
        && !path.chars().any(|c| c == '\\' || c == ':' || c.is_control())
}

// FAT は大文字と小文字を区別しないので、比べるときはそろえる
fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

// どのパスも使えて、同じパスや、あるファイルの下に別のファイルを置くものがない
fn check_paths(entries: &[Entry]) -> Result<(), Error> {
    let paths: Vec<&str> = entries.iter().filter(|entry| entry.kind == Kind::Data).map(|entry| entry.path).collect();
    for (i, path) in paths.iter().enumerate() {
        if !valid_path(path) {
            return Err(Error::Path);
        }
        for other in &paths[i + 1..] {
            let (short, long) = if path.len() <= other.len() { (path, other) } else { (other, path) };
            let inside = long.len() > short.len() && long.as_bytes()[short.len()] == b'/' && same(&long[..short.len()], short);
            if same(path, other) || inside {
                return Err(Error::Path);
            }
        }
    }
    Ok(())
}

/// 表を作る。中身はこのあとに、アプリ、files の順で続けて書く
pub fn table(name: &str, app_size: u32, files: &[(&str, u32)]) -> Result<Vec<u8>, Error> {
    if !valid_name(name) {
        return Err(Error::Name);
    }
    let paths: usize = files.iter().map(|(path, _)| ENTRY_FIXED + path.len()).sum();
    let size = HEAD_SIZE + name.len() + ENTRY_FIXED + paths;
    let mut offset = size as u64;
    let mut out = Vec::with_capacity(size);
    let mut entries = Vec::new();
    for (kind, path, len) in core::iter::once((0u8, "", app_size)).chain(files.iter().map(|&(path, len)| (1, path, len))) {
        let path_len = u16::try_from(path.len()).map_err(|_| Error::Path)?;
        entries.push((kind, path_len, offset as u32, len, path));
        offset += len as u64;
        if offset > u32::MAX as u64 {
            return Err(Error::TooLarge);
        }
    }
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.push(name.len() as u8);
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.extend_from_slice(&(offset as u32).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    out.extend_from_slice(name.as_bytes());
    for (kind, path_len, offset, len, path) in entries {
        out.push(kind);
        out.extend_from_slice(&path_len.to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(path.as_bytes());
    }
    parse(&out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let table = table("bomb", 100, &[("maps/a.map", 10), ("models.bin", 5)]).unwrap();
        let package = parse(&table).unwrap();
        assert_eq!(package.name, "bomb");
        assert_eq!(package.app().offset as usize, table.len());
        let data: Vec<_> = package.data().map(|entry| (entry.path, entry.offset, entry.size)).collect();
        assert_eq!(data, [("maps/a.map", table.len() as u32 + 100, 10), ("models.bin", table.len() as u32 + 110, 5)]);
        assert_eq!(package.size, table.len() as u32 + 115);
    }

    #[test]
    fn rejects_bad_paths() {
        for path in ["../a", "a/../b", "/a", "a/", "a//b", "./a", ".kpkg", "a/.b", "usb1:/a", "a\\b", "a\u{0}"] {
            assert_eq!(table("x", 10, &[(path, 1)]).unwrap_err(), Error::Path, "{path}");
        }
        assert_eq!(table("x", 10, &[("A.bin", 1), ("a.BIN", 1)]).unwrap_err(), Error::Path);
        assert_eq!(table("x", 10, &[("a", 1), ("A/b", 1)]).unwrap_err(), Error::Path);
        assert!(table("x", 10, &[("a", 1), ("ab/c", 1)]).is_ok());
    }

    #[test]
    fn rejects_bad_names_and_apps() {
        for name in ["", "a/b", "../a", "a.b", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"] {
            assert_eq!(table(name, 10, &[]).unwrap_err(), Error::Name, "{name}");
        }
        assert_eq!(table("x", APP_MAX + 1, &[]).unwrap_err(), Error::App);
    }

    #[test]
    fn rejects_broken_tables() {
        let good = table("bomb", 100, &[("a", 10)]).unwrap();
        let mut bad = good.clone();
        bad[10..14].copy_from_slice(&50u32.to_le_bytes()); // 全体が中身より小さい
        assert_eq!(parse(&bad).unwrap_err(), Error::Format);
        let mut bad = good.clone();
        bad[4] = 2;
        assert_eq!(parse(&bad).unwrap_err(), Error::Version);
        let mut bad = good.clone();
        let entry = HEAD_SIZE + 4;
        bad[entry] = 1; // アプリがなくなる
        assert_eq!(parse(&bad).unwrap_err(), Error::App);
        assert_eq!(parse(&good[..good.len() - 1]).unwrap_err(), Error::Format);
    }
}
