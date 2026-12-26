//! HTML アプリのパッケージ。apps/ に置く 1 ファイルで、旧アプリと同じヘッダ（種類は web）のあとに中身を並べる。
//!
//!   ヘッダ（112byte）＋ コネクタの表（736byte × 数）… kernel/src/user.rs と同じ並び。起動する番地は 0
//!   アイコン（PNG）は中身のファイルで、ヘッダにはその位置と大きさを書く
//!   開けるファイルの拡張子（改行区切り）は、パッケージの最後に置き、ヘッダにはその位置と大きさを書く
//!   "KWEB" ＋ 数（u32）＋ [パスの長さ（u16）, パス, 位置（u32。"KWEB" から）, 大きさ（u32）] × 数 ＋ 中身
//!
//! ソースはフォルダで、app.json に名前・アイコン・コネクタを書く:
//!   { "name": { "en": "Todo", "ja": "ToDo" }, "permissions": ["Read", "Write"], "visible": true, "resizable": true, "icon": "icon.png", "small_icon": "small_icon.png",
//!     "min_width": 320, "min_height": 240, "max_width": 800, "max_height": 600, "file_types": ["txt"],
//!     "connectors": { "add": { "permissions": ["Write"], "description": "...", "parameters": { ... },
//!                              "label": { "en": "...", "ja": "..." } } } }
//!   コネクタの "app_argument": "path" は、引数 path のフォルダーのアプリを動かすことを表す（AI に使わせるかは、そのアプリの権限で決める）
//!   コネクタの "permission_argument": "permissions" は、引数 permissions の権限だけで動くことを表す（AI に使わせるかは、その権限で決める）
#![no_std]

extern crate alloc;

pub mod json;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use json::Json;

pub const HEADER_SIZE: usize = 112;
pub const CONNECTOR_SIZE: usize = 736;
pub const VERSION: u8 = 6;
const PERMISSIONS: usize = 16;
const FIXED_SIZE: usize = 17;
const FILE_TYPES: usize = 18; // 位置（u32）、大きさ（u16）
const NAMES: usize = 24;
const SMALL_ICON: usize = 88;
const ICON: usize = 96;
const SIZE_LIMITS: usize = 104;
/// ヘッダの種類（0 app、1 service、2 web）
pub const KIND_WEB: u8 = 2;
/// どのカーネルでも読み込める大きさ（新しいカーネルの user::APP_SIZE は 16MB）
pub const MAX_SIZE: usize = 12 << 20;
pub const MANIFEST: &str = "app.json";
const ARCHIVE: &[u8; 4] = b"KWEB";
const NAME_LEN: usize = 32;
const FILE_TYPE_LEN: usize = 16;
/// 拡張子をまとめた大きさの上限（カーネルの user::FILE_TYPES_SIZE）
const FILE_TYPES_LEN: usize = 512;
const CONNECTOR_NAME_LEN: usize = 16;
const DESCRIPTION_LEN: usize = 128;
const PARAMETERS_LEN: usize = 256;
const LABEL_LEN: usize = 160;
const LANGUAGES: [&str; 2] = ["en", "ja"];

fn put(out: &mut [u8], at: usize, len: usize, bytes: &[u8]) {
    out[at..at + bytes.len().min(len)].copy_from_slice(&bytes[..bytes.len().min(len)]);
}

fn u32_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

// ---- まとめる ----

struct Connector {
    name: String,
    permissions: u8,
    description: String,
    parameters: String,
    labels: [String; 2],
    argument: u8, // 権限を決める引数（ARGUMENT_*）
}

/// コネクタの表で、権限を決める引数の種類（コネクタの 25 byte 目）
pub const ARGUMENT_NONE: u8 = 0;
/// 引数 path のフォルダーのアプリを動かす（app_argument）
pub const ARGUMENT_APP: u8 = 1;
/// 引数 permissions の権限だけで動く（permission_argument）
pub const ARGUMENT_PERMISSIONS: u8 = 2;
const ARGUMENT: usize = 25;

fn text<'a>(v: &'a Json, what: &str) -> Result<&'a str, String> {
    v.as_str().ok_or_else(|| format!("{MANIFEST}: {what} must be a string"))
}

fn limited(s: &str, max: usize, what: &str) -> Result<(), String> {
    if s.len() > max { Err(format!("{MANIFEST}: {what} is too long (max {max} bytes)")) } else { Ok(()) }
}

