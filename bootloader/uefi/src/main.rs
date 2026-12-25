// UEFI で起動するときのローダー（EFI/BOOT/BOOTX64.EFI）
// BIOS で起動するときの boot.asm・stage2.asm と同じ形で、カーネルに渡す
//   起動したディスクの MBR に KNGY があれば（USB メモリ）、KERNEL_LBA〜 のカーネルを 0x200000 に、起動 ID を 0xA000 に読む
//   なければ（GPT のディスクに入れたとき）、system/kernel.bin のある GPT のパーティションを探してカーネルを読み、
//   そのパーティションの開始位置と GUID を 0x618 に置く。同じディスクのものを先に選ぶ
//   インストーラーが頼んだ起動項目があれば、カーネルを読む前に登録して、そこから起動し直す
//   画面（GOP）の情報を 0x600 に、RSDP の場所を 0x610 に、メモリの一覧を E820 の形で 0x1000 に置く
//   stage2 と同じページングの表と GDT にして、カーネルの見出しにある入口に飛ぶ
// 画面のモードは、ここで決めたまま変えられない。カーネルが 0x8004（stage2 の change_mode）を呼んでも、失敗が返る
#![no_std]
#![no_main]

#[allow(dead_code)]
#[path = "../../../shared/remote_update.rs"]
mod remote_update;

use core::{ffi::c_void, panic::PanicInfo, ptr};
use remote_update::{BOOT_ID_ADDR, BOOT_ID_LBA, ENTRY_MAGIC, INSTALLER_LBA, INSTALLER_LIMIT, INSTALL_FLAG_LBA, INSTALL_MAGIC, KERNEL_FILE, KERNEL_LBA, KERNEL_LIMIT, SECTOR};

type Handle = *mut c_void;
type Status = usize;
const SUCCESS: Status = 0;

const ALLOCATE_ANY_PAGES: u32 = 0;
const ALLOCATE_ADDRESS: u32 = 2;
const LOADER_CODE: u32 = 1;
const LOADER_DATA: u32 = 2;
const PAGE: usize = 4096;

#[derive(PartialEq)]
#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const LOADED_IMAGE: Guid = Guid(0x5B1B31A1, 0x9562, 0x11D2, [0x8E, 0x3F, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B]);
const DEVICE_PATH: Guid = Guid(0x09576E91, 0x6D3F, 0x11D2, [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B]);
const BLOCK_IO: Guid = Guid(0x964E5B21, 0x6459, 0x11D2, [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B]);
const SIMPLE_FILE_SYSTEM: Guid = Guid(0x964E5B22, 0x6459, 0x11D2, [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B]);
const GOP: Guid = Guid(0x9042A9DE, 0x23DC, 0x4A38, [0x96, 0xFB, 0x7A, 0xDE, 0xD0, 0x80, 0x51, 0x6A]);
const ACPI_20: Guid = Guid(0x8868E871, 0xE4F1, 0x11D3, [0xBC, 0x22, 0x00, 0x80, 0xC7, 0x3C, 0x88, 0x81]);
const GLOBAL_VARIABLE: Guid = Guid(0x8BE4DF61, 0x93CA, 0x11D2, [0xAA, 0x0D, 0x00, 0xE0, 0x98, 0x03, 0x2B, 0x8C]);
const ACPI_10: Guid = Guid(0xEB9D2D30, 0x2D88, 0x11D3, [0x9A, 0x16, 0x00, 0x90, 0x27, 0x3F, 0xC1, 0x4D]);

#[repr(C)]
struct SystemTable {
    header: [u8; 24],
    vendor: *const u16,
    revision: u32,
    console_in: Handle,
    con_in: *mut c_void,
    console_out: Handle,
    con_out: *mut TextOutput,
    console_err: Handle,
    std_err: *mut c_void,
    runtime: *const RuntimeServices,
    boot: *const BootServices,
    table_count: usize,
    tables: *const ConfigTable,
}

#[repr(C)]
struct ConfigTable {
    guid: Guid,
    table: *const c_void,
}

#[repr(C)]
struct TextOutput {
    reset: usize,
    output_string: extern "efiapi" fn(*mut TextOutput, *const u16) -> Status,
}

// 使わない関数は usize で場所だけ取っておく
#[repr(C)]
struct BootServices {
    header: [u8; 24],
    raise_tpl: usize,
    restore_tpl: usize,
    allocate_pages: extern "efiapi" fn(u32, u32, usize, *mut u64) -> Status,
    free_pages: usize,
    get_memory_map: extern "efiapi" fn(*mut usize, *mut u8, *mut usize, *mut usize, *mut u32) -> Status,
    allocate_pool: extern "efiapi" fn(u32, usize, *mut *mut u8) -> Status,
    free_pool: usize,
    events: [usize; 6],
    install_protocol: usize,
    reinstall_protocol: usize,
    uninstall_protocol: usize,
    handle_protocol: extern "efiapi" fn(Handle, *const Guid, *mut *mut c_void) -> Status,
    reserved: usize,
    register_protocol_notify: usize,
    locate_handle: usize,
    locate_device_path: extern "efiapi" fn(*const Guid, *mut *const u8, *mut Handle) -> Status,
    install_configuration_table: usize,
    images: [usize; 4],
    exit_boot_services: extern "efiapi" fn(Handle, usize) -> Status,
    misc: [usize; 3],
    controllers: [usize; 2],
    open_protocols: [usize; 3],
    protocols_per_handle: usize,
    locate_handle_buffer: extern "efiapi" fn(u32, *const Guid, *mut c_void, *mut usize, *mut *mut Handle) -> Status,
    locate_protocol: extern "efiapi" fn(*const Guid, *mut c_void, *mut *mut c_void) -> Status,
}

