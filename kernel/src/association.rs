// 関連付け。ファイルの拡張子と、それを開くアプリ（apps/ の名前）を
// USB メモリの system/config/associations.ini に書いておく
//
//   wav=player
use crate::{config, drives, fat32::Fat32};

const CONFIG: &[u8] = b"system/config/associations.ini";
const EXTENSION_MAX: usize = 16;

// ショートカット（○○.link）は、1 行目に指し先の道すじを書いたファイル
pub fn is_link(path: &[u8]) -> bool {
    path.len() > 5 && path[path.len() - 5..].eq_ignore_ascii_case(b".link")
}

// ショートカット path の指し先を buf に読む。(指し先, フォルダか)。指し先がないか、それもショートカットなら None。
// ディスクを借りた状態で呼ぶ
pub fn link_target<'a>(path: &[u8], buf: &'a mut [u8]) -> Option<(&'a [u8], bool)> {
    let (fs, path) = drives::resolve(path)?;
    let text = config::read(fs, path, buf)?;
    let target = text.split(|&c| c == b'\n').next()?.trim_ascii();
    if target.is_empty() || is_link(target) {
        return None;
    }
    let (fs, inner) = drives::resolve(target)?;
    let dir = fs.open(inner)?.dir;
    Some((target, dir))
}

// path の拡張子に関連付けられたアプリの名前。buf は associations.ini を読む場所
pub fn app<'a>(fs: &Fat32, path: &[u8], buf: &'a mut [u8]) -> Option<&'a [u8]> {
    let name = path.rsplit(|&c| c == b'/').next()?;
    let extension = &name[name.iter().rposition(|&c| c == b'.')? + 1..];
    let mut key = [0; EXTENSION_MAX];
    let key = key.get_mut(..extension.len()).filter(|key| !key.is_empty())?;
    key.copy_from_slice(extension);
    key.make_ascii_lowercase();
    if let Some(app) = config::read(fs, CONFIG, buf).and_then(|text| config::value(text, key)) {
        return (!app.is_empty()).then_some(app);
    }
    // 既存の USB メモリでは設定ファイルが引き継がれる。
    match &*key {
        b"mid" | b"midi" => Some(b"player"),
        b"ic" => Some(b"ic"),
        b"txt" | b"ini" | b"json" => Some(b"memo"),
        b"html" | b"htm" => Some(b"webtraveler"),
        b"png" | b"jpg" | b"jpeg" | b"gif" | b"webp" | b"svg" | b"mp4" | b"m4v" => Some(b"webtraveler"),
        _ => None,
    }
}