/// 言語ごとの文（{ "en": ..., "ja": ... }）
fn per_language(v: &Json, max: usize, what: &str) -> Result<[String; 2], String> {
    let Json::Obj(o) = v else { return Err(format!("{MANIFEST}: {what} must be an object like {{ \"en\": ..., \"ja\": ... }}")) };
    let mut out = [String::new(), String::new()];
    for (k, v) in o {
        let Some(i) = LANGUAGES.iter().position(|l| l == k) else { return Err(format!("{MANIFEST}: unknown language '{k}' in {what}")) };
        let s = text(v, what)?;
        limited(s, max, what)?;
        out[i] = s.to_string();
    }
    Ok(out)
}

/// ["Read", "Write"] のような権限の並び。なければ 0
fn permissions(v: Option<&Json>, what: &str) -> Result<u8, String> {
    let Some(v) = v else { return Ok(0) };
    let Json::Arr(list) = v else { return Err(format!("{MANIFEST}: {what}: permissions must be an array")) };
    let mut permissions = 0;
    for p in list {
        permissions |= match text(p, "a permission")?.to_ascii_lowercase().as_str() {
            "read" => 1,
            "write" => 2,
            "external" => 4,
            "settings" => 0x20,
            other => return Err(format!("{MANIFEST}: {what}: unknown permission '{other}' (Read, Write, External or Settings)")),
        };
    }
    Ok(permissions)
}

/// ["xlsx", "csv"] のような拡張子の並びを、小文字にして改行でつなぐ
fn file_types(v: Option<&Json>) -> Result<String, String> {
    let Some(v) = v else { return Ok(String::new()) };
    let Json::Arr(list) = v else { return Err(format!("{MANIFEST}: file_types must be an array")) };
    let mut types: Vec<String> = Vec::new();
    for v in list {
        let name = text(v, "a file type")?.to_ascii_lowercase();
        if name.is_empty() || name.len() > FILE_TYPE_LEN || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+')) {
            return Err(format!("{MANIFEST}: file type '{name}' must be 1 to {FILE_TYPE_LEN} letters, digits, _, - or +, without the dot"));
        }
        if !types.contains(&name) {
            types.push(name);
        }
    }
    let types = types.join("\n");
    limited(&types, FILE_TYPES_LEN, "file_types")?;
    Ok(types)
}

fn connectors(v: Option<&Json>) -> Result<Vec<Connector>, String> {
    let Some(v) = v else { return Ok(Vec::new()) };
    let Json::Obj(o) = v else { return Err(format!("{MANIFEST}: connectors must be an object")) };
    if o.len() > u8::MAX as usize {
        return Err(format!("{MANIFEST}: too many connectors"));
    }
    let mut out = Vec::new();
    for (name, c) in o {
        let what = format!("connector '{name}'");
        if name.is_empty() || name.len() > CONNECTOR_NAME_LEN || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(format!("{MANIFEST}: {what}: name must be 1 to 16 letters, digits or _"));
        }
        let permissions = permissions(c.get("permissions"), &what)?;
        let description = match c.get("description") {
            Some(d) => text(d, "description")?.to_string(),
            None => String::new(),
        };
        if !description.is_ascii() {
            return Err(format!("{MANIFEST}: {what}: description must be English"));
        }
        limited(&description, DESCRIPTION_LEN, "description")?;
        let mut parameters = String::new();
        if let Some(p) = c.get("parameters") {
            p.write(&mut parameters);
        }
        limited(&parameters, PARAMETERS_LEN, "parameters")?;
        if description.is_empty() != parameters.is_empty() {
            return Err(format!("{MANIFEST}: {what}: description and parameters go together (an AI tool needs both)"));
        }
        let labels = match c.get("label") {
            Some(l) => per_language(l, LABEL_LEN, "label")?,
            None => [String::new(), String::new()],
        };
        let mut argument = ARGUMENT_NONE;
        for (key, value, kind) in [("app_argument", "path", ARGUMENT_APP), ("permission_argument", "permissions", ARGUMENT_PERMISSIONS)] {
            let Some(v) = c.get(key) else { continue };
            if text(v, key)? != value {
                return Err(format!("{MANIFEST}: {what}: {key} must be \"{value}\""));
            }
            if argument != ARGUMENT_NONE {
                return Err(format!("{MANIFEST}: {what}: app_argument and permission_argument cannot be used together"));
            }
            if description.is_empty() {
                return Err(format!("{MANIFEST}: {what}: {key} is for an AI tool (it needs description and parameters)"));
            }
            argument = kind;
        }
        out.push(Connector { name: name.clone(), permissions, description, parameters, labels, argument });
    }
    Ok(out)
}

