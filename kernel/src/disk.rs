// 起動したディスク（USB メモリか内蔵のディスク）を探して、セクタ単位で読み書きできるようにする。あとからつないだ USB メモリ（外部）も扱う
use crate::remote_update::{BOOT_ID_ADDR, BOOT_ID_LBA, BOOT_MAGIC};
use crate::{bluetooth, ehci::{self, Ehci}, gpt, hid, internal::{self, Internal}, lock, memory, pci::{self, Pci}, uhci::{self, Uhci}, usb::{self, Host}, usb_storage::{Storage, SECTOR}, xhci::{self, Xhci}};
use core::sync::atomic::{AtomicBool, Ordering};

const DISK_ID: [u8; 4] = *b"KNGY"; // boot.asm が MBR に書いたディスクID

const MAX_CONTROLLERS: usize = 16;

// USB メモリは、xHCI・EHCI・UHCI のどれかにつながっている。内蔵のディスクは Internal
enum Disk {
    Internal(Internal),
    Xhci(Drive<Xhci>),
    Ehci(Drive<Ehci>),
    Uhci(Drive<Uhci>),
}

// 外部の USB メモリをいくつまで扱うか。番号（dev）は 1 から。0 は起動した USB メモリ
pub const EXTERNALS: usize = 4;
// インストーラーが書き込む先の内蔵のディスクの番号
#[cfg(feature = "installer")]
pub const TARGET: usize = EXTERNALS + 1;
#[cfg(feature = "installer")]
static mut TARGET_DISK: Option<Internal> = None;

// 書き込む先のディスクを替える。前のものを返す
#[cfg(feature = "installer")]
pub fn set_target(target: Option<Internal>) -> Option<Internal> {
    unsafe { core::mem::replace(&mut *(&raw mut TARGET_DISK), target) }
}

#[cfg(feature = "installer")]
fn on_target(f: impl FnOnce(&mut Internal) -> Result<(), &'static [u8]>) -> Option<()> {
    unsafe { ERROR_LEN = 0 };
    let target = unsafe { (*(&raw mut TARGET_DISK)).as_mut()? };
    f(target).map_err(|reason| set_error(&[usb::Failure { reason, phase: b"", length: 0 }])).ok()
}

impl Disk {
    fn present(&self, dev: usize) -> bool {
        match self {
            Disk::Internal(_) => dev == 0,
            Disk::Xhci(drive) => drive.present(dev),
            Disk::Ehci(drive) => drive.present(dev),
            Disk::Uhci(drive) => drive.present(dev),
        }
    }

    // 外部の USB メモリの番号ごとに、入れ替わった回数
    fn generations(&self) -> [u32; EXTERNALS] {
        match self {
            Disk::Internal(_) => [0; EXTERNALS],
            Disk::Xhci(drive) => drive.generations,
            Disk::Ehci(drive) => drive.generations,
            Disk::Uhci(drive) => drive.generations,
        }
    }

    fn changed(&self) -> bool {
        match self {
            Disk::Internal(_) => false,
            Disk::Xhci(drive) => drive.changed(),
            Disk::Ehci(drive) => drive.changed(),
            Disk::Uhci(drive) => drive.changed(),
        }
    }
}

struct Drive<H: Host> {
    host: H,
    storage: Option<Storage<H>>, // 起動した USB メモリ。つなぎ直せなかったか、内蔵のディスクから起動したなら None
    port: usize,                 // 起動した USB メモリのポート。内蔵のディスクから起動したなら 0
    externals: [Option<(usize, Storage<H>)>; EXTERNALS], // (ポート, 外部の USB メモリ)
    generations: [u32; EXTERNALS],                         // 入れ替わるたびに増える
    others: u64,                                           // 使っていないポート（抜かれるまで試さない）
}

impl<H: Host> Drive<H> {
    fn new(host: H, (port, storage): (usize, Storage<H>)) -> Drive<H> {
        Drive { host, storage: Some(storage), port, externals: [const { None }; EXTERNALS], generations: [0; EXTERNALS], others: 0 }
    }

    // 外部の USB メモリだけを扱う（内蔵のディスクから起動したとき）
    fn external(host: H) -> Drive<H> {
        Drive { host, storage: None, port: 0, externals: [const { None }; EXTERNALS], generations: [0; EXTERNALS], others: 0 }
    }