#[repr(C)]
struct RuntimeServices {
    header: [u8; 24],
    time: [usize; 4],
    virtual_memory: [usize; 2],
    get_variable: extern "efiapi" fn(*const u16, *const Guid, *mut u32, *mut usize, *mut u8) -> Status,
    get_next_variable_name: usize,
    set_variable: extern "efiapi" fn(*const u16, *const Guid, u32, usize, *const u8) -> Status,
    get_next_high_monotonic_count: usize,
    reset_system: extern "efiapi" fn(u32, Status, usize, *const c_void) -> !,
}

#[repr(C)]
struct LoadedImage {
    revision: u32,
    parent: Handle,
    system: *mut SystemTable,
    device: Handle,
}

#[repr(C)]
struct BlockIo {
    revision: u64,
    media: *const Media,
    reset: usize,
    read_blocks: extern "efiapi" fn(*mut BlockIo, u32, u64, usize, *mut u8) -> Status,
    write_blocks: extern "efiapi" fn(*mut BlockIo, u32, u64, usize, *const u8) -> Status,
    flush_blocks: extern "efiapi" fn(*mut BlockIo) -> Status,
}

#[repr(C)]
struct SimpleFileSystem {
    revision: u64,
    open_volume: extern "efiapi" fn(*mut SimpleFileSystem, *mut *mut File) -> Status,
}

#[repr(C)]
struct File {
    revision: u64,
    open: extern "efiapi" fn(*mut File, *mut *mut File, *const u16, u64, u64) -> Status,
    close: extern "efiapi" fn(*mut File) -> Status,
    delete: usize,
    read: extern "efiapi" fn(*mut File, *mut usize, *mut u8) -> Status,
}

#[repr(C)]
struct Media {
    id: u32,
    removable: u8,
    present: u8,
    logical_partition: u8,
    read_only: u8,
    write_caching: u8,
    block_size: u32,
}

#[repr(C)]
struct Gop {
    query_mode: extern "efiapi" fn(*mut Gop, u32, *mut usize, *mut *const ModeInfo) -> Status,
    set_mode: extern "efiapi" fn(*mut Gop, u32) -> Status,
    blt: usize,
    mode: *const GopMode,
}

#[repr(C)]
struct GopMode {
    max_mode: u32,
    mode: u32,
    info: *const ModeInfo,
    info_size: usize,
    fb_base: u64,
    fb_size: usize,
}

#[repr(C)]
struct ModeInfo {
    version: u32,
    width: u32,
    height: u32,
    format: u32,
    masks: [u32; 4],
    stride: u32, // 1行の画素数
}

const BGRX: u32 = 1; // 1画素 32bit で、メモリに 青・緑・赤・空き の順（0x00RRGGBB）

// dev.sh が QEMU 用に作るときは、その解像度にする（stage2.asm の QEMU_WIDTH）
const fn number(text: &str) -> u32 {
    let bytes = text.as_bytes();
    let mut n = 0;
    let mut i = 0;
    while i < bytes.len() {
        n = n * 10 + (bytes[i] - b'0') as u32;
        i += 1;
    }
    n
}
const QEMU: Option<(u32, u32)> = match (option_env!("KINGY_QEMU_WIDTH"), option_env!("KINGY_QEMU_HEIGHT")) {
    (Some(width), Some(height)) => Some((number(width), number(height))),
    _ => None,
};
const QEMU_NATIVE: u16 = 0xFFFE; // kernel/src/display.rs の QEMU_NATIVE

// カーネルに渡す場所（stage2.asm と kernel の同じ名前の定数と同じにする）
const FB_INFO: usize = 0x600;
const RSDP_ADDR: usize = 0x610;
const BOOT_PARTITION: usize = 0x618; // 開始位置（u64）と GUID（16バイト）。kernel/src/disk.rs の BOOT_PARTITION
const FIRMWARE: usize = 0x630; // UEFI で起動したら 1。kernel/src/disk.rs の FIRMWARE
const BY_PROTOCOL: u32 = 2;
const READ_ONLY: u64 = 1;
const E820_COUNT: usize = 0x0FF8;
const E820_TABLE: usize = 0x1000;
const E820_MAX: usize = 64;
const VIDEO_MEMORY: usize = 0x9112;
const MODE_COUNT: usize = 0x9400;
const MODE_TABLE: usize = 0x9404;
const TRAMPOLINE: usize = 0x8000;
const PAGE_TABLES: usize = 0x10000;
const KERNEL: usize = 0x200000;    // kernel/kernel.ld・stage2.asm の KERNEL_ADDR
const KERNEL_END: usize = 0x2000000; // stage2.asm の BOOT_MAP × 2MB。ここまでを同じ番地のまま見えるようにする
const KERNEL_MAGIC: u32 = 0x59474E4B; // "KNGY"

