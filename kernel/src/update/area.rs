use sha2::{Digest, Sha256};

use crate::disk;
use crate::fat32::{Entry, Fat32, valid_name};
use crate::remote_update::{APP_SIGNATURE, SIGNATURE_SIZE};
use crate::user;

use super::{SIGNATURE_CAPACITY, app_signature, progress, read_app_signatures, write_file};

const REPLACE: u8 = 0;
const SEED: u8 = 1;
const DIRECTORY: u8 = 2;
const UPDATER: &[u8] = b"apps/sysinfo"; // remote_update::UPDATER
const RUNTIME: &[u8] = b"apps/webapp"; // user::WEB_RUNTIME
const PATH_LIMIT: usize = 1024;

struct File<'a> {
    mode: u8,
    path: &'a [u8],
    data: &'a [u8],
}

fn files(mut bundle: &[u8]) -> impl Iterator<Item = Option<File<'_>>> {
    core::iter::from_fn(move || {
        if bundle.is_empty() {
            return None;
        }
        let result = (|| {
            let (header, body) = bundle.split_at_checked(7)?;
            let path_len = u16::from_le_bytes(header[1..3].try_into().ok()?) as usize;
            let size = u32::from_le_bytes(header[3..7].try_into().ok()?) as usize;
            let (path, rest) = body.split_at_checked(path_len)?;
            let (data, next) = rest.split_at_checked(size)?;
            bundle = next;
            Some(File {
                mode: header[0],
                path,
                data,
            })
        })();
        if result.is_none() {
            bundle = &[];
        }
        Some(result)
    })
}

fn app_name(path: &[u8]) -> Option<&[u8]> {
    let (prefix, name) = path.split_at_checked(5)?;
    (prefix.eq_ignore_ascii_case(b"apps/") && !name.contains(&b'/')).then_some(name)
}

// 中身をまるごと配るフォルダ（ドライバ）。path がその中なら、フォルダの名前
const OWNED: [&[u8]; 1] = [b"system/drivers/"];

// インストーラーで入れたアプリか。入れたアプリは appdata/<名前>/.kpkg に入れたファイルの一覧を残す（apps/webview/src/unpack.rs）
fn installed(fs: &Fat32, name: &[u8]) -> bool {
    let mut path = [0; 64];
    let Some(end) = [b"appdata/".as_slice(), name, b"/.kpkg"].iter().try_fold(0, |at, part| append(&mut path, at, part)) else {
        return false;
    };
    fs.open(&path[..end]).is_some_and(|entry| !entry.dir)
}

fn owned(path: &[u8]) -> Option<&'static [u8]> {
    OWNED.into_iter().find(|dir| path.split_at_checked(dir.len()).is_some_and(|(parent, _)| parent.eq_ignore_ascii_case(dir)))
}

const FONTS: &[u8] = b"system/fonts/";

// 古いカーネルの validate も通るよう、SEED で届くもの。あれば上書きする
fn renewed(path: &[u8]) -> bool {
    owned(path).is_some()
        || [
            b"system/lm.bin".as_slice(),
            b"system/fonts/font18.bin",
            b"system/fonts/sans.ttf",
            b"system/fonts/mono.ttf",
            b"system/fonts/emoji.ttf",
            b"system/fonts/hangul.ttf",
            b"system/fonts/arabic.ttf",
            b"system/fonts/hebrew.ttf",
            b"system/fonts/thai.ttf",
            b"system/fonts/symbols.ttf",
        ]
        .iter()
        .any(|file| file.eq_ignore_ascii_case(path))
}

// 使わなくなったフォント
fn old_font(name: &[u8]) -> bool {
    name.get(name.len().saturating_sub(4)..).is_some_and(|ext| ext.eq_ignore_ascii_case(b".kwf"))
        || [b"font32.bin", b"font36.bin", b"font48.bin"].iter().any(|file| file.eq_ignore_ascii_case(name))
}

fn managed(path: &[u8]) -> bool {
    [
        b"system/dict.txt".as_slice(),
        b"system/sentdict.bin",
        b"system/ime-licenses.txt",
        b"system/media/KingyGM.kgm",
        b"system/media/KingyGM-LICENSE.txt",
        b"system/fonts/font16.bin",
        b"system/fonts/font24.bin",
    ]
    .iter()
    .any(|file| file.eq_ignore_ascii_case(path))
}