    // dev 番の USB メモリで f をする
    fn access_on(&mut self, dev: usize, mut f: impl FnMut(&mut Storage<H>, &mut H) -> Option<()>) -> Option<()> {
        if dev == 0 {
            return self.access(f);
        }
        let slot = self.externals.get_mut(dev - 1)?;
        let (port, storage) = slot.as_mut()?;
        if f(storage, &mut self.host).is_some() {
            return Some(());
        }
        usb::take_failure();
        if !self.host.connected(*port) {
            // 抜かれた
            if let Some((_, storage)) = slot.take() {
                storage.close(&mut self.host);
            }
        }
        None
    }

    // 抜かれた外部の USB メモリを外し、新しくつながったものを空いた番号に入れる。
    // taken は、ほかのコントローラの USB メモリが使っている番号
    fn scan(&mut self, taken: [bool; EXTERNALS]) {
        let free = |externals: &[Option<(usize, Storage<H>)>; EXTERNALS]| (0..EXTERNALS).find(|&i| !taken[i] && externals[i].is_none());
        self.others &= !(self.host.refresh_hubs() | bluetooth::retry());
        for slot in &mut self.externals {
            if slot.as_ref().is_some_and(|(port, _)| !self.host.connected(*port)) {
                if let Some((_, storage)) = slot.take() {
                    storage.close(&mut self.host);
                    self.others = 0; // 番号が足りなくて入れられなかったものを、もう一度試す
                }
            }
        }
        self.host.drop_inputs();
        for port in 1..=self.host.ports() {
            let bit = 1u64 << (port % 64);
            if !self.host.connected(port) {
                self.others &= !bit;
                continue;
            }
            if self.used(port) || self.others & bit != 0 {
                continue;
            }
            if let Some(device) = self.host.open_port(port).and_then(|device| hid::attach(&mut self.host, port, device)) {
                match free(&self.externals) {
                    Some(free) => {
                        if let Some(storage) = Storage::open(&mut self.host, device) {
                            self.externals[free] = Some((port, storage));
                            self.generations[free] += 1;
                        }
                    }
                    None => self.host.close(device),
                }
            }
            if !self.used(port) {
                if free(&self.externals).is_some() {
                    self.host.reject(port);
                }
                self.others |= bit;
            }
        }
        usb::take_failure();
    }

    fn used(&self, port: usize) -> bool {
        port == self.port || self.host.has_input(port) || self.externals.iter().flatten().any(|(p, _)| *p == port)
    }

    // 前に scan してから、何かがつながったか抜かれた
    fn changed(&self) -> bool {
        self.host.input_gone()
            || self.host.hub_changed()
            || self.others & bluetooth::retry() != 0
            || (1..=self.host.ports()).filter(|&port| port != self.port).any(|port| {
                self.host.connected(port) != (self.used(port) || self.others & 1 << (port % 64) != 0)
            })
    }

    // 外部の USB メモリの (セクタ数, 製品名)
    fn info(&self, dev: usize) -> Option<(u64, [u8; 16])> {
        self.externals.get(dev.wrapping_sub(1))?.as_ref().map(|(_, storage)| (storage.sectors(), storage.model()))
    }

    fn present(&self, dev: usize) -> bool {
        dev == 0 && self.storage.is_some() || self.externals.get(dev.wrapping_sub(1)).is_some_and(Option::is_some)
    }

    // 外部の USB メモリを全部外す（コントローラをつなぎ直す前）
    fn drop_externals(&mut self) {
        self.others = 0;
        for slot in &mut self.externals {
            if let Some((_, storage)) = slot.take() {
                storage.close(&mut self.host);
            }
        }
    }

    // 失敗したら、コントローラから USB メモリまでつなぎ直して、もう一度だけ試す
    //   実機で電源を入れたまま長く置くと、USB メモリが返事をしなくなることがあるため
    fn access(&mut self, mut f: impl FnMut(&mut Storage<H>, &mut H) -> Option<()>) -> Option<()> {
        unsafe { ERROR_LEN = 0 };
        if let Some(storage) = self.storage.as_mut() {
            if f(storage, &mut self.host).is_some() {
                return Some(());
            }
        }
        let first = usb::take_failure();
        if let Some(storage) = self.storage.take() {
            storage.close(&mut self.host);
        }
        let then = match self.reconnect() {
            Some(()) => {
                let storage = self.storage.as_mut()?;
                usb::take_failure();
                if f(storage, &mut self.host).is_some() {
                    return Some(());
                }
                usb::take_failure()
            }
            None => usb::Failure { reason: usb::stage_message(), phase: b"", length: 0 },
        };
        set_error(&[first, then]);
        None
    }