// カーネルに渡す低い番地。ExitBootServices の後に書く。先に借りるが、借りられなくても、
// ファームウェアが起動するまでの間だけ使っている場所なら、ExitBootServices の後は使える（check_low）
const LOW: [(usize, usize, u32); 5] = [
    (0x0000, 0x8000, LOADER_DATA),          // 画面・RSDP・E820 の情報と、カーネルのスタック（〜0x7000）
    (TRAMPOLINE, 0x1000, LOADER_CODE),      // ここに置いた命令を実行するので LoaderCode
    (0x9000, 0x2000, LOADER_DATA),          // モードの一覧と起動 ID
    (PAGE_TABLES, 0x4000, LOADER_DATA),     // ページングの表
    (0x100000, 0x100000, LOADER_DATA),      // カーネルが最初に貸し出すメモリ（〜2MB）。カーネルの場所は、見出しを読んでから借りる
];

static mut CON_OUT: *mut TextOutput = ptr::null_mut();

fn print(text: &[u8]) {
    let mut buf = [0u16; 64];
    for chunk in text.chunks(buf.len() - 1) {
        for (to, &from) in buf.iter_mut().zip(chunk) {
            *to = from as u16;
        }
        buf[chunk.len()] = 0;
        unsafe { ((*CON_OUT).output_string)(CON_OUT, buf.as_ptr()) };
    }
}

fn halt() -> ! {
    loop {
        unsafe { core::arch::asm!("hlt") };
    }
}

fn fail(message: &[u8]) -> ! {
    print(b"Kingy: ");
    print(message);
    print(b"\r\n");
    halt()
}

fn fail_at(message: &[u8], addr: usize) -> ! {
    let mut hex = *b"0x0000000000000000";
    for (i, digit) in hex[2..].iter_mut().enumerate() {
        *digit = b"0123456789ABCDEF"[addr >> (60 - i * 4) & 0xF];
    }
    print(b"Kingy: ");
    print(message);
    print(&hex);
    print(b"\r\n");
    halt()
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    halt()
}

fn protocol<T>(boot: &BootServices, handle: Handle, guid: &Guid) -> Option<*mut T> {
    let mut found = ptr::null_mut();
    ((boot.handle_protocol)(handle, guid, &mut found) == SUCCESS).then_some(found.cast())
}

fn allocate(boot: &BootServices, bytes: usize) -> *mut u8 {
    let mut addr = 0;
    if (boot.allocate_pages)(ALLOCATE_ANY_PAGES, LOADER_DATA, bytes.div_ceil(PAGE), &mut addr) != SUCCESS {
        fail(b"out of memory");
    }
    addr as *mut u8
}

// device path の最後のノード（終わりの印の手前）の位置
fn last_node(path: *const u8) -> Option<usize> {
    let (mut at, mut last) = (0, None);
    loop {
        let node = unsafe { core::slice::from_raw_parts(path.add(at), 4) };
        if node[0] == 0x7F && node[1] == 0xFF {
            return last;
        }
        let len = u16::from_le_bytes([node[2], node[3]]) as usize;
        if len < 4 || at > 4096 {
            return None;
        }
        last = Some(at);
        at += len;
    }
}

fn device_path(boot: &BootServices, handle: Handle) -> Option<*const u8> {
    protocol::<u8>(boot, handle, &DEVICE_PATH).map(|path| path as *const u8)
}

// パーティションの device path の最後のノード（HardDrive）。GPT なら（ノードの位置, 開始位置（ブロック単位）, GUID）
fn gpt_partition(path: *const u8) -> Option<(usize, u64, [u8; 16])> {
    let at = last_node(path)?;
    let node = unsafe { core::slice::from_raw_parts(path.add(at), 42) };
    if node[0] != 4 || node[1] != 1 || u16::from_le_bytes([node[2], node[3]]) < 42 || node[41] != 2 {
        return None;
    }
    let start = u64::from_le_bytes(node[8..16].try_into().ok()?);
    Some((at, start, node[24..40].try_into().ok()?))
}

// 起動したパーティションの device path から、最後の HardDrive を除くと、ディスク全体の device path になる。
// ディスク全体と、その device path（終わりの印を除く）を返す
fn boot_disk(boot: &BootServices, image: Handle) -> Option<(*mut BlockIo, &'static [u8])> {
    static mut PATH: [u8; 512] = [0; 512];
    let loaded = protocol::<LoadedImage>(boot, image, &LOADED_IMAGE)?;
    let path = device_path(boot, unsafe { (*loaded).device })?;
    let start = last_node(path)?;
    let node = unsafe { core::slice::from_raw_parts(path.add(start), 2) };
    let disk = unsafe { &mut *(&raw mut PATH) };
    if node != [4, 1] || start + 4 > disk.len() {
        return None;
    }
    unsafe { ptr::copy_nonoverlapping(path, disk.as_mut_ptr(), start) };
    disk[start..start + 4].copy_from_slice(&[0x7F, 0xFF, 4, 0]);

    let mut rest = disk.as_ptr();
    let mut handle = ptr::null_mut();
    if (boot.locate_device_path)(&BLOCK_IO, &mut rest, &mut handle) != SUCCESS || unsafe { *rest } != 0x7F {
        return None;
    }
    let io = protocol::<BlockIo>(boot, handle, &BLOCK_IO)?;
    let media = unsafe { &*(*io).media };
    (media.logical_partition == 0).then(|| (io, &disk[..start]))
}

// ディスクの MBR に KNGY がある（USB メモリの並び）
fn kingy_mbr(boot: &BootServices, io: *mut BlockIo) -> bool {
    if unsafe { (*(*io).media).block_size } as usize != SECTOR {
        return false;
    }
    let mbr = allocate(boot, SECTOR);
    read(io, 0, mbr, SECTOR);
    let mbr = unsafe { core::slice::from_raw_parts(mbr, SECTOR) };
    &mbr[0x1B8..0x1BC] == b"KNGY" && mbr[510..] == [0x55, 0xAA]
}

