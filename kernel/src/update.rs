use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};

use crate::{
    disk, fat32::Fat32, language, launcher, memory, power, process, remote_update::*,
};

mod area;
pub mod progress;

const PUBLIC_KEY: &[u8; 32] = include_bytes!(concat!(env!("OUT_DIR"), "/update-key.bin"));
const SIGNATURE_CAPACITY: usize = 2 * SIGNATURE_SIZE;
static mut UPDATER_SIGNATURES: [u8; SIGNATURE_CAPACITY] = [0; SIGNATURE_CAPACITY];

const VERSION_AT: usize = 16; // kernel.ld の見出しの後ろ
const VERSION_MAGIC: &[u8; 8] = b"KNGYVER1";
const VERSION_SIZE: usize = 32;

// カーネルのファイルに入れるバージョン（印と、余りを 0 で埋めた文字列）。署名の対象に含まれる
#[used]
#[unsafe(link_section = ".version")]
static VERSION: [u8; VERSION_SIZE] = {
    let mut out = [0; VERSION_SIZE];
    let version = match option_env!("KINGY_VERSION") {
        Some(version) => version.as_bytes(),
        None => b"",
    };
    assert!(VERSION_MAGIC.len() + version.len() <= VERSION_SIZE, "KINGY_VERSION is too long");
    let mut i = 0;
    while i < VERSION_MAGIC.len() {
        out[i] = VERSION_MAGIC[i];
        i += 1;
    }
    let mut i = 0;
    while i < version.len() {
        out[VERSION_MAGIC.len() + i] = version[i];
        i += 1;
    }
    out
};

// 確認に出すバージョン。リリースではないビルドと、バージョンの入っていない前のカーネルは candidate
fn version(field: Option<&[u8]>) -> &[u8] {
    let text = field.and_then(|field| field.strip_prefix(VERSION_MAGIC)).unwrap_or(b"");
    match text.iter().position(|&b| b == 0).unwrap_or(text.len()) {
        0 => b"candidate",
        end => &text[..end],
    }
}

fn verify(message: &[u8], signature: &[u8]) -> Option<()> {
    if *PUBLIC_KEY == [0; 32] {
        return None;
    }
    let key = VerifyingKey::from_bytes(PUBLIC_KEY).ok()?;
    let signature = Signature::from_slice(signature).ok()?;
    key.verify_strict(message, &signature).ok()
}

// 更新アプリ（パッケージとランタイムの組）に付いた署名。candidates の中から探す
fn app_signature<'a>(package: &[u8], runtime: &[u8], candidates: &'a [u8]) -> Option<&'a [u8]> {
    let mut message = [0; 72];
    message[..8].copy_from_slice(APP_MAGIC);
    message[8..40].copy_from_slice(package);
    message[40..].copy_from_slice(runtime);
    candidates
        .chunks_exact(SIGNATURE_SIZE)
        .find(|signature| verify(&message, signature).is_some())
}

fn read_app_signatures(fs: &Fat32, signatures: &mut [u8; SIGNATURE_CAPACITY]) -> Option<()> {
    let entry = fs.open(APP_SIGNATURE).filter(|entry| !entry.dir)?;
    match fs.read_into(&entry, signatures)? {
        SIGNATURE_SIZE | SIGNATURE_CAPACITY => Some(()),
        _ => None,
    }
}

pub fn load_app_signature(fs: &Fat32) {
    let mut signatures = [0; SIGNATURE_CAPACITY];
    if read_app_signatures(fs, &mut signatures).is_some() {
        unsafe { UPDATER_SIGNATURES = signatures };
    }
}

// 更新アプリかもしれないなら、パッケージのハッシュ（ランタイムを読むと package は上書きされるので、先に取る）
pub fn updater_digest(name: &[u8], package: &[u8]) -> Option<[u8; 32]> {
    (name.eq_ignore_ascii_case(UPDATER) && unsafe { UPDATER_SIGNATURES } != [0; SIGNATURE_CAPACITY])
        .then(|| Sha256::digest(package).into())
}

pub fn is_updater(package: &[u8; 32], runtime: &[u8]) -> bool {
    app_signature(package, &Sha256::digest(runtime), &unsafe { UPDATER_SIGNATURES }).is_some()
}

// ドライバのファイルの署名を確かめて、署名より前の部分を返す
pub fn verified_driver(file: &[u8]) -> Option<&[u8]> {
    signed_body(file, DRIVER_MAGIC)
}

pub fn verified_host(file: &[u8]) -> Option<&[u8]> {
    signed_body(file, b"KNGYJSH1")
}