    fn reconnect(&mut self) -> Option<()> {
        self.drop_externals();
        usb::reset_progress();
        self.host.restart()?;
        self.host.refresh_hubs();
        self.host.drop_inputs();
        usb::progress(1);
        let (port, storage) = find_boot_disk(&mut self.host)?;
        (self.port, self.storage) = (port, Some(storage));
        Some(())
    }
}

// 最後の読み書きが失敗した理由（最初の失敗 / つなぎ直したあと）
static mut ERROR: [u8; 96] = [0; 96];
static mut ERROR_LEN: usize = 0;

fn set_error(failures: &[usb::Failure]) {
    let error = unsafe { &mut *(&raw mut ERROR) };
    let mut len = 0;
    let mut push = |bytes: &[u8]| {
        for &byte in bytes {
            if len < error.len() {
                error[len] = byte;
                len += 1;
            }
        }
    };
    for (i, failure) in failures.iter().enumerate() {
        if i > 0 {
            push(b" / ");
        }
        push(if failure.reason.is_empty() { b"unknown" } else { failure.reason });
        if !failure.phase.is_empty() {
            push(b" in ");
            push(failure.phase);
        }
        if failure.length > 0 {
            let mut digits = [0u8; 20];
            let mut at = digits.len();
            let mut n = failure.length;
            while n > 0 {
                at -= 1;
                digits[at] = b'0' + (n % 10) as u8;
                n /= 10;
            }
            push(b" ");
            push(&digits[at..]);
        }
    }
    unsafe { ERROR_LEN = len };
    crate::log::line(&[crate::log::Part::Text(b"disk: "), crate::log::Part::Text(&error[..len])]);
}

pub fn error() -> Option<&'static [u8]> {
    let len = unsafe { ERROR_LEN };
    (len > 0).then(|| unsafe { &(&*(&raw const ERROR))[..len] })
}

static mut DISK: Option<Disk> = None;
static mut USB: Option<&'static mut [Option<Disk>; MAX_CONTROLLERS]> = None; // 内蔵のディスクから起動したとき、外部の USB メモリを扱うコントローラ
static mut CONTROLLER: Option<Pci> = None; // DISK がつながっているコントローラ
static mut BUSY: bool = false;

// UEFI のローダーが GPT のパーティションから起動したとき、そのパーティションの開始位置（u64）と GUID を置く場所
// （bootloader/uefi の BOOT_PARTITION）
const BOOT_PARTITION: usize = 0x618;
const FIRMWARE: usize = 0x630; // UEFI のローダーが 1 を書く
static mut PARTITION: Option<(u64, [u8; 16])> = None;

// UEFI で起動したか。ローダーが 0x610 より後ろに置いた情報は、これが true のときだけ使える
// （前の版の stage2 は 0 にしないので、カーネルだけを更新した USB では何が残っているか分からない）
pub fn uefi() -> bool {
    cfg!(target_arch = "x86_64") && unsafe { core::ptr::read_volatile(FIRMWARE as *const u32) } == 1
}

// 起動したパーティション（開始位置, GUID）。USB メモリの並び（MBR に KNGY）から起動したなら None
pub fn boot_partition() -> Option<(u64, [u8; 16])> {
    unsafe { PARTITION }
}
static USING: AtomicBool = AtomicBool::new(false); // DISK・USB のコントローラをタスクが使っている（タイマー割り込みからは触らない）

fn disks() -> impl Iterator<Item = &'static mut Disk> {
    let usb = unsafe { (*(&raw mut USB)).as_mut() }.into_iter().flat_map(|disks| disks.iter_mut()).flatten();
    unsafe { (*(&raw mut DISK)).as_mut() }.into_iter().chain(usb)
}

// タイマー割り込みがコントローラを触っている途中に始めないよう、ロックを取って印を付ける
fn start_using() {
    lock::with(|| USING.store(true, Ordering::SeqCst));
}

// dev 番のディスクがつながっているコントローラで f をする
fn using<T>(dev: usize, f: impl FnOnce(&mut Disk) -> T) -> Option<T> {
    let disk = if dev == 0 { unsafe { (*(&raw mut DISK)).as_mut()? } } else { disks().find(|disk| disk.present(dev))? };
    start_using();
    let result = f(disk);
    USING.store(false, Ordering::SeqCst);
    Some(result)
}