// カーネルの見出し（kernel/kernel.ld: "KNGY"・大きさ・入口・終わり）を確かめ、カーネルの場所を借りる。大きさを返す
fn claim_kernel(boot: &BootServices, head: &[u8], limit: usize) -> usize {
    static mut CLAIMED: usize = KERNEL; // ここまで借りた
    let word = |i: usize| u32::from_le_bytes([head[i * 4], head[i * 4 + 1], head[i * 4 + 2], head[i * 4 + 3]]) as usize;
    let (size, end) = (word(1), word(3).next_multiple_of(PAGE));
    if word(0) != KERNEL_MAGIC as usize || !(16..=limit).contains(&size) || end < KERNEL + size || end > KERNEL_END {
        fail(b"broken kernel");
    }
    let claimed = unsafe { CLAIMED };
    let mut at = claimed as u64;
    if end > claimed && (boot.allocate_pages)(ALLOCATE_ADDRESS, LOADER_DATA, (end - claimed) / PAGE, &mut at) != SUCCESS {
        fail_at(b"memory in use at ", claimed);
    }
    unsafe { CLAIMED = CLAIMED.max(end) };
    size
}

const NOT_FOUND: Status = 1 << (usize::BITS - 1) | 14;
const VARIABLE: u32 = 7; // 電源を切っても残し、起動中も OS からも読める

// UEFI の変数の名前。Boot0000 のような番号付きの名前なら number も渡す
fn variable_name(name: &[u8], number: Option<u16>) -> [u16; 16] {
    let mut out = [0u16; 16];
    for (to, &from) in out.iter_mut().zip(name) {
        *to = from as u16;
    }
    if let Some(number) = number {
        for i in 0..4 {
            out[name.len() + i] = b"0123456789ABCDEF"[(number >> (12 - i * 4) & 0xF) as usize] as u16;
        }
    }
    out
}

// 変数を読んで、大きさを返す。なければ Some(None)、読めなければ None
fn get_variable(runtime: &RuntimeServices, name: &[u16; 16], buf: &mut [u8]) -> Option<Option<usize>> {
    let mut size = buf.len();
    match (runtime.get_variable)(name.as_ptr(), &GLOBAL_VARIABLE, ptr::null_mut(), &mut size, buf.as_mut_ptr()) {
        SUCCESS => Some(Some(size)),
        NOT_FOUND => Some(None),
        _ => None,
    }
}

fn set_variable(runtime: &RuntimeServices, name: &[u16; 16], data: &[u8]) -> Option<()> {
    ((runtime.set_variable)(name.as_ptr(), &GLOBAL_VARIABLE, VARIABLE, data.len(), data.as_ptr()) == SUCCESS).then_some(())
}

// インストーラーが INSTALL_FLAG_LBA に書いたパーティションの EFI/BOOT/BOOTX64.EFI を、起動項目の先頭に登録する
fn register_entry(runtime: &RuntimeServices, request: &[u8]) -> Option<()> {
    static mut OPTION: [u8; 256] = [0; 256];
    static mut OTHER: [u8; 4096] = [0; 4096];
    let (option, other) = unsafe { (&mut *(&raw mut OPTION), &mut *(&raw mut OTHER)) };
    let mut len = 0;
    let mut push = |bytes: &[u8]| {
        option[len..len + bytes.len()].copy_from_slice(bytes);
        len += bytes.len();
    };
    // EFI_LOAD_OPTION: 有効・device path の長さ・名前・device path（HardDrive・ファイル・終わり）
    const PATH: &str = "\\EFI\\BOOT\\BOOTX64.EFI\0";
    let file = 4 + PATH.len() * 2;
    push(&1u32.to_le_bytes());
    push(&((42 + file + 4) as u16).to_le_bytes());
    "Kingy\0".encode_utf16().for_each(|c| push(&c.to_le_bytes()));
    push(&[4, 1, 42, 0]);
    push(&request[8..12]);   // 番号
    push(&request[16..48]);  // 開始位置・セクタ数・GUID
    push(&[2, 2]);           // GPT、GUID で見分ける
    push(&[4, 4]);
    push(&(file as u16).to_le_bytes());
    PATH.encode_utf16().for_each(|c| push(&c.to_le_bytes()));
    push(&[0x7F, 0xFF, 4, 0]);
    let option = &option[..len];
    const DRIVE: usize = 6 + 12 + 4 + 4; // HardDrive の開始位置まで

    // 同じ場所に登録したものがあれば、書き換える。なければ、空いている番号
    let mut free = None;
    let mut same = None;
    for number in 0..0x1000 {
        match get_variable(runtime, &variable_name(b"Boot", Some(number)), other) {
            Some(Some(size)) if size >= DRIVE + 8 && other[6..18] == option[6..18] && other[DRIVE..DRIVE + 8] == option[DRIVE..DRIVE + 8] => {
                same = Some(number);
                break;
            }
            Some(None) if free.is_none() => free = Some(number),
            _ => {}
        }
        // 番号は、続けて使われているとは限らない。空きが見つかったら、少し先まで探す
        if free.is_some_and(|free| number >= free + 64) {
            break;
        }
    }
    let number = same.or(free)?;
    set_variable(runtime, &variable_name(b"Boot", Some(number)), option)?;

    let order = variable_name(b"BootOrder", None);
    let size = get_variable(runtime, &order, &mut other[2..])?.unwrap_or(0) & !1;
    other[..2].copy_from_slice(&number.to_le_bytes());
    let mut end = 2;
    for at in (2..2 + size).step_by(2) {
        if other[at..at + 2] != number.to_le_bytes() {
            other.copy_within(at..at + 2, end);
            end += 2;
        }
    }
    set_variable(runtime, &order, &other[..end])?;
    set_variable(runtime, &variable_name(b"BootNext", None), &number.to_le_bytes())
}