fn signed_body<'a>(file: &'a [u8], domain: &[u8]) -> Option<&'a [u8]> {
    let (body, signature) = file.split_at_checked(file.len().checked_sub(SIGNATURE_SIZE)?)?;
    let mut message = [0; 40];
    message[..8].copy_from_slice(domain);
    message[8..].copy_from_slice(&Sha256::digest(body));
    verify(&message, signature)?;
    Some(body)
}

fn verified_payload(package: &[u8]) -> Option<[&[u8]; 2]> {
    let (metadata, rest) = package.split_at_checked(HEADER_SIZE)?;
    let (signature, payload) = rest.split_at_checked(SIGNATURE_SIZE)?;
    let header = Header::parse(metadata)?;
    if header.size != payload.len() {
        return None;
    }
    verify(metadata, signature)?;
    if Sha256::digest(payload).as_slice() != header.digest {
        return None;
    }
    let [kernel, area] = system(payload)?;
    area::validate(area)?;
    Some([kernel, area])
}

// 1: 検証失敗、2: 取り消し、3: 書き込み失敗。書けたら再起動するので戻らない
pub fn apply(package: &[u8]) -> u64 {
    let Some([kernel, area]) = verified_payload(package) else {
        return 1;
    };
    // 1 行目に質問、2 行目に「今のバージョン → 入れるバージョン」
    let parts = [
        language::text(b"Update Kingy and restart?\n", "Kingy を更新して再起動しますか？\n".as_bytes()),
        version(Some(&VERSION)),
        " → ".as_bytes(),
        version(kernel.get(VERSION_AT..VERSION_AT + VERSION_SIZE)),
    ];
    let mut question = [0; 128];
    let mut used = 0;
    for part in parts {
        question[used..used + part.len()].copy_from_slice(part);
        used += part.len();
    }
    progress::start(area::cost(area) + kernel.len());
    if !process::confirm_and_hold(&question[..used]) {
        return 2;
    }
    process::move_to_first_core(); // 書いた後に、ほかのタスクに替わらないように
    // 時間のかかるユーザー領域を先に書く。カーネルは最後
    let written = disk::locked(|| {
        let fs = launcher::fs()?;
        area::install(fs, area)?;
        if disk::boot_partition().is_some() {
            write_file(fs, KERNEL_FILE, kernel)?; // GPT のパーティションに入れたときは、ローダーがファイルから読む
            disk::sync()
        } else {
            write_kernel(kernel)
        }
    });
    if written.is_none() {
        process::leave_first_core();
        process::release_screen();
        return 3;
    }
    power::restart()
}

// インストーラーで再起動する。USB メモリの並び（ブート領域にインストーラーがある）で起動していなければ 1、印を書けなければ 2
pub fn restart_installer() -> u64 {
    if disk::boot_partition().is_some() {
        return 1;
    }
    process::move_to_first_core();
    let marked = disk::locked(|| {
        let mut sector = [0u8; SECTOR];
        disk::read(INSTALLER_LBA as u64, &mut sector).ok_or(2u64)?;
        if sector[..4] != *b"KNGY" {
            return Err(1); // kernel/kernel.ld の見出し
        }
        sector.fill(0);
        sector[..INSTALL_MAGIC.len()].copy_from_slice(INSTALL_MAGIC);
        disk::write(INSTALL_FLAG_LBA, &sector).and_then(|()| disk::sync()).ok_or(2)
    });
    match marked {
        Ok(()) => power::restart(),
        Err(code) => {
            process::leave_first_core();
            code
        }
    }
}

fn write_file(fs: &Fat32, path: &[u8], data: &[u8]) -> Option<()> {
    let (used, total) = fs.usage()?;
    if total.saturating_sub(used) * (SECTOR as u64) < data.len() as u64 {
        return None;
    }
    fs.install_update(path, data, &mut progress::add)
}

fn write_kernel(data: &[u8]) -> Option<()> {
    let addr = memory::alloc_contiguous(2)?;
    let buffer = unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, 2 * memory::PAGE_SIZE) };
    let result = (|| {
        let (out, input) = buffer.split_at_mut(memory::PAGE_SIZE);
        for (index, bytes) in data.chunks(out.len()).enumerate() {
            let len = bytes.len().div_ceil(SECTOR) * SECTOR;
            let block = &mut out[..len];
            block[..bytes.len()].copy_from_slice(bytes);
            block[bytes.len()..].fill(0);
            let lba = (KERNEL_LBA + index * memory::PAGE_SIZE / SECTOR) as u64;
            disk::write(lba, block)?;
            disk::read(lba, &mut input[..len])?;
            if block != &input[..len] {
                return None;
            }
            progress::add(bytes.len());
        }
        disk::sync()
    })();
    memory::free(addr);
    memory::free(addr + memory::PAGE_SIZE);
    result
}