pub fn init() -> Result<(), &'static [u8]> {
    let start = if uefi() { unsafe { core::ptr::read_volatile(BOOT_PARTITION as *const u64) } } else { 0 };
    let guid = unsafe { core::ptr::read_volatile((BOOT_PARTITION + 8) as *const [u8; 16]) };
    unsafe { PARTITION = (start != 0).then_some((start, guid)) };
    if start != 0 {
        crate::log::line(&[crate::log::Part::Text(b"disk: boot partition at LBA "), crate::log::Part::Number(start)]);
    }
    let mut found_controller = false;
    let mut disk = None;
    // 使わなかったディスクは止めたままにする（ファームウェアが置いた場所に書き込まれないように）
    internal::open_all(None, |pci, mut internal| {
        if has_boot_id(internal.unit(), |lba, buf| internal.read(lba, buf).ok()) != Some(true) {
            internal.close();
            return true;
        }
        internal.log(b"boot disk");
        unsafe { CONTROLLER = Some(pci) };
        disk = Some(Disk::Internal(internal));
        false
    });
    if disk.is_none() {
        disk = pci::find(xhci::PCI_CLASS, |pci| {
            found_controller = true;
            let mut host = Xhci::open(pci)?;
            usb::progress(1);
            let found = find_boot_disk(&mut host)?;
            unsafe { CONTROLLER = Some(pci) };
            Some(Disk::Xhci(Drive::new(host, found)))
        });
    }
    if disk.is_none() {
        disk = pci::find(ehci::PCI_CLASS, |pci| {
            found_controller = true;
            let mut host = Ehci::open(pci)?;
            usb::progress(1);
            let found = find_boot_disk(&mut host)?;
            unsafe { CONTROLLER = Some(pci) };
            Some(Disk::Ehci(Drive::new(host, found)))
        });
    }
    if disk.is_none() {
        disk = pci::find(uhci::PCI_CLASS, |pci| {
            found_controller = true;
            let mut host = Uhci::open(pci)?;
            usb::progress(1);
            let found = find_boot_disk(&mut host)?;
            unsafe { CONTROLLER = Some(pci) };
            Some(Disk::Uhci(Drive::new(host, found)))
        });
    }
    let Some(disk) = disk else {
        if boot_partition().is_some() {
            return Err(b"Boot partition not found");
        }
        return Err(if found_controller { usb::stage_message() } else { b"USB controller not found" });
    };
    unsafe { DISK = Some(disk) };
    Ok(())
}

// 内蔵のディスクから起動したなら、すべての USB のコントローラを、外部の USB メモリのために開く。そうでなければ false
pub fn open_usb() -> bool {
    if !matches!(unsafe { (*(&raw const DISK)).as_ref() }, Some(Disk::Internal(_))) {
        return false;
    }
    let Some(disks) = memory::alloc_table::<Disk, MAX_CONTROLLERS>() else { return false };
    let mut free = disks.iter_mut();
    let mut add = |disk: Option<Disk>| {
        if let Some((slot, disk)) = disk.and_then(|disk| Some((free.next()?, disk))) {
            *slot = Some(disk);
        }
        None::<()>
    };
    pci::find(ehci::PCI_CLASS, |pci| add(Ehci::open(pci).map(|host| Disk::Ehci(Drive::external(host)))));
    pci::find(xhci::PCI_CLASS, |pci| add(Xhci::open(pci).map(|host| Disk::Xhci(Drive::external(host)))));
    pci::find(uhci::PCI_CLASS, |pci| add(Uhci::open(pci).map(|host| Disk::Uhci(Drive::external(host)))));
    unsafe { USB = Some(disks) };
    true
}

// read で読むディスクが、起動したものか。読めなければ None。GPT のパーティションから起動したなら、
// 開始位置と GUID が同じパーティションがあるか。そうでなければ、MBR のディスク ID と起動 ID が同じか。
// unit は、GPT の位置の単位（512 バイトのセクタ何個分か）
fn has_boot_id(unit: u64, mut read: impl FnMut(u64, &mut [u8]) -> Option<()>) -> Option<bool> {
    if let Some((start, guid)) = boot_partition() {
        let mut sector = [0u8; SECTOR];
        read(unit, &mut sector)?;
        if !gpt::is_header(&sector) {
            return Some(false);
        }
        return Some(gpt::find(unit, read, |p| (p.start == start && p.guid == guid).then_some(()))?.is_some());
    }
    let mut sector = [0u8; SECTOR];
    read(0, &mut sector)?;
    let boot_id = unsafe { &*(BOOT_ID_ADDR as *const [u8; 24]) };
    if sector[0x1B8..0x1BC] != DISK_ID || !boot_id.starts_with(BOOT_MAGIC) {
        return Some(false);
    }
    read(BOOT_ID_LBA, &mut sector)?;
    Some(&sector[..boot_id.len()] == boot_id)
}