// 次も、今と同じ起動項目（USB メモリ）から起動する。インストールのあとに、ローダーが起動項目を登録できるように
fn boot_again(runtime: &RuntimeServices) {
    let mut current = [0u8; 2];
    if get_variable(runtime, &variable_name(b"BootCurrent", None), &mut current) == Some(Some(2)) {
        let _ = set_variable(runtime, &variable_name(b"BootNext", None), &current);
    }
}

// インストーラーが頼んだ起動項目があれば、登録して起動し直す。起動し直しても繰り返さないように、先に印を消す
fn register(boot: &BootServices, runtime: &RuntimeServices, io: *mut BlockIo) {
    let sector = allocate(boot, SECTOR);
    read(io, INSTALL_FLAG_LBA, sector, SECTOR);
    let mut request = [0u8; 48];
    request.copy_from_slice(unsafe { core::slice::from_raw_parts(sector, 48) });
    if !request.starts_with(ENTRY_MAGIC) {
        return;
    }
    // 別の PC で起動したときは、頼まれたまま残して、USB メモリのカーネルで起動する
    let found = file_systems(boot).iter().any(|&handle| {
        device_path(boot, handle).and_then(gpt_partition).is_some_and(|(_, start, guid)| start.to_le_bytes() == request[16..24] && guid == request[32..48])
    });
    if !found {
        return;
    }
    let cleared = unsafe {
        ptr::write_bytes(sector, 0, SECTOR);
        ((*io).write_blocks)(io, (*(*io).media).id, INSTALL_FLAG_LBA, SECTOR, sector) == SUCCESS && ((*io).flush_blocks)(io) == SUCCESS
    };
    if !cleared || register_entry(runtime, &request).is_none() {
        fail(b"cannot register the boot entry");
    }
    const COLD: u32 = 0;
    (runtime.reset_system)(COLD, SUCCESS, 0, ptr::null())
}

// ディスクの KERNEL_LBA〜 のカーネルを読む。インストーラーで起動する印があれば、INSTALLER_LBA〜 のインストーラーを読む
fn read_kernel(boot: &BootServices, runtime: &RuntimeServices, io: *mut BlockIo) {
    let head = allocate(boot, SECTOR);
    read(io, INSTALL_FLAG_LBA, head, SECTOR);
    let installer = unsafe { core::slice::from_raw_parts(head, INSTALL_MAGIC.len()) } == INSTALL_MAGIC;
    if installer {
        boot_again(runtime);
    }
    let (lba, limit) = if installer { (INSTALLER_LBA, INSTALLER_LIMIT) } else { (KERNEL_LBA, KERNEL_LIMIT) };
    read(io, lba as u64, head, SECTOR);
    let size = claim_kernel(boot, unsafe { core::slice::from_raw_parts(head, 16) }, limit);
    read(io, lba as u64, KERNEL as *mut u8, size.next_multiple_of(SECTOR));
}

// handle のパーティションの system/kernel.bin を読む
fn read_kernel_file(boot: &BootServices, handle: Handle) -> bool {
    let Some(fs) = protocol::<SimpleFileSystem>(boot, handle, &SIMPLE_FILE_SYSTEM) else { return false };
    let mut root = ptr::null_mut();
    if unsafe { ((*fs).open_volume)(fs, &mut root) } != SUCCESS {
        return false;
    }
    let mut name = [0u16; 32]; // UEFI のパスは \ で区切り、\ から始める
    name[0] = b'\\' as u16;
    for (to, &from) in name[1..].iter_mut().zip(KERNEL_FILE) {
        *to = if from == b'/' { b'\\' } else { from } as u16;
    }
    let mut file = ptr::null_mut();
    let opened = unsafe { ((*root).open)(root, &mut file, name.as_ptr(), READ_ONLY, 0) } == SUCCESS;
    let mut head = [0u8; 16];
    let mut got = head.len();
    let mut read = opened && unsafe { ((*file).read)(file, &mut got, head.as_mut_ptr()) } == SUCCESS && got == head.len();
    if read {
        let size = claim_kernel(boot, &head, KERNEL_LIMIT);
        unsafe { ptr::copy_nonoverlapping(head.as_ptr(), KERNEL as *mut u8, head.len()) };
        let (mut rest, mut extra, mut byte) = (size - head.len(), 1, 0u8);
        let expected = rest;
        read = unsafe { ((*file).read)(file, &mut rest, (KERNEL + head.len()) as *mut u8) } == SUCCESS
            && rest == expected
            && unsafe { ((*file).read)(file, &mut extra, &mut byte) } == SUCCESS
            && extra == 0; // 見出しの大きさで終わっている
    }
    if opened {
        unsafe { ((*file).close)(file) };
    }
    unsafe { ((*root).close)(root) };
    read
}