fn find<'a>(files: &'a [(String, Vec<u8>)], path: &str) -> Option<&'a [u8]> {
    files.iter().find(|(p, _)| p == path).map(|(_, b)| b.as_slice())
}

/// size × size の PNG か
pub fn is_icon(png: &[u8], size: usize) -> bool {
    let be = |at: usize| png.get(at..at + 4).map(|b| u32::from_be_bytes(b.try_into().unwrap()) as usize);
    png.starts_with(b"\x89PNG\r\n\x1a\n") && png.get(12..16) == Some(b"IHDR") && be(16) == Some(size) && be(20) == Some(size)
}

// アイコンのファイルのパス。なければ None
fn icon<'a>(files: &[(String, Vec<u8>)], manifest: &'a Json, key: &str, size: usize) -> Result<Option<&'a str>, String> {
    let Some(path) = manifest.get(key) else { return Ok(None) };
    let path = text(path, key)?;
    let png = find(files, path).ok_or_else(|| format!("{MANIFEST}: {key} '{path}' is not in the folder"))?;
    if !is_icon(png, size) {
        return Err(format!("{path}: {key} must be a {size}x{size} PNG"));
    }
    Ok(Some(path))
}

/// スクリプトの構文を確かめる（.ts は型を消してから）。モジュールとして読めなければ、普通のスクリプトとしても試す
pub fn check_script(path: &str, text: &str) -> Result<(), String> {
    let ts = path.ends_with(".ts");
    let try_parse = |module: bool| -> Result<(), jsparse::Error> {
        let stripped;
        let src = if ts {
            stripped = if module { jsparse::strip_module_types(text)? } else { jsparse::strip_types(text)? };
            stripped.as_str()
        } else {
            text
        };
        jsparse::parse(src, jsparse::Options { module, lazy: false }).map(|_| ())
    };
    match try_parse(true) {
        Ok(()) => Ok(()),
        Err(e) => {
            if try_parse(false).is_ok() {
                return Ok(());
            }
            let (line, col) = line_col(text, e.span.start as usize);
            Err(format!("{path}:{line}:{col}: SyntaxError: {}", e.message))
        }
    }
}

fn line_col(text: &str, pos: usize) -> (usize, usize) {
    let before = &text.as_bytes()[..pos.min(text.len())];
    let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
    let col = before.len() - before.iter().rposition(|&b| b == b'\n').map_or(0, |p| p + 1) + 1;
    (line, col)
}

