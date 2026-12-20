// ダウンロードしたファイルの名前と置き場所
use alloc::format;
use alloc::string::String;

pub const DIR: &str = "downloads";
pub const MAX_SIZE: usize = 16 << 20;
const NAME_LEN: usize = 32; // ファイル名は 32 文字まで（ASCII）

// 受け取った名前を、置けるファイル名に直す
pub fn safe_name(raw: &str) -> String {
    let raw = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let name: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    let name = name.trim_start_matches('.');
    if name.chars().all(|c| c == '_') {
        return "download".into();
    }
    shorten(name, "")
}

// 拡張子を残して、number を付けた名前を NAME_LEN 文字に収める
fn shorten(name: &str, suffix: &str) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(at) if at > 0 && name.len() - at <= 8 => name.split_at(at),
        _ => (name, ""),
    };
    let room = NAME_LEN.saturating_sub(ext.len() + suffix.len());
    format!("{}{suffix}{ext}", &stem[..stem.len().min(room)])
}

fn exists(path: &str) -> bool {
    kingy::read_file(path, &mut []).is_some() || kingy::read_dir(path, &mut []).is_some()
}

// downloads/ に保存する。同じ名前があれば「a-1.txt」のように番号を付ける。置いた道すじを返す
pub fn save(name: &str, data: &[u8]) -> Option<String> {
    if !crate::api::allowed(kingy::Permission::Read) || !crate::api::allowed(kingy::Permission::Write) {
        return None;
    }
    kingy::create_dir(DIR); // すでにあれば何も起きない
    for number in 0..100 {
        let candidate = if number == 0 { String::from(name) } else { shorten(name, &format!("-{number}")) };
        let path = format!("{DIR}/{candidate}");
        if !exists(&path) {
            return kingy::write_file(&path, data).map(|()| path);
        }
    }
    None
}

// 大きさの表示（1.2 MB など）
pub fn size_text(bytes: u64) -> String {
    const KB: u64 = 1 << 10;
    const MB: u64 = 1 << 20;
    if bytes >= MB {
        let tenths = bytes * 10 / MB;
        format!("{}.{} MB", tenths / 10, tenths % 10)
    } else if bytes >= KB {
        format!("{} KB", bytes / KB)
    } else {
        format!("{bytes} B")
    }
}