pub(super) fn validate(bundle: &[u8]) -> Option<()> {
    let mut updater = None;
    let mut runtime = None;
    let mut signature = None;
    let mut seeding = false;
    for item in files(bundle) {
        let file = item?;
        if file.path.len() > PATH_LIMIT || !file.path.split(|&c| c == b'/').all(valid_name) {
            return None;
        }
        if file.path.eq_ignore_ascii_case(APP_SIGNATURE) {
            if file.mode != REPLACE
                || file.data.len() != SIGNATURE_SIZE
                || signature.replace(file.data).is_some()
            {
                return None;
            }
            continue;
        }
        match file.mode {
            REPLACE if !seeding => {
                if app_name(file.path).is_some() {
                    if file.data.len() > user::APP_SIZE
                        || !(user::is_web(file.data) || user::entry(file.data).is_some())
                    {
                        return None;
                    }
                    for (path, slot) in [(UPDATER, &mut updater), (RUNTIME, &mut runtime)] {
                        if file.path.eq_ignore_ascii_case(path) && slot.replace(file.data).is_some() {
                            return None;
                        }
                    }
                } else if !managed(file.path) {
                    return None;
                }
            }
            SEED => seeding = true,
            DIRECTORY if file.data.is_empty() => seeding = true,
            _ => return None,
        }
    }
    app_signature(&Sha256::digest(updater?), &Sha256::digest(runtime?), signature?)?;
    Some(())
}

pub(super) fn cost(bundle: &[u8]) -> usize {
    files(bundle).flatten().map(|file| progress::cost(file.data.len())).sum()
}

pub(super) fn install(fs: &Fat32, bundle: &[u8]) -> Option<()> {
    let mut updater = None;
    let mut runtime = None;
    let mut signature = None;
    for item in files(bundle) {
        let file = item?;
        if file.mode != REPLACE {
            break;
        }
        if file.path.eq_ignore_ascii_case(UPDATER) {
            updater = Some(file.data);
        } else if file.path.eq_ignore_ascii_case(RUNTIME) {
            runtime = Some(file.data);
        } else if file.path.eq_ignore_ascii_case(APP_SIGNATURE) {
            signature = Some(file.data);
        } else {
            ensure_parents(fs, file.path)?;
            replace(fs, file.path, file.data)?;
        }
    }

    // 先に新旧両方の署名を保存する。途中で止まっても、どちらかの組で更新アプリを起動できる。
    let mut signatures = [0; SIGNATURE_CAPACITY];
    signatures[..SIGNATURE_SIZE].copy_from_slice(signature?);
    if let (Some(old_updater), Some(old_runtime)) = (digest(fs, UPDATER), digest(fs, RUNTIME)) {
        let mut previous = [0; SIGNATURE_CAPACITY];
        if read_app_signatures(fs, &mut previous).is_some() {
            if let Some(old) = app_signature(&old_updater, &old_runtime, &previous) {
                signatures[SIGNATURE_SIZE..].copy_from_slice(old);
            }
        }
    }
    replace(fs, APP_SIGNATURE, &signatures)?;
    replace(fs, RUNTIME, runtime?)?;
    replace(fs, UPDATER, updater?)?;

    let apps = fs.open(b"apps").filter(|entry| entry.dir)?;
    sweep(fs, b"apps/", &apps, |found, entry| {
        entry.dir
            || !installed(fs, found) && !files(bundle).flatten().any(|file| {
                file.mode == REPLACE
                    && app_name(file.path)
                        .is_some_and(|name| name.eq_ignore_ascii_case(found))
            })
    })?;
    // 載せなくなったドライバを消す
    for prefix in OWNED {
        if let Some(dir) = fs.open(&prefix[..prefix.len() - 1]).filter(|entry| entry.dir) {
            sweep(fs, prefix, &dir, |found, entry| {
                !entry.dir
                    && !files(bundle).flatten().any(|file| {
                        owned(file.path) == Some(prefix) && file.path[prefix.len()..].eq_ignore_ascii_case(found)
                    })
            })?;
        }
    }
    // 新しいフォントの場所を空けるために、使わなくなったフォントを先に消す
    if let Some(fonts) = fs.open(&FONTS[..FONTS.len() - 1]).filter(|entry| entry.dir) {
        sweep(fs, FONTS, &fonts, |found, entry| !entry.dir && old_font(found))?;
    }
    for item in files(bundle) {
        let file = item?;
        if file.mode == REPLACE {
            continue;
        }
        progress::file(file.data.len(), || seed(fs, &file))?;
    }
    disk::sync()
}