// ファイルを読めるパーティション
fn file_systems(boot: &BootServices) -> &'static [Handle] {
    let (mut count, mut handles) = (0, ptr::null_mut());
    if (boot.locate_handle_buffer)(BY_PROTOCOL, &SIMPLE_FILE_SYSTEM, ptr::null_mut(), &mut count, &mut handles) != SUCCESS {
        return &[];
    }
    unsafe { core::slice::from_raw_parts(handles, count) }
}

// system/kernel.bin のある GPT のパーティションを探してカーネルを読み、パーティションの（開始位置（512 バイト単位）, GUID）を返す。
// disk（起動したディスクの device path）と同じディスクのものを先に選ぶ
fn load_from_partition(boot: &BootServices, disk: Option<&[u8]>) -> Option<(u64, [u8; 16])> {
    let handles = file_systems(boot);
    for same_disk in [true, false] {
        for &handle in handles {
            let Some(path) = device_path(boot, handle) else { continue };
            let Some((at, start, guid)) = gpt_partition(path) else { continue };
            let on_disk = disk.is_some_and(|disk| disk.len() == at && unsafe { core::slice::from_raw_parts(path, at) } == disk);
            if on_disk == same_disk && read_kernel_file(boot, handle) {
                let io = protocol::<BlockIo>(boot, handle, &BLOCK_IO)?;
                let block = unsafe { (*(*io).media).block_size } as u64;
                return Some((start * (block / SECTOR as u64), guid));
            }
        }
    }
    None
}

// UEFI のメモリの一覧の行（種類, 開始, 終わり）
fn memory_map(map: *const u8, size: usize, descriptor: usize) -> impl Iterator<Item = (u32, u64, u64)> {
    (0..size).step_by(descriptor).map(move |at| unsafe {
        let start = (map.add(at + 8) as *const u64).read_unaligned();
        let pages = (map.add(at + 24) as *const u64).read_unaligned();
        ((map.add(at) as *const u32).read_unaligned(), start, start + pages * PAGE as u64)
    })
}

// ExitBootServices の後に使ってよい種類か（LoaderCode・LoaderData・BootServicesCode・BootServicesData・ConventionalMemory）
fn usable(kind: u32) -> bool {
    matches!(kind, 1..=4 | 7)
}

// LOW が、ExitBootServices の後に使ってよい場所だけでできていることを確かめる
fn check_low(map: *const u8, size: usize, descriptor: usize) {
    for (addr, bytes, _) in LOW {
        for page in (addr..addr + bytes).step_by(PAGE) {
            if !memory_map(map, size, descriptor).any(|(kind, start, end)| usable(kind) && (start..end).contains(&(page as u64))) {
                fail_at(b"memory in use at ", page);
            }
        }
    }
}

fn read(io: *mut BlockIo, lba: u64, to: *mut u8, bytes: usize) {
    if unsafe { ((*io).read_blocks)(io, (*(*io).media).id, lba, bytes, to) } != SUCCESS {
        fail_at(b"disk read error at LBA ", lba as usize);
    }
}

struct Screen {
    fb: u64,
    size: usize,
    pitch: u16,
    width: u16,
    height: u16,
    number: u16,
}

// 今のモード（ファームウェアが液晶に合わせたもの）が 32bit 色ならそのまま。違えば、使えるうちで一番大きいモード
fn screen(boot: &BootServices) -> Screen {
    let mut gop = ptr::null_mut();
    if (boot.locate_protocol)(&GOP, ptr::null_mut(), &mut gop) != SUCCESS {
        fail(b"no GOP");
    }
    let gop: *mut Gop = gop.cast();
    let current = unsafe { &*(*gop).mode };
    let mut best = None;
    if QEMU.is_none() && unsafe { (*current.info).format } == BGRX {
        best = Some(current.mode);
    } else {
        let mut best_area = 0;
        for number in 0..current.max_mode {
            let mut size = 0;
            let mut info = ptr::null();
            if unsafe { ((*gop).query_mode)(gop, number, &mut size, &mut info) } != SUCCESS {
                continue;
            }
            let info = unsafe { &*info };
            let area = info.width as u64 * info.height as u64;
            let fits = QEMU.is_none_or(|size| size == (info.width, info.height));
            if info.format == BGRX && fits && area > best_area {
                best = Some(number);
                best_area = area;
            }
        }
    }
    let Some(number) = best else { fail(b"no 32-bit GOP mode") };
    if number != current.mode && unsafe { ((*gop).set_mode)(gop, number) } != SUCCESS {
        fail(b"cannot set the GOP mode");
    }
    let mode = unsafe { &*(*gop).mode };
    let info = unsafe { &*mode.info };
    if mode.fb_base + mode.fb_size as u64 > 1 << 32 || info.stride * 4 > u16::MAX as u32 {
        fail(b"unsupported GOP mode");
    }
    Screen {
        fb: mode.fb_base,
        size: mode.fb_size,
        pitch: (info.stride * 4) as u16,
        width: info.width as u16,
        height: info.height as u16,
        number: if QEMU.is_some() { QEMU_NATIVE } else { number as u16 },
    }
}

fn rsdp(system: &SystemTable) -> u64 {
    let tables = unsafe { core::slice::from_raw_parts(system.tables, system.table_count) };
    let find = |guid| tables.iter().find(|table| table.guid == guid).map_or(0, |table| table.table as u64);
    match find(ACPI_20) {
        0 => find(ACPI_10),
        addr => addr,
    }
}

unsafe extern "C" {
    static kingy_trampoline_start: u8;
    static kingy_trampoline_end: u8;
}