// dev 番が、起動した USB メモリか。別のポートに挿し直されると、外部の USB メモリとして見つかることがある
pub fn is_boot(dev: usize) -> Option<bool> {
    if dev == 0 { Some(true) } else { has_boot_id(unit(dev), |lba, buf| read_on(dev, lba, buf)) }
}

// つながっている USB メモリのうち、起動したものを、ポートと一緒に返す
fn find_boot_disk<H: Host>(host: &mut H) -> Option<(usize, Storage<H>)> {
    for port in 1..=host.ports() {
        if host.has_input(port) {
            continue;
        }
        let Some(device) = host.open_port(port) else { continue };
        usb::progress(3);
        let Some(mut storage) = Storage::open(host, device) else { continue };
        usb::progress(5);
        match has_boot_id(1, |lba, buf| storage.read(host, lba, buf)) {
            Some(true) => return Some((port, storage)),
            Some(false) => usb::progress(6),
            None => {}
        }
        storage.close(host);
    }
    None
}

// 起動した USB メモリの lba から buf の長さ分（512 の倍数）読む
pub fn read(lba: u64, buf: &mut [u8]) -> Option<()> {
    read_on(0, lba, buf)
}

// 起動した USB メモリの lba から buf の長さ分（512 の倍数）書く
pub fn write(lba: u64, buf: &[u8]) -> Option<()> {
    write_on(0, lba, buf)
}

pub fn sync() -> Option<()> {
    sync_on(0)
}

// 電源を切る前に、書き込みを終わらせて、起動したディスクを片付ける
pub fn shutdown() {
    sync();
    using(0, |disk| {
        if let Disk::Internal(internal) = disk {
            internal.shutdown();
        }
    });
}

// dev 番（0 は起動した USB メモリ、1 からは外部）の USB メモリを読む
pub fn read_on(dev: usize, lba: u64, buf: &mut [u8]) -> Option<()> {
    #[cfg(feature = "installer")]
    if dev == TARGET {
        return on_target(|target| target.read(lba, buf));
    }
    using(dev, |disk| match disk {
        Disk::Internal(internal) => on_internal(dev, || internal.read(lba, buf)),
        Disk::Xhci(drive) => drive.access_on(dev, |storage, host| storage.read(host, lba, buf)),
        Disk::Ehci(drive) => drive.access_on(dev, |storage, host| storage.read(host, lba, buf)),
        Disk::Uhci(drive) => drive.access_on(dev, |storage, host| storage.read(host, lba, buf)),
    })?
}

pub fn write_on(dev: usize, lba: u64, buf: &[u8]) -> Option<()> {
    #[cfg(feature = "installer")]
    if dev == TARGET {
        return on_target(|target| target.write(lba, buf));
    }
    using(dev, |disk| match disk {
        Disk::Internal(internal) => on_internal(dev, || internal.write(lba, buf)),
        Disk::Xhci(drive) => drive.access_on(dev, |storage, host| storage.write(host, lba, buf)),
        Disk::Ehci(drive) => drive.access_on(dev, |storage, host| storage.write(host, lba, buf)),
        Disk::Uhci(drive) => drive.access_on(dev, |storage, host| storage.write(host, lba, buf)),
    })?
}

pub fn sync_on(dev: usize) -> Option<()> {
    #[cfg(feature = "installer")]
    if dev == TARGET {
        return on_target(Internal::sync);
    }
    using(dev, |disk| match disk {
        Disk::Internal(internal) => on_internal(dev, || internal.sync()),
        Disk::Xhci(drive) => drive.access_on(dev, Storage::sync),
        Disk::Ehci(drive) => drive.access_on(dev, Storage::sync),
        Disk::Uhci(drive) => drive.access_on(dev, Storage::sync),
    })?
}