fn seed(fs: &Fat32, file: &File) -> Option<()> {
    if let Some(old) = fs.open(file.path) {
        if !old.dir && file.mode == SEED && renewed(file.path) {
            // 新旧の両方を置く空きはないかもしれないので、変わっていれば先に消す
            if !same(fs, &old, file.data)? {
                fs.delete(file.path)?;
                write_file(fs, file.path, file.data)?;
            }
        }
        return Some(());
    }
    if !ensure_parents(fs, file.path)? {
        return Some(()); // 既存のユーザーファイルがディレクトリの位置にある
    }
    if file.mode == DIRECTORY {
        fs.create_dir(file.path)
    } else {
        progress::add(file.data.len()); // 比べる相手がない
        fs.seed_file(file.path, file.data, &mut progress::add)
    }
}

fn digest(fs: &Fat32, path: &[u8]) -> Option<[u8; 32]> {
    let entry = fs.open(path).filter(|entry| !entry.dir)?;
    let mut digest = Sha256::new();
    fs.file_chunks(&entry, entry.size as usize, |chunk| digest.update(chunk))?;
    Some(digest.finalize().into())
}

fn ensure_parents(fs: &Fat32, path: &[u8]) -> Option<bool> {
    for (index, &byte) in path.iter().enumerate() {
        if byte == b'/' {
            let parent = &path[..index];
            match fs.open(parent) {
                Some(entry) if !entry.dir => return Some(false),
                Some(_) => {}
                None => fs.create_dir(parent)?,
            }
        }
    }
    Some(true)
}

fn replace(fs: &Fat32, path: &[u8], data: &[u8]) -> Option<()> {
    progress::file(data.len(), || {
        match fs.open(path).filter(|entry| !entry.dir) {
            Some(entry) if same(fs, &entry, data)? => return Some(()),
            Some(_) => {}
            None => progress::add(data.len()), // 比べる相手がない
        }
        write_file(fs, path, data)
    })
}

fn same(fs: &Fat32, entry: &Entry, data: &[u8]) -> Option<bool> {
    let mut same = entry.size as usize == data.len();
    let mut offset = 0;
    if same {
        fs.file_chunks(entry, data.len(), |chunk| {
            same &= data[offset..offset + chunk.len()] == *chunk;
            offset += chunk.len();
            progress::add(chunk.len());
        })?;
    } else {
        progress::add(data.len());
    }
    Some(same)
}

// dir の中の、unwanted に当たるものを消す。prefix は dir のパスと /
fn sweep(fs: &Fat32, prefix: &[u8], dir: &Entry, unwanted: impl Fn(&[u8], &Entry) -> bool) -> Option<()> {
    let mut path = [0; PATH_LIMIT];
    path[..prefix.len()].copy_from_slice(prefix);
    while let Some(end) = find(fs, dir, &mut path, prefix.len(), &unwanted)? {
        remove_tree(fs, &mut path, end)?;
    }
    Some(())
}

// dir の中の matches に当たるものを 1 つ探して、名前を path の start から書く。書いた後の path の長さを返す
fn find(fs: &Fat32, dir: &Entry, path: &mut [u8], start: usize, matches: impl Fn(&[u8], &Entry) -> bool) -> Option<Option<usize>> {
    let mut found = None;
    fs.read_dir(dir, |name, entry| {
        if !matches!(name, b"." | b"..") && matches(name, entry) {
            found = Some(append(path, start, name));
        }
        found.is_none()
    })?;
    match found {
        Some(end) => end.map(Some), // path に入りきらなければ None
        None => Some(None),
    }
}

fn append(path: &mut [u8], start: usize, name: &[u8]) -> Option<usize> {
    let end = start + name.len();
    path.get_mut(start..end)?.copy_from_slice(name);
    Some(end)
}

fn remove_tree(fs: &Fat32, path: &mut [u8], root_end: usize) -> Option<()> {
    let mut end = root_end;
    loop {
        let entry = fs.open(&path[..end])?;
        if entry.dir {
            *path.get_mut(end)? = b'/';
            if let Some(child) = find(fs, &entry, path, end + 1, |_, _| true)? {
                end = child;
                continue;
            }
        }
        fs.delete(&path[..end])?;
        if end == root_end {
            return Some(());
        }
        end = path[..end].iter().rposition(|&byte| byte == b'/')?;
    }
}
