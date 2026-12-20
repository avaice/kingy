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

// 道すじを、ファイルシステムとその中の道すじにする。"usb1:/a.txt" は 1 番の外部の USB メモリ、ほかは起動した USB メモリ
pub fn resolve(path: &[u8]) -> Option<(&'static Fat32, &[u8])> {
    if let Some(rest) = path.strip_prefix(b"usb") {
        let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && rest.get(digits) == Some(&b':') {
            let dev = core::str::from_utf8(&rest[..digits]).ok()?.parse::<usize>().ok()?;
            if !(1..=disk::EXTERNALS).contains(&dev) {
                return None;
            }
            return Some((mounted(dev)?, &rest[digits + 1..]));
        }
    }
    Some((launcher::fs()?, path))
}