// 内蔵のディスクは起動したもの（0 番）だけを扱う。失敗したら理由を残す
fn on_internal(dev: usize, f: impl FnOnce() -> Result<(), &'static [u8]>) -> Option<()> {
    unsafe { ERROR_LEN = 0 };
    if dev != 0 {
        return None;
    }
    f().map_err(|reason| set_error(&[usb::Failure { reason, phase: b"", length: 0 }])).ok()
}

// 外部の USB メモリとマウスを探し直す（抜かれたものを外し、新しくつながったものを入れる）
pub fn scan() {
    start_using();
    for disk in disks() {
        let own = |i: usize| disk.present(i + 1);
        let taken = core::array::from_fn(|i| !own(i) && disks().any(|disk| disk.present(i + 1)));
        match disk {
            Disk::Internal(_) => {}
            Disk::Xhci(drive) => drive.scan(taken),
            Disk::Ehci(drive) => drive.scan(taken),
            Disk::Uhci(drive) => drive.scan(taken),
        }
    }
    USING.store(false, Ordering::SeqCst);
}

// scan が必要か
pub fn ports_changed() -> bool {
    !USING.load(Ordering::SeqCst) && disks().any(|disk| disk.changed())
}

// 届いているマウス・キーボードのレポートを受け取る（タイマー割り込みから呼ぶ）
//   タスクがコントローラを使っている間は、そのタスクが返事を待ちながら受け取る
pub fn poll_inputs() {
    if USING.load(Ordering::SeqCst) {
        return;
    }
    for disk in disks() {
        match disk {
            Disk::Xhci(drive) => drive.host.poll_inputs(),
            Disk::Uhci(drive) => drive.host.poll_inputs(),
            Disk::Internal(_) | Disk::Ehci(_) => {}
        }
    }
}

pub fn controller_pci() -> Option<Pci> {
    unsafe { CONTROLLER }
}

// dev 番の USB メモリがつながっていれば、その代（差し替えるたびに変わる）を返す
pub fn present(dev: usize) -> Option<u32> {
    // 別のコントローラに挿し替えても代が変わるように、すべてのコントローラの分を足す
    disks().any(|disk| disk.present(dev)).then(|| if dev == 0 { 0 } else { disks().map(|disk| disk.generations()[dev - 1]).sum() })
}

// dev 番のディスクの 1 ブロックが 512 バイトのセクタ何個分か。GPT の位置はブロック単位で書かれている
pub fn unit(dev: usize) -> u64 {
    #[cfg(feature = "installer")]
    if dev == TARGET {
        return unsafe { (*(&raw const TARGET_DISK)).as_ref() }.map_or(1, Internal::unit);
    }
    match unsafe { (*(&raw const DISK)).as_ref() } {
        Some(Disk::Internal(internal)) if dev == 0 => internal.unit(),
        _ => 1,
    }
}

// 外部の USB メモリの (セクタ数, 製品名)
pub fn info(dev: usize) -> Option<(u64, [u8; 16])> {
    disks().find_map(|disk| match disk {
        Disk::Internal(_) => None,
        Disk::Xhci(drive) => drive.info(dev),
        Disk::Ehci(drive) => drive.info(dev),
        Disk::Uhci(drive) => drive.info(dev),
    })
}

// 起動したディスクがつながっているコントローラの種類
pub fn controller() -> Option<&'static [u8]> {
    match unsafe { (*(&raw const DISK)).as_ref()? } {
        Disk::Internal(internal) => Some(internal.name()),
        Disk::Xhci(_) => Some(b"xHCI (USB 3.0)"),
        Disk::Ehci(_) => Some(b"EHCI (USB 2.0)"),
        Disk::Uhci(_) => Some(b"UHCI (USB 1.1)"),
    }
}

// ほかのタスクがディスクを借りている（割り込みを止めた状態で呼ぶ）
pub fn busy() -> bool {
    unsafe { BUSY }
}

// ディスクを借りて f を動かす。USB の返事を待つ時間を測れるように、その間だけ割り込みを受け付ける
// 他のタスクが使っていたら、終わるまで待つ（割り込みを止めた状態で呼ぶ）
pub fn locked<T>(f: impl FnOnce() -> T) -> T {
    unsafe {
        while BUSY {
            lock::leave_and_halt(); // 使っているタスクに順番を譲る
            lock::enter();
        }
        BUSY = true;
        let result = lock::without(f);
        BUSY = false;
        result
    }
}
