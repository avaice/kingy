// ドライバを読み込む。ドライバは USB メモリの system/drivers/ にあるファイルで、
// PCI の機器と ID が合ったものだけをメモリに置いて、機器を任せる
//
// ファイルの並び（tools/pack_driver.py が作る。数は u32）:
//   "KDRV"、版、CPU の bit 数、機器の種類、入口、中身の大きさ、メモリに置いたときの大きさ、直す番地の数、ID の数
//   対応している（ベンダーID, デバイスID）。u16 が2つずつ。なければ、その種類の機器すべて
//   中身（コードとデータ。0 番地に置くものとして作られている）
//   直す番地（中身のうち、置いた番地を足す場所）
//   署名（ここまでに付けたもの）
use crate::fat32::{Entry, Fat32};
use crate::pci::{self, Pci};
use crate::{driver_api, io, log, memory, update};
use driver::abi;

const DIR: &[u8] = b"system/drivers";
const HEAD_SIZE: usize = 512; // ID までは、ファイルの先頭のここまでに収まっている
const FIXED: usize = 36;      // ID の前までの大きさ
const MAX_SIZE: usize = 4 << 20;

struct Head<'a> {
    class: u32,
    entry: usize,
    image: usize,
    memory: usize,
    relocs: usize,
    ids: &'a [u8],
}

impl Head<'_> {
    fn supports(&self, device: Pci) -> bool {
        let id = [device.vendor(), device.device_id()];
        self.ids.is_empty() || self.ids.chunks_exact(4).any(|chunk| [u16::from_le_bytes([chunk[0], chunk[1]]), u16::from_le_bytes([chunk[2], chunk[3]])] == id)
    }
}

fn word(data: &[u8], index: usize) -> Option<usize> {
    let bytes = data.get(index * 4..index * 4 + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
}

// このカーネルで動かせるドライバなら、その見出し
fn parse(data: &[u8]) -> Option<Head<'_>> {
    if data.get(..4)? != abi::MAGIC || word(data, 1)? != abi::VERSION as usize || word(data, 2)? != usize::BITS as usize {
        return None;
    }
    Some(Head {
        class: word(data, 3)? as u32,
        entry: word(data, 4)?,
        image: word(data, 5)?,
        memory: word(data, 6)?,
        relocs: word(data, 7)?,
        ids: data.get(FIXED..FIXED + word(data, 8)?.checked_mul(4)?)?,
    })
}

fn free(addr: usize, pages: usize) {
    for page in 0..pages {
        memory::free(addr + page * memory::PAGE_SIZE);
    }
}

// 起動時に、ブートディスクが読めるようになったら呼ぶ。wanted は、読み込んでよい機器の種類か
pub fn load(fs: &Fat32, wanted: fn(class: u32) -> bool) {
    log_network_devices();
    let Some(dir) = fs.open(DIR).filter(|entry| entry.dir) else {
        return;
    };
    for index in 0.. {
        let mut file = None;
        let mut at = 0;
        let (mut name, mut name_len) = ([0; 32], 0); // ログに出す、名前の始まり
        fs.read_dir(&dir, |found, entry| {
            if !entry.dir {
                if at == index {
                    file = Some(*entry);
                    name_len = found.len().min(name.len());
                    name[..name_len].copy_from_slice(&found[..name_len]);
                }
                at += 1;
            }
            file.is_none()
        });
        let Some(file) = file else {
            break;
        };
        #[cfg(feature = "lab")]
        log::line(&[log::Part::Text(b"lab: loading "), log::Part::Text(&name[..name_len])]);
        if start(fs, &file, wanted).is_none() {
            log::line(&[log::Part::Text(b"driver: "), log::Part::Text(&name[..name_len]), log::Part::Text(b" rejected")]);
        }
    }
}

// LAN の機器の ID をログに書く。ドライバが合わないときに、何の機器かを確かめられるように
fn log_network_devices() {
    pci::scan(|device| {
        if device.class() >> 16 == 0x02 {
            log::line(&[
                log::Part::Text(b"pci: network "), log::Part::Hex(device.vendor() as u64), log::Part::Text(b":"),
                log::Part::Hex(device.device_id() as u64), log::Part::Text(b" class "), log::Part::Hex(device.class() as u64),
            ]);
        }
        None::<()>
    });
}

// ドライバに合う機器があれば、メモリに置いて任せる。動かせないファイルなら None
fn start(fs: &Fat32, file: &Entry, wanted: fn(class: u32) -> bool) -> Option<()> {
    let mut first = [0; HEAD_SIZE];
    let size = fs.read_into(file, &mut first)?;
    let head = parse(&first[..size.min(HEAD_SIZE)])?;
    if !wanted(head.class) || pci::find(head.class, |device| head.supports(device).then_some(())).is_none() {
        return Some(());
    }
    let (base, pages, entry) = place(fs, file)?;
    #[cfg(feature = "lab")]
    log::line(&[log::Part::Text(b"lab: probing at "), log::Part::Hex(base as u64)]);
    let entry: abi::Entry = unsafe { core::mem::transmute(entry) };
    // 機器を使えるようにしている途中で、タイマー割り込みがその機器を触らないようにする
    let started = io::without_interrupts(|| {
        pci::find(head.class, |device| (head.supports(device) && unsafe { entry(&driver_api::API, device) }).then_some(()))
    });
    if started.is_none() {
        free(base, pages);
    }
    Some(())
}

// 署名を確かめてからメモリに置いて、(置いた番地, ページ数, 入口の番地) を返す
fn place(fs: &Fat32, file: &Entry) -> Option<(usize, usize, usize)> {
    let size = file.size as usize;
    if size > MAX_SIZE {
        return None;
    }
    let file_pages = size.div_ceil(memory::PAGE_SIZE);
    let buffer = memory::alloc_contiguous(file_pages)?;
    let data = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, size) };
    let placed = (|| {
        fs.read_file(file, data)?;
        let body = update::verified_driver(data)?;
        let head = parse(body)?;
        let (image, relocs) = body.get(FIXED + head.ids.len()..)?.split_at_checked(head.image)?;
        let offsets = || relocs.chunks_exact(4).map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize);
        if relocs.len() != head.relocs.checked_mul(4)?
            || head.entry >= head.image
            || head.memory < head.image
            || head.memory > MAX_SIZE
            || offsets().any(|offset| offset + size_of::<usize>() > head.image)
        {
            return None;
        }
        let pages = head.memory.div_ceil(memory::PAGE_SIZE);
        let base = memory::alloc_contiguous(pages)?; // 0 で埋めてある
        unsafe {
            core::ptr::copy_nonoverlapping(image.as_ptr(), base as *mut u8, image.len());
            for offset in offsets() {
                let at = (base + offset) as *mut usize;
                at.write_unaligned(at.read_unaligned().wrapping_add(base));
            }
        }
        Some((base, pages, base + head.entry))
    })();
    free(buffer, file_pages);
    placed
}
