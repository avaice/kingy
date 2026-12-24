// ダウンロードしたファイルの名前と置き場所
use alloc::format;
use crate::net::Download;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub const DIR: &str = "downloads";
pub const MAX_SIZE: usize = 16 << 20;
const NAME_LEN: usize = 255; // kernel/src/fat32.rs の NAME_LEN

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

// ダイアログに出す名前。文は折り返さないので、長ければ途中を省く
pub fn short(name: &str) -> String {
    let count = name.chars().count();
    if count <= 40 {
        return name.into();
    }
    name.chars().take(24).chain(['…']).chain(name.chars().skip(count - 12)).collect()
}

fn exists(path: &str) -> bool {
    kingy::read_file(path, &mut []).is_some() || kingy::read_dir(path, &mut []).is_some()
}

// downloads/ に空のファイルを作って、置く場所を決める。同じ名前があれば「a-1.txt」のように番号を付ける
fn create(name: &str) -> Option<String> {
    if !crate::api::allowed(kingy::Permission::Read) || !crate::api::allowed(kingy::Permission::Write) {
        return None;
    }
    kingy::create_dir(DIR); // すでにあれば何も起きない
    for number in 0..100 {
        let candidate = if number == 0 { String::from(name) } else { shorten(name, &format!("-{number}")) };
        let path = format!("{DIR}/{candidate}");
        if !exists(&path) {
            return kingy::write_file(&path, &[]).map(|()| path);
        }
    }
    None
}

// downloads/ に保存する。置いた道すじを返す
pub fn save(name: &str, data: &[u8]) -> Option<String> {
    let path = create(name)?;
    if kingy::write_file(&path, data).is_none() {
        kingy::delete(&path);
        return None;
    }
    Some(path)
}

const FILE_LIMIT: u64 = u32::MAX as u64; // FAT32 のファイルの大きさの上限
const BUDGET_MS: u64 = 20; // 1 回の pump で受け取りに使う時間の目安
const SHOW_MS: u64 = 250; // 見せる値を変える間隔

// 受け取りながら downloads/ に書き足しているファイル
pub struct Saving {
    file: Download,
    buf: Vec<u8>,
    path: String,
    pub name: String,
    pub total: Option<u64>,
    received: u64,
    mark: (u64, u64), // 速さを測り始めた (時刻, 受け取った量)
    pub shown: (u64, u64), // 見せる (受け取った量, 速さ（byte/秒）)
}

fn now_ms() -> u64 {
    (u128::from(kingy::ticks()) * 1000 / u128::from(kingy::ticks_per_second().max(1))) as u64
}

impl Saving {
    // 置く場所を作って、受け取り始める。入らないと分かっていれば断る。head は、もう受け取った分
    pub fn start(file: Download, head: &[u8]) -> Result<Saving, String> {
        if let Some(total) = file.size {
            if total > FILE_LIMIT {
                return Err(String::from(kingy::tr("The file is too large.", "ファイルが大きすぎます")));
            }
            if kingy::disk_usage().is_some_and(|(used, all)| total > all.saturating_sub(used)) {
                return Err(String::from(kingy::tr("Not enough free space.", "空き容量が足りません")));
            }
        }
        let path = create(&file.name).ok_or_else(String::new)?;
        if !head.is_empty() && kingy::append_file(&path, head).is_none() {
            kingy::delete(&path);
            return Err(String::new());
        }
        let name = String::from(path.rsplit('/').next().unwrap_or(&path));
        let received = head.len() as u64;
        Ok(Saving { total: file.size, file, buf: vec![0u8; 64 << 10], path, name, received, mark: (now_ms(), received), shown: (received, 0) })
    }

    // 待たずに少し受け取って、書き足す。終わったら Some（失敗なら途中のファイルを消す）
    pub fn pump(mut self) -> Result<Saving, Result<(), String>> {
        let start = now_ms();
        let result = loop {
            let result = self.file.poll(&mut self.buf);
            let data = self.file.take();
            if !data.is_empty() {
                self.received += data.len() as u64;
                if self.received > FILE_LIMIT || kingy::append_file(&self.path, &data).is_none() {
                    break Some(Err(String::new()));
                }
            }
            if result.is_some() || data.is_empty() || now_ms() - start >= BUDGET_MS {
                break result;
            }
        };
        let now = now_ms();
        if now - self.mark.0 >= SHOW_MS {
            let rate = (self.received - self.mark.1) * 1000 / (now - self.mark.0);
            self.shown = (self.received, rate);
            self.mark = (now, self.received);
        }
        let Some(result) = result else { return Ok(self) };
        let result = self.file.finish(result).and_then(|()| match self.total {
            Some(total) if total != self.received => Err(String::from("incomplete")),
            _ => Ok(()),
        });
        if result.is_err() {
            kingy::delete(&self.path);
        }
        Err(result)
    }

    // やめる。途中のファイルは消す
    pub fn cancel(self) {
        kingy::delete(&self.path);
    }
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
