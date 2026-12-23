// 外部の USB メモリ。道すじの頭に "usb1:" のように番号を付けて読み書きする
use crate::{disk, fat32::{self, Fat32}, launcher};

static mut MOUNTED: [Option<(u32, Fat32)>; disk::EXTERNALS] = [None; disk::EXTERNALS]; // (代, ファイルシステム)

fn slot(dev: usize) -> &'static mut Option<(u32, Fat32)> {
    unsafe { &mut (*(&raw mut MOUNTED))[dev - 1] }
}

// dev 番の外部の USB メモリのファイルシステム。抜かれていたら外す（ディスクを借りた状態で呼ぶ）
fn mounted(dev: usize) -> Option<&'static Fat32> {
    let slot = slot(dev);
    let present = disk::present(dev);
    if slot.as_ref().is_some_and(|(generation, _)| Some(*generation) != present) {
        if let Some((_, fs)) = slot.take() {
            fs.release();
        }
    }
    if slot.is_none() {
        *slot = Some((present?, fat32::mount(dev)?));
    }
    slot.as_ref().map(|(_, fs)| fs)
}

// 外部の USB メモリを探し直して、つながっているものの番号を返す（ディスクを借りた状態で呼ぶ）
pub fn scan() -> impl Iterator<Item = (usize, &'static Fat32)> {
    disk::scan();
    (1..=disk::EXTERNALS).filter_map(|dev| Some((dev, mounted(dev)?)))
}

// 外部の USB メモリを探し直して、FAT32 でないものも含めて (番号, 情報) を返す。起動した USB メモリは出さない（ディスクを借りた状態で呼ぶ）
pub fn all() -> impl Iterator<Item = (usize, Info)> {
    disk::scan();
    (1..=disk::EXTERNALS).filter(|&dev| disk::is_boot(dev) == Some(false)).filter_map(|dev| Some((dev, info(dev)?)))
}

pub struct Info {
    pub sectors: u64, // 2^32 なら、2TB 以上
    label: [u8; 11],
    model: [u8; 16],
}

impl Info {
    // ボリュームラベル。FAT32 でないか、画面に出せない文字があれば空
    pub fn label(&self) -> &[u8] {
        shown(&self.label)
    }

    // 製品名。なければ空
    pub fn model(&self) -> &[u8] {
        shown(&self.model)
    }

    // 画面に出す名前
    pub fn name(&self) -> &[u8] {
        if self.label().is_empty() { self.model() } else { self.label() }
    }
}

fn shown(text: &[u8]) -> &[u8] {
    if text.iter().all(|c| matches!(c, b' '..=b'~')) { text.trim_ascii() } else { b"" }
}

pub fn info(dev: usize) -> Option<Info> {
    let (sectors, model) = disk::info(dev)?;
    let mut label = [b' '; 11];
    if let Some(fs) = mounted(dev) {
        fs.label(&mut label);
    }
    Some(Info { sectors, label, model })
}

// 覚えているファイルシステムを忘れる（中身を作り直す前に呼ぶ）
pub fn forget(dev: usize) {
    if let Some((_, fs)) = slot(dev).take() {
        fs.release();
    }
}

pub fn mounts(dev: usize) -> bool {
    mounted(dev).is_some()
}

// 道すじの頭の "usb1:" の番号と、その後ろ。外部の USB メモリを指していなければ None
pub fn split(path: &[u8]) -> Option<(usize, &[u8])> {
    let rest = path.strip_prefix(b"usb")?;
    let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || rest.get(digits) != Some(&b':') {
        return None;
    }
    let dev = core::str::from_utf8(&rest[..digits]).ok()?.parse().unwrap_or(usize::MAX);
    Some((dev, &rest[digits + 1..]))
}

// 道すじを、ファイルシステムとその中の道すじにする。"usb1:/a.txt" は 1 番の外部の USB メモリ、ほかは起動した USB メモリ
pub fn resolve(path: &[u8]) -> Option<(&'static Fat32, &[u8])> {
    match split(path) {
        Some((dev, rest)) => (1..=disk::EXTERNALS).contains(&dev).then(|| mounted(dev))?.map(|fs| (fs, rest)),
        None => Some((launcher::fs()?, path)),
    }
}