/// フォルダの中身（パスは / 区切り、フォルダからの相対）を 1 つのパッケージにする。
/// スクリプトの構文エラーはすべて集めて返す
pub fn pack(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let manifest = find(files, MANIFEST).ok_or_else(|| format!("{MANIFEST} is missing"))?;
    let manifest = core::str::from_utf8(manifest).map_err(|_| format!("{MANIFEST}: not UTF-8"))?;
    let manifest = json::parse(manifest).map_err(|(msg, at)| {
        let (line, col) = line_col(manifest, at);
        format!("{MANIFEST}:{line}:{col}: {msg}")
    })?;
    let names = match manifest.get("name") {
        Some(n) => per_language(n, NAME_LEN, "name")?,
        None => return Err(format!("{MANIFEST}: name is missing")),
    };
    let hidden = match manifest.get("visible") {
        Some(Json::Bool(v)) => !v,
        Some(_) => return Err(format!("{MANIFEST}: visible must be true or false")),
        None => false,
    };
    let resizable = match manifest.get("resizable") {
        Some(Json::Bool(v)) => *v,
        Some(_) => return Err(format!("{MANIFEST}: resizable must be true or false")),
        None => true,
    };
    let mut limits = [0u16; 4];
    for (slot, key) in limits.iter_mut().zip(["min_width", "min_height", "max_width", "max_height"]) {
        *slot = match manifest.get(key) {
            Some(Json::Num(v)) if v.parse::<u16>().is_ok_and(|v| v > 0) => v.parse().unwrap_or(0),
            Some(_) => return Err(format!("{MANIFEST}: {key} must be an integer from 1 to 65535")),
            None => 0,
        };
    }
    for (min, max, what) in [(limits[0], limits[2], "width"), (limits[1], limits[3], "height")] {
        if min != 0 && max != 0 && min > max {
            return Err(format!("{MANIFEST}: min_{what} is larger than max_{what}"));
        }
    }
    let permissions = permissions(manifest.get("permissions"), "the app")?;
    let file_types = file_types(manifest.get("file_types"))?;
    let small_icon = icon(files, &manifest, "small_icon", 16)?;
    let big_icon = icon(files, &manifest, "icon", 32)?;
    let connectors = connectors(manifest.get("connectors"))?;
    if find(files, "index.html").is_none() {
        return Err(String::from("index.html is missing"));
    }
    if !connectors.is_empty() && find(files, "connectors.ts").is_none() && find(files, "connectors.js").is_none() {
        return Err(String::from("connectors.ts is missing (app.json has connectors)"));
    }
    let mut errors = Vec::new();
    for (path, bytes) in files {
        if path.ends_with(".ts") || path.ends_with(".js") {
            match core::str::from_utf8(bytes) {
                Ok(text) => {
                    if let Err(e) = check_script(path, text) {
                        errors.push(e);
                    }
                }
                Err(_) => errors.push(format!("{path}: not UTF-8")),
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }

    // ヘッダとコネクタの表
    let table = HEADER_SIZE + connectors.len() * CONNECTOR_SIZE;
    let mut out = alloc::vec![0u8; table];
    out[..4].copy_from_slice(b"KNGY");
    out[4] = VERSION;
    out[5] = KIND_WEB;
    out[6] = connectors.len() as u8;
    out[7] = hidden as u8;
    out[PERMISSIONS] = permissions;
    out[FIXED_SIZE] = !resizable as u8;
    for (i, v) in limits.iter().enumerate() {
        put(&mut out, SIZE_LIMITS + 2 * i, 2, &v.to_le_bytes());
    }
    for (i, n) in names.iter().enumerate() {
        put(&mut out, NAMES + i * NAME_LEN, NAME_LEN, n.as_bytes());
    }
    for (i, c) in connectors.iter().enumerate() {
        let at = HEADER_SIZE + i * CONNECTOR_SIZE;
        put(&mut out, at, CONNECTOR_NAME_LEN, c.name.as_bytes());
        out[at + 24] = c.permissions;
        out[at + ARGUMENT] = c.argument;
        put(&mut out, at + 32, DESCRIPTION_LEN, c.description.as_bytes());
        put(&mut out, at + 160, PARAMETERS_LEN, c.parameters.as_bytes());
        for (l, label) in c.labels.iter().enumerate() {
            put(&mut out, at + 416 + l * LABEL_LEN, LABEL_LEN, label.as_bytes());
        }
    }

    // 中身
    let mut list: Vec<&(String, Vec<u8>)> = files.iter().collect();
    list.sort_by(|a, b| a.0.cmp(&b.0));
    let index_len: usize = 8 + list.iter().map(|(p, _)| 2 + p.len() + 8).sum::<usize>();
    let start = out.len();
    out.extend_from_slice(ARCHIVE);
    out.extend_from_slice(&(list.len() as u32).to_le_bytes());
    let mut offset = index_len;
    for (path, bytes) in list.iter() {
        // アイコンは中身のファイルを指す（位置はパッケージの先頭から）
        for (at, icon) in [(SMALL_ICON, small_icon), (ICON, big_icon)] {
            if icon == Some(path.as_str()) {
                put(&mut out, at, 4, &((start + offset) as u32).to_le_bytes());
                put(&mut out, at + 4, 4, &(bytes.len() as u32).to_le_bytes());
            }
        }
        if path.len() > u16::MAX as usize {
            return Err(format!("{path}: path is too long"));
        }
        out.extend_from_slice(&(path.len() as u16).to_le_bytes());
        out.extend_from_slice(path.as_bytes());
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        offset += bytes.len();
    }
    debug_assert_eq!(out.len() - start, index_len);
    for (_, bytes) in list.iter() {
        out.extend_from_slice(bytes);
    }
    if !file_types.is_empty() {
        let at = out.len() as u32;
        put(&mut out, FILE_TYPES, 4, &at.to_le_bytes());
        put(&mut out, FILE_TYPES + 4, 2, &(file_types.len() as u16).to_le_bytes());
        out.extend_from_slice(file_types.as_bytes());
    }
    if out.len() > MAX_SIZE {
        return Err(format!("The package is too large ({} KB, max {} KB)", out.len() >> 10, MAX_SIZE >> 10));
    }
    Ok(out)
}

// ---- 読む ----

/// 読み込んだパッケージ
pub struct Package<'a> {
    bytes: &'a [u8],
    archive: &'a [u8],
}

/// ヘッダ（HEADER_SIZE byte）に書かれた、size（16 か 32）のアイコンの (位置, 大きさ)。アイコンがなければ None
/// ヘッダに書かれた、言語ごとの名前（en, ja の順）
pub fn name_in(header: &[u8], language: usize) -> &str {
    let n = &header[NAMES + language * NAME_LEN..][..NAME_LEN];
    core::str::from_utf8(&n[..n.iter().position(|&b| b == 0).unwrap_or(NAME_LEN)]).unwrap_or("")
}

pub fn icon_at(header: &[u8], size: usize) -> Option<(usize, usize)> {
    let at = match size {
        16 => SMALL_ICON,
        32 => ICON,
        _ => return None,
    };
    let offset = u32_at(header, at)?;
    let len = u32_at(header, at + 4)?;
    (len != 0).then_some((offset, len))
}

fn connector_name(c: &[u8]) -> &str {
    let n = &c[..CONNECTOR_NAME_LEN];
    core::str::from_utf8(&n[..n.iter().position(|&b| b == 0).unwrap_or(CONNECTOR_NAME_LEN)]).unwrap_or("")
}

/// ヘッダが web の種類か（中身までは確かめない）
/// pack が作ったパッケージの、アプリの権限（app.json の permissions。Read=1, Write=2, External=4, Settings=0x20）
pub fn app_permissions(bytes: &[u8]) -> u8 {
    bytes.get(PERMISSIONS).copied().unwrap_or(0)
}

pub fn is_package(bytes: &[u8]) -> bool {
    bytes.len() >= HEADER_SIZE && &bytes[..4] == b"KNGY" && bytes[4] == VERSION && bytes[5] == KIND_WEB
}

impl<'a> Package<'a> {
    pub fn open(bytes: &'a [u8]) -> Option<Package<'a>> {
        if !is_package(bytes) {
            return None;
        }
        let archive = bytes.get(HEADER_SIZE + bytes[6] as usize * CONNECTOR_SIZE..)?;
        if archive.get(..4)? != ARCHIVE {
            return None;
        }
        Some(Package { bytes, archive })
    }

    /// 中身の (パス, 中身)
    pub fn files(&self) -> impl Iterator<Item = (&'a str, &'a [u8])> + '_ {
        let a = self.archive;
        let count = u32_at(a, 4).unwrap_or(0);
        let mut at = 8;
        (0..count).map_while(move |_| {
            let len = u16::from_le_bytes(a.get(at..at + 2)?.try_into().ok()?) as usize;
            let path = core::str::from_utf8(a.get(at + 2..at + 2 + len)?).ok()?;
            let offset = u32_at(a, at + 2 + len)?;
            let size = u32_at(a, at + 6 + len)?;
            at += 2 + len + 8;
            Some((path, a.get(offset..offset + size)?))
        })
    }

    pub fn file(&self, path: &str) -> Option<&'a [u8]> {
        self.files().find(|(p, _)| *p == path).map(|(_, b)| b)
    }

    /// 言語ごとの名前（en, ja の順）
    pub fn name(&self, language: usize) -> &'a str {
        name_in(self.bytes, language)
    }

    /// 開けるファイルの拡張子
    pub fn file_types(&self) -> impl Iterator<Item = &'a str> + '_ {
        let len = u16::from_le_bytes([self.bytes[FILE_TYPES + 4], self.bytes[FILE_TYPES + 5]]) as usize;
        let types = u32_at(self.bytes, FILE_TYPES).and_then(|at| self.bytes.get(at..at + len)).unwrap_or(&[]);
        core::str::from_utf8(types).unwrap_or("").lines()
    }

    /// コネクタの名前
    pub fn connectors(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.table().map(connector_name)
    }

    /// コネクタの権限（Read=1, Write=2, External=4, Settings=0x20）
    pub fn connector_permissions(&self, name: &str) -> Option<u8> {
        self.table().find(|c| connector_name(c) == name).map(|c| c[ARGUMENT - 1])
    }

    /// コネクタ name の、権限を決める引数の種類（ARGUMENT_*）。表にない名前は None
    pub fn argument(&self, name: &str) -> Option<u8> {
        self.table().find(|c| connector_name(c) == name).map(|c| c[ARGUMENT])
    }

    fn table(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
        (0..self.bytes[6] as usize).map(|i| &self.bytes[HEADER_SIZE + i * CONNECTOR_SIZE..][..CONNECTOR_SIZE])
    }
}