// 0x8000 に写してから実行する（場所によらず動くように、番地は rip からの距離で指す）
//   0x8004: stage2 の change_mode の場所。BIOS がないので、いつも失敗（0x004F 以外）を返す
//   GDT を stage2 と同じにして、ページングの表を 0x10000 に替え、0x7000 をスタックにしてカーネルに飛ぶ
core::arch::global_asm!(
    ".section .text",
    ".balign 16",
    ".global kingy_trampoline_start",
    ".global kingy_trampoline_end",
    "kingy_trampoline_start:",
    "    jmp 2f",
    "    .balign 4",
    "    mov eax, 1",
    "    ret",
    "2:",
    "    cli",
    "    lea rax, [rip + 5f]",
    "    lgdt [rax]",
    "    push 0x18",
    "    lea rax, [rip + 3f]",
    "    push rax",
    "    retfq",
    "3:",
    "    mov ax, 0x10",
    "    mov ds, ax",
    "    mov es, ax",
    "    mov fs, ax",
    "    mov gs, ax",
    "    mov ss, ax",
    "    mov eax, 0x10000",
    "    mov cr3, rax",
    // ファームウェアが立てた設定を、stage2 で起動したときと同じにする
    "    mov ecx, 0xC0000080",                  // EFER: NXE と SCE を消す（LME は残す）
    "    rdmsr",
    "    and eax, -0x802",
    "    wrmsr",
    "    mov rax, cr0",                          // CR0: WP を消す
    "    and rax, -0x10001",
    "    mov cr0, rax",
    "    mov eax, 0x20",                         // CR4: PAE だけ
    "    mov cr4, rax",
    "    mov esp, 0x7000",
    "    mov eax, dword ptr [0x200008]",          // カーネルの見出しにある入口
    "    jmp rax",
    "    .balign 8",
    "4:",
    "    .quad 0",
    "    .quad 0x00CF9A000000FFFF",              // 0x08: 32bit のコード
    "    .quad 0x00CF92000000FFFF",              // 0x10: データ
    "    .quad 0x00AF9A000000FFFF",              // 0x18: 64bit のコード
    "    .quad 0x00009A000000FFFF",              // 0x20: 16bit のコード
    "    .quad 0x000092000000FFFF",              // 0x28: 16bit のデータ
    "5:",
    "    .word 5b - 4b - 1",
    "    .quad 0x8000 + 4b - kingy_trampoline_start",
    "kingy_trampoline_end:",
);

// 番地 0 から埋めることがあるので、命令で直接書く
unsafe fn clear(addr: usize, len: usize) {
    unsafe { core::arch::asm!("rep stosb", inout("rdi") addr => _, inout("rcx") len => _, in("al") 0u8, options(nostack)) };
}

unsafe fn poke<T>(addr: usize, value: T) {
    unsafe { ptr::write_volatile(addr as *mut T, value) };
}

// UEFI のメモリの一覧を、カーネルが読む E820 の「使ってよい」行にする（隣り合う範囲はまとめる）
unsafe fn write_e820(map: *const u8, size: usize, descriptor: usize) {
    static mut RANGES: [(u64, u64); 512] = [(0, 0); 512];
    let ranges = unsafe { &mut *(&raw mut RANGES) };
    let mut count = 0;
    for (kind, start, end) in memory_map(map, size, descriptor) {
        if usable(kind) && count < ranges.len() {
            ranges[count] = (start, end);
            count += 1;
        }
    }
    let ranges = &mut ranges[..count];
    ranges.sort_unstable();
    let mut rows = 0;
    let mut i = 0;
    while i < ranges.len() && rows < E820_MAX {
        let (start, mut end) = ranges[i];
        i += 1;
        while i < ranges.len() && ranges[i].0 <= end {
            end = end.max(ranges[i].1);
            i += 1;
        }
        let row = E820_TABLE + rows * 24;
        unsafe {
            poke(row, start);
            poke(row + 8, end - start);
            poke(row + 16, 1u32); // 使ってよい
            poke(row + 20, 1u32); // 拡張の欄: 有効
        }
        rows += 1;
    }
    unsafe { poke(E820_COUNT, rows as u16) };
}

// stage2 と同じ表: 最初の 2MB と、画面のメモリの 4MB を同じ番地に写す
unsafe fn write_page_tables(fb: u64) {
    let (pml4, pdpt, pd) = (PAGE_TABLES, PAGE_TABLES + 0x1000, PAGE_TABLES + 0x2000);
    unsafe {
        poke(pml4, pdpt as u64 | 3);
        poke(pdpt, pd as u64 | 3);
        for (index, page) in (0..KERNEL_END).step_by(0x20_0000).enumerate() {
            poke(pd + index * 8, page as u64 | 0x83); // カーネルまでを同じ番地のまま
        }
        let gib = (fb >> 30) as usize;
        let fb_pd = if gib == 0 {
            pd
        } else {
            poke(pdpt + gib * 8, (PAGE_TABLES + 0x3000) as u64 | 3);
            PAGE_TABLES + 0x3000
        };
        let index = (fb >> 21) as usize & 0x1FF;
        let base = fb & !0x1F_FFFF;
        poke(fb_pd + index * 8, base | 0x93);
        if index < 511 {
            poke(fb_pd + (index + 1) * 8, (base + 0x20_0000) | 0x93);
        }
    }
}

