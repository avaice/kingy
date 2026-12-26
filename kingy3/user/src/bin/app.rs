//! memo フォルダを読む権利だけを持つアプリ。ハンドル: 1 = 記録、2 = フォルダ、3 = init
//!
//! arg が 1 なら、開いたファイルを、権利を取り上げられた後に読む（終了させられるはず）
#![no_std]
#![no_main]

use user::*;

const AREA: u32 = 0x5000_0000;

fn open(operation: u32, name: &str) -> Result<Message, u32> {
    let [a, b] = files::name(name);
    let m = call(2, [operation, a, b], 0)?;
    if m.words[0] == status::OK { Ok(m) } else { Err(m.words[0]) }
}

#[unsafe(no_mangle)]
extern "C" fn main(arg: u32) -> ! {
    let file = open(files::OPEN, "a.txt").unwrap();
    attach(file.handle, AREA, 0).unwrap();
    let text = unsafe { core::slice::from_raw_parts(AREA as *const u8, file.words[1] as usize) };
    say!(1, "app: read memo/a.txt: {}", core::str::from_utf8(text).unwrap());
    let secret = open(files::OPEN, "key").err();
    let write = open(files::OPEN_WRITE, "a.txt").err();
    say!(1, "app: other folder {}, write {}", secret == Some(status::BAD_HANDLE), write == Some(status::DENIED));
    if secret != Some(status::BAD_HANDLE) || write != Some(status::DENIED) {
        exit(1);
    }
    // init がフォルダの権利を取り上げる
    call(3, [0; 3], 0).unwrap();
    if open(files::OPEN, "a.txt").err() != Some(status::BAD_HANDLE) {
        exit(2);
    }
    if arg == 1 {
        say!(1, "app: {}", unsafe { (AREA as *const u8).read_volatile() });
        exit(0);
    }
    exit(0)
}
