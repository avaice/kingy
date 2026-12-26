// Settings のないアプリが、設定のフォルダーに書けないことのテスト。./dev.sh check permissions で動かす（イメージには入れない）
#![no_std]
#![no_main]

use kingy::{create_dir, delete, rename, write_file};

kingy::app! {
    type: app,
    permissions: [Read, Write],
}

const OWN: &str = "system/config/favorites.txt"; // アプリが覚えておくもの
const NEW: &str = "system/config/new.ini";

#[unsafe(no_mangle)]
fn main() {
    create_dir("system/config");
    let tests = [
        ("own", write_file(OWN, b"a").is_some()),
        ("write", ["system/config/ai_tools.ini", "SYSTEM/Config/wifi.ini", "system/./config/../config/wifi.ini", NEW].iter().all(|path| write_file(path, b"a").is_none())),
        ("create", create_dir("system/config/new").is_none()),
        ("rename in", write_file("permissions.tmp", b"a").is_some() && rename("permissions.tmp", NEW).is_none()),
        ("rename own", rename(OWN, NEW).is_none()),
        ("rename out", rename("system/config/wallpaper.ini", "permissions.ini").is_none()),
        ("delete", delete("system/config/wallpaper.ini").is_none() && kingy::read_file("system/config/wallpaper.ini", &mut []).is_some()),
        ("clean", delete("permissions.tmp").is_some() && delete(OWN).is_some()),
    ];
    match tests.iter().find(|(_, ok)| !ok) {
        None => kingy::log("test ok"),
        Some((name, _)) => {
            kingy::log("test fail:");
            kingy::log(name);
        }
    }
    kingy::pause();
}