// 使えるメモリをすべて同じ番地に写す表。ファームウェアの表では、番地 0 などが使えないようになっていることがある。
// ExitBootServices の前に作る
fn identity_map(boot: &BootServices, map: *const u8, size: usize, descriptor: usize) -> usize {
    const GIB: u64 = 1 << 30;
    let top = memory_map(map, size, descriptor).filter(|row| usable(row.0)).map(|row| row.2).max().unwrap_or(0).max(4 * GIB);
    let gibs = top.div_ceil(GIB) as usize;
    let pdpts = gibs.div_ceil(512);
    let tables = allocate(boot, (1 + pdpts + gibs) * PAGE) as usize;
    let (pdpt, pd) = (tables + PAGE, tables + (1 + pdpts) * PAGE);
    unsafe {
        ptr::write_bytes(tables as *mut u8, 0, (1 + pdpts) * PAGE);
        for i in 0..pdpts {
            poke(tables + i * 8, (pdpt + i * PAGE) as u64 | 3);
        }
        for i in 0..gibs {
            poke(pdpt + i * 8, (pd + i * PAGE) as u64 | 3);
        }
        for i in 0..gibs * 512 {
            poke(pd + i * 8, (i as u64) << 21 | 0x83);
        }
    }
    tables
}

#[unsafe(no_mangle)]
extern "efiapi" fn efi_main(image: Handle, system: *mut SystemTable) -> Status {
    let system = unsafe { &*system };
    unsafe { CON_OUT = system.con_out };
    let boot = unsafe { &*system.boot };

    for (addr, bytes, kind) in LOW {
        let mut at = addr as u64;
        (boot.allocate_pages)(ALLOCATE_ADDRESS, kind, bytes / PAGE, &mut at);
    }

    let boot_id = allocate(boot, SECTOR);
    let disk = boot_disk(boot, image);
    let partition = match disk {
        Some((io, _)) if kingy_mbr(boot, io) => {
            register(boot, unsafe { &*system.runtime }, io);
            read_kernel(boot, unsafe { &*system.runtime }, io);
            read(io, BOOT_ID_LBA, boot_id, SECTOR);
            None
        }
        _ => match load_from_partition(boot, disk.map(|(_, path)| path)) {
            Some(partition) => Some(partition),
            None => fail(b"system/kernel.bin not found"),
        },
    };

    let screen = screen(boot);
    let rsdp = rsdp(system);

    // メモリの一覧をもらって、ファームウェアの仕事を終わらせる。一覧が変わって断られたら、もらい直す
    let (mut size, mut key, mut descriptor, mut version) = (0, 0, 0, 0);
    (boot.get_memory_map)(&mut size, ptr::null_mut(), &mut key, &mut descriptor, &mut version);
    let capacity = size + 16 * descriptor.max(48);
    let mut map = ptr::null_mut();
    if (boot.allocate_pool)(LOADER_DATA, capacity, &mut map) != SUCCESS {
        fail(b"out of memory");
    }
    size = capacity;
    if (boot.get_memory_map)(&mut size, map, &mut key, &mut descriptor, &mut version) != SUCCESS {
        fail(b"cannot get the memory map");
    }
    let tables = identity_map(boot, map, size, descriptor);
    let mut exited = false;
    for _ in 0..3 {
        size = capacity;
        if (boot.get_memory_map)(&mut size, map, &mut key, &mut descriptor, &mut version) != SUCCESS {
            fail(b"cannot get the memory map");
        }
        check_low(map, size, descriptor);
        if (boot.exit_boot_services)(image, key) == SUCCESS {
            exited = true;
            break;
        }
    }
    if !exited {
        halt();
    }
    unsafe { core::arch::asm!("cli", "mov cr3, {}", in(reg) tables) };

    // ここからファームウェアは使えない。借りておいた低い番地に、カーネルに渡すものを書く
    unsafe {
        clear(0, 0x8000);
        clear(0x9000, BOOT_ID_ADDR - 0x9000);
        clear(PAGE_TABLES, 0x4000);

        poke(FB_INFO, screen.fb as u32);
        poke(FB_INFO + 4, screen.pitch);
        poke(FB_INFO + 6, screen.width);
        poke(FB_INFO + 8, screen.height);
        poke(RSDP_ADDR, rsdp);
        poke(FIRMWARE, 1u32);
        if let Some((start, guid)) = partition {
            poke(BOOT_PARTITION, start);
            poke(BOOT_PARTITION + 8, guid);
            clear(BOOT_ID_ADDR, SECTOR); // 起動 ID は使わない
        } else {
            ptr::copy_nonoverlapping(boot_id, BOOT_ID_ADDR as *mut u8, SECTOR);
        }
        write_e820(map, size, descriptor);

        // 選べるモードは今のモードだけ（kernel/src/display.rs の Mode と同じ並び）
        poke(MODE_COUNT, 1u16);
        poke(MODE_TABLE, screen.number);
        poke(MODE_TABLE + 2, screen.width);
        poke(MODE_TABLE + 4, screen.height);
        poke(MODE_TABLE + 6, screen.pitch);
        poke(MODE_TABLE + 8, screen.fb as u32);
        poke(VIDEO_MEMORY, (screen.size >> 16).min(u16::MAX as usize) as u16);

        write_page_tables(screen.fb);

        let start = &raw const kingy_trampoline_start;
        let len = &raw const kingy_trampoline_end as usize - start as usize;
        ptr::copy_nonoverlapping(start, TRAMPOLINE as *mut u8, len);
        let enter: extern "sysv64" fn() -> ! = core::mem::transmute(TRAMPOLINE);
        enter()
    }
}
